use lp_core::{EngineOptions, Location, Loudness, Media, Origin, Still, SubtitleStyle, Track, TrackKind};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

/// OS 마다 다른 저장 위치. 앱이 정해서 넣어 준다
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub config: PathBuf,
    pub data: PathBuf,
}
impl AppPaths {
    fn settings(&self) -> PathBuf {
        self.config.join("settings.json")
    }
    pub(crate) fn servers(&self) -> PathBuf {
        self.config.join("servers.json")
    }
    pub(crate) fn cameras(&self) -> PathBuf {
        self.config.join("cameras.json")
    }
    fn history(&self) -> PathBuf {
        self.data.join("history.json")
    }
    /// 마지막으로 본 장면들
    fn stills(&self) -> PathBuf {
        self.data.join("stills")
    }
    fn still(&self, id: u64) -> PathBuf {
        self.stills().join(format!("{id}.jpg"))
    }
    /// 앱 식별자가 `old` 이던 때의 것을 가져온다. 이미 있는 것은 덮지 않는다.
    /// 복사하지 않고 옮긴다 — 지운 기록이 옛 폴더에 남아 있으면 안 된다
    pub fn adopt(&self, old: &str) {
        for to in [self.settings(), self.servers(), self.cameras(), self.history()] {
            let (Some(folder), Some(name)) = (to.parent(), to.file_name()) else { continue };
            let from = folder.with_file_name(old).join(name);
            if to.exists() || !from.is_file() {
                continue;
            }
            if let Err(e) = std::fs::create_dir_all(folder).and_then(|_| std::fs::rename(&from, &to)) {
                eprintln!("{}: 옮기지 못함({e})", from.display());
            }
        }
        for folder in [&self.config, &self.data] {
            let _ = std::fs::remove_dir(folder.with_file_name(old)); // 비었을 때만 지워진다
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 0.0 ~ 1.0
    pub volume: f64,
    /// 소리를 늦추는 초(음수 = 앞당김). 스피커 탓이므로 모든 영상에 쓴다
    pub audio_delay: f64,
    /// 재생 엔진을 직접 골랐다
    pub chose_engine: bool,
    pub preferences: Preferences,
}
impl Default for Settings {
    fn default() -> Self {
        Self { volume: 1.0, audio_delay: 0.0, chose_engine: false, preferences: Preferences::default() }
    }
}
impl Settings {
    pub fn load(p: &AppPaths) -> Self {
        let mut s: Self = read(&p.settings());
        s.preferences = s.preferences.sane();
        s.volume = if s.volume.is_finite() { s.volume.clamp(0.0, s.preferences.loudest()) } else { 1.0 };
        // 전에는 기본이던 libmpv 를 고르지 않아도 적었다. 이제 기본을 따른다
        if !s.chose_engine && s.preferences.engine == "mpv" {
            s.preferences.engine.clear();
        }
        s.audio_delay = delay(s.audio_delay, MAX_AUDIO_DELAY);
        s
    }
    pub fn save(&self, p: &AppPaths) -> std::io::Result<()> {
        write(&p.settings(), self)
    }
}

/// 설정 창에서 고르는 것
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    /// 재생 엔진의 이름. 바꾸는 것은 [`crate::Player::switch`]. 비었거나 이 빌드에 없는 이름이면 기본 엔진을 쓴다
    pub engine: String,
    /// 보던 자리부터
    pub resume: bool,
    /// 끝나면 목록의 다음 것
    pub autoplay_next: bool,
    /// 목록을 섞어서
    pub shuffle: bool,
    /// "off", 목록 전체 "all", 한 영상만 "one"
    pub repeat: String,
    /// ← → 로 옮기는 초
    pub skip_seconds: f64,
    /// 화면을 누르고 있는 동안 2배속
    pub hold_fast: bool,
    pub hardware: bool,
    /// 작은 소리는 키우고 큰 소리는 줄인다
    pub level_sound: bool,
    /// 음량을 100% 위로도 올릴 수 있다
    pub volume_boost: bool,
    /// 영상마다 다른 소리 크기를 맞춘다. level_sound 를 켜면 그것이 맞추므로 쓰지 않는다
    pub match_loudness: bool,
    /// 그때 맞출 크기(LUFS)
    pub loudness_target: f64,
    /// 소리 장치의 이름표. 비었으면 시스템의 기본
    pub audio_device: String,
    pub subtitle_scale: f64,
    pub subtitle_font: String,
    pub subtitle_bold: bool,
    pub subtitle_color: String,
    pub subtitle_outline_color: String,
    pub subtitle_outline: f64,
    pub subtitle_background: f64,
    pub subtitle_force: bool,
    /// 실험실: "bottom"(끔), 세로쓰기로 "left"·"right"
    pub subtitle_place: String,
    /// 본 것과 보던 자리를 남긴다
    pub keep_history: bool,
    /// 화면의 말(ko·en …). 비었으면 시스템을 따른다. 뜻은 화면이 안다
    pub language: String,
    /// 켤 때 로고를 보인다
    pub start_logo: bool,
    /// 바꾼 단축키만: 하는 일 → 키. 빈 글자 = 없음. 뜻은 화면이 안다
    pub keys: std::collections::BTreeMap<String, String>,
}
impl Default for Preferences {
    fn default() -> Self {
        let s = SubtitleStyle::default();
        Self {
            engine: String::new(),
            resume: true,
            autoplay_next: true,
            shuffle: false,
            repeat: "off".into(),
            skip_seconds: 5.0,
            hold_fast: true,
            hardware: true,
            level_sound: false,
            volume_boost: false,
            match_loudness: false,
            loudness_target: Loudness::STANDARD,
            audio_device: String::new(),
            subtitle_scale: s.scale,
            subtitle_font: s.font,
            subtitle_bold: s.bold,
            subtitle_color: s.color,
            subtitle_outline_color: s.outline_color,
            subtitle_outline: s.outline,
            subtitle_background: s.background,
            subtitle_force: s.force,
            subtitle_place: "bottom".into(),
            keep_history: true,
            language: String::new(),
            start_logo: true,
            keys: Default::default(),
        }
    }
}
impl Preferences {
    /// 파일을 손으로 고쳤어도 쓸 수 있는 값으로
    pub(crate) fn sane(mut self) -> Self {
        let d = Self::default();
        let ok = |v: &mut f64, lo: f64, hi: f64, d: f64| *v = if v.is_finite() { v.clamp(lo, hi) } else { d };
        ok(&mut self.skip_seconds, 1.0, 600.0, d.skip_seconds);
        ok(&mut self.loudness_target, -32.0, -14.0, d.loudness_target);
        ok(&mut self.subtitle_scale, 0.5, 3.0, d.subtitle_scale);
        ok(&mut self.subtitle_outline, 0.0, 10.0, d.subtitle_outline);
        ok(&mut self.subtitle_background, 0.0, 1.0, d.subtitle_background);
        for (v, d) in [(&mut self.subtitle_color, d.subtitle_color), (&mut self.subtitle_outline_color, d.subtitle_outline_color)] {
            let hex = v.strip_prefix('#').is_some_and(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()));
            *v = if hex { v.to_ascii_uppercase() } else { d };
        }
        if !["left", "right"].contains(&self.subtitle_place.as_str()) {
            self.subtitle_place = d.subtitle_place;
        }
        if !["all", "one"].contains(&self.repeat.as_str()) {
            self.repeat = d.repeat;
        }
        if self.subtitle_font.len() > 200 || self.subtitle_font.contains(char::is_control) {
            self.subtitle_font.clear();
        }
        if self.audio_device.len() > 1000 || self.audio_device.contains(char::is_control) {
            self.audio_device.clear();
        }
        if self.language.len() > 20 || self.language.contains(char::is_control) {
            self.language.clear();
        }
        self.keys.retain(|k, v| k.len() <= 40 && v.len() <= 40 && !v.contains(char::is_control));
        while self.keys.len() > 100 {
            self.keys.pop_last();
        }
        self
    }
    /// 올릴 수 있는 가장 큰 음량
    pub(crate) fn loudest(&self) -> f64 {
        if self.volume_boost { lp_core::MAX_VOLUME } else { 1.0 }
    }
    /// 영상마다 크기를 맞추나
    pub(crate) fn matches(&self) -> bool {
        self.match_loudness && !self.level_sound
    }
    pub(crate) fn options(&self) -> EngineOptions {
        let subtitle = SubtitleStyle {
            scale: self.subtitle_scale,
            font: self.subtitle_font.clone(),
            bold: self.subtitle_bold,
            color: self.subtitle_color.clone(),
            outline_color: self.subtitle_outline_color.clone(),
            outline: self.subtitle_outline,
            background: self.subtitle_background,
            force: self.subtitle_force,
        };
        EngineOptions { hardware: self.hardware, level_sound: self.level_sound, match_loudness: self.matches(), audio_device: self.audio_device.clone(), subtitle, subtitle_by_app: self.subtitle_place != "bottom" }
    }
}

