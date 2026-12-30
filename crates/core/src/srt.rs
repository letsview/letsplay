//! 앞머리가 어긋난 SubRip(.srt) 자막을 바로잡는다. FFmpeg 은 "번호, 그다음 줄에 시각"으로 시작하지 않으면 SRT 로 알아보지 못한다.
use crate::decode_text;

/// 고칠 것이 있으면 고친 글. 멀쩡하거나 SRT 가 아니면 None — 원래 파일을 그대로 쓰면 된다
pub fn mend_srt(file: &[u8]) -> Option<String> {
    let text = decode_text(file);
    let mut lines = text.split_inclusive('\n').scan(0, |at, l| {
        *at += l.len();
        Some((*at - l.len(), l.trim()))
    });
    let (start, first) = lines.by_ref().find(|(_, l)| !l.is_empty())?;
    let time = if is_time(first) { start } else { lines.find(|(_, l)| is_time(l))?.0 };
    // 첫 줄이 번호이고 바로 다음 줄이 시각이면 멀쩡하다
    if text[start..time].lines().count() == 1 && first.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(format!("1\n{}", &text[time..]))
}
/// `00:01:02,345 --> 00:01:04,000`
fn is_time(l: &str) -> bool {
    let clock = |s: &str| {
        let mut n = s.trim().split([':', ',', '.']);
        (0..4).all(|_| n.next().is_some_and(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit())))
    };
    l.split_once("-->").is_some_and(|(a, _)| clock(a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mends_only_a_broken_head() {
        const REST: &str = "00:00:01,000 --> 00:00:02,000\r\n가\r\n\r\n2\r\n00:00:03,000 --> 00:00:04,000\r\n나\r\n";
        let good = format!("1\n{REST}");
        // 번호가 없거나, 앞에 다른 글이 있거나, 번호와 시각 사이가 벌어진 것
        for head in ["", "\u{feff}", "\r\n\r\n", "만든이: 아무개\r\n\r\n1\r\n", "1\r\n\r\n", "1화\n"] {
            assert_eq!(mend_srt(format!("{head}{REST}").as_bytes()).as_ref(), Some(&good), "{head:?}");
        }
        assert_eq!(mend_srt(&encoding_rs::EUC_KR.encode(REST).0), Some(good));
        for head in ["1\r\n", "\u{feff}0\n", "\n 12 \n"] {
            assert_eq!(mend_srt(format!("{head}{REST}").as_bytes()), None, "{head:?}");
        }
        for other in ["", "\n\n", "1", "가나다\n라", "WEBVTT\n\n가", "[Script Info]\nTitle: --> "] {
            assert_eq!(mend_srt(other.as_bytes()), None, "{other:?}");
        }
    }
}
