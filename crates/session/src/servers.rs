use crate::store::{read, write};
use crate::{AppPaths, Source};
use lp_core::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// 비밀번호를 두는 곳(OS 키링). 앱이 넣어 준다
pub trait Secrets: Send + Sync {
    fn get(&self, id: &str) -> Result<Option<String>, String>;
    fn set(&self, id: &str, secret: &str) -> Result<(), String>;
    fn remove(&self, id: &str);
}

/// 등록한 서버. 비밀번호는 여기에 없다
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub url: String,
    pub user: String,
    /// 이름이 . 으로 시작하는 것도 보인다
    #[serde(default)]
    pub hidden: bool,
    /// 처음 접속했을 때의 [`Library::identity`]. 달라지면 접속하지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

/// 등록 창에서 쓴 것
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct ServerForm {
    pub name: String,
    pub url: String,
    pub user: String,
    /// 고칠 때 비우면 전의 것을 그대로 쓴다
    pub password: String,
    pub hidden: bool,
}

/// 서버 종류를 모른 채 여는 법만 받는다
pub type Connect = fn(&Server, Option<Credentials>) -> Result<Box<dyn Library>, PlayError>;

pub struct Servers {
    paths: AppPaths,
    secrets: Arc<dyn Secrets>,
    connect: Connect,
    list: Mutex<Vec<Server>>,
    /// 연 것과, 키링에 못 넣은 비밀번호로 연 것
    open: Mutex<HashMap<String, Arc<dyn Library>>>,
}

fn failed(m: impl Into<String>) -> PlayError {
    PlayError::new(ErrorKind::Open, m)
}

impl Servers {
    pub fn new(paths: AppPaths, secrets: Arc<dyn Secrets>, connect: Connect) -> Self {
        Self { list: Mutex::new(read(&paths.servers())), paths, secrets, connect, open: Mutex::default() }
    }

    pub fn list(&self) -> Vec<Server> {
        self.list.lock().unwrap().clone()
    }

    /// 실제로 열어 본 뒤에 등록하거나(`id` 가 None) 고친다. 비밀번호를 키링에 못 넣으면 이번에만 쓰고, 그 사실을 돌려준다
    pub fn save(&self, id: Option<&str>, f: ServerForm) -> Result<(Server, Option<String>), PlayError> {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        let (url, user) = (f.url.trim(), f.user.trim());
        let old = match id {
            Some(id) => Some(self.find(id)?),
            None => None,
        };
        let name = if f.name.trim().is_empty() { host(url) } else { f.name.trim() };
        let mut s = Server { id: id.map_or_else(|| format!("{stamp:x}"), Into::into), name: name.into(), url: url.into(), user: user.into(), hidden: f.hidden, key: None };
        let mut password = f.password;
        let keep = password.is_empty() && !user.is_empty() && old.as_ref().is_some_and(|o| o.user == user);
        if let (true, Some(o)) = (keep, &old) {
            // 저장된 비밀번호를 다른 서버나 암호화되지 않은 길로 보내지 않는다
            if host(&o.url) != host(url) || !as_safe(&scheme(&o.url), &scheme(url)) {
                return Err(PlayError::new(ErrorKind::Auth, "서버가 바뀌어 비밀번호를 다시 넣어야 합니다"));
            }
            // 비밀번호를 다시 넣었을 때만 서버의 새 열쇠를 받아들인다
            s.key = o.key.clone();
            password = self.secrets.get(&s.id).ok().flatten().ok_or_else(|| PlayError::new(ErrorKind::Auth, "저장된 비밀번호가 없어 다시 넣어야 합니다"))?;
        }
        let lib = (self.connect)(&s, who(&s, Some(password.clone())))?;
        lib.list("")?;
        s.key = lib.identity();
        let warn = if user.is_empty() {
            self.secrets.remove(&s.id);
            None
        } else if keep {
            None
        } else {
            self.secrets.set(&s.id, &password).err().map(|e| format!("비밀번호를 저장하지 못해 이번에만 씁니다: {e}"))
        };
        let mut l = self.list.lock().unwrap();
        match l.iter_mut().find(|x| x.id == s.id) {
            Some(x) => *x = s.clone(),
            None => l.push(s.clone()),
        }
        write(&self.paths.servers(), &*l).map_err(|e| failed(format!("저장하지 못함: {e}")))?;
        self.open.lock().unwrap().insert(s.id.clone(), lib.into());
        Ok((s, warn))
    }
    fn find(&self, id: &str) -> Result<Server, PlayError> {
        self.list().into_iter().find(|s| s.id == id).ok_or_else(|| failed("지워진 서버의 것"))
    }

