//! SFTP. 서버의 열쇠는 처음 만날 때 지문을 기억하고, 달라지면 비밀번호를 보내기 전에 멈춘다
use crate::address::{join, Address};
use crate::ahead::Ahead;
use crate::line::{start, wait, Fail, Line};
use crate::key;
use crate::{failed, forbidden, missing, refused, unreachable, wrong_password, Item, Opened, Store};
use lp_core::{Credentials, PlayError};
use russh::client::{self, KeyboardInteractiveAuthResponse as Talk};
use russh::keys::{HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh_sftp::client::{error::Error, RawSftpSession};
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// 규격이 어느 서버든 준다고 약속한 길이
const CHUNK: u32 = 32 << 10;
const MOST: usize = 64;

pub struct Sftp {
    at: Arc<Address>,
    who: Login,
    known: Known,
    line: Line<Session>,
}
#[derive(Clone)]
pub enum Login {
    Password(Credentials),
    Key(String, Arc<PrivateKey>),
}
impl Login {
    /// 열쇠가 있으면 비밀번호는 그 열쇠의 암호다. 서버에는 보내지 않는다
    pub fn new(who: Credentials, key: Option<&str>) -> Result<Self, PlayError> {
        Ok(match key {
            Some(k) => Self::Key(who.user, Arc::new(key::open(k, &who.password)?)),
            None => Self::Password(who),
        })
    }
}
/// "종류 SHA256:지문"
type Known = Arc<Mutex<Option<String>>>;
struct Session {
    sftp: RawSftpSession,
    /// 놓으면 접속이 끊긴다
    _ssh: client::Handle<Guard>,
    /// 로그인한 폴더
    home: Vec<u8>,
}

/// 서버가 내민 열쇠를 본다
struct Guard {
    known: Option<String>,
    seen: Arc<Mutex<Option<String>>>,
}
impl client::Handler for Guard {
    type Error = russh::Error;
    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, russh::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else { return Ok(false) };
        let it = format!("{} {}", key.algorithm().as_str(), key.fingerprint(HashAlg::Sha256));
        let ok = self.known.as_ref().is_none_or(|k| *k == it);
        *self.seen.lock().unwrap() = Some(it);
        Ok(ok)
    }
}

fn family(algorithm: &str) -> &str {
    if algorithm.starts_with("rsa-") { "ssh-rsa" } else { algorithm }
}

async fn connect(at: Arc<Address>, who: Login, known: Known) -> Result<Session, PlayError> {
    let (before, seen) = (known.lock().unwrap().clone(), Arc::new(Mutex::new(None)));
    let mut preferred = russh::Preferred::default();
    if let Some(k) = before.as_deref().and_then(|k| k.split(' ').next()) {
        // 열쇠가 여럿인 서버에는 전에 본 종류부터 달라고 한다
        let mut v = preferred.key.to_vec();
        v.sort_by_key(|a| family(a.as_str()) != k);
        preferred.key = v.into();
    }
    let mut config = client::Config::default();
    config.preferred = preferred;
    let guard = Guard { known: before.clone(), seen: seen.clone() };
    let within = |s| Duration::from_secs(s);
    let slow = |_| unreachable("시간 초과");
    let s = tokio::time::timeout(within(10), tokio::net::TcpStream::connect(at.target())).await.map_err(slow)?.map_err(unreachable)?;
    let _ = s.set_nodelay(true);
    let mut ssh = match tokio::time::timeout(within(15), client::connect_stream(Arc::new(config), s, guard)).await.map_err(slow)? {
        Ok(h) => h,
        Err(_) if before.is_some() && seen.lock().unwrap().as_ref().is_some_and(|s| Some(s) != before.as_ref()) => {
            return Err(refused("서버의 열쇠가 전과 달라 접속을 멈췄습니다. 서버를 새로 설치한 것이 맞으면 서버 수정에서 비밀번호나 개인 열쇠를 다시 넣으세요"));
        }
        Err(e) => return Err(unreachable(e)),
    };
    let (ok, no) = match &who {
        Login::Password(c) => (tokio::time::timeout(within(30), with_password(&mut ssh, c)).await, wrong_password()),
        Login::Key(user, k) => (tokio::time::timeout(within(30), with_key(&mut ssh, user, k)).await, refused("서버가 이 개인 열쇠를 받지 않음 — 계정과, 공개 열쇠를 서버에 등록했는지 확인하세요")),
    };
    if !ok.map_err(slow)?.map_err(unreachable)? {
        return Err(no);
    }
    if let Some(k) = seen.lock().unwrap().take() {
        known.lock().unwrap().get_or_insert(k);
    }
    let none = |e: russh::Error| failed(format!("서버가 SFTP 를 받지 않음: {e}"));
    let c = ssh.channel_open_session().await.map_err(none)?;
    c.request_subsystem(true, "sftp").await.map_err(none)?;
    let sftp = RawSftpSession::new(c.into_stream());
    sftp.init().await.map_err(|e| failed(format!("서버가 SFTP 를 받지 않음: {e}")))?;
    let home = sftp.realpath(".").await.ok().and_then(|n| n.files.into_iter().next()).map_or_else(|| b"/".to_vec(), |f| f.filename.into_bytes());
    Ok(Session { sftp, _ssh: ssh, home })
}

