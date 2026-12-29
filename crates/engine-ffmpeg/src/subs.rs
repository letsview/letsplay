//! 자막 트랙들: 영상 안의 것과 따로 있는 파일. 글자는 libass 가 화면 크기에 맞춰 그리고, 그림 자막은 영상 자리에 맞춰 늘인다
use lp_core::*;
use std::collections::HashSet;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicU64, Ordering};

#[repr(C)]
struct Style {
    font: *const c_char,
    size: f64,
    outline: f64,
    bottom: f64,
    side: f64,
    zoom: f64,
    color: u32,
    outline_color: u32,
    back_color: u32,
    bold: c_int,
    boxed: c_int,
    force: c_int,
}
type Each = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, f64);
extern "C" {
    fn lpass_new() -> *mut c_void;
    fn lpass_free(a: *mut c_void);
    fn lptrack_free(t: *mut c_void);
    fn lptrack_is_text(t: *mut c_void) -> c_int;
    fn lptrack_codec(t: *mut c_void) -> *const c_char;
    fn lptrack_decode(t: *mut c_void, k: *mut c_void, shift: f64, from: *mut f64, to: *mut f64) -> c_int;
    fn lptrack_text(t: *mut c_void, i: c_int) -> *const c_char;
    fn lptrack_image(t: *mut c_void, i: c_int, area: *mut c_int, out: *mut u8) -> c_int;
    fn lptrack_add(t: *mut c_void, text: *const c_char, from: i64, length: i64);
    fn lpsub_embedded(a: *mut c_void, f: *mut c_void, i: c_int) -> *mut c_void;
    fn lpsub_file(a: *mut c_void, p: *const u8, n: i64, name: *const c_char, each: Each, who: *mut c_void) -> *mut c_void;
    fn lpsub_load(url: *const c_char, most: i64, out: *mut *mut u8, size: *mut i64) -> c_int;
    fn lpsub_unload(b: *mut u8);
    fn lpass_draw(a: *mut c_void, t: *mut c_void, s: *const Style, inset: f64, again: c_int, v: *const c_int, ms: i64, area: *mut c_int, out: *mut *mut c_void) -> i64;
    fn lpass_paint(m: *mut c_void, area: *const c_int, b: *mut u8);
}

struct Line {
    from: f64,
    to: f64,
    text: String,
}
struct Picture {
    from: f64,
    to: f64,
    /// x, y, 폭, 높이, 그리고 자막이 놓인 판의 폭과 높이
    parts: Vec<([c_int; 6], Vec<u8>)>,
}
/// 트랙 하나의 내용. 탐색하면 같은 조각이 또 오므로 한 번만 넣는다
#[derive(Default)]
struct Content {
    lines: Vec<Line>,
    seen: HashSet<(i64, i64, String)>,
    pictures: Vec<Picture>,
}
struct Item {
    info: Track,
    stream: Option<c_int>,
    raw: *mut c_void,
    content: Content,
}
impl Drop for Item {
    fn drop(&mut self) {
        unsafe { lptrack_free(self.raw) }
    }
}

/// 그림 자막은 크다. 이만큼만 두고, 뒤로 가면 다시 읽는다
const PICTURES: usize = 64;