    pub fn remove(&self, id: &str) -> Result<(), PlayError> {
        self.secrets.remove(id);
        self.open.lock().unwrap().remove(id);
        let mut l = self.list.lock().unwrap();
        l.retain(|s| s.id != id);
        write(&self.paths.servers(), &*l).map_err(|e| failed(format!("저장하지 못함: {e}")))
    }

    fn library(&self, id: &str) -> Result<Arc<dyn Library>, PlayError> {
        if let Some(l) = self.open.lock().unwrap().get(id) {
            return Ok(l.clone());
        }
        let s = self.find(id)?;
        let password = if s.user.is_empty() { None } else { self.secrets.get(id).map_err(|e| PlayError::new(ErrorKind::Auth, format!("비밀번호를 꺼내지 못함: {e}")))? };
        if !s.user.is_empty() && password.is_none() {
            return Err(PlayError::new(ErrorKind::Auth, "저장된 비밀번호가 없음 — 서버의 수정에서 다시 넣으세요"));
        }
        let lib: Arc<dyn Library> = (self.connect)(&s, who(&s, password))?.into();
        self.open.lock().unwrap().insert(id.into(), lib.clone());
        Ok(lib)
    }

    pub fn browse(&self, id: &str, folder: &str) -> Result<Vec<Entry>, PlayError> {
        let mut v = self.library(id)?.list(folder)?;
        v.retain(|e| e.folder || is_media_name(&e.name));
        Ok(v)
    }
    /// 자막을 고르는 곳. 폴더와 자막만
    pub fn browse_subtitles(&self, id: &str, folder: &str) -> Result<Vec<Entry>, PlayError> {
        let mut v = self.library(id)?.list(folder)?;
        v.retain(|e| e.folder || is_subtitle_name(&e.name));
        Ok(v)
    }

    /// 고른 영상이 든 폴더의 영상 모두와, 고른 것의 번호
    pub fn playlist(&self, id: &str, path: &str) -> Result<(Vec<Media>, usize), PlayError> {
        let lib = self.library(id)?;
        let v: Vec<_> = lib.list(parent(path))?.into_iter().filter(|e| !e.folder && is_media_name(&e.name)).collect();
        let at = v.iter().position(|e| e.path == path).ok_or_else(|| failed("서버에 그 파일이 없음"))?;
        Ok((v.iter().map(|e| lib.media(&e.path)).collect::<Result<_, _>>()?, at))
    }

}

impl Source for Servers {
    fn media(&self, o: &Origin) -> Result<Media, PlayError> {
        self.library(&o.library)?.media(&o.path)
    }
    fn read(&self, o: &Origin, most: u64) -> Result<Vec<u8>, PlayError> {
        self.library(&o.library)?.read(&o.path, most)
    }
    fn subtitles(&self, o: &Origin) -> Result<Vec<Media>, PlayError> {
        let lib = self.library(&o.library)?;
        let all = lib.list(parent(&o.path))?;
        let Some(me) = all.iter().find(|e| e.path == o.path) else { return Ok(vec![]) };
        subtitles_of(&me.name, &all, true).into_iter().map(|e| lib.media(&e.path)).collect()
    }
}

/// 든 폴더. 맨 위면 ""
pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(f, _)| f)
}

/// 주소에서 포트를 뺀 서버 이름
fn host(url: &str) -> &str {
    let h = url.split_once("://").map_or(url, |(_, r)| r).split(['/', '?', '#']).next().unwrap_or(url);
    h.rsplit_once(':').filter(|(n, _)| !n.contains(':') || n.ends_with(']')).map_or(h, |(n, _)| n)
}
fn scheme(url: &str) -> String {
    url.split_once("://").map_or(String::new(), |(s, _)| s.to_ascii_lowercase())
}
/// 전의 비밀번호를 그대로 보내도 되는 길인가 — 같은 방식이거나, 그것에 암호화를 더한 것
fn as_safe(old: &str, new: &str) -> bool {
    old == new || matches!((old, new), ("http", "https") | ("ftp", "ftps"))
}

