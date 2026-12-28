//! 시험용 가짜 엔진 — 라이브러리와 영상 파일 없이 앱과 화면을 시험한다. 색이 바뀌는 그림을 내놓는다.
use crate::*;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LENGTH: f64 = 2.0;
const TICK: f64 = 0.04;

#[derive(Default)]
struct Shared {
    open: bool,
    paused: bool,
    pos: f64,
    frame: Option<Arc<VideoFrame>>,
    redraw: Option<RedrawFn>,
    quit: bool,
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

/// 이름에 "없는" 이 든 것은 열지 못한다
pub struct FakeEngine {
    s: Arc<Mutex<Shared>>,
    sink: EventSink,
    video: Option<VideoOutput>,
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
                if !g.open || g.paused {
                    continue;
                }
                g.pos = (g.pos + TICK).min(LENGTH);
                let c = (g.pos / LENGTH * 255.0) as u8;
                g.frame = Some(Arc::new(VideoFrame { width: 16, height: 9, rgba: [c, 128, 255 - c, 255].repeat(16 * 9), serial }));
                let (pos, redraw) = (g.pos, g.redraw.clone());
                g.open = pos < LENGTH;
                drop(g);
                sink2(Event::Position(pos));
                if pos >= LENGTH {
                    sink2(Event::State(State::Ended));
                }
                if let Some(f) = redraw {
                    f();
                }
            }
        });
        Self { video: Some(VideoOutput::Frames(Arc::new(Frames(s.clone())))), s, sink }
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
        Capabilities { seek: true, ..Default::default() }
    }
    fn take_video(&mut self) -> Option<VideoOutput> {
        self.video.take()
    }
    fn open(&mut self, media: &Media, start: f64) -> Result<(), PlayError> {
        (self.sink)(Event::State(State::Opening));
        if media.display_name().contains("없는") {
            (self.sink)(Event::Error(PlayError::new(ErrorKind::Open, "파일이 없음")));
            (self.sink)(Event::State(State::Idle));
            return Ok(());
        }
        (self.sink)(Event::Duration(Some(LENGTH)));
        (self.sink)(Event::Video(VideoInfo { width: 16, height: 9, hardware: None }));
        (self.sink)(Event::State(State::Playing));
        let mut g = self.s.lock().unwrap();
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
        self.s.lock().unwrap().pos = seconds.clamp(0.0, LENGTH);
        (self.sink)(Event::Position(seconds));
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
