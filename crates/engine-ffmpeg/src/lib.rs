//! FFmpeg 재생 엔진. 중립 계층이 libmpv 모양으로 굳지 않게 하는 두 번째 구현이다.
//!
//! 스레드 셋이 나눠 한다: 읽기(`read`) → 조각 줄 → 소리 풀기(`listen`)·영상 풀고 보이기(`show`). 영상은 [`sound::Sound`] 의 시계를 따른다.
mod color;
mod sound;
mod subs;
mod tempo;

use lp_core::*;
use sound::Sound;
use subs::Subs;
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

extern "C" {
    fn lpff_ca(path: *const c_char);
    fn lpff_open(url: *const c_char, live: c_int, udp: c_int, sound: c_int, card: c_int, stop: *const AtomicI32, out: *mut *mut c_void) -> c_int;
    fn lpff_close(s: *mut c_void);
    fn lpff_duration(s: *mut c_void) -> f64;
    fn lpff_has(s: *mut c_void, audio: c_int) -> c_int;
    fn lpff_read(s: *mut c_void, out: *mut *mut c_void, at: *mut f64, size: *mut c_int, stream: *mut c_int) -> c_int;
    fn lpff_format(s: *mut c_void) -> *mut c_void;
    fn lpff_start(s: *mut c_void) -> f64;
    fn lpff_track(s: *mut c_void, i: c_int, title: *mut *const c_char, lang: *mut *const c_char, codec: *mut *const c_char, used: *mut c_int, first: *mut c_int) -> c_int;
    fn lpff_details(s: *mut c_void, say: extern "C" fn(*mut c_void, c_int, *const c_char, *const c_char), to: *mut c_void);
    fn lpff_packet_free(k: *mut c_void);
    fn lpff_seekable(s: *mut c_void) -> c_int;
    fn lpff_seek(s: *mut c_void, t: f64) -> c_int;
    fn lpff_send(s: *mut c_void, audio: c_int, k: *mut c_void);
    fn lpff_flush(s: *mut c_void, audio: c_int);
    fn lpff_picture(s: *mut c_void, pts: *mut f64) -> c_int;
    fn lpff_shape(s: *mut c_void, out: *mut Shape) -> i64;
    fn lpff_copy(s: *mut c_void, shape: *const Shape, buf: *mut u8) -> c_int;
    fn lpff_sound_format(s: *mut c_void, rate: c_int, channels: c_int);
    fn lpff_level_end(s: *mut c_void);
    fn lpff_level_held(s: *mut c_void) -> f64;
    fn lpff_sound(s: *mut c_void, level: *const c_char, out: *mut *mut f32, pts: *mut f64) -> c_int;
    fn lpff_measure(url: *const c_char, how: *const c_char, stop: *const AtomicI32, lufs: *mut f64, peak: *mut f64) -> c_int;
    fn lpff_error(code: c_int, buf: *mut c_char, n: c_int);
    fn lpff_is_auth_error(code: c_int) -> c_int;
    fn lpff_is_format_error(code: c_int) -> c_int;
}

/// 풀린 그림의 모양(shim.c 의 LpShape)
#[repr(C)]
struct Shape {
    w: c_int,
    h: c_int,
    shown: [c_int; 3],
    planes: c_int,
    pw: [c_int; 3],
    ph: [c_int; 3],
    channels: [c_int; 3],
    bytes: c_int,
    depth: c_int,
    shift: c_int,
    sub: [c_int; 2],
    matrix: c_int,
    full: c_int,
    curve: c_int,
    primaries: c_int,
    chroma: c_int,
    peak: f64,
    card: *const c_char,
}
impl Default for Shape {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

/// 스레드마다 제 몫의 함수만 부른다(shim.c 의 LpFf 참고)
struct Decoder(*mut c_void);
unsafe impl Sync for Decoder {}
impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { lpff_close(self.0) }
    }
}
impl Decoder {
    fn has(&self, audio: bool) -> bool {
        unsafe { lpff_has(self.0, audio as c_int) != 0 }
    }
    fn send(&self, audio: bool, k: Option<&Packet>) {
        unsafe { lpff_send(self.0, audio as c_int, k.map_or(std::ptr::null_mut(), |k| k.raw)) }
    }
    fn flush(&self, audio: bool) {
        unsafe { lpff_flush(self.0, audio as c_int) }
    }
}
/// 읽었지만 아직 풀지 않은 조각
struct Packet {
    raw: *mut c_void,
    size: usize,
}
unsafe impl Send for Packet {}
impl Drop for Packet {
    fn drop(&mut self) {
        unsafe { lpff_packet_free(self.raw) }
    }
}
fn error(code: c_int) -> PlayError {
    let mut b = [0u8; 128];
    unsafe { lpff_error(code, b.as_mut_ptr().cast(), b.len() as c_int) };
    let text = String::from_utf8_lossy(b.split(|c| *c == 0).next().unwrap_or(&[])).into_owned();
    let kind = match unsafe { (lpff_is_auth_error(code), lpff_is_format_error(code)) } {
        (0, 0) => ErrorKind::Open,
        (0, _) => ErrorKind::Format,
        _ => ErrorKind::Auth,
    };
    PlayError::new(kind, text)
}

#[derive(Default)]
struct Ctl {
    /// 열라는 것과 시작할 자리. 작업 스레드가 가져간다
    next: Option<(Media, f64)>,
    paused: bool,
    quit: bool,
    frame: Option<Arc<VideoFrame>>,
    redraw: Option<RedrawFn>,

    // ── 지금 재생하는 것
    video: VecDeque<Packet>,
    audio: VecDeque<Packet>,
    bytes: usize,
    /// 읽기가 끝났다. 오류로 끝났으면 그 번호
    end: Option<c_int>,
    /// 여기까지의 영상 조각을 읽었다
    reached: f64,
    /// 소리 조각도
    heard: f64,
    /// 네트워크에서 받는다 — 많이 받아 두고, 바닥나면 조금 모은 뒤에 잇는다
    net: bool,
    /// 자리를 옮길 때마다 오른다. 앞 번호의 것은 버린다
    turn: u64,
    /// 읽는 스레드가 옮길 자리
    seek: Option<f64>,
    /// 이보다 앞의 그림은 풀기만 하고 보이지 않는다(그 앞의 온전한 그림부터 풀어야 해서)
    from: f64,
    /// 실시간 — 옮길 자리가 없다
    live: bool,
    /// 뒤로 갈 수 없는 것(이어받기를 모르는 서버). 앞으로 갈 때 읽어 둔 조각을 버리면 그림이 깨진다
    forward: bool,
    /// 이번에는 조각을 버리지 않고 옮겼다
    kept: bool,
    /// 마지막으로 푼 그림의 시각
    front: f64,
    /// 고른 소리 트랙(-1 = 알아서, -2 = 끔)
    sound: c_int,
    /// 영상과 소리 트랙. 자막은 Subs 가 안다
    tracks: Vec<Track>,
    /// 자막이나 화면이 바뀌었다 — 영상 스레드가 다시 그리고 알린다
    redo: bool,
    retrack: bool,
    overlay: Option<Arc<Overlay>>,
    screen: (i32, i32),
    fit: Option<Fit>,
    /// 그래픽 카드로 풀지 않는다
    by_cpu: bool,
    /// 소리를 고르게 한다
    level: bool,
    /// 영상마다 크기를 맞춘다
    matches: bool,
    /// 서버의 것이라 미리 재지 못했다 — 재생하면서 잰다
    remote: bool,
    /// 고른 소리 장치. 비었으면 기본
    device: String,
    /// 지금 것에 적힌 것
    details: Option<MediaDetails>,
}
impl Ctl {
    fn queue(&mut self, audio: bool) -> &mut VecDeque<Packet> {
        if audio { &mut self.audio } else { &mut self.video }
    }
    /// 읽어 둔 것을 이어서 풀며 앞으로 간다. 이미 버렸으면(seek 이 남아 있으면) 안 된다
    fn skip(&mut self, at: f64) -> bool {
        self.kept = self.forward && self.seek.is_none() && at >= self.front;
        if self.kept {
            self.from = at;
            self.turn += 1;
        }
        self.kept
    }
    fn restart(&mut self, at: f64) {
        self.kept = false;
        self.video.clear();
        self.audio.clear();
        (self.bytes, self.end, self.reached, self.heard, self.from) = (0, None, at, at, at);
        self.turn += 1;
    }
    /// `now` 부터 몇 초를 더 받아 두었나. 덜 받은 쪽과 더 받은 쪽(한쪽이 한참 비는 영상도 있다)
    fn ahead(&self, now: f64, video: bool, audio: bool) -> (f64, f64) {
        let (v, a) = (self.reached - now, self.heard - now);
        match (video, audio) {
            (true, true) => (v.min(a), v.max(a)),
            (true, _) => (v, v),
            _ => (a, a),
        }
    }
    /// 미리 읽어 둘 만큼 읽었나. `now` 는 지금 들리는 자리
    fn full(&self, now: f64, video: bool, audio: bool) -> bool {
        if !self.net {
            return self.enough(video, audio);
        }
        let (least, most) = self.ahead(now, video, audio);
        self.bytes > MOST || (self.video.len() + self.audio.len() > MANY && (least >= AHEAD || most >= AHEAD * 3.0))
    }
    /// 끊기지 않고 틀 만큼은 있나
    fn enough(&self, video: bool, audio: bool) -> bool {
        self.bytes > MOST || self.video.len() > MANY * 8 || self.audio.len() > MANY * 40 || ((!video || self.video.len() > MANY) && (!audio || self.audio.len() > MANY))
    }
}
/// 미리 읽어 두는 한도(바이트와 조각)
const MOST: usize = 64 << 20;
const MANY: usize = 200;
/// 네트워크에서 미리 받아 두는 것과, 바닥났을 때 다시 틀기 전에 모으는 것(초)
const AHEAD: f64 = 60.0;
const REFILL: f64 = 3.0;
const AGAIN: i32 = 2;
#[derive(Default)]
struct Shared {
    ctl: Mutex<Ctl>,
    wake: Condvar,
    /// 0 이 아니면 지금 것을 그만두라 — 네트워크를 기다리는 중에도 듣는다. AGAIN = 옮긴 자리에서 다시 열려고
    stop: AtomicI32,
    /// ctl 과 함께 잠글 때는 ctl 을 먼저
    sound: Mutex<Sound>,
    /// ctl·sound 와 함께 잠그지 않는다
    subs: Mutex<Subs>,
}
impl Shared {
    fn redraw(&self) {
        let f = self.ctl.lock().unwrap().redraw.clone();
        if let Some(f) = f {
            f();
        }
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst) != 0
    }
    fn sound(&self) -> MutexGuard<'_, Sound> {
        self.sound.lock().unwrap()
    }
}
struct Frames(Arc<Shared>);
impl FrameStream for Frames {
    fn current(&self) -> Option<Arc<VideoFrame>> {
        self.0.ctl.lock().unwrap().frame.clone()
    }
    fn on_redraw(&self, f: RedrawFn) {
        self.0.ctl.lock().unwrap().redraw = Some(f);
    }
    fn fit(&self) -> Fit {
        self.0.ctl.lock().unwrap().fit.unwrap_or(Fit::Original)
    }
    fn overlay(&self) -> Option<Arc<Overlay>> {
        self.0.ctl.lock().unwrap().overlay.clone()
    }
    fn viewport(&self, width: i32, height: i32) {
        let mut g = self.0.ctl.lock().unwrap();
        if g.screen != (width, height) {
            (g.screen, g.redo) = ((width, height), true);
            self.0.wake.notify_all();
        }
    }
}