fn who(s: &Server, password: Option<String>) -> Option<Credentials> {
    (!s.user.is_empty()).then(|| Credentials { user: s.user.clone(), password: password.unwrap_or_default() })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::store::tests::temp_paths;

    #[derive(Default, Clone)]
    pub struct Memory(Arc<Mutex<HashMap<String, String>>>, bool);
    impl Secrets for Memory {
        fn get(&self, id: &str) -> Result<Option<String>, String> {
            Ok(self.0.lock().unwrap().get(id).cloned())
        }
        fn set(&self, id: &str, s: &str) -> Result<(), String> {
            if self.1 {
                return Err("잠김".into());
            }
            self.0.lock().unwrap().insert(id.into(), s.into());
            Ok(())
        }
        fn remove(&self, id: &str) {
            self.0.lock().unwrap().remove(id);
        }
    }
    struct Fake(String, Option<Credentials>, Option<String>);
    impl Library for Fake {
        fn list(&self, folder: &str) -> Result<Vec<Entry>, PlayError> {
            if self.1.as_ref().is_some_and(|c| c.password != "맞음") {
                return Err(PlayError::new(ErrorKind::Auth, "틀림"));
            }
            let at = if folder.is_empty() { String::new() } else { format!("{folder}/") };
            Ok(["sub", "1.mp4", "2.mp4", "2.ko.srt"].map(|n| Entry { name: n.into(), path: format!("{at}{n}"), folder: n == "sub", size: None }).into())
        }
        fn media(&self, path: &str) -> Result<Media, PlayError> {
            let mut m = Media::at(Location::Http(format!("http://h/{path}")));
            (m.credentials, m.origin) = (self.1.clone(), Some(Origin { library: self.0.clone(), path: path.into() }));
            Ok(m)
        }
        fn read(&self, path: &str, _: u64) -> Result<Vec<u8>, PlayError> {
            Ok(path.into())
        }
        fn identity(&self) -> Option<String> {
            self.2.clone()
        }
    }
    pub fn connect(s: &Server, c: Option<Credentials>) -> Result<Box<dyn Library>, PlayError> {
        // sftp 서버의 열쇠는 경로가 정한다
        let key = s.url.strip_prefix("sftp://").map(|r| r.rsplit('/').next().unwrap_or("").to_string());
        if s.key.is_some() && s.key != key {
            return Err(PlayError::new(ErrorKind::Auth, "열쇠가 다름"));
        }
        Ok(Box::new(Fake(s.id.clone(), c, key)))
    }

    fn form(name: &str, url: &str, user: &str, password: &str) -> ServerForm {
        ServerForm { name: name.into(), url: url.into(), user: user.into(), password: password.into(), hidden: false }
    }

    #[test]
    fn edits_a_server() {
        let (p, keys) = (temp_paths("edit"), Memory::default());
        let s = Servers::new(p.clone(), Arc::new(keys.clone()), connect);
        let (a, _) = s.save(None, form("집", "https://nas:5006/v", "u", "맞음")).unwrap();
        // 경로·포트는 비밀번호를 다시 묻지 않는다
        let (b, _) = s.save(Some(&a.id), ServerForm { hidden: true, ..form("집", "https://nas:5007/w", "u", "") }).unwrap();
        assert_eq!((b.id.as_str(), b.url.as_str(), b.hidden, s.list().len()), (a.id.as_str(), "https://nas:5007/w", true, 1));
        assert!(Servers::new(p, Arc::new(keys.clone()), connect).list() == s.list() && s.browse(&a.id, "").is_ok());
        // 다른 서버나 http 로는 전의 비밀번호를 보내지 않는다
        for u in ["https://other/w", "http://nas:5007/w"] {
            assert_eq!(s.save(Some(&a.id), form("", u, "u", "")).unwrap_err().kind, ErrorKind::Auth, "{u}");
        }
        assert_eq!(s.save(Some(&a.id), form("", "https://nas/w", "u", "틀림")).unwrap_err().kind, ErrorKind::Auth);
        assert_eq!((s.list()[0].url.as_str(), keys.0.lock().unwrap()[&a.id].as_str()), ("https://nas:5007/w", "맞음"), "실패했는데 바뀜");
        s.save(Some(&a.id), form("", "https://nas/w", "", "")).unwrap();
        assert!(keys.0.lock().unwrap().is_empty() && s.save(Some("없는"), form("", "https://nas", "", "")).is_err());
        assert_eq!((host("http://[::1]:80/a"), host("https://h:1/a:b"), host("http://[::1]/")), ("[::1]", "h", "[::1]"));
    }

    #[test]
    fn remembers_the_key_of_a_server() {
        let (p, keys) = (temp_paths("key"), Memory::default());
        let s = Servers::new(p.clone(), Arc::new(keys.clone()), connect);
        let (a, _) = s.save(None, form("집", "sftp://nas/열쇠1", "u", "맞음")).unwrap();
        assert_eq!(a.key.as_deref(), Some("열쇠1"));
        assert_eq!(Servers::new(p, Arc::new(keys), connect).list()[0].key, a.key);
        // 전의 비밀번호로는 열쇠가 바뀐 서버에 접속하지 않는다. 다시 넣으면 새 열쇠를 받아들인다
        assert_eq!(s.save(Some(&a.id), form("", "sftp://nas/열쇠2", "u", "")).unwrap_err().message, "열쇠가 다름");
        assert_eq!(s.save(Some(&a.id), form("", "sftp://nas/열쇠2", "u", "맞음")).unwrap().0.key.as_deref(), Some("열쇠2"));
        // 다른 방식으로 바꿔도 비밀번호를 다시 넣어야 한다
        assert_eq!(s.save(Some(&a.id), form("", "ftp://nas/", "u", "")).unwrap_err().kind, ErrorKind::Auth);
        for (o, n, ok) in [("http", "https", true), ("ftp", "ftps", true), ("smb", "smb", true), ("ftps", "ftp", false), ("https", "http", false), ("https", "ftp", false), ("sftp", "smb", false)] {
            assert_eq!(as_safe(o, n), ok, "{o} → {n}");
        }
    }

    #[test]
    fn registers_only_what_opens() {
        let (p, keys) = (temp_paths("servers"), Memory::default());
        let s = Servers::new(p.clone(), Arc::new(keys.clone()), connect);
        assert_eq!(s.save(None, form("", "http://nas/v", "u", "틀림")).unwrap_err().kind, ErrorKind::Auth);
        assert!(s.list().is_empty() && keys.0.lock().unwrap().is_empty());
        let (a, warn) = s.save(None, form("", "http://nas/v", "u", "맞음")).unwrap();
        assert_eq!((a.name.as_str(), warn), ("nas", None));
        assert!(!std::fs::read_to_string(p.servers()).unwrap().contains("맞음"));
        // 다시 켜도 키링의 비밀번호로 열린다
        let s = Servers::new(p.clone(), Arc::new(keys.clone()), connect);
        let (list, at) = s.playlist(&a.id, "sub/2.mp4").unwrap();
        assert_eq!((list.len(), at, list[1].display_name().as_str()), (2, 1, "2.mp4"));
        assert_eq!(s.media(&Origin { library: a.id.clone(), path: "1.mp4".into() }).unwrap().credentials.unwrap().password, "맞음");
        s.remove(&a.id).unwrap();
        assert!(s.browse(&a.id, "").is_err() && keys.0.lock().unwrap().is_empty());
        assert!(Servers::new(p, Arc::new(keys), connect).list().is_empty());
    }

    #[test]
    fn works_when_the_keyring_does_not() {
        let s = Servers::new(temp_paths("nokeys"), Arc::new(Memory(Arc::default(), true)), connect);
        let (a, warn) = s.save(None, form("집", "http://nas", "u", "맞음")).unwrap();
        assert!(warn.is_some() && s.browse(&a.id, "").is_ok());
    }
}
