use crate::store::{read, write};
use crate::{AppPaths, Secrets};
use lp_core::*;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

/// 등록한 카메라. 비밀번호는 여기에 없다
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Camera {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub transport: Transport,
}

pub struct Cameras {
    paths: AppPaths,
    secrets: Arc<dyn Secrets>,
    list: Mutex<Vec<Camera>>,
    /// 키링에 넣지 못한 비밀번호(이번에만)
    kept: Mutex<Vec<(String, String)>>,
}

fn failed(m: impl Into<String>) -> PlayError {
    PlayError::new(ErrorKind::Open, m)
}

impl Cameras {
    pub fn new(paths: AppPaths, secrets: Arc<dyn Secrets>) -> Self {
        Self { list: Mutex::new(read(&paths.cameras())), paths, secrets, kept: Mutex::default() }
    }
    pub fn list(&self) -> Vec<Camera> {
        self.list.lock().unwrap().clone()
    }

    /// 꺼져 있는 카메라도 등록할 수 있게 연결해 보지는 않는다.
    /// 제조사가 알려 주는 rtsp://계정:비밀번호@… 꼴을 그대로 넣어도 비밀번호는 떼어 키링에 둔다
    pub fn add(&self, name: &str, url: &str, user: &str, password: &str, transport: Transport) -> Result<Option<String>, PlayError> {
        let Location::Rtsp(url) = Media::parse(url)?.location else {
            return Err(PlayError::new(ErrorKind::BadAddress, "rtsp:// 로 시작하는 주소를 넣으세요"));
        };
        let (scheme, rest) = url.split_once("://").unwrap_or(("rtsp", &url));
        let (host, path) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
        let text = |s: &str| String::from_utf8_lossy(&decode(s)).into_owned();
        let (mut user, mut password, mut bare) = (user.trim().to_string(), password.to_string(), host);
        if let Some((who, h)) = host.rsplit_once('@') {
            bare = h;
            if user.is_empty() {
                let (u, p) = who.split_once(':').unwrap_or((who, ""));
                (user, password) = (text(u), text(p));
            }
        }
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        let name = if name.trim().is_empty() { bare } else { name.trim() };
        let c = Camera { id: format!("cam-{stamp:x}"), name: name.into(), url: format!("{scheme}://{bare}{path}"), user, transport };
        let warn = if c.user.is_empty() { None } else { self.secrets.set(&c.id, &password).err().map(|e| format!("비밀번호를 저장하지 못해 이번에만 씁니다: {e}")) };
        if warn.is_some() {
            self.kept.lock().unwrap().push((c.id.clone(), password));
        }
        let mut l = self.list.lock().unwrap();
        l.push(c);
        write(&self.paths.cameras(), &*l).map_err(|e| failed(format!("저장하지 못함: {e}")))?;
        Ok(warn)
    }

    pub fn remove(&self, id: &str) -> Result<(), PlayError> {
        self.secrets.remove(id);
        self.kept.lock().unwrap().retain(|(i, _)| i != id);
        let mut l = self.list.lock().unwrap();
        l.retain(|c| c.id != id);
        write(&self.paths.cameras(), &*l).map_err(|e| failed(format!("저장하지 못함: {e}")))
    }

    fn media(&self, c: &Camera) -> Result<Media, PlayError> {
        let mut m = Media::at(Location::Rtsp(c.url.clone()));
        (m.title, m.transport) = (Some(c.name.clone()), c.transport);
        if !c.user.is_empty() {
            let kept = self.kept.lock().unwrap().iter().find(|(i, _)| *i == c.id).map(|(_, p)| p.clone());
            let password = match kept {
                Some(p) => Some(p),
                None => self.secrets.get(&c.id).map_err(|e| PlayError::new(ErrorKind::Auth, format!("비밀번호를 꺼내지 못함: {e}")))?,
            };
            let password = password.ok_or_else(|| PlayError::new(ErrorKind::Auth, "저장된 비밀번호가 없음 — 카메라를 지우고 다시 등록하세요"))?;
            m.credentials = Some(Credentials { user: c.user.clone(), password });
        }
        Ok(m)
    }

    /// 카메라 모두를 목록으로(이전·다음으로 바꿔 본다)와 고른 것의 번호. 비밀번호가 없는 다른 카메라는 뺀다
    pub fn playlist(&self, id: &str) -> Result<(Vec<Media>, usize), PlayError> {
        let (mut v, mut at) = (vec![], None);
        for c in self.list() {
            match self.media(&c) {
                Ok(m) => {
                    if c.id == id {
                        at = Some(v.len());
                    }
                    v.push(m);
                }
                Err(e) if c.id == id => return Err(e),
                Err(_) => {}
            }
        }
        Ok((v, at.ok_or_else(|| failed("지워진 카메라"))?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::servers::tests::Memory;
    use crate::store::tests::temp_paths;

    #[test]
    fn keeps_passwords_out_of_the_file() {
        let (p, keys) = (temp_paths("cameras"), Arc::new(Memory::default()));
        let c = Cameras::new(p.clone(), keys.clone());
        assert!(c.add("", "http://cam/", "", "", Transport::Tcp).is_err());
        assert_eq!(c.add("현관", "rtsp://admin:p%40ss@10.0.0.5:554/s?ch=1", "", "", Transport::Udp).unwrap(), None);
        c.add("", "rtsp://cam2/live", "u", "비밀", Transport::Tcp).unwrap();
        c.add("", "rtsp://cam3", "", "", Transport::Tcp).unwrap();
        let saved = std::fs::read_to_string(p.cameras()).unwrap();
        assert!(!saved.contains("ss@") && !saved.contains("비밀") && saved.contains("rtsp://10.0.0.5:554/s?ch=1"), "{saved}");
        let c = Cameras::new(p, keys);
        let l = c.list();
        let (v, at) = c.playlist(&l[1].id).unwrap();
        assert_eq!((v.len(), at, v[0].display_name().as_str(), v[1].display_name().as_str()), (3, 1, "현관", "cam2"));
        assert_eq!((v[0].address().unwrap().as_slice(), v[0].transport), (&b"rtsp://admin:p%40ss@10.0.0.5:554/s?ch=1"[..], Transport::Udp));
        assert!(v[2].credentials.is_none());
        c.remove(&l[1].id).unwrap();
        assert!(c.playlist(&l[1].id).is_err() && c.list().len() == 2);
    }
}
