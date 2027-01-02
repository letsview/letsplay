//! SSH 로그인에 쓰는 개인 열쇠 파일. OpenSSH·PEM(PKCS#1, PKCS#8)·PuTTY(.ppk)
use crate::{failed, refused};
use lp_core::PlayError;
use russh::keys::{decode_secret_key, Algorithm, Error, PrivateKey};

/// 열쇠 파일로 보기에는 너무 큰 것
const MOST: usize = 64 << 10;

/// 고른 파일이 개인 열쇠인지 본다. 암호가 걸린 것은 겉만 본다
pub fn key_text(file: Vec<u8>) -> Result<String, PlayError> {
    let t = String::from_utf8(file).ok().filter(|t| t.len() <= MOST).ok_or_else(strange)?;
    let t = t.trim_start_matches('\u{feff}').trim().to_string();
    if ["ssh-", "ecdsa-", "sk-", "---- BEGIN SSH2 PUBLIC", "-----BEGIN PUBLIC", "-----BEGIN RSA PUBLIC"].iter().any(|p| t.starts_with(p)) {
        return Err(failed("공개 열쇠 파일입니다. 이름 끝에 .pub 이 붙지 않은 개인 열쇠를 고르세요"));
    }
    if !locked(&t) {
        open(&t, "")?;
    }
    Ok(t)
}

pub fn open(text: &str, password: &str) -> Result<PrivateKey, PlayError> {
    let locked = locked(text);
    if locked && password.is_empty() {
        return Err(refused("개인 열쇠에 암호가 걸려 있습니다. 열쇠 암호를 넣으세요"));
    }
    let k = decode_secret_key(text, locked.then_some(password)).map_err(|_| if locked { refused("개인 열쇠의 암호가 맞지 않음") } else { strange() })?;
    match k.algorithm() {
        Algorithm::Ed25519 | Algorithm::Ecdsa { .. } | Algorithm::Rsa { .. } => Ok(k),
        _ => Err(failed("이 종류의 개인 열쇠는 쓸 수 없습니다. Ed25519, ECDSA, RSA 열쇠를 쓰세요")),
    }
}

fn locked(text: &str) -> bool {
    if text.starts_with("PuTTY-User-Key-File-") {
        return !text.lines().any(|l| l.trim_end() == "Encryption: none");
    }
    text.contains("ENCRYPTED") || (text.contains("BEGIN OPENSSH") && matches!(decode_secret_key(text, None), Err(Error::KeyIsEncrypted)))
}

fn strange() -> PlayError {
    failed("읽을 수 없는 개인 열쇠 파일입니다")
}

#[cfg(test)]
mod tests {
    use super::*;
    use lp_core::ErrorKind;

    /// 시험에만 쓰는 열쇠. ssh-keygen·openssl·puttygen 으로 만들었고 암호는 "열쇠 pw"
    const OPEN: [&str; 6] = [include_str!("../keys/ed25519"), include_str!("../keys/ecdsa"), include_str!("../keys/rsa"), include_str!("../keys/rsa.pem"), include_str!("../keys/rsa.pk8"), include_str!("../keys/ed25519.ppk")];
    const LOCKED: [&str; 4] = [include_str!("../keys/ed25519.pw"), include_str!("../keys/rsa.pw.pem"), include_str!("../keys/rsa.pw.pk8"), include_str!("../keys/ed25519.pw.ppk")];

    #[test]
    fn opens_every_kind_of_key() {
        for (i, k) in OPEN.iter().enumerate() {
            // Windows 에서 저장한 것처럼 줄 끝과 앞머리가 달라도 된다. 쓸데없이 넣은 암호는 넘어간다
            let k = k.replace('\r', ""); // Windows 에서 받은 저장소는 벌써 바뀌어 있다
            for t in [k.clone(), format!("\u{feff}{}", k.replace('\n', "\r\n"))] {
                let t = key_text(t.into_bytes()).unwrap_or_else(|e| panic!("{i}: {e:?}"));
                assert!(open(&t, "").is_ok() && open(&t, "x").is_ok(), "{i}");
            }
        }
        for (i, k) in LOCKED.iter().enumerate() {
            let t = key_text(k.as_bytes().to_vec()).unwrap_or_else(|e| panic!("{i}: {e:?}"));
            assert!(open(&t, "열쇠 pw").is_ok(), "{i}");
            let (none, wrong) = (open(&t, "").unwrap_err(), open(&t, "틀림").unwrap_err());
            assert!(none.kind == ErrorKind::Auth && wrong.kind == ErrorKind::Auth && none.message != wrong.message, "{i}");
        }
    }

    #[test]
    fn refuses_what_is_not_a_private_key() {
        assert!(key_text(include_bytes!("../keys/ed25519.pub").to_vec()).unwrap_err().message.contains(".pub"));
        for b in [vec![], b"hello".to_vec(), vec![0xff; 9], vec![b'a'; MOST + 1], OPEN[0].as_bytes()[..120].to_vec()] {
            assert_eq!(key_text(b).unwrap_err().message, strange().message);
        }
    }
}
