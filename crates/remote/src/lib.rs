//! SMB·SFTP·FTP 폴더를 훑고 재생한다.
//! 엔진은 이 셋을 모른다(FFmpeg 을 그렇게 빌드하지 않는다). 그래서 앱 안의 중계([`relay`])가 서버에서 읽어
//! http 로 건네고, 엔진에는 그 주소를 준다 — 탐색·버퍼·다시 연결이 WebDAV 와 같아진다.
mod address;
mod ahead;
mod ftp;
mod key;
mod line;
mod relay;
mod sftp;
mod smb;

use address::Address;
use lp_core::*;
use std::io::Read;
use std::sync::Arc;

pub use address::SCHEMES;
pub use key::key_text;
pub use relay::spare_proxy;

/// 서버 한 곳. 경로는 등록한 폴더에서부터의 원래 바이트이고, "" 가 맨 위다
trait Store: Send + Sync {
    fn list(&self, folder: &[u8], hidden: bool) -> Result<Vec<Item>, PlayError>;
    /// `from` 부터 읽을 것을 연다. 파일보다 뒤면 읽을 것이 비어 있다
    fn open(&self, path: &[u8], from: u64) -> Result<Opened, PlayError>;
    /// 처음 만난 서버를 다음에도 알아볼 것(SSH 열쇠의 지문)
    fn identity(&self) -> Option<String> {
        None
    }
}
struct Item {
    name: Vec<u8>,
    folder: bool,
    size: Option<u64>,
    hidden: bool,
}
struct Opened {
    /// 파일 전체의 크기
    size: u64,
    body: Box<dyn Read + Send>,
}

pub struct Remote {
    id: String,
    store: Arc<dyn Store>,
    /// 숨긴 것도 보인다
    hidden: bool,
}

fn bad(m: impl Into<String>) -> PlayError {
    PlayError::new(ErrorKind::BadAddress, m)
}
fn failed(m: impl Into<String>) -> PlayError {
    PlayError::new(ErrorKind::Open, m)
}
fn refused(m: impl Into<String>) -> PlayError {
    PlayError::new(ErrorKind::Auth, m)
}
fn unreachable(why: impl std::fmt::Display) -> PlayError {
    failed(format!("서버에 연결하지 못함: {why}"))
}
fn wrong_password() -> PlayError {
    refused("계정이나 비밀번호가 맞지 않음")
}
fn nameless() -> PlayError {
    refused("이 서버는 계정을 넣어야 합니다")
}
fn forbidden() -> PlayError {
    refused("이 폴더를 볼 권한이 없음")
}
fn missing() -> PlayError {
    failed("서버에 그런 폴더나 파일이 없음 — 경로를 확인하세요")
}

impl Remote {
    /// `id` 는 [`Origin::library`] 에 적힌다. `known` 은 전에 이 서버에서 받아 둔 [`Library::identity`].
    /// `key` 는 SFTP 에 로그인할 개인 열쇠([`key_text`])이고, 그때 `who` 의 비밀번호는 열쇠의 암호다.
    /// 여기서는 아직 접속하지 않는다
    pub fn new(id: &str, url: &str, who: Option<Credentials>, key: Option<&str>, known: Option<String>) -> Result<Self, PlayError> {
        let (at, who) = (Address::parse(url)?, who.filter(|c| !c.user.is_empty()));
        let store: Arc<dyn Store> = match at.scheme {
            "smb" => Arc::new(smb::Smb::new(at, who)),
            "sftp" => Arc::new(sftp::Sftp::new(at, sftp::Login::new(who.ok_or_else(|| refused("SFTP 는 계정을 넣어야 합니다"))?, key)?, known)),
            _ => Arc::new(ftp::Ftp::new(at, who)?),
        };
        Ok(Self { id: id.into(), store, hidden: false })
    }
    pub fn show_hidden(mut self, yes: bool) -> Self {
        self.hidden = yes;
        self
    }
}

/// 등록한 폴더 밖으로 나가거나 명령에 끼어들 수 있는 경로는 받지 않는다
fn clean(path: &str) -> Result<Vec<u8>, PlayError> {
    let raw = decode(path);
    if raw.split(|c| *c == b'/').any(|s| s == b".." || s == b".") || raw.starts_with(b"/") || raw.iter().any(|c| matches!(c, 0 | b'\r' | b'\n')) {
        return Err(bad("쓸 수 없는 경로"));
    }
    Ok(raw.strip_suffix(b"/").map(<[u8]>::to_vec).unwrap_or(raw))
}