async fn with_key(ssh: &mut client::Handle<Guard>, user: &str, key: &Arc<PrivateKey>) -> Result<bool, russh::Error> {
    // 서버가 말해 주지 않으면 SHA-256 으로 서명한다. 옛 ssh-rsa(SHA-1)만 받는 서버는 드물다
    let hash = if key.algorithm().is_rsa() { ssh.best_supported_rsa_hash().await?.unwrap_or(Some(HashAlg::Sha256)) } else { None };
    Ok(ssh.authenticate_publickey(user, PrivateKeyWithHashAlg::new(key.clone(), hash)).await?.success())
}

/// 비밀번호를 묻는 길이 둘이다. 하나만 켜 둔 서버가 많다
async fn with_password(ssh: &mut client::Handle<Guard>, who: &Credentials) -> Result<bool, russh::Error> {
    if ssh.authenticate_password(&who.user, &who.password).await?.success() {
        return Ok(true);
    }
    let mut r = ssh.authenticate_keyboard_interactive_start(&who.user, None).await?;
    for _ in 0..4 {
        r = match r {
            Talk::Success => return Ok(true),
            Talk::Failure { .. } => return Ok(false),
            // 일회용 번호처럼 다른 것을 더 물으면 답할 수 없다
            Talk::InfoRequest { prompts, .. } if prompts.len() > 1 || prompts.iter().any(|p| p.echo) => return Ok(false),
            Talk::InfoRequest { prompts, .. } => ssh.authenticate_keyboard_interactive_respond(prompts.iter().map(|_| who.password.clone()).collect()).await?,
        };
    }
    Ok(false)
}

fn explain(e: Error) -> Fail {
    match &e {
        Error::Status(s) => match s.status_code {
            StatusCode::NoSuchFile => missing().into(),
            StatusCode::PermissionDenied => forbidden().into(),
            StatusCode::NoConnection | StatusCode::ConnectionLost => Fail::Lost(e.to_string()),
            _ => failed(format!("서버 오류: {e}")).into(),
        },
        _ => Fail::Lost(e.to_string()),
    }
}

impl Session {
    fn full(&self, at: &Address, path: &[u8]) -> Vec<u8> {
        match &at.path {
            Some(p) => join(&[b"/", &p[..]].concat(), path),
            None => join(&self.home, path),
        }
    }
}

/// 파일을 다 쓰면 서버에 알린다
struct Handle {
    s: Arc<Session>,
    h: Vec<u8>,
}
impl Drop for Handle {
    fn drop(&mut self) {
        let (s, h) = (self.s.clone(), std::mem::take(&mut self.h));
        start(async move {
            let _ = s.sftp.close(h).await;
        });
    }
}