pub struct FfmpegEngine {
    out: Option<Arc<dyn AudioOutput>>,
    s: Arc<Shared>,
    video: Option<VideoOutput>,
    worker: Option<std::thread::JoinHandle<()>>,
    speed: f64,
}

impl FfmpegEngine {
    /// `out` 이 없거나 열리지 않으면 소리 없이 재생한다
    pub fn new(sink: EventSink, out: Option<Arc<dyn AudioOutput>>) -> Result<Self, PlayError> {
        static CA: std::sync::OnceLock<Option<CString>> = std::sync::OnceLock::new();
        if let Some(f) = CA.get_or_init(|| CString::new(ca_file()?).ok()) {
            unsafe { lpff_ca(f.as_ptr()) };
        }
        let s = Arc::new(Shared::default());
        let s2 = s.clone();
        let worker = std::thread::Builder::new().name("ffmpeg-video".into()).spawn({
            let out = out.clone();
            move || work(&s2, &sink, out.as_deref())
        }).map_err(|e| PlayError::new(ErrorKind::Engine, e.to_string()))?;
        Ok(Self { video: Some(VideoOutput::Frames(Arc::new(Frames(s.clone())))), s, out, worker: Some(worker), speed: 1.0 })
    }
    fn tell(&self, stop: bool, f: impl FnOnce(&mut Ctl)) {
        let mut g = self.s.ctl.lock().unwrap();
        f(&mut g);
        if stop {
            self.s.stop.store(1, Ordering::SeqCst);
        }
        self.s.wake.notify_all();
    }
    /// 자막을 바꾸고 다시 그리게 한다
    fn subs(&self, f: impl FnOnce(&mut Subs)) {
        f(&mut self.s.subs.lock().unwrap());
        self.tell(false, |c| (c.redo, c.retrack) = (true, true));
    }
}
impl Drop for FfmpegEngine {
    fn drop(&mut self) {
        self.tell(true, |c| c.quit = true);
        if let Some(t) = self.worker.take() {
            let _ = t.join();
        }
    }
}

impl MediaEngine for FfmpegEngine {
    fn name(&self) -> &'static str {
        "ffmpeg"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities { audio: true, seek: true, speed: true, tracks: true, external_subtitles: true, delay: true, fit: true, hardware_decoding: true, level_sound: true, match_loudness: true }
    }
    fn take_video(&mut self) -> Option<VideoOutput> {
        self.video.take()
    }
    fn still(&self) -> Option<Still> {
        let f = self.s.ctl.lock().unwrap().frame.clone()?; // 줄이는 동안 재생을 막지 않는다
        f.still()
    }
    fn open(&mut self, media: &Media, start: f64) -> Result<(), PlayError> {
        self.tell(true, |c| {
            (c.next, c.paused, c.sound, c.live) = (Some((media.clone(), start.max(0.0))), false, -1, media.is_live());
            c.remote = matches!(media.location, Location::Http(_));
            c.net = matches!(media.location, Location::Http(_));
            let mut a = self.s.sound();
            a.speed(if media.is_live() { 1.0 } else { self.speed });
            a.restart(start.max(0.0)); // 앞의 소리는 바로 끊는다
            a.pause(false);
        });
        Ok(())
    }
    fn stop(&mut self) -> Result<(), PlayError> {
        self.tell(true, |c| {
            c.next = None;
            self.s.sound().restart(0.0);
        });
        Ok(())
    }
    fn set_paused(&mut self, paused: bool) -> Result<(), PlayError> {
        self.tell(false, |c| {
            c.paused = paused;
            self.s.sound().pause(paused);
        });
        Ok(())
    }
    fn seek(&mut self, seconds: f64) -> Result<(), PlayError> {
        let to = seconds.max(0.0);
        self.tell(false, |c| {
            if let Some(n) = &mut c.next {
                n.1 = to; // 아직 열기 전이다
                return;
            }
            if c.live {
                return;
            }
            if !c.skip(to) {
                c.seek = Some(to);
                c.restart(to);
            }
            self.s.sound().restart(to);
        });
        Ok(())
    }
    fn set_volume(&mut self, volume: f64) -> Result<(), PlayError> {
        self.s.sound().volume(volume);
        Ok(())
    }
    fn set_gain(&mut self, db: f64) -> Result<(), PlayError> {
        self.s.sound().gain(db);
        Ok(())
    }
    fn meter(&self) -> Option<Meter> {
        Some(measure)
    }
    fn set_speed(&mut self, speed: f64) -> Result<(), PlayError> {
        self.speed = speed.clamp(0.1, 8.0);
        self.tell(false, |c| {
            if !c.live {
                self.s.sound().speed(self.speed);
            }
        });
        Ok(())
    }
    fn set_fit(&mut self, fit: Fit) -> Result<(), PlayError> {
        self.tell(false, |c| (c.fit, c.redo) = (Some(fit), true));
        self.s.redraw();
        Ok(())
    }
    fn select_track(&mut self, kind: TrackKind, id: Option<i64>) -> Result<(), PlayError> {
        match kind {
            TrackKind::Subtitle => self.subs(|s| s.select(id)),
            TrackKind::Audio => self.tell(false, |c| {
                let want = id.map_or(-2, |i| i as c_int - 1);
                if c.tracks.is_empty() || c.sound == want {
                    return;
                }
                // 지금 자리에서 그 트랙으로 다시 연다
                (c.sound, c.from) = (want, self.s.sound().now());
                let _ = self.s.stop.compare_exchange(0, AGAIN, Ordering::SeqCst, Ordering::SeqCst);
            }),
            TrackKind::Video => return Err(PlayError::new(ErrorKind::Unsupported, "영상 트랙 고르기")),
        }
        Ok(())
    }
    fn add_subtitle(&mut self, file: &Media, select: bool) -> Result<(), PlayError> {
        let bytes = subs::load(file)?;
        let mut r = Ok(());
        self.subs(|s| r = s.add(file, &bytes, select));
        r
    }
    fn configure(&mut self, o: &EngineOptions) -> Result<(), PlayError> {
        self.tell(false, |c| {
            (c.level, c.matches) = (o.level_sound, o.match_loudness);
            let has = |k| c.tracks.iter().any(|t| t.kind == k);
            let card = c.by_cpu == o.hardware && !c.live && has(TrackKind::Video);
            let device = c.device != o.audio_device && c.sound != -2 && has(TrackKind::Audio);
            (c.by_cpu, c.device) = (!o.hardware, o.audio_device.clone());
            // 보고 있던 것은 지금 자리에서 다시 연다
            if card || device {
                c.from = if c.live { 0.0 } else { self.s.sound().now() };
                let _ = self.s.stop.compare_exchange(0, AGAIN, Ordering::SeqCst, Ordering::SeqCst);
            }
        });
        self.subs(|s| s.configure(&o.subtitle, o.subtitle_by_app));
        Ok(())
    }
    fn details(&self) -> Option<MediaDetails> {
        self.s.ctl.lock().unwrap().details.clone()
    }
    fn audio_devices(&self) -> Vec<AudioDevice> {
        self.out.as_ref().map_or(vec![], |o| o.devices())
    }
    fn set_subtitle_inset(&mut self, fraction: f64) -> Result<(), PlayError> {
        self.subs(|s| s.inset(fraction));
        Ok(())
    }
    fn set_delay(&mut self, kind: TrackKind, seconds: f64) -> Result<(), PlayError> {
        match kind {
            TrackKind::Audio => self.s.sound().delay(seconds),
            _ => self.subs(|s| s.delay = seconds),
        }
        Ok(())
    }
}

fn address(media: &Media) -> Result<CString, PlayError> {
    let mut uri = media.address()?;
    if matches!(media.location, Location::File(_)) {
        uri.splice(0..0, *b"file:"); // "이름:…" 꼴 파일을 다른 방식으로 읽지 않게
    }
    CString::new(uri).map_err(|_| PlayError::new(ErrorKind::BadAddress, "쓸 수 없는 글자가 있음"))
}

fn measure(media: &Media, stop: &AtomicI32) -> Option<Loudness> {
    let (uri, how) = (address(media).ok()?, CString::new(METER_FILTER).unwrap());
    let (mut lufs, mut peak) = (0.0, 0.0);
    let r = unsafe { lpff_measure(uri.as_ptr(), how.as_ptr(), stop, &mut lufs, &mut peak) };
    (r > 0).then(|| Loudness { lufs, peak: 20.0 * peak.max(1e-6).log10() })
}

/// 끊은 소리가 다 들린 뒤에 장치를 닫는다. 바로 닫으면 뚝 끊겨 딱 소리가 난다. 장치가 멎었으면 오래 기다리지 않는다
fn close(s: &Shared, stream: &mut Option<Box<dyn AudioStream>>) {
    if let Some(stream) = stream.take() {
        let end = Instant::now() + Duration::from_millis(300);
        while !s.sound().silent() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(stream);
    }
}

fn work(s: &Arc<Shared>, sink: &EventSink, out: Option<&dyn AudioOutput>) {
    let mut again = false;
    let mut old = None;
    loop {
        let media = {
            let mut g = s.ctl.lock().unwrap();
            loop {
                if g.quit {
                    drop(g);
                    return close(s, &mut old);
                }
                s.stop.store(0, Ordering::SeqCst); // 잠근 채로 — 새 요청을 지우지 않는다
                if let Some((media, at)) = g.next.take() {
                    g.restart(at);
                    (g.live, g.forward, g.front) = (false, false, 0.0);
                    g.seek = (at > 0.0).then_some(at);
                    s.sound().restart(at);
                    break media;
                }
                if old.is_some() {
                    drop(g);
                    close(s, &mut old);
                    g = s.ctl.lock().unwrap();
                    continue; // 그 사이 온 것이 있을 수 있다
                }
                g = s.wake.wait(g).unwrap();
            }
        };
        if !again {
            s.subs.lock().unwrap().clear();
        }
        sink(Event::State(if again { State::Buffering } else { State::Opening }));
        again = play(s, sink, out, &media, &mut old).unwrap_or_else(|e| {
            sink(Event::Error(e));
            false
        });
        let next = {
            let mut g = s.ctl.lock().unwrap();
            again &= g.next.is_none() && s.stop.load(Ordering::SeqCst) == AGAIN;
            if again {
                g.next = Some((media, g.from));
                continue;
            }
            (g.frame, g.overlay) = (None, None);
            g.tracks.clear();
            g.details = None;
            g.restart(0.0);
            g.next.is_some()
        };
        s.redraw();
        if !next {
            sink(Event::State(State::Idle));
        }
    }
}

