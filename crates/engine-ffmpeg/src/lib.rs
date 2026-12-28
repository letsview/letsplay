//! FFmpeg 재생 엔진 — 지금은 영상만(소리·탐색 없음). 중립 계층이 libmpv 모양으로 굳지 않게 하는 두 번째 구현이다.
use lp_core::*;
use std::ffi::{c_char, c_int, c_void, CString};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

extern "C" {
    fn lpff_open(url: *const c_char, live: c_int, udp: c_int, stop: *const AtomicI32, out: *mut *mut c_void) -> c_int;
    fn lpff_close(s: *mut c_void);
    fn lpff_duration(s: *mut c_void) -> f64;
    fn lpff_next(s: *mut c_void, pts: *mut f64, w: *mut c_int, h: *mut c_int) -> c_int;
    fn lpff_rgba(s: *mut c_void, buf: *mut u8) -> c_int;
    fn lpff_error(code: c_int, buf: *mut c_char, n: c_int);
    fn lpff_is_auth_error(code: c_int) -> c_int;
    fn lpff_is_format_error(code: c_int) -> c_int;
}

struct Decoder(*mut c_void);
impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { lpff_close(self.0) }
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
    /// 열라는 것. 작업 스레드가 가져간다
    next: Option<Media>,
    paused: bool,
    quit: bool,
    frame: Option<Arc<VideoFrame>>,
    redraw: Option<RedrawFn>,
}
#[derive(Default)]
struct Shared {
    ctl: Mutex<Ctl>,
    wake: Condvar,
    /// 지금 것을 그만두라 — 네트워크를 기다리는 중에도 듣는다
    stop: AtomicI32,
}
impl Shared {
    fn redraw(&self) {
        let f = self.ctl.lock().unwrap().redraw.clone();
        if let Some(f) = f {
            f();
        }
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
}

pub struct FfmpegEngine {
    s: Arc<Shared>,
    video: Option<VideoOutput>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl FfmpegEngine {
    pub fn new(sink: EventSink) -> Result<Self, PlayError> {
        let s = Arc::new(Shared::default());
        let s2 = s.clone();
        let worker = std::thread::Builder::new().name("ffmpeg-video".into()).spawn(move || work(&s2, &sink)).map_err(|e| PlayError::new(ErrorKind::Engine, e.to_string()))?;
        Ok(Self { video: Some(VideoOutput::Frames(Arc::new(Frames(s.clone())))), s, worker: Some(worker) })
    }
    fn tell(&self, stop: bool, f: impl FnOnce(&mut Ctl)) {
        let mut g = self.s.ctl.lock().unwrap();
        f(&mut g);
        if stop {
            self.s.stop.store(1, Ordering::SeqCst);
        }
        self.s.wake.notify_all();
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
        Capabilities::default()
    }
    fn take_video(&mut self) -> Option<VideoOutput> {
        self.video.take()
    }
    fn open(&mut self, media: &Media, _start: f64) -> Result<(), PlayError> {
        self.tell(true, |c| (c.next, c.paused) = (Some(media.clone()), false));
        Ok(())
    }
    fn stop(&mut self) -> Result<(), PlayError> {
        self.tell(true, |c| c.next = None);
        Ok(())
    }
    fn set_paused(&mut self, paused: bool) -> Result<(), PlayError> {
        self.tell(false, |c| c.paused = paused);
        Ok(())
    }
}

fn work(s: &Shared, sink: &EventSink) {
    loop {
        let media = {
            let mut g = s.ctl.lock().unwrap();
            loop {
                if g.quit {
                    return;
                }
                s.stop.store(0, Ordering::SeqCst); // 잠근 채로 — 새 요청을 지우지 않는다
                if let Some(m) = g.next.take() {
                    break m;
                }
                g = s.wake.wait(g).unwrap();
            }
        };
        sink(Event::State(State::Opening));
        let r = play(s, sink, &media);
        let stopped = s.stop.load(Ordering::SeqCst) != 0;
        match r {
            Err(e) if !stopped => sink(Event::Error(e)),
            Ok(()) if !stopped => {
                sink(Event::State(State::Ended)); // 마지막 그림을 남기고 다음 명령을 기다린다
                let mut g = s.ctl.lock().unwrap();
                while s.stop.load(Ordering::SeqCst) == 0 {
                    g = s.wake.wait(g).unwrap();
                }
            }
            _ => {}
        }
        let next = {
            let mut g = s.ctl.lock().unwrap();
            g.frame = None;
            g.next.is_some()
        };
        s.redraw();
        if !next {
            sink(Event::State(State::Idle));
        }
    }
}

fn play(s: &Shared, sink: &EventSink, media: &Media) -> Result<(), PlayError> {
    let bad = |_| PlayError::new(ErrorKind::BadAddress, "쓸 수 없는 글자가 있음");
    let mut uri = media.address()?;
    if matches!(media.location, Location::File(_)) {
        uri.splice(0..0, *b"file:"); // "이름:…" 꼴 파일을 다른 방식으로 읽지 않게
    }
    let uri = CString::new(uri).map_err(bad)?;
    let mut p = std::ptr::null_mut();
    let r = unsafe { lpff_open(uri.as_ptr(), media.is_live() as c_int, (media.transport == Transport::Udp) as c_int, &s.stop, &mut p) };
    if r < 0 {
        return Err(error(r));
    }
    let d = Decoder(p);
    let len = unsafe { lpff_duration(d.0) };
    sink(Event::Duration((len > 0.0 && !media.is_live()).then_some(len)));
    sink(Event::State(State::Playing));
    static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let (mut size, mut last_pos, mut pts) = ((0, 0), -1.0f64, 0.0);
    // 재생 위치 0 에 해당하는 때. 첫 프레임에서 정한다
    let mut base: Option<Instant> = None;
    loop {
        let (mut t, mut w, mut h) = (0.0, 0, 0);
        match unsafe { lpff_next(d.0, &mut t, &mut w, &mut h) } {
            0 => return Ok(()),
            r if r < 0 => return Err(error(r)),
            _ => {}
        }
        pts = if t >= 0.0 { t } else { pts + 0.04 };
        let mut rgba = vec![0; w as usize * h as usize * 4];
        let r = unsafe { lpff_rgba(d.0, rgba.as_mut_ptr()) };
        if r < 0 {
            return Err(error(r));
        }
        let due = *base.get_or_insert_with(|| Instant::now() - Duration::from_secs_f64(pts)) + Duration::from_secs_f64(pts);
        // 늦었으면(정지·느린 네트워크) 밀린 만큼 시계를 늦춘다 — 몰아서 빨리 감지 않는다
        let late = Instant::now().saturating_duration_since(due);
        if late > Duration::from_millis(300) {
            base = base.map(|b| b + late);
        }
        // 실시간은 온 대로 보인다
        let due = if media.is_live() { Instant::now() } else { due };
        if !wait_until(s, sink, due, &mut base) {
            return Ok(());
        }
        if size != (w, h) {
            size = (w, h);
            sink(Event::Video(VideoInfo { width: w as u32, height: h as u32, hardware: None }));
        }
        s.ctl.lock().unwrap().frame = Some(Arc::new(VideoFrame { width: w as u32, height: h as u32, rgba, serial: SERIAL.fetch_add(1, Ordering::Relaxed) }));
        s.redraw();
        if (pts - last_pos).abs() >= 0.1 {
            last_pos = pts;
            sink(Event::Position(pts));
        }
    }
}

/// 보여 줄 때까지 기다린다. 멈춘 동안은 시계도 멈춘다. false = 그만두라
fn wait_until(s: &Shared, sink: &EventSink, mut due: Instant, base: &mut Option<Instant>) -> bool {
    let mut g = s.ctl.lock().unwrap();
    loop {
        if s.stop.load(Ordering::SeqCst) != 0 {
            return false;
        }
        if g.paused {
            let since = Instant::now();
            sink(Event::State(State::Paused));
            while g.paused && s.stop.load(Ordering::SeqCst) == 0 {
                g = s.wake.wait(g).unwrap();
            }
            if s.stop.load(Ordering::SeqCst) != 0 {
                return false;
            }
            sink(Event::State(State::Playing));
            due += since.elapsed();
            *base = base.map(|b| b + since.elapsed());
        }
        let left = due.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        g = s.wake.wait_timeout(g, left).unwrap().0;
    }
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
        testkit::conformance(|s| Box::new(FfmpegEngine::new(s).unwrap()), &Media::file(&clip), &Media::file(dir.join("없는.mp4")));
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
