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

    /// 엔진에 넘길 주소
    pub fn uri(&self) -> String {
        match &self.location {
            Location::File(p) => p.to_string_lossy().into_owned(),
            Location::Http(u) | Location::Rtsp(u) => u.clone(),
        }
    }

    pub fn is_live(&self) -> bool {
        matches!(self.location, Location::Rtsp(_))
    }

    /// 화면과 로그에 쓰는 이름 — 주소 안의 계정과 질의(토큰)는 뺀다
    pub fn display_name(&self) -> String {
        match &self.location {
            Location::File(p) => p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned(),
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
        assert_eq!(m.uri(), "rtsp://admin:p@ss@cam:554/live?token=abc");
    }
}
