use crate::{Media, PlayError};
use std::cmp::Ordering;

/// 폴더를 따라가며 영상을 고르는 곳(WebDAV 등). 네트워크를 쓰므로 화면 스레드에서 부르지 않는다
pub trait Library: Send + Sync {
    /// `folder` 는 "" 가 맨 위. 폴더와 영상·자막만 정렬해 돌려준다
    fn list(&self, folder: &str) -> Result<Vec<Entry>, PlayError>;
    fn media(&self, path: &str) -> Result<Media, PlayError>;
    /// 작은 파일(자막)을 통째로. `most` 바이트를 넘으면 실패한다
    fn read(&self, path: &str, most: u64) -> Result<Vec<u8>, PlayError>;
    /// 연 서버를 다음에 알아볼 것(SSH 열쇠의 지문). 인증서처럼 달리 확인하는 방식에는 없다
    fn identity(&self) -> Option<String> {
        None
    }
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
    has_extension(n, MEDIA_EXTENSIONS)
}
pub fn is_subtitle_name(n: &str) -> bool {
    has_extension(n, SUBTITLE_EXTENSIONS)
}
fn has_extension(n: &str, list: &[&str]) -> bool {
    n.rsplit_once('.').is_some_and(|(_, e)| list.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// 저절로 붙이는 자막은 이만큼까지
const MOST_SUBTITLES: usize = 10;

/// 폴더에 있는 것 가운데 `video` 의 자막. 먼저 고를 것부터 준다.
/// 이름이 같거나(영화.srt) 뒤에 말이 더 붙은 것(영화.ko.srt). `loose` 면 영상이 하나뿐인 폴더에서는 이름이 달라도 그 영상의 것으로 본다
pub fn subtitles_of<'a>(video: &str, all: &'a [Entry], loose: bool) -> Vec<&'a Entry> {
    let stem = |n: &str| n.rsplit_once('.').map_or(n, |(s, _)| s).to_lowercase();
    let me = stem(video);
    let subs: Vec<_> = all.iter().filter(|e| !e.folder && is_subtitle_name(&e.name)).collect();
    // .idx 와 짝인 .sub 는 따로 열 수 없다
    let paired = |e: &Entry| has_extension(&e.name, &["sub"]) && subs.iter().any(|x| has_extension(&x.name, &["idx"]) && stem(&x.name) == stem(&e.name));
    let mine = |e: &Entry| stem(&e.name).strip_prefix(&me).is_some_and(|r| r.is_empty() || r.starts_with('.'));
    let alone = loose && all.iter().filter(|e| !e.folder && is_media_name(&e.name)).count() == 1;
    let mut v: Vec<_> = subs.iter().copied().filter(|e| !paired(e)).collect();
    if v.iter().any(|e| mine(e)) || !alone {
        v.retain(|e| mine(e));
    }
    let korean = |s: &str| s.split(|c: char| !c.is_alphanumeric()).any(|w| matches!(w, "ko" | "kr" | "kor" | "korean" | "한국어" | "한글"));
    v.sort_by_key(|e| {
        let s = stem(&e.name);
        if s == me { 0 } else if korean(s.strip_prefix(&me).unwrap_or(&s)) { 1 } else { 2 }
    });
    v.truncate(MOST_SUBTITLES);
    v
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
    fn finds_the_subtitles_of_a_video() {
        let find = |video: &str, names: &[&str]| {
            let v: Vec<_> = names.iter().map(|n| Entry { name: (*n).into(), path: (*n).into(), folder: n.ends_with('/'), size: None }).collect();
            subtitles_of(video, &v, true).iter().map(|e| e.name.clone()).collect::<Vec<_>>()
        };
        assert_eq!(find("1화.mkv", &["1화.mkv", "2화.mkv", "1화.en.srt", "1화.ko.srt", "1화.SMI", "10화.srt", "1화 예고.srt"]), ["1화.SMI", "1화.ko.srt", "1화.en.srt"]);
        assert_eq!(find("Movie.mp4", &["movie.idx", "movie.sub", "Movie.mp4", "b.mp4"]), ["movie.idx"]);
        // 영상이 하나뿐이면 이름이 달라도. 맞는 이름이 있으면 그것만
        assert_eq!(find("a.mp4", &["a.mp4", "2_English.srt", "3_Korean.srt", "sub.srt/"]), ["3_Korean.srt", "2_English.srt"]);
        assert_eq!(find("a.mp4", &["a.mp4", "a.srt", "b.srt"]), ["a.srt"]);
        assert!(find("a.mp4", &["a.mp4", "b.mp4", "c.srt"]).is_empty());
        let v = ["a.mp4", "b.srt"].map(|n| Entry { name: n.into(), path: n.into(), folder: false, size: None });
        assert!(subtitles_of("a.mp4", &v, false).is_empty());
    }

    #[test]
    fn sorts_like_a_person() {
        let e = |n: &str, folder| Entry { name: n.into(), path: n.into(), folder, size: None };
        let mut v = vec![e("10화.mkv", false), e("2화.mkv", false), e("b", true), e("02화.mkv", false), e("A", true), e("2", false)];
        sort_entries(&mut v);
        assert_eq!(v.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["A", "b", "2", "2화.mkv", "02화.mkv", "10화.mkv"]);
        assert!(is_media_name("a.MKV") && !is_media_name("mkv") && !is_media_name("a.srt"));
    }
}
