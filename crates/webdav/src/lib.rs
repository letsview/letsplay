//! WebDAV 폴더를 훑는다. 재생은 엔진이 http(s) 로 직접 한다.
use lp_core::*;
use std::io::Read;
use std::time::Duration;

pub struct WebDav {
    id: String,
    /// scheme://host[:port] — 끝에 / 없음
    root: String,
    /// 등록한 폴더의 원래 바이트. / 로 시작하고 끝난다
    base: Vec<u8>,
    who: Option<Credentials>,
    /// 이름이 . 으로 시작하는 것도 보인다
    hidden: bool,
    agent: ureq::Agent,
}

fn bad(m: impl Into<String>) -> PlayError {
    PlayError::new(ErrorKind::BadAddress, m)
}

impl WebDav {
    /// `id` 는 [`Origin::library`] 에 적힌다
    pub fn new(id: &str, url: &str, who: Option<Credentials>) -> Result<Self, PlayError> {
        let url = url.trim();
        let (scheme, rest) = url.split_once("://").ok_or_else(|| bad("http:// 나 https:// 로 시작하는 주소를 넣으세요"))?;
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return Err(bad("http:// 나 https:// 로 시작하는 주소를 넣으세요"));
        }
        let rest = rest.split(['?', '#']).next().unwrap_or("");
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        if host.is_empty() || host.contains(char::is_whitespace) {
            return Err(bad("서버 주소가 없음"));
        }
        if host.contains('@') {
            return Err(bad("계정은 주소가 아니라 계정 칸에 넣으세요"));
        }
        // [IPv6]:포트 도 있다
        if let Some((_, port)) = host.rsplit_once(':').filter(|(h, _)| !h.contains(':') || h.ends_with(']')) {
            if !port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().map_or(true, |p| p == 0) {
                return Err(bad("포트는 1 ~ 65535 의 숫자로 넣으세요"));
            }
        }
        let mut base = vec![b'/'];
        base.extend(decode(path.trim_matches('/')));
        if base.len() > 1 {
            base.push(b'/');
        }
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .redirects(0) // 비밀번호를 다른 서버로 보내지 않는다
            .try_proxy_from_env(true)
            .build();
        Ok(Self { id: id.into(), root: format!("{scheme}://{host}"), base, who: who.filter(|c| !c.user.is_empty()), hidden: false, agent })
    }
    pub fn show_hidden(mut self, yes: bool) -> Self {
        self.hidden = yes;
        self
    }

    fn ask(&self, method: &str, path: &str) -> Result<ureq::Request, PlayError> {
        let q = self.agent.request(method, &self.url(path)?);
        Ok(match &self.who {
            Some(c) => {
                use base64::Engine;
                q.set("Authorization", &format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", c.user, c.password))))
            }
            None => q,
        })
    }
    fn url(&self, path: &str) -> Result<String, PlayError> {
        let raw = decode(path);
        if raw.split(|c| *c == b'/').any(|s| s == b".." || s == b".") || raw.starts_with(b"/") {
            return Err(bad("쓸 수 없는 경로"));
        }
        Ok(format!("{}{}{}", self.root, encode(&self.base, true), encode(&raw, true)))
    }
}

const ASK: &str = r#"<?xml version="1.0" encoding="utf-8"?><D:propfind xmlns:D="DAV:"><D:prop><D:resourcetype/><D:getcontentlength/></D:prop></D:propfind>"#;

impl Library for WebDav {
    fn list(&self, folder: &str) -> Result<Vec<Entry>, PlayError> {
        let folder = folder.trim_end_matches('/');
        // 끝에 / 를 붙여 묻는다(없으면 다른 주소로 보내는 서버가 많다)
        let at = if folder.is_empty() { String::new() } else { format!("{folder}/") };
        let q = self.ask("PROPFIND", &at)?.set("Depth", "1").set("Content-Type", "application/xml; charset=utf-8");
        let r = q.send_string(ASK).map_err(explain)?;
        match r.status() {
            207 => {}
            300..=399 => {
                let to = r.header("location").map(|l| l.split(['?', '#']).next().unwrap_or("").to_string()).unwrap_or_default();
                return Err(PlayError::new(ErrorKind::Open, format!("서버가 다른 주소로 안내함 — 그 주소로 등록하세요: {to}")));
            }
            _ => return Err(PlayError::new(ErrorKind::Open, "WebDAV 서버가 아님")),
        }
        let mut xml = vec![];
        r.into_reader().take(64 << 20).read_to_end(&mut xml).map_err(|e| PlayError::new(ErrorKind::Open, e.to_string()))?;
        let found = parse(&xml).map_err(|e| PlayError::new(ErrorKind::Open, format!("서버 응답을 읽을 수 없음: {e}")))?;
        let here = whereabouts([&self.base[..], &decode(&at)].concat(), &found);
        let mut v: Vec<Entry> = found.into_iter().filter_map(|f| self.entry(&here, &at, f)).collect();
        sort_entries(&mut v);
        Ok(v)
    }

