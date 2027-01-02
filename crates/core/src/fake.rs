//! 시험용 가짜 엔진 — 라이브러리와 영상 파일 없이 앱과 화면을 시험한다. 색이 바뀌는 그림을 내놓는다.
use crate::*;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LENGTH: f64 = 2.0;
const TICK: f64 = 0.04;

#[derive(Default)]
struct Shared {
    open: bool,
    freeze: bool,
    dark: bool,
    paused: bool,
    end: f64,
    pos: f64,
    frame: Option<Arc<VideoFrame>>,
    redraw: Option<RedrawFn>,
    quit: bool,
    /// 서버의 것이면 재생하면서 알릴 크기
    sound: Option<f64>,
    tracks: Vec<Track>,
}
struct Frames(Arc<Mutex<Shared>>);
impl FrameStream for Frames {
    fn current(&self) -> Option<Arc<VideoFrame>> {
        self.0.lock().unwrap().frame.clone()
    }
    fn on_redraw(&self, f: RedrawFn) {
        self.0.lock().unwrap().redraw = Some(f);
    }
}

/// 이름에 "없는" 이 든 것은 열지 못하고, "암호" 는 계정이 틀리고, "멈춤" 은 0.5 초에서 멎는다.
/// 소리 크기는 "크기-13" 처럼 이름에 적힌 것이고, 받은 dB 는 `gains` 에 적는다(바뀐 것만).
/// "트랙" 에는 자막이 셋 들어 있고 첫 번째가 켜진다. 둘째와 셋째는 이름이 같다.
/// "끊김" 은 1 초 앞에서 열면 1 초에서, "짧음" 은 언제나 1 초에서 끝난다(길이는 2 초라고 한다)
pub struct FakeEngine {
    s: Arc<Mutex<Shared>>,
    sink: EventSink,
    video: Option<VideoOutput>,
    pub gains: Arc<Mutex<Vec<f64>>>,
}

/// 이름에 적힌 크기
fn said(m: &Media) -> Option<f64> {
    m.display_name().split("크기").nth(1)?.split('.').next()?.parse().ok()
}

impl FakeEngine {
    pub fn new(sink: EventSink) -> Self {
        let s = Arc::new(Mutex::new(Shared::default()));
        let (s2, sink2) = (s.clone(), sink.clone());
        std::thread::spawn(move || {
            for serial in 1.. {
                std::thread::sleep(Duration::from_secs_f64(TICK));
                let mut g = s2.lock().unwrap();
                if g.quit {
                    return;
                }
                if !g.open || g.paused || (g.freeze && g.pos > 0.5) {
                    continue;
                }
                g.pos = (g.pos + TICK).min(g.end);
                let c = (g.pos / LENGTH * 255.0) as u8;
                g.frame = Some(Arc::new(VideoFrame { width: 16, height: 9, planes: vec![Plane { width: 16, height: 9, channels: 4, wide: false }], data: [c, 128, 255 - c, 255].repeat(16 * 9), color: Color::RGB, shown: (16, 9), turn: 0, serial }));
                let (pos, end, redraw, sound) = (g.pos, g.end, g.redraw.clone(), g.sound);
                g.open = pos < end;
                drop(g);
                sink2(Event::Position(pos));
                if let Some(lufs) = sound {
                    sink2(Event::Heard { at: pos, lufs, peak: -20.0 });
                }
                if pos >= end {
                    sink2(Event::State(State::Ended));
                }
                if let Some(f) = redraw {
                    f();
                }
            }
        });
        Self { video: Some(VideoOutput::Frames(Arc::new(Frames(s.clone())))), s, sink, gains: Default::default() }
    }
}
impl Drop for FakeEngine {
    fn drop(&mut self) {
        self.s.lock().unwrap().quit = true;
    }
}

