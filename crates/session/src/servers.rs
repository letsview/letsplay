use crate::store::{read, write};
use crate::AppPaths;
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

    /// 실제로 열어 본 뒤에 등록한다. 비밀번호를 키링에 못 넣으면 이번에만 쓰고, 그 사실을 돌려준다
    pub fn add(&self, name: &str, url: &str, user: &str, password: &str) -> Result<(Server, Option<String>), PlayError> {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        let (url, user) = (url.trim(), user.trim());
        let host = url.split_once("://").map_or(url, |(_, r)| r).split('/').next().unwrap_or(url);
        let name = if name.trim().is_empty() { host } else { name.trim() };
        let s = Server { id: format!("{stamp:x}"), name: name.into(), url: url.into(), user: user.into() };
        let lib = (self.connect)(&s, who(&s, Some(password.into())))?;
        lib.list("")?;
        let warn = if user.is_empty() { None } else { self.secrets.set(&s.id, password).err().map(|e| format!("비밀번호를 저장하지 못해 이번에만 씁니다: {e}")) };
        let mut l = self.list.lock().unwrap();
        l.push(s.clone());
        write(&self.paths.servers(), &*l).map_err(|e| failed(format!("저장하지 못함: {e}")))?;
        self.open.lock().unwrap().insert(s.id.clone(), lib.into());
        Ok((s, warn))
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
        let s = self.list().into_iter().find(|s| s.id == id).ok_or_else(|| failed("지워진 서버의 것"))?;
        let password = if s.user.is_empty() { None } else { self.secrets.get(id).map_err(|e| PlayError::new(ErrorKind::Auth, format!("비밀번호를 꺼내지 못함: {e}")))? };
        if !s.user.is_empty() && password.is_none() {
            return Err(PlayError::new(ErrorKind::Auth, "저장된 비밀번호가 없음 — 서버를 지우고 다시 등록하세요"));
        }
        let lib: Arc<dyn Library> = (self.connect)(&s, who(&s, password))?.into();
        self.open.lock().unwrap().insert(id.into(), lib.clone());
        Ok(lib)
    }

    pub fn browse(&self, id: &str, folder: &str) -> Result<Vec<Entry>, PlayError> {
        self.library(id)?.list(folder)
    }

    /// 고른 영상이 든 폴더의 영상 모두와, 고른 것의 번호
    pub fn playlist(&self, id: &str, path: &str) -> Result<(Vec<Media>, usize), PlayError> {
        let lib = self.library(id)?;
        let folder = path.rsplit_once('/').map_or("", |(f, _)| f);
        let v: Vec<_> = lib.list(folder)?.into_iter().filter(|e| !e.folder).collect();
        let at = v.iter().position(|e| e.path == path).ok_or_else(|| failed("서버에 그 파일이 없음"))?;
        Ok((v.iter().map(|e| lib.media(&e.path)).collect::<Result<_, _>>()?, at))
    }

    pub fn media(&self, o: &Origin) -> Result<Media, PlayError> {
        self.library(&o.library)?.media(&o.path)
    }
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
    struct Fake(String, Option<Credentials>);
    impl Library for Fake {
        fn list(&self, folder: &str) -> Result<Vec<Entry>, PlayError> {
            if self.1.as_ref().is_some_and(|c| c.password != "맞음") {
                return Err(PlayError::new(ErrorKind::Auth, "틀림"));
            }
            let at = if folder.is_empty() { String::new() } else { format!("{folder}/") };
            Ok(["sub", "1.mp4", "2.mp4"].map(|n| Entry { name: n.into(), path: format!("{at}{n}"), folder: n == "sub", size: None }).into())
        }
        fn media(&self, path: &str) -> Result<Media, PlayError> {
            let mut m = Media::at(Location::Http(format!("http://h/{path}")));
            (m.credentials, m.origin) = (self.1.clone(), Some(Origin { library: self.0.clone(), path: path.into() }));
            Ok(m)
        }
    }
    pub fn connect(s: &Server, c: Option<Credentials>) -> Result<Box<dyn Library>, PlayError> {
        Ok(Box::new(Fake(s.id.clone(), c)))
    }

    #[test]
    fn registers_only_what_opens() {
        let (p, keys) = (temp_paths("servers"), Memory::default());
        let s = Servers::new(p.clone(), Arc::new(keys.clone()), connect);
        assert_eq!(s.add("", "http://nas/v", "u", "틀림").unwrap_err().kind, ErrorKind::Auth);
        assert!(s.list().is_empty() && keys.0.lock().unwrap().is_empty());
        let (a, warn) = s.add("", "http://nas/v", "u", "맞음").unwrap();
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
        let (a, warn) = s.add("집", "http://nas", "u", "맞음").unwrap();
        assert!(warn.is_some() && s.browse(&a.id, "").is_ok());
    }
}
