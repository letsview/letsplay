//! 모든 엔진이 지켜야 할 동작. 엔진 크레이트의 시험이 자기 엔진으로 부른다.
use crate::*;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Log {
    rx: Receiver<Event>,
    seen: Vec<Event>,
}
impl Log {
    /// 조건에 맞는 알림이 올 때까지. 안 오면 그동안 온 것을 보여 주고 실패
    fn wait(&mut self, what: &str, f: impl Fn(&Event) -> bool) -> Event {
        let end = Instant::now() + Duration::from_secs(10);
        while let Ok(e) = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            self.seen.push(e.clone());
            if f(&e) {
                return e;
            }
        }
        panic!("'{what}' 알림이 오지 않음. 받은 것: {:?}", self.seen);
    }
    fn state(&mut self, s: State) {
        self.wait(&format!("{s:?}"), |e| *e == Event::State(s));
    }
    fn position_from(&mut self, min: f64) -> f64 {
        match self.wait(&format!("위치 {min} 이상"), |e| matches!(e, Event::Position(p) if *p >= min)) {
            Event::Position(p) => p,
            _ => unreachable!(),
        }
    }
    fn drain(&mut self) -> Vec<Event> {
        self.rx.try_iter().collect()
    }
}

/// `good` 은 2~10초짜리 영상, `missing` 은 없는 파일. 그리는 쪽(GL)은 보지 않는다.
pub fn conformance(make: impl Fn(EventSink) -> Box<dyn MediaEngine>, good: &Media, missing: &Media) {
    let (tx, rx) = channel();
    let mut log = Log { rx, seen: vec![] };
    let mut e = make(Arc::new(move |ev| {
        let _ = tx.send(ev);
    }));
    let caps = e.capabilities();
    let frames = match e.take_video().expect("영상 출력이 없음") {
        VideoOutput::Frames(f) => Some(f),
        VideoOutput::Renderer(_) => None,
    };
    assert!(e.take_video().is_none(), "영상 출력을 두 번 줌");

    // 없는 파일: 실패를 알리고, 그 뒤에도 쓸 수 있다
    e.open(missing, 0.0).unwrap();
    match log.wait("오류", |e| matches!(e, Event::Error(_))) {
        Event::Error(err) => assert!(matches!(err.kind, ErrorKind::Open | ErrorKind::Format), "{err:?}"),
        _ => unreachable!(),
    }
    log.state(State::Idle);

    e.open(good, 0.0).unwrap();
    log.state(State::Opening);
    log.state(State::Playing);
    log.position_from(0.3);
    let has = |log: &Log, f: fn(&Event) -> bool| log.seen.iter().any(f);
    assert!(has(&log, |e| matches!(e, Event::Duration(Some(d)) if *d > 1.0)), "길이를 알리지 않음: {:?}", log.seen);
    if let Some(f) = &frames {
        assert!(has(&log, |e| matches!(e, Event::Video(v) if v.width > 0 && v.height > 0)), "영상 크기를 알리지 않음");
        let v = f.current().expect("재생 중인데 프레임이 없음");
        assert_eq!(v.data.len(), v.planes.iter().map(Plane::bytes).sum::<usize>());
        assert_eq!((v.planes[0].width, v.planes[0].height), (v.width, v.height));
    }

    // 멈추면 위치도 멈춘다
    e.set_paused(true).unwrap();
    log.state(State::Paused);
    std::thread::sleep(Duration::from_millis(200));
    log.drain();
    std::thread::sleep(Duration::from_millis(400));
    let moved = log.drain();
    assert!(!moved.iter().any(|e| matches!(e, Event::Position(_))), "멈췄는데 움직임: {moved:?}");
    e.set_paused(false).unwrap();
    log.state(State::Playing);

    // 없는 기능은 있는 척하지 않는다
    let seek = e.seek(1.2);
    assert_eq!(seek.is_ok(), caps.seek, "capabilities 와 seek 이 다름");
    if caps.seek {
        let p = log.position_from(1.1);
        assert!(p < 1.8, "엉뚱한 곳으로 탐색: {p}");
    }
    assert_eq!(e.set_volume(0.5).is_ok(), caps.audio);
    assert_eq!((e.set_gain(-3.0).is_ok(), e.meter().is_some()), (caps.match_loudness, caps.match_loudness));
    assert_eq!(e.set_speed(2.0).is_ok(), caps.speed);
    for f in [Fit::Ratio(4.0 / 3.0), Fit::Crop, Fit::Stretch, Fit::Original] {
        assert_eq!(e.set_fit(f).is_ok(), caps.fit);
    }
    let odd = SubtitleStyle { scale: 1.5, font: "없는 글꼴, x".into(), bold: true, color: "#FFEE00".into(), outline: 0.0, background: 0.5, force: true, ..Default::default() };
    for subtitle in [odd, SubtitleStyle::default()] {
        let subtitle_by_app = subtitle.force;
        e.configure(&EngineOptions { hardware: false, level_sound: subtitle_by_app, match_loudness: subtitle_by_app, audio_device: "없는 장치".into(), subtitle, subtitle_by_app }).unwrap();
    }
    for f in [0.1, 0.0] {
        e.set_subtitle_inset(f).unwrap();
    }
    for (kind, s) in [(TrackKind::Subtitle, 0.3), (TrackKind::Audio, -0.1), (TrackKind::Subtitle, 0.0), (TrackKind::Audio, 0.0)] {
        assert_eq!(e.set_delay(kind, s).is_ok(), caps.delay);
    }
    let dir = std::env::temp_dir().join(format!("lp-sub-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let srt = dir.join("자막.srt");
    std::fs::write(&srt, "1\n00:00:00,000 --> 00:00:09,000\n글자\n").unwrap();
    assert_eq!(e.add_subtitle(&Media::file(&srt), true).is_ok(), caps.external_subtitles);
    if caps.external_subtitles {
        log.wait("붙인 자막", |e| matches!(e, Event::Tracks(t) if t.iter().any(|t| t.kind == TrackKind::Subtitle && t.selected && t.title.as_deref() == Some("자막.srt"))));
        // 앞머리를 바로잡은 자막은 글로 넘어온다
        let mended = crate::mend_srt("00:00:00,000 --> 00:00:09,000\n글자\n".as_bytes()).unwrap();
        e.add_subtitle(&Media { title: Some("고친.srt".into()), ..Media::at(Location::Text(mended.into())) }, true).unwrap();
        log.wait("고친 자막", |e| matches!(e, Event::Tracks(t) if t.iter().any(|t| t.kind == TrackKind::Subtitle && t.selected && t.title.as_deref() == Some("고친.srt"))));
        assert_eq!(e.add_subtitle(&Media::file(dir.join("없는.srt")), true).unwrap_err().kind, ErrorKind::Subtitle);
    }
    let _ = std::fs::remove_dir_all(dir);
    assert_eq!(e.select_track(TrackKind::Subtitle, None).is_ok(), caps.tracks);

    log.state(State::Ended);
    // 중간부터 열기(이어보기)
    if caps.seek {
        e.open(good, 1.0).unwrap();
        log.state(State::Playing);
        let p = log.position_from(0.0);
        assert!((0.8..1.6).contains(&p), "1초부터 열었는데 {p}");
    }
    // 끝난 뒤 다시 열기, 재생 중 그만두기
    e.open(good, 0.0).unwrap();
    log.state(State::Playing);
    e.stop().unwrap();
    log.state(State::Idle);
    if let Some(f) = frames {
        std::thread::sleep(Duration::from_millis(100));
        assert!(f.current().is_none(), "그만뒀는데 마지막 그림이 남음");
    }
    // 재생 중에 버려도 멈추거나 죽지 않는다
    e.open(good, 0.0).unwrap();
    log.state(State::Playing);
    let t = Instant::now();
    drop(e);
    assert!(t.elapsed() < Duration::from_secs(3), "닫는 데 너무 오래 걸림");
}
