use crate::{Media, PlayError};
use std::cmp::Ordering;

/// 폴더를 따라가며 영상을 고르는 곳(WebDAV 등). 네트워크를 쓰므로 화면 스레드에서 부르지 않는다
pub trait Library: Send + Sync {
    /// `folder` 는 "" 가 맨 위. 볼 수 있는 것만 정렬해 돌려준다
    fn list(&self, folder: &str) -> Result<Vec<Entry>, PlayError>;
    fn media(&self, path: &str) -> Result<Media, PlayError>;
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Entry {
    /// 보여 줄 이름
    pub name: String,
    /// 맨 위에서부터의 자리(퍼센트 인코딩). 이름과 달리 원래 바이트를 잃지 않는다
    pub path: String,
    pub folder: bool,
    pub size: Option<u64>,
}

pub const MEDIA_EXTENSIONS: &[&str] =
    &["mp4", "mkv", "webm", "mov", "avi", "ts", "m2ts", "mts", "mpg", "mpeg", "m4v", "wmv", "flv", "ogv", "3gp", "mp3", "flac", "m4a", "ogg", "opus", "wav"];

/// 영상과 따로 있는 자막
pub const SUBTITLE_EXTENSIONS: &[&str] = &["srt", "smi", "sami", "ass", "ssa", "vtt", "sub", "idx", "sup"];

pub fn is_media_name(n: &str) -> bool {
    n.rsplit_once('.').is_some_and(|(_, e)| MEDIA_EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// 폴더 먼저, 숫자는 크기대로(2화 < 10화)
pub fn sort_entries(v: &mut [Entry]) {
    v.sort_by(|a, b| b.folder.cmp(&a.folder).then_with(|| natural(&a.name, &b.name)));
}
fn natural(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    loop {
        let digits = |s: &str| s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let (da, db) = (digits(a), digits(b));
        let o = if da > 0 && db > 0 {
            let (na, nb) = (a[..da].trim_start_matches('0'), b[..db].trim_start_matches('0'));
            (a, b) = (&a[da..], &b[db..]);
            na.len().cmp(&nb.len()).then_with(|| na.cmp(nb))
        } else {
            let (mut ca, mut cb) = (a.chars(), b.chars());
            let o = match (ca.next(), cb.next()) {
                (None, None) => return Ordering::Equal,
                (x, y) => x.map(|c| c.to_lowercase().next()).cmp(&y.map(|c| c.to_lowercase().next())),
            };
            (a, b) = (ca.as_str(), cb.as_str());
            o
        };
        if o != Ordering::Equal {
            return o;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_like_a_person() {
        let e = |n: &str, folder| Entry { name: n.into(), path: n.into(), folder, size: None };
        let mut v = vec![e("10화.mkv", false), e("2화.mkv", false), e("b", true), e("02화.mkv", false), e("A", true), e("2", false)];
        sort_entries(&mut v);
        assert_eq!(v.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["A", "b", "2", "2화.mkv", "02화.mkv", "10화.mkv"]);
        assert!(is_media_name("a.MKV") && !is_media_name("mkv") && !is_media_name("a.srt"));
    }
}