pub(crate) const MAX_AUDIO_DELAY: f64 = 5.0;
pub(crate) const MAX_SUBTITLE_DELAY: f64 = 600.0;
/// 쓸 수 있는 값으로. 여러 번 더해 생긴 0.30000000000000004 같은 꼬리도 뗀다
pub(crate) fn delay(s: f64, max: f64) -> f64 {
    if s.is_finite() { (s.clamp(-max, max) * 1000.0).round() / 1000.0 + 0.0 } else { 0.0 }
}

/// 저장하는 주소. 글자로 못 쓰는 파일 이름은 바이트 그대로 남긴다
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Saved {
    File(PathBuf),
    #[cfg(unix)]
    FileBytes(Vec<u8>),
    Http(String),
    Rtsp(String),
    /// 등록한 서버의 것 — 주소와 계정은 서버 쪽에 있다
    Server(Origin),
}
impl Saved {
    fn new(m: &Media) -> Option<Self> {
        if m.is_live() && m.title.is_some() {
            return None; // 등록한 카메라는 카메라 목록에 있다
        }
        if let Some(o) = &m.origin {
            return Some(Self::Server(o.clone()));
        }
        Some(match &m.location {
            _ if m.has_credentials() => return None,
            Location::Text(_) => return None,
            Location::File(p) => {
                let p = std::path::absolute(p).ok()?;
                match p.to_str() {
                    Some(_) => Self::File(p),
                    #[cfg(unix)]
                    None => Self::FileBytes(std::os::unix::ffi::OsStringExt::into_vec(p.into_os_string())),
                    #[cfg(not(unix))]
                    None => return None,
                }
            }
            Location::Http(u) => Self::Http(u.clone()),
            Location::Rtsp(u) => Self::Rtsp(u.clone()),
        })
    }
    fn media(&self) -> Media {
        let location = match self {
            Self::File(p) => Location::File(p.clone()),
            #[cfg(unix)]
            Self::FileBytes(b) => Location::File(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(b.clone()).into()),
            Self::Http(u) => Location::Http(u.clone()),
            Self::Rtsp(u) => Location::Rtsp(u.clone()),
            // 주소는 열 때 서버에서 받는다
            Self::Server(o) => return Media { origin: Some(o.clone()), ..Media::at(Location::Http(String::new())) },
        };
        Media::at(location)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    at: Saved,
    #[serde(default)]
    position: f64,
    #[serde(default)]
    duration: Option<f64>,
    /// 자막을 늦추는 초 — 파일 탓이므로 영상마다 기억한다
    #[serde(default, skip_serializing_if = "is_zero")]
    subtitle_delay: f64,
    /// 메뉴에서 고른 자막. 고른 적이 없으면 None
    #[serde(default, skip_serializing_if = "Option::is_none")]
    choice: Option<Choice>,
    /// 따로 붙인 자막 파일
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subtitle: Option<Saved>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    loudness: Option<Measured>,
    /// 최근 본 것에서 지웠다. 보던 자리는 남아 있고, 다시 보면 도로 나온다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    hidden: bool,
    /// 마지막으로 본 장면의 번호
    #[serde(default, skip_serializing_if = "Option::is_none")]
    still: Option<u64>,
}

/// 잰 소리 크기와 그때의 파일. 파일이 바뀌었으면 다시 잰다
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Measured {
    pub file: Stamp,
    #[serde(flatten)]
    pub loudness: Loudness,
    /// 재생하면서 쟀으면 들은 초
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heard: Option<f64>,
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Stamp {
    size: u64,
    changed: u64,
}
impl Stamp {
    /// 서버의 것. 크기를 묻지 않아도 아는 길이로 가린다
    pub fn lasting(seconds: f64) -> Self {
        Self { size: 0, changed: (seconds * 1000.0) as u64 }
    }
    /// 엔진마다 길이가 조금 다를 수 있다
    pub fn lasts(&self, seconds: f64) -> bool {
        self.size == 0 && self.changed.abs_diff((seconds * 1000.0) as u64) < 2000
    }
    /// 재 볼 수 있는 것은 이 PC 의 파일뿐이다 — 서버의 것은 통째로 내려받아야 한다
    pub fn of(m: &Media) -> Option<Self> {
        let Location::File(p) = &m.location else { return None };
        let f = std::fs::metadata(p).ok().filter(|f| f.is_file())?;
        let changed = f.modified().ok()?.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        Some(Self { size: f.len(), changed })
    }
}
fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

/// 고른 자막. 번호는 엔진마다, 붙는 순서마다 달라서 이름과 언어로 알아본다
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Choice {
    Off,
    /// `nth`: 이름과 언어가 같은 것 가운데 몇 번째인가
    Track { title: Option<String>, language: Option<String>, nth: usize },
}
impl Choice {
    pub fn of(all: &[Track], id: Option<i64>) -> Option<Self> {
        let Some(id) = id else { return Some(Self::Off) };
        let is = |t: &&Track| t.kind == TrackKind::Subtitle;
        let t = all.iter().filter(is).find(|t| t.id == id)?;
        let nth = all.iter().filter(is).filter(|x| (&x.title, &x.language) == (&t.title, &t.language)).position(|x| x.id == id)?;
        Some(Self::Track { title: t.title.clone(), language: t.language.clone(), nth })
    }
    /// 아직 붙지 않았거나 없어졌으면 None
    pub fn find(&self, all: &[Track]) -> Option<i64> {
        let Self::Track { title, language, nth } = self else { return None };
        all.iter().filter(|t| t.kind == TrackKind::Subtitle && (&t.title, &t.language) == (title, language)).nth(*nth).map(|t| t.id)
    }
}

/// 최근에 본 것(앞이 최신)과 보던 자리
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Recent {
    pub index: usize,
    pub name: String,
    pub position: f64,
    pub duration: Option<f64>,
    /// 마지막으로 본 장면([`still`])
    pub still: Option<u64>,
}

/// 마지막으로 본 장면(JPEG). 없으면 빈 것
pub(crate) fn still(p: &AppPaths, id: u64) -> Vec<u8> {
    std::fs::read(p.still(id)).unwrap_or_default()
}

const KEEP: usize = 200;

impl History {
    pub fn load(p: &AppPaths) -> Self {
        read(&p.history())
    }
    pub fn save(&self, p: &AppPaths) -> std::io::Result<()> {
        write(&p.history(), self)
    }
    /// 맨 앞에 적는다. 끝까지 봤으면 자리는 0. 주소에 계정이 있으면 남기지 않는다
    pub(crate) fn record(&mut self, m: &Media, position: f64, duration: Option<f64>, subtitle_delay: f64, subtitle: Option<&Media>, choice: Option<Choice>, loudness: Option<Measured>) {
        let Some(at) = Saved::new(m) else { return };
        let (loudness, still) = (loudness.or_else(|| self.loudness(m)), self.find(m).and_then(|e| e.still));
        self.entries.retain(|e| e.at != at);
        let position = if resumable(position, duration) { position } else { 0.0 };
        self.entries.insert(0, Entry { at, position, duration, subtitle_delay, choice, subtitle: subtitle.and_then(Saved::new), loudness, hidden: false, still });
        self.entries.truncate(KEEP);
    }
    fn find(&self, m: &Media) -> Option<&Entry> {
        let at = Saved::new(m)?;
        self.entries.iter().find(|e| e.at == at)
    }
    pub fn subtitle_delay(&self, m: &Media) -> f64 {
        self.find(m).map_or(0.0, |e| delay(e.subtitle_delay, MAX_SUBTITLE_DELAY))
    }
    pub(crate) fn choice(&self, m: &Media) -> Option<Choice> {
        self.find(m)?.choice.clone()
    }
    pub fn subtitle(&self, m: &Media) -> Option<Media> {
        self.find(m)?.subtitle.as_ref().map(Saved::media)
    }
    pub(crate) fn loudness(&self, m: &Media) -> Option<Measured> {
        self.find(m)?.loudness
    }
    /// 이어서 볼 자리. 처음부터면 0
    pub fn resume(&self, m: &Media) -> f64 {
        self.find(m).map_or(0.0, |e| if resumable(e.position, e.duration) { e.position } else { 0.0 })
    }
    /// 보던 자리만 잊는다. 자막과 소리 크기는 남긴다
    pub(crate) fn rewind(&mut self, m: &Media) {
        let at = Saved::new(m);
        if let Some(e) = self.entries.iter_mut().find(|e| Some(&e.at) == at.as_ref()) {
            e.position = 0.0;
        }
    }
    /// `unfinished` 면 이어서 볼 것만
    pub fn recent(&self, n: usize, unfinished: bool) -> Vec<Recent> {
        self.entries.iter().enumerate().filter(|(_, e)| !e.hidden && (!unfinished || resumable(e.position, e.duration))).take(n).map(|(index, e)| Recent { index, name: e.at.media().display_name(), position: e.position, duration: e.duration, still: e.still }).collect()
    }
    pub fn media(&self, index: usize) -> Option<Media> {
        self.entries.get(index).map(|e| e.at.media())
    }
    /// 최근 본 것에서만 지운다. `index` 가 없으면 모두
    pub fn hide(&mut self, index: Option<usize>) {
        self.entries.iter_mut().enumerate().filter(|(i, _)| index.is_none_or(|n| n == *i)).for_each(|(_, e)| (e.hidden, e.still) = (true, None));
    }
    /// 기록에 있는 것의 마지막 장면을 바꾼다
    pub(crate) fn picture(&mut self, p: &AppPaths, m: &Media, s: &Still) -> std::io::Result<()> {
        let at = Saved::new(m);
        let used: Vec<_> = self.entries.iter().filter_map(|e| e.still).collect();
        let Some(e) = self.entries.iter_mut().find(|e| Some(&e.at) == at.as_ref()) else { return Ok(()) };
        let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_millis() as u64);
        let id = e.still.unwrap_or_else(|| (now()..).find(|i| !used.contains(i)).unwrap_or(1));
        let mut jpeg = vec![];
        let size = |v: u32| u16::try_from(v).map_err(std::io::Error::other);
        jpeg_encoder::Encoder::new(&mut jpeg, 80).encode(&s.rgb, size(s.width)?, size(s.height)?, jpeg_encoder::ColorType::Rgb).map_err(std::io::Error::other)?;
        replace(&p.still(id), &jpeg, false)?;
        e.still = Some(id);
        Ok(())
    }
    /// 기록에서 사라진 것의 장면을 지운다. 지운 기록의 그림이 남아 있으면 안 된다
    pub(crate) fn sweep(&self, p: &AppPaths) {
        let keep: Vec<_> = self.entries.iter().filter_map(|e| e.still).map(|id| p.still(id)).collect();
        for f in std::fs::read_dir(p.stills()).into_iter().flatten().flatten().map(|f| f.path()) {
            if !keep.contains(&f) {
                let _ = std::fs::remove_file(f);
            }
        }
    }
    /// 보던 자리까지 모두 잊는다
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// 97% 를 넘겨 봤으면 다 본 것으로 친다. 앞 5 초도 이어보지 않는다. 길이를 모르면(실시간) 이어볼 자리가 없다
fn resumable(position: f64, duration: Option<f64>) -> bool {
    duration.is_some_and(|d| position.is_finite() && position >= 5.0 && position < d * 0.97)
}

/// 없으면 기본값. 깨졌으면 옆에 남겨 두고 기본값으로 — 앱이 못 켜지는 것보다 낫다
pub(crate) fn read<T: Default + for<'a> Deserialize<'a>>(p: &Path) -> T {
    let Ok(b) = std::fs::read(p) else { return T::default() };
    serde_json::from_slice(&b).unwrap_or_else(|e| {
        eprintln!("{}: 읽을 수 없어 새로 시작함({e})", p.display());
        let _ = std::fs::rename(p, p.with_extension("json.bad"));
        T::default()
    })
}

pub(crate) fn write<T: Serialize>(p: &Path, v: &T) -> std::io::Result<()> {
    replace(p, &serde_json::to_vec_pretty(v)?, true)
}
/// 다 쓴 뒤 바꿔치기한다 — 쓰다 꺼져도 앞의 것이 남는다. 본 것의 기록이라 본인만 읽게 한다.
/// `sync`: 디스크에 닿을 때까지 기다린다
fn replace(p: &Path, new: &[u8], sync: bool) -> std::io::Result<()> {
    std::fs::create_dir_all(p.parent().unwrap_or(Path::new(".")))?;
    if std::fs::read(p).is_ok_and(|old| old == new) {
        return Ok(()); // 멈춰 둔 동안에도 불린다 — 그대로면 디스크를 깨우지 않는다
    }
    let tmp = p.with_extension("tmp");
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&tmp)?;
    f.write_all(new)?;
    if sync {
        f.sync_all()?;
    }
    drop(f);
    std::fs::rename(&tmp, p)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn temp_paths(name: &str) -> AppPaths {
        let d = std::env::temp_dir().join(format!("lp-session-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        AppPaths { config: d.join("config"), data: d.join("data") }
    }

    #[test]
    fn adopts_what_the_old_name_left() {
        let d = temp_paths("adopt").config.parent().unwrap().to_path_buf();
        // 리눅스는 설정과 기록이 따로, Windows 는 한 폴더
        for (config, data) in [("config", "share"), ("roaming", "roaming")] {
            let at = |id: &str| AppPaths { config: d.join(config).join(id), data: d.join(data).join(id) };
            let (old, new) = (at("com.old"), at("im.new"));
            new.adopt("com.old"); // 처음 까는 사람
            assert!(!new.config.exists());
            Settings { volume: 0.3, ..Settings::default() }.save(&old).unwrap();
            let all = |p: &AppPaths| [p.settings(), p.servers(), p.cameras(), p.history()];
            for f in &all(&old)[1..] {
                write(f, &vec![1]).unwrap();
            }
            // 웹 화면이 새 폴더를 먼저 만들어 둔다
            std::fs::create_dir_all(new.data.join("WebKitCache")).unwrap();
            new.adopt("com.old");
            assert_eq!(Settings::load(&new).volume, 0.3);
            assert!(all(&new).iter().all(|f| f.exists()) && !old.config.exists() && !old.data.exists());
            // 옛 앱을 다시 켰더라도 지금 것을 덮지 않는다
            Settings { volume: 0.9, ..Settings::default() }.save(&old).unwrap();
            new.adopt("com.old");
            assert_eq!((Settings::load(&new).volume, Settings::load(&old).volume), (0.3, 0.9));
        }
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn remembers_where_you_were() {
        let p = temp_paths("history");
        let mut h = History::load(&p);
        let (a, b) = (Media::file("/v/가.mkv"), Media::parse("https://h/b.mp4?t=1").unwrap());
        h.record(&a, 60.0, Some(100.0), -1.5, Some(&Media::file("/v/가.smi")), None, None);
        h.record(&b, 97.0, Some(100.0), 0.0, None, None, None); // 거의 끝 → 처음부터
        h.record(&Media::parse("rtsp://u:p@cam/1").unwrap(), 50.0, None, 0.0, None, None, None); // 계정이 있어 남기지 않음
        #[cfg(unix)]
        let odd = Media::file(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(b"/v/\xbf\xb5.mkv".to_vec()));
        #[cfg(unix)]
        h.record(&odd, 30.0, Some(100.0), 0.0, None, None, None);
        h.save(&p).unwrap();
        let h = History::load(&p);
        assert_eq!((h.resume(&a), h.resume(&b), h.resume(&Media::file("/v/나.mkv"))), (60.0, 0.0, 0.0));
        assert!(h.subtitle(&a) == Some(Media::file(std::path::absolute("/v/가.smi").unwrap())) && h.subtitle(&b).is_none()); // Windows 는 드라이브가 붙는다
        assert_eq!((h.subtitle_delay(&a), h.subtitle_delay(&b)), (-1.5, 0.0));
        #[cfg(unix)]
        {
            assert_eq!(h.resume(&odd), 30.0);
            assert!(h.media(0).unwrap() == odd);
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(p.history()).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let names: Vec<_> = h.recent(9, false).into_iter().map(|r| r.name).collect();
        assert_eq!(&names[names.len() - 2..], ["https://h/b.mp4", "가.mkv"]);
        assert!(h.recent(9, true).iter().all(|r| r.name != "https://h/b.mp4") && h.recent(9, true).last().unwrap().name == "가.mkv", "다 본 것은 이어서 볼 것이 아니다");
        let d = Some(7200.0);
        assert_eq!([resumable(6983.0, d), resumable(6985.0, d), resumable(4.0, d), resumable(50.0, None)], [true, false, false, false]);
        assert!(!std::fs::read_to_string(p.history()).unwrap().contains("u:p"));
    }

    #[test]
    fn survives_broken_files() {
        let p = temp_paths("broken");
        std::fs::create_dir_all(&p.config).unwrap();
        std::fs::write(p.settings(), "{깨짐").unwrap();
        assert_eq!(Settings::load(&p), Settings::default());
        assert!(p.settings().with_extension("json.bad").exists());
        std::fs::write(p.settings(), r#"{"volume": 7, "모르는것": 1}"#).unwrap();
        assert_eq!(Settings::load(&p).volume, 1.0);
        std::fs::write(p.settings(), r##"{"preferences": {"subtitle_color": "#ffee00", "subtitle_outline_color": "red", "subtitle_outline": 99, "subtitle_font": "a\nb"}}"##).unwrap();
        let s = Settings::load(&p).preferences;
        assert_eq!((s.subtitle_color.as_str(), s.subtitle_outline_color.as_str(), s.subtitle_outline, s.subtitle_font.as_str()), ("#FFEE00", "#000000", 10.0, ""));
        assert_eq!((delay(0.1 + 0.2, 5.0), delay(-9.0, 5.0), delay(f64::NAN, 5.0)), (0.3, -5.0, 0.0));
    }
}
