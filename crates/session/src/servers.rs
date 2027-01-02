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

/// 긴 것을 나누어 담는다. Windows 의 자격 증명 하나에는 2560 바이트까지만 들어가 RSA 열쇠가 넘친다
pub struct InPieces<S>(pub S, pub usize);
impl<S: Secrets> InPieces<S> {
    fn name(id: &str, n: usize) -> String {
        if n == 0 { id.into() } else { format!("{id}#{n}") }
    }
    /// `from` 번째부터의 조각을 지운다
    fn trim(&self, id: &str, from: usize) {
        if self.1 == usize::MAX {
            return;
        }
        for n in from.. {
            let name = Self::name(id, n);
            if !matches!(self.0.get(&name), Ok(Some(_))) {
                break;
            }
            self.0.remove(&name);
        }
    }
}
impl<S: Secrets> Secrets for InPieces<S> {
    fn get(&self, id: &str) -> Result<Option<String>, String> {
        let Some(mut all) = self.0.get(id)? else { return Ok(None) };
        // 가득 찬 것 뒤에만 다음 것이 있다
        let (mut n, mut last) = (1, all.chars().count());
        while last == self.1 {
            let Some(s) = self.0.get(&Self::name(id, n))? else { break };
            (n, last) = (n + 1, s.chars().count());
            all += &s;
        }
        Ok(Some(all))
    }
    fn set(&self, id: &str, secret: &str) -> Result<(), String> {
        if secret.chars().count() <= self.1 {
            self.0.set(id, secret)?;
            self.trim(id, 1);
            return Ok(());
        }
        let c: Vec<char> = secret.chars().collect();
        let mut n = 0;
        for p in c.chunks(self.1) {
            // 앞부분만 남은 것을 나중에 읽지 않게 한다
            self.0.set(&Self::name(id, n), &p.iter().collect::<String>()).inspect_err(|_| self.remove(id))?;
            n += 1;
        }
        self.trim(id, n);
        Ok(())
    }
    fn remove(&self, id: &str) {
        self.trim(id, 1);
        self.0.remove(id);
    }
}

/// 등록한 서버. 비밀번호와 개인 열쇠는 여기에 없다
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
    /// 비밀번호 대신 쓰는 개인 열쇠 파일의 이름. 내용은 키링에 있다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_key: Option<String>,
}
impl Server {
    /// 키링에서 개인 열쇠를 찾는 이름
    fn key_id(&self) -> String {
        format!("{}.key", self.id)
    }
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
    /// 개인 열쇠로 로그인하면 그 파일의 이름. 그때 `password` 는 열쇠의 암호다
    pub login_key: String,
    /// 열쇠 파일의 글. 고칠 때 비우면 전의 것을 그대로 쓴다
    pub key_text: String,
}

/// 서버 종류를 모른 채 여는 법만 받는다. 마지막은 개인 열쇠
pub type Connect = fn(&Server, Option<Credentials>, Option<&str>) -> Result<Box<dyn Library>, PlayError>;

pub struct Servers {
    paths: AppPaths,
    secrets: Arc<dyn Secrets>,
    connect: Connect,
    list: Mutex<Vec<Server>>,
    /// 연 것과, 키링에 못 넣은 비밀번호로 연 것
    open: Mutex<HashMap<String, Arc<dyn Library>>>,
}

