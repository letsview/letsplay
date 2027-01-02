use crate::bad;
use lp_core::{decode, PlayError};

/// 이 크레이트가 여는 방식
pub const SCHEMES: [&str; 4] = ["smb", "sftp", "ftp", "ftps"];

#[derive(Debug, PartialEq)]
pub struct Address {
    pub scheme: &'static str,
    /// [IPv6] 의 괄호는 뗀 것
    pub host: String,
    pub port: u16,
    /// 맨 위로 삼을 폴더. 앞뒤의 / 는 없다. 안 적었으면 None — SFTP·FTP 는 로그인한 폴더에서 시작한다
    pub path: Option<Vec<u8>>,
}

impl Address {
    pub fn parse(url: &str) -> Result<Self, PlayError> {
        let (scheme, rest) = url.trim().split_once("://").ok_or_else(|| bad("서버 주소가 없음"))?;
        let scheme = SCHEMES.into_iter().find(|s| s.eq_ignore_ascii_case(scheme)).ok_or_else(|| bad("지원하지 않는 주소 방식"))?;
        let (host, path) = rest.split_once('/').map_or((rest, None), |(h, p)| (h, Some(p)));
        if host.contains('@') {
            return Err(bad("계정은 주소가 아니라 계정 칸에 넣으세요"));
        }
        let (name, port) = match host.rsplit_once(':').filter(|(h, _)| !h.contains(':') || h.ends_with(']')) {
            Some((h, p)) => (h, Some(p)),
            None => (host, None),
        };
        let port = match port {
            Some(p) => p.parse::<u16>().ok().filter(|n| *n > 0 && p.bytes().all(|b| b.is_ascii_digit())).ok_or_else(|| bad("포트는 1 ~ 65535 의 숫자로 넣으세요"))?,
            None => match scheme {
                "smb" => 445,
                "sftp" => 22,
                _ => 21,
            },
        };
        let name = name.strip_prefix('[').and_then(|n| n.strip_suffix(']')).unwrap_or(name);
        if name.is_empty() || name.contains(|c: char| c.is_whitespace() || c.is_control()) {
            return Err(bad("서버 주소가 없음"));
        }
        let path = path.map(|p| decode(p.trim_matches('/')));
        if path.as_ref().is_some_and(|p| p.iter().any(|c| matches!(c, 0 | b'\r' | b'\n')) || p.split(|c| *c == b'/').any(|s| s == b".." || s == b".")) {
            return Err(bad("쓸 수 없는 경로"));
        }
        Ok(Self { scheme, host: name.into(), port, path })
    }

    /// 접속할 곳
    pub fn target(&self) -> String {
        if self.host.contains(':') { format!("[{}]:{}", self.host, self.port) } else { format!("{}:{}", self.host, self.port) }
    }
}

/// `a` 아래의 `b`. 어느 쪽이든 비어 있을 수 있다
pub fn join(a: &[u8], b: &[u8]) -> Vec<u8> {
    match (a, b) {
        ([], x) | (x, []) => x.to_vec(),
        _ if a.ends_with(b"/") => [a, b].concat(),
        _ => [a, b"/", b].concat(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_addresses() {
        let a = Address::parse(" SMB://nas/영상/%BF%B5/ ").unwrap();
        assert_eq!((a.scheme, a.target().as_str(), a.path), ("smb", "nas:445", Some(["영상/".as_bytes(), b"\xbf\xb5"].concat())));
        let a = Address::parse("sftp://[::1]:2222").unwrap();
        assert_eq!((a.host.as_str(), a.target().as_str(), a.path), ("::1", "[::1]:2222", None));
        // / 만 적으면 로그인한 폴더가 아니라 맨 위
        assert_eq!(Address::parse("ftp://h/").unwrap().path, Some(vec![]));
        assert_eq!((Address::parse("ftps://h").unwrap().port, Address::parse("sftp://h").unwrap().port), (21, 22));
        for u in ["", "h/a", "http://h", "smb://", "smb:///a", "sftp://u:p@h", "ftp://h:0", "ftp://h:+1", "ftp://h:x/", "ftp://h/a%0d%0ax", "smb://h/a/../b"] {
            assert!(Address::parse(u).is_err(), "{u}");
        }
        assert_eq!((join(b"", b"a"), join(b"/", b"a"), join(b"/b", b"a"), join(b"/b", b"")), (b"a".to_vec(), b"/a".to_vec(), b"/b/a".to_vec(), b"/b".to_vec()));
    }
}
