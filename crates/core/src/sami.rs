//! 여러 언어가 한 파일에 든 SAMI(.smi) 자막을 언어별로 나눈다. FFmpeg 은 언어를 가리지 않아 섞이거나 한쪽이 사라진다.

/// 한 언어의 자막
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SamiPart {
    /// 보여 줄 언어 이름
    pub language: String,
    /// 그 언어만 든 SAMI
    pub text: String,
}

/// 먼저 고를 것(한국어)부터 준다. 언어가 하나뿐이거나 SAMI 가 아니면 비어 있다 — 원래 파일을 그대로 쓰면 된다
pub fn split_sami(file: &[u8]) -> Vec<SamiPart> {
    let text = decode_text(file);
    let low = text.to_ascii_lowercase(); // 바이트 자리는 그대로다
    let Some(first) = low.find("<sync") else { return vec![] };
    let end = low.rfind("</body").filter(|e| *e > first).unwrap_or(text.len());
    // (언어 표시, 나눈 글, 글자가 있나)
    let mut found: Vec<(String, String, bool)> = vec![];
    let mut at = first;
    while at < end {
        let next = low[at + 5..end].find("<sync").map_or(end, |i| at + 5 + i);
        let Some(open) = low[at..next].find('>').map(|i| at + i + 1) else { break };
        let marks: Vec<usize> = low[open..next].match_indices("<p").map(|(i, _)| open + i).filter(|i| low[i + 2..].starts_with(|c: char| c == '>' || c.is_whitespace())).collect();
        for (i, &p) in marks.iter().enumerate() {
            let stop = marks.get(i + 1).copied().unwrap_or(next);
            let Some(close) = low[p..stop].find('>').map(|i| p + i + 1) else { continue };
            let Some(class) = class(&low[p..close]) else { continue };
            let k = found.iter().position(|f| f.0 == class).unwrap_or_else(|| {
                found.push((class, String::new(), false));
                found.len() - 1
            });
            let f = &mut found[k];
            f.1.push_str(&text[at..open]);
            f.1.push_str(text[p..stop].trim_end());
            f.1.push('\n');
            f.2 |= speaks(&low[close..stop]);
        }
        at = next;
    }
    found.retain(|f| f.2);
    if found.len() < 2 {
        return vec![];
    }
    let mut v: Vec<SamiPart> = vec![];
    for (class, body, _) in found {
        let mut language = name(&text[..first], &low[..first], &class);
        if v.iter().any(|p| p.language == language) {
            language = format!("{language} ({})", class.to_uppercase());
        }
        v.push(SamiPart { language, text: format!("<SAMI>\n<BODY>\n{body}</BODY>\n</SAMI>\n") });
    }
    v.sort_by_key(|p| !p.language.starts_with("한국어"));
    v
}

