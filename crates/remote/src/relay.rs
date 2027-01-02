//! 앱 안의 작은 http 서버. 엔진이 부르면 서버의 파일을 읽어 건넨다.
//! 이 컴퓨터 안(127.0.0.1)에서만 받고, 켤 때마다 바뀌는 열쇠가 주소에 있어야 답한다 — 다른 프로그램이 등록한 서버를 들여다보지 못하게.
use crate::{failed, missing, Store};
use lp_core::{decode, encode, ErrorKind, PlayError};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

struct Relay {
    /// http://127.0.0.1:포트
    at: String,
    key: String,
    stores: Mutex<HashMap<String, Arc<dyn Store>>>,
}

/// 시스템의 프록시 설정이 앱 안의 주소까지 밖으로 보내지 않게 한다(FFmpeg 은 환경 변수를 본다).
/// 다른 스레드가 뜨기 전에 부른다
pub fn spare_proxy() {
    for name in ["no_proxy", "NO_PROXY"] {
        let old = std::env::var(name).unwrap_or_default();
        if old != "*" && !old.split(',').any(|h| h.trim() == "127.0.0.1") {
            std::env::set_var(name, if old.is_empty() { "127.0.0.1".into() } else { format!("{old},127.0.0.1") });
        }
    }
}

fn relay() -> Result<Arc<Relay>, PlayError> {
    static ONE: OnceLock<Mutex<Option<Arc<Relay>>>> = OnceLock::new();
    let mut one = ONE.get_or_init(Mutex::default).lock().unwrap();
    if let Some(r) = &*one {
        return Ok(r.clone());
    }
    let cannot = |e: String| failed(format!("재생 통로를 열지 못함: {e}"));
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| cannot(e.to_string()))?;
    let mut key = [0; 16];
    getrandom::fill(&mut key).map_err(|e| cannot(e.to_string()))?;
    let at = l.local_addr().map_err(|e| cannot(e.to_string()))?;
    let r = Arc::new(Relay { at: format!("http://{at}"), key: key.iter().map(|b| format!("{b:02x}")).collect(), stores: Mutex::default() });
    let mine = r.clone();
    std::thread::Builder::new()
        .name("relay".into())
        .spawn(move || {
            for s in l.incoming() {
                let Ok(s) = s else {
                    std::thread::sleep(Duration::from_millis(50)); // 열 수 있는 수가 찼을 때 헛돌지 않게
                    continue;
                };
                let r = mine.clone();
                let _ = std::thread::Builder::new().name("relay".into()).spawn(move || r.serve(s));
            }
        })
        .map_err(|e| cannot(e.to_string()))?;
    *one = Some(r.clone());
    Ok(r)
}

/// 엔진에 줄 주소. 같은 서버를 고쳐 다시 열었으면 그 뒤로는 새것에서 읽는다
pub fn address(id: &str, store: &Arc<dyn Store>, path: &[u8]) -> Result<String, PlayError> {
    let r = relay()?;
    r.stores.lock().unwrap().insert(id.into(), store.clone());
    Ok(format!("{}/{}/{}/{}", r.at, r.key, encode(id.as_bytes(), false), encode(path, true)))
}

struct Asked {
    head: bool,
    path: String,
    /// bytes=처음-끝(끝도 들어간다)
    range: Option<(u64, Option<u64>)>,
}

fn hear(s: &TcpStream) -> Option<Asked> {
    s.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
    let mut r = BufReader::new(s).take(32 << 10);
    let mut line = || {
        let mut l = vec![];
        r.read_until(b'\n', &mut l).ok().filter(|n| *n > 0)?;
        Some(String::from_utf8_lossy(&l).trim_end().to_string())
    };
    let first = line()?;
    let mut first = first.split(' ');
    let (method, path) = (first.next()?, first.next()?.to_string());
    let head = match method {
        "GET" => false,
        "HEAD" => true,
        _ => return None,
    };
    let mut range = None;
    loop {
        let l = line()?;
        if l.is_empty() {
            return Some(Asked { head, path, range });
        }
        if let Some((_, v)) = l.split_once(':').filter(|(n, _)| n.eq_ignore_ascii_case("range")) {
            // 끝에서부터(-n)나 여럿은 모른 체한다 — 전체를 주면 된다
            range = v.trim().strip_prefix("bytes=").and_then(|v| v.split_once('-')).and_then(|(a, b)| Some((a.parse().ok()?, if b.is_empty() { None } else { Some(b.parse().ok()?) })));
        }
    }
}

fn say(mut s: &TcpStream, status: &str, extra: &str, length: u64) -> std::io::Result<()> {
    s.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n{extra}\r\n").as_bytes())
}

impl Relay {
    fn serve(&self, s: TcpStream) {
        let _ = s.set_nodelay(true);
        let Some(q) = hear(&s) else { return };
        let _ = self.answer(&s, &q);
    }

    fn find(&self, path: &str) -> Option<(Arc<dyn Store>, Vec<u8>)> {
        let (id, path) = path.strip_prefix('/')?.strip_prefix(self.key.as_str())?.strip_prefix('/')?.split_once('/')?;
        let id = String::from_utf8(decode(id)).ok()?;
        Some((self.stores.lock().unwrap().get(&id)?.clone(), crate::clean(path).ok()?))
    }

