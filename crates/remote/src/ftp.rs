//! FTP 와 FTPS(TLS). 접속 하나로 한 번에 한 가지만 할 수 있어, 파일을 읽는 동안에는 접속을 하나 더 쓴다
use crate::address::{join, Address};
use crate::line::IDLE;
use crate::{failed, missing, nameless, refused, unreachable, wrong_password, Item, Opened, Store};
use lp_core::{is_media_name, is_subtitle_name, readable, Credentials, PlayError};
use std::io::{self, Read};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use suppaftp::types::{FileType, Response};
use suppaftp::{Encoding, FtpError, RustlsConnector, RustlsFtpStream, Status, TlsConnector, TransferStream};

/// 명령과 이름의 원래 바이트를 그대로 지닌 글자. ASCII 가 아닌 바이트는 뜻 없는 글자(U+E0xx)로 바꿔 둔다
#[derive(Debug)]
struct Raw;
const MARK: u32 = 0xE000;
impl Encoding for Raw {
    fn decode(&self, b: &[u8]) -> String {
        text(b)
    }
    fn encode(&self, s: &str) -> io::Result<Vec<u8>> {
        Ok(bytes(s))
    }
}
fn text(b: &[u8]) -> String {
    b.iter().map(|&c| if c < 0x80 { c as char } else { char::from_u32(MARK + u32::from(c)).unwrap_or('?') }).collect()
}
fn bytes(s: &str) -> Vec<u8> {
    s.chars().flat_map(|c| match u32::from(c) {
        n @ 0xE080..=0xE0FF => vec![(n - MARK) as u8],
        _ => c.to_string().into_bytes(),
    }).collect()
}

struct Session {
    ftp: RustlsFtpStream,
    /// 로그인한 폴더
    home: Vec<u8>,
    /// MLSD 를 모르는 서버
    old: bool,
}
type Pool = Arc<Mutex<Vec<(Session, Instant)>>>;

pub struct Ftp {
    at: Address,
    who: Option<Credentials>,
    tls: Option<rustls::ClientConfig>,
    /// 쉬고 있는 접속
    pool: Pool,
}

enum Fail {
    Lost(String),
    Told(PlayError),
}
impl From<Fail> for PlayError {
    fn from(f: Fail) -> Self {
        match f {
            Fail::Lost(m) => unreachable(m),
            Fail::Told(e) => e,
        }
    }
}
fn explain(e: FtpError) -> Fail {
    match e {
        FtpError::UnexpectedResponse(r) => Fail::Told(match r.status {
            Status::NotAvailable => return Fail::Lost(said(&r)),
            Status::FileUnavailable | Status::BadFilename => missing(),
            Status::NotLoggedIn => wrong_password(),
            _ => failed(format!("서버 오류: {}", said(&r))),
        }),
        FtpError::SecureError(m) if m.to_lowercase().contains("certificate") => Fail::Told(failed("서버 인증서를 믿을 수 없음")),
        FtpError::ConnectionError(e) if e.to_string().to_lowercase().contains("certificate") => Fail::Told(failed("서버 인증서를 믿을 수 없음")),
        e => Fail::Lost(e.to_string()),
    }
}
fn said(r: &Response) -> String {
    readable(&r.body).trim().into()
}

