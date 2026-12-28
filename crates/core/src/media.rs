use std::path::PathBuf;

/// 무엇을 재생하나. 엔진이 아는 것은 주소와 접속에 필요한 것뿐이다.
#[derive(Clone, PartialEq, Eq)]
pub struct Media {
    pub location: Location,
    /// 요청 헤더(WebDAV 인증 등). 주소에 비밀번호를 넣지 않기 위한 것
    pub headers: Vec<(String, String)>,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Location {
    File(PathBuf),
    /// http(s) — WebDAV 파일도 여기
    Http(String),
    /// 실시간: 길이가 없고 탐색할 수 없다고 본다
    Rtsp(String),
}

impl Media {
    pub fn file(p: impl Into<PathBuf>) -> Self {
        Self { location: Location::File(p.into()), headers: vec![] }
    }

    /// 사용자가 넣은 글자(경로나 주소)를 해석한다. 모르는 방식은 거절한다 —
    /// 엔진에 그대로 넘기면 mpv 의 내부 주소(edl:// 등)까지 열린다.
    pub fn parse(s: &str) -> Result<Self, PlayError> {
        let s = s.trim();
        let bad = |m: &str| Err(PlayError { kind: ErrorKind::BadAddress, message: m.into() });
        if s.is_empty() || s.contains(['\n', '\r', '\0']) {
            return bad("주소가 비었거나 쓸 수 없는 글자가 있음");
        }
        let location = match s.split_once("://") {
            None => Location::File(s.into()),
            Some((scheme, rest)) if !rest.is_empty() => match scheme.to_ascii_lowercase().as_str() {
                "http" | "https" => Location::Http(s.into()),
                "rtsp" | "rtsps" => Location::Rtsp(s.into()),
                "file" => return bad("file:// 대신 경로를 넣으세요"),
                _ => return bad("지원하지 않는 주소 방식"),
            },
            Some(_) => return bad("서버 주소가 없음"),
        };
        Ok(Self { location, headers: vec![] })
    }

    /// 엔진(C 라이브러리)에 넘길 주소. 파일은 절대 경로로 —
    /// "-"(표준 입력)나 "이름://" 꼴 파일 이름을 엔진이 달리 읽지 않게.
    /// 글자로 바꾸지 않는다: 리눅스 파일 이름은 UTF-8 이 아닐 수 있다(옛 EUC-KR 파일).
    pub fn address(&self) -> Result<Vec<u8>, PlayError> {
        match &self.location {
            Location::File(p) => native(&std::path::absolute(p).map_err(|e| PlayError::new(ErrorKind::Open, e.to_string()))?),
            Location::Http(u) | Location::Rtsp(u) => Ok(u.clone().into_bytes()),
        }
    }

    /// 주소에 계정이 들어 있나 — 있으면 디스크에 남기지 않는다
    pub fn has_credentials(&self) -> bool {
        match &self.location {
            Location::File(_) => false,
            Location::Http(u) | Location::Rtsp(u) => {
                !self.headers.is_empty() || u.split_once("://").is_some_and(|(_, r)| r.split(['/', '?', '#']).next().unwrap_or("").contains('@'))
            }
        }
    }

    pub fn is_live(&self) -> bool {
        matches!(self.location, Location::Rtsp(_))
    }