impl Library for Remote {
    fn list(&self, folder: &str) -> Result<Vec<Entry>, PlayError> {
        let at = clean(folder)?;
        let front = if at.is_empty() { String::new() } else { format!("{}/", encode(&at, true)) };
        let mut v: Vec<Entry> = self.store.list(&at, self.hidden)?.into_iter().filter_map(|i| {
            if i.name.is_empty() || i.name == b"." || i.name == b".." || i.name.contains(&b'/') || (!self.hidden && (i.hidden || i.name.starts_with(b"."))) {
                return None;
            }
            let name = readable(&i.name);
            (i.folder || is_media_name(&name) || is_subtitle_name(&name)).then(|| Entry { path: format!("{front}{}", encode(&i.name, false)), name, folder: i.folder, size: i.size.filter(|_| !i.folder) })
        }).collect();
        sort_entries(&mut v);
        Ok(v)
    }

    fn media(&self, path: &str) -> Result<Media, PlayError> {
        let raw = clean(path)?;
        let mut m = Media::at(Location::Http(relay::address(&self.id, &self.store, &raw)?));
        m.origin = Some(Origin { library: self.id.clone(), path: path.into() });
        Ok(m)
    }

    fn read(&self, path: &str, most: u64) -> Result<Vec<u8>, PlayError> {
        let o = self.store.open(&clean(path)?, 0)?;
        if o.size > most {
            return Err(failed("너무 큰 파일"));
        }
        let mut b = vec![];
        o.body.take(o.size).read_to_end(&mut b).map_err(|e| unreachable(e))?;
        if b.len() as u64 == o.size { Ok(b) } else { Err(unreachable("파일을 읽다가 끊김")) }
    }

    fn identity(&self) -> Option<String> {
        self.store.identity()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// 메모리에 든 서버. `cut` 바이트마다 연결이 끊긴다
    pub struct Shelf {
        pub data: Vec<u8>,
        pub cut: usize,
        pub opened: Mutex<Vec<u64>>,
    }
    impl Store for Shelf {
        fn list(&self, folder: &[u8], _: bool) -> Result<Vec<Item>, PlayError> {
            assert!(folder.is_empty() || folder == "영화".as_bytes());
            let i = |name: &[u8], folder, hidden| Item { name: name.into(), folder, size: Some(7), hidden };
            Ok(vec![i(b"10.mkv", false, false), i(b"2%.mkv", false, false), i(b"\xbf\xb5\xbb\xf3.mp4", false, false), i(b"a.txt", false, false), i(b"sub", true, false), i(b"$X", true, true), i(b".x", true, false), i(b"..", true, false), i(b"a/b.mkv", false, false)])
        }
        fn open(&self, path: &[u8], from: u64) -> Result<Opened, PlayError> {
            match path {
                b"no" => return Err(missing()),
                b"locked" => return Err(wrong_password()),
                _ => {}
            }
            self.opened.lock().unwrap().push(from);
            let left = self.data.get(from as usize..).unwrap_or_default();
            Ok(Opened { size: self.data.len() as u64, body: Box::new(std::io::Cursor::new(left[..left.len().min(self.cut)].to_vec())) })
        }
    }
    pub fn shelf(len: usize, cut: usize) -> Arc<Shelf> {
        Arc::new(Shelf { data: (0..len).map(|i| (i * 7 % 251) as u8).collect(), cut, opened: Mutex::default() })
    }

    #[test]
    fn lists_what_can_be_played() {
        let mut r = Remote { id: "s".into(), store: shelf(10, 10), hidden: false };
        let v = r.list("%EC%98%81%ED%99%94/").unwrap();
        assert_eq!(v.iter().map(|e| (e.name.as_str(), e.size)).collect::<Vec<_>>(), [("sub", None), ("2%.mkv", Some(7)), ("10.mkv", Some(7)), ("영상.mp4", Some(7))]);
        assert_eq!(v[1].path, "%EC%98%81%ED%99%94/2%25.mkv");
        // 이름이 UTF-8 이 아니어도 원래 바이트로 다시 묻는다
        assert_eq!(clean(&v[3].path).unwrap(), ["영화/".as_bytes(), b"\xbf\xb5\xbb\xf3.mp4"].concat());
        r.hidden = true;
        assert_eq!(r.list("").unwrap().iter().filter(|e| e.folder).count(), 3);
    }

    #[test]
    fn reads_small_files_whole() {
        let r = Remote { id: "s".into(), store: shelf(10, 10), hidden: false };
        assert_eq!(r.read("a.srt", 10).unwrap().len(), 10);
        assert!(r.read("a.srt", 9).is_err() && r.read("no", 9).is_err());
        assert!(Remote { id: "s".into(), store: shelf(10, 4), hidden: false }.read("a.srt", 10).is_err(), "잘린 것을 다 읽은 것으로 봄");
        for p in ["../x", "a/%2e%2e/x", "/x", "a%0D%0ADELE x", "a%00"] {
            assert!(r.media(p).is_err() && r.list(p).is_err(), "{p}");
        }
    }
}