impl Content {
    unsafe fn decode(&mut self, t: *mut c_void, k: *mut c_void, shift: f64) {
        let (mut from, mut to) = (0.0, 0.0);
        let n = lptrack_decode(t, k, shift, &mut from, &mut to);
        if n < 0 {
            return;
        }
        if lptrack_is_text(t) != 0 {
            let to = if to < 0.0 { from + 10.0 } else { to };
            for i in 0..n {
                let p = lptrack_text(t, i);
                if p.is_null() {
                    continue;
                }
                let raw = CStr::from_ptr(p).to_string_lossy();
                let ms = |s: f64| (s * 1000.0).round() as i64;
                let body = raw.split_once(',').map_or("", |x| x.1); // 맨 앞은 순서 번호라 읽을 때마다 다르다
                if !self.seen.insert((ms(from), ms(to), body.into())) {
                    continue;
                }
                lptrack_add(t, p, ms(from), ms(to) - ms(from));
                self.lines.push(Line { from, to, text: plain(body.splitn(8, ',').last().unwrap_or("")) });
            }
            return;
        }
        // 그림은 다음 것이 앞의 것을 지운다
        self.pictures.retain(|p| p.from != from);
        for p in &mut self.pictures {
            if p.from < from {
                p.to = p.to.min(from);
            }
        }
        let next = self.pictures.iter().map(|p| p.from).filter(|f| *f > from).fold(f64::MAX, f64::min);
        let mut parts = vec![];
        for i in 0..n {
            let mut area = [0; 6];
            if lptrack_image(t, i, area.as_mut_ptr(), std::ptr::null_mut()) != 0 {
                let mut px = vec![0; area[2] as usize * area[3] as usize * 4];
                lptrack_image(t, i, area.as_mut_ptr(), px.as_mut_ptr());
                parts.push((area, px));
            }
        }
        self.pictures.push(Picture { from, to: if to < 0.0 { next } else { to.min(next) }, parts });
        if self.pictures.len() > PICTURES {
            self.pictures.remove(0);
        }
    }
    /// 지금 보일 글자
    fn text(&self, at: f64) -> String {
        self.lines.iter().filter(|l| l.from <= at && at < l.to && !l.text.is_empty()).map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n")
    }
}
unsafe extern "C" fn each(who: *mut c_void, t: *mut c_void, k: *mut c_void, shift: f64) {
    (*(who as *mut Content)).decode(t, k, shift);
}

/// ASS 의 모양 표시를 뺀 글자
fn plain(s: &str) -> String {
    let (mut out, mut rest, mut drawing) = (String::new(), s, false);
    while let Some(c) = rest.chars().next() {
        if let (true, Some(end)) = (c == '{', rest.find('}')) {
            // \p1 부터 \p0 까지는 글자가 아니라 그림이다
            for t in rest[1..end].split('\\').filter_map(|t| t.strip_prefix('p')?.parse::<u32>().ok()) {
                drawing = t > 0;
            }
            rest = &rest[end + 1..];
            continue;
        }
        let (c, n) = match rest.get(..2) {
            Some("\\N" | "\\n") => ('\n', 2),
            Some("\\h") => (' ', 2),
            _ => (c, c.len_utf8()),
        };
        if !drawing {
            out.push(c);
        }
        rest = &rest[n..];
    }
    out.trim().into()
}

/// "#RRGGBB" → RRGGBBTT
fn color(s: &str, clear: u32) -> u32 {
    u32::from_str_radix(s.trim_start_matches('#'), 16).unwrap_or(0xFFFFFF) << 8 | clear
}

/// 따로 있는 자막을 통째로 읽는다. 네트워크를 기다릴 수 있다
pub fn load(m: &Media) -> Result<Vec<u8>, PlayError> {
    const MOST: i64 = 64 << 20;
    let bad = |e: String| PlayError::new(ErrorKind::Subtitle, e);
    let bytes = match &m.location {
        Location::Text(t) => return Ok(t.as_bytes().to_vec()),
        Location::File(p) => match std::fs::metadata(p).map_err(|e| bad(e.to_string()))? {
            f if !f.is_file() || f.len() > MOST as u64 => return Err(bad("자막 파일이 아님".into())),
            _ => std::fs::read(p).map_err(|e| bad(e.to_string()))?,
        },
        _ => {
            let url = CString::new(m.address()?).map_err(|_| bad("쓸 수 없는 글자가 있음".into()))?;
            let (mut p, mut n) = (std::ptr::null_mut(), 0);
            let r = unsafe { lpsub_load(url.as_ptr(), MOST, &mut p, &mut n) };
            if r < 0 {
                return Err(bad(super::error(r).message));
            }
            let v = if p.is_null() { vec![] } else { unsafe { std::slice::from_raw_parts(p, n as usize) }.to_vec() };
            unsafe { lpsub_unload(p) };
            v
        }
    };
    let binary = !(bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF])) && bytes.iter().take(4096).any(|b| *b == 0);
    Ok(if binary { bytes } else { decode_text(&bytes).into_bytes() })
}

