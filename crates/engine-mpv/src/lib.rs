//! libmpv 재생 엔진. mpv 의 속성 이름과 옵션은 이 크레이트 밖으로 나가지 않는다.
mod ffi;
mod render;

use lp_core::*;
use std::ffi::{c_char, c_int, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

/// Mpv::cover 의 값
const SHOWN: u8 = 0;
const WAITING_FILE: u8 = 1; // 열라고 했다
const WAITING_PICTURE: u8 = 2; // 새 파일이 시작됐다

/// mpv 핸들. 엔진·알림 스레드·렌더러가 나눠 갖고 마지막이 닫는다
/// (렌더 컨텍스트보다 먼저 닫으면 안 된다).
pub(crate) struct Mpv {
    api: ffi::Api,
    h: ffi::handle,
    quit: AtomicBool,
    /// 지금 연 것이 실시간인가
    live: AtomicBool,
    /// 재생하면서 소리 크기를 재나
    hears: AtomicBool,
    /// mpv 는 다음 영상의 첫 그림이 나올 때까지 앞 영상의 마지막 그림을 준다. 그동안 가린다
    cover: AtomicU8,
    /// mpv 가 아무 스레드에서나 부른다. Mpv 는 Arc 안에 있어 주소가 바뀌지 않는다
    redraw: Mutex<Option<RedrawFn>>,
    /// 글자 자막은 앱이 그린다
    by_app: AtomicBool,
    /// 그래픽 카드로 풀기
    hardware: AtomicBool,
    /// 화면을 NVIDIA 드라이버로 그린다
    nvidia: AtomicBool,
}
// mpv 의 클라이언트 API 는 여러 스레드에서 불러도 된다
unsafe impl Send for Mpv {}
unsafe impl Sync for Mpv {}

impl Mpv {
    /// NVIDIA 에서 푼 그림을 화면(OpenGL)과 메모리째 나눠 쓰지 않고, 보통 메모리로 받아 다시 올린다.
    /// 최대화할 때 창이 멈추는 일을 줄이려던 것인데 다 막지는 못한다(EGL_BAD_ALLOC). 푸는 일은 그대로 그래픽 카드가 한다
    fn choose_decoder(&self) -> Result<(), PlayError> {
        let way = match (self.hardware.load(Ordering::SeqCst), self.nvidia.load(Ordering::SeqCst)) {
            (false, _) => "no".into(),
            (true, nvidia) => std::env::var("LETSPLAY_HWDEC").unwrap_or_else(|_| match nvidia {
                _ if cfg!(windows) => "auto-copy-safe", // 창에 그리는 OpenGL 은 D3D11 이 푼 그림을 그대로 받지 못한다
                true => "nvdec-copy",
                false => "auto-safe",
            }
            .into()),
        };
        self.set("hwdec", &way)
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        unsafe { (self.api.terminate)(self.h) }
    }
}

fn c(s: &str) -> Result<CString, PlayError> {
    CString::new(s).map_err(|_| PlayError::new(ErrorKind::BadAddress, "쓸 수 없는 글자가 있음"))
}

impl Mpv {
    fn new(api: ffi::Api, h: ffi::handle) -> Self {
        Self { api, h, quit: AtomicBool::new(false), live: AtomicBool::new(false), hears: AtomicBool::new(false), cover: AtomicU8::new(SHOWN), redraw: Mutex::default(), by_app: AtomicBool::new(false), hardware: AtomicBool::new(true), nvidia: AtomicBool::new(false) }
    }
    fn cover(&self, v: u8) {
        self.cover.store(v, Ordering::SeqCst);
        let f = self.redraw.lock().unwrap().clone();
        if let Some(f) = f {
            f();
        }
    }
    /// 글자 자막을 앱이 그리면 mpv 는 그림 자막만 그린다
    fn show_subtitles(&self) -> Result<(), PlayError> {
        let picture = || self.get("current-tracks/sub/codec").is_some_and(|c| ["hdmv_pgs_subtitle", "dvd_subtitle", "dvb_subtitle", "xsub"].contains(&c.as_str()));
        self.set("sub-visibility", if !self.by_app.load(Ordering::SeqCst) || picture() { "yes" } else { "no" })
    }
    fn err(&self, code: c_int) -> String {
        unsafe { CStr::from_ptr((self.api.error_string)(code)) }.to_string_lossy().into_owned()
    }
    fn check(&self, code: c_int) -> Result<(), PlayError> {
        if code < 0 { Err(PlayError::new(ErrorKind::Engine, self.err(code))) } else { Ok(()) }
    }
    fn option(&self, k: &str, v: &str) -> Result<(), PlayError> {
        self.check(unsafe { (self.api.set_option_string)(self.h, c(k)?.as_ptr(), c(v)?.as_ptr()) })
            .map_err(|e| PlayError::new(e.kind, format!("{k}: {}", e.message)))
    }
    fn set(&self, k: &str, v: &str) -> Result<(), PlayError> {
        self.check(unsafe { (self.api.set_property_string)(self.h, c(k)?.as_ptr(), c(v)?.as_ptr()) })
    }
    fn get(&self, k: &str) -> Option<String> {
        unsafe {
            let p = (self.api.get_property_string)(self.h, c(k).ok()?.as_ptr());
            if p.is_null() {
                return None;
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (self.api.free)(p.cast());
            Some(s)
        }
    }
    fn command(&self, args: &[&str]) -> Result<(), PlayError> {
        self.command_raw(&args.iter().map(|a| c(a)).collect::<Result<Vec<_>, _>>()?)
    }
    fn command_raw(&self, args: &[CString]) -> Result<(), PlayError> {
        let mut p: Vec<*const c_char> = args.iter().map(|a| a.as_ptr()).chain([std::ptr::null()]).collect();
        self.check(unsafe { (self.api.command)(self.h, p.as_mut_ptr()) })
    }
}

/// 실시간은 쌓아 두지 않고 오는 대로 보인다(mpv 의 low-latency 묶음과 같다).
/// 파일에는 나쁘므로 열 때마다 켜고 끈다
const LIVE: &[(&str, &str)] = &[
    ("cache", "no"),
    ("cache-pause", "no"),
    ("audio-buffer", "0"),
    ("vd-lavc-threads", "1"), // 여러 스레드로 풀면 그 수만큼 프레임이 밀린다
    ("demuxer-lavf-o", "fflags=+nobuffer"),
    ("demuxer-lavf-probe-info", "nostreams"),
    ("demuxer-lavf-analyzeduration", "0.1"),
    ("video-latency-hacks", "yes"),
    ("stream-buffer-size", "4096"),
];

/// 실시간이 이만큼(초) 밀리면 빨리 틀어 따라잡고, 이만큼 남으면 제 속도로 돌아온다.
/// mpv 는 네트워크가 잠깐 막혔다 풀리면 그만큼 늦은 채로 계속 간다
const BEHIND: f64 = 0.3;
const CAUGHT_UP: f64 = 0.1;
const CATCH_UP_SPEED: &str = "2";

pub struct MpvEngine {
    mpv: Arc<Mpv>,
    /// 연 것의 주소. 그만두면 없다
    address: Option<Vec<u8>>,
    /// 사용자가 고른 배속. 실시간에는 쓰지 않는다
    speed: f64,
    level: bool,
    /// 서버의 것이라 미리 재지 못했다
    remote: bool,
    /// 지금 쓰는 소리 필터
    filter: String,
    /// 사용자의 음량(0..1)과 영상마다 다른 소리 크기를 맞추는 dB
    volume: f64,
    gain: f64,
    even: bool,
    /// 고른 소리 장치. 비었으면 기본
    device: String,
    /// 소리의 채널을 고르는 이 mpv 의 원래 방식
    channels: String,
    /// 장치의 채널 수를 알아내는 법. mpv 는 소리 서버를 쓸 때 이것을 모른다
    speakers: Option<fn(&str) -> Option<usize>>,
    /// 채널을 그대로 낸다
    wide: bool,
    /// 모양이 정해진 자막을 다루는 이 mpv 의 원래 방식
    ass_override: String,
    /// 영상에 적힌 비율을 따르게 하는 이 mpv 의 값
    own_ratio: String,
    /// LIVE 의 원래 값
    normal: Vec<(&'static str, String)>,
    video: Option<VideoOutput>,
    events: Option<std::thread::JoinHandle<()>>,
}

impl MpvEngine {
    pub fn new(sink: EventSink) -> Result<Self, PlayError> {
        Self::with_options(sink, &[])
    }

    fn with_options(sink: EventSink, extra: &[(&str, &str)]) -> Result<Self, PlayError> {
        let engine = |m: String| PlayError::new(ErrorKind::Engine, format!("libmpv 를 쓸 수 없음: {m}"));
        let api = ffi::load().map_err(engine)?;
        // GTK 가 바꿔 놓은 숫자 형식(소수점 쉼표)이면 mpv 가 켜지지 않는다
        #[cfg(unix)]
        unsafe {
            libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr());
        }
        let h = unsafe { (api.create)() };
        if h.is_null() {
            return Err(engine("만들지 못함".into()));
        }
        let mpv = Arc::new(Mpv::new(api, h));
        for (k, v) in [
            ("vo", "libmpv"),
            ("hwdec", "auto-safe"),
            ("idle", "yes"),
            ("keep-open", "yes"), // 끝나면 마지막 그림을 남긴다
            ("keep-open-pause", "no"),
            ("terminal", "no"),
            // 사용자의 mpv 설정·스크립트·외부 프로그램이 끼어들지 않게
            ("config", "no"),
            ("load-scripts", "no"),
            ("osd-level", "0"),
            ("volume-max", "1000"), // 작은 영상은 100 을 넘겨 키운다. 찢어지지 않을 만큼만이다
            ("audio-client-name", "LetsPlay"),
            ("sub-font-size", "46"), // 기본값이 판마다 다르다
            ("sub-margin-y", "34"),
            ("sub-margin-x", "19"),
            ("sub-codepage", "cp949"), // UTF-8 이 아닌 자막은 한국어로 읽는다. 저절로 알아내기는 그 기능 없이 만든 mpv(AppImage)에서 깨진다
            ("sub-auto", "no"), // 옆에 있는 자막은 앱이 찾는다(언어별로 나눠야 하는 것이 있다)
            ("network-timeout", "10"),
            ("tls-verify", "yes"), // mpv 는 기본이 꺼짐 — 비밀번호를 보내는 서버를 확인한다
        ]
        .iter()
        .chain(extra)
        {
            mpv.option(k, v)?;
        }
        let _ = mpv.option("ytdl", "no"); // Lua 없이 만든 mpv(AppImage)에는 이 설정이 없다
        if let Some(f) = ca_file() {
            mpv.option("tls-ca-file", f)?;
        }
        // 개발용: mpv 의 자세한 기록. 연 주소가 비밀번호까지 그대로 남으므로 평소에는 쓰지 않는다
        if let Ok(f) = std::env::var("LETSPLAY_MPV_LOG") {
            mpv.option("log-file", &f)?;
        }
        mpv.check(unsafe { (mpv.api.initialize)(h) })?;
        for (k, f) in [
            ("pause", ffi::FORMAT_FLAG),
            ("paused-for-cache", ffi::FORMAT_FLAG),
            ("eof-reached", ffi::FORMAT_FLAG),
            ("idle-active", ffi::FORMAT_FLAG),
            ("time-pos", ffi::FORMAT_DOUBLE),
            ("duration", ffi::FORMAT_DOUBLE),
            ("demuxer-cache-time", ffi::FORMAT_DOUBLE),
            // 바뀐 것만 알면 된다. 값은 그때 읽는다
            ("track-list", ffi::FORMAT_NONE),
            ("dwidth", ffi::FORMAT_NONE),
            ("dheight", ffi::FORMAT_NONE),
            ("hwdec-current", ffi::FORMAT_NONE),
            ("sub-text", ffi::FORMAT_NONE),
        ] {
            mpv.check(unsafe { (mpv.api.observe)(h, 0, c(k)?.as_ptr(), f) })?;
        }
        // 열지 못한 까닭(계정이 틀림)은 기록으로만 알 수 있다
        mpv.check(unsafe { (mpv.api.request_log)(h, c"warn".as_ptr()) })?;
        let normal = LIVE.iter().filter_map(|(k, _)| Some((*k, mpv.get(k)?))).collect();
        let ass_override = mpv.get("sub-ass-override").unwrap_or("yes".into());
        let _ = mpv.set("cache-pause-wait", "3"); // 바닥나면 이만큼(초) 모은 뒤에 잇는다
        let _ = mpv.set("deinterlace", "auto"); // 비월 주사로 표시된 그림만. 옛 mpv 에는 없는 값이다
        let channels = mpv.get("audio-channels").unwrap_or("auto-safe".into());
        let own_ratio = mpv.get("video-aspect-override").unwrap_or("-1".into());
        let m = mpv.clone();
        let events = std::thread::Builder::new().name("mpv-events".into()).spawn(move || Pump::new(m, sink).run()).map_err(|e| engine(e.to_string()))?;
        Ok(Self { address: None, speed: 1.0, level: false, remote: false, filter: String::new(), volume: 1.0, gain: 0.0, even: false, device: String::new(), channels, speakers: None, wide: false, ass_override, own_ratio, normal, video: Some(VideoOutput::Renderer(Box::new(render::MpvRenderer::new(mpv.clone())))), mpv, events: Some(events) })
    }
}

impl MpvEngine {
    /// 장치의 이름(비었으면 기본 장치)을 받아 채널 수를 알려 주는 것
    pub fn with_speakers(mut self, how: fn(&str) -> Option<usize>) -> Self {
        self.speakers = Some(how);
        self
    }
    /// 크기를 맞출 때 채널을 그대로 내도 되나. 장치를 모르면 스테레오로 본다
    fn look(&mut self) {
        self.wide = !self.even || self.speakers.and_then(|f| f(&self.device)).is_some_and(|n| n > 2);
    }
    /// 같은 값이면 mpv 가 소리를 다시 여느라 끊기지 않게 그대로 둔다
    fn filter(&mut self) -> Result<(), PlayError> {
        let level = self.level && !self.mpv.live.load(Ordering::SeqCst);
        let hears = !level && self.even && self.remote;
        self.mpv.hears.store(hears, Ordering::SeqCst);
        let want = if level { format!("lavfi=[{LEVEL_FILTER}]") } else if hears { format!("@m:lavfi=[{}{HEAR_FILTER}]", if self.wide { "" } else { HEAR_MIXED }) } else { String::new() };
        if self.filter != want {
            self.mpv.set("af", &want)?;
            self.filter = want;
        }
        Ok(())
    }
    /// 스테레오 장치에서 크기를 맞출 때는 소리 서버가 아니라 mpv 가 섞는다. 모노는 그대로 낸다 — 스테레오로 바꾸면 3dB 작아진다
    fn mix(&self) -> Result<(), PlayError> {
        let channels = if !self.wide { "stereo,mono" } else { &self.channels };
        if self.mpv.get("audio-channels").as_deref() == Some(channels) {
            return Ok(());
        }
        self.mpv.set("audio-channels", channels)
    }
    /// 고른 장치로. 지금 없으면 기본 — mpv 는 없는 장치를 받으면 소리를 내지 않는다
    fn route(&self) -> Result<(), PlayError> {
        let to = if self.device.is_empty() { None } else { self.devices().into_iter().find(|d| d.1.id == self.device) };
        let to = to.map_or("auto".into(), |d| d.0);
        if self.mpv.get("audio-device").as_ref() == Some(&to) {
            return Ok(());
        }
        self.mpv.set("audio-device", &to)
    }
    fn devices(&self) -> Vec<(String, AudioDevice)> {
        self.mpv.get("audio-device-list").map_or(vec![], |l| devices(&l))
    }
    /// mpv 의 음량은 세제곱이 배수다
    fn loudness(&self) -> Result<(), PlayError> {
        self.mpv.set("volume", &format!("{:.3}", self.volume * 100.0 * 10f64.powf(self.gain / 60.0)))
    }
}

/// mpv 의 장치 목록(JSON)에서 mpv 가 부르는 이름과 장치를. 이름은 "pulse/장치" 꼴이고, 같은 장치가 방식마다 나온다.
/// mpv 가 먼저 쓰는 방식의 것만 남긴다
fn devices(list: &str) -> Vec<(String, AudioDevice)> {
    let all: Vec<serde_json::Value> = serde_json::from_str(list).unwrap_or_default();
    let mut how = None;
    all.iter().filter_map(|d| {
        let name = d["name"].as_str()?;
        let (by, id) = name.split_once('/')?;
        if *how.get_or_insert(by) != by {
            return None;
        }
        Some((name.into(), AudioDevice::new(id, d["description"].as_str().unwrap_or(id))))
    }).collect()
}

/// 화면도 소리도 내지 않는 mpv 를 하나 더 두고 끝까지 빨리 틀어 본다
fn measure(media: &Media, stop: &AtomicI32) -> Option<Loudness> {
    let api = ffi::load().ok()?;
    let h = unsafe { (api.create)() };
    if h.is_null() {
        return None;
    }
    let m = Mpv::new(api, h);
    let filter = format!("@m:lavfi=[aformat=sample_fmts=flt:channel_layouts=stereo,{METER_FILTER}]");
    for (k, v) in [("vid", "no"), ("sid", "no"), ("vo", "null"), ("ao", "null"), ("ao-null-untimed", "yes"), ("audio-display", "no"), ("idle", "yes"), ("keep-open", "yes"), ("keep-open-pause", "no"), ("terminal", "no"), ("config", "no"), ("load-scripts", "no"), ("sub-auto", "no"), ("cache", "no"), ("af", &filter)] {
        m.option(k, v).ok()?;
    }
    let _ = m.option("ytdl", "no");
    m.check(unsafe { (m.api.initialize)(h) }).ok()?;
    m.command_raw(&[c"loadfile".into(), CString::new(media.address().ok()?).ok()?]).ok()?;
    let mut opened = false;
    loop {
        if stop.load(Ordering::SeqCst) != 0 {
            return None;
        }
        // 알림이 넘치지 않게 비우면서 끝을 기다린다
        match unsafe { (*(m.api.wait_event)(h, 0.05)).id } {
            ffi::EVENT_FILE_LOADED => opened = true,
            ffi::EVENT_END_FILE => return None,
            _ => {}
        }
        if opened && m.get("eof-reached").as_deref() == Some("yes") {
            break;
        }
    }
    let found: serde_json::Value = serde_json::from_str(&m.get("af-metadata/m")?).ok()?;
    let read = |k: &str| found[k].as_str()?.parse::<f64>().ok();
    let peak = (0..2).filter_map(|i| read(&format!("lavfi.r128.sample_peaks_ch{i}"))).fold(1e-6, f64::max);
    // 모노는 양쪽에서 그대로 나는데, 스테레오로 바꾸는 필터는 3dB 줄인다
    let mono = if m.get("audio-params/channel-count").as_deref() == Some("1") { 10.0 * 2f64.log10() } else { 0.0 };
    Some(Loudness { lufs: read("lavfi.r128.I")? + mono, peak: 20.0 * peak.log10() + mono })
}

impl Drop for MpvEngine {
    fn drop(&mut self) {
        let _ = self.mpv.command(&["stop"]);
        self.mpv.quit.store(true, Ordering::SeqCst);
        unsafe { (self.mpv.api.wakeup)(self.mpv.h) };
        if let Some(t) = self.events.take() {
            let _ = t.join();
        }
    }
}

impl MediaEngine for MpvEngine {
    fn name(&self) -> &'static str {
        "mpv"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities { audio: true, seek: true, speed: true, fit: true, tracks: true, external_subtitles: true, delay: true, hardware_decoding: true, level_sound: true, match_loudness: true }
    }
    fn take_video(&mut self) -> Option<VideoOutput> {
        self.video.take()
    }
    fn open(&mut self, media: &Media, start: f64) -> Result<(), PlayError> {
        self.mpv.live.store(media.is_live(), Ordering::SeqCst);
        self.remote = matches!(media.location, Location::Http(_));
        self.look();
        self.filter()?;
        let m = &self.mpv;
        m.set("pause", "no")?;
        m.set("speed", &if media.is_live() { "1".into() } else { format!("{:.3}", self.speed) })?;
        if media.is_live() {
            LIVE.iter().try_for_each(|(k, v)| m.set(k, v))?;
            m.set("rtsp-transport", if media.transport == Transport::Udp { "udp" } else { "tcp" })?;
        } else {
            self.normal.iter().try_for_each(|(k, v)| m.set(k, v))?;
        }
        self.mix()?;
        self.route()?;
        // 끊긴 것에 다시 붙을 때는 마지막 그림을 그대로 둔다
        let here = media.address()?;
        if !((media.is_live() || start > 0.0) && self.address.as_ref() == Some(&here)) {
            m.cover(WAITING_FILE);
        }
        m.set("sid", "auto")?; // 앞 영상에서 고른 번호를 그대로 쓰려고 한다
        self.address = Some(here);
        m.set("start", &if start > 0.0 { format!("{start:.3}") } else { "none".into() })?;
        let address = CString::new(media.address()?).map_err(|_| PlayError::new(ErrorKind::BadAddress, "쓸 수 없는 글자가 있음"))?;
        m.command_raw(&[c"loadfile".into(), address, c"replace".into()])
    }
    fn stop(&mut self) -> Result<(), PlayError> {
        self.address = None;
        self.mpv.cover(WAITING_FILE);
        self.mpv.command(&["stop"])
    }
    fn set_paused(&mut self, paused: bool) -> Result<(), PlayError> {
        self.mpv.set("pause", if paused { "yes" } else { "no" })
    }
    fn seek(&mut self, seconds: f64) -> Result<(), PlayError> {
        self.mpv.command(&["seek", &format!("{:.3}", seconds.max(0.0)), "absolute"])
    }
    fn set_volume(&mut self, volume: f64) -> Result<(), PlayError> {
        self.volume = volume.clamp(0.0, MAX_VOLUME);
        self.loudness()
    }
    fn set_gain(&mut self, db: f64) -> Result<(), PlayError> {
        self.gain = db;
        self.loudness()
    }
    fn meter(&self) -> Option<Meter> {
        Some(measure)
    }
    fn set_speed(&mut self, speed: f64) -> Result<(), PlayError> {
        self.speed = speed.clamp(0.1, 8.0);
        if self.mpv.live.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.mpv.set("speed", &format!("{:.3}", self.speed))
    }
    fn set_fit(&mut self, fit: Fit) -> Result<(), PlayError> {
        let m = &self.mpv;
        m.set("video-aspect-override", &if let Fit::Ratio(r) = fit { format!("{:.4}", r.clamp(0.1, 10.0)) } else { self.own_ratio.clone() })?;
        m.set("panscan", if fit == Fit::Crop { "1" } else { "0" })?;
        m.set("keepaspect", if fit == Fit::Stretch { "no" } else { "yes" })
    }
    fn select_track(&mut self, kind: TrackKind, id: Option<i64>) -> Result<(), PlayError> {
        let k = match kind {
            TrackKind::Video => "vid",
            TrackKind::Audio => "aid",
            TrackKind::Subtitle => "sid",
        };
        self.mpv.set(k, &id.map_or("no".into(), |i| i.to_string()))
    }
    fn add_subtitle(&mut self, file: &Media, select: bool) -> Result<(), PlayError> {
        let bad = |m: String| PlayError::new(ErrorKind::Subtitle, m);
        let c = |b: Vec<u8>| CString::new(b).map_err(|_| bad("쓸 수 없는 글자가 있음".into()));
        let address = if let Location::Text(t) = &file.location { format!("memory://{t}").into_bytes() } else { file.address()? };
        let args = [c"sub-add".into(), c(address)?, if select { c"cached" } else { c"auto" }.into(), c(file.display_name().into_bytes())?];
        self.mpv.command_raw(&args).map_err(|_| bad("파일이 없거나 읽을 수 없는 형식입니다".into())) // mpv 는 까닭을 나누어 주지 않는다
    }
    fn configure(&mut self, o: &EngineOptions) -> Result<(), PlayError> {
        self.mpv.hardware.store(o.hardware, Ordering::SeqCst);
        self.mpv.choose_decoder()?;
        (self.level, self.even) = (o.level_sound, o.match_loudness);
        self.device = o.audio_device.clone();
        self.look();
        self.filter()?;
        self.route()?;
        // 바꾸면 소리를 다시 여느라 잠깐 끊긴다. 섞을 것이 없으면 다음에 열 때 한다
        if self.address.is_none() || self.mpv.get("audio-params/channel-count").and_then(|n| n.parse().ok()).is_some_and(|n: u32| n > 2) {
            self.mix()?;
        }
        let (m, s) = (&self.mpv, &o.subtitle);
        m.set("sub-scale", &format!("{:.3}", s.scale))?;
        m.set("sub-font", if s.font.is_empty() { "sans-serif" } else { &s.font })?;
        m.set("sub-bold", if s.bold { "yes" } else { "no" })?;
        m.set("sub-color", &s.color)?;
        m.set("sub-border-color", &s.outline_color)?;
        m.set("sub-border-size", &format!("{:.2}", s.outline))?;
        m.set("sub-back-color", &format!("#{:02X}000000", (s.background.clamp(0.0, 1.0) * 255.0).round() as u8))?;
        let _ = m.set("sub-border-style", if s.background > 0.0 { "background-box" } else { "outline-and-shadow" }); // 옛 mpv 는 배경색만으로 상자를 그린다
        m.set("sub-ass-override", if s.force { "force" } else { &self.ass_override })?;
        m.by_app.store(o.subtitle_by_app, Ordering::SeqCst);
        m.show_subtitles()
    }
    fn details(&self) -> Option<MediaDetails> {
        let get = |k: &str| self.mpv.get(k).filter(|v| !v.is_empty());
        let mut d = parse_details(&get("track-list")?, &get("metadata").unwrap_or_default());
        d.format = Some(get("file-format")?);
        d.bytes = get("file-size").and_then(|v| v.parse().ok());
        let id = get("vid").and_then(|v| v.parse::<i64>().ok());
        if let Some(t) = d.tracks.iter_mut().find(|t| t.kind == TrackKind::Video && Some(t.id) == id) {
            // 그래픽 카드로 풀면 앞의 것은 카드의 이름이다
            t.depth = get("video-params/hw-pixelformat").or_else(|| get("video-params/pixelformat")).map(|f| depth(&f));
            t.hdr = get("video-params/gamma").filter(|g| g == "pq" || g == "hlg").map(|g| g.to_uppercase());
        }
        Some(d)
    }
    fn audio_devices(&self) -> Vec<AudioDevice> {
        self.devices().into_iter().map(|d| d.1).collect()
    }
    fn set_subtitle_inset(&mut self, f: f64) -> Result<(), PlayError> {
        // sub-pos: 100 이 맨 아래. 소수를 받지 않는 옛 mpv 가 있어 정수로
        self.mpv.set("sub-pos", &format!("{:.0}", 100.0 - 100.0 * f.clamp(0.0, 0.5)))
    }
    fn set_delay(&mut self, kind: TrackKind, seconds: f64) -> Result<(), PlayError> {
        let k = match kind {
            TrackKind::Audio => "audio-delay",
            TrackKind::Subtitle => "sub-delay",
            TrackKind::Video => return Err(PlayError::new(ErrorKind::Unsupported, "영상이 기준이다")),
        };
        self.mpv.set(k, &format!("{seconds:.3}"))
    }
}

/// mpv 의 알림을 중립 알림으로 바꾼다
struct Pump {
    mpv: Arc<Mpv>,
    sink: EventSink,
    last: State,
    loaded: bool,
    pause: bool,
    cache: bool,
    /// 마지막으로 알린 받아 둔 자리
    stored: f64,
    eof: bool,
    pos: f64,
    video: Option<VideoInfo>,
    /// 보이고 있는 자막
    text: String,
    /// 서버가 계정을 거절했다
    denied: bool,
    /// 앞으로만 읽히는 것에서 되돌아가려다 실패했다
    linear: bool,
    /// 위치가 나아간 적이 있나
    moved: bool,
    /// 한 장면도 못 보이고 끝났다. 까닭을 적은 기록이 뒤에 올 수 있어 잠깐 기다렸다 알린다
    empty: bool,
    /// 실시간이 밀려 빨리 트는 중
    hurry: bool,
}

impl Pump {
    fn new(mpv: Arc<Mpv>, sink: EventSink) -> Self {
        Self { mpv, sink, last: State::Idle, loaded: false, pause: false, cache: false, stored: 0.0, eof: false, pos: -1.0, video: None, text: String::new(), denied: false, linear: false, moved: false, empty: false, hurry: false }
    }
    fn state(&mut self, s: State) {
        if self.last != s {
            self.last = s;
            (self.sink)(Event::State(s));
        }
    }
    fn refresh(&mut self) {
        if self.loaded && !self.empty {
            self.state(match () {
                _ if self.eof => State::Ended,
                _ if self.pause => State::Paused,
                _ if self.cache => State::Buffering,
                _ => State::Playing,
            });
        }
    }
    /// mpv 는 잘 끝난 것과 같게 알린다. 검은 화면으로 두지 않고 까닭을 말한다
    fn nothing_shown(&mut self) {
        (self.empty, self.loaded) = (false, false);
        let _ = self.mpv.command(&["stop"]);
        let (kind, why) = if self.linear { (ErrorKind::NoSeek, "서버가 파일의 중간부터 읽기를 지원하지 않음") } else { (ErrorKind::Format, "읽을 수 있는 내용이 없음") };
        (self.sink)(Event::Error(PlayError::new(kind, why)));
    }
    fn run(mut self) {
        while !self.mpv.quit.load(Ordering::SeqCst) {
            let e = unsafe { &*(self.mpv.api.wait_event)(self.mpv.h, if self.empty { 0.2 } else { 1.0 }) };
            match e.id {
                ffi::EVENT_NONE if self.empty => self.nothing_shown(),
                ffi::EVENT_NONE => {}
                ffi::EVENT_SHUTDOWN => return,
                ffi::EVENT_START_FILE => {
                    (self.loaded, self.eof, self.cache, self.stored, self.pos, self.video) = (false, false, false, 0.0, -1.0, None);
                    (self.denied, self.linear, self.moved, self.empty, self.hurry) = (false, false, false, false, false);
                    self.text.clear();
                    let _ = self.mpv.cover.compare_exchange(WAITING_FILE, WAITING_PICTURE, Ordering::SeqCst, Ordering::SeqCst);
                    self.last = State::Idle; // 재생 중에 다른 것을 열어도 Opening 을 알린다
                    self.state(State::Opening);
                }
                // 첫 그림이 준비됐다. 앞 영상이 늦게 보낸 것이면 WAITING_FILE 이라 그대로 가린다
                ffi::EVENT_PLAYBACK_RESTART if self.mpv.cover.load(Ordering::SeqCst) == WAITING_PICTURE => self.mpv.cover(SHOWN),
                ffi::EVENT_FILE_LOADED => {
                    self.loaded = true;
                    let d = self.mpv.get("duration").and_then(|s| s.parse().ok());
                    (self.sink)(Event::Duration(d));
                    self.tracks();
                    self.refresh();
                }
                ffi::EVENT_END_FILE => {
                    self.loaded = false;
                    let end = unsafe { &*(e.data as *const ffi::event_end_file) };
                    if end.reason == ffi::END_FILE_ERROR {
                        // 실시간은 접속하지 못해도 "모르는 형식" 이라고 한다
                        let kind = if self.denied {
                            ErrorKind::Auth
                        } else if !self.mpv.live.load(Ordering::SeqCst) && matches!(end.error, ffi::ERR_UNKNOWN_FORMAT | ffi::ERR_NOTHING_TO_PLAY) {
 ErrorKind::Format } else { ErrorKind::Open };
                        (self.sink)(Event::Error(PlayError::new(kind, self.mpv.err(end.error))));
                    }
                }
                ffi::EVENT_LOG_MESSAGE => {
                    let text = unsafe { CStr::from_ptr((*(e.data as *const ffi::event_log)).text) }.to_bytes();
                    let says = |w: &[u8]| text.windows(w.len()).any(|t| t == w);
                    self.denied |= says(b"401 Unauthorized");
                    self.linear |= says(b"Cannot seek backward in linear streams");
                }
                ffi::EVENT_PROPERTY_CHANGE => self.property(unsafe { &*(e.data as *const ffi::event_property) }),
                _ => {}
            }
        }
    }
    /// 지금 나는 소리의 크기(LUFS)와 지금까지의 최고점(dBFS)
    fn heard(&self) -> Option<(f64, f64)> {
        let found: serde_json::Value = serde_json::from_str(&self.mpv.get("af-metadata/m")?).ok()?;
        let read = |k: &str| found[k].as_str()?.parse::<f64>().ok();
        let peak = (0..8).filter_map(|i| read(&format!("lavfi.r128.sample_peaks_ch{i}"))).fold(1e-6, f64::max);
        Some((read("lavfi.r128.M")?, 20.0 * peak.log10()))
    }
    fn property(&mut self, p: &ffi::event_property) {
        let flag = || p.format == ffi::FORMAT_FLAG && unsafe { *(p.data as *const c_int) } != 0;
        let num = || (p.format == ffi::FORMAT_DOUBLE).then(|| unsafe { *(p.data as *const f64) });
        match unsafe { CStr::from_ptr(p.name) }.to_bytes() {
            b"pause" => self.pause = flag(),
            b"paused-for-cache" => self.cache = flag(),
            b"eof-reached" => {
                self.eof = flag();
                self.empty = self.eof && self.loaded && !self.moved && !self.mpv.live.load(Ordering::SeqCst) && {
                    let n = |k| self.mpv.get(k).and_then(|s| s.parse::<f64>().ok());
                    n("duration").is_some_and(|d| d - n("time-pos").unwrap_or(0.0) > 1.0)
                };
            }
            b"idle-active" => {
                if flag() {
                    self.state(State::Idle);
                }
            }
            b"time-pos" => {
                // 프레임마다 온다 — 화면에는 0.1 초 단위면 충분하다
                if let Some(t) = num().filter(|t| self.loaded && (t - self.pos).abs() >= 0.1) {
                    self.moved |= self.pos >= 0.0;
                    self.pos = t;
                    (self.sink)(Event::Position(t.max(0.0)));
                    if let Some((lufs, peak)) = self.mpv.hears.load(Ordering::SeqCst).then(|| self.heard()).flatten() {
                        (self.sink)(Event::Heard { at: t, lufs, peak });
                    }
                    self.catch_up();
                }
            }
            b"duration" if self.loaded => (self.sink)(Event::Duration(num())),
            b"demuxer-cache-time" if self.loaded && !self.mpv.live.load(Ordering::SeqCst) => {
                if let Some(t) = num().filter(|t| (t - self.stored).abs() >= 0.5) {
                    if self.mpv.get("demuxer-via-network").as_deref() == Some("yes") {
                        self.stored = t;
                        (self.sink)(Event::Buffered(t));
                    }
                }
            }
            b"track-list" if self.loaded => self.tracks(),
            b"sub-text" if self.loaded => {
                let t = self.mpv.get("sub-text").unwrap_or_default();
                if t != self.text {
                    self.text = t.clone();
                    (self.sink)(Event::Subtitle(t));
                }
            }
            b"dwidth" | b"dheight" | b"hwdec-current" => {
                let n = |k| self.mpv.get(k).and_then(|s| s.parse::<u32>().ok());
                // 사용자가 비율을 바꿔도 영상의 크기는 그대로다
                let own = match (n("video-dec-params/dw"), n("video-dec-params/dh"), n("video-dec-params/rotate")) {
                    (Some(w), Some(h), Some(90 | 270)) => (Some(h), Some(w)),
                    (Some(w), Some(h), _) => (Some(w), Some(h)),
                    _ => (n("dwidth"), n("dheight")),
                };
                if let (Some(width), Some(height)) = own {
                    let v = VideoInfo { width, height, hardware: self.mpv.get("hwdec-current").filter(|h| !h.is_empty() && h != "no") };
                    if self.video.as_ref() != Some(&v) {
                        self.video = Some(v.clone());
                        (self.sink)(Event::Video(v));
                    }
                }
            }
            _ => {}
        }
        self.refresh();
    }
    fn catch_up(&mut self) {
        if !self.mpv.live.load(Ordering::SeqCst) {
            return;
        }
        let behind = self.mpv.get("demuxer-cache-duration").and_then(|s| s.parse().ok()).unwrap_or(0.0);
        // 소리 싱크를 옮긴 만큼은 늘 쌓여 있다 — 밀린 것이 아니다
        let shifted = self.mpv.get("audio-delay").and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0).abs();
        let hurry = behind - shifted > if self.hurry { CAUGHT_UP } else { BEHIND };
        if hurry != self.hurry && self.mpv.set("speed", if hurry { CATCH_UP_SPEED } else { "1" }).is_ok() {
            self.hurry = hurry;
        }
    }
    fn tracks(&self) {
        let _ = self.mpv.show_subtitles();
        let list = self.mpv.get("track-list").map(|j| parse_tracks(&j)).unwrap_or_default();
        (self.sink)(Event::Tracks(list));
    }
}