    fn read(&self, path: &str, most: u64) -> Result<Vec<u8>, PlayError> {
        let r = self.ask("GET", path)?.call().map_err(explain)?;
        let mut b = vec![];
        let failed = |m: String| PlayError::new(ErrorKind::Open, m);
        if r.status() != 200 {
            return Err(failed(format!("서버의 응답 {}", r.status())));
        }
        r.into_reader().take(most + 1).read_to_end(&mut b).map_err(|e| failed(e.to_string()))?;
        if b.len() as u64 > most { Err(failed("너무 큰 파일".into())) } else { Ok(b) }
    }

    fn media(&self, path: &str) -> Result<Media, PlayError> {
        let mut m = Media::at(Location::Http(self.url(path)?));
        m.credentials = self.who.clone();
        m.origin = Some(Origin { library: self.id.clone(), path: path.into() });
        Ok(m)
    }
}

impl WebDav {
    /// `here` 는 서버가 말하는 이 폴더의 자리, `at` 은 우리가 물은 자리
    fn entry(&self, here: &[u8], at: &str, f: Found) -> Option<Entry> {
        let raw = f.path();
        let name = child(here, &raw)?;
        if name.starts_with(b".") && !self.hidden {
            return None;
        }
        let shown = readable(name);
        (f.folder || is_media_name(&shown) || is_subtitle_name(&shown)).then(|| Entry { name: shown, path: format!("{}{}", encode(&decode(at), true), encode(name, true)), folder: f.folder, size: f.size.filter(|_| !f.folder) })
    }
}

/// `here` 바로 아래에 있는 것의 이름
fn child<'a>(here: &[u8], raw: &'a [u8]) -> Option<&'a [u8]> {
    raw.strip_prefix(here).filter(|n| !n.is_empty() && !n.contains(&b'/'))
}
/// 프록시 뒤의 서버는 우리가 물은 것과 다른 자리로 답한다(/dav/ 를 물었는데 /files/me/ 로).
/// 물은 자리가 답에 전혀 없으면 답에서 가장 위에 있는 폴더를 이 폴더로 본다
fn whereabouts(asked: Vec<u8>, found: &[Found]) -> Vec<u8> {
    let me = asked.strip_suffix(b"/").unwrap_or(&asked);
    if found.iter().any(|f| f.path() == me || child(&asked, &f.path()).is_some()) {
        return asked;
    }
    match found.iter().filter(|f| f.folder).map(Found::path).min_by_key(Vec::len) {
        Some(p) => [&p[..], b"/"].concat(),
        None => asked,
    }
}

fn explain(e: ureq::Error) -> PlayError {
    match e {
        ureq::Error::Status(401, _) => PlayError::new(ErrorKind::Auth, "계정이나 비밀번호가 맞지 않음"),
        ureq::Error::Status(403, _) => PlayError::new(ErrorKind::Auth, "이 폴더를 볼 권한이 없음"),
        ureq::Error::Status(404, _) => PlayError::new(ErrorKind::Open, "서버에 그런 폴더가 없음 — 경로와 포트를 확인하세요"),
        ureq::Error::Status(405 | 501, _) => PlayError::new(ErrorKind::Open, "WebDAV 서버가 아님"),
        ureq::Error::Status(c, _) => PlayError::new(ErrorKind::Open, format!("서버 오류 {c}")),
        ureq::Error::Transport(t) => {
            let m = t.to_string();
            let why = if m.to_lowercase().contains("certificate") { "서버 인증서를 믿을 수 없음".into() } else { format!("서버에 연결하지 못함: {}", t.message().unwrap_or(&t.kind().to_string())) };
            PlayError::new(ErrorKind::Open, why)
        }
    }
}

#[derive(Default)]
struct Found {
    href: String,
    folder: bool,
    size: Option<u64>,
}

impl Found {
    /// href 는 전체 주소일 수도, 경로만일 수도 있다. 인코딩 방식도 서버마다 달라 푼 것으로 비교한다. 끝의 / 는 뗀다
    fn path(&self) -> Vec<u8> {
        let path = self.href.split_once("://").map_or(self.href.as_str(), |(_, r)| r.find('/').map_or("/", |i| &r[i..]));
        let mut raw = decode(path);
        if raw.ends_with(b"/") {
            raw.pop();
        }
        raw
    }
}

