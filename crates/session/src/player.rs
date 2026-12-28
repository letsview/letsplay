use crate::{AppPaths, History, Recent, Settings};
use lp_core::*;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// 화면에 보내는 알림
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(untagged)]
pub enum Update {
    Engine(Event),
    Playlist(PlaylistUpdate),
}
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum PlaylistUpdate {
    Playlist { items: Vec<Item>, current: Option<usize>, volume: f64 },
}
/// 화면에는 이름만 준다. 경로는 여기서만 갖는다(글자로 바꾸면 깨지는 이름이 있다)
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Item {
    pub name: String,
}

/// 기록에 남은 서버의 것을 다시 열 수 있는 것으로 바꾼다(접속 정보는 기록에 없다)
type Resolve = Box<dyn Fn(&Origin) -> Result<Media, PlayError> + Send + Sync>;
type Notify = Arc<dyn Fn(Update) + Send + Sync>;

/// 엔진 하나와 재생 목록. 여러 스레드에서 불러도 된다
pub struct Player {
    inner: Arc<Mutex<Inner>>,
    resolve: Resolve,
}

struct Inner {
    engine: Result<Box<dyn MediaEngine>, PlayError>,
    notify: Notify,
    paths: AppPaths,
    settings: Settings,
    history: History,
    list: Vec<Media>,
    current: Option<usize>,
    /// 새로 열라고 한 뒤 엔진이 시작하기 전 — 그 사이에 오는 것은 앞 영상의 알림이다
    switching: bool,
    /// 한 번이라도 재생됐나 — 못 연 것은 기록하지 않는다
    played: bool,
    position: f64,
    duration: Option<f64>,
    saved_at: Instant,
    /// 저장하지 않은 설정이 있나
    dirty: bool,
}

const SAVE_EVERY: Duration = Duration::from_secs(10);

impl Player {
    /// 엔진을 못 만들어도 켜진다. 그 이유는 명령을 부를 때 돌려준다
    pub fn new(paths: AppPaths, make: impl FnOnce(EventSink) -> Result<Box<dyn MediaEngine>, PlayError>, resolve: Resolve, notify: Notify) -> Self {
        // 엔진의 스레드에서 바로 다음 영상을 열면 서로 기다릴 수 있어, 받아 적기만 하고 따로 처리한다
        let (tx, rx) = channel();
        let tx = Mutex::new(tx);
        let mut engine = make(Arc::new(move |e| {
            let _ = tx.lock().unwrap().send(e);
        }));
        let settings = Settings::load(&paths);
        if let Ok(e) = &mut engine {
            if e.capabilities().audio {
                let _ = e.set_volume(settings.volume);
            }
        }
        let inner = Arc::new(Mutex::new(Inner {
            engine,
            notify,
            history: History::load(&paths),
            paths,
            settings,
            list: vec![],
            current: None,
            switching: false,
            played: false,
            position: 0.0,
            duration: None,
            saved_at: Instant::now(),
            dirty: false,
        }));
        let weak = Arc::downgrade(&inner);
        std::thread::Builder::new().name("player".into()).spawn(move || pump(rx, weak)).expect("스레드를 만들지 못함");
        Self { inner, resolve }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap()
    }

    pub fn info(&self) -> Result<(&'static str, Capabilities), PlayError> {
        self.lock().engine().map(|e| (e.name(), e.capabilities()))
    }
    pub fn take_video(&self) -> Option<VideoOutput> {
        self.lock().engine().ok()?.take_video()
    }
    /// 영상 화면을 못 만들었을 때 — 소리만 나오게 두지 않는다
    pub fn disable(&self, why: PlayError) {
        let old = std::mem::replace(&mut self.lock().engine, Err(why));
        drop(old); // 잠그지 않은 채로 닫는다
    }