fn refused(m: impl Into<String>) -> PlayError {
    PlayError::new(ErrorKind::Auth, m)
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
        let mut s = Server { id: id.map_or_else(|| format!("{stamp:x}"), Into::into), name: name.into(), url: url.into(), user: user.into(), hidden: f.hidden, key: None, login_key: Some(f.login_key).filter(|k| !k.is_empty() && scheme(url) == "sftp") };
        let mut password = f.password;
        // 저장된 비밀번호를 다른 서버나 암호화되지 않은 길로 보내지 않는다
        let moved = |o: &Server| host(&o.url) != host(url) || !as_safe(&scheme(&o.url), &scheme(url));
        let (mut key, mut keep) = (None, false);
        if s.login_key.is_some() {
            if f.key_text.is_empty() {
                let o = old.as_ref().filter(|o| o.login_key.is_some()).ok_or_else(|| refused("개인 열쇠 파일을 고르세요"))?;
                if moved(o) {
                    return Err(refused("서버가 바뀌어 개인 열쇠를 다시 골라야 합니다"));
                }
                key = Some(self.secrets.get(&s.key_id()).ok().flatten().ok_or_else(|| refused("저장된 개인 열쇠가 없어 다시 골라야 합니다"))?);
                keep = password.is_empty();
                if keep {
                    s.key = o.key.clone();
                    password = self.secrets.get(&s.id).ok().flatten().unwrap_or_default();
                }
            } else {
                key = Some(f.key_text.clone());
            }
        } else if let Some(o) = old.as_ref().filter(|o| password.is_empty() && !user.is_empty() && o.user == user) {
            keep = true;
            // 전의 것은 비밀번호가 아니라 열쇠의 암호다
            if o.login_key.is_some() {
                return Err(PlayError::new(ErrorKind::Auth, "저장된 비밀번호가 없어 다시 넣어야 합니다"));
            }
            if moved(o) {
                return Err(PlayError::new(ErrorKind::Auth, "서버가 바뀌어 비밀번호를 다시 넣어야 합니다"));
            }
            // 비밀번호를 다시 넣었을 때만 서버의 새 열쇠를 받아들인다
            s.key = o.key.clone();
            password = self.secrets.get(&s.id).ok().flatten().ok_or_else(|| PlayError::new(ErrorKind::Auth, "저장된 비밀번호가 없어 다시 넣어야 합니다"))?;
        }
        let lib = (self.connect)(&s, who(&s, Some(password.clone())), key.as_deref())?;
        lib.list("")?;
        s.key = lib.identity();
        if s.login_key.is_none() && old.as_ref().is_some_and(|o| o.login_key.is_some()) {
            self.secrets.remove(&s.key_id());
        }
        let lost = |e| format!("비밀번호를 저장하지 못해 이번에만 씁니다: {e}");
        let warn = if let Some(k) = key {
            let kept = if f.key_text.is_empty() { Ok(()) } else { self.secrets.set(&s.key_id(), &k) };
            if password.is_empty() {
                self.secrets.remove(&s.id);
            }
            let words = if keep || password.is_empty() { Ok(()) } else { self.secrets.set(&s.id, &password) };
            kept.and(words).err().map(|e| format!("개인 열쇠를 저장하지 못해 이번에만 씁니다: {e}"))
        } else if user.is_empty() {
            self.secrets.remove(&s.id);
            None
        } else if keep {
            None
        } else {
            self.secrets.set(&s.id, &password).err().map(lost)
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
        if let Ok(s) = self.find(id).map(|s| s.login_key.is_some().then_some(s)) {
            s.inspect(|s| self.secrets.remove(&s.key_id()));
        }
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
        let take = |id: &str| self.secrets.get(id).map_err(|e| PlayError::new(ErrorKind::Auth, format!("비밀번호를 꺼내지 못함: {e}")));
        let password = if s.user.is_empty() { None } else { take(id)? };
        let key = match s.login_key {
            Some(_) => Some(take(&s.key_id())?.ok_or_else(|| refused("저장된 개인 열쇠가 없음 — 서버의 수정에서 다시 고르세요"))?),
            None => None,
        };
        if !s.user.is_empty() && password.is_none() && key.is_none() {
            return Err(PlayError::new(ErrorKind::Auth, "저장된 비밀번호가 없음 — 서버의 수정에서 다시 넣으세요"));
        }
        let lib: Arc<dyn Library> = (self.connect)(&s, who(&s, password), key.as_deref())?.into();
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
    pub fn connect(s: &Server, c: Option<Credentials>, login: Option<&str>) -> Result<Box<dyn Library>, PlayError> {
        // sftp 서버의 열쇠는 경로가 정한다
        let key = s.url.strip_prefix("sftp://").map(|r| r.rsplit('/').next().unwrap_or("").to_string());
        if s.key.is_some() && s.key != key {
            return Err(PlayError::new(ErrorKind::Auth, "열쇠가 다름"));
        }
        // 개인 열쇠의 글은 그것의 암호다
        let c = match (login, c) {
            (Some(k), Some(c)) if c.password != k => return Err(PlayError::new(ErrorKind::Auth, "열쇠의 암호가 틀림")),
            (Some(_), _) => None,
            (None, c) => c,
        };
        Ok(Box::new(Fake(s.id.clone(), c, key)))
    }

    fn form(name: &str, url: &str, user: &str, password: &str) -> ServerForm {
        ServerForm { name: name.into(), url: url.into(), user: user.into(), password: password.into(), ..Default::default() }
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
    fn logs_in_with_a_private_key() {
        let (p, keys) = (temp_paths("login"), Memory::default());
        let s = Servers::new(p.clone(), Arc::new(keys.clone()), connect);
        let f = |url: &str, user: &str, password: &str, text: &str| ServerForm { login_key: "id_a".into(), key_text: text.into(), ..form("집", url, user, password) };
        let no = |r: Result<(Server, Option<String>), PlayError>| r.unwrap_err().message;
        assert_eq!(no(s.save(None, f("sftp://nas/1", "u", "", ""))), "개인 열쇠 파일을 고르세요");
        assert_eq!(no(s.save(None, f("sftp://nas/1", "u", "틀림", "비밀글"))), "열쇠의 암호가 틀림");
        let (a, _) = s.save(None, f("sftp://nas/1", "u", "비밀글", "비밀글")).unwrap();
        assert_eq!((a.login_key.as_deref(), keys.0.lock().unwrap().len()), (Some("id_a"), 2));
        assert!(!std::fs::read_to_string(p.servers()).unwrap().contains("비밀글"));
        assert!(Servers::new(p.clone(), Arc::new(keys.clone()), connect).browse(&a.id, "").is_ok());
        // 고치지 않은 열쇠는 그대로 쓰되, 서버의 열쇠가 바뀌었거나 다른 서버면 다시 고르게 한다
        s.save(Some(&a.id), f("sftp://nas:22/1", "v", "", "")).unwrap();
        assert_eq!(no(s.save(Some(&a.id), f("sftp://nas/2", "v", "", ""))), "열쇠가 다름");
        assert!(no(s.save(Some(&a.id), f("sftp://other/1", "v", "비밀글", ""))).contains("다시 골라야"));
        // 열쇠의 암호를 비밀번호로 보내지 않는다
        assert!(no(s.save(Some(&a.id), form("", "sftp://nas/1", "v", ""))).contains("다시 넣어야"));
        // 다른 방식에서는 열쇠를 쓰지 않는다
        assert_eq!(s.save(Some(&a.id), f("ftp://nas/", "v", "맞음", "비밀글")).unwrap().0.login_key, None);
        assert_eq!(keys.0.lock().unwrap().len(), 1, "쓰지 않는 열쇠가 남음");
        s.save(Some(&a.id), f("sftp://nas/1", "v", "비밀글", "비밀글")).unwrap();
        s.remove(&a.id).unwrap();
        assert!(keys.0.lock().unwrap().is_empty());
    }

    #[test]
    fn keeps_long_secrets_in_pieces() {
        let m = Memory::default();
        let s = InPieces(m.clone(), 4);
        for t in ["", "가", "abcd", "abcde", "가나다라마바사아", "abcdefghij", "x"] {
            s.set("i", t).unwrap();
            assert_eq!(s.get("i").unwrap().as_deref(), Some(t), "{t}");
            assert!(m.0.lock().unwrap().values().all(|v| v.chars().count() <= 4));
        }
        s.set("i", "abcdefghij").unwrap();
        s.remove("i");
        assert!(m.0.lock().unwrap().is_empty() && s.get("i").unwrap().is_none());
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