/// 잇는 데와 답을 기다리는 데 기한을 둔다
fn dial(to: impl ToSocketAddrs) -> io::Result<TcpStream> {
    let mut last = io::Error::from(io::ErrorKind::NotFound);
    for a in to.to_socket_addrs()? {
        match TcpStream::connect_timeout(&a, Duration::from_secs(10)) {
            Ok(s) => {
                s.set_nodelay(true)?;
                s.set_read_timeout(Some(Duration::from_secs(20)))?;
                s.set_write_timeout(Some(Duration::from_secs(20)))?;
                return Ok(s);
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

impl Ftp {
    pub fn new(at: Address, who: Option<Credentials>) -> Result<Self, PlayError> {
        let tls = if at.scheme == "ftps" {
            let mut roots = rustls::RootCertStore::empty();
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().map_err(|e| failed(format!("시스템의 인증서를 읽지 못함: {e}")))?);
            #[allow(deprecated)] // 새 기본(aws-lc)은 C 컴파일러가 더 필요하다. WebDAV 도 ring 을 쓴다
            let c = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions().map_err(|e| failed(e.to_string()))?;
            Some(c.with_root_certificates(roots).with_no_client_auth())
        } else {
            None
        };
        Ok(Self { at, who, tls, pool: Pool::default() })
    }

    fn connect(&self) -> Result<Session, PlayError> {
        let s = dial((self.at.host.as_str(), self.at.port)).map_err(unreachable)?;
        // 데이터 접속이 바로 이 접속의 TLS 세션을 이어 쓰는지 보는 서버가 있다. 그래서 세션의 기억을 접속마다 따로 둔다
        let tls = |c: &rustls::ClientConfig| {
            let mut c = c.clone();
            c.resumption = rustls::client::Resumption::in_memory_sessions(8);
            RustlsConnector::from(Arc::new(c))
        };
        // 990 은 처음부터 암호화하는 옛 방식의 자리다
        let ftp = match &self.tls {
            Some(c) if self.at.port == 990 => RustlsFtpStream::connect_secure_implicit_with_stream(s, tls(c), &self.at.host).and_then(|mut f| {
                f.custom_command("PBSZ 0", &[Status::CommandOk])?;
                f.custom_command("PROT P", &[Status::CommandOk])?;
                Ok(f)
            }),
            Some(c) => RustlsFtpStream::connect_with_stream(s).and_then(|f| f.into_secure(tls(c), &self.at.host)).map_err(|e| match e {
                FtpError::UnexpectedResponse(r) => FtpError::SecureError(format!("no tls: {}", said(&r))),
                e => e,
            }),
            None => RustlsFtpStream::connect_with_stream(s),
        };
        let mut ftp = ftp.map_err(|e| match e {
            FtpError::SecureError(m) if m.starts_with("no tls") => failed("서버가 암호화(FTPS)를 받지 않음"),
            e => explain(e).into(),
        })?.passive_stream_builder(|a: SocketAddr| dial(a).map_err(FtpError::ConnectionError));
        ftp.set_encoding(Raw);
        // 서버가 알려 준 주소 대신 접속한 그 서버로 잇는다(공유기 뒤의 서버는 안쪽 주소를 댄다)
        if ftp.get_ref().peer_addr().is_ok_and(|a| a.is_ipv6()) {
            ftp.set_mode(suppaftp::Mode::ExtendedPassive);
        } else {
            ftp.set_passive_nat_workaround(true);
        }
        let (user, password) = self.who.as_ref().map_or(("anonymous", "anonymous@"), |c| (&c.user, &c.password));
        ftp.login(text(user.as_bytes()), text(password.as_bytes())).map_err(|e| match e {
            FtpError::UnexpectedResponse(r) if self.tls.is_none() && ["tls", "ssl", "encrypt", "secure"].iter().any(|w| said(&r).to_lowercase().contains(w)) => refused("이 서버는 암호화된 접속(FTPS)만 받습니다"),
            FtpError::UnexpectedResponse(r) if matches!(r.status, Status::NotLoggedIn | Status::InvalidCredentials) => if self.who.is_some() { wrong_password() } else { nameless() },
            e => explain(e).into(),
        })?;
        let _ = ftp.opts("UTF8", Some("ON")); // 몰라도 된다
        ftp.transfer_type(FileType::Binary).map_err(explain)?;
        let home = ftp.pwd().map_or_else(|_| b"/".to_vec(), |p| bytes(&p));
        Ok(Session { ftp, home, old: false })
    }

    /// 쉬는 접속으로, 없으면 새로 이어 `job` 을 한다. 쉬던 것이 죽어 있었으면 새로 이어 한 번 더.
    /// `job` 은 접속을 다시 쓸 수 있으면 돌려준다
    fn go<T>(&self, job: impl Fn(Session) -> Result<(T, Option<Session>), Fail>) -> Result<T, PlayError> {
        loop {
            let rested = {
                let mut p = self.pool.lock().unwrap();
                p.retain(|(_, t)| t.elapsed() < IDLE);
                p.pop()
            };
            let old = rested.is_some();
            let s = match rested {
                Some((s, _)) => s,
                None => self.connect()?,
            };
            match job(s) {
                Err(Fail::Lost(_)) if old => self.pool.lock().unwrap().clear(),
                r => {
                    let (t, s) = r?;
                    if let Some(s) = s {
                        rest(&self.pool, s);
                    }
                    return Ok(t);
                }
            }
        }
    }

    fn full(&self, s: &Session, path: &[u8]) -> Vec<u8> {
        match &self.at.path {
            Some(p) => join(&[b"/", &p[..]].concat(), path),
            None => join(&s.home, path),
        }
    }
}

fn rest(pool: &Pool, s: Session) {
    let mut p = pool.lock().unwrap();
    p.retain(|(_, t)| t.elapsed() < IDLE);
    if p.len() < 2 {
        p.push((s, Instant::now()));
    }
    drop(p);
    // 다시 안 쓰면 끊는다
    let pool = Arc::downgrade(pool);
    crate::line::start(async move {
        tokio::time::sleep(IDLE + Duration::from_secs(1)).await;
        if let Some(p) = pool.upgrade() {
            p.lock().unwrap().retain(|(_, t)| t.elapsed() < IDLE);
        }
    });
}

/// 목록을 통째로 받는다. TLS 를 제대로 닫지 않는 서버가 있어, 끝까지 왔는지는 뒤따르는 답(226)으로 본다
fn listing(s: &mut Session, command: &str) -> Result<Vec<u8>, FtpError> {
    let (_, t) = s.ftp.custom_data_command(command, &[Status::AboutToSend, Status::AlreadyOpen])?;
    let (mut t, mut b) = (t.take(64 << 20), vec![]);
    match t.read_to_end(&mut b) {
        Err(e) if e.kind() != io::ErrorKind::UnexpectedEof => return Err(FtpError::ConnectionError(e)),
        _ => {}
    }
    t.into_inner().finish()?;
    Ok(b)
}

fn list(s: &mut Session, folder: &[u8], hidden: bool) -> Result<Vec<Item>, Fail> {
    s.ftp.cwd(text(folder)).map_err(explain)?;
    if !s.old {
        match listing(s, "MLSD") {
            Ok(b) => return Ok(lines(&b).filter_map(mlsd).collect()),
            Err(FtpError::UnexpectedResponse(r)) if matches!(r.status, Status::BadCommand | Status::BadArguments | Status::NotImplemented | Status::NotImplementedParameter) => s.old = true,
            Err(e) => return Err(explain(e)),
        }
    }
    // 숨긴 것을 감추는 서버가 있어 -a 로 묻는다. 그것을 폴더 이름으로 아는 서버면 그냥 묻는다
    let b = match if hidden { listing(s, "LIST -a") } else { listing(s, "LIST") } {
        Err(FtpError::UnexpectedResponse(_)) if hidden => listing(s, "LIST"),
        r => r,
    };
    match b {
        Ok(b) => Ok(lines(&b).filter_map(classic).collect()),
        // 빈 폴더를 이렇게 답하는 서버가 있다
        Err(FtpError::UnexpectedResponse(r)) if r.status == Status::RequestFileActionIgnored => Ok(vec![]),
        Err(e) => Err(explain(e)),
    }
}

fn lines(b: &[u8]) -> impl Iterator<Item = &[u8]> {
    b.split(|c| *c == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l)).filter(|l| !l.is_empty())
}

/// `type=file;size=7; 이름`
fn mlsd(l: &[u8]) -> Option<Item> {
    let i = l.iter().position(|c| *c == b' ')?;
    let (facts, name) = (String::from_utf8_lossy(&l[..i]).to_lowercase(), l[i + 1..].to_vec());
    let fact = |n: &str| facts.split(';').find_map(|f| f.strip_prefix(n)?.strip_prefix('='));
    let folder = match fact("type")? {
        "cdir" | "pdir" => return None,
        "dir" => true,
        "file" => false,
        _ => return Some(link(name)), // OS.unix=symlink 등
    };
    Some(Item { name, folder, size: fact("size").and_then(|s| s.parse().ok()), hidden: false })
}

/// 사람이 보라고 만든 목록. 유닉스의 ls 꼴과 윈도우의 dir 꼴
fn classic(l: &[u8]) -> Option<Item> {
    let mut words = vec![];
    let mut i = 0;
    while i < l.len() {
        if l[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let end = l[i..].iter().position(u8::is_ascii_whitespace).map_or(l.len(), |n| i + n);
        words.push((&l[i..end], end));
        i = end;
    }
    let word = |i: usize| words.get(i).map_or(&b""[..], |w| w.0);
    let digits = |w: &[u8]| !w.is_empty() && w.iter().all(u8::is_ascii_digit);
    // 이름은 앞의 칸 다음부터 끝까지. 이름이 빈칸으로 시작할 수 있어 하나만 뗀다
    let after = |i: usize| words.get(i).and_then(|w| l.get(w.1 + 1..)).filter(|n| !n.is_empty()).map(<[u8]>::to_vec);
    if word(0).first().is_some_and(u8::is_ascii_digit) {
        // 01-02-27  10:00AM  <DIR>  이름
        let size = word(2);
        let name = after(2).map(|n| n.trim_ascii_start().to_vec())?;
        return match size {
            b"<DIR>" | b"<JUNCTION>" | b"<SYMLINKD>" => Some(Item { name, folder: true, size: None, hidden: false }),
            _ if digits(size) => Some(Item { name, folder: false, size: std::str::from_utf8(size).ok()?.parse().ok(), hidden: false }),
            _ => None,
        };
    }
    let kind = *word(0).first().filter(|c| b"-dl".contains(c) && word(0).len() >= 10)?;
    // 그룹 칸이 없는 서버도 있어 크기와 날짜의 꼴로 자리를 찾는다
    let clock = |w: &[u8]| w.contains(&b':') && w[0].is_ascii_digit();
    let at = (2..words.len()).find(|&i| digits(word(i)) && ((clock(word(i + 3)) || (digits(word(i + 3)) && word(i + 3).len() == 4)) && !clock(word(i + 2))))
        .map(|i| (i, i + 3))
        .or_else(|| (2..words.len()).find(|&i| digits(word(i)) && word(i + 1).len() == 10 && word(i + 1)[4] == b'-' && clock(word(i + 2))).map(|i| (i, i + 2)))?;
    let name = after(at.1)?;
    match kind {
        b'l' => Some(link(name.windows(4).position(|w| w == b" -> ").map_or(&name[..], |i| &name[..i]).to_vec())),
        k => Some(Item { name, folder: k == b'd', size: std::str::from_utf8(word(at.0)).ok()?.parse().ok(), hidden: false }),
    }
}
/// 가리키는 것이 무엇인지 알려 주지 않아 이름으로 짐작한다
fn link(name: Vec<u8>) -> Item {
    let n = readable(&name);
    Item { folder: !is_media_name(&n) && !is_subtitle_name(&n), name, size: None, hidden: false }
}

/// 받는 중인 파일. 놓으면 전송을 끝내고, 접속이 멀쩡하면 다음에 다시 쓴다
struct Body {
    data: Option<TransferStream<<RustlsConnector as TlsConnector>::Stream>>,
    s: Option<Session>,
    pool: Pool,
}
impl Read for Body {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.data.as_mut().map_or(Ok(0), |d| d.read(b))
    }
}
impl Drop for Body {
    fn drop(&mut self) {
        let (Some(d), Some(mut s)) = (self.data.take(), self.s.take()) else { return };
        let _ = s.ftp.get_ref().set_read_timeout(Some(Duration::from_secs(3)));
        let clean = match d.finish() {
            Ok(()) => true,
            // 도중에 그만두면 426 이라고 한다. 답을 하나 더 하는 서버도 있어, 다음 물음에 제 답이 오는지 보고 다시 쓴다
            Err(FtpError::UnexpectedResponse(_)) => s.ftp.pwd().is_ok(),
            Err(_) => false,
        } && s.ftp.get_ref().set_read_timeout(Some(Duration::from_secs(20))).is_ok();
        if clean {
            rest(&self.pool, s);
        }
    }
}

impl Store for Ftp {
    fn list(&self, folder: &[u8], hidden: bool) -> Result<Vec<Item>, PlayError> {
        self.go(|mut s| {
            let at = self.full(&s, folder);
            list(&mut s, &at, hidden).map(|v| (v, Some(s)))
        })
    }

    fn open(&self, path: &[u8], from: u64) -> Result<Opened, PlayError> {
        self.go(|mut s| {
            let at = self.full(&s, path);
            let size = match s.ftp.size(text(&at)) {
                Ok(n) => n as u64,
                Err(FtpError::UnexpectedResponse(_)) => {
                    // 크기를 묻는 말을 모르는 서버 — 목록에서 찾는다
                    let i = at.iter().rposition(|c| *c == b'/').map_or(0, |i| i + 1);
                    list(&mut s, if i < 2 { b"/" } else { &at[..i - 1] }, true)?.into_iter().find(|f| f.name == at[i..] && !f.folder).and_then(|f| f.size).ok_or_else(|| Fail::Told(missing()))?
                }
                Err(e) => return Err(explain(e)),
            };
            if from >= size {
                return Ok((Opened { size, body: Box::new(io::empty()) }, Some(s)));
            }
            if from > 0 {
                let skip = usize::try_from(from).map_err(|_| Fail::Told(failed("너무 큰 파일")))?;
                s.ftp.resume_transfer(skip).map_err(explain)?;
            }
            let data = s.ftp.retr_as_stream(text(&at)).map_err(explain)?;
            Ok((Opened { size, body: Box::new(Body { data: Some(data), s: Some(s), pool: self.pool.clone() }) }, None))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_every_byte_of_a_name() {
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(bytes(&text(&all)), all);
        // 끝이 빈칸으로 읽히는 바이트(0x85, 0xA0)여도 잘리지 않는다
        assert_eq!(text("영화 慠".as_bytes()).trim().chars().count(), "영화 慠".len());
    }

    fn see(i: Option<Item>) -> Option<(String, bool, Option<u64>)> {
        i.map(|i| (readable(&i.name), i.folder, i.size))
    }

    #[test]
    fn reads_listings() {
        let some = |n: &str, folder, size| Some((n.to_string(), folder, size));
        for (l, want) in [
            ("type=file;size=123;modify=20270101000000; a  b.mkv", some("a  b.mkv", false, Some(123))),
            ("Modify=20270101000000;Type=dir;UNIX.mode=0755; 영화", some("영화", true, None)),
            ("type=cdir; .", None),
            ("type=OS.unix=slink:/v;size=3; 바로", some("바로", true, Some(3)).map(|(n, f, _)| (n, f, None))),
        ] {
            assert_eq!(see(mlsd(l.as_bytes())), want, "{l}");
        }
        for (l, want) in [
            ("-rw-r--r--    1 1000     1000       123456 Jan 02 10:00 영화 1.mkv", some("영화 1.mkv", false, Some(123456))),
            ("drwxr-xr-x    2 ftp      ftp          4096 Dec 31  2024  앞이 빈", some(" 앞이 빈", true, Some(4096))),
            ("-rw-r--r--   1 owner  7 2 3 2024 a.mkv", some("a.mkv", false, Some(7))),
            ("drwxr-xr-x+ 1 u g 0 2026-12-31 23:59 v", some("v", true, Some(0))),
            ("lrwxrwxrwx 1 u g 9 Jan  2 10:00 바로 -> /srv/v", some("바로", true, None)),
            ("lrwxrwxrwx 1 u g 9 Jan  2 10:00 a.mkv -> /srv/a.mkv", some("a.mkv", false, None)),
            ("-rw-r--r-- 1 u g 5 Jan  2 10:00 7 Feb 03 11:00 b.mkv", some("7 Feb 03 11:00 b.mkv", false, Some(5))),
            ("01-02-27  10:00AM       <DIR>          새 폴더", some("새 폴더", true, None)),
            ("01-02-2027  10:00PM            700123 a b.mp4", some("a b.mp4", false, Some(700123))),
            ("total 8", None),
            ("", None),
        ] {
            assert_eq!(see(classic(l.as_bytes())), want, "{l}");
        }
        assert_eq!(lines(b"a\r\n\r\nb\n").collect::<Vec<_>>(), [b"a", b"b"]);
    }
}
