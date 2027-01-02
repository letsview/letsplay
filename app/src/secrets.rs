use lp_session::Secrets;

/// Windows 의 자격 증명 하나에 들어가는 글자(UTF-16 으로 2560 바이트). 다른 OS 에는 끝이 없다
pub const MOST: usize = if cfg!(windows) { 1280 } else { usize::MAX };

/// OS 키링. 열쇠는 서버의 id 라 주소나 계정이 키링 목록에 보이지 않는다
pub struct Keyring;

fn entry(id: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new("LetsPlay", id).map_err(|e| e.to_string())
}

impl Secrets for Keyring {
    fn get(&self, id: &str) -> Result<Option<String>, String> {
        match entry(id)?.get_password() {
            Ok(p) => Ok(Some(p)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    fn set(&self, id: &str, secret: &str) -> Result<(), String> {
        entry(id)?.set_password(secret).map_err(|e| e.to_string())
    }
    fn remove(&self, id: &str) {
        if let Ok(e) = entry(id) {
            let _ = e.delete_credential();
        }
    }
}