/// 그만두라고 할 때까지. 오류는 그만두라고 해서 난 것이 아닐 때만 돌려준다. true = 다시 열어야 한다
/// `old` 는 앞의 것이 쓰던 소리 장치. 여는 동안 마저 들리게 두었다가 새 장치를 열기 전에 닫고, 끝나면 쓰던 것을 넣어 둔다
fn play(s: &Arc<Shared>, sink: &EventSink, out: Option<&dyn AudioOutput>, media: &Media, old: &mut Option<Box<dyn AudioStream>>) -> Result<bool, PlayError> {
    let live = media.is_live();
    let uri = address(media)?;
    let mut p = std::ptr::null_mut();
    let (want, card) = {
        let g = s.ctl.lock().unwrap();
        (g.sound, !g.by_cpu)
    };
    let r = unsafe { lpff_open(uri.as_ptr(), live as c_int, (media.transport == Transport::Udp) as c_int, want, card as c_int, &s.stop, &mut p) };
    if r < 0 {
        return if s.stopped() { Ok(false) } else { Err(error(r)) };
    }
    let d = Decoder(p);
    let len = unsafe { lpff_duration(d.0) };
    let (video, audio) = (d.has(false), d.has(true));
    {
        let mut g = s.ctl.lock().unwrap();
        (g.live, g.forward) = (live, !live && unsafe { lpff_seekable(d.0) } == 0);
        if live || g.forward && g.seek.is_some_and(|t| t > 0.0) {
            g.seek = None; // 처음부터 읽어 나가며 from 까지 버린다
        }
    }

    let mut details = MediaDetails::default();
    unsafe { lpff_details(d.0, note, (&raw mut details).cast()) };
    s.ctl.lock().unwrap().details = Some(details);
    let tracks = tracks(s, &d);

    // 장치를 열지 못하면 소리는 풀지도 않는다
    let mut format = None;
    close(s, old);
    s.sound().device = false;
    let device = s.ctl.lock().unwrap().device.clone();
    let stream = out.filter(|_| audio).and_then(|o| {
        let opened = o.open(&device, &mut |f| {
            format = Some(f);
            s.sound().format(f.rate, f.channels);
            let s = s.clone();
            Box::new(move |out, delay| s.sound().fill(out, delay))
        });
        opened.map_err(|e| eprintln!("소리 없이 재생함: {e}")).ok()
    });
    let audio = match (&stream, format) {
        (Some(_), Some(f)) => {
            unsafe { lpff_sound_format(d.0, f.rate as c_int, f.channels as c_int) };
            s.sound().device = true;
            true
        }
        _ => false,
    };
    if !video && !audio {
        return Err(PlayError::new(ErrorKind::Engine, "소리 장치가 없음"));
    }
    sink(Event::Duration((len > 0.0 && !live).then_some(len)));
    {
        let mut g = s.ctl.lock().unwrap();
        (g.tracks, g.redo, g.retrack) = (tracks, true, true);
    }
    let r = std::thread::scope(|t| {
        t.spawn(|| read(s, sink, &d, video, audio));
        if audio {
            t.spawn(|| listen(s, sink, &d, live));
        }
        let r = show(s, sink, &d, live, video, audio);
        let why = {
            let _g = s.ctl.lock().unwrap();
            let why = s.stop.load(Ordering::SeqCst);
            if why == 0 {
                s.stop.store(1, Ordering::SeqCst); // 나머지 스레드도 그만두게
            }
            why
        };
        s.wake.notify_all();
        if why != 0 { Ok(why == AGAIN) } else { r.map(|_| false) }
    });
    {
        let mut a = s.sound();
        a.hush();
        a.device = false;
    }
    *old = stream;
    r
}

/// 든 것을 훑는다. 자막은 바로 준비하고, 고른 것이 없으면 파일이 권하는 것(없으면 첫째)을 고른다
/// lpff_details 가 알리는 것을 받아 적는다
extern "C" fn note(to: *mut c_void, i: c_int, key: *const c_char, value: *const c_char) {
    let text = |p| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    let (d, key, v) = (unsafe { &mut *to.cast::<MediaDetails>() }, text(key), text(value));
    if let Some(k) = key.strip_prefix('#') {
        d.tags.insert(k.to_lowercase(), v);
        return;
    }
    let kind = if key == "video" { TrackKind::Video } else { TrackKind::Audio };
    match (key.as_str(), d.tracks.last_mut()) {
        ("format", _) => d.format = Some(v),
        ("bytes", _) => d.bytes = v.parse().ok(),
        ("bitrate", _) if i < 0 => d.bitrate = v.parse().ok(),
        ("video" | "audio", _) => d.tracks.push(TrackDetails { codec: Some(v), ..TrackDetails::new(kind, i as i64 + 1) }),
        (_, None) => {}
        ("profile", Some(t)) => t.profile = Some(v),
        ("bitrate", Some(t)) => t.bitrate = v.parse().ok(),
        ("width", Some(t)) => t.width = v.parse().ok(),
        ("height", Some(t)) => t.height = v.parse().ok(),
        ("fps", Some(t)) => t.fps = v.parse().ok(),
        ("depth", Some(t)) => t.depth = v.parse().ok(),
        ("hdr", Some(t)) => t.hdr = Some(v),
        ("rate", Some(t)) => t.rate = v.parse().ok(),
        ("channels", Some(t)) => t.channels = Some(v),
        _ => {}
    }
}

fn tracks(s: &Shared, d: &Decoder) -> Vec<Track> {
    let text = |p: *const c_char| (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned());
    let (mut out, mut best) = (vec![], None::<(bool, i64)>);
    let mut subs = s.subs.lock().unwrap();
    let new = subs.tracks().next().is_none();
    let format = unsafe { lpff_format(d.0) };
    for i in 0.. {
        let (mut title, mut lang, mut codec, mut used, mut first) = (std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, 0);
        let kind = match unsafe { lpff_track(d.0, i, &mut title, &mut lang, &mut codec, &mut used, &mut first) } {
            -1 => break,
            1 => TrackKind::Video,
            2 => TrackKind::Audio,
            3 => TrackKind::Subtitle,
            _ => {
                subs.embed(format, i, None); // 자막이 쓸 글꼴일 수 있다
                continue;
            }
        };
        let t = Track { kind, id: i as i64 + 1, title: text(title), language: text(lang), codec: text(codec), selected: used != 0 };
        if kind != TrackKind::Subtitle {
            out.push(t);
            continue;
        }
        if best.is_none_or(|(b, _)| !b && first != 0) {
            best = Some((first != 0, t.id));
        }
        subs.embed(format, i, Some(t));
    }
    if let (true, Some((_, id))) = (new, best) {
        subs.select(Some(id));
    }
    out
}

/// 조각을 읽어 줄에 세운다. 자리를 옮기는 것도 여기서 한다
fn read(s: &Shared, sink: &EventSink, d: &Decoder, video: bool, audio: bool) {
    let seekable = unsafe { lpff_seekable(d.0) } != 0;
    let mut told = (0, 0.0);
    loop {
        let (turn, seek) = {
            let mut g = s.ctl.lock().unwrap();
            loop {
                let mut a = s.sound();
                let full = g.end.is_some() || g.full(a.now(), video, audio);
                if full || g.enough(video, audio) || g.ahead(a.now(), video, audio).1 >= REFILL {
                    a.starve(false);
                }
                drop(a);
                if s.stopped() || g.seek.is_some() || !full {
                    break;
                }
                g = s.wake.wait(g).unwrap();
            }
            (g.turn, g.seek.take())
        };
        if s.stopped() {
            return;
        }
        let stuck = match seek {
            None => false,
            Some(t) if seekable => unsafe { lpff_seek(d.0, t) < 0 },
            // 뒤로 가려면 처음부터 다시 받아야 한다
            Some(_) => {
                let _g = s.ctl.lock().unwrap();
                let _ = s.stop.compare_exchange(0, AGAIN, Ordering::SeqCst, Ordering::SeqCst);
                s.wake.notify_all();
                return;
            }
        };
        let (mut k, mut at, mut size, mut stream) = (std::ptr::null_mut(), 0.0, 0, 0);
        let r = unsafe { lpff_read(d.0, &mut k, &mut at, &mut size, &mut stream) };
        let k = (r > 0).then_some(Packet { raw: k, size: size as usize });
        if let (3, Some(k)) = (r, &k) {
            // 자막은 읽는 대로 풀어 둔다. 자리를 옮겼어도 버릴 까닭이 없다
            s.subs.lock().unwrap().feed(stream, k.raw, unsafe { lpff_start(d.0) });
            s.ctl.lock().unwrap().redo = true;
            s.wake.notify_all();
            continue;
        }
        let mut g = s.ctl.lock().unwrap();
        if g.turn != turn && !g.kept {
            continue; // 읽는 사이에 옮겼다
        }
        if stuck && r > 0 {
            // 옮길 수 없는 것(색인이 깨진 파일)이면 있던 자리에서 이어 간다
            g.restart(at.max(0.0));
            s.sound().restart(at.max(0.0));
        }
        match k {
            Some(k) if r == 1 || audio => {
                g.bytes += k.size;
                let to = if r == 1 { &mut g.reached } else { &mut g.heard };
                *to = to.max(at);
                g.queue(r == 2).push_back(k);
            }
            Some(_) => continue,
            None => g.end = Some(r),
        }
        let to = g.ahead(0.0, video, audio).1;
        let tell = g.net && (told.0 != g.turn || to - told.1 >= 0.5 || g.end.is_some());
        if tell {
            told = (g.turn, to);
        }
        drop(g);
        s.wake.notify_all();
        if tell {
            sink(Event::Buffered(to));
        }
    }
}