fn parse(xml: &[u8]) -> Result<Vec<Found>, quick_xml::Error> {
    use quick_xml::events::Event;
    let mut r = quick_xml::Reader::from_reader(xml);
    let (mut out, mut cur, mut tag, mut buf) = (vec![], None::<Found>, vec![], vec![]);
    loop {
        match r.read_event_into(&mut buf)? {
            Event::Start(e) => {
                tag = e.local_name().as_ref().to_ascii_lowercase();
                match tag.as_slice() {
                    b"response" => cur = Some(Found::default()),
                    b"collection" => cur.iter_mut().for_each(|f| f.folder = true),
                    _ => {}
                }
            }
            Event::Empty(e) if e.local_name().as_ref().eq_ignore_ascii_case(b"collection") => cur.iter_mut().for_each(|f| f.folder = true),
            Event::Text(t) => {
                if let Some(f) = &mut cur {
                    match tag.as_slice() {
                        b"href" if f.href.is_empty() => f.href = t.unescape()?.trim().into(),
                        b"getcontentlength" => f.size = t.unescape()?.trim().parse().ok().or(f.size),
                        _ => {}
                    }
                }
            }
            Event::End(e) => {
                tag.clear();
                if e.local_name().as_ref().eq_ignore_ascii_case(b"response") {
                    out.extend(cur.take());
                }
            }
            Event::Eof => return Ok(out),
            _ => {}
        }
        buf.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};

    /// 요청을 받을 때마다 준비한 답을 하나씩 준다. 받은 요청 머리를 돌려준다
    fn server(answers: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        let t = std::thread::spawn(move || {
            answers
                .into_iter()
                .map(|a| {
                    let (mut s, _) = l.accept().unwrap();
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let (mut head, mut len) = (String::new(), 0);
                    loop {
                        let mut line = String::new();
                        r.read_line(&mut line).unwrap();
                        if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                            len = n.trim().parse().unwrap();
                        }
                        if line.trim().is_empty() {
                            break;
                        }
                        head += &line;
                    }
                    r.read_exact(&mut vec![0; len]).unwrap();
                    s.write_all(a.as_bytes()).unwrap();
                    head
                })
                .collect()
        });
        (at, t)
    }
    fn answer(status: &str, extra: &str, body: &str) -> String {
        format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n{body}", body.len())
    }
    fn item(href: &str, folder: bool) -> String {
        let kind = if folder { "<D:collection/>" } else { "" };
        format!("<D:response><D:href>{href}</D:href><D:propstat><D:prop><lp1:resourcetype>{kind}</lp1:resourcetype><lp1:getcontentlength>7</lp1:getcontentlength></D:prop></D:propstat></D:response>")
    }

    #[test]
    fn lists_a_folder() {
        // 전체 주소·경로만, 소문자 %xx, &amp;, EUC-KR 이름이 섞인 답
        let items = [
            item("/dav/%EC%98%81%ED%99%94/", true),
            item("http://other/dav/%ec%98%81%ed%99%94/10%20&amp;%20b.mkv", false),
            item("/dav/영화/2.mkv", false),
            item("/dav/%EC%98%81%ED%99%94/%BF%B5%BB%F3.mp4", false),
            item("/dav/%EC%98%81%ED%99%94/sub/", true),
            item("/dav/%EC%98%81%ED%99%94/a.srt", false),
            item("/dav/%EC%98%81%ED%99%94/.trash/", true),
            item("/else/x.mkv", false),
        ];
        let xml = format!(r#"<?xml version="1.0"?><D:multistatus xmlns:D="DAV:" xmlns:lp1="DAV:">{}</D:multistatus>"#, items.concat());
        let (at, t) = server(vec![answer("207 Multi-Status", "", &xml)]);
        let d = WebDav::new("s1", &format!("{at}/dav/"), Some(Credentials { user: "u".into(), password: "p".into() })).unwrap();
        let v = d.list("%EC%98%81%ED%99%94").unwrap();
        assert_eq!(v.iter().map(|e| (e.name.as_str(), e.folder, e.size)).collect::<Vec<_>>(), [("sub", true, None), ("2.mkv", false, Some(7)), ("10 & b.mkv", false, Some(7)), ("a.srt", false, Some(7)), ("영상.mp4", false, Some(7))]);
        let m = d.media(&v[4].path).unwrap();
        assert!(m.address().unwrap().ends_with(b"/dav/%EC%98%81%ED%99%94/%BF%B5%BB%F3.mp4"));
        assert_eq!(m.display_name(), "영상.mp4");
        let head = &t.join().unwrap()[0];
        assert!(head.starts_with("PROPFIND /dav/%EC%98%81%ED%99%94/ ") && head.contains("Basic dTpw") && head.to_lowercase().contains("depth: 1"), "{head}");
    }

    #[test]
    fn follows_what_the_server_calls_the_folder() {
        let wrap = |i: &[String]| answer("207 Multi-Status", "", &format!(r#"<D:multistatus xmlns:D="DAV:" xmlns:lp1="DAV:">{}</D:multistatus>"#, i.concat()));
        // 프록시 뒤: /dav/ 로 물었는데 /files/me/ 로 답한다
        let (at, t) = server(vec![
            wrap(&[item("/files/me/", true), item("/files/me/%EC%98%81%ED%99%94/", true), item("/files/me/.secret/", true), item("/files/me/a.mkv", false)]),
            wrap(&[item("/files/me/%EC%98%81%ED%99%94/", true), item("/files/me/%EC%98%81%ED%99%94/b.mkv", false)]),
        ]);
        let d = WebDav::new("s", &format!("{at}/dav"), None).unwrap().show_hidden(true);
        let v = d.list("").unwrap();
        assert_eq!(v.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(), [".secret", "%EC%98%81%ED%99%94", "a.mkv"]);
        assert_eq!(d.list(&v[1].path).unwrap()[0].path, "%EC%98%81%ED%99%94/b.mkv");
        assert!(t.join().unwrap()[1].starts_with("PROPFIND /dav/%EC%98%81%ED%99%94/ "));
        // 빈 폴더와, 맨 위가 / 인 서버
        let (at, t) = server(vec![wrap(&[item("/", true)]), wrap(&[item("/", true), item("/v/", true)])]);
        let d = WebDav::new("s", &at, None).unwrap();
        assert!(d.list("").unwrap().is_empty());
        assert_eq!(d.list("").unwrap()[0].path, "v");
        t.join().unwrap();
    }

    #[test]
    fn reads_a_small_file() {
        let body = "자막";
        let ok = || answer("200 OK", "", body);
        let (at, t) = server(vec![ok(), ok(), answer("404 Not Found", "", "")]);
        let d = WebDav::new("s", &at, Some(Credentials { user: "u".into(), password: "p".into() })).unwrap();
        assert_eq!(d.read("a%20b.smi", 6).unwrap(), body.as_bytes());
        assert!(d.read("a.smi", 5).is_err() && d.read("없음.smi", 5).is_err() && d.read("../x", 5).is_err());
        let asked = t.join().unwrap();
        assert!(asked[0].starts_with("GET /a%20b.smi ") && asked[0].contains("Basic dTpw"), "{}", asked[0]);
    }

    #[test]
    fn explains_failures_and_does_not_follow() {
        let (at, t) = server(vec![
            answer("401 Unauthorized", "", ""),
            answer("302 Found", "Location: http://127.0.0.1:1/evil?x=1\r\n", ""),
            answer("200 OK", "", "<html>"),
            answer("207 Multi-Status", "", "<a></b>"),
        ]);
        let d = WebDav::new("s", &at, Some(Credentials { user: "u".into(), password: "p".into() })).unwrap();
        assert_eq!(d.list("").unwrap_err().kind, ErrorKind::Auth);
        let e = d.list("").unwrap_err();
        assert!(e.message.ends_with("http://127.0.0.1:1/evil"), "{e}");
        assert!(d.list("").unwrap_err().message.contains("WebDAV 서버가 아님"));
        assert!(d.list("").is_err());
        t.join().unwrap();
        assert!(d.list("").unwrap_err().message.contains("연결하지 못함"));
    }

    #[test]
    fn refuses_bad_addresses() {
        for u in ["", "ftp://h/", "http://", "https://u:p@h/", "h/dav", "http://h:/", "http://h:70000/", "http://h:abc/dav", "http://[::1]:0/"] {
            assert!(WebDav::new("s", u, None).is_err(), "{u}");
        }
        let d = WebDav::new("s", "HTTPS://h:8443/a b/?q", None).unwrap();
        assert_eq!(d.url("c.mkv").unwrap(), "https://h:8443/a%20b/c.mkv");
        assert!(WebDav::new("s", "http://[::1]/", None).is_ok() && WebDav::new("s", "http://[::1]:5005/영상", None).is_ok());
        for p in ["../x", "a/%2e%2e/x", "/x"] {
            assert!(d.media(p).is_err(), "{p}");
        }
    }
}