    /// 목록을 갈아 끼우고 첫 번째부터 재생한다
    pub fn open(&self, list: Vec<Media>) -> Result<(), PlayError> {
        self.open_at(list, 0)
    }
    pub fn open_at(&self, list: Vec<Media>, first: usize) -> Result<(), PlayError> {
        if list.is_empty() {
            return Ok(());
        }
        let mut g = self.lock();
        g.engine()?;
        g.remember();
        g.list = list;
        g.current = None;
        g.play(first)
    }
    /// 목록 뒤에 넣는다. 재생 중인 것이 없으면 바로 재생한다
    pub fn enqueue(&self, list: Vec<Media>) -> Result<(), PlayError> {
        if self.lock().current.is_none() {
            return self.open(list);
        }
        let mut g = self.lock();
        g.list.extend(list);
        g.tell_list();
        Ok(())
    }
    pub fn play(&self, index: usize) -> Result<(), PlayError> {
        let mut g = self.lock();
        g.remember();
        g.play(index)
    }
    /// 다음(+1)·이전(-1). 끝이면 아무 일도 하지 않는다
    pub fn step(&self, by: isize) -> Result<(), PlayError> {
        let mut g = self.lock();
        match g.neighbor(by) {
            Some(i) => {
                g.remember();
                g.play(i)
            }
            None => Ok(()),
        }
    }
    pub fn stop(&self) -> Result<(), PlayError> {
        let mut g = self.lock();
        g.remember();
        g.list.clear();
        g.current = None;
        g.tell_list();
        g.engine()?.stop()
    }
    pub fn pause(&self, paused: bool) -> Result<(), PlayError> {
        self.lock().engine()?.set_paused(paused)
    }
    pub fn seek(&self, seconds: f64) -> Result<(), PlayError> {
        self.lock().engine()?.seek(seconds)
    }
    pub fn speed(&self, speed: f64) -> Result<(), PlayError> {
        self.lock().engine()?.set_speed(speed)
    }
    pub fn track(&self, kind: TrackKind, id: Option<i64>) -> Result<(), PlayError> {
        self.lock().engine()?.select_track(kind, id)
    }
    pub fn volume(&self, volume: f64) -> Result<(), PlayError> {
        let mut g = self.lock();
        g.engine()?.set_volume(volume)?;
        g.settings.volume = volume.clamp(0.0, 1.0);
        g.dirty = true; // 끌 때마다 쓰지 않고 묶어서 저장한다
        Ok(())
    }

    pub fn recent(&self, n: usize) -> Vec<Recent> {
        self.lock().history.recent(n)
    }
    pub fn open_recent(&self, index: usize) -> Result<(), PlayError> {
        let m = self.lock().history.media(index).ok_or(PlayError::new(ErrorKind::Open, "기록에 없음"))?;
        let m = match &m.origin {
            Some(o) => (self.resolve)(o)?, // 네트워크를 쓸 수 있어 잠그지 않고
            None => m,
        };
        self.open(vec![m])
    }
    pub fn clear_recent(&self) {
        let mut g = self.lock();
        g.history.clear();
        g.save();
    }
    /// 지금 목록과 음량을 다시 알린다(화면이 새로 떴을 때)
    pub fn refresh(&self) {
        self.lock().tell_list();
    }
    /// 앱을 끄기 전에 부른다
    pub fn save(&self) {
        self.lock().remember();
        self.lock().save();
    }
}