/// 그림 형식의 이름에서 색 하나의 비트 수. "yuv420p10", "p010"
fn depth(format: &str) -> u32 {
    [16, 14, 12, 10, 9].into_iter().find(|n| [format!("p{n}"), format!("p{n:03}")].iter().any(|k| format.contains(k))).unwrap_or(8)
}

fn parse_details(tracks: &str, tags: &str) -> MediaDetails {
    let all: Vec<serde_json::Value> = serde_json::from_str(tracks).unwrap_or_default();
    let tags: std::collections::BTreeMap<String, String> = serde_json::from_str(tags).unwrap_or_default();
    let tracks = all.iter().filter(|t| t["albumart"] != true).filter_map(|t| {
        let kind = match t["type"].as_str()? {
            "video" => TrackKind::Video,
            "audio" => TrackKind::Audio,
            _ => return None,
        };
        let s = |k: &str| t[k].as_str().map(String::from);
        let n = |k: &str| t[k].as_f64().filter(|v| *v > 0.0);
        Some(TrackDetails {
            codec: s("codec"),
            profile: s("codec-profile"),
            bitrate: n("demux-bitrate").map(|v| v as u64),
            width: n("demux-w").map(|v| v as u32),
            height: n("demux-h").map(|v| v as u32),
            fps: n("demux-fps"),
            rate: n("demux-samplerate").map(|v| v as u32),
            // 배치를 모르면 "unknown2" 꼴이다
            channels: s("demux-channels").map(|c| match c.strip_prefix("unknown") {
                Some("1") => "mono".into(),
                Some("2") => "stereo".into(),
                Some(n) => format!("{n} channels"),
                None => c,
            }),
            ..TrackDetails::new(kind, t["id"].as_i64()?)
        })
    }).collect();
    MediaDetails { tags: tags.into_iter().map(|(k, v)| (k.to_lowercase(), v)).collect(), tracks, ..Default::default() }
}