/// 영상이 놓인 모양
#[derive(Clone, Copy, Default, PartialEq)]
pub struct View {
    pub screen: (i32, i32),
    /// 원본의 크기
    pub video: (u32, u32),
    /// 화면에서 영상의 자리. 넘칠 수 있다
    pub area: (i32, i32, i32, i32),
}

pub struct Subs {
    ass: *mut c_void,
    items: Vec<Item>,
    selected: Option<i64>,
    made: i64,
    style: SubtitleStyle,
    by_app: bool,
    inset: f64,
    pub delay: f64,
    /// 모양·크기·트랙이 바뀌어 처음부터 그려야 한다
    again: bool,
    view: View,
    text: String,
    /// 지금 그려 둔 그림 자막의 시각
    picture: Option<f64>,
}
unsafe impl Send for Subs {}
impl Drop for Subs {
    fn drop(&mut self) {
        self.clear();
    }
}
impl Default for Subs {
    fn default() -> Self {
        Self { ass: std::ptr::null_mut(), items: vec![], selected: None, made: 0, style: Default::default(), by_app: false, inset: 0.0, delay: 0.0, again: true, view: Default::default(), text: String::new(), picture: None }
    }
}

/// 달라진 것만 담는다
#[derive(Default)]
pub struct Drawn {
    pub overlay: Option<Option<Overlay>>,
    pub text: Option<String>,
}