impl MediaEngine for FakeEngine {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities { seek: true, delay: true, external_subtitles: true, match_loudness: true, ..Default::default() }
    }
    fn take_video(&mut self) -> Option<VideoOutput> {
        self.video.take()
    }
    /// "캄캄" 은 검은 장면뿐이다
    fn still(&self) -> Option<Still> {
        let g = self.s.lock().unwrap();
        g.frame.as_ref()?;
        let c = if g.dark { 0 } else { 255 };
        Some(Still { width: 16, height: 9, rgb: [0, 0, 0, c, c, c].repeat(8 * 9) })
    }
    fn open(&mut self, media: &Media, start: f64) -> Result<(), PlayError> {
        (self.sink)(Event::State(State::Opening));
        let name = media.display_name();
        if name.contains("없는") || name.contains("암호") {
            let kind = if name.contains("암호") { ErrorKind::Auth } else { ErrorKind::Open };
            self.s.lock().unwrap().open = false;
            (self.sink)(Event::Error(PlayError::new(kind, "열 수 없음")));
            (self.sink)(Event::State(State::Idle));
            return Ok(());
        }
        (self.sink)(Event::Duration(Some(LENGTH)));
        (self.sink)(Event::Video(VideoInfo { width: 16, height: 9, hardware: None }));
        let title = |id| Some(if id == 1 { "하나" } else { "둘" }.to_string());
        let tracks: Vec<_> = (1..=3).filter(|_| name.contains("트랙")).map(|id| Track { kind: TrackKind::Subtitle, id, title: title(id), language: None, codec: None, selected: id == 1 }).collect();
        self.s.lock().unwrap().tracks = tracks.clone();
        if !tracks.is_empty() {
            (self.sink)(Event::Tracks(tracks));
        }
        (self.sink)(Event::State(State::Playing));
        let mut g = self.s.lock().unwrap();
        g.end = if name.contains("짧음") || (name.contains("끊김") && start < 0.99) { 1.0 } else { LENGTH };
        g.freeze = name.contains("멈춤");
        g.dark = name.contains("캄캄");
        g.sound = matches!(media.location, Location::Http(_)).then(|| said(media)).flatten();
        (g.open, g.paused, g.pos) = (true, false, start);
        Ok(())
    }
    fn stop(&mut self) -> Result<(), PlayError> {
        let mut g = self.s.lock().unwrap();
        (g.open, g.frame) = (false, None);
        drop(g);
        (self.sink)(Event::State(State::Idle));
        Ok(())
    }
    fn set_paused(&mut self, paused: bool) -> Result<(), PlayError> {
        self.s.lock().unwrap().paused = paused;
        (self.sink)(Event::State(if paused { State::Paused } else { State::Playing }));
        Ok(())
    }
    fn seek(&mut self, seconds: f64) -> Result<(), PlayError> {
        let mut g = self.s.lock().unwrap();
        g.pos = seconds.clamp(0.0, LENGTH);
        g.open |= g.frame.is_some() && g.pos < g.end; // 끝난 뒤에도 되감으면 이어진다
        drop(g);
        (self.sink)(Event::Position(seconds));
        Ok(())
    }
    fn add_subtitle(&mut self, file: &Media, select: bool) -> Result<(), PlayError> {
        let title = file.display_name();
        if title.contains("없는") {
            return Err(PlayError::new(ErrorKind::Subtitle, "열 수 없음"));
        }
        (self.sink)(Event::Tracks(vec![Track { kind: TrackKind::Subtitle, id: 1, title: Some(title), language: None, codec: None, selected: select }]));
        Ok(())
    }
    fn select_track(&mut self, _: TrackKind, id: Option<i64>) -> Result<(), PlayError> {
        let mut t = self.s.lock().unwrap().tracks.clone();
        if t.is_empty() {
            return Err(PlayError::new(ErrorKind::Unsupported, "트랙 고르기"));
        }
        t.iter_mut().for_each(|t| t.selected = Some(t.id) == id);
        self.s.lock().unwrap().tracks = t.clone();
        (self.sink)(Event::Tracks(t));
        Ok(())
    }
    fn set_gain(&mut self, db: f64) -> Result<(), PlayError> {
        let mut g = self.gains.lock().unwrap();
        if g.last().copied().unwrap_or(0.0) != db {
            g.push(db);
        }
        Ok(())
    }
    fn meter(&self) -> Option<Meter> {
        Some(|m, _| Some(Loudness { lufs: said(m)?, peak: -20.0 }))
    }
    fn set_delay(&mut self, _: TrackKind, _: f64) -> Result<(), PlayError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fake_conforms() {
        crate::testkit::conformance(|s| Box::new(super::FakeEngine::new(s)), &crate::Media::file("x.mp4"), &crate::Media::file("없는.mp4"));
    }
}
