//! SMB 2·3. 주소의 첫 칸이 공유 이름이고, 비우면 공유의 목록이 맨 위가 된다
use crate::address::{join, Address};
use crate::ahead::Ahead;
use crate::line::{wait, Fail, Line};
use crate::{bad, failed, forbidden, missing, nameless, unreachable, wrong_password, Item, Opened, Store};
use lp_core::{Credentials, PlayError};
use smb2::client::stream::FileReader;
use smb2::{ClientConfig, ErrorKind as Kind, ShareListOptions, SmbClient, Tree};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

/// 한 번에 묻는 길이와 한꺼번에 물을 수
const CHUNK: u32 = 256 << 10;
const MOST: usize = 8;

pub struct Smb {
    at: Arc<Address>,
    who: Option<Credentials>,
    line: Line<Mutex<Session>>,
}
struct Session {
    client: SmbClient,
    trees: HashMap<String, Tree>,
}

impl Session {
    async fn tree(&mut self, share: &str) -> Result<Tree, Fail> {
        if let Some(t) = self.trees.get(share) {
            return Ok(t.clone());
        }
        let t = self.client.connect_share(share).await.map_err(explain)?;
        self.trees.insert(share.into(), t.clone());
        Ok(t)
    }
}

/// 계정 칸에는 도메인\계정 도 쓴다
fn config(at: &Address, who: Option<&Credentials>) -> ClientConfig {
    let (domain, user) = who.map_or(("", ""), |c| c.user.split_once('\\').unwrap_or(("", &c.user)));
    ClientConfig {
        addr: at.target(),
        timeout: Duration::from_secs(10),
        response_timeout: Some(Duration::from_secs(15)),
        username: user.into(),
        password: who.map(|c| c.password.clone()).unwrap_or_default(),
        domain: domain.into(),
        ..Default::default()
    }
}

async fn connect(at: Arc<Address>, who: Option<Credentials>) -> Result<Mutex<Session>, PlayError> {
    let mut r = SmbClient::connect(config(&at, who.as_ref())).await;
    // 계정 없이: 이름 없는 접속을 막고 Guest 만 받는 서버가 있다
    if who.is_none() && r.as_ref().is_err_and(|e| matches!(e.kind(), Kind::AuthRequired | Kind::AccessDenied)) {
        r = SmbClient::connect(ClientConfig { username: "Guest".into(), ..config(&at, None) }).await;
    }
    match r {
        Ok(client) => Ok(Mutex::new(Session { client, trees: HashMap::new() })),
        Err(e) => Err(match e.kind() {
            Kind::AuthRequired | Kind::AccessDenied | Kind::SigningRequired if who.is_none() => nameless(),
            Kind::AuthRequired | Kind::AccessDenied | Kind::GuestSessionRefused => wrong_password(),
            _ => explain(e).into(),
        }),
    }
}

fn explain(e: smb2::Error) -> Fail {
    match e.kind() {
        Kind::ConnectionLost | Kind::TimedOut | Kind::SessionExpired | Kind::Io => Fail::Lost(e.to_string()),
        Kind::NotFound | Kind::NotADirectory | Kind::IsADirectory => missing().into(),
        Kind::AccessDenied | Kind::AuthRequired => forbidden().into(),
        Kind::HostLookupFailed => unreachable(e).into(),
        _ => failed(format!("서버 오류: {e}")).into(),
    }
}

/// 공유와 그 안의 자리. 서버는 이름을 유니코드로만 다룬다
fn place(raw: Vec<u8>) -> Result<Option<(String, String)>, PlayError> {
    let s = String::from_utf8(raw).map_err(|_| bad("쓸 수 없는 경로"))?;
    Ok((!s.is_empty()).then(|| s.split_once('/').map_or((s.clone(), String::new()), |(a, b)| (a.into(), b.into()))))
}

impl Smb {
    pub fn new(at: Address, who: Option<Credentials>) -> Self {
        Self { at: Arc::new(at), who, line: Line::default() }
    }
    fn place(&self, path: &[u8]) -> Result<Option<(String, String)>, PlayError> {
        place(join(self.at.path.as_deref().unwrap_or_default(), path))
    }
    fn go<T: Send + 'static, G: std::future::Future<Output = Result<T, Fail>> + Send + 'static>(&self, job: impl Fn(Arc<Mutex<Session>>) -> G + Send + Sync + 'static) -> Result<T, PlayError> {
        let (line, at, who) = (self.line.clone(), self.at.clone(), self.who.clone());
        let nobody = self.who.is_none();
        // 이름 없이도 공유 목록까지는 보여 주는 서버가 많다. 들어가지 못하는 까닭은 계정이다
        wait(async move { line.with(|| connect(at.clone(), who.clone()), job).await })?.map_err(|e| if nobody && e == forbidden() { nameless() } else { e })
    }
}

impl Store for Smb {
    fn list(&self, folder: &[u8], hidden: bool) -> Result<Vec<Item>, PlayError> {
        let Some((share, path)) = self.place(folder)? else {
            return self.go(move |s| async move {
                let v = s.lock().await.client.list_shares_with(ShareListOptions::new().include_hidden(hidden)).await.map_err(explain)?;
                Ok(v.into_iter().map(|s| Item { name: s.name.into_bytes(), folder: true, size: None, hidden: false }).collect())
            });
        };
        self.go(move |s| {
            let (share, path) = (share.clone(), path.clone());
            async move {
                let mut s = s.lock().await;
                let mut t = s.tree(&share).await?;
                let v = s.client.list_directory(&mut t, &path).await.map_err(explain)?;
                Ok(v.into_iter().map(|e| Item { hidden: e.attributes.contains(smb2::types::flags::FileAttributes::HIDDEN), name: e.name.into_bytes(), folder: e.is_directory, size: Some(e.size) }).collect())
            }
        })
    }

    fn open(&self, path: &[u8], from: u64) -> Result<Opened, PlayError> {
        let (share, path) = self.place(path)?.filter(|(_, p)| !p.is_empty()).ok_or_else(missing)?;
        let f: Arc<FileReader> = self.go(move |s| {
            let (share, path) = (share.clone(), path.clone());
            async move {
                let mut s = s.lock().await;
                let t = s.tree(&share).await?;
                s.client.open_file_reader(&t, &path).await.map(Arc::new).map_err(explain)
            }
        })?;
        let size = f.size();
        let ask = move |at, n: u32| {
            let f = f.clone();
            async move { f.read_at(at, n.into()).await.map_err(|e| e.to_string()) }
        };
        Ok(Opened { size, body: Box::new(Ahead::new(ask, from, size, CHUNK, MOST)) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_the_share_and_the_domain() {
        let s = Smb::new(Address::parse("smb://nas/영상/a b").unwrap(), None);
        assert_eq!(s.place(b"c/d.mkv").unwrap(), Some(("영상".into(), "a b/c/d.mkv".into())));
        let s = Smb::new(Address::parse("smb://nas").unwrap(), None);
        assert_eq!((s.place(b"").unwrap(), s.place(b"v").unwrap()), (None, Some(("v".into(), String::new()))));
        assert!(s.place(b"v/\xbf\xb5").is_err() && s.open(b"v", 0).is_err());
        let who = |u: &str| config(&s.at, Some(&Credentials { user: u.into(), password: "p".into() }));
        assert_eq!((who("집\\나").domain.as_str(), who("집\\나").username.as_str(), who("나").domain.as_str()), ("집", "나", ""));
    }
}