impl Subs {
    pub fn clear(&mut self) {
        self.items.clear();
        unsafe { lpass_free(self.ass) }; // 영상에 든 글꼴까지 버린다
        self.ass = std::ptr::null_mut();
        (self.selected, self.again, self.picture) = (None, true, None);
        self.text.clear();
    }
    fn ass(&mut self) -> *mut c_void {
        if self.ass.is_null() {
            self.ass = unsafe { lpass_new() };
        }
        self.ass
    }
    /// 영상 안의 `i` 번째 스트림. 자막이 아니면 무시한다. 다시 연 것이면 있던 것을 그대로 쓴다
    pub fn embed(&mut self, format: *mut c_void, i: c_int, info: Option<Track>) {
        if self.items.iter().any(|x| x.stream == Some(i)) || self.ass().is_null() {
            return;
        }
        let raw = unsafe { lpsub_embedded(self.ass, format, i) };
        if let (false, Some(info)) = (raw.is_null(), info) {
            self.items.push(Item { info, stream: Some(i), raw, content: Default::default() });
        }
    }
    pub fn add(&mut self, m: &Media, bytes: &[u8], select: bool) -> Result<(), PlayError> {
        let name = if matches!(m.location, Location::Text(_)) { "a.smi".into() } else { m.display_name() };
        let name = CString::new(name).unwrap_or_default();
        let mut content = Box::<Content>::default();
        let a = self.ass();
        let raw = if a.is_null() { a } else { unsafe { lpsub_file(a, bytes.as_ptr(), bytes.len() as i64, name.as_ptr(), each, &mut *content as *mut _ as *mut c_void) } };
        if raw.is_null() {
            return Err(PlayError::new(ErrorKind::Subtitle, "알 수 없는 자막 형식"));
        }
        self.made += 1;
        let codec = unsafe { CStr::from_ptr(lptrack_codec(raw)) }.to_string_lossy().into_owned();
        let id = 10000 + self.made;
        self.items.push(Item { info: Track { kind: TrackKind::Subtitle, id, title: Some(m.display_name()), language: None, codec: Some(codec), selected: false }, stream: None, raw, content: *content });
        if select {
            self.select(Some(id));
        }
        Ok(())
    }
    pub fn select(&mut self, id: Option<i64>) {
        self.selected = id.filter(|i| self.items.iter().any(|x| x.info.id == *i));
        self.again = true;
    }
    pub fn tracks(&self) -> impl Iterator<Item = Track> + '_ {
        self.items.iter().map(|x| Track { selected: Some(x.info.id) == self.selected, ..x.info.clone() })
    }
    pub fn configure(&mut self, style: &SubtitleStyle, by_app: bool) {
        (self.style, self.by_app, self.again) = (style.clone(), by_app, true);
    }
    pub fn inset(&mut self, f: f64) {
        (self.inset, self.again) = (f.clamp(0.0, 0.5), true);
    }
    /// 영상과 함께 읽은 자막 조각
    pub fn feed(&mut self, stream: c_int, packet: *mut c_void, shift: f64) {
        if let Some(x) = self.items.iter_mut().find(|x| x.stream == Some(stream)) {
            unsafe { x.content.decode(x.raw, packet, shift) }
        }
    }
    /// 영상의 `at` 초에 보일 것
    pub fn draw(&mut self, at: f64, view: View) -> Drawn {
        let View { screen, video, area } = view;
        let at = at - self.delay;
        if self.view != view {
            (self.view, self.again) = (view, true);
        }
        let item = self.items.iter().find(|x| Some(x.info.id) == self.selected);
        let text = item.map(|x| x.content.text(at)).unwrap_or_default();
        let mut out = Drawn::default();
        if text != self.text {
            self.text = text.clone();
            out.text = Some(text);
        }
        if screen.0 <= 0 || screen.1 <= 0 {
            return out;
        }
        let again = std::mem::take(&mut self.again);
        out.overlay = match item {
            Some(i) if unsafe { lptrack_is_text(i.raw) } == 0 => {
                let now = i.content.pictures.iter().find(|p| p.from <= at && at < p.to && !p.parts.is_empty());
                if !again && self.picture == now.map(|p| p.from) {
                    return out;
                }
                self.picture = now.map(|p| p.from);
                Some(now.and_then(|p| paste(p, view)))
            }
            Some(i) if !self.by_app => {
                let s = &self.style;
                let font = CString::new(if s.font.is_empty() { "sans-serif" } else { &s.font }).unwrap_or_default();
                let style = Style {
                    font: font.as_ptr(),
                    size: 46.0 * s.scale,
                    outline: s.outline,
                    bottom: 34.0,
                    side: 19.0,
                    zoom: s.scale.max(0.1),
                    color: color(&s.color, 0),
                    outline_color: color(&s.outline_color, 0),
                    back_color: 255 - (s.background.clamp(0.0, 1.0) * 255.0).round() as u32,
                    bold: s.bold as c_int,
                    boxed: (s.background > 0.0) as c_int,
                    force: s.force as c_int,
                };
                // 글자는 잘리지 않게 화면 안에 둔다. 모양이 정해진 자막(ASS)은 영상과 함께 움직인다
                let (mut x, mut y, mut w, mut h) = area;
                if s.force || i.info.codec.as_deref() != Some("ass") {
                    let (x1, y1) = ((x + w).min(screen.0), (y + h).min(screen.1));
                    (x, y) = (x.max(0), y.max(0));
                    (w, h) = (x1 - x, y1 - y);
                }
                let (v, mut area, mut m) = ([screen.0, screen.1, x, y, w, h, video.0 as i32, video.1 as i32], [0; 4], std::ptr::null_mut());
                let n = unsafe { lpass_draw(self.ass, i.raw, &style, self.inset, again as c_int, v.as_ptr(), (at * 1000.0) as i64, area.as_mut_ptr(), &mut m) };
                if n < 0 {
                    return out;
                }
                Some((n > 0).then(|| {
                    let mut rgba = vec![0; n as usize];
                    unsafe { lpass_paint(m, area.as_ptr(), rgba.as_mut_ptr()) };
                    overlay(screen, area, rgba)
                }))
            }
            _ if again => Some(None),
            _ => None,
        };
        out
    }
}

fn overlay(screen: (i32, i32), [x, y, width, height]: [c_int; 4], rgba: Vec<u8>) -> Overlay {
    static SERIAL: AtomicU64 = AtomicU64::new(1);
    Overlay { screen, x, y, width, height, rgba, serial: SERIAL.fetch_add(1, Ordering::Relaxed) }
}