fn parse_tracks(json: &str) -> Vec<Track> {
    let v: Vec<serde_json::Value> = serde_json::from_str(json).unwrap_or_default();
    v.iter()
        .filter_map(|t| {
            let s = |k: &str| t[k].as_str().map(String::from);
            let kind = match t["type"].as_str()? {
                "video" => TrackKind::Video,
                "audio" => TrackKind::Audio,
                "sub" => TrackKind::Subtitle,
                _ => return None,
            };
            // 파일 이름이 있으면 그것을. 글로 넘긴 것에는 글이 통째로 들어 있다
            let file = s("external-filename").filter(|f| !f.starts_with("memory://")).and_then(|f| f.rsplit(['/', '\\']).next().map(String::from));
            Some(Track { kind, id: t["id"].as_i64()?, title: file.or(s("title")), language: s("lang"), codec: s("codec"), selected: t["selected"].as_bool().unwrap_or(false) })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_device_list() {
        let list = r#"[{"name":"auto","description":"Autoselect device"},{"name":"pulse/sink.a","description":"스피커"},{"name":"pulse/b/c","description":"HDMI"},{"name":"alsa","description":"Default (alsa)"},{"name":"alsa/sysdefault","description":"ALSA"}]"#;
        let all: Vec<_> = devices(list).into_iter().map(|(n, d)| (n, d.id, d.name)).collect();
        let is = |n: &str, i: &str, d: &str| (n.to_string(), i.to_string(), d.to_string());
        assert_eq!(all, [is("pulse/sink.a", "sink.a", "스피커"), is("pulse/b/c", "b/c", "HDMI")]);
        assert!(devices("").is_empty() && devices("{}").is_empty());
        // FFmpeg 엔진이 부르는 이름표와 같아야 한다
        let same = AudioDevice::new("{0.0.0.00000000}.{ab-12}", "");
        assert_eq!(devices(r#"[{"name":"wasapi/{ab-12}"}]"#)[0].1.id, same.id);
    }

    #[test]
    fn reads_track_list() {
        let t = parse_tracks(r#"[{"id":1,"type":"video","codec":"h264","selected":true},{"id":2,"type":"sub","lang":"ko","title":"한글","selected":false},{"id":9,"type":"?"},{"id":3,"type":"sub","title":"srt","external-filename":"/v/영화.srt"}]"#);
        assert_eq!((t.len(), t[2].title.as_deref()), (3, Some("영화.srt")));
        assert!(t[0].selected && t[1].kind == TrackKind::Subtitle && t[1].language.as_deref() == Some("ko"));
        assert!(parse_tracks("깨짐").is_empty());
        let d = parse_details(r#"[{"id":1,"type":"video","codec":"hevc","demux-w":3840,"demux-h":2160,"demux-fps":23.976},{"id":2,"type":"video","albumart":true},{"id":1,"type":"audio","demux-samplerate":48000,"demux-channels":"5.1"}]"#, r#"{"TITLE":"제목"}"#);
        assert_eq!((d.tracks.len(), d.tracks[0].width, d.tracks[1].channels.as_deref(), d.tags["title"].as_str()), (2, Some(3840), Some("5.1"), "제목"));
        assert_eq!(["yuv420p", "yuv420p10", "p010", "yuv444p12le", "nv12"].map(depth), [8, 10, 10, 12, 8]);
        assert_eq!(parse_details("", ""), MediaDetails::default());
    }

    /// 그리는 쪽이 없으면 mpv 는 소리만 재생한다 — 영상 출력은 앱 시험에서 본다
    #[test]
    fn mpv_conforms() {
        let dir = std::env::temp_dir().join(format!("lp-mpv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join(odd_name(".wav"));
        // 짧으면 설정을 바꿀 때 이미 다 풀려 있어 mpv 가 끝났다고 일찍 알리기도 한다
        std::fs::write(&wav, silent_wav(8)).unwrap();
        testkit::conformance(|s| Box::new(MpvEngine::with_options(s, &[("ao", "null")]).unwrap()), &Media::file(&wav), &Media::file(dir.join("없는.mp4")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn silent_wav(secs: u32) -> Vec<u8> {
        let (rate, n) = (8000u32, 8000 * secs * 2);
        let mut b = b"RIFF".to_vec();
        b.extend((36 + n).to_le_bytes());
        b.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        b.extend(rate.to_le_bytes());
        b.extend((rate * 2).to_le_bytes());
        b.extend(b"\x02\0\x10\0data");
        b.extend(n.to_le_bytes());
        b.resize(b.len() + n as usize, 0);
        b
    }

    /// 리눅스는 UTF-8 이 아닌 이름(EUC-KR "영상")으로 — 엔진까지 그대로 가는지 본다
    fn odd_name(ext: &str) -> std::ffi::OsString {
        #[cfg(unix)]
        let mut n: std::ffi::OsString = std::os::unix::ffi::OsStringExt::from_vec(b"a: \xbf\xb5\xbb\xf3".to_vec());
        #[cfg(not(unix))]
        let mut n: std::ffi::OsString = "영상 1".into();
        n.push(ext);
        n
    }

    /// 중간부터 주지 못하는(Range 를 모르는) 서버
    fn simple_server(body: &'static [u8]) -> String {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}/a.mp4", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                std::thread::spawn(move || {
                    let _ = s.read(&mut [0; 4096]);
                    let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes());
                    let _ = s.write_all(body);
                });
            }
        });
        at
    }

    /// 색인이 끝에 있는 mp4 는 되돌아가 읽어야 한다. 그럴 수 없으면 말없이 끝내지 않고 알린다
    #[test]
    fn tells_when_nothing_could_be_shown() {
        let clip: &'static [u8] = include_bytes!("../testdata/index-at-end.mp4"); // 소리 없는 2초
        let run = |m: Media| {
            let (tx, rx) = std::sync::mpsc::channel();
            let tx = std::sync::Mutex::new(tx);
            let mut e = MpvEngine::with_options(std::sync::Arc::new(move |v| drop(tx.lock().unwrap().send(v))), &[("ao", "null")]).unwrap();
            e.open(&m, 0.0).unwrap();
            let mut seen = vec![];
            while let Ok(v) = rx.recv_timeout(std::time::Duration::from_secs(10)) {
                let done = matches!(v, Event::State(State::Ended)) || (v == Event::State(State::Idle) && seen.iter().any(|v| matches!(v, Event::Error(_))));
                seen.push(v);
                if done {
                    break;
                }
            }
            seen
        };
        // 되돌아갈 곳이 버퍼에 남지 않게 색인 앞을 빈 구역으로 벌린다
        let index = clip.windows(4).position(|w| w == b"moov").unwrap() - 4;
        let gap = 4u32 << 20;
        let far = [&clip[..index], &gap.to_be_bytes(), b"free", &vec![0; gap as usize - 8], &clip[index..]].concat();
        let seen = run(Media::parse(&simple_server(far.leak())).unwrap());
        assert!(seen.iter().any(|v| matches!(v, Event::Error(e) if e.kind == ErrorKind::NoSeek)) && seen.last() == Some(&Event::State(State::Idle)), "{seen:?}");
        // 같은 것도 파일로는 끝까지 나온다
        let seen = run(Media::file(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/index-at-end.mp4")));
        assert!(seen.iter().any(|v| matches!(v, Event::Position(p) if *p > 1.0)) && seen.last() == Some(&Event::State(State::Ended)), "{seen:?}");
    }

    /// 다른 것을 열거나 그만두면 새 그림이 나올 때까지 앞의 그림을 가린다
    #[test]
    fn covers_the_last_picture_until_the_next_one() {
        let mut e = MpvEngine::with_options(std::sync::Arc::new(|_| {}), &[("ao", "null")]).unwrap();
        let shown = |e: &MpvEngine| {
            (0..100).any(|_| {
                std::thread::sleep(std::time::Duration::from_millis(50));
                e.mpv.cover.load(Ordering::SeqCst) == SHOWN
            })
        };
        let clip = Media::file(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/index-at-end.mp4"));
        for _ in 0..2 {
            e.open(&clip, 0.0).unwrap();
            assert_ne!(e.mpv.cover.load(Ordering::SeqCst), SHOWN);
            assert!(shown(&e));
        }
        let d = e.details().unwrap();
        let bytes = include_bytes!("../testdata/index-at-end.mp4").len() as u64;
        assert!(d.format.as_ref().unwrap().contains("mp4") && d.bytes == Some(bytes), "{d:?}");
        let t = &d.tracks[0];
        assert_eq!((t.kind, t.codec.as_deref(), t.rate, t.channels.as_deref()), (TrackKind::Audio, Some("aac"), Some(8000), Some("mono")));
        e.stop().unwrap();
        assert_ne!(e.mpv.cover.load(Ordering::SeqCst), SHOWN);
        assert!((0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            e.details().is_none()
        }), "그만뒀는데 정보가 남음");
        // 끊긴 카메라에 다시 붙을 때는 가리지 않는다
        let camera = Media::parse("rtsp://127.0.0.1:9/x").unwrap();
        e.open(&camera, 0.0).unwrap();
        e.mpv.cover(SHOWN);
        e.open(&camera, 0.0).unwrap();
        assert_eq!(e.mpv.cover.load(Ordering::SeqCst), SHOWN);
    }

    /// 앱이 자막을 그리면 mpv 는 감추고 글자만 알린다. 끄거나 때가 지나면 빈 글자를 알린다
    #[test]
    fn hands_subtitle_text_to_the_app() {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        let mut e = MpvEngine::with_options(std::sync::Arc::new(move |v| drop(tx.lock().unwrap().send(v))), &[("ao", "null")]).unwrap();
        let wait = |t: &str| {
            let t = Event::Subtitle(t.into());
            while rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap_or_else(|_| panic!("오지 않음: {t:?}")) != t {}
        };
        let dir = std::env::temp_dir().join(format!("lp-text-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (wav, srt) = (dir.join("a.wav"), dir.join("b.srt"));
        std::fs::write(&wav, silent_wav(4)).unwrap();
        std::fs::write(&srt, "1\n00:00:00,000 --> 00:00:01,500\n<i>첫째</i>\n둘째 줄\n\n2\n00:00:02,000 --> 00:00:09,000\n셋째\n").unwrap();
        e.configure(&EngineOptions { hardware: false, level_sound: false, match_loudness: false, audio_device: String::new(), subtitle: Default::default(), subtitle_by_app: true }).unwrap();
        e.open(&Media::file(&wav), 0.0).unwrap();
        while !matches!(rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(), Event::State(State::Playing)) {}
        e.add_subtitle(&Media::file(&srt), true).unwrap();
        wait("첫째\n둘째 줄");
        assert_eq!(e.mpv.get("sub-visibility").as_deref(), Some("no"));
        wait("");
        wait("셋째");
        e.select_track(TrackKind::Subtitle, None).unwrap();
        wait("");
        e.configure(&EngineOptions { hardware: false, level_sound: false, match_loudness: false, audio_device: String::new(), subtitle: Default::default(), subtitle_by_app: false }).unwrap();
        assert_eq!(e.mpv.get("sub-visibility").as_deref(), Some("yes"));
        drop(e); // Windows 는 열려 있는 파일을 지우지 못한다
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 1kHz 의 크기는 최고점(dBFS)과 같게 정해져 있다(모노를 양쪽에서 들을 때)
    #[test]
    fn measures_loudness() {
        let dir = std::env::temp_dir().join(format!("lp-meter-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join(odd_name(".wav"));
        let mut b = silent_wav(5);
        for (i, s) in b[44..].chunks_mut(2).enumerate() {
            s.copy_from_slice(&(((i as f64 * std::f64::consts::TAU / 8.0 + 0.4).sin() * 3276.8) as i16).to_le_bytes());
        }
        std::fs::write(&wav, b).unwrap();
        let go = AtomicI32::new(0);
        let l = measure(&Media::file(&wav), &go).unwrap();
        // 표본 수를 바꾸면 소리가 시작되는 순간의 최고점이 조금 튄다
        assert!((l.lufs + 20.0).abs() < 0.2 && (l.peak + 20.0).abs() < 1.0, "{l:?}");
        assert_eq!(measure(&Media::file(dir.join("없는.wav")), &go), None);
        assert_eq!(measure(&Media::file(&wav), &AtomicI32::new(1)), None);
        // 음량과 겹쳐 쓴다. +20dB 는 10배
        let mut e = MpvEngine::with_options(std::sync::Arc::new(|_| {}), &[("ao", "null")]).unwrap();
        e.set_volume(0.5).unwrap();
        e.set_gain(20.0).unwrap();
        let v: f64 = e.mpv.get("volume").unwrap().parse().unwrap();
        assert!(((v / 100.0).powi(3) - 0.125 * 10.0).abs() < 0.01, "{v}");
        // 증폭
        e.set_gain(0.0).unwrap();
        e.set_volume(9.0).unwrap();
        assert_eq!(e.mpv.get("volume").unwrap().parse::<f64>().unwrap(), 125.0);
        for match_loudness in [true, false] {
            e.configure(&EngineOptions { hardware: false, level_sound: false, match_loudness, audio_device: String::new(), subtitle: Default::default(), subtitle_by_app: false }).unwrap();
            assert_eq!(e.mpv.get("audio-channels").unwrap() == "stereo,mono", match_loudness);
        }
        // 5.1채널 장치면 그대로 낸다
        let mut e = e.with_speakers(|_| Some(6));
        let o = EngineOptions { hardware: false, level_sound: false, match_loudness: true, audio_device: String::new(), subtitle: Default::default(), subtitle_by_app: false };
        e.configure(&o).unwrap();
        assert_ne!(e.mpv.get("audio-channels").unwrap(), "stereo,mono");
        let mut e = e.with_speakers(|_| Some(2));
        e.configure(&o).unwrap();
        assert_eq!(e.mpv.get("audio-channels").unwrap(), "stereo,mono");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 크기를 맞출 때 서버의 것은 재생하면서 잰다. 소리는 바꾸지 않는다
    #[test]
    fn hears_what_it_plays() {
        for channels in [1u16, 2] {
            let mut b = silent_wav(4);
            for (i, s) in b[44..].chunks_mut(2).enumerate() {
                s.copy_from_slice(&((((i as u16 / channels) as f64 * std::f64::consts::TAU / 8.0 + 0.4).sin() * 3276.8) as i16).to_le_bytes());
            }
            if channels == 2 {
                b[22..24].copy_from_slice(&2u16.to_le_bytes());
                b[28..32].copy_from_slice(&32000u32.to_le_bytes());
                b[32..34].copy_from_slice(&4u16.to_le_bytes());
            }
            let far = Media::parse(&simple_server(b.leak())).unwrap();
            for on in [true, false] {
                let (tx, rx) = std::sync::mpsc::channel();
                let tx = std::sync::Mutex::new(tx);
                let mut e = MpvEngine::with_options(std::sync::Arc::new(move |v| drop(tx.lock().unwrap().send(v))), &[("ao", "null")]).unwrap();
                e.configure(&EngineOptions { hardware: false, level_sound: false, match_loudness: on, audio_device: String::new(), subtitle: Default::default(), subtitle_by_app: false }).unwrap();
                e.open(&far, 0.0).unwrap();
                let mut heard = Heard::default();
                loop {
                    match rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap() {
                        Event::Heard { at, lufs, peak } => heard.add(at, lufs, peak),
                        Event::State(State::Ended) => break,
                        Event::Error(e) => panic!("{e}"),
                        _ => {}
                    }
                }
                let l = heard.loudness(1.0);
                assert_eq!(l.is_some(), on, "채널 {channels}");
                assert!(l.is_none_or(|l| (l.lufs + 20.0).abs() < 0.6 && (l.peak + 20.0).abs() < 1.0), "채널 {channels}: {l:?}");
            }
        }
    }

    /// 받아 둔 자리를 알리고, 바닥나면 조금 모은 뒤에 잇는다
    #[test]
    fn stores_and_refills() {
        use std::io::{Read, Write};
        // 48kHz 스테레오로 고친다. 여는 데 5초쯤 읽는 libmpv 가 있어 처음에 8초를 준다
        let mut b = silent_wav(480);
        b[22..24].copy_from_slice(&2u16.to_le_bytes());
        b[24..28].copy_from_slice(&48000u32.to_le_bytes());
        b[28..32].copy_from_slice(&192000u32.to_le_bytes());
        b[32..34].copy_from_slice(&4u16.to_le_bytes());
        let body: &'static [u8] = b.leak();
        let second = body.len() / 40;
        let web = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let far = Media::parse(&format!("http://{}/a.wav", web.local_addr().unwrap())).unwrap();
        let (again, when) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut c = web.accept().unwrap().0;
            let _ = c.read(&mut [0; 4096]);
            let _ = c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes());
            let _ = c.write_all(&body[..8 * second]);
            std::thread::sleep(std::time::Duration::from_secs(10));
            let _ = again.send(std::time::Instant::now());
            for part in body[8 * second..].chunks(second / 5) {
                if c.write_all(part).is_err() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        let mut e = MpvEngine::with_options(std::sync::Arc::new(move |v| drop(tx.lock().unwrap().send(v))), &[("ao", "null")]).unwrap();
        e.open(&far, 0.0).unwrap();
        let mut seen = vec![];
        let mut wait = |f: &dyn Fn(&Event) -> bool| loop {
            let v = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap_or_else(|_| panic!("{seen:?}"));
            let done = f(&v);
            seen.push(v);
            if done {
                break;
            }
        };
        wait(&|v| *v == Event::State(State::Playing));
        wait(&|v| *v == Event::State(State::Buffering));
        let again = when.recv().unwrap();
        wait(&|v| *v == Event::State(State::Playing));
        let took = again.elapsed().as_secs_f64();
        assert!((1.0..3.0).contains(&took), "다시 받은 지 {took}초 뒤에 이어짐");
        wait(&|v| matches!(v, Event::Position(p) if *p > 10.0));
        assert!(seen.iter().any(|v| matches!(v, Event::Buffered(b) if (7.0..9.0).contains(b))) && seen.iter().any(|v| matches!(v, Event::Buffered(b) if *b > 11.0)), "{seen:?}");
    }

    /// 작은 소리와 큰 소리의 차이가 줄고, 실시간에는 쓰지 않는다
    #[test]
    fn levels_sound() {
        let dir = std::env::temp_dir().join(format!("lp-level-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("a.wav");
        let mut b = silent_wav(9);
        for (i, s) in b[44..].chunks_mut(2).enumerate() {
            let size = if i / 8000 % 6 < 3 { 0.02 } else { 0.9 }; // 3초씩 작게·크게
            s.copy_from_slice(&((((i as f64 * 0.35).sin() * size) * 32767.0) as i16).to_le_bytes());
        }
        std::fs::write(&wav, b).unwrap();
        let ratio = |level_sound| {
            let out = dir.join(format!("{level_sound}.raw"));
            let (tx, rx) = std::sync::mpsc::channel();
            let tx = std::sync::Mutex::new(tx);
            let extra = [("ao", "pcm"), ("ao-pcm-waveheader", "no"), ("ao-pcm-file", out.to_str().unwrap()), ("audio-format", "s16"), ("audio-samplerate", "8000"), ("audio-channels", "mono")];
            let mut e = MpvEngine::with_options(std::sync::Arc::new(move |v| drop(tx.lock().unwrap().send(v))), &extra).unwrap();
            e.configure(&EngineOptions { hardware: false, level_sound, match_loudness: false, audio_device: String::new(), subtitle: Default::default(), subtitle_by_app: false }).unwrap();
            e.open(&Media::file(&wav), 0.0).unwrap();
            while rx.recv_timeout(std::time::Duration::from_secs(15)).unwrap() != Event::State(State::Ended) {}
            e.open(&Media::parse("rtsp://127.0.0.1:9/x").unwrap(), 0.0).unwrap();
            assert_eq!(e.mpv.get("af").as_deref(), Some(""));
            drop(e);
            let b = std::fs::read(out).unwrap();
            let peak = |from: usize| b[from * 16000..][..8000].chunks(2).map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs()).max().unwrap() as f64;
            peak(4) / peak(1).min(peak(7))
        };
        let (plain, level) = (ratio(false), ratio(true));
        assert!(plain > 30.0 && level < 6.0, "그대로 {plain:.1}배, 고르게 {level:.1}배");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn nvidia_does_not_share_memory_with_the_screen() {
        let mut e = MpvEngine::new(std::sync::Arc::new(|_| {})).unwrap();
        let mut now = |hardware, nvidia| {
            e.mpv.nvidia.store(nvidia, Ordering::SeqCst);
            e.configure(&EngineOptions { hardware, level_sound: false, match_loudness: false, audio_device: String::new(), subtitle: Default::default(), subtitle_by_app: false }).unwrap();
            e.mpv.get("hwdec").unwrap()
        };
        assert_eq!([now(true, false), now(true, true), now(false, true)], ["auto-safe", "nvdec-copy", "no"]);
    }

    /// 실시간을 본 뒤 파일을 열면 실시간용 설정이 남지 않는다
    #[test]
    fn live_settings_do_not_leak_into_files() {
        let mut e = MpvEngine::new(std::sync::Arc::new(|_| {})).unwrap();
        e.set_speed(1.5).unwrap();
        let read = |e: &MpvEngine| LIVE.iter().map(|(k, _)| e.mpv.get(k).unwrap()).chain(e.mpv.get("speed")).collect::<Vec<_>>();
        let before = read(&e);
        e.open(&Media::parse("rtsp://127.0.0.1:9/x").unwrap(), 0.0).unwrap();
        assert_ne!(read(&e), before);
        assert_eq!(e.mpv.get("speed").unwrap().parse(), Ok(1.0));
        e.open(&Media::parse("/없는 파일.mkv").unwrap(), 0.0).unwrap();
        assert_eq!(read(&e), before);
    }
}