impl Inner {
    fn engine(&mut self) -> Result<&mut Box<dyn MediaEngine>, PlayError> {
        self.engine.as_mut().map_err(|e| e.clone())
    }
    fn neighbor(&self, by: isize) -> Option<usize> {
        self.current?.checked_add_signed(by).filter(|i| *i < self.list.len())
    }
    fn play(&mut self, index: usize) -> Result<(), PlayError> {
        let m = self.list.get(index).cloned().ok_or(PlayError::new(ErrorKind::Open, "목록에 없음"))?;
        let start = self.history.resume(&m);
        self.current = Some(index);
        (self.switching, self.played, self.position, self.duration) = (true, false, start, None);
        self.tell_list();
        self.engine()?.open(&m, start)
    }
    fn tell_list(&self) {
        let items = self.list.iter().map(|m| Item { name: m.display_name() }).collect();
        (self.notify)(Update::Playlist(PlaylistUpdate::Playlist { items, current: self.current, volume: self.settings.volume }));
    }
    /// 보던 자리를 적는다. 아직 열리지 않은 것은 적지 않는다
    fn remember(&mut self) {
        if let (Some(i), true) = (self.current, self.played) {
            let m = self.list[i].clone();
            self.history.record(&m, self.position, self.duration);
        }
    }
    fn save(&mut self) {
        self.saved_at = Instant::now();
        self.dirty = false;
        for r in [self.settings.save(&self.paths), self.history.save(&self.paths)] {
            if let Err(e) = r {
                eprintln!("저장하지 못함: {e}");
            }
        }
    }

    fn event(&mut self, e: Event) {
        if e == Event::State(State::Opening) {
            self.switching = false;
        }
        if self.switching {
            return; // 앞 영상의 것 — 새 영상의 자리로 적거나 목록을 넘기면 안 된다
        }
        match &e {
            Event::Position(p) => self.position = *p,
            Event::Duration(d) => self.duration = *d,
            Event::State(State::Playing) => self.played = true,
            _ => {}
        }
        let (failed, ended) = (matches!(e, Event::Error(_)), e == Event::State(State::Ended));
        let settled = matches!(e, Event::State(State::Paused | State::Idle));
        (self.notify)(Update::Engine(e));
        if failed || ended {
            if ended {
                self.remember(); // 끝까지 봤으므로 다음에는 처음부터
            }
            if let Some(i) = self.neighbor(1) {
                if let Err(e) = self.play(i) {
                    (self.notify)(Update::Engine(Event::Error(e)));
                }
            }
        } else if settled {
            self.remember();
            self.save();
        }
    }
}