/// 그림 자막을 한 장으로 모은다. 늘이는 것은 그리는 쪽이 한다
fn paste(p: &Picture, View { screen, video, area: (vx, vy, vw, vh) }: View) -> Option<Overlay> {
    let a = p.parts.first()?.0;
    let (bw, bh) = if a[4] > 0 && a[5] > 0 { (a[4], a[5]) } else { (video.0 as i32, video.1 as i32) };
    let edge = |i: usize, f: fn(i32, i32) -> i32| p.parts.iter().map(|(a, _)| if i < 2 { a[i] } else { a[i - 2] + a[i] }).reduce(f).unwrap_or(0);
    let (x0, y0, x1, y1) = (edge(0, i32::min), edge(1, i32::min), edge(2, i32::max), edge(3, i32::max));
    let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
    let mut rgba = vec![0; w * h * 4];
    for (a, px) in &p.parts {
        for (row, line) in px.chunks(a[2] as usize * 4).enumerate() {
            let at = ((a[1] - y0) as usize + row) * w * 4 + (a[0] - x0) as usize * 4;
            rgba[at..at + line.len()].copy_from_slice(line);
        }
    }
    // 판은 원본 영상의 가운데에 비율대로 놓이고, 영상이 화면에서 늘어난 만큼 함께 늘어난다.
    // 이 판을 기준으로 한 화면의 크기를 거꾸로 셈한다
    let (ow, oh) = (video.0.max(1) as f64, video.1.max(1) as f64);
    let k = (bw as f64 / ow).max(bh as f64 / oh);
    let (kx, ky) = (k * ow / vw.max(1) as f64, k * oh / vh.max(1) as f64);
    let size = ((screen.0 as f64 * kx).round() as i32, (screen.1 as f64 * ky).round() as i32);
    let (dx, dy) = ((vx as f64 * kx + (ow * k - bw as f64) / 2.0).round() as i32, (vy as f64 * ky + (oh * k - bh as f64) / 2.0).round() as i32);
    Some(overlay(size, [x0 + dx, y0 + dy, w as i32, h as i32], rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: View = View { screen: (1280, 720), video: (1280, 720), area: (0, 0, 1280, 720) };
    fn subs(name: &str, body: &[u8]) -> Subs {
        let p = std::env::temp_dir().join(format!("lp-subs-{}-{name}", std::process::id()));
        std::fs::write(&p, body).unwrap();
        let (mut s, m) = (Subs::default(), Media::file(&p));
        s.add(&m, &load(&m).unwrap(), true).unwrap();
        std::fs::remove_file(p).unwrap();
        s
    }
    const SRT: &str = "1\n00:00:01,000 --> 00:00:02,000\n<i>첫</i> 줄\n둘째\n\n2\n00:00:03,000 --> 00:00:04,000\n끝\n";

    #[test]
    fn draws_text_where_it_belongs() {
        let mut s = subs("a.srt", SRT.as_bytes());
        assert!(matches!(s.draw(0.5, VIEW), Drawn { overlay: Some(None), text: None }));
        let d = s.draw(1.5, VIEW);
        assert_eq!(d.text.as_deref(), Some("첫 줄\n둘째"));
        let o = d.overlay.unwrap().unwrap();
        assert!(o.y > 540 && o.y + o.height < 720 && (o.x + o.width / 2 - 640).abs() < 14, "{} {} {} {}", o.x, o.y, o.width, o.height);
        assert!(o.rgba.chunks(4).any(|p| p == [255; 4]) && o.rgba.chunks(4).all(|p| p[0] <= p[3]));
        assert!(s.draw(1.6, VIEW).overlay.is_none(), "같은 것을 또 그림");
        // 조작 화면을 피해 올리고, 크게 하고, 색을 바꾼다
        s.inset(0.2);
        let up = s.draw(1.6, VIEW).overlay.unwrap().unwrap();
        assert!((o.y - up.y - 144).abs() < 30, "{} → {}", o.y, up.y);
        s.inset(0.0);
        s.configure(&SubtitleStyle { scale: 2.0, color: "#FF0000".into(), ..Default::default() }, false);
        let big = s.draw(1.6, VIEW).overlay.unwrap().unwrap();
        assert!(big.height > o.height * 16 / 10, "{} → {}", o.height, big.height);
        assert!(big.rgba.chunks(4).any(|p| p == [255, 0, 0, 255]));
        // 잘라서 채워도 글자는 화면 안에, 보통 크기로
        s.configure(&Default::default(), false);
        let cut = s.draw(1.6, View { area: (-300, -200, 1880, 1120), ..VIEW }).overlay.unwrap().unwrap();
        assert!((cut.y - o.y).abs() < 4 && (cut.height - o.height).abs() < 4, "{} {}", cut.y, cut.height);
        // 화면이 그리면 글자만 알린다
        s.configure(&Default::default(), true);
        assert!(matches!(s.draw(1.6, VIEW).overlay, Some(None)));
        assert_eq!(s.draw(3.5, VIEW).text.as_deref(), Some("끝"));
        s.delay = 2.0;
        assert_eq!(s.draw(3.5, VIEW).text.as_deref(), Some("첫 줄\n둘째"));
        s.select(None);
        assert_eq!(s.draw(3.5, VIEW).text.as_deref(), Some(""));
    }
    #[test]
    fn reads_old_encodings_and_styled_files() {
        let (old, _, _) = encoding_rs::EUC_KR.encode(SRT);
        assert_eq!(subs("b.srt", &old).draw(3.5, VIEW).text.as_deref(), Some("끝"));
        let utf16: Vec<u8> = [0xFF, 0xFE].into_iter().chain(SRT.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        assert_eq!(subs("c.srt", &utf16).draw(1.5, VIEW).text.as_deref(), Some("첫 줄\n둘째"));
        let ass = "[Script Info]\nScriptType: v4.00+\nPlayResX: 640\nPlayResY: 360\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,sans-serif,30,&H0000FF00,&H0,&H0,&H0,0,0,0,0,100,100,0,0,1,1,0,8,10,10,10,1\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\b1}위,쪽\\N글\nDialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,{\\p1}m 0 0 l 9 9{\\p0}옆\n";
        let mut s = subs("d.ass", ass.as_bytes());
        let d = s.draw(1.5, VIEW);
        assert_eq!(d.text.as_deref(), Some("위,쪽\n글"));
        let o = d.overlay.unwrap().unwrap();
        assert!(o.y < 60 && o.rgba.chunks(4).any(|p| p == [0, 255, 0, 255]), "파일에 적힌 자리와 색이 아님: {}", o.y);
        assert_eq!(s.draw(3.5, VIEW).text.as_deref(), Some("옆"));
        s.configure(&SubtitleStyle { color: "#FF0000".into(), force: true, ..Default::default() }, false);
        assert!(s.draw(1.5, VIEW).overlay.unwrap().unwrap().rgba.chunks(4).any(|p| p == [255, 0, 0, 255]));
        let mut none = Subs::default();
        assert_eq!(none.add(&Media::file("x.srt"), b"\x7fELF nothing", true).unwrap_err().kind, ErrorKind::Subtitle);
    }
    #[test]
    fn picture_subtitles_fill_the_video_area() {
        let p = Picture { from: 0.0, to: 1.0, parts: vec![([100, 900, 200, 50, 1920, 1080], vec![255; 200 * 50 * 4])] };
        // 1920x1080 영상이 1280x960 화면의 가운데(위아래 120 씩 검다)
        let o = paste(&p, View { screen: (1280, 960), video: (1920, 1080), area: (0, 120, 1280, 720) }).unwrap();
        let k = 1280.0 / o.screen.0 as f64;
        assert_eq!(((o.x as f64 * k).round(), (o.y as f64 * k).round(), (o.width as f64 * k).round()), (67.0, 720.0, 133.0));
        // 늘려서 채우면 자막도 함께 늘어난다
        let o = paste(&p, View { screen: (1920, 2160), video: (1920, 1080), area: (0, 0, 1920, 2160) }).unwrap();
        assert_eq!((o.screen, o.y, o.height), ((1920, 1080), 900, 50));
    }
}