async fn read(f: Arc<Handle>, mut at: u64, n: u32) -> Result<Vec<u8>, String> {
    let (end, mut out) = (at + u64::from(n), Vec::with_capacity(n as usize));
    // 물은 것보다 적게 주기도 한다
    while at < end {
        let d = f.s.sftp.read(&f.h, at, (end - at) as u32).await.map_err(|e| e.to_string())?.data;
        if d.is_empty() {
            return Err("파일이 짧아짐".into());
        }
        at += d.len() as u64;
        out.extend(d);
    }
    Ok(out)
}

impl Sftp {
    pub fn new(at: Address, who: Login, known: Option<String>) -> Self {
        Self { at: Arc::new(at), who, known: Arc::new(Mutex::new(known)), line: Line::default() }
    }
    fn go<T: Send + 'static, G: std::future::Future<Output = Result<T, Fail>> + Send + 'static>(&self, job: impl Fn(Arc<Session>) -> G + Send + Sync + 'static) -> Result<T, PlayError> {
        let (line, at, who, known) = (self.line.clone(), self.at.clone(), self.who.clone(), self.known.clone());
        wait(async move { line.with(|| connect(at.clone(), who.clone(), known.clone()), job).await })?
    }
}

impl Store for Sftp {
    fn list(&self, folder: &[u8], _: bool) -> Result<Vec<Item>, PlayError> {
        let (at, folder) = (self.at.clone(), folder.to_vec());
        self.go(move |s| {
            let path = s.full(&at, &folder);
            async move {
                let h = Arc::new(Handle { h: s.sftp.opendir(&path).await.map_err(explain)?.handle.as_bytes().to_vec(), s: s.clone() });
                let (mut v, mut links) = (vec![], vec![]);
                loop {
                    match s.sftp.readdir(&h.h).await {
                        Ok(n) if n.files.is_empty() => break,
                        Ok(n) => {
                            for f in n.files {
                                if f.attrs.file_type().is_symlink() && f.filename.as_bytes() != b"." && f.filename.as_bytes() != b".." {
                                    links.push(v.len());
                                }
                                v.push(item(f.filename.into_bytes(), &f.attrs));
                            }
                        }
                        Err(Error::Status(e)) if e.status_code == StatusCode::Eof => break,
                        Err(e) => return Err(explain(e)),
                    }
                }
                // 링크는 가리키는 것을 따라가 본다. 끊어진 것은 그대로 두면 이름으로 걸러진다
                for some in links.chunks(32) {
                    let asks: Vec<_> = some.iter().map(|&i| {
                        let (s, p) = (s.clone(), join(&path, &v[i].name));
                        (i, tokio::spawn(async move { s.sftp.stat(&p).await }))
                    }).collect();
                    for (i, t) in asks {
                        if let Ok(Ok(a)) = t.await {
                            v[i] = item(std::mem::take(&mut v[i].name), &a.attrs);
                        }
                    }
                }
                Ok(v)
            }
        })
    }

    fn open(&self, path: &[u8], from: u64) -> Result<Opened, PlayError> {
        let (at, path) = (self.at.clone(), path.to_vec());
        let (f, size) = self.go(move |s| {
            let path = s.full(&at, &path);
            async move {
                let h = s.sftp.open(&path, OpenFlags::READ, FileAttributes::empty()).await.map_err(explain)?.handle.as_bytes().to_vec();
                let f = Arc::new(Handle { s: s.clone(), h });
                let a = s.sftp.fstat(&f.h).await.map_err(explain)?.attrs;
                if a.file_type().is_dir() {
                    return Err(missing().into());
                }
                Ok((f, a.size.ok_or_else(|| failed("서버가 파일의 크기를 알려 주지 않음"))?))
            }
        })?;
        Ok(Opened { size, body: Box::new(Ahead::new(move |at, n| read(f.clone(), at, n), from, size, CHUNK, MOST)) })
    }

    fn identity(&self) -> Option<String> {
        self.known.lock().unwrap().clone()
    }
}

fn item(name: Vec<u8>, a: &FileAttributes) -> Item {
    Item { name, folder: a.file_type().is_dir(), size: a.size, hidden: false }
}