/// 엔진의 알림을 차례로 처리하고, 재생 중에는 가끔 저장한다
fn pump(rx: Receiver<Event>, inner: std::sync::Weak<Mutex<Inner>>) {
    loop {
        let e = rx.recv_timeout(SAVE_EVERY);
        let Some(inner) = inner.upgrade() else { return };
        let mut g = inner.lock().unwrap();
        match e {
            Ok(e) => g.event(e),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if (g.current.is_some() || g.dirty) && g.saved_at.elapsed() >= SAVE_EVERY {
            g.remember();
            g.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::temp_paths;

    fn player(paths: &AppPaths) -> (Player, Receiver<Update>) {
        let (tx, rx) = channel();
        let tx = Mutex::new(tx);
        let p = Player::new(paths.clone(), |s| Ok(Box::new(fake::FakeEngine::new(s))), resolve(), Arc::new(move |u| drop(tx.lock().unwrap().send(u))));
        (p, rx)
    }
    fn resolve() -> Resolve {
        Box::new(|o| {
            let mut m = Media::parse("http://h/x.mp4")?;
            (m.origin, m.credentials) = (Some(o.clone()), Some(Credentials { user: "u".into(), password: "비밀".into() }));
            Ok(m)
        })
    }

    #[test]
    fn reopens_server_items_without_saving_secrets() {
        let paths = temp_paths("origin");
        let (p, rx) = player(&paths);
        let m = resolve()(&Origin { library: "s1".into(), path: "a/2%ED%99%94.mp4".into() }).unwrap();
        p.open_at(vec![Media::file("x.mp4"), m], 1).unwrap();
        wait(&rx, "재생", state(State::Playing));
        p.stop().unwrap();
        p.save();
        let saved = std::fs::read_to_string(paths.data.join("history.json")).unwrap();
        assert!(!saved.contains("비밀") && saved.contains("s1"), "{saved}");
        assert_eq!(p.recent(1)[0].name, "2화.mp4");
        wait(&rx, "그만", state(State::Idle));
        p.open_recent(0).unwrap();
        wait(&rx, "다시 재생", state(State::Playing));
        assert!(p.lock().list[0].credentials.is_some());
    }
    fn wait(rx: &Receiver<Update>, what: &str, f: impl Fn(&Update) -> bool) {
        let end = Instant::now() + Duration::from_secs(8);
        while let Ok(u) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            if f(&u) {
                return;
            }
        }
        panic!("오지 않음: {what}");
    }
    fn current(n: usize) -> impl Fn(&Update) -> bool {
        move |u| matches!(u, Update::Playlist(PlaylistUpdate::Playlist { current: Some(i), .. }) if *i == n)
    }
    fn state(s: State) -> impl Fn(&Update) -> bool {
        move |u| *u == Update::Engine(Event::State(s))
    }

    #[test]
    fn plays_through_the_list() {
        let paths = temp_paths("list");
        let (p, rx) = player(&paths);
        p.open(["가.mp4", "없는.mp4", "다.mp4"].map(Media::file).to_vec()).unwrap();
        wait(&rx, "첫째", current(0));
        wait(&rx, "끝나면 둘째", current(1));
        wait(&rx, "못 여는 것은 건너뛰고 셋째", current(2));
        wait(&rx, "재생", state(State::Playing));
        p.step(1).unwrap(); // 끝에서는 아무 일도 없다
        p.step(-2).unwrap();
        wait(&rx, "되돌아가기", current(0));
        // 바뀌는 도중에 온 앞 영상의 '끝' 으로 한 칸 더 넘어가지 않는다
        for _ in 0..30 {
            p.play(0).unwrap();
        }
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(p.lock().current, Some(0));
        p.open(vec![Media::file("없는2.mp4")]).unwrap();
        wait(&rx, "못 엶", |u| matches!(u, Update::Engine(Event::Error(_))));
        wait(&rx, "못 연 뒤", state(State::Idle));
        p.stop().unwrap();
        wait(&rx, "그만", state(State::Idle));
        assert!(p.lock().list.is_empty());
        assert_eq!(p.recent(9).len(), 2, "못 연 것은 기록하지 않는다: {:?}", p.recent(9));
    }

    #[test]
    fn resumes_and_keeps_volume() {
        let paths = temp_paths("resume");
        let m = Media::file("/v/긴 영상.mp4");
        let (p, _rx) = player(&paths);
        {
            let mut g = p.lock();
            (g.list, g.current, g.played, g.position, g.duration) = (vec![m.clone()], Some(0), true, 40.0, Some(100.0));
            g.settings.volume = 0.3;
        }
        p.save();
        drop(p);
        let (p, rx) = player(&paths);
        assert_eq!(p.recent(1)[0].position, 40.0);
        p.open_recent(0).unwrap();
        assert_eq!(p.lock().position, 40.0);
        wait(&rx, "음량 0.3", |u| matches!(u, Update::Playlist(PlaylistUpdate::Playlist { volume, .. }) if *volume == 0.3));
        p.clear_recent();
        assert!(History::load(&paths).recent(9).is_empty());
    }

    #[test]
    fn works_without_an_engine() {
        let p = Player::new(temp_paths("none"), |_| Err(PlayError::new(ErrorKind::Engine, "없음")), resolve(), Arc::new(|_| {}));
        assert_eq!(p.open(vec![Media::file("a")]).unwrap_err().kind, ErrorKind::Engine);
        assert!(p.info().is_err() && p.take_video().is_none());
        p.save();
    }

    #[test]
    fn updates_have_one_shape() {
        let j = |u| serde_json::to_string(&u).unwrap();
        assert_eq!(j(Update::Engine(Event::Position(1.5))), r#"{"type":"position","value":1.5}"#);
        assert_eq!(j(Update::Playlist(PlaylistUpdate::Playlist { items: vec![], current: None, volume: 1.0 })), r#"{"type":"playlist","value":{"items":[],"current":null,"volume":1.0}}"#);
    }
}