/// 소리를 풀어 장치로 갈 줄에 넣는다
fn listen(s: &Shared, sink: &EventSink, d: &Decoder, live: bool) {
    let filter = CString::new(LEVEL_FILTER).unwrap();
    let mut turn = 0;
    let mut ended = false;
    let mut ear = None;
    loop {
        let (level, k) = {
            let mut g = s.ctl.lock().unwrap();
            loop {
                if s.stopped() {
                    return;
                }
                if g.turn != turn {
                    (turn, ended, ear) = (g.turn, false, None);
                    if !g.kept {
                        d.flush(true);
                    }
                }
                let stored = {
                    let mut a = s.sound();
                    a.rescue();
                    a.stored() / a.pace().max(1.0)
                };
                if ended || (stored > 0.4 && !live) {
                    // 장치가 가져가는 것은 알려 오지 않으므로 잠깐씩 쉰다
                    g = if g.paused { s.wake.wait(g).unwrap() } else { s.wake.wait_timeout(g, Duration::from_millis(if ended { 200 } else { 50 })).unwrap().0 };
                    continue;
                }
                let level = g.level && !live;
                if let Some(k) = g.audio.pop_front() {
                    g.bytes -= k.size;
                    s.wake.notify_all();
                    break (level, Some(Some(k)));
                }
                if g.end.is_some() {
                    ended = true;
                    break (level, Some(None));
                }
                // 영상만 한참 앞서 읽혔으면 이 부분에는 소리가 없는 것이다. 시계가 서 있지 않게 채운다
                let held = unsafe { lpff_level_held(d.0) };
                let mut a = s.sound();
                if !live && g.reached > a.end() + held + 2.0 {
                    if held > 0.0 {
                        break (level, None); // 고르기가 붙들고 있는 것이 먼저다
                    }
                    a.silence(0.1);
                }
                drop(a);
                g = s.wake.wait_timeout(g, Duration::from_millis(100)).unwrap().0;
            }
        };
        match &k {
            Some(k) => d.send(true, k.as_ref()),
            None => unsafe { lpff_level_end(d.0) },
        }
        loop {
            let (mut p, mut pts) = (std::ptr::null_mut(), 0.0);
            let n = unsafe { lpff_sound(d.0, if level { filter.as_ptr() } else { std::ptr::null() }, &mut p, &mut pts) };
            if n <= 0 {
                break;
            }
            let g = s.ctl.lock().unwrap();
            if g.turn != turn {
                break;
            }
            let mut a = s.sound();
            let data = unsafe { std::slice::from_raw_parts(p, n as usize * a.channels()) };
            a.push(pts, data, live);
            let (end, channels, rate) = (a.end(), a.channels(), a.rate());
            let on = g.matches && g.remote && !level && !live;
            drop(a);
            drop(g);
            if on {
                ear.get_or_insert_with(|| Ear::new(rate, channels)).hear(data, end, |at, lufs, peak| sink(Event::Heard { at, lufs, peak }));
            } else {
                ear = None;
            }
        }
        if ended {
            let g = s.ctl.lock().unwrap();
            if g.turn == turn {
                s.sound().finish();
            }
            drop(g);
            s.wake.notify_all();
        }
    }
}

enum Got {
    Packet(Packet),
    /// 더 없다
    End(c_int),
    /// 자리를 옮겼다
    Moved,
    Stop,
}
/// 영상을 풀고 제때 보인다. 상태와 위치도 여기서 알린다
struct Show<'a> {
    s: &'a Shared,
    sink: &'a EventSink,
    told: Option<State>,
    turn: u64,
    last: f64,
    /// 마지막으로 본 시계와 그때
    clock: (f64, Instant),
    /// 지금 보이는 그림의 시각
    at: f64,
    video: (u32, u32),
    shown: (u32, u32),
    quarter: u8,
    /// 마지막으로 알린 영상 정보
    info: Option<VideoInfo>,
    /// 다 쓴 그림의 자리. 4K 한 장은 커서 매번 새로 잡으면 느리다
    room: Vec<u8>,
}
/// 방금 꺼낸 그림을 `room` 에 담아 온다. None = 버릴 것
fn take(d: &Decoder, room: &mut Vec<u8>) -> Result<Option<(VideoFrame, Option<String>)>, PlayError> {
    static SERIAL: AtomicU64 = AtomicU64::new(1);
    let mut p = Shape::default();
    let n = unsafe { lpff_shape(d.0, &mut p) };
    if n <= 0 {
        return if n < 0 { Err(error(n as c_int)) } else { Ok(None) };
    }
    let mut data = std::mem::take(room);
    data.clear();
    data.reserve_exact(n as usize);
    let r = unsafe { lpff_copy(d.0, &p, data.as_mut_ptr()) };
    if r < 0 {
        return Err(error(r));
    }
    unsafe { data.set_len(n as usize) }; // 위에서 빠짐없이 채웠다
    let planes = match p.planes {
        0 => vec![Plane { width: p.w as u32, height: p.h as u32, channels: 4, wide: false }],
        n => (0..n as usize).map(|i| Plane { width: p.pw[i] as u32, height: p.ph[i] as u32, channels: p.channels[i] as u8, wide: p.bytes == 2 }).collect(),
    };
    let card = (!p.card.is_null()).then(|| unsafe { CStr::from_ptr(p.card) }.to_string_lossy().into_owned());
    let [sw, sh, turn] = p.shown;
    Ok(Some((VideoFrame { width: p.w as u32, height: p.h as u32, planes, data, color: color::color(&p), shown: (sw as u32, sh as u32), turn: turn as u8, serial: SERIAL.fetch_add(1, Ordering::Relaxed) }, card)))
}
impl Show<'_> {
    fn tell(&mut self, state: State) {
        if self.told != Some(state) {
            self.told = Some(state);
            (self.sink)(Event::State(state));
        }
    }
    /// 자막을 이 시각의 것으로 바꾼다. 그림이 바뀌었으면 true
    fn dress(&mut self, at: f64) -> bool {
        let view = {
            let g = self.s.ctl.lock().unwrap();
            subs::View { screen: g.screen, video: self.video, area: place(self.shown, self.quarter, g.fit.unwrap_or(Fit::Original), g.screen) }
        };
        let d = self.s.subs.lock().unwrap().draw(at, view);
        if let Some(t) = d.text {
            (self.sink)(Event::Subtitle(t));
        }
        let Some(o) = d.overlay else { return false };
        self.s.ctl.lock().unwrap().overlay = o.map(Arc::new);
        true
    }
    /// 자막·화면·트랙이 바뀐 것을 반영한다
    fn redo(&mut self) {
        let list = {
            let mut g = self.s.ctl.lock().unwrap();
            g.redo = false;
            std::mem::take(&mut g.retrack).then(|| g.tracks.clone())
        };
        if let Some(mut t) = list {
            t.extend(self.s.subs.lock().unwrap().tracks());
            (self.sink)(Event::Tracks(t));
        }
        if self.video.0 > 0 && self.dress(self.at) {
            self.s.redraw();
        }
    }
    fn position(&mut self, p: f64) {
        if (p - self.last).abs() >= 0.1 {
            self.last = p;
            (self.sink)(Event::Position(p.max(0.0)));
        }
    }
    /// 다음 조각. 늦으면 기다리는 중이라고 알린다. 영상이 없는 것이면 그동안 시계를 따라 위치만 알린다
    fn next(&mut self, video: bool) -> Got {
        let since = Instant::now();
        let mut g = self.s.ctl.lock().unwrap();
        loop {
            if self.s.stopped() {
                return Got::Stop;
            }
            if g.turn != self.turn {
                self.turn = g.turn;
                return Got::Moved;
            }
            if g.redo {
                drop(g);
                self.redo();
                g = self.s.ctl.lock().unwrap();
                continue;
            }
            if let Some(k) = g.video.pop_front() {
                g.bytes -= k.size;
                self.s.wake.notify_all();
                return Got::Packet(k);
            }
            if let Some(r) = g.end {
                return Got::End(r);
            }
            let paused = g.paused;
            let going = {
                let mut a = self.s.sound();
                // 소리만 있거나 그림이 한참 뒤에 나오면 소리부터 낸다
                if !a.going() && if video { g.enough(true, true) } else { a.stored() > 0.1 } {
                    a.go(0.0);
                }
                a.going()
            };
            drop(self.s.wake.wait_timeout(g, Duration::from_millis(if video { 100 } else { 50 })).unwrap());
            let late = since.elapsed() > Duration::from_millis(500);
            if paused {
                self.tell(State::Paused);
            } else if going && (!video || late) && self.moving() {
                self.follow();
            } else if late {
                self.starve(video);
            }
            g = self.s.ctl.lock().unwrap();
        }
    }
    fn state(&self, paused: bool) -> State {
        match (paused, self.s.sound().starved()) {
            (true, _) => State::Paused,
            (_, true) => State::Buffering,
            _ => State::Playing,
        }
    }
    /// 늦는다고 알린다. 네트워크에서 받아 둔 것이 바닥났으면 조금 모일 때까지 시계를 세운다 — 오는 대로 틀면 자꾸 끊긴다
    fn starve(&mut self, video: bool) {
        {
            let g = self.s.ctl.lock().unwrap();
            let mut a = self.s.sound();
            if g.net && g.end.is_none() && !g.paused && a.going() && !g.enough(video, a.device) && g.ahead(a.now(), video, a.device).1 < 0.5 {
                a.starve(true);
            }
        }
        self.tell(State::Buffering);
    }
    /// 시계가 가고 있나(0.5초 넘게 서 있으면 아니다)
    fn moving(&mut self) -> bool {
        let (p, starved) = {
            let a = self.s.sound();
            (a.now(), a.starved())
        };
        if starved {
            return false;
        }
        if p != self.clock.0 {
            self.clock = (p, Instant::now());
        }
        self.clock.1.elapsed() < Duration::from_millis(500)
    }
    fn follow(&mut self) {
        let p = self.s.sound().now();
        self.tell(State::Playing);
        self.position(p);
    }
    /// 시계가 `pts` 에 올 때까지. 멈춘 동안은 시계도 멈춘다. false = 옮기거나 그만두라
    fn wait_until(&mut self, pts: f64, most: Duration) -> bool {
        let mut left_most = most;
        let mut g = self.s.ctl.lock().unwrap();
        loop {
            if self.s.stopped() || g.turn != self.turn {
                return false;
            }
            if g.redo {
                drop(g);
                self.redo();
                g = self.s.ctl.lock().unwrap();
                continue;
            }
            let paused = g.paused;
            let now = Instant::now();
            if paused || self.told == Some(State::Paused) {
                drop(g);
                self.tell(self.state(paused));
                g = self.s.ctl.lock().unwrap();
                if g.paused && !g.redo && g.turn == self.turn && !self.s.stopped() {
                    g = self.s.wake.wait(g).unwrap();
                }
                self.clock.1 = Instant::now();
                continue;
            }
            let left = {
                let a = self.s.sound();
                Duration::from_secs_f64(((pts - a.now()) / a.pace()).clamp(0.0, 0.1)).min(left_most)
            };
            if left.is_zero() {
                return true;
            }
            if !self.moving() {
                drop(g);
                self.starve(true); // 소리가 늦어 시계가 서 있다
                g = self.s.ctl.lock().unwrap();
            }
            g = self.s.wake.wait_timeout(g, left).unwrap().0;
            left_most = left_most.saturating_sub(now.elapsed());
        }
    }
}