    /// 화면과 로그에 쓰는 이름 — 주소 안의 계정과 질의(토큰)는 뺀다
    pub fn display_name(&self) -> String {
        match &self.location {
            Location::File(p) => readable(p.file_name().unwrap_or(p.as_os_str())),
            Location::Http(u) | Location::Rtsp(u) => {
                let (scheme, rest) = u.split_once("://").unwrap_or(("", u));
                let rest = rest.split(['?', '#']).next().unwrap_or("");
                let (host, path) = rest.split_once('/').map_or((rest, None), |(h, p)| (h, Some(p)));
                let host = host.rsplit('@').next().unwrap_or(host);
                match path {
                    Some(p) => format!("{scheme}://{host}/{p}"),
                    None => format!("{scheme}://{host}"),
                }
            }
        }
    }
}

/// 보여 주기 위한 이름. UTF-8 이 아니면 EUC-KR(CP949)로 읽어 본다
fn readable(n: &std::ffi::OsStr) -> String {
    #[cfg(unix)]
    if n.to_str().is_none() {
        let (s, _, bad) = encoding_rs::EUC_KR.decode(std::os::unix::ffi::OsStrExt::as_bytes(n));
        if !bad {
            return s.into_owned();
        }
    }
    n.to_string_lossy().into_owned()
}

#[cfg(unix)]
fn native(p: &std::path::Path) -> Result<Vec<u8>, PlayError> {
    use std::os::unix::ffi::OsStrExt;
    Ok(p.as_os_str().as_bytes().to_vec())
}
/// Windows 의 mpv·FFmpeg 은 UTF-8 을 받는다
#[cfg(not(unix))]
fn native(p: &std::path::Path) -> Result<Vec<u8>, PlayError> {
    p.to_str().map(|s| s.as_bytes().to_vec()).ok_or_else(|| PlayError::new(ErrorKind::BadAddress, "읽을 수 없는 파일 이름"))
}

// 비밀번호와 헤더가 로그로 새지 않게
impl std::fmt::Debug for Media {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Media({}, 헤더 {}개)", self.display_name(), self.headers.len())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PlayError {
    pub kind: ErrorKind,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    BadAddress,
    /// 열 수 없음(없는 파일·연결 실패)
    Open,
    /// 형식이나 코덱을 모름
    Format,
    /// 이 엔진에 없는 기능
    Unsupported,
    /// 엔진을 쓸 수 없음(라이브러리 없음 등)
    Engine,
}

impl PlayError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }
}
impl std::fmt::Display for PlayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for PlayError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_addresses() {
        assert!(Media::parse(" /a/b c.mkv ").unwrap() == Media::file("/a/b c.mkv"));
        assert!(Media::parse("RTSP://cam/1").unwrap().is_live());
        assert!(matches!(Media::parse("https://h/v.mp4").unwrap().location, Location::Http(_)));
        for bad in ["", "edl://x", "lavfi://y", "rtsp://", "http://a\nb"] {
            assert_eq!(Media::parse(bad).unwrap_err().kind, ErrorKind::BadAddress, "{bad:?}");
        }
    }

    #[test]
    fn hides_secrets() {
        let mut m = Media::parse("rtsp://admin:p@ss@cam:554/live?token=abc").unwrap();
        m.headers.push(("Authorization".into(), "Basic zzz".into()));
        assert_eq!(m.display_name(), "rtsp://cam:554/live");
        let d = format!("{m:?}");
        assert!(!d.contains("p@ss") && !d.contains("abc") && !d.contains("zzz"), "{d}");
        assert_eq!(m.address().unwrap(), b"rtsp://admin:p@ss@cam:554/live?token=abc");
        assert!(m.has_credentials() && !Media::parse("https://h/a@b.mp4").unwrap().has_credentials());
    }

    #[cfg(unix)]
    #[test]
    fn keeps_names_that_are_not_utf8() {
        use std::os::unix::ffi::OsStringExt;
        let raw = b"/tmp/\xbf\xb5\xbb\xf3.mkv".to_vec(); // EUC-KR "영상"
        let m = Media::file(std::ffi::OsString::from_vec(raw.clone()));
        assert_eq!((m.address().unwrap(), m.display_name().as_str()), (raw, "영상.mkv"));
        assert_eq!(Media::file(std::ffi::OsString::from_vec(b"/a/\xff\xff".to_vec())).display_name(), "\u{fffd}\u{fffd}");
        assert!(Media::file("-").address().unwrap().starts_with(b"/"));
    }
}