/// 글자 파일의 내용. UTF-8 도 UTF-16 도 아니면 한국어(CP949)로 읽는다
pub fn decode_text(b: &[u8]) -> String {
    if let Some((e, skip)) = encoding_rs::Encoding::for_bom(b) {
        return e.decode_without_bom_handling(&b[skip..]).0.into_owned();
    }
    std::str::from_utf8(b).map_or_else(|_| encoding_rs::EUC_KR.decode(b).0.into_owned(), String::from)
}
/// `<p class=krcc>` 의 krcc
fn class(tag: &str) -> Option<String> {
    let v = tag[tag.find("class")? + 5..].trim_start().strip_prefix('=')?.trim_start().trim_start_matches(['"', '\'']);
    let v = v.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '>')).next()?;
    (!v.is_empty()).then(|| v.into())
}
/// 꾸밈과 빈칸 말고 보일 글자가 있나
fn speaks(s: &str) -> bool {
    let mut tag = false;
    s.replace("&nbsp;", " ").chars().any(|c| {
        match c {
            '<' => tag = true,
            '>' => tag = false,
            _ => return !tag && !c.is_whitespace(),
        }
        false
    })
}
/// 머리말의 `.KRCC { Name:한국어; lang:ko-KR; }` 에서, 없으면 표시의 앞 글자로
fn name(head: &str, low: &str, class: &str) -> String {
    let rule = low.match_indices(&format!(".{class}")).map(|(i, m)| i + m.len()).find(|i| low[*i..].trim_start().starts_with('{'));
    let value = |key: &str| {
        let start = rule?;
        let end = start + low[start..].find('}')?;
        let i = low[start..end].match_indices(key).map(|(i, _)| start + i).find(|i| !low[..*i].ends_with(|c: char| c.is_alphanumeric() || c == '-'))? + key.len();
        let v = head[i..end].trim_start().strip_prefix(':')?.split(';').next()?.trim().trim_matches(['"', '\'']);
        (!v.is_empty()).then(|| v.to_string())
    };
    let known = |s: &str| {
        Some(match s.to_ascii_lowercase().get(..2)? {
            "ko" | "kr" => "한국어",
            "en" | "eg" => "English",
            "ja" | "jp" => "日本語",
            "zh" | "cn" | "ch" => "中文",
            _ => return None,
        }.to_string())
    };
    value("lang").and_then(|l| known(&l)).or_else(|| value("name")).or_else(|| known(class)).unwrap_or_else(|| class.to_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "<SAMI><HEAD><STYLE TYPE=\"text/css\"><!--\nP { font-family:굴림; }\n.ENCC { Name:영어; lang: en-US; SAMIType:CC; }\n.KRCC {Name:Korean;lang:ko-KR;}\n.FRCC{Name:'Français';lang:fr-FR}\n--></STYLE></HEAD>\n<BODY>\n";

    #[test]
    fn splits_languages() {
        // 한 시각에 함께, 따로따로, 따옴표·소문자·다른 속성
        let s = format!("{HEAD}<SYNC Start=0><P Class=ENCC>Hi<br>you\n<P Class=KRCC>안녕\n<SYNC Start=900><P Class=ENCC>&nbsp;<P Class=KRCC>&nbsp;\n<sync start=2000><p id=x class=\"krcc\"><font color=red>둘</font>\n<SYNC Start=2000><P Class='ENCC'>two</BODY></SAMI>");
        let v = split_sami(s.as_bytes());
        assert_eq!(v.iter().map(|p| p.language.as_str()).collect::<Vec<_>>(), ["한국어", "English"]);
        assert_eq!(v[0].text, "<SAMI>\n<BODY>\n<SYNC Start=0><P Class=KRCC>안녕\n<SYNC Start=900><P Class=KRCC>&nbsp;\n<sync start=2000><p id=x class=\"krcc\"><font color=red>둘</font>\n</BODY>\n</SAMI>\n");
        assert!(v[1].text.contains("Hi<br>you") && v[1].text.contains("two\n</BODY>") && !v[1].text.contains('안'));
        // 옛 EUC-KR 과 UTF-16
        assert_eq!(split_sami(&encoding_rs::EUC_KR.encode(&s).0), v);
        let wide: Vec<u8> = std::iter::once(0xfeff).chain(s.encode_utf16()).flat_map(u16::to_le_bytes).collect();
        assert_eq!(split_sami(&wide), v);
    }

    #[test]
    fn leaves_the_rest_alone() {
        let one = format!("{HEAD}<SYNC Start=0><P Class=KRCC>안녕<SYNC Start=9><P Class=ENCC>&nbsp;<br>");
        for s in ["", "<SYNC", "<sync start=1><p", "1\n00:00:00,000 --> 00:00:01,000\n글\n", "<SYNC Start=0><P>표시 없음<SYNC Start=5><P>둘", &one] {
            assert!(split_sami(s.as_bytes()).is_empty(), "{s}");
        }
    }

    #[test]
    fn names_languages() {
        let find = |s: &str| split_sami(s.as_bytes()).into_iter().map(|p| p.language).collect::<Vec<_>>();
        assert_eq!(find(&format!("{HEAD}<SYNC Start=0><P Class=FRCC>oui<P Class=ENCC>yes")), ["Français", "English"]);
        assert_eq!(find("<SYNC Start=0><P Class=EGCC>a<P Class=KRCC>가<P Class=XX>?<P Class=KR2>나"), ["한국어", "한국어 (KR2)", "English", "XX"]);
    }
}