fn show(s: &Shared, sink: &EventSink, d: &Decoder, live: bool, video: bool, audio: bool) -> Result<(), PlayError> {
    let mut me = Show { s, sink, told: None, turn: 0, last: -1.0, clock: (-1.0, Instant::now()), at: 0.0, video: (0, 0), shown: (0, 0), quarter: 0, info: None, room: vec![] };
    let (mut pts, mut shown, mut first) = (0.0, Instant::now(), true);
    let (mut from, mut asked) = (0.0, Instant::now());
    loop {
        let end = match me.next(video) {
            Got::Stop => return Ok(()),
            Got::Moved => {
                let kept;
                (from, kept) = {
                    let g = s.ctl.lock().unwrap();
                    (g.from, g.kept)
                };
                if video && !kept {
                    d.flush(false);
                }
                (first, pts, me.last, asked) = (true, from.max(0.0), -1.0, Instant::now());
                continue;
            }
            Got::Packet(k) => {
                d.send(false, Some(&k));
                None
            }
            Got::End(r) => {
                if video {
                    d.send(false, None);
                }
                Some(r)
            }
        };
        // 옮긴 자리가 마지막 그림 뒤면 마지막 것이라도 보인다
        let mut spare = None;
        let mut moved = false;
        while video {
            let mut t = 0.0;
            if unsafe { lpff_picture(d.0, &mut t) } == 0 {
                break;
            }
            pts = if t >= 0.0 { t } else { pts + 0.04 };
            s.ctl.lock().unwrap().front = pts;
            if pts < from - 0.001 && !live {
                if end.is_some() && first {
                    spare = take(d, &mut me.room)?.map(|p| (pts, p));
                }
                if s.stopped() || s.ctl.lock().unwrap().turn != me.turn {
                    moved = true;
                    break;
                }
                if asked.elapsed() > Duration::from_millis(500) && !s.ctl.lock().unwrap().paused {
                    me.tell(State::Buffering);
                }
                continue;
            }
            // 밀렸으면 보이지 않고 따라간다. 그래도 가끔은 보인다
            let (late, going) = {
                let a = s.sound();
                (a.now() - pts, a.going())
            };
            let behind = if live { s.ctl.lock().unwrap().video.len() > 10 } else { audio && late > 0.08 };
            if !first && behind && shown.elapsed() < Duration::from_millis(400) {
                continue;
            }
            let Some(picture) = take(d, &mut me.room)? else { continue };
            // 첫 그림부터 시계가 간다. 멈춘 채로 옮겼어도 그림은 바뀐다. 실시간의 소리는 조금 모아서 낸다
            if !going && (!(live && audio) || s.sound().stored() > 0.1) {
                s.sound().go(pts);
            }
            if !first {
                if !audio && late > 0.3 {
                    s.sound().set(pts); // 느린 네트워크 — 몰아서 빨리 감지 않는다
                }
                // 실시간은 온 대로 보인다. 소리가 있으면 조금은 맞춘다
                let most = if !live { Duration::MAX } else { Duration::from_millis(if audio && going { 400 } else { 0 }) };
                if !me.wait_until(pts, most) {
                    moved = true;
                    break;
                }
            }
            put(&mut me, pts, picture);
            (first, shown) = (false, Instant::now());
        }
        if let (Some((at, p)), true) = (spare, first) {
            s.sound().go(at.max(from));
            put(&mut me, at, p);
        }
        let Some(r) = end.filter(|_| !moved) else { continue };
        if r < 0 {
            return Err(error(r));
        }
        // 그림은 끝났다. 소리가 남았으면 마저 듣는다
        s.sound().go(pts);
        while audio {
            let (done, at) = {
                let a = s.sound();
                (a.heard_all(), a.now())
            };
            if done || !me.wait_until(at + 0.1, Duration::from_millis(100)) {
                break;
            }
            me.follow();
        }
        if s.ctl.lock().unwrap().turn == me.turn && !s.stopped() {
            me.tell(State::Ended);
        }
        // 마지막 그림을 남기고 다음 명령을 기다린다
        let mut g = s.ctl.lock().unwrap();
        while g.turn == me.turn && !s.stopped() {
            if g.redo {
                drop(g);
                me.redo();
                g = s.ctl.lock().unwrap();
                continue;
            }
            g = s.wake.wait(g).unwrap();
        }
    }
}