    fn answer(&self, mut s: &TcpStream, q: &Asked) -> std::io::Result<()> {
        let from = q.range.map_or(0, |(a, _)| a);
        let (store, path) = match self.find(&q.path) {
            Some(x) => x,
            None => return say(s, "404 Not Found", "", 0),
        };
        let mut o = match store.open(&path, from) {
            Ok(o) => o,
            Err(e) => {
                let status = if e.kind == ErrorKind::Auth { "401 Unauthorized" } else if e == missing() { "404 Not Found" } else { "502 Bad Gateway" };
                return say(s, status, "", 0);
            }
        };
        let size = o.size;
        if q.range.is_some() && from >= size {
            return say(s, "416 Range Not Satisfiable", &format!("Content-Range: bytes */{size}\r\n"), 0);
        }
        let end = q.range.and_then(|(_, b)| b).map_or(size, |b| b.saturating_add(1).min(size)).max(from);
        let kind = "Accept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\n";
        match q.range {
            Some(_) if end > from => say(s, "206 Partial Content", &format!("{kind}Content-Range: bytes {from}-{}/{size}\r\n", end - 1), end - from)?,
            Some(_) => return say(s, "416 Range Not Satisfiable", &format!("Content-Range: bytes */{size}\r\n"), 0),
            None => say(s, "200 OK", kind, size)?,
        }
        if q.head {
            return Ok(());
        }
        // 서버 쪽이 끊기면(오래 멈춰 두었거나 잠깐 끊김) 그 자리부터 다시 연다. 다시 열고도 한 바이트도 못 얻으면
        // 약속한 것보다 짧게 닫는다 — 플레이어가 끊긴 것을 알고 다시 연결한다
        let (mut at, mut stuck, mut buf) = (from, false, vec![0; 64 << 10]);
        while at < end {
            let want = buf.len().min((end - at).min(usize::MAX as u64) as usize);
            match o.body.read(&mut buf[..want]) {
                Ok(n) if n > 0 => {
                    s.write_all(&buf[..n])?;
                    (at, stuck) = (at + n as u64, false);
                }
                _ if stuck => break,
                _ => {
                    stuck = true;
                    o.body = Box::new(std::io::empty()); // 먼저 놓아야 접속 수를 한 대로 세는 서버에 다시 들어간다
                    match store.open(&path, at) {
                        Ok(n) if n.size == size => o = n,
                        _ => break,
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::shelf;

    fn ask(url: &str, method: &str, extra: &str) -> (String, Vec<u8>) {
        let (host, path) = url.strip_prefix("http://").unwrap().split_once('/').unwrap();
        let mut s = TcpStream::connect(host).unwrap();
        s.write_all(format!("{method} /{path} HTTP/1.1\r\nHost: {host}\r\n{extra}\r\n").as_bytes()).unwrap();
        let mut b = vec![];
        s.read_to_end(&mut b).unwrap();
        let i = b.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(0);
        (String::from_utf8_lossy(&b[..i]).into_owned(), b.split_off((i + 4).min(b.len())))
    }

    #[test]
    fn hands_over_any_part() {
        let s = shelf(300_000, usize::MAX);
        let u = address("가/1", &(s.clone() as Arc<dyn Store>), "영상 1.mkv".as_bytes()).unwrap();
        let (h, b) = ask(&u, "GET", "");
        assert!(h.starts_with("HTTP/1.1 200") && h.contains("Accept-Ranges: bytes") && b == s.data, "{h}");
        let (h, b) = ask(&u, "GET", "range: bytes=1000-\r\n");
        assert!(h.starts_with("HTTP/1.1 206") && h.contains("bytes 1000-299999/300000") && b == s.data[1000..], "{h}");
        let (h, b) = ask(&u, "GET", "Range: bytes=5-9\r\n");
        assert!(h.contains("Content-Length: 5") && h.contains("bytes 5-9/300000") && b == s.data[5..10], "{h}");
        let (h, b) = ask(&u, "HEAD", "");
        assert!(h.contains("Content-Length: 300000") && b.is_empty());
        for r in ["300000-", "9-5"] {
            assert!(ask(&u, "GET", &format!("Range: bytes={r}\r\n")).0.starts_with("HTTP/1.1 416"), "{r}");
        }
    }

    #[test]
    fn goes_on_where_the_server_dropped() {
        let s = shelf(1000, 300);
        let u = address("2", &(s.clone() as Arc<dyn Store>), b"a.mkv").unwrap();
        assert!(ask(&u, "GET", "").1 == s.data);
        assert_eq!(*s.opened.lock().unwrap(), [0, 300, 600, 900]);
        // 더는 안 주면 짧게 닫는다
        let s = shelf(1000, 0);
        let (h, b) = ask(&address("3", &(s.clone() as Arc<dyn Store>), b"a.mkv").unwrap(), "GET", "");
        assert!(h.contains("Content-Length: 1000") && b.is_empty() && s.opened.lock().unwrap().len() == 2);
    }

    #[test]
    fn answers_only_to_the_key() {
        let s: Arc<dyn Store> = shelf(10, 10);
        let u = address("4", &s, b"a.mkv").unwrap();
        let key = u.split('/').nth(3).unwrap();
        assert_eq!(key.len(), 32);
        for bad in [u.replace(key, &"0".repeat(32)), u.replace(key, ""), u.replace("/4/", "/5/"), u.replace("a.mkv", "../a.mkv"), address("4", &s, b"no").unwrap()] {
            assert!(ask(&bad, "GET", "").0.starts_with("HTTP/1.1 404"), "{bad}");
        }
        assert!(ask(&address("4", &s, b"locked").unwrap(), "GET", "").0.starts_with("HTTP/1.1 401"));
        assert!(ask(&u, "POST", "").0.is_empty());
    }
}
