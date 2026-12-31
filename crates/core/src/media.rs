use std::path::PathBuf;

/// 무엇을 재생하나. 엔진이 아는 것은 주소와 접속에 필요한 것뿐이다.
#[derive(Clone, PartialEq, Eq)]
pub struct Media {
    pub location: Location,
    /// http(s)·RTSP 서버의 계정. 메모리에만 둔다
    pub credentials: Option<Credentials>,
    /// 등록한 서버에서 고른 것이면 그 자리 — 기록에는 주소 대신 이것을 남긴다
    pub origin: Option<Origin>,
    /// 주소 대신 보여 줄 이름(등록한 카메라)
    pub title: Option<String>,
    pub transport: Transport,
}

/// RTSP 의 영상을 받는 길. TCP 는 깨지지 않고, UDP 는 조금 빠르지만 잃어버릴 수 있다
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    #[default]
    Tcp,
    Udp,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub user: String,
    pub password: String,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Origin {
    pub library: String,
    /// [`crate::Entry::path`]
    pub path: String,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Location {
    File(PathBuf),
    /// http(s) — WebDAV 파일도 여기
    Http(String),
    /// 실시간: 길이가 없고 탐색할 수 없다고 본다
    Rtsp(String),
    /// 앱이 만든 자막의 글. 주소가 없고, 기록에 남기지 않는다
    Text(std::sync::Arc<str>),
}

impl Media {
    pub fn file(p: impl Into<PathBuf>) -> Self {
        Self::at(Location::File(p.into()))
    }

    pub fn at(location: Location) -> Self {
        Self { location, credentials: None, origin: None, title: None, transport: Transport::Tcp }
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
        Ok(Self::at(location))
    }

    /// 엔진(C 라이브러리)에 넘길 주소. 파일은 절대 경로로 —
    /// "-"(표준 입력)나 "이름://" 꼴 파일 이름을 엔진이 달리 읽지 않게.
    /// 글자로 바꾸지 않는다: 리눅스 파일 이름은 UTF-8 이 아닐 수 있다(옛 EUC-KR 파일).
    pub fn address(&self) -> Result<Vec<u8>, PlayError> {
        match &self.location {
            Location::File(p) => native(&std::path::absolute(p).map_err(|e| PlayError::new(ErrorKind::Open, e.to_string()))?),
            Location::Http(u) | Location::Rtsp(u) => Ok(match (&self.credentials, u.split_once("://")) {
                // 헤더로 주면 서버가 다른 곳으로 보낼 때 따라간다. 주소에 넣으면 엔진이 그 서버에만 보내고 Digest 도 된다
                (Some(c), Some((scheme, rest))) => format!("{scheme}://{}:{}@{rest}", encode(c.user.as_bytes(), false), encode(c.password.as_bytes(), false)),
                _ => u.clone(),
            }
            .into_bytes()),
            Location::Text(_) => Err(PlayError::new(ErrorKind::BadAddress, "주소가 없음")),
        }
    }

    /// 주소에 계정이 들어 있나 — 있으면 디스크에 남기지 않는다
    pub fn has_credentials(&self) -> bool {
        match &self.location {
            Location::File(_) | Location::Text(_) => false,
            Location::Http(u) | Location::Rtsp(u) => {
                self.credentials.is_some() || u.split_once("://").is_some_and(|(_, r)| r.split(['/', '?', '#']).next().unwrap_or("").contains('@'))
            }
        }
    }

    /// 자막 파일인가(확장자로)
    pub fn is_subtitle(&self) -> bool {
        matches!(&self.location, Location::File(p) if p.extension().and_then(|e| e.to_str()).is_some_and(|e| crate::SUBTITLE_EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e))))
    }

    /// 여러 언어가 함께 들 수 있는 자막인가 — [`crate::split_sami`]
    pub fn is_sami(&self) -> bool {
        self.ends_with(&["smi", "sami"])
    }
    /// 앞머리를 살펴볼 자막인가 — [`crate::mend_srt`]
    pub fn is_srt(&self) -> bool {
        self.ends_with(&["srt"])
    }
    fn ends_with(&self, list: &[&str]) -> bool {
        let known = |e: &str| list.iter().any(|x| x.eq_ignore_ascii_case(e));
        match (&self.origin, &self.location) {
            (Some(o), _) => o.path.rsplit_once('.').is_some_and(|(_, e)| known(e)),
            (_, Location::File(p)) => p.extension().and_then(|e| e.to_str()).is_some_and(known),
            _ => false,
        }
    }

    pub fn is_live(&self) -> bool {
        matches!(self.location, Location::Rtsp(_))
    }

    /// 어디에 있는 것인지. 서버의 것은 그 안의 경로다. 계정과 질의는 뺀다
    pub fn place(&self) -> String {
        match (&self.origin, &self.location) {
            (Some(o), _) => format!("/{}", readable(&decode(o.path.trim_matches('/')))),
            (_, Location::File(p)) => std::path::absolute(p).unwrap_or(p.clone()).display().to_string(),
            _ => Self::at(self.location.clone()).display_name(),
        }
    }

    /// 화면과 로그에 쓰는 이름 — 주소 안의 계정과 질의(토큰)는 뺀다
    pub fn display_name(&self) -> String {
        if let Some(t) = &self.title {
            return t.clone();
        }
        if let Some(o) = &self.origin {
            return readable(&decode(o.path.trim_end_matches('/').rsplit('/').next().unwrap_or("")));
        }
        match &self.location {
            Location::File(p) => file_name(p),
            Location::Text(_) => String::new(),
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
pub fn readable(n: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(n) {
        return s.into();
    }
    let (s, _, bad) = encoding_rs::EUC_KR.decode(n);
    if bad { String::from_utf8_lossy(n).into_owned() } else { s.into_owned() }
}
fn file_name(p: &std::path::Path) -> String {
    let n = p.file_name().unwrap_or(p.as_os_str());
    #[cfg(unix)]
    return readable(std::os::unix::ffi::OsStrExt::as_bytes(n));
    #[cfg(not(unix))]
    n.to_string_lossy().into_owned()
}

/// 퍼센트 인코딩. `slash` 면 / 는 남긴다
pub fn encode(b: &[u8], slash: bool) -> String {
    b.iter().fold(String::new(), |mut s, &c| {
        if c.is_ascii_alphanumeric() || b"-_.~".contains(&c) || (slash && c == b'/') {
            s.push(c as char);
        } else {
            s.push_str(&format!("%{c:02X}"));
        }
        s
    })
}
pub fn decode(s: &str) -> Vec<u8> {
    let (b, mut out, mut i) = (s.as_bytes(), vec![], 0);
    while i < b.len() {
        let hex = |k: usize| b.get(k).and_then(|c| (*c as char).to_digit(16));
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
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

// 비밀번호가 로그로 새지 않게
impl std::fmt::Debug for Media {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Media({})", self.display_name())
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
    /// 계정이나 비밀번호가 맞지 않음
    Auth,
    /// 열 수 없음(없는 파일·연결 실패)
    Open,
    /// 형식이나 코덱을 모름
    Format,
    /// 자막을 열 수 없음 — 영상은 그대로 나온다
    Subtitle,
    /// 서버가 파일의 중간부터 주지 않아 볼 수 없음(색인이 끝에 있는 mp4)
    NoSeek,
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

/// 함께 넣은 FFmpeg 은 인증서를 데비안·우분투의 자리에서만 찾는다. 다른 배포판이면 그 자리를 알려 준다
pub fn ca_file() -> Option<&'static str> {
    if !cfg!(target_os = "linux") || std::path::Path::new("/etc/ssl/certs/ca-certificates.crt").exists() {
        return None;
    }
    ["/etc/pki/tls/certs/ca-bundle.crt", "/etc/ssl/ca-bundle.pem", "/etc/ssl/cert.pem"].into_iter().find(|p| std::path::Path::new(p).exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_addresses() {
        assert!(Media::parse(" /a/b c.mkv ").unwrap() == Media::file("/a/b c.mkv"));
        assert!(Media::file("/a/b.KO.SMI").is_subtitle() && !Media::file("/a/srt").is_subtitle() && !Media::file("/a/b.mkv").is_subtitle());
        assert!(Media::parse("RTSP://cam/1").unwrap().is_live());
        assert!(matches!(Media::parse("https://h/v.mp4").unwrap().location, Location::Http(_)));
        for bad in ["", "edl://x", "lavfi://y", "rtsp://", "http://a\nb"] {
            assert_eq!(Media::parse(bad).unwrap_err().kind, ErrorKind::BadAddress, "{bad:?}");
        }
    }

    #[test]
    fn hides_secrets() {
        let m = Media::parse("rtsp://admin:p@ss@cam:554/live?token=abc").unwrap();
        assert_eq!(m.display_name(), "rtsp://cam:554/live");
        let d = format!("{m:?}");
        assert!(!d.contains("p@ss") && !d.contains("abc"), "{d}");
        assert_eq!(m.address().unwrap(), b"rtsp://admin:p@ss@cam:554/live?token=abc");
        assert!(m.has_credentials() && !Media::parse("https://h/a@b.mp4").unwrap().has_credentials());
    }

    #[test]
    fn puts_credentials_in_the_engine_address_only() {
        let mut m = Media::parse("https://h/dav/a%20b.mp4").unwrap();
        m.credentials = Some(Credentials { user: "가@b".into(), password: "p:/?#%".into() });
        m.origin = Some(Origin { library: "1".into(), path: "a%20b.mp4".into() });
        assert_eq!(m.address().unwrap(), b"https://%EA%B0%80%40b:p%3A%2F%3F%23%25@h/dav/a%20b.mp4");
        assert_eq!((m.display_name().as_str(), m.has_credentials()), ("a b.mp4", true));
        assert_eq!(format!("{m:?}"), "Media(a b.mp4)");
    }

    #[test]
    fn percent_coding() {
        assert_eq!(decode("a%2Fb%zz%4"), b"a/b%zz%4");
        let odd = b"/\xbf\xb5 1.mkv";
        assert_eq!((encode(odd, true).as_str(), decode(&encode(odd, true))), ("/%BF%B5%201.mkv", odd.to_vec()));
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