fn put(me: &mut Show, pts: f64, (f, hardware): (VideoFrame, Option<String>)) {
    let info = VideoInfo { width: f.shown.0, height: f.shown.1, hardware };
    (me.at, me.video, me.shown, me.quarter) = (pts, (f.width, f.height), f.shown, f.turn);
    me.dress(pts);
    let paused;
    {
        let mut g = me.s.ctl.lock().unwrap();
        if g.turn != me.turn {
            return; // 옮기는 중에 앞의 그림이 끼어들지 않게
        }
        paused = g.paused;
        if let Some(old) = g.frame.replace(Arc::new(f)).and_then(Arc::into_inner) {
            me.room = old.data;
        }
    }
    me.tell(me.state(paused));
    if me.info.as_ref() != Some(&info) {
        me.info = Some(info.clone());
        (me.sink)(Event::Video(info));
    }
    me.s.redraw();
    me.position(pts);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_conforms() {
        let dir = std::env::temp_dir().join(format!("lp-ff-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join(odd_name(".y4m"));
        std::fs::write(&clip, y4m(64, 36, 75)).unwrap();
        testkit::conformance(|s| Box::new(FfmpegEngine::new(s, None).unwrap()), &Media::file(&clip), &Media::file(dir.join("없는.mp4")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 20ms 마다 가져가고 60ms 뒤에 들리는 장치. 들린 순간과 크기를 적는다
    #[derive(Clone, Default)]
    struct Speaker(Arc<Mutex<Vec<(Instant, f32)>>>, Arc<Mutex<Vec<String>>>);
    struct Playing(Arc<AtomicI32>, Speaker);
    impl AudioStream for Playing {}
    impl Drop for Playing {
        fn drop(&mut self) {
            // 진짜 장치처럼 건넸어도 아직 들리지 않은 것은 버린다
            let mut g = self.1.0.lock().unwrap();
            self.0.store(1, Ordering::SeqCst);
            let now = Instant::now();
            g.retain(|x| x.0 <= now);
        }
    }
    impl AudioOutput for Speaker {
        fn devices(&self) -> Vec<AudioDevice> {
            vec![AudioDevice::new("b", "헤드폰")]
        }
        fn open(&self, device: &str, source: &mut dyn FnMut(AudioFormat) -> AudioFill) -> Result<Box<dyn AudioStream>, PlayError> {
            self.1.lock().unwrap().push(device.into());
            let (mut fill, log, off) = (source(AudioFormat { rate: 48000, channels: 2 }), self.0.clone(), Arc::new(AtomicI32::new(0)));
            let off2 = off.clone();
            std::thread::spawn(move || {
                let (mut next, mut buf) = (Instant::now(), [0.0; 1920]);
                while off2.load(Ordering::SeqCst) == 0 {
                    let delay = next + Duration::from_millis(60) - Instant::now();
                    fill(&mut buf, delay);
                    let mut g = log.lock().unwrap();
                    if off2.load(Ordering::SeqCst) != 0 {
                        break;
                    }
                    for (i, c) in buf.chunks(96).enumerate() {
                        let loud = c.iter().fold(0f32, |m, s| m.max(s.abs()));
                        g.push((next + Duration::from_millis(60 + i as u64), loud));
                    }
                    drop(g);
                    next += Duration::from_millis(20);
                    std::thread::sleep(next.saturating_duration_since(Instant::now()));
                }
            });
            Ok(Box::new(Playing(off, self.clone())))
        }
    }

    fn make(path: &std::path::Path, args: &str) {
        let r = std::process::Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args.split_whitespace()).arg(path).status();
        assert!(r.expect("ffmpeg 명령이 없음").success());
    }
    type Seen<T> = Arc<Mutex<Vec<(Instant, T)>>>;
    struct Stage {
        e: FfmpegEngine,
        speaker: Speaker,
        lights: Seen<bool>,
        events: Seen<Event>,
    }
    impl Stage {
        fn new() -> Self {
            let (speaker, lights, events) = (Speaker::default(), Seen::default(), Seen::default());
            let ev = events.clone();
            let mut e = FfmpegEngine::new(Arc::new(move |x| ev.lock().unwrap().push((Instant::now(), x))), Some(Arc::new(speaker.clone()))).unwrap();
            let Some(VideoOutput::Frames(f)) = e.take_video() else { panic!() };
            let (f2, l) = (f.clone(), lights.clone());
            f.on_redraw(Arc::new(move || {
                if let Some(v) = f2.current() {
                    l.lock().unwrap().push((Instant::now(), v.data[0] > 128));
                }
            }));
            Self { e, speaker, lights, events }
        }
        fn wait(&self, what: &str, f: impl Fn(&Event) -> bool) {
            let end = Instant::now() + Duration::from_secs(8);
            while Instant::now() < end {
                if self.events.lock().unwrap().iter().any(|(_, e)| f(e)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("'{what}' 이 오지 않음: {:?}", self.events.lock().unwrap());
        }
        fn clear(&self) {
            self.events.lock().unwrap().clear();
            self.lights.lock().unwrap().clear();
            self.speaker.0.lock().unwrap().clear();
        }
        /// 조용하다가 소리가 난 순간들
        fn beeps(&self) -> Vec<Instant> {
            let g = self.speaker.0.lock().unwrap();
            let mut quiet = 0;
            g.iter().filter(|(_, v)| { let on = *v > 0.05 && quiet > 100; quiet = if *v > 0.05 { 0 } else { quiet + 1 }; on }).map(|x| x.0).collect()
        }
        fn flashes(&self) -> Vec<Instant> {
            let g = self.lights.lock().unwrap();
            g.windows(2).filter(|w| w[1].1 && !w[0].1).map(|w| w[1].0).collect()
        }
        fn in_step(&self, at_least: usize) {
            let (a, b) = (self.flashes(), self.beeps());
            assert!(a.len() >= at_least && b.len() >= at_least, "번쩍임 {} 번, 소리 {} 번", a.len(), b.len());
            for f in a {
                let d = b.iter().map(|b| if *b > f { *b - f } else { f - *b }).min().unwrap();
                assert!(d < Duration::from_millis(60), "소리와 그림이 {d:?} 어긋남");
            }
        }
    }

    /// 번쩍이며 소리가 나는 5초짜리. 폴더와 파일
    fn blinking(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("lp-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 1초마다 0.1초 동안 하얘지며 소리가 난다. 온전한 그림은 맨 앞 하나뿐
        let clip = dir.join("av.mkv");
        const LIGHT: &str = "geq=lum='if(lt(mod(T+0.001,1),0.1)*gte(T,0.5),235,16)':cb=128:cr=128";
        const SOUND: &str = "aevalsrc='if(lt(mod(t,1),0.1)*gte(t,0.5),0.5*sin(6283*t),0)':s=44100:d=5";
        make(&clip, &format!("-f lavfi -i color=s=64x36:r=25:d=5,{LIGHT} -f lavfi -i {SOUND} -c:v mpeg4 -g 250 -sc_threshold 1000000000 -bf 2 -c:a pcm_s16le"));
        (dir, clip)
    }

    /// 비월 주사는 순간마다 한 장씩 풀고, 색은 풀린 모양 그대로 내보낸다
    #[test]
    fn gives_pictures_as_they_are() {
        let dir = std::env::temp_dir().join(format!("lp-shapes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        const SRC: &str = "-f lavfi -i testsrc2=s=64x48:r=25:d=1";
        let planes = |file: &str, args: &str| {
            let clip = dir.join(file);
            make(&clip, args);
            let (tx, rx) = std::sync::mpsc::channel();
            let mut e = FfmpegEngine::new(Arc::new(move |v| drop(tx.send(v))), None).unwrap();
            let Some(VideoOutput::Frames(v)) = e.take_video() else { panic!() };
            let seen = Arc::new(Mutex::new(vec![]));
            v.on_redraw(Arc::new({
                let (v, seen) = (v.clone(), seen.clone());
                move || {
                    if let Some(f) = v.current() {
                        assert_eq!(f.data.len(), f.planes.iter().map(Plane::bytes).sum::<usize>());
                        let mut l: MutexGuard<Vec<(u64, Vec<(u32, u8, bool)>)>> = seen.lock().unwrap();
                        if l.last().is_none_or(|l| l.0 != f.serial) {
                            l.push((f.serial, f.planes.iter().map(|p| (p.width, p.channels, p.wide)).collect()));
                        }
                    }
                }
            }));
            e.open(&Media::file(&clip), 0.0).unwrap();
            while !matches!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), Event::State(State::Ended)) {}
            drop(e);
            let l = std::mem::take(&mut *seen.lock().unwrap());
            (l.len(), l[0].1.clone())
        };
        std::thread::scope(|t| {
            t.spawn(|| assert_eq!(planes("a.nut", &format!("{SRC} -c:v rawvideo -pix_fmt nv12")).1, [(64, 1, false), (32, 2, false)]));
            t.spawn(|| assert_eq!(planes("b.nut", &format!("{SRC} -c:v rawvideo -pix_fmt yuv422p10le")).1, [(64, 1, true), (32, 1, true), (32, 1, true)]));
            t.spawn(|| assert_eq!(planes("c.nut", &format!("{SRC} -c:v rawvideo -pix_fmt bgr0")).1, [(64, 4, false)]));
            t.spawn(|| assert_eq!(planes("d.nut", &format!("{SRC} -c:v rawvideo -pix_fmt gray")).1, [(64, 1, false)]));
            t.spawn(|| {
                let (n, p) = planes("e.mpg", &format!("{SRC} -vf setfield=tff -c:v mpeg2video -flags +ilme+ildct -pix_fmt yuv420p"));
                assert_eq!(p, [(64, 1, false), (32, 1, false), (32, 1, false)]);
                assert!((40..=50).contains(&n), "{n}장");
            });
        });
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sound_and_picture_keep_step() {
        let (dir, clip) = blinking("step");
        let mut s = Stage::new();
        s.e.open(&Media::file(&clip), 0.0).unwrap();
        s.wait("2.3초", |e| matches!(e, Event::Position(p) if *p > 2.3));
        s.in_step(2);

        // 멈춘 채로 옮기면 그림만 바뀌고 조용하다
        s.e.set_paused(true).unwrap();
        s.wait("멈춤", |e| *e == Event::State(State::Paused));
        std::thread::sleep(Duration::from_millis(100));
        s.clear();
        s.e.seek(1.04).unwrap();
        s.wait("1.04초", |e| matches!(e, Event::Position(p) if (1.03..1.09).contains(p)));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(s.lights.lock().unwrap().iter().map(|x| x.1).collect::<Vec<_>>(), [true], "바로 앞의 온전한 그림이 아니라 그 자리의 그림");
        assert!(s.speaker.0.lock().unwrap().iter().all(|x| x.1 == 0.0));
        s.e.set_paused(false).unwrap();
        s.clear();
        s.wait("2.3초", |e| matches!(e, Event::Position(p) if *p > 2.3));
        s.in_step(1);

        // 연달아 옮겨도 마지막 자리로 가고, 끝난 뒤에도 옮길 수 있다
        for t in [0.2, 4.0, 1.0, 3.5] {
            s.e.seek(t).unwrap();
        }
        s.clear();
        s.wait("끝", |e| *e == Event::State(State::Ended));
        s.in_step(1);
        s.clear();
        s.e.seek(3.5).unwrap();
        s.wait("다시 재생", |e| *e == Event::State(State::Playing));
        s.wait("다시 끝", |e| *e == Event::State(State::Ended));
        s.in_step(1);
        // 음소거
        s.e.set_volume(0.0).unwrap();
        s.clear();
        s.e.seek(3.5).unwrap();
        s.wait("끝", |e| *e == Event::State(State::Ended));
        assert!(s.beeps().is_empty());
        s.e.set_volume(1.0).unwrap();

        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 재생하는 중에 장치를 바꾸면 보던 자리에서 새 장치로 이어진다
    #[test]
    fn changes_the_device_in_place() {
        let dir = std::env::temp_dir().join(format!("lp-device-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("t.wav");
        make(&clip, "-f lavfi -i aevalsrc=0.5*sin(6283*t):s=48000:d=20");
        let to = |d: &str| EngineOptions { hardware: true, level_sound: false, match_loudness: false, audio_device: d.into(), subtitle: Default::default(), subtitle_by_app: false };
        let mut s = Stage::new();
        let opened = s.speaker.1.clone();
        let opened = || opened.lock().unwrap().clone();
        assert_eq!(s.e.audio_devices()[0].id, "b");
        s.e.configure(&to("")).unwrap();
        s.e.open(&Media::file(&clip), 5.0).unwrap();
        s.wait("재생", |e| matches!(e, Event::Position(p) if *p > 5.5));
        s.e.configure(&to("")).unwrap(); // 다른 설정만 바꾸면 끊지 않는다
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(opened(), [""]);
        s.clear();
        s.e.configure(&to("b")).unwrap();
        s.wait("이어서", |e| *e == Event::State(State::Playing));
        s.wait("그 자리", |e| matches!(e, Event::Position(p) if *p > 6.0));
        assert_eq!(opened(), ["", "b"]);
        assert!(!s.events.lock().unwrap().iter().any(|(_, e)| matches!(e, Event::Position(p) if !(5.4..7.5).contains(p))), "자리를 잃음");
        assert!(s.speaker.0.lock().unwrap().iter().any(|x| x.1 > 0.4), "새 장치에서 소리가 안 남");
        // 멈춘 것은 멈춘 채로 바뀐다
        s.e.set_paused(true).unwrap();
        s.wait("멈춤", |e| *e == Event::State(State::Paused));
        s.clear();
        s.e.configure(&to("")).unwrap();
        s.wait("멈춘 채로", |e| *e == Event::State(State::Paused));
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(opened(), ["", "b", ""]);
        assert!(!s.events.lock().unwrap().iter().any(|(_, e)| *e == Event::State(State::Playing)), "저절로 재생됨");
        // 튼 것이 없으면 다음에 열 때 쓴다
        s.e.stop().unwrap();
        s.wait("그만", |e| *e == Event::State(State::Idle));
        s.e.configure(&to("b")).unwrap();
        s.e.open(&Media::file(&clip), 0.0).unwrap();
        s.wait("다시", |e| *e == Event::State(State::Playing));
        assert_eq!(opened(), ["", "b", "", "b"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 그만두거나 다음 것을 열거나 앱을 꺼도 소리가 줄어든 뒤에 장치를 닫는다
    #[test]
    fn leaves_without_a_click() {
        let dir = std::env::temp_dir().join(format!("lp-leave-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("t.wav");
        make(&clip, "-f lavfi -i aevalsrc=0.5*sin(6283*t):s=48000:d=20");
        for what in ["그만두기", "다음 것", "멈춘 뒤 그만두기", "끄기"] {
            let mut s = Stage::new();
            s.e.open(&Media::file(&clip), 0.0).unwrap();
            s.wait("재생", |e| matches!(e, Event::Position(p) if *p > 0.5));
            let (log, asked) = (s.speaker.clone(), Instant::now());
            let gone = |took: Duration| {
                let g = log.0.lock().unwrap();
                let last: Vec<f32> = g.iter().rev().skip_while(|x| x.1 == 0.0).take(10).map(|x| x.1).collect();
                assert!(last[0] < 0.1 && last[9] > 0.4, "{what}: 뚝 끊김 {last:?}");
                assert!(took < Duration::from_millis(250), "{what}: {took:?} 걸림");
            };
            match what {
                "다음 것" => {
                    s.events.lock().unwrap().clear();
                    s.e.open(&Media::file(dir.join("없는.wav")), 0.0).unwrap();
                    s.wait("못 엶", |e| matches!(e, Event::Error(_)));
                    std::thread::sleep(Duration::from_millis(200));
                    gone(Duration::ZERO);
                    // 바로 이어서 열어도
                    s.e.open(&Media::file(&clip), 0.0).unwrap();
                    s.wait("다시 재생", |e| matches!(e, Event::Position(p) if *p > 0.5));
                    let (at, before) = (Instant::now(), log.0.lock().unwrap().len());
                    s.events.lock().unwrap().clear();
                    s.e.open(&Media::file(&clip), 3.0).unwrap();
                    s.wait("이어서 재생", |e| *e == Event::State(State::Playing));
                    assert!(at.elapsed() < Duration::from_millis(400), "다음 것이 늦음 {:?}", at.elapsed());
                    std::thread::sleep(Duration::from_millis(200));
                    let g = log.0.lock().unwrap();
                    let v: Vec<f32> = g[before - 100..].iter().map(|x| x.1).collect();
                    let quiet = v.iter().position(|x| *x == 0.0).expect("사이에 조용한 때가 없음");
                    assert!(v[quiet - 1] < 0.1 && v[quiet - 5] > 0.1, "이어 열 때 뚝 끊김 {:?}", &v[quiet - 10..quiet]);
                    continue;
                }
                "끄기" => {
                    let Stage { e, .. } = s;
                    drop(e);
                    gone(asked.elapsed());
                    continue;
                }
                "멈춘 뒤 그만두기" => {
                    s.e.set_paused(true).unwrap();
                    std::thread::sleep(Duration::from_millis(200));
                }
                _ => {}
            }
            s.e.stop().unwrap();
            s.wait("그만", |e| *e == Event::State(State::Idle));
            std::thread::sleep(Duration::from_millis(200));
            gone(Duration::ZERO);
            assert_eq!(log.0.lock().unwrap().last().map(|x| x.0.elapsed() > Duration::from_millis(50)), Some(true), "{what}: 장치를 닫지 않음");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 소리를 고르게 해도 그림과 맞고, 재생 중에 켜고 끄거나 소리가 비는 곳이 있어도 그렇다
    #[test]
    fn levels_sound_in_step() {
        let on = |level_sound| EngineOptions { hardware: false, level_sound, match_loudness: false, audio_device: String::new(), subtitle: Default::default(), subtitle_by_app: false };
        let (dir, clip) = blinking("level");
        let holes = dir.join("holes.mkv"); // 1.5~3.5초에는 소리 조각이 아예 없다
        make(&holes, &format!("-i {} -c:v copy -af aselect=not(between(t\\,1.5\\,3.5)) -c:a pcm_s16le", clip.display()));
        // 3초씩 작게·크게
        let uneven = dir.join("uneven.wav");
        make(&uneven, "-f lavfi -i aevalsrc=if(lt(mod(t\\,6)\\,3)\\,0.02\\,0.9)*sin(2764*t):s=44100:d=9");
        std::thread::scope(|t| {
            t.spawn(|| {
                let mut s = Stage::new();
                s.e.configure(&on(true)).unwrap();
                s.e.open(&Media::file(&clip), 0.0).unwrap();
                s.wait("2.3초", |e| matches!(e, Event::Position(p) if *p > 2.3));
                s.in_step(2);
                s.clear();
                s.e.seek(3.5).unwrap();
                s.wait("끝", |e| *e == Event::State(State::Ended));
                s.in_step(1);
            });
            t.spawn(|| {
                let mut s = Stage::new();
                s.e.open(&Media::file(&clip), 0.0).unwrap();
                for (to, level) in [(0.7, true), (1.7, false), (2.7, true)] {
                    s.wait("켜고 끌 때", |e| matches!(e, Event::Position(p) if *p > to));
                    s.e.configure(&on(level)).unwrap();
                }
                s.wait("끝", |e| *e == Event::State(State::Ended));
                s.in_step(4);
                assert_eq!(s.beeps().len(), 4, "소리가 빠지거나 겹침");
            });
            t.spawn(|| {
                let mut s = Stage::new();
                s.e.configure(&on(true)).unwrap();
                s.e.open(&Media::file(&holes), 0.0).unwrap();
                s.wait("끝", |e| *e == Event::State(State::Ended));
                let (f, b) = (s.flashes(), s.beeps());
                assert_eq!((f.len(), b.len()), (4, 2));
                for b in b {
                    let d = f.iter().map(|f| if *f > b { *f - b } else { b - *f }).min().unwrap();
                    assert!(d < Duration::from_millis(60), "소리가 비는 곳 뒤로 {d:?} 어긋남");
                }
            });
            // 느리게 오는 것: 소리가 비는 곳에 닿으면 붙들고 있던 소리부터 낸다
            #[cfg(unix)]
            t.spawn(|| {
                let pipe = dir.join("slow");
                assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
                let mut from = std::process::Command::new("ffmpeg").args(["-v", "error", "-y", "-re", "-i"]).arg(&holes).args(["-c", "copy", "-max_interleave_delta", "50000", "-flush_packets", "1", "-cluster_time_limit", "100", "-f", "matroska"]).arg(&pipe).spawn().unwrap();
                let mut s = Stage::new();
                s.e.configure(&on(true)).unwrap();
                s.e.open(&Media::file(&pipe), 0.0).unwrap();
                s.wait("3.5초", |e| matches!(e, Event::Position(p) if *p > 3.5));
                s.wait("끝", |e| *e == Event::State(State::Ended));
                assert!(from.wait().unwrap().success());
                assert_eq!(s.beeps().len(), 2, "비는 곳 앞의 소리를 잃음");
            });
            for level in [false, true] {
                let (uneven, on) = (&uneven, &on);
                t.spawn(move || {
                    let mut s = Stage::new();
                    s.e.configure(&on(level)).unwrap();
                    s.e.set_speed(2.0).unwrap();
                    s.e.open(&Media::file(uneven), 0.0).unwrap();
                    s.wait("끝", |e| *e == Event::State(State::Ended));
                    let g = s.speaker.0.lock().unwrap();
                    let first = g.iter().position(|x| x.1 > 0.01).unwrap();
                    let mid = |a: usize| { let mut v: Vec<f32> = g[first + a..first + a + 400].iter().map(|x| x.1).collect(); v.sort_by(f32::total_cmp); v[200] };
                    let [quiet, loud, again] = [mid(300), mid(2000), mid(3700)]; // 소리의 0.6초, 4초, 7.4초
                    let ratio = loud / quiet.min(again);
                    assert!(if level { ratio < 6.0 } else { ratio > 30.0 }, "고르기 {level}: 작은 {quiet}, 큰 {loud}, 다시 작은 {again}");
                });
            }
        });
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 채널 수와 형식이 달라도 들리는 크기대로 잰다
    #[test]
    fn measures_loudness() {
        let dir = std::env::temp_dir().join(format!("lp-ff-meter-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tone = "-f lavfi -i aevalsrc=0.1*sin(6283.2*t):s=48000:d=5";
        for (name, how) in [("모노.wav", ""), ("둘.m4a", "-af pan=stereo|c0=c0|c1=c0 -c:a aac"), ("앞.flac", "-af pan=5.1|FL=c0|FR=c0")] {
            let f = dir.join(name);
            make(&f, &format!("{tone} {how}"));
            let l = measure(&Media::file(&f), &AtomicI32::new(0)).unwrap();
            assert!((l.lufs + 20.0).abs() < 0.6 && (l.peak + 20.0).abs() < 0.6, "{name}: {l:?}");
            assert_eq!(measure(&Media::file(&f), &AtomicI32::new(1)), None);
        }
        let mute = dir.join("소리 없음.mkv");
        make(&mute, "-f lavfi -i color=red:s=64x64:d=1 -c:v mpeg4");
        for f in [mute, dir.join("없는.mkv")] {
            assert_eq!(measure(&Media::file(&f), &AtomicI32::new(0)), None);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 재생하면서 잰 것이 미리 통째로 잰 것과 같다. 크기를 맞출 때 서버의 것만 잰다
    #[test]
    fn hears_what_it_plays() {
        let dir = std::env::temp_dir().join(format!("lp-ff-hear-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 1초마다 크기와 높이가 달라지고, 뒤에는 조용한 데가 있다
        let f = dir.join("a.mka");
        make(&f, "-f lavfi -i aevalsrc='(0.05+0.1*mod(floor(t),4))*lt(t,6)*sin(6283*t*(1+mod(floor(t),3)))':s=44100:d=7 -c:a flac");
        let whole = measure(&Media::file(&f), &AtomicI32::new(0)).unwrap();
        let body: &'static [u8] = std::fs::read(&f).unwrap().leak();
        let web = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let far = Media::parse(&format!("http://{}/a.mka", web.local_addr().unwrap())).unwrap();
        std::thread::spawn(move || {
            for mut c in web.incoming().flatten() {
                std::thread::spawn(move || {
                    use std::io::{Read, Write};
                    let _ = c.read(&mut [0; 4096]);
                    let _ = c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes());
                    let _ = c.write_all(body);
                });
            }
        });
        let on = |match_loudness, level_sound| EngineOptions { hardware: false, level_sound, match_loudness, audio_device: String::new(), subtitle: Default::default(), subtitle_by_app: false };
        let near = Media::file(&f);
        let cases = [(&far, on(true, false), true), (&far, on(false, false), false), (&far, on(true, true), false), (&near, on(true, false), false)];
        std::thread::scope(|t| {
            for (m, o, hears) in cases {
                t.spawn(move || {
                    let mut s = Stage::new();
                    s.e.configure(&o).unwrap();
                    s.e.open(m, 0.0).unwrap();
                    s.wait("끝", |e| *e == Event::State(State::Ended));
                    let mut heard = Heard::default();
                    for (_, e) in s.events.lock().unwrap().iter() {
                        if let Event::Heard { at, lufs, peak } = e {
                            heard.add(*at, *lufs, *peak);
                        }
                    }
                    let Some(l) = heard.loudness(3.0) else { return assert!(!hears, "재지 않음") };
                    assert!(hears && heard.seconds() > 6.0, "{} {o:?}", heard.seconds());
                    assert!((l.lufs - whole.lufs).abs() < 0.5 && (l.peak - whole.peak).abs() < 0.5, "재생하며 {l:?}, 통째로 {whole:?}");
                });
            }
        });
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 서버의 것은 1분까지 받아 두고, 바닥나면 조금 모은 뒤에 잇는다
    #[test]
    fn stores_and_refills() {
        use std::io::{Read, Write};
        let dir = std::env::temp_dir().join(format!("lp-ff-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 압축하지 않은 소리가 대부분이라 바이트가 시간에 비례한다
        let f = dir.join("a.mkv");
        make(&f, "-f lavfi -i color=red:s=64x64:r=25:d=100 -f lavfi -i sine=d=100:r=48000 -c:v mpeg4 -g 25 -c:a pcm_s16le");
        let body: &'static [u8] = std::fs::read(&f).unwrap().leak();
        let second = body.len() / 100;
        // 처음 4초를 바로 주고 6초를 쉰 뒤 두 배 빠르기로 준다. 언제부터 다시 주었는지 알린다
        let serve = move |slow: bool| {
            let web = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let far = Media::parse(&format!("http://{}/a.mkv", web.local_addr().unwrap())).unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut c = web.accept().unwrap().0;
                let _ = c.read(&mut [0; 4096]);
                let _ = c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes());
                if !slow {
                    let _ = c.write_all(body);
                    return;
                }
                let _ = c.write_all(&body[..4 * second]);
                std::thread::sleep(Duration::from_secs(6));
                let _ = tx.send(Instant::now());
                for part in body[4 * second..].chunks(second / 5) {
                    if c.write_all(part).is_err() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
            (far, rx)
        };
        std::thread::scope(|t| {
            t.spawn(|| {
                let mut s = Stage::new();
                s.e.open(&serve(false).0, 0.0).unwrap();
                s.wait("1초", |e| matches!(e, Event::Position(p) if *p > 1.0));
                let most = s.events.lock().unwrap().iter().filter_map(|(_, e)| if let Event::Buffered(b) = e { Some(*b) } else { None }).fold(0.0, f64::max);
                assert!((58.0..66.0).contains(&most), "{most}초까지 받음");
            });
            t.spawn(|| {
                let mut s = Stage::new();
                let (far, rx) = serve(true);
                s.e.open(&far, 0.0).unwrap();
                s.wait("시작", |e| *e == Event::State(State::Playing));
                s.wait("바닥", |e| *e == Event::State(State::Buffering));
                let again = rx.recv().unwrap();
                s.clear();
                s.wait("이어서", |e| *e == Event::State(State::Playing));
                let took = again.elapsed().as_secs_f64();
                assert!((1.0..3.0).contains(&took), "다시 받은 지 {took}초 뒤에 이어짐");
                s.wait("그 뒤로", |e| matches!(e, Event::Position(p) if *p > 7.0));
                assert!(!s.events.lock().unwrap().iter().any(|(_, e)| *e == Event::State(State::Buffering)), "또 끊김");
            });
        });
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn keeps_step_at_other_speeds() {
        let (dir, clip) = blinking("fast");
        let mut s = Stage::new();
        s.e.set_speed(2.0).unwrap();
        s.e.open(&Media::file(&clip), 0.0).unwrap();
        s.wait("시작", |e| *e == Event::State(State::Playing));
        let t = Instant::now();
        s.wait("2.3초", |e| matches!(e, Event::Position(p) if *p > 2.3));
        assert!((0.9..1.4).contains(&t.elapsed().as_secs_f64()), "2배속인데 {:?}", t.elapsed());
        s.in_step(2);
        // 재생 중에 바꾸면 바로 바뀐다(누르고 있기)
        s.e.set_speed(0.5).unwrap();
        s.clear();
        let t = Instant::now();
        s.wait("3.3초", |e| matches!(e, Event::Position(p) if *p > 3.3));
        assert!((1.4..2.2).contains(&t.elapsed().as_secs_f64()), "0.5배속인데 {:?}", t.elapsed());
        s.in_step(1);
        // 소리를 0.3초 늦추면 번쩍인 뒤 0.3초에 난다
        s.e.set_speed(1.0).unwrap();
        s.e.set_delay(TrackKind::Audio, 0.3).unwrap();
        s.e.seek(1.5).unwrap();
        s.clear();
        s.wait("2.8초", |e| matches!(e, Event::Position(p) if *p > 2.8));
        let late = s.beeps()[0] - s.flashes()[0];
        assert!((240..360).contains(&late.as_millis()), "{late:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn picks_tracks_and_subtitles() {
        let dir = std::env::temp_dir().join(format!("lp-tr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let srt = |name: &str, who: &str| std::fs::write(dir.join(name), format!("1\n00:00:00,500 --> 00:00:01,500\n{who} 하나\n\n2\n00:00:02,000 --> 00:00:04,000\n{who} 둘\n")).unwrap();
        srt("k.srt", "한");
        srt("e.srt", "영");
        srt("밖.srt", "밖");
        let (clip, d) = (dir.join("t.mkv"), dir.display());
        // 소리: 첫째는 조용하고 둘째는 삐. 자막: 영어가 앞이지만 한국어를 권한다
        make(&clip, &format!("-f lavfi -i color=s=320x180:r=25:d=5 -f lavfi -i anullsrc=d=5 -f lavfi -i sine=1000:d=5 -i {d}/e.srt -i {d}/k.srt -map 0 -map 1 -map 2 -map 3 -map 4 -c:v mpeg4 -c:a pcm_s16le -c:s srt -metadata:s:s:0 language=eng -metadata:s:s:1 language=kor -metadata:s:s:1 title=한글 -metadata TITLE=제목하나 -disposition:s:0 0 -disposition:s:1 default"));
        let mut s = Stage::new();
        let screen = |s: &Stage| Frames(s.e.s.clone()).viewport(640, 360);
        let shown = |s: &Stage| Frames(s.e.s.clone()).overlay().is_some();
        screen(&s);
        s.e.open(&Media::file(&clip), 0.0).unwrap();
        s.wait("한 하나", |e| *e == Event::Subtitle("한 하나".into()));
        assert!(shown(&s));
        let list = s.events.lock().unwrap().iter().find_map(|(_, e)| if let Event::Tracks(t) = e { Some(t.clone()) } else { None }).unwrap();
        let of = |k, i: usize| list.iter().filter(|t| t.kind == k).nth(i).unwrap().clone();
        let (a2, en, ko) = (of(TrackKind::Audio, 1), of(TrackKind::Subtitle, 0), of(TrackKind::Subtitle, 1));
        assert!(of(TrackKind::Audio, 0).selected && !a2.selected && !en.selected && ko.selected && ko.title.as_deref() == Some("한글") && en.language.as_deref() == Some("eng"), "{list:?}");
        assert!(s.speaker.0.lock().unwrap().iter().all(|x| x.1 == 0.0));
        let d = s.e.details().unwrap();
        let (v, a) = (&d.tracks[0], &d.tracks[2]);
        assert_eq!((d.format.as_deref(), d.bytes, d.tracks.len()), (Some("matroska,webm"), Some(std::fs::metadata(&clip).unwrap().len()), 3));
        assert!(d.tags["title"] == "제목하나" && d.bitrate.is_some(), "{d:?}");
        assert_eq!((v.kind, v.codec.as_deref(), v.width, v.height, v.fps, v.depth, &v.hdr), (TrackKind::Video, Some("mpeg4"), Some(320), Some(180), Some(25.0), Some(8), &None));
        assert_eq!((a.id, a.codec.as_deref(), a.rate, a.channels.as_deref()), (a2.id, Some("pcm_s16le"), Some(44100), Some("mono")));

        // 멈춘 채로 바꿔도 바로 보인다
        s.e.set_paused(true).unwrap();
        s.wait("멈춤", |e| *e == Event::State(State::Paused));
        s.e.select_track(TrackKind::Subtitle, Some(en.id)).unwrap();
        s.wait("영 하나", |e| *e == Event::Subtitle("영 하나".into()));
        s.e.add_subtitle(&Media::file(dir.join("밖.srt")), true).unwrap();
        s.wait("밖 하나", |e| *e == Event::Subtitle("밖 하나".into()));
        s.clear();
        s.e.select_track(TrackKind::Subtitle, None).unwrap();
        s.wait("끔", |e| *e == Event::Subtitle("".into()));
        assert!(!shown(&s));
        // 탐색: 그 자리의 자막. 되돌아가도 두 번 나오지 않는다
        s.e.select_track(TrackKind::Subtitle, Some(ko.id)).unwrap();
        s.e.seek(2.5).unwrap();
        s.wait("한 둘", |e| *e == Event::Subtitle("한 둘".into()));
        s.clear();
        s.e.seek(1.0).unwrap();
        s.wait("한 하나", |e| *e == Event::Subtitle("한 하나".into()));
        s.e.set_delay(TrackKind::Subtitle, 1.0).unwrap();
        s.wait("늦춤", |e| *e == Event::Subtitle("".into()));
        s.e.set_delay(TrackKind::Subtitle, 0.0).unwrap();

        // 소리 트랙: 멈춘 채로, 그 자리에서, 자막은 그대로
        s.clear();
        s.e.select_track(TrackKind::Audio, Some(a2.id)).unwrap();
        s.wait("바뀐 소리", |e| matches!(e, Event::Tracks(t) if t.iter().any(|t| t.id == a2.id && t.selected) && t.iter().any(|t| t.id == ko.id && t.selected) && t.len() == 6));
        s.wait("그 자리", |e| matches!(e, Event::Position(p) if (0.95..1.1).contains(p)));
        std::thread::sleep(Duration::from_millis(200));
        assert!(s.speaker.0.lock().unwrap().iter().all(|x| x.1 == 0.0), "멈췄는데 소리가 남");
        s.e.set_paused(false).unwrap();
        s.clear();
        s.wait("1.6초", |e| matches!(e, Event::Position(p) if *p > 1.6));
        assert!(!s.beeps().is_empty() || s.speaker.0.lock().unwrap().iter().any(|x| x.1 > 0.05));
        s.e.select_track(TrackKind::Audio, None).unwrap();
        s.clear();
        s.wait("2.5초", |e| matches!(e, Event::Position(p) if *p > 2.5));
        s.e.stop().unwrap();
        s.wait("그만", |e| *e == Event::State(State::Idle));
        assert!(!shown(&s));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn seeks_on_a_server_without_ranges() {
        let (dir, clip) = blinking("web");
        let mut s = Stage::new();
        // 뒤로도 앞으로도 가고, 멈춘 것은 멈춘 채다
        let web = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a.mkv", web.local_addr().unwrap());
        let body = std::fs::read(&clip).unwrap();
        std::thread::spawn(move || {
            for c in web.incoming() {
                let (mut c, body) = (c.unwrap(), body.clone());
                std::thread::spawn(move || {
                    use std::io::{Read, Write};
                    let _ = c.read(&mut [0; 4096]);
                    let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    for b in body.chunks(20000) {
                        if c.write_all(b).is_err() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                });
            }
        });
        s.e.open(&Media::parse(&url).unwrap(), 0.0).unwrap();
        s.wait("1.5초", |e| matches!(e, Event::Position(p) if *p > 1.5));
        s.e.set_paused(true).unwrap();
        s.clear();
        s.e.seek(1.04).unwrap();
        s.wait("뒤로", |e| matches!(e, Event::Position(p) if (1.03..1.09).contains(p)));
        s.e.seek(3.04).unwrap();
        s.wait("앞으로", |e| matches!(e, Event::Position(p) if (3.03..3.09).contains(p)));
        std::thread::sleep(Duration::from_millis(200));
        assert!(!s.events.lock().unwrap().iter().any(|(_, e)| matches!(e, Event::State(State::Playing | State::Opening | State::Idle) | Event::Error(_))), "{:?}", s.events.lock().unwrap());
        s.e.seek(0.9).unwrap();
        s.e.set_paused(false).unwrap();
        s.clear();
        s.wait("2.3초", |e| matches!(e, Event::Position(p) if *p > 2.3));
        s.in_step(2);

        // 다음 온전한 그림까지 화면이 비지 않는다
        s.e.seek(3.5).unwrap();
        s.clear();
        s.wait("끝", |e| *e == Event::State(State::Ended));
        s.in_step(1);
        assert!(s.lights.lock().unwrap().len() > 25, "그림 {} 장", s.lights.lock().unwrap().len());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sound_and_picture_of_different_lengths() {
        let dir = std::env::temp_dir().join(format!("lp-len-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Stage::new();
        // 소리만 있는 것, 소리가 더 긴 것, 소리가 더 짧은 것
        make(&dir.join("a.flac"), "-f lavfi -i sine=1000:d=1.5");
        make(&dir.join("long.mkv"), "-f lavfi -i color=s=64x36:r=25:d=0.5 -f lavfi -i sine=1000:d=1.5 -c:v mpeg4 -c:a pcm_s16le");
        make(&dir.join("short.mkv"), "-f lavfi -i color=s=64x36:r=25:d=1.5 -f lavfi -i sine=1000:d=0.5 -c:v mpeg4 -c:a pcm_s16le");
        for (name, heard) in [("a.flac", 1.5), ("long.mkv", 1.5), ("short.mkv", 0.5)] {
            s.clear();
            let t = Instant::now();
            s.e.open(&Media::file(dir.join(name)), 0.0).unwrap();
            s.wait("끝", |e| *e == Event::State(State::Ended));
            assert!((1.3..2.2).contains(&t.elapsed().as_secs_f64()), "{name}: {:?} 만에 끝남", t.elapsed());
            let loud = s.speaker.0.lock().unwrap().iter().filter(|x| x.1 > 0.05).count() as f64 / 1000.0;
            assert!((loud - heard).abs() < 0.1, "{name}: 소리가 {loud} 초");
            assert!(s.events.lock().unwrap().iter().any(|(_, e)| matches!(e, Event::Position(p) if *p > 1.2)), "{name}: 위치가 멎음");
            assert!(!s.events.lock().unwrap().iter().any(|(_, e)| *e == Event::State(State::Buffering)), "{name}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn y4m(w: usize, h: usize, frames: usize) -> Vec<u8> {
        let mut b = format!("YUV4MPEG2 W{w} H{h} F25:1 Ip A1:1 C420jpeg\n").into_bytes();
        for i in 0..frames {
            b.extend(b"FRAME\n");
            b.resize(b.len() + w * h, (i * 3) as u8);
            b.resize(b.len() + w * h / 2, 128);
        }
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
}
