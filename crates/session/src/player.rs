use crate::store::{delay, Choice, Measured, Stamp, MAX_AUDIO_DELAY, MAX_SUBTITLE_DELAY};
use crate::{AppPaths, History, Preferences, Recent, Settings};
use lp_core::*;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// "미디어 정보" 창에 보일 것
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Details {
    pub name: String,
    pub place: String,
    #[serde(flatten)]
    pub media: MediaDetails,
}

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
    /// `prev`·`next`: 누르면 갈 곳. 새로 섞을 차례면 None
    Playlist { items: Vec<Item>, current: Option<usize>, volume: f64, live: bool, subtitle_delay: f64, audio_delay: f64, prev: Option<usize>, next: Option<usize> },
    /// 끊겨서 다시 연결하려고 기다린다
    Retry { attempt: u32, seconds: f64 },
}
/// 화면에는 이름만 준다. 경로는 여기서만 갖는다(글자로 바꾸면 깨지는 이름이 있다)
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Item {
    pub name: String,
    /// 등록한 서버의 것 — 그 서버에서 자막을 고를 수 있다
    pub server: bool,
}

/// 등록한 서버의 것을 다루는 곳. 네트워크를 쓸 수 있다
pub trait Source: Send + Sync {
    /// 기록에 남은 것을 다시 열 수 있는 것으로 바꾼다(접속 정보는 기록에 없다)
    fn media(&self, o: &Origin) -> Result<Media, PlayError>;
    /// 작은 파일을 통째로
    fn read(&self, o: &Origin, most: u64) -> Result<Vec<u8>, PlayError>;
    /// 같은 폴더에 있는 이 영상의 자막. 먼저 고를 것부터
    fn subtitles(&self, o: &Origin) -> Result<Vec<Media>, PlayError>;
}

/// 자막 하나를 엔진에 넘길 것으로. 여러 언어가 든 것은 언어별로 나누고(먼저 고를 것부터), 앞머리가 어긋난 SRT 는 바로잡는다.
/// 읽지 못하면 그대로 준다 — 까닭은 엔진이 알린다
fn prepared(source: &dyn Source, m: &Media) -> Vec<Media> {
    const MOST: u64 = 8 << 20;
    if !m.is_sami() && !m.is_srt() {
        return vec![m.clone()];
    }
    let file = match (&m.origin, &m.location) {
        (Some(o), _) => source.read(o, MOST).ok(),
        (_, Location::File(p)) if std::fs::metadata(p).is_ok_and(|f| f.is_file() && f.len() <= MOST) => std::fs::read(p).ok(),
        _ => None,
    };
    let Some(file) = file else { return vec![m.clone()] };
    let of = |title: String, text: String| Media { title: Some(title), ..Media::at(Location::Text(text.into())) };
    let parts: Vec<_> = if m.is_srt() {
        mend_srt(&file).map(|t| of(m.display_name(), t)).into_iter().collect()
    } else {
        split_sami(&file).into_iter().map(|p| of(format!("{} · {}", p.language, m.display_name()), p.text)).collect()
    };
    if parts.is_empty() { vec![m.clone()] } else { parts }
}

/// PC 의 영상 옆에 있는 자막. 먼저 고를 것부터
fn beside_file(video: &std::path::Path) -> Vec<Media> {
    let Ok(video) = std::path::absolute(video) else { return vec![] };
    let Some(dir) = video.parent().and_then(|d| std::fs::read_dir(d).ok()) else { return vec![] };
    let files: Vec<_> = dir.flatten().filter(|e| e.file_type().is_ok_and(|t| !t.is_dir())).map(|e| Media::file(e.path())).collect();
    // 자리 대신 번호를 넣는다 — 경로는 글자로 바꾸면 깨질 수 있다
    let all: Vec<_> = files.iter().enumerate().map(|(i, m)| Entry { name: m.display_name(), path: i.to_string(), folder: false, size: None }).collect();
    subtitles_of(&Media::file(video).display_name(), &all, false).into_iter().filter_map(|e| Some(files[e.path.parse::<usize>().ok()?].clone())).collect()
}
fn same(a: &Media, b: &Media) -> bool {
    if a.origin.is_some() || b.origin.is_some() { a.origin == b.origin } else { a.address().ok() == b.address().ok() }
}

type Notify = Arc<dyn Fn(Update) + Send + Sync>;

/// 엔진 하나와 재생 목록. 여러 스레드에서 불러도 된다
pub struct Player {
    inner: Arc<Mutex<Inner>>,
    make: Box<Make>,
    events: Mutex<Sender<(u64, Event)>>,
    /// 엔진은 한 번에 한 곳에서만 바꾼다
    changing: Mutex<()>,
    source: Arc<dyn Source>,
}

/// 이름으로 엔진을 만든다
pub type Make = dyn Fn(&str, EventSink) -> Result<Box<dyn MediaEngine>, PlayError> + Send + Sync;

struct Inner {
    engine: Result<Box<dyn MediaEngine>, PlayError>,
    /// 엔진을 바꿀 때마다 오른다. 앞 엔진이 남긴 알림을 가려낸다
    engine_no: u64,
    /// 엔진이 마지막으로 알린 상태
    state: State,
    notify: Notify,
    /// 지금 영상에 대해 화면에 마지막으로 알린 것, 종류마다 하나. 화면이 새로 만들어지면 다시 알린다
    said: Arc<Mutex<Vec<Update>>>,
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
    /// 지금 영상의 자막을 늦추는 초
    subtitle_delay: f64,
    /// 지금 영상에 따로 붙인 자막. 재생이 시작되기 전이면 시작될 때 붙인다
    subtitles: Vec<Media>,
    /// 이 영상에서 사용자가 자막을 골랐거나 껐다 — 찾아낸 자막이 끼어들지 않는다
    chose: bool,
    /// 자막을 꺼 두었다. 다음 영상에도 켜지 않는다
    subtitles_off: bool,
    /// 이 영상에서 메뉴로 고른 자막
    choice: Option<Choice>,
    /// 다시 켜야 할 자막. 켰거나 사용자가 다른 것을 고르면 비운다
    want: Option<Choice>,
    /// 지금 영상의 트랙
    tracks: Vec<Track>,
    /// 섞었을 때 볼 차례(목록의 번호). 섞지 않았으면 비었다
    order: Vec<usize>,
    /// 잇달아 못 연 수. 되풀이하다가 끝없이 돌지 않게
    duds: usize,
    /// 지금 것을 튼(되감은) 때
    began: Instant,
    /// 영상을 바꿀 때마다 오른다. 뒤에서 찾던 것이 늦게 와 다른 영상에 붙지 않게
    turn: u64,
    source: Arc<dyn Source>,
    me: std::sync::Weak<Mutex<Inner>>,
    /// 저장하지 않은 설정이 있나
    dirty: bool,
    pace: Pace,
    /// 지금 것이 실시간일 때만
    live: Option<Live>,
    lost: Option<Lost>,
    /// 켠 뒤로 잰 소리 크기. None = 잴 수 없는 것이라 다시 재지 않는다
    loudness: Vec<(std::path::PathBuf, Stamp, Option<Loudness>)>,
    /// 재고 있는 것과 그만두게 하는 것. 한 번에 하나만 잰다
    measuring: Option<(std::path::PathBuf, Arc<AtomicI32>)>,
    /// 이 차례(turn)의 소리 크기를 천천히 바꾸는 중
    easing: Option<u64>,
    /// 서버의 영상을 재생하면서 들은 크기
    heard: Heard,
    /// 전에 볼 때 들은 것
    before: Option<Measured>,
    /// 서버의 영상에 지금 준 dB 와 그때, 그리고 무엇에(turn, 목표) 맞추고 있나
    gain: f64,
    gained: Instant,
    fitting: Option<(u64, f64)>,
}
impl Drop for Inner {
    fn drop(&mut self) {
        self.stop_measuring();
    }
}

/// 0 이상 n 미만
fn random(n: usize) -> usize {
    use std::hash::{BuildHasher, Hasher};
    (std::collections::hash_map::RandomState::new().build_hasher().finish() % n.max(1) as u64) as usize
}
fn mixed(n: usize) -> Vec<usize> {
    let mut v: Vec<_> = (0..n).collect();
    for i in (1..n).rev() {
        v.swap(i, random(i + 1));
    }
    v
}

const SAVE_EVERY: Duration = Duration::from_secs(10);

/// 실시간 재연결의 때. 시험에서는 짧게 바꾼다
#[derive(Clone, Copy)]
struct Pace {
    /// 첫 재연결까지. 그 뒤로 두 배씩, 30 배까지
    first: Duration,
    /// 화면이 이만큼 멎어 있으면 끊긴 것으로 본다
    frozen: Duration,
    /// 열기가 이만큼 걸리면 실패로 본다
    opening: Duration,
    /// 서버의 영상이 이만큼(초) 남기고 끝나면 끊긴 것으로 본다
    left: f64,
}
const PACE: Pace = Pace { first: Duration::from_secs(1), frozen: Duration::from_secs(8), opening: Duration::from_secs(20), left: 5.0 };
/// 한 번도 연결되지 않은 것은 이만큼만 해 본다 — 주소가 틀렸을 때 끝없이 두드리지 않게
const TRIES_AT_FIRST: u32 = 3;

/// 보던 서버의 영상이 끊겼을 때 다시 해 보는 횟수. 30 초 간격까지 벌어지므로 10 분쯤이다
const TRIES_WHEN_LOST: u32 = 22;

/// 서버의 영상을 보다가 끊겼다. 보던 자리부터 다시 연다
struct Lost {
    at: f64,
    attempt: u32,
    /// 다시 열렸는데도 나아가지 못한 횟수 — 끊긴 것이 아니라 원래 거기까지인 파일이다
    stuck: u32,
    retry_at: Option<Instant>,
}

/// 실시간 하나의 상태
struct Live {
    pace: Pace,
    paused: bool,
    connected: bool,
    /// 연 뒤 첫 그림을 기다린다 — 키프레임 간격만큼 걸릴 수 있다
    waiting: bool,
    attempt: u32,
    retry_at: Option<Instant>,
    /// 마지막으로 그림이 나아간 때(열기 시작한 때)
    moved: Instant,
    since: Instant,
}
impl Live {
    fn new(pace: Pace) -> Self {
        let now = Instant::now();
        Self { pace, paused: false, connected: false, waiting: true, attempt: 0, retry_at: None, moved: now, since: now }
    }
}

impl Player {
    /// 엔진을 못 만들어도 켜진다. 그 이유는 명령을 부를 때 돌려준다
    pub fn new(paths: AppPaths, make: impl Fn(&str, EventSink) -> Result<Box<dyn MediaEngine>, PlayError> + Send + Sync + 'static, source: Arc<dyn Source>, notify: Notify) -> Self {
        // 엔진의 스레드에서 바로 다음 영상을 열면 서로 기다릴 수 있어, 받아 적기만 하고 따로 처리한다
        let (tx, rx) = channel();
        let said = Arc::new(Mutex::new(vec![]));
        let notify: Notify = {
            let said = said.clone();
            Arc::new(move |u| {
                keep(&mut said.lock().unwrap(), &u);
                notify(u)
            })
        };
        let settings = Settings::load(&paths);
        let engine = ready(&make, &settings.preferences.engine, sink(&tx, 0), &settings);
        let history = History::load(&paths);
        history.sweep(&paths);
        let inner = Arc::new_cyclic(|me| Mutex::new(Inner {
            engine,
            engine_no: 0,
            state: State::Idle,
            notify,
            said,
            history,
            paths,
            settings,
            list: vec![],
            current: None,
            switching: false,
            played: false,
            position: 0.0,
            duration: None,
            saved_at: Instant::now(),
            subtitle_delay: 0.0,
            subtitles: vec![],
            chose: false,
            subtitles_off: false,
            choice: None,
            want: None,
            tracks: vec![],
            order: vec![],
            duds: 0,
            began: Instant::now(),
            turn: 0,
            source: source.clone(),
            me: me.clone(),
            dirty: false,
            pace: PACE,
            live: None,
            lost: None,
            loudness: vec![],
            measuring: None,
            easing: None,
            heard: Heard::default(),
            before: None,
            gain: 0.0,
            gained: Instant::now(),
            fitting: None,
        }));
        let weak = Arc::downgrade(&inner);
        std::thread::Builder::new().name("player".into()).spawn(move || pump(rx, weak)).expect("스레드를 만들지 못함");
        Self { inner, make: Box::new(make), events: Mutex::new(tx), changing: Mutex::new(()), source }
    }

    /// 엔진을 바꾸고 보던 것을 보던 자리부터 이어 연다. 새 엔진을 못 만들면 쓰던 것을 그대로 둔다.
    /// `show` 는 새 엔진의 영상을 화면에 붙인다 — 화면 스레드를 기다려도 되게 잠그지 않은 채로 부른다
    pub fn switch(&self, name: &str, show: impl FnOnce(VideoOutput) -> Result<(), PlayError>) -> Result<(), PlayError> {
        let _one = self.changing.lock().unwrap();
        let (no, settings) = {
            let g = self.lock();
            (g.engine_no + 1, g.settings.clone())
        };
        let mut new = ready(&*self.make, name, sink(&self.events.lock().unwrap(), no), &settings)?;
        let video = new.take_video();
        let mut g = self.lock();
        g.remember();
        let at = if g.seeks() { g.lost.as_ref().map_or(g.position, |l| l.at) } else { g.remembered() };
        let state = std::mem::replace(&mut g.state, State::Idle);
        g.engine_no = no;
        (g.lost, g.turn) = (None, g.turn + 1); // 찾던 자막이 새 엔진에 끼어들지 않게
        let old = std::mem::replace(&mut g.engine, Ok(new));
        (g.settings.preferences.engine, g.settings.chose_engine) = (name.into(), true);
        g.save();
        (g.notify)(Update::Engine(Event::Tracks(vec![])));
        drop(g);
        drop(old); // 잠그지 않은 채로 닫는다
        if let Some(Err(e)) = video.map(show) {
            self.disable(e.clone());
            return Err(e);
        }
        self.lock().carry_on(state, at)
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

    /// 앱을 끝낼 때. 보던 자리를 남기고 엔진을 닫는다. 푸는 중에 프로그램이 끝나면 그래픽 드라이버(nvcuvid)가
    /// 자기를 치우다가 멈추거나 죽는다
    pub fn close(&self) {
        let _one = self.changing.lock().unwrap(); // 엔진을 바꾸는 중이면 다 바꾼 뒤에
        self.save();
        let mut g = self.lock();
        g.engine_no += 1; // 닫히면서 알리는 것이 남긴 자리를 바꾸지 않게
        g.stop_measuring();
        drop(g);
        self.disable(PlayError::new(ErrorKind::Engine, "끝내는 중"));
    }

    /// 목록을 갈아 끼우고 첫 번째부터 재생한다. 자막 파일이 섞여 있으면 첫 영상에, 자막뿐이면 보던 것에 붙인다
    pub fn open(&self, list: Vec<Media>) -> Result<(), PlayError> {
        let (subs, list): (Vec<_>, Vec<_>) = list.into_iter().partition(Media::is_subtitle);
        if list.is_empty() {
            return self.add_subtitles(subs);
        }
        self.open_at(list, 0)?;
        // 영상은 열렸으므로 자막 탓에 실패라고 하지 않는다. 재생이 시작된 뒤에 붙일 때처럼 알린다
        if let Err(e) = self.add_subtitles(subs) {
            (self.lock().notify)(Update::Engine(Event::Error(PlayError::new(ErrorKind::Subtitle, e.message))));
        }
        Ok(())
    }
    /// 지금 영상에 자막 파일을 붙이고 마지막 것을 고른다. 영상과 함께 기억한다
    pub fn add_subtitles(&self, list: Vec<Media>) -> Result<(), PlayError> {
        if list.is_empty() {
            return Ok(());
        }
        let mut g = self.lock();
        if g.current.is_none() {
            return Err(PlayError::new(ErrorKind::Subtitle, "먼저 영상을 여세요"));
        }
        if !g.played {
            g.subtitles = list; // 고른 것이 기억해 둔 것보다 먼저다
            (g.choice, g.want, g.chose) = (None, None, false);
            return Ok(());
        }
        let turn = g.turn;
        drop(g); // 서버에서 읽는 동안 막지 않는다
        let list: Vec<_> = list.into_iter().map(|m| (prepared(&*self.source, &m), m)).collect();
        let mut g = self.lock();
        if g.turn != turn {
            return Ok(()); // 그 사이 다른 영상으로 넘어갔다
        }
        for (parts, m) in list {
            g.attach(&parts, true)?;
            g.subtitles.push(m);
            (g.chose, g.subtitles_off) = (true, false);
            (g.choice, g.want) = (None, None); // 마지막에 붙인 것을 켜는 것은 subtitles 로 안다
        }
        g.remember();
        g.dirty = true;
        Ok(())
    }
    /// 보고 있는 것이 등록한 서버의 것이면 그 자리
    pub fn origin(&self) -> Option<Origin> {
        let g = self.lock();
        g.list.get(g.current?)?.origin.clone()
    }
    /// 보고 있는 파일의 폴더 — 자막을 고르는 창을 여기서 연다
    pub fn folder(&self) -> Option<std::path::PathBuf> {
        let g = self.lock();
        match &g.list.get(g.current?)?.location {
            Location::File(p) => std::path::absolute(p).ok()?.parent().map(Into::into),
            _ => None,
        }
    }
    pub fn open_at(&self, list: Vec<Media>, first: usize) -> Result<(), PlayError> {
        if list.is_empty() {
            return Ok(());
        }
        let mut g = self.lock();
        g.engine()?;
        g.remember();
        g.list = list;
        g.order.clear();
        g.current = None;
        g.play(first)
    }
    /// 보던 자리를 잊고 처음부터
    pub fn open_anew(&self, list: Vec<Media>, first: usize) -> Result<(), PlayError> {
        if let Some(m) = list.get(first) {
            let mut g = self.lock();
            g.remember(); // 지금 보는 것이 그것일 수도 있다
            g.history.rewind(m);
        }
        self.open_at(list, first)
    }
    /// 목록 뒤에 넣는다. 재생 중인 것이 없으면 바로 재생한다
    pub fn enqueue(&self, list: Vec<Media>) -> Result<(), PlayError> {
        if self.lock().current.is_none() {
            return self.open(list);
        }
        let (subs, list): (Vec<_>, Vec<_>) = list.into_iter().partition(Media::is_subtitle);
        let mut g = self.lock();
        g.list.extend(list);
        g.line_up();
        g.match_loudness(); // 다음 것이 생겼을 수 있다
        g.tell_list();
        drop(g);
        self.add_subtitles(subs)
    }
    pub fn play(&self, index: usize) -> Result<(), PlayError> {
        let mut g = self.lock();
        g.remember();
        g.cut_in(index);
        g.play(index)
    }
    /// 다음(+1)·이전(-1). 목록의 끝에서는 반대쪽으로 돈다
    pub fn step(&self, by: isize) -> Result<(), PlayError> {
        let mut g = self.lock();
        let Some(now) = g.current else { return Ok(()) };
        let to = g.beyond(by).unwrap_or_else(|| g.new_round());
        // 하나뿐이면 처음부터. 이어보기 자리에서 다시 열지 않게 옮기기만 한다
        if to == now && g.played && matches!(g.state, State::Playing | State::Paused | State::Buffering) {
            return g.engine()?.seek(0.0);
        }
        g.remember();
        g.play(to)
    }
    pub fn stop(&self) -> Result<(), PlayError> {
        let mut g = self.lock();
        g.remember();
        g.list.clear();
        g.order.clear();
        g.current = None;
        g.lost = None;
        g.turn += 1;
        g.live = None;
        g.match_loudness();
        g.tell_list();
        g.engine()?.stop()
    }
    pub fn pause(&self, paused: bool) -> Result<(), PlayError> {
        let mut g = self.lock();
        if let Some(l) = &mut g.live {
            l.paused = paused;
            l.retry_at = None;
            if !paused {
                return g.reopen(); // 멈춘 때가 아니라 지금을 보여 준다
            }
        }
        if g.switching && g.lost.is_some() {
            if !paused {
                return g.resume_lost();
            }
            g.lost.iter_mut().for_each(|l| l.retry_at = None);
            (g.notify)(Update::Engine(Event::State(State::Paused)));
        }
        g.engine()?.set_paused(paused)
    }
    pub fn seek(&self, seconds: f64) -> Result<(), PlayError> {
        let mut g = self.lock();
        if g.switching {
            if let Some(l) = &mut g.lost {
                l.at = seconds.max(0.0); // 끊긴 동안이면 다시 열 자리만 옮긴다
                return Ok(());
            }
        }
        g.engine()?.seek(seconds)
    }
    pub fn fit(&self, fit: Fit) -> Result<(), PlayError> {
        self.lock().engine()?.set_fit(fit)
    }
    pub fn speed(&self, speed: f64) -> Result<(), PlayError> {
        self.lock().engine()?.set_speed(speed)
    }
    pub fn track(&self, kind: TrackKind, id: Option<i64>) -> Result<(), PlayError> {
        let mut g = self.lock();
        g.engine()?.select_track(kind, id)?;
        if kind == TrackKind::Subtitle {
            (g.chose, g.subtitles_off) = (true, id.is_none());
            (g.choice, g.want) = (Choice::of(&g.tracks, id), None);
            // 따로 붙인 것을 골랐으면 다음에 그것을 붙이게
            if let Some(Choice::Track { title: Some(t), .. }) = &g.choice {
                if let Some(i) = g.subtitles.iter().position(|m| m.display_name() == *t) {
                    let m = g.subtitles.remove(i);
                    g.subtitles.push(m);
                }
            }
            g.remember();
            g.dirty = true;
        }
        Ok(())
    }
    pub fn subtitle_inset(&self, fraction: f64) -> Result<(), PlayError> {
        self.lock().engine()?.set_subtitle_inset(fraction)
    }
    pub fn preferences(&self) -> Preferences {
        self.lock().settings.preferences.clone()
    }
    /// 바로 적용하고 저장한다. 실제로 쓴 값을 돌려준다
    pub fn set_preferences(&self, p: Preferences) -> Result<Preferences, PlayError> {
        let (mut g, mut p) = (self.lock(), p.sane());
        p.engine = g.settings.preferences.engine.clone();
        let mixed = g.settings.preferences.shuffle != p.shuffle;
        g.settings.preferences = p.clone();
        g.save();
        if mixed {
            g.line_up();
            g.tell_list();
        }
        if let Ok(e) = g.engine() {
            e.configure(&p.options())?;
        }
        // 증폭을 껐으면 원래 크기로
        if g.settings.volume > p.loudest() {
            let v = p.loudest();
            g.settings.volume = v;
            if let Ok(e) = g.engine() {
                let _ = e.set_volume(v);
            }
        }
        g.match_loudness();
        Ok(p)
    }
    /// 재생 중인 것의 이름과 자리, 파일에 적힌 것. 튼 것이 없거나 아직 열지 못했으면 None
    pub fn details(&self) -> Option<Details> {
        let mut g = self.lock();
        let m = g.list.get(g.current?)?.clone();
        Some(Details { name: m.display_name(), place: m.place(), media: g.engine().ok()?.details()? })
    }
    /// 지금 엔진으로 고를 수 있는 소리 장치. 고르는 것은 [`Preferences::audio_device`]
    pub fn audio_devices(&self) -> Vec<AudioDevice> {
        self.lock().engine().map_or(vec![], |e| e.audio_devices())
    }
    /// 소리(모든 영상)나 자막(이 영상)을 늦추는 초. 음수 = 앞당김. 실제로 쓴 값을 돌려준다
    pub fn delay(&self, kind: TrackKind, seconds: f64) -> Result<f64, PlayError> {
        let mut g = self.lock();
        let s = delay(seconds, if kind == TrackKind::Audio { MAX_AUDIO_DELAY } else { MAX_SUBTITLE_DELAY });
        g.engine()?.set_delay(kind, s)?;
        if kind == TrackKind::Audio {
            g.settings.audio_delay = s;
        } else {
            g.subtitle_delay = s;
            g.remember();
        }
        g.dirty = true;
        Ok(s)
    }
    pub fn volume(&self, volume: f64) -> Result<(), PlayError> {
        let mut g = self.lock();
        let volume = volume.clamp(0.0, g.settings.preferences.loudest());
        g.engine()?.set_volume(volume)?;
        g.settings.volume = volume;
        g.dirty = true; // 끌 때마다 쓰지 않고 묶어서 저장한다
        Ok(())
    }

    pub fn recent(&self, n: usize) -> Vec<Recent> {
        self.lock().history.recent(n, false)
    }
    /// 보다 만 것. 97% 를 넘겨 본 것은 빠진다
    pub fn unfinished(&self, n: usize) -> Vec<Recent> {
        self.lock().history.recent(n, true)
    }
    /// 마지막으로 본 장면(JPEG). 없으면 빈 것
    pub fn still(&self, id: u64) -> Vec<u8> {
        let paths = self.lock().paths.clone();
        crate::store::still(&paths, id)
    }
    /// `anew` 면 보던 자리를 잊고 처음부터
    pub fn open_recent(&self, index: usize, anew: bool) -> Result<(), PlayError> {
        let m = self.lock().history.media(index).ok_or(PlayError::new(ErrorKind::Open, "기록에 없음"))?;
        let m = match &m.origin {
            Some(o) => self.source.media(o)?, // 네트워크를 쓸 수 있어 잠그지 않고
            None => m,
        };
        if anew { self.open_anew(vec![m], 0) } else { self.open(vec![m]) }
    }
    /// 최근 본 것에서만 지운다. `index` 가 없으면 모두
    pub fn hide_recent(&self, index: Option<usize>) {
        let mut g = self.lock();
        g.history.hide(index);
        g.save();
        g.history.sweep(&g.paths);
    }
    pub fn clear_history(&self) {
        let mut g = self.lock();
        g.history.clear();
        g.save();
        g.history.sweep(&g.paths);
    }
    /// 지금 목록과 음량을 다시 알린다(화면이 새로 떴을 때)
    pub fn refresh(&self) {
        let g = self.lock();
        let said = g.said.lock().unwrap().clone();
        for u in said {
            (g.notify)(u);
        }
        g.tell_list();
    }
    /// 앱을 끄기 전에 부른다
    pub fn save(&self) {
        self.lock().remember();
        self.lock().save();
    }
}

/// 화면이 다시 물으면 알려 줄 것을 적어 둔다. 상태가 맨 앞이다 — 화면은 여는 중이 되면 나머지를 지운다
fn keep(said: &mut Vec<Update>, u: &Update) {
    let Update::Engine(e) = u else { return };
    match e {
        Event::Error(_) => return,
        Event::State(State::Opening | State::Idle) => said.clear(),
        _ => {}
    }
    let kind = std::mem::discriminant(e);
    let old = said.iter_mut().find(|x| matches!(x, Update::Engine(x) if std::mem::discriminant(x) == kind));
    match (old, e) {
        (Some(x), _) => *x = u.clone(),
        (None, Event::State(_)) => said.insert(0, u.clone()),
        (None, _) => said.push(u.clone()),
    }
}
fn sink(tx: &Sender<(u64, Event)>, no: u64) -> EventSink {
    let tx = Mutex::new(tx.clone());
    Arc::new(move |e| {
        let _ = tx.lock().unwrap().send((no, e));
    })
}
/// 만들고 설정을 입힌다
fn ready(make: &Make, name: &str, sink: EventSink, settings: &Settings) -> Result<Box<dyn MediaEngine>, PlayError> {
    let mut e = make(name, sink)?;
    if e.capabilities().audio {
        let _ = e.set_volume(settings.volume);
    }
    if let Err(e) = e.configure(&settings.preferences.options()) {
        eprintln!("설정을 적용하지 못함: {e}");
    }
    Ok(e)
}

impl Inner {
    fn seeks(&self) -> bool {
        self.engine.as_ref().is_ok_and(|e| e.capabilities().seek)
    }
    /// 지금 것을 전에 어디까지 봤나
    fn remembered(&self) -> f64 {
        self.current.map_or(0.0, |i| self.history.resume(&self.list[i]))
    }
    /// 엔진을 바꾼 뒤, 보던 것을 앞의 상태로 다시 연다
    fn carry_on(&mut self, state: State, at: f64) -> Result<(), PlayError> {
        let Some(m) = self.current.map(|i| self.list[i].clone()) else { return Ok(()) };
        if self.live.as_ref().is_some_and(|l| l.paused) || state == State::Idle {
            return Ok(()); // 멈춘 실시간은 다시 볼 때 연다
        }
        let (audio, sub) = (self.settings.audio_delay, self.subtitle_delay);
        let ended = state == State::Ended;
        let at = if ended || self.live.is_some() { 0.0 } else { at };
        (self.switching, self.played, self.position, self.state) = (true, false, at, State::Opening);
        self.recall();
        self.match_loudness();
        let e = self.engine()?;
        if e.capabilities().delay {
            e.set_delay(TrackKind::Subtitle, sub)?;
            e.set_delay(TrackKind::Audio, audio)?;
        }
        e.open(&m, at)?;
        if ended || state == State::Paused {
            e.set_paused(true)?;
        }
        Ok(())
    }
    fn engine(&mut self) -> Result<&mut Box<dyn MediaEngine>, PlayError> {
        self.engine.as_mut().map_err(|e| e.clone())
    }
    fn neighbor(&self, by: isize) -> Option<usize> {
        let now = self.current?;
        match self.order.iter().position(|i| *i == now) {
            Some(at) => self.order.get(at.checked_add_signed(by)?).copied(),
            None => now.checked_add_signed(by).filter(|i| *i < self.list.len()),
        }
    }
    /// [`Self::neighbor`] 와 같되 끝에서는 반대쪽. 섞은 것을 다 봤으면 None — 새로 섞는다
    fn beyond(&self, by: isize) -> Option<usize> {
        let now = self.current?;
        if let Some(i) = self.neighbor(by) {
            return Some(i);
        }
        match (self.order.len(), by > 0) {
            (0, _) => Some((now as isize + by).rem_euclid(self.list.len() as isize) as usize),
            (1, _) => Some(now),
            (_, true) => None,
            (_, false) => self.order.last().copied(),
        }
    }
    /// 설정이나 목록이 바뀐 뒤 볼 차례를 맞춘다. 지금 것이 맨 앞이고, 나중에 넣은 것은 남은 것 사이에 섞는다
    fn line_up(&mut self) {
        if !self.settings.preferences.shuffle {
            return self.order.clear();
        }
        if self.order.is_empty() {
            self.order = mixed(self.list.len());
            if let Some(at) = self.order.iter().position(|i| Some(*i) == self.current) {
                self.order.swap(0, at);
            }
        }
        let after = self.order.iter().position(|i| Some(*i) == self.current).map_or(0, |i| i + 1);
        for i in self.order.len()..self.list.len() {
            let at = after + random(self.order.len() - after + 1);
            self.order.insert(at, i);
        }
    }
    /// 목록에서 직접 고른 것을 지금 것의 바로 뒤로 — 아직 안 본 것을 건너뛰지 않게
    fn cut_in(&mut self, index: usize) {
        if Some(index) == self.current || !self.order.contains(&index) {
            return;
        }
        self.order.retain(|i| *i != index);
        let at = self.order.iter().position(|i| Some(*i) == self.current).map_or(0, |i| i + 1);
        self.order.insert(at, index);
    }
    /// 다음 바퀴의 첫 것. 섞었으면 새로 섞고, 방금 본 것이 바로 또 나오지 않게 한다
    fn new_round(&mut self) -> usize {
        if self.order.is_empty() {
            return 0;
        }
        self.order = mixed(self.list.len());
        let last = self.order.len() - 1;
        if Some(self.order[0]) == self.current {
            self.order.swap(0, last);
        }
        self.order[0]
    }
    /// 끝났거나 못 열었을 때 이어서 할 일
    fn go_on(&mut self, ended: bool) -> Result<(), PlayError> {
        // 틀자마자 끝나는 것도 못 여는 것으로 친다
        let dud = !self.played || self.began.elapsed() < Duration::from_millis(300);
        self.duds = if dud { self.duds + 1 } else { 0 };
        let (p, now) = (&self.settings.preferences, self.current);
        let (all, one) = (p.repeat == "all", p.repeat == "one");
        if now.is_none() || (one && (dud || !ended)) || (all && self.duds >= self.list.len()) || !(all || one || p.autoplay_next) {
            return Ok(());
        }
        let to = match self.neighbor(1) {
            _ if one => now,
            None if all => Some(self.new_round()),
            to => to,
        };
        match to {
            // 다시 열지 않는다 — 고른 자막과 소리가 그대로 남는다
            Some(i) if ended && Some(i) == now && self.seeks() => {
                (self.position, self.began) = (0.0, Instant::now());
                let e = self.engine()?;
                e.seek(0.0)?;
                e.set_paused(false)
            }
            Some(i) => self.play(i),
            None => Ok(()),
        }
    }
    fn play(&mut self, index: usize) -> Result<(), PlayError> {
        let m = self.list.get(index).cloned().ok_or(PlayError::new(ErrorKind::Open, "목록에 없음"))?;
        let start = if self.settings.preferences.resume { self.history.resume(&m) } else { 0.0 };
        self.current = Some(index);
        self.began = Instant::now();
        self.line_up();
        (self.switching, self.played, self.position, self.duration, self.state) = (true, false, start, None, State::Opening);
        self.lost = None;
        self.live = m.is_live().then(|| Live::new(self.pace));
        self.subtitle_delay = self.history.subtitle_delay(&m);
        self.subtitles = self.history.subtitle(&m).into_iter().collect();
        self.choice = self.history.choice(&m);
        self.recall();
        self.turn += 1;
        (self.heard, self.before) = (Heard::default(), self.history.loudness(&m).filter(|x| x.heard.is_some()));
        self.tell_list();
        let (sub, audio) = (self.subtitle_delay, self.settings.audio_delay);
        self.match_loudness();
        let e = self.engine()?;
        if e.capabilities().delay {
            e.set_delay(TrackKind::Subtitle, sub)?;
            e.set_delay(TrackKind::Audio, audio)?;
        }
        e.open(&m, start)
    }
    /// 지금 것의 소리 크기를 다른 영상과 맞추고, 아직 모르면 뒤에서 잰다. 다음 것도 미리 재 둔다
    fn match_loudness(&mut self) {
        let on = self.settings.preferences.matches();
        let meter = match self.engine() {
            Ok(e) if e.capabilities().match_loudness => e.meter(),
            _ => return,
        };
        let now = self.current.filter(|_| on).and_then(|i| self.list.get(i)).cloned();
        let target = self.settings.preferences.loudness_target;
        let gain = if on && self.streamed() {
            // 서서히 바꾸던 것은 영상이나 목표가 바뀔 때만 한 번에 맞춘다
            if self.fitting != Some((self.turn, target)) {
                (self.fitting, self.gain) = (Some((self.turn, target)), self.goal());
            }
            self.gain
        } else {
            self.fitting = None;
            now.as_ref().and_then(|m| self.known(m, Stamp::of(m)?)?).map_or(0.0, |l| l.gain(target))
        };
        // 천천히 바꾸는 중에 목록이 바뀌었다고 한 번에 바꾸면 소리가 튄다
        if !on || self.easing != Some(self.turn) {
            if let Ok(e) = self.engine() {
                let _ = e.set_gain(gain);
            }
        }
        let next = self.neighbor(1).filter(|_| on).and_then(|i| self.list.get(i)).cloned();
        let want = [now, next].into_iter().flatten().find_map(|m| {
            let (Location::File(p), s) = (m.location.clone(), Stamp::of(&m)?) else { return None };
            self.known(&m, s).is_none().then_some((m, p, s))
        });
        let (Some((m, path, file)), Some(meter)) = (want, meter) else { return self.stop_measuring() };
        if self.measuring.as_ref().is_some_and(|x| x.0 == path) {
            return;
        }
        self.stop_measuring();
        let (me, stop) = (self.me.clone(), Arc::new(AtomicI32::new(0)));
        self.measuring = Some((path.clone(), stop.clone()));
        let work = move || {
            let found = meter(&m, &stop);
            let Some(i) = me.upgrade() else { return };
            let mut g = i.lock().unwrap();
            if stop.load(Ordering::SeqCst) != 0 {
                return; // 그 사이 필요 없어졌다
            }
            g.measuring = None;
            g.loudness.push((path, file, found));
            // 듣고 있던 것이면 1초에 걸쳐 바꾼다
            let turn = g.turn;
            let gain = found.map_or(0.0, |l| l.gain(g.settings.preferences.loudness_target));
            if gain != 0.0 && g.current.is_some_and(|i| g.list[i].location == m.location) {
                g.easing = Some(turn);
                for n in 1..20 {
                    if let Ok(e) = g.engine() {
                        let _ = e.set_gain(gain * n as f64 / 20.0);
                    }
                    drop(g);
                    std::thread::sleep(Duration::from_millis(50));
                    g = i.lock().unwrap();
                    if g.turn != turn || !g.settings.preferences.matches() {
                        break;
                    }
                }
                if g.easing == Some(turn) {
                    g.easing = None;
                }
            }
            g.match_loudness();
        };
        if let Err(e) = std::thread::Builder::new().name("loudness".into()).spawn(work) {
            self.measuring = None;
            eprintln!("소리 크기를 재지 못함: {e}");
        }
    }
    /// 지금 것이 서버의 영상인가 — 재생하면서 잰다
    fn streamed(&self) -> bool {
        self.current.and_then(|i| self.list.get(i)).is_some_and(|m| matches!(m.location, Location::Http(_)))
    }
    /// 서버의 영상에서 지금까지 들은 크기와 들은 초. 전에 더 오래 들었으면 그때의 것
    fn listened(&self) -> Option<(Loudness, f64)> {
        let enough = self.duration.map_or(3.0, |d| (d / 2.0).min(3.0));
        let now = self.heard.loudness(enough).map(|l| (l, self.heard.seconds()));
        let before = self.before.and_then(|b| Some((b.loudness, b.heard?)));
        let (Some(a), Some(b)) = (now, before) else { return now.or(before) };
        let peak = a.0.peak.max(b.0.peak);
        let (l, seconds) = if a.1 >= b.1 { a } else { b };
        Some((Loudness { peak, ..l }, seconds))
    }
    fn goal(&self) -> f64 {
        self.listened().map_or(0.0, |(l, _)| l.gain(self.settings.preferences.loudness_target))
    }
    /// 서버의 영상에서 소리를 들을 때마다. 뒤에 무엇이 올지 모르므로 천천히 키우고, 줄일 때는 조금 빠르게 한다
    fn hear(&mut self, at: f64, lufs: f64, peak: f64) {
        if !self.streamed() || !self.settings.preferences.matches() {
            return;
        }
        self.heard.add(at, lufs, peak);
        let past = std::mem::replace(&mut self.gained, Instant::now()).elapsed().as_secs_f64().min(0.5);
        let mut to = self.goal().clamp(self.gain - 3.0 * past, self.gain + past);
        if to > 0.0 {
            to = to.min((-1.0 - peak).max(0.0)); // 키운 소리가 찢어질 참이면 바로 줄인다
        }
        if (to - self.gain).abs() > 0.01 {
            self.gain = to;
            if let Ok(e) = self.engine() {
                let _ = e.set_gain(to);
            }
        }
    }
    /// 이미 잰 것. Some(None) = 잴 수 없는 것
    fn known(&self, m: &Media, file: Stamp) -> Option<Option<Loudness>> {
        let Location::File(p) = &m.location else { return None };
        let here = self.loudness.iter().rev().find(|x| x.0 == *p && x.1 == file).map(|x| x.2);
        here.or_else(|| self.history.loudness(m).filter(|x| x.file == file).map(|x| Some(x.loudness)))
    }
    fn stop_measuring(&mut self) {
        if let Some((_, stop)) = self.measuring.take() {
            stop.store(1, Ordering::SeqCst);
        }
    }
    /// 영상을 열기 직전에. 이 영상에서 골랐던 자막을 다시 켤 준비를 한다
    fn recall(&mut self) {
        // 꺼 둔 것은 다음 영상에도 이어지지만, 따로 붙였던 자막이 있으면 그것을 켠다
        let off = self.subtitles_off && self.subtitles.is_empty();
        self.want = self.choice.clone().or(off.then_some(Choice::Off));
        self.chose = self.want == Some(Choice::Off);
        self.tracks.clear();
    }
    /// 골랐던 자막이 나타났으면 켠다
    fn restore(&mut self) {
        let shown = self.tracks.iter().find(|t| t.kind == TrackKind::Subtitle && t.selected).map(|t| t.id);
        let to = match &self.want {
            None => return,
            Some(Choice::Off) if shown.is_none() => return, // 파일에 든 것이 나중에 켜질 수 있다
            Some(Choice::Off) => None,
            Some(c) => match c.find(&self.tracks) {
                Some(id) => Some(id),
                None => return,
            },
        };
        (self.want, self.chose) = (None, true);
        if to != shown {
            if let Err(e) = self.engine().and_then(|e| e.select_track(TrackKind::Subtitle, to)) {
                eprintln!("골랐던 자막을 켜지 못함: {}", e.message);
            }
        }
    }
    /// 자막 하나를 붙인다. 언어가 여럿이면 첫 번째만 고르고 나머지는 붙여만 둔다
    fn attach(&mut self, parts: &[Media], select: bool) -> Result<(), PlayError> {
        let e = self.engine()?;
        for (i, m) in parts.iter().enumerate() {
            e.add_subtitle(m, select && i == 0)?;
        }
        Ok(())
    }
    /// 자막을 뒤에서 붙인다 — 서버에 있는 기억해 둔 것(`kept`)과, 영상 옆에 있는 것
    fn fetch_subtitles(&mut self, kept: Vec<Media>) {
        let video = self.current.map(|i| self.list[i].clone()).filter(|m| m.origin.is_some() || matches!(m.location, Location::File(_)));
        if (video.is_none() && kept.is_empty()) || !self.engine().is_ok_and(|e| e.capabilities().external_subtitles) {
            return;
        }
        self.subtitles.extend(kept.iter().cloned()); // 찾는 동안 기록하더라도 잊지 않게
        let (me, source, turn) = (self.me.clone(), self.source.clone(), self.turn);
        let work = move || {
            let still = |f: &mut dyn FnMut(&mut Inner)| me.upgrade().is_some_and(|i| {
                let mut g = i.lock().unwrap();
                let same = g.turn == turn;
                if same {
                    f(&mut g);
                }
                same
            });
            for m in &kept {
                let real = m.origin.as_ref().map_or_else(|| Ok(m.clone()), |o| source.media(o)).map(|m| prepared(&*source, &m));
                let ok = still(&mut |g| {
                    let select = !g.chose;
                    if let Err(e) = real.clone().and_then(|p| g.attach(&p, select)) {
                        g.subtitles.retain(|x| x.origin != m.origin);
                        (g.notify)(Update::Engine(Event::Error(PlayError::new(ErrorKind::Subtitle, e.message))));
                    }
                });
                if !ok {
                    return;
                }
            }
            // 스스로 찾은 것이라 안 되더라도 알리지 않는다
            let beside = match video.as_ref().map(|v| (&v.origin, &v.location)) {
                Some((Some(o), _)) => source.subtitles(o).unwrap_or_default(),
                Some((_, Location::File(p))) => beside_file(p),
                _ => vec![],
            };
            for m in beside {
                let parts = prepared(&*source, &m);
                let ok = still(&mut |g| {
                    if g.subtitles.iter().any(|x| same(x, &m)) {
                        return;
                    }
                    let select = !g.chose && !g.subtitles_off && g.subtitles.is_empty();
                    if g.attach(&parts, select).is_ok() && select {
                        g.chose = true; // 다음 것부터는 붙여만 둔다
                    }
                });
                if !ok {
                    return;
                }
            }
        };
        if let Err(e) = std::thread::Builder::new().name("subtitles".into()).spawn(work) {
            eprintln!("자막을 찾지 못함: {e}");
        }
    }
    /// 실시간을 다시 연다
    fn reopen(&mut self) -> Result<(), PlayError> {
        let Some(m) = self.current.and_then(|i| self.list.get(i)).cloned() else { return Ok(()) };
        self.switching = true;
        if let Some(l) = &mut self.live {
            (l.retry_at, l.moved, l.waiting) = (None, Instant::now(), true);
        }
        self.engine()?.open(&m, 0.0)
    }
    /// 실시간이 끊겼다. 다시 해 볼 것이면 때를 정하고 true
    fn retry_later(&mut self, auth: bool) -> bool {
        let Some(l) = &mut self.live else { return false };
        // 계정이 틀렸으면 다시 하지 않는다 — 여러 번 틀리면 잠그는 카메라가 있다
        if auth || (!l.connected && l.attempt >= TRIES_AT_FIRST) {
            return false;
        }
        if !l.waiting && l.since.elapsed() >= l.pace.first * 10 {
            l.attempt = 0; // 한동안 잘 나왔다
        }
        let wait = l.pace.first * (1 << l.attempt.min(5)).min(30);
        l.attempt += 1;
        l.retry_at = Some(Instant::now() + wait);
        let u = PlaylistUpdate::Retry { attempt: l.attempt, seconds: wait.as_secs_f64() };
        self.switching = true; // 다시 열 때까지 오는 것은 끊긴 것의 뒤처리다
        (self.notify)(Update::Playlist(u));
        true
    }
    /// 서버의 영상이 끝나거나 오류가 났다. 연결이 끊긴 것이면 다시 열 때를 정하고 true
    fn lose(&mut self, e: &Event) -> bool {
        let remote = self.current.and_then(|i| self.list.get(i)).is_some_and(|m| matches!(m.location, Location::Http(_)));
        let short = self.duration.is_some_and(|d| d - self.position > self.pace.left);
        let cut = match e {
            Event::State(State::Ended) => short,
            // 처음부터 못 여는 것은 끊긴 것이 아니다
            Event::Error(e) => (self.played || self.lost.is_some()) && matches!(e.kind, ErrorKind::Open | ErrorKind::Format),
            _ => false,
        };
        if !remote || !cut || !self.seeks() {
            return false;
        }
        self.remember();
        let opened = !matches!(e, Event::Error(e) if e.kind == ErrorKind::Open);
        let mut l = self.lost.take().unwrap_or(Lost { at: self.position, attempt: 0, stuck: 0, retry_at: None });
        if l.attempt > 0 && opened {
            l.stuck = if self.position > l.at + 1.0 { 0 } else { l.stuck + 1 };
        }
        if l.stuck >= 2 || l.attempt >= TRIES_WHEN_LOST {
            return false;
        }
        l.at = self.position;
        let wait = self.pace.first * (1 << l.attempt.min(5)).min(30);
        (l.attempt, l.retry_at) = (l.attempt + 1, Some(Instant::now() + wait));
        let u = PlaylistUpdate::Retry { attempt: l.attempt, seconds: wait.as_secs_f64() };
        (self.lost, self.switching) = (Some(l), true);
        (self.notify)(Update::Playlist(u));
        true
    }
    fn resume_lost(&mut self) -> Result<(), PlayError> {
        let (Some(l), Some(m)) = (&mut self.lost, self.current.and_then(|i| self.list.get(i)).cloned()) else { return Ok(()) };
        l.retry_at = None;
        let at = l.at;
        // 새로 연 것이라 자막도 다시 붙인다
        (self.switching, self.played, self.position, self.turn) = (true, false, at, self.turn + 1);
        self.recall();
        self.engine()?.open(&m, at)
    }
    /// 다시 열 때가 됐는지. 실시간이면 화면이 멎었는지도
    fn tick(&mut self) {
        if self.lost.as_ref().and_then(|l| l.retry_at).is_some_and(|t| Instant::now() >= t) {
            if let Err(e) = self.resume_lost() {
                (self.notify)(Update::Engine(Event::Error(e)));
            }
        }
        let Some(l) = &self.live else { return };
        if l.paused {
            return;
        }
        let limit = if l.waiting { l.pace.opening } else { l.pace.frozen };
        match l.retry_at {
            Some(t) if Instant::now() >= t => {
                if let Err(e) = self.reopen() {
                    (self.notify)(Update::Engine(Event::Error(e)));
                }
            }
            None if self.current.is_some() && l.moved.elapsed() >= limit => {
                if !self.retry_later(false) {
                    self.give_up(PlayError::new(ErrorKind::Open, "응답이 없음"));
                }
            }
            _ => {}
        }
    }
    fn give_up(&mut self, e: PlayError) {
        (self.live, self.switching) = (None, false);
        (self.notify)(Update::Engine(Event::Error(e)));
        if let Ok(e) = self.engine() {
            let _ = e.stop();
        }
        (self.notify)(Update::Engine(Event::State(State::Idle)));
    }
    fn tell_list(&self) {
        let items = self.list.iter().map(|m| Item { name: m.display_name(), server: m.origin.is_some() }).collect();
        (self.notify)(Update::Playlist(PlaylistUpdate::Playlist { items, current: self.current, volume: self.settings.volume, live: self.live.is_some(), subtitle_delay: self.subtitle_delay, audio_delay: self.settings.audio_delay, prev: self.beyond(-1), next: self.beyond(1) }));
    }
    /// 보던 자리를 적는다. 아직 열리지 않은 것은 적지 않는다
    fn remember(&mut self) {
        if !self.settings.preferences.keep_history {
            return;
        }
        if let (Some(i), true) = (self.current, self.played) {
            let m = self.list[i].clone();
            // 늘 처음부터 재생하는 엔진이 전에 보던 자리를 지우지 않게
            let at = if self.seeks() { self.position } else { self.remembered() };
            let measured = if self.streamed() {
                // 조금 들은 것으로는 다음에 처음부터 맞출 만큼 알지 못한다
                self.listened().zip(self.duration).filter(|((_, s), d)| *s >= (d * 0.8).min(30.0)).map(|((loudness, s), d)| Measured { file: Stamp::lasting(d), loudness, heard: Some(s) })
            } else {
                Stamp::of(&m).and_then(|file| Some(Measured { file, loudness: self.known(&m, file)??, heard: None }))
            };
            self.history.record(&m, at, self.duration, self.subtitle_delay, self.subtitles.last(), self.choice.clone(), measured);
            // 캄캄한 장면에서 멈췄으면 앞서 남긴 것을 둔다
            if let Some(s) = self.engine().ok().and_then(|e| e.still()).filter(|s| !s.plain()) {
                if let Err(e) = self.history.picture(&self.paths, &m, &s) {
                    eprintln!("장면을 저장하지 못함: {e}");
                }
            }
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

    fn event(&mut self, no: u64, e: Event) {
        if no != self.engine_no {
            return;
        }
        if e == Event::State(State::Opening) {
            self.switching = false;
        }
        if self.switching {
            return; // 앞 영상의 것 — 새 영상의 자리로 적거나 목록을 넘기면 안 된다
        }
        if let Event::Heard { at, lufs, peak } = e {
            return self.hear(at, lufs, peak);
        }
        if let Event::State(s) = &e {
            self.state = *s;
        }
        if let Some(l) = &mut self.live {
            match &e {
                Event::Position(_) => {
                    l.moved = Instant::now();
                    if std::mem::replace(&mut l.waiting, false) {
                        (l.connected, l.since) = (true, l.moved);
                    }
                }
                Event::Duration(Some(_)) => return, // 지금까지 받은 길이일 뿐이다
                Event::Error(_) | Event::State(State::Ended) if l.paused => return, // 다시 볼 때 연다
                Event::Error(x) => {
                    let x = x.clone();
                    if !self.retry_later(x.kind == ErrorKind::Auth) {
                        self.give_up(x);
                    }
                    return;
                }
                Event::State(State::Ended) => {
                    if !self.retry_later(false) {
                        self.give_up(PlayError::new(ErrorKind::Open, "연결이 끊김"));
                    }
                    return;
                }
                _ => {}
            }
        }
        if self.lose(&e) {
            return;
        }
        let mut attach = false;
        match &e {
            Event::Position(p) => {
                self.position = *p;
                if self.lost.as_ref().is_some_and(|l| *p > l.at + 10.0) {
                    self.lost = None; // 다시 잘 나온다
                }
            }
            Event::Duration(d) => {
                self.duration = *d;
                if d.is_some_and(|d| self.before.is_some_and(|b| !b.file.lasts(d))) {
                    self.before = None; // 그 사이 다른 영상이 됐다
                }
            }
            Event::Tracks(t) => self.tracks = t.clone(),
            Event::State(State::Playing) if !std::mem::replace(&mut self.played, true) => attach = true,
            _ => {}
        }
        let (failed, ended) = (matches!(e, Event::Error(_)), e == Event::State(State::Ended));
        let settled = matches!(e, Event::State(State::Paused | State::Idle));
        let tracks = matches!(e, Event::Tracks(_));
        (self.notify)(Update::Engine(e));
        if tracks {
            self.restore();
        }
        if attach && self.engine().is_ok_and(|e| e.capabilities().external_subtitles) {
            let (far, near): (Vec<_>, Vec<_>) = std::mem::take(&mut self.subtitles).into_iter().partition(|m| m.origin.is_some());
            for m in near {
                let parts = prepared(&*self.source, &m);
                match self.attach(&parts, !self.chose) {
                    Ok(()) => self.subtitles.push(m),
                    Err(e) => (self.notify)(Update::Engine(Event::Error(e))), // 지웠거나 옮긴 자막은 잊는다
                }
            }
            self.fetch_subtitles(far);
        }
        if failed || ended {
            if ended {
                self.remember(); // 끝까지 봤으므로 다음에는 처음부터
            }
            if let Err(e) = self.go_on(ended) {
                (self.notify)(Update::Engine(Event::Error(e)));
            }
        } else if settled {
            self.remember();
            self.save();
        }
    }
}

/// 엔진의 알림을 차례로 처리하고, 재생 중에는 가끔 저장한다
fn pump(rx: Receiver<(u64, Event)>, inner: std::sync::Weak<Mutex<Inner>>) {
    let mut wait = SAVE_EVERY;
    loop {
        let e = rx.recv_timeout(wait);
        let Some(inner) = inner.upgrade() else { return };
        let mut g = inner.lock().unwrap();
        match e {
            Ok((no, e)) => g.event(no, e),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        g.tick();
        wait = if g.live.is_some() || g.lost.is_some() { (g.pace.first / 4).max(Duration::from_millis(5)) } else { SAVE_EVERY };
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
        let p = Player::new(paths.clone(), |_, s| Ok(Box::new(fake::FakeEngine::new(s))), Arc::new(Nas), Arc::new(move |u| drop(tx.lock().unwrap().send(u))));
        (p, rx)
    }
    /// 서버의 영상이 끝까지 가지 않고 끊기면 보던 자리부터 다시 열고, 다음 것으로 넘기지 않는다
    #[test]
    fn resumes_a_server_video_after_a_cut() {
        let quick = Pace { first: Duration::from_millis(40), frozen: Duration::from_secs(9), opening: Duration::from_secs(9), left: 0.5 };
        let run = |name: &str| {
            let (p, rx) = player(&temp_paths("cut"));
            p.lock().pace = quick;
            p.open(vec![Media::parse(&format!("http://h/{name}.mp4")).unwrap(), Media::file("다음.mp4")]).unwrap();
            let (mut retries, mut ended, mut back) = (0, 0.0, false);
            let end = Instant::now() + Duration::from_secs(8);
            let mut pos = 0.0;
            while let Ok(u) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                match u {
                    Update::Playlist(PlaylistUpdate::Retry { .. }) => retries += 1,
                    Update::Engine(Event::Position(p)) => {
                        back |= p < pos - 0.2;
                        pos = p;
                    }
                    Update::Engine(Event::State(State::Ended)) => {
                        ended = pos;
                        break;
                    }
                    _ => {}
                }
            }
            (retries, ended, back)
        };
        assert_eq!(run("끊김"), (1, 2.0, false));
        // 길이가 틀렸을 뿐 원래 거기까지인 것은 두 번 만에 끝으로 본다
        assert_eq!(run("짧음"), (2, 1.0, false));
        assert_eq!(run("가").0, 0);
        // 기다리는 동안 멈추면 다시 열지 않고, 다시 틀면 이어 간다
        let (p, rx) = player(&temp_paths("cut2"));
        p.lock().pace = quick;
        p.open(vec![Media::parse("http://h/끊김.mp4").unwrap()]).unwrap();
        wait(&rx, "다시 연결", |u| matches!(u, Update::Playlist(PlaylistUpdate::Retry { .. })));
        p.pause(true).unwrap();
        wait(&rx, "멈춤", state(State::Paused));
        std::thread::sleep(Duration::from_millis(200));
        assert!(!rx.try_iter().any(|u| state(State::Opening)(&u)), "멈췄는데 다시 엶");
        p.pause(false).unwrap();
        wait(&rx, "이어서", state(State::Playing));
        wait(&rx, "끝", state(State::Ended));
        assert_eq!(p.lock().position, 2.0);
    }

    struct Nas;
    impl Source for Nas {
        fn media(&self, o: &Origin) -> Result<Media, PlayError> {
            let mut m = Media::parse("http://h/x.mp4")?;
            (m.origin, m.credentials) = (Some(o.clone()), Some(Credentials { user: "u".into(), password: "비밀".into() }));
            Ok(m)
        }
        fn read(&self, _: &Origin, _: u64) -> Result<Vec<u8>, PlayError> {
            Ok("<SYNC Start=0><P Class=ENCC>hi<P Class=KRCC>안녕".into())
        }
        /// 하나는 못 여는 것
        fn subtitles(&self, o: &Origin) -> Result<Vec<Media>, PlayError> {
            ["없는.srt", "1.srt", "2.srt"].map(|n| self.media(&Origin { path: format!("{}/{n}", o.path), ..o.clone() })).into_iter().collect()
        }
    }

    #[test]
    fn finds_subtitles_beside_a_server_video() {
        let paths = temp_paths("beside");
        let (p, rx) = player(&paths);
        let at = |path: &str| Nas.media(&Origin { library: "s".into(), path: path.into() }).unwrap();
        // 붙은 차례대로 (이름, 골랐나)
        let next = || {
            let end = Instant::now() + Duration::from_secs(8);
            while let Ok(u) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                match u {
                    Update::Engine(Event::Tracks(t)) => return (t[0].title.clone().unwrap(), t[0].selected),
                    Update::Engine(Event::Error(e)) => panic!("찾다가 난 오류를 알림: {e}"),
                    _ => {}
                }
            }
            panic!("자막이 붙지 않음");
        };
        let is = |n: &str, on: bool| (n.to_string(), on);
        p.open(vec![at("v")]).unwrap();
        assert_eq!([next(), next()], [is("1.srt", true), is("2.srt", false)]);
        assert_eq!(p.origin().unwrap().path, "v");
        // 직접 고른 것은 기억하고, 다음에는 그것을 켠다
        p.add_subtitles(vec![at("sub/ㄱ.srt")]).unwrap();
        assert_eq!(next(), is("ㄱ.srt", true));
        p.stop().unwrap();
        p.open(vec![at("v")]).unwrap();
        assert_eq!([next(), next(), next()], [is("ㄱ.srt", true), is("1.srt", false), is("2.srt", false)]);
        // 꺼 두면 다음 영상에서도 켜지 않는다
        let _ = p.track(TrackKind::Subtitle, None);
        p.lock().subtitles_off = true; // 가짜 엔진은 트랙을 고르지 못한다
        p.open(vec![at("w")]).unwrap();
        assert_eq!([next(), next()], [is("1.srt", false), is("2.srt", false)]);
        p.stop().unwrap();
        p.save();
        assert!(!std::fs::read_to_string(paths.data.join("history.json")).unwrap().contains("비밀"));
    }

    /// 영상마다 다른 크기를 맞춘다. 다음 것은 미리 재 두고, 잰 것은 다음에 켤 때도 쓴다
    #[test]
    fn matches_loudness_between_videos() {
        let paths = temp_paths("loudness");
        let dir = paths.data.join("영상");
        std::fs::create_dir_all(&dir).unwrap();
        let file = |n: &str| {
            std::fs::write(dir.join(n), n).unwrap();
            Media::file(dir.join(n))
        };
        let (a, b, odd) = (file("가 크기-13.mp4"), file("나 크기-33.mp4"), file("다.mp4"));
        // 엔진이 받은 dB 를 꺼낼 수 있는 재생기
        let start = || {
            let gains = Arc::new(Mutex::new(vec![]));
            let log = gains.clone();
            let make = move |_: &str, s| {
                let mut e = fake::FakeEngine::new(s);
                e.gains = log.clone();
                Ok(Box::new(e) as Box<dyn MediaEngine>)
            };
            (Player::new(paths.clone(), make, Arc::new(Nas), Arc::new(|_| {})), gains)
        };
        let until = |what: &str, f: &dyn Fn() -> bool| {
            let end = Instant::now() + Duration::from_secs(8);
            while !f() {
                assert!(Instant::now() < end, "{what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        // 지난번에 본 뒤로 받은 것
        let seen = std::cell::Cell::new(0);
        let take = |g: &Mutex<Vec<f64>>| {
            let v = g.lock().unwrap()[seen.get()..].to_vec();
            seen.set(seen.get() + v.len());
            v
        };
        let idle = |p: &Player| p.lock().measuring.is_none();
        let slowly = |v: Vec<f64>| assert!(v.len() == 20 && v.windows(2).all(|w| w[1] < w[0]) && v[19] == -10.0, "천천히 바뀌지 않음: {v:?}");

        let (p, gains) = start();
        let set = |match_loudness, level_sound| p.set_preferences(Preferences { match_loudness, level_sound, autoplay_next: false, ..p.preferences() }).unwrap();
        set(false, false);
        p.open(vec![a.clone(), b, odd]).unwrap();
        until("재생", &|| p.lock().played);
        assert!(take(&gains).is_empty() && p.lock().loudness.is_empty(), "껐는데 잼");
        set(true, false);
        until("다음 것을 미리 재지 않음", &|| p.lock().loudness.len() == 2 && idle(&p));
        slowly(take(&gains));
        p.step(1).unwrap();
        assert_eq!(take(&gains), [10.0], "미리 잰 것은 바로 맞는다");
        // 잴 수 없는 것은 그대로 틀고, 거듭 재지 않는다
        until("재생", &|| p.lock().played && idle(&p));
        p.step(1).unwrap();
        assert!(idle(&p));
        p.play(0).unwrap();
        until("재생", &|| p.lock().played);
        // 맞출 크기를 바꾸면 다시 재지 않고 바로 따른다. 지나친 값은 줄인다
        let aim = |t| p.set_preferences(Preferences { loudness_target: t, ..p.preferences() }).unwrap().loudness_target;
        assert_eq!([aim(-18.0), aim(-99.0), aim(f64::NAN)], [-18.0, -32.0, -23.0]);
        // 소리 고르기를 켜면 그것이 맞춘다
        set(true, true);
        set(true, false);
        p.stop().unwrap();
        assert_eq!(take(&gains), [0.0, -10.0, -5.0, -19.0, -10.0, 0.0, -10.0, 0.0]);
        p.save();
        drop(p);

        // 다시 켜면 재지 않고도 안다. 파일이 바뀌었으면 다시 잰다
        let (p, gains) = start();
        seen.set(0);
        p.open(vec![a.clone()]).unwrap();
        assert_eq!(take(&gains), [-10.0]);
        assert!(p.lock().loudness.is_empty() && idle(&p));
        p.stop().unwrap();
        std::fs::write(dir.join("가 크기-13.mp4"), "바뀜").unwrap();
        take(&gains);
        p.open(vec![a]).unwrap();
        until("다시 재지 않음", &|| gains.lock().unwrap().len() == seen.get() + 20);
        slowly(take(&gains));
        // 서버의 것은 미리 재지 않고 재생하면서 서서히 맞춘다. 줄이는 것이 키우는 것보다 빠르다
        let ended = |p: &Player| until("끝나지 않음", &|| p.lock().state == State::Ended);
        let mut last = vec![];
        for (name, least, most) in [("크기-13", -6.0, -1.5), ("크기-33", 0.4, 2.0)] {
            take(&gains);
            p.open(vec![Media::parse(&format!("http://h/{name}.mp4")).unwrap()]).unwrap();
            assert!(idle(&p));
            ended(&p);
            let v = take(&gains);
            assert!(v[0] == 0.0 && v.len() > 5 && v.windows(2).all(|w| (w[1] - w[0]).abs() < 1.6 && (w[1] < w[0]) == (most < 0.0)), "서서히 바뀌지 않음: {v:?}");
            assert!((least..most).contains(v.last().unwrap()), "{v:?}");
            last = v;
        }
        // 바꾸는 중에 목록이 바뀌어도 튀지 않는다
        p.enqueue(vec![Media::parse("http://h/없는.mp4").unwrap()]).unwrap();
        assert!(take(&gains).is_empty(), "{last:?}");
        // 끝까지 들은 것은 다음에 켜도 처음부터 맞는다. 길이가 달라졌으면 버린다
        p.stop().unwrap();
        p.save();
        drop(p);
        let (p, gains) = start();
        seen.set(0);
        let far = Media::parse("http://h/크기-13.mp4").unwrap();
        p.open(vec![far.clone()]).unwrap();
        until("재생", &|| p.lock().played);
        assert!(take(&gains).iter().all(|g| (g + 10.0).abs() < 0.01), "처음부터 맞지 않음");
        assert!(p.lock().before.is_some());
        let no = p.lock().engine_no;
        p.lock().event(no, Event::Duration(Some(50.0)));
        assert!(p.lock().before.is_none());
    }

    /// 여러 언어가 든 자막은 나눠 붙이고 한국어를 켠다. PC 의 영상 옆에 있는 것도, 서버에서 고른 것도
    #[test]
    fn splits_languages_in_one_file() {
        let paths = temp_paths("languages");
        let (p, rx) = player(&paths);
        let dir = paths.data.join("영상");
        std::fs::create_dir_all(&dir).unwrap();
        for (n, t) in [("가.mp4", ""), ("나.srt", ""), ("가.smi", "<SYNC Start=0><P Class=ENCC>hi<P Class=KRCC>안녕"), ("가.en.smi", "<SYNC Start=0><P Class=ENCC>hi")] {
            std::fs::write(dir.join(n), t).unwrap();
        }
        let next = || loop {
            match rx.recv_timeout(Duration::from_secs(8)).expect("자막이 붙지 않음") {
                Update::Engine(Event::Tracks(t)) => return (t[0].title.clone().unwrap(), t[0].selected),
                Update::Engine(Event::Error(e)) => panic!("{e}"),
                _ => {}
            }
        };
        let is = |n: &str, on: bool| (n.to_string(), on);
        p.open(vec![Media::file(dir.join("가.mp4"))]).unwrap();
        assert_eq!([next(), next(), next()], [is("한국어 · 가.smi", true), is("English · 가.smi", false), is("가.en.smi", false)]);
        // 직접 연 것은 원래 파일로 기억하고, 옆에 있더라도 두 번 붙이지 않는다
        p.add_subtitles(vec![Media::file(dir.join("가.en.smi"))]).unwrap();
        assert_eq!(next(), is("가.en.smi", true));
        p.stop().unwrap();
        p.open(vec![Media::file(dir.join("가.mp4"))]).unwrap();
        assert_eq!([next(), next(), next()], [is("가.en.smi", true), is("한국어 · 가.smi", false), is("English · 가.smi", false)]);
        p.add_subtitles(vec![Nas.media(&Origin { library: "s".into(), path: "x/%EB%82%98.SMI".into() }).unwrap()]).unwrap();
        assert_eq!([next(), next()], [is("한국어 · 나.SMI", true), is("English · 나.SMI", false)]);
        p.save();
        assert!(!std::fs::read_to_string(paths.data.join("history.json")).unwrap().contains("SYNC"));
    }

    #[test]
    fn reopens_server_items_without_saving_secrets() {
        let paths = temp_paths("origin");
        let (p, rx) = player(&paths);
        let m = Nas.media(&Origin { library: "s1".into(), path: "a/2%ED%99%94.mp4".into() }).unwrap();
        p.open_at(vec![Media::file("x.mp4"), m], 1).unwrap();
        wait(&rx, "재생", state(State::Playing));
        p.stop().unwrap();
        p.save();
        let saved = std::fs::read_to_string(paths.data.join("history.json")).unwrap();
        assert!(!saved.contains("비밀") && saved.contains("s1"), "{saved}");
        assert_eq!(p.recent(1)[0].name, "2화.mp4");
        wait(&rx, "그만", state(State::Idle));
        p.open_recent(0, false).unwrap();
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

    /// 하나뿐이면 이전·다음은 처음부터다. 폴더의 다른 영상을 스스로 찾지 않는다
    #[test]
    fn steps_in_a_list_of_one() {
        let paths = temp_paths("one");
        let dir = paths.data.join("영상");
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["1화.mkv", "2화.mkv", "3화.mkv"] {
            std::fs::write(dir.join(n), "").unwrap();
        }
        let (p, rx) = player(&paths);
        p.step(1).unwrap(); // 튼 것이 없으면 아무 일도 없다
        p.open(vec![Media::file(dir.join("2화.mkv"))]).unwrap();
        let only = |p: &Player| {
            let g = p.lock();
            (g.list.len(), g.current, g.list[0].display_name()) == (1, Some(0), "2화.mkv".into())
        };
        for by in [1, -1] {
            wait(&rx, "재생", |u| matches!(u, Update::Engine(Event::Position(p)) if *p > 0.1));
            p.step(by).unwrap();
            wait(&rx, "처음부터", |u| *u == Update::Engine(Event::Position(0.0)));
            assert!(only(&p));
        }
        wait(&rx, "끝", state(State::Ended));
        p.step(1).unwrap();
        wait(&rx, "끝난 뒤에도 다시", state(State::Playing));
        assert!(only(&p));
    }

    #[test]
    fn mixes_the_list() {
        let (p, rx) = player(&temp_paths("mix"));
        let set = |shuffle, repeat: &str| p.set_preferences(Preferences { shuffle, repeat: repeat.into(), ..p.preferences() }).unwrap();
        assert_eq!(set(true, "이상한 것").repeat, "off");
        let now = || p.lock().current.unwrap();
        p.open_at((0..12).map(|i| Media::file(format!("{i}.mp4"))).collect(), 5).unwrap();
        // 고른 것부터 한 바퀴 도는 동안 겹치지 않는다
        let mut seen = vec![now()];
        for _ in 0..11 {
            let next = p.lock().beyond(1);
            p.step(1).unwrap();
            assert_eq!(next, Some(now()), "화면에 알린 다음 것과 다름");
            seen.push(now());
        }
        assert_eq!(seen[0], 5);
        assert_eq!(seen.iter().collect::<std::collections::HashSet<_>>().len(), 12);
        assert_ne!(seen[1..], [6, 7, 8, 9, 10, 11, 0, 1, 2, 3, 4], "섞이지 않음");
        // 이전은 실제로 보던 것
        p.step(-1).unwrap();
        assert_eq!(now(), seen[10]);
        p.step(1).unwrap();
        // 다음 바퀴의 첫 것은 방금 본 것이 아니다
        assert!(p.lock().beyond(1).is_none());
        p.step(1).unwrap();
        assert_ne!(now(), seen[11]);
        // 직접 고른 것과 나중에 넣은 것도 한 번씩
        let first = now();
        let pick = p.lock().order[7];
        p.play(pick).unwrap();
        p.enqueue(vec![Media::file("뒤.mp4"), Media::file("끝.mp4")]).unwrap();
        let mut seen = vec![first, now()];
        while p.lock().neighbor(1).is_some() {
            p.step(1).unwrap();
            seen.push(now());
        }
        assert_eq!((seen.len(), seen.iter().collect::<std::collections::HashSet<_>>().len()), (14, 14));
        // 끄면 목록의 차례대로
        let at = now();
        set(false, "off");
        p.step(1).unwrap();
        assert_eq!(now(), (at + 1) % 14);
        drop(rx);
    }

    #[test]
    fn repeats() {
        let (p, rx) = player(&temp_paths("repeat"));
        let set = |repeat: &str| p.set_preferences(Preferences { repeat: repeat.into(), autoplay_next: false, ..p.preferences() }).unwrap();
        let back = |u: &Update| *u == Update::Engine(Event::Position(0.0));
        set("one");
        p.open(vec![Media::file("짧음.mp4"), Media::file("없는.mp4")]).unwrap();
        let turn = p.lock().turn;
        for _ in 0..2 {
            wait(&rx, "끝", state(State::Ended));
            wait(&rx, "처음으로", back);
        }
        let at = |p: &Player| {
            let g = p.lock();
            (g.current, g.turn)
        };
        assert_eq!(at(&p), (Some(0), turn), "다시 열면 안 된다");
        // 못 여는 것은 건너뛰고 처음으로 돌아온다
        set("all");
        wait(&rx, "둘째", current(1));
        wait(&rx, "다시 첫째", current(0));
        wait(&rx, "끝", state(State::Ended));
        // 하나뿐이면 그것을
        p.open(vec![Media::file("짧음.mp4")]).unwrap();
        wait(&rx, "끝", state(State::Ended));
        wait(&rx, "처음으로", back);
        // 모두 못 여는 것이면 한 바퀴만
        p.open(vec![Media::file("없는1.mp4"), Media::file("없는2.mp4")]).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        let tries = rx.try_iter().filter(|u| matches!(u, Update::Engine(Event::Error(_)))).count();
        assert!((2..=3).contains(&tries), "{tries}번");
        set("off");
        p.open(vec![Media::file("짧음.mp4"), Media::file("나.mp4")]).unwrap();
        wait(&rx, "끝", state(State::Ended));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(p.lock().current, Some(0));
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
        p.step(1).unwrap(); // 끝에서는 처음으로 돈다
        wait(&rx, "처음으로", current(0));
        p.step(-1).unwrap();
        wait(&rx, "거꾸로도", current(2));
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
            g.settings.volume = 1.2;
        }
        // 100% 를 넘는 음량은 증폭을 켠 동안에만 남는다
        let boost = |volume_boost| p.set_preferences(Preferences { volume_boost, ..p.preferences() }).unwrap();
        boost(true);
        p.save();
        assert_eq!(Settings::load(&paths).volume, 1.2);
        boost(false);
        assert_eq!(p.lock().settings.volume, 1.0);
        p.lock().settings.volume = 0.3;
        p.save();
        drop(p);
        let (p, rx) = player(&paths);
        assert_eq!(p.recent(1)[0].position, 40.0);
        p.open_recent(0, false).unwrap();
        assert_eq!(p.lock().position, 40.0);
        wait(&rx, "음량 0.3", |u| matches!(u, Update::Playlist(PlaylistUpdate::Playlist { volume, .. }) if *volume == 0.3));
        // 이어 볼 자리가 있어도 처음부터
        p.stop().unwrap();
        p.lock().history.record(&m, 40.0, Some(100.0), 0.0, None, None, None);
        p.open_recent(0, true).unwrap();
        assert_eq!(p.lock().position, 0.0);
        // 하나만 지운다
        p.stop().unwrap();
        p.lock().history.record(&Media::file("/v/둘.mp4"), 0.0, Some(100.0), 0.0, None, None, None);
        p.hide_recent(Some(0));
        p.hide_recent(Some(9));
        assert_eq!(History::load(&paths).recent(9, false).iter().map(|r| r.name.clone()).collect::<Vec<_>>(), [m.display_name()]);
        // 목록에서 지워도 보던 자리는 남고, 다시 보면 도로 나온다
        p.lock().history.record(&m, 40.0, Some(100.0), 0.0, None, None, None);
        p.hide_recent(None);
        let h = History::load(&paths);
        assert_eq!((h.recent(9, false).len(), h.resume(&m)), (0, 40.0));
        p.lock().history.record(&m, 50.0, Some(100.0), 0.0, None, None, None);
        assert_eq!(p.recent(9).len(), 1);
        p.clear_history();
        let h = History::load(&paths);
        assert_eq!((h.recent(9, false).len(), h.resume(&m)), (0, 0.0));
    }

    fn live(name: &str) -> (Player, Receiver<Update>) {
        let (p, rx) = player(&temp_paths(&format!("live-{name}")));
        p.lock().pace = Pace { first: Duration::from_millis(40), frozen: Duration::from_millis(400), opening: Duration::from_millis(600), left: 0.5 };
        let mut m = Media::parse("rtsp://u:p@cam/1").unwrap();
        m.title = Some(name.into());
        p.open(vec![m]).unwrap();
        (p, rx)
    }
    fn retry(n: u32) -> impl Fn(&Update) -> bool {
        move |u| matches!(u, Update::Playlist(PlaylistUpdate::Retry { attempt, .. }) if *attempt == n)
    }

    #[test]
    fn live_reconnects_when_it_ends_or_freezes() {
        for name in ["끊김", "멈춤"] {
            let (p, rx) = live(name);
            wait(&rx, "재생", state(State::Playing));
            wait(&rx, "다시 연결", retry(1));
            wait(&rx, "다시 재생", state(State::Playing));
            assert!(p.recent(9).is_empty(), "카메라는 최근 본 것에 넣지 않는다");
        }
    }

    /// 화면이 새로 만들어지면 지금 상태를 다시 듣는다
    #[test]
    fn a_new_screen_hears_the_state_again() {
        let e = Update::Engine;
        let mut said = vec![];
        for u in [e(Event::Position(9.0)), e(Event::State(State::Opening)), e(Event::Position(1.0)), e(Event::State(State::Paused)), e(Event::Duration(Some(5.0))), e(Event::Position(2.0)), e(Event::Error(PlayError::new(ErrorKind::Open, "x")))] {
            keep(&mut said, &u);
        }
        assert_eq!(said, [e(Event::State(State::Paused)), e(Event::Position(2.0)), e(Event::Duration(Some(5.0)))]);
        keep(&mut said, &e(Event::State(State::Idle)));
        assert_eq!(said, [e(Event::State(State::Idle))]);
    }

    /// 한동안 잘 나오다 꺼진 카메라: 포기하지는 않되 간격은 늘린다
    #[test]
    fn live_backs_off_after_a_long_good_run() {
        let (p, rx) = live("끊김");
        wait(&rx, "위치", |u| matches!(u, Update::Engine(Event::Position(x)) if *x > 0.5));
        p.lock().list[0].title = Some("없는".into());
        for n in 1..=4 {
            wait(&rx, "간격", |u| {
                if let Update::Playlist(PlaylistUpdate::Retry { attempt, .. }) = u {
                    assert_eq!(*attempt, n);
                }
                retry(n)(u)
            });
        }
    }

    #[test]
    fn live_gives_up_when_it_should() {
        // 한 번도 연결되지 않으면 몇 번만
        let (_p, rx) = live("없는");
        wait(&rx, "세 번째", retry(3));
        wait(&rx, "오류", |u| matches!(u, Update::Engine(Event::Error(_))));
        wait(&rx, "그만", state(State::Idle));
        std::thread::sleep(Duration::from_millis(400));
        assert!(!rx.try_iter().any(|u| retry(4)(&u) || state(State::Opening)(&u)));
        // 계정이 틀리면 한 번도 다시 하지 않는다
        let (_p, rx) = live("암호");
        wait(&rx, "오류", |u| {
            assert!(!matches!(u, Update::Playlist(PlaylistUpdate::Retry { .. })), "틀린 계정으로 다시 두드림");
            matches!(u, Update::Engine(Event::Error(e)) if e.kind == ErrorKind::Auth)
        });
    }

    #[test]
    fn paused_live_waits_and_resumes_at_now() {
        let (p, rx) = live("카메라");
        wait(&rx, "위치", |u| matches!(u, Update::Engine(Event::Position(x)) if *x > 0.5));
        p.pause(true).unwrap();
        wait(&rx, "멈춤", state(State::Paused));
        std::thread::sleep(Duration::from_millis(700));
        assert!(!rx.try_iter().any(|u| retry(1)(&u)), "멈춘 동안 다시 연결함");
        p.pause(false).unwrap();
        wait(&rx, "다시 엶", state(State::Opening));
        wait(&rx, "재생", state(State::Playing));
        p.stop().unwrap();
        std::thread::sleep(Duration::from_millis(700));
        assert!(!rx.try_iter().any(|u| retry(1)(&u)), "그만뒀는데 다시 연결함");
    }

    #[test]
    fn hands_over_a_mended_srt() {
        let p = std::env::temp_dir().join(format!("lp-srt-{}.SRT", std::process::id()));
        let give = |body: &str| {
            std::fs::write(&p, body).unwrap();
            prepared(&Nas, &Media::file(&p)).remove(0)
        };
        assert_eq!(give("1\n00:00:01,0 --> 00:00:02,0\n가\n"), Media::file(&p), "멀쩡한 것은 파일 그대로");
        let m = give("00:00:01,0 --> 00:00:02,0\n가\n");
        assert!(matches!(&m.location, Location::Text(t) if t.starts_with("1\n00:")) && m.display_name() == Media::file(&p).display_name());
        std::fs::remove_file(&p).unwrap();
    }
    #[test]
    fn attaches_and_remembers_subtitles() {
        let paths = temp_paths("subs");
        let shown = |name: &'static str| move |u: &Update| matches!(u, Update::Engine(Event::Tracks(t)) if t[0].title.as_deref() == Some(name));
        let failed = |u: &Update| matches!(u, Update::Engine(Event::Error(e)) if e.kind == ErrorKind::Subtitle);
        {
            let (p, rx) = player(&paths);
            assert_eq!(p.open(vec![Media::file("/ㄱ.srt")]).unwrap_err().kind, ErrorKind::Subtitle);
            // 영상과 함께 준 것은 재생이 시작되면
            p.open(vec![Media::file("/v/ㄱ.srt"), Media::file("/v/가.mp4")]).unwrap();
            wait(&rx, "함께 연 자막", shown("ㄱ.srt"));
            assert_eq!(p.folder().unwrap(), std::path::absolute("/v").unwrap());
            // 자막만 주면 보던 것에. 못 여는 것은 바로 알린다
            p.open(vec![Media::file("/v/ㄴ.SMI")]).unwrap();
            wait(&rx, "바꾼 자막", shown("ㄴ.SMI"));
            assert_eq!(p.open(vec![Media::file("/없는.srt")]).unwrap_err().kind, ErrorKind::Subtitle);
            p.stop().unwrap();
            p.save();
        }
        let (p, rx) = player(&paths);
        p.open(vec![Media::file("/v/가.mp4")]).unwrap();
        wait(&rx, "기억한 자막", shown("ㄴ.SMI"));
        p.open(vec![Media::file("/v/가.mp4"), Media::file("/없는.srt")]).unwrap();
        wait(&rx, "못 연 자막", failed);
        p.stop().unwrap();
        p.open(vec![Media::file("/v/가.mp4")]).unwrap();
        wait(&rx, "재생", state(State::Ended));
        assert!(!rx.try_iter().any(|u| failed(&u)), "못 연 자막을 기억함");
    }

    /// 메뉴에서 고른 자막은 영상마다 기억한다. 앱을 다시 켜도, 엔진이 번호를 다르게 붙여도 이름으로 찾는다
    #[test]
    fn remembers_the_picked_subtitle() {
        let paths = temp_paths("picked");
        let on = |id: Option<i64>| move |u: &Update| matches!(u, Update::Engine(Event::Tracks(t)) if t.iter().find(|t| t.selected).map(|t| t.id) == id);
        let open = |p: &Player, n: &str| p.open(vec![Media::file(n)]).unwrap();
        {
            let (p, rx) = player(&paths);
            open(&p, "/v/트랙 가.mp4");
            wait(&rx, "처음에는 기본", on(Some(1)));
            p.track(TrackKind::Subtitle, Some(3)).unwrap();
            wait(&rx, "고름", on(Some(3)));
            open(&p, "/v/트랙 나.mp4");
            wait(&rx, "다른 영상은 기본", on(Some(1)));
            p.track(TrackKind::Subtitle, None).unwrap();
            wait(&rx, "끔", on(None));
            open(&p, "/v/트랙 다.mp4");
            wait(&rx, "끈 채로 이어짐", on(None));
            open(&p, "/v/트랙 가.mp4");
            wait(&rx, "이 영상은 고른 것", on(Some(3)));
            p.save();
        }
        let (p, rx) = player(&paths);
        open(&p, "/v/트랙 가.mp4");
        wait(&rx, "다시 켠 뒤에도", on(Some(3)));
        open(&p, "/v/트랙 나.mp4");
        wait(&rx, "끈 것도", on(None));
        open(&p, "/v/트랙 라.mp4");
        wait(&rx, "기억한 끔은 다음 영상으로 이어지지 않음", on(Some(1)));
    }

    #[test]
    fn keeps_the_last_scene() {
        let paths = temp_paths("stills");
        let (p, rx) = player(&paths);
        let files = || std::fs::read_dir(paths.data.join("stills")).map_or(0, |d| d.count());
        let watch = |name: &str| {
            p.open(vec![Media::file(name)]).unwrap();
            wait(&rx, "재생", state(State::Playing));
            std::thread::sleep(Duration::from_millis(150));
            p.stop().unwrap();
            wait(&rx, "그만", state(State::Idle));
        };
        watch("/v/캄캄.mp4");
        assert_eq!((p.recent(1)[0].still, files()), (None, 0), "무슨 영상인지 모를 장면은 남기지 않는다");
        watch("/v/하나.mp4");
        let id = p.recent(1)[0].still.unwrap();
        assert!(p.still(id).starts_with(&[0xff, 0xd8]) && p.still(id + 1).is_empty());
        watch("/v/둘.mp4");
        watch("/v/하나.mp4");
        assert_eq!((p.recent(1)[0].still, files()), (Some(id), 2), "다시 보면 그 자리에 덮는다");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(paths.data.join(format!("stills/{id}.jpg"))).unwrap().permissions().mode() & 0o777, 0o600);
        }
        p.hide_recent(Some(0));
        assert!(files() == 1 && p.still(id).is_empty(), "목록에서 지우면 그림도 지운다");
        p.clear_history();
        assert_eq!(files(), 0);
        // 꺼지는 바람에 남은 것은 다음에 켤 때 치운다
        std::fs::write(paths.data.join("stills/7.jpg"), "x").unwrap();
        drop(p);
        let (p, rx) = player(&paths);
        assert_eq!(files(), 0);
        p.set_preferences(Preferences { keep_history: false, ..p.preferences() }).unwrap();
        p.open(vec![Media::file("/v/셋.mp4")]).unwrap();
        wait(&rx, "재생", state(State::Playing));
        std::thread::sleep(Duration::from_millis(150));
        p.stop().unwrap();
        assert_eq!(files(), 0, "기록을 꺼 뒀으면 장면도 남기지 않는다");
    }

    #[test]
    fn preferences_take_effect_and_last() {
        let paths = temp_paths("prefs");
        {
            let (p, rx) = player(&paths);
            let set = p.set_preferences(Preferences { autoplay_next: false, keep_history: false, skip_seconds: -3.0, subtitle_scale: 1.5, keys: [("mute", "Ctrl+K"), ("bad", "\n")].map(|(k, v)| (k.into(), v.into())).into(), ..Default::default() }).unwrap();
            assert_eq!((set.skip_seconds, set.subtitle_scale), (1.0, 1.5));
            p.open(vec![Media::file("/가.mp4"), Media::file("/나.mp4")]).unwrap();
            wait(&rx, "끝", state(State::Ended));
            std::thread::sleep(Duration::from_millis(200));
            assert!(!rx.try_iter().any(|u| state(State::Opening)(&u)), "꺼 뒀는데 다음 것을 재생함");
            assert!(p.recent(9).is_empty(), "꺼 뒀는데 기록함");
        }
        let (p, _rx) = player(&paths);
        assert!(!p.preferences().autoplay_next && p.preferences().resume);
        assert_eq!(p.preferences().keys, [("mute".to_string(), "Ctrl+K".to_string())].into());
    }

    /// 끝낼 때 엔진을 닫고, 그 뒤에 온 알림은 남긴 자리를 바꾸지 않는다
    #[test]
    fn close_drops_the_engine() {
        struct Closes(fake::FakeEngine, Arc<AtomicI32>);
        impl Drop for Closes {
            fn drop(&mut self) {
                self.1.fetch_add(1, Ordering::SeqCst);
            }
        }
        impl MediaEngine for Closes {
            fn name(&self) -> &'static str {
                self.0.name()
            }
            fn capabilities(&self) -> Capabilities {
                Capabilities::default()
            }
            fn take_video(&mut self) -> Option<VideoOutput> {
                self.0.take_video()
            }
            fn open(&mut self, m: &Media, at: f64) -> Result<(), PlayError> {
                self.0.open(m, at)
            }
            fn stop(&mut self) -> Result<(), PlayError> {
                self.0.stop()
            }
            fn set_paused(&mut self, on: bool) -> Result<(), PlayError> {
                self.0.set_paused(on)
            }
        }
        let paths = temp_paths("close");
        let (closed, sinks) = (Arc::new(AtomicI32::new(0)), Arc::new(Mutex::new(vec![])));
        let (n, kept) = (closed.clone(), sinks.clone());
        let make = move |_: &str, s: EventSink| -> Result<Box<dyn MediaEngine>, PlayError> {
            kept.lock().unwrap().push(s.clone());
            Ok(Box::new(Closes(fake::FakeEngine::new(s), n.clone())))
        };
        let (tx, rx) = channel();
        let tx = Mutex::new(tx);
        let p = Player::new(paths.clone(), make, Arc::new(Nas), Arc::new(move |u| drop(tx.lock().unwrap().send(u))));
        p.open(vec![Media::file("/가.mp4")]).unwrap();
        wait(&rx, "재생", state(State::Playing));
        p.close();
        assert_eq!(closed.load(Ordering::SeqCst), 1, "엔진을 닫지 않음");
        let at = p.lock().position;
        sinks.lock().unwrap()[0](Event::Position(77.0));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(p.lock().position, at);
        assert!(p.open(vec![Media::file("/나.mp4")]).is_err());
    }

    /// 전에 기본이라 적힌 libmpv 는 새 기본을 따르고, 직접 고른 것은 지킨다
    #[test]
    fn follows_the_new_default_engine() {
        let paths = temp_paths("engine");
        let write = |s: &str| {
            std::fs::create_dir_all(&paths.config).unwrap();
            std::fs::write(paths.config.join("settings.json"), s).unwrap();
        };
        write(r#"{"volume":0.5,"preferences":{"engine":"mpv","skip_seconds":10}}"#);
        let s = Settings::load(&paths);
        assert_eq!((s.preferences.engine.as_str(), s.volume, s.preferences.skip_seconds), ("", 0.5, 10.0));
        write(r#"{"preferences":{"engine":"ffmpeg"}}"#);
        assert_eq!(Settings::load(&paths).preferences.engine, "ffmpeg");
        let (p, _rx) = player(&paths);
        p.switch("mpv", |_| Ok(())).unwrap();
        assert_eq!(Settings::load(&paths).preferences.engine, "mpv");
    }

    /// 자막은 영상마다, 소리는 모든 영상에. 다시 켜도 남는다
    #[test]
    fn remembers_delays() {
        let paths = temp_paths("delay");
        let delays = |u: &Update| match u {
            Update::Playlist(PlaylistUpdate::Playlist { items, subtitle_delay, audio_delay, .. }) if !items.is_empty() => Some((*subtitle_delay, *audio_delay)),
            _ => None,
        };
        {
            let (p, rx) = player(&paths);
            p.open(vec![Media::file("/가.mp4")]).unwrap();
            wait(&rx, "재생", state(State::Playing));
            std::thread::sleep(Duration::from_millis(50));
            assert_eq!(p.delay(TrackKind::Subtitle, 0.1 + 0.2).unwrap(), 0.3);
            assert_eq!(p.delay(TrackKind::Audio, -0.15).unwrap(), -0.15);
            p.open(vec![Media::file("/나.mp4")]).unwrap();
            wait(&rx, "다른 영상", |u| delays(u) == Some((0.0, -0.15)));
            p.save();
        }
        let (p, rx) = player(&paths);
        p.open(vec![Media::file("/가.mp4")]).unwrap();
        wait(&rx, "다시 켬", |u| delays(u) == Some((0.3, -0.15)));
    }

    /// 엔진을 바꿔도 보던 자리와 상태가 남고, 앞 엔진의 알림은 섞이지 않는다
    #[test]
    fn switches_the_engine_in_place() {
        let paths = temp_paths("switch");
        let (tx, rx) = channel();
        let (tx, sinks) = (Mutex::new(tx), Arc::new(Mutex::new(vec![])));
        let kept = sinks.clone();
        let make = move |n: &str, s: EventSink| -> Result<Box<dyn MediaEngine>, PlayError> {
            if n == "없음" {
                return Err(PlayError::new(ErrorKind::Engine, "없음"));
            }
            kept.lock().unwrap().push(s.clone());
            Ok(Box::new(fake::FakeEngine::new(s)))
        };
        let p = Player::new(paths.clone(), make, Arc::new(Nas), Arc::new(move |u| drop(tx.lock().unwrap().send(u))));
        p.open(vec![Media::file("/가.mp4")]).unwrap();
        wait(&rx, "재생", state(State::Playing));
        p.seek(1.0).unwrap();
        wait(&rx, "옮김", |u| matches!(u, Update::Engine(Event::Position(p)) if *p >= 1.0));
        p.pause(true).unwrap();
        wait(&rx, "멈춤", state(State::Paused));

        assert!(p.switch("없음", |_| Ok(())).is_err());
        assert_eq!(p.preferences().engine, "", "못 바꿨는데 바꿨다고 적음");
        p.switch("다른 것", |_| Ok(())).unwrap();
        wait(&rx, "다시 엶", state(State::Opening));
        wait(&rx, "멈춘 채로", state(State::Paused));
        assert!(p.lock().position >= 1.0, "보던 자리를 잃음");
        sinks.lock().unwrap()[0](Event::Position(77.0));
        std::thread::sleep(Duration::from_millis(100));
        assert!(p.lock().position < 77.0, "앞 엔진의 알림이 섞임");
        // 다른 설정을 바꿔도 엔진은 그대로고, 다시 켜도 남는다
        p.set_preferences(Preferences::default()).unwrap();
        assert_eq!(Settings::load(&paths).preferences.engine, "다른 것");
    }

    #[test]
    fn works_without_an_engine() {
        let p = Player::new(temp_paths("none"), |_, _| Err(PlayError::new(ErrorKind::Engine, "없음")), Arc::new(Nas), Arc::new(|_| {}));
        assert_eq!(p.open(vec![Media::file("a")]).unwrap_err().kind, ErrorKind::Engine);
        assert!(p.info().is_err() && p.take_video().is_none());
        p.save();
    }

    #[test]
    fn updates_have_one_shape() {
        let j = |u| serde_json::to_string(&u).unwrap();
        assert_eq!(j(Update::Engine(Event::Position(1.5))), r#"{"type":"position","value":1.5}"#);
        assert_eq!(j(Update::Playlist(PlaylistUpdate::Playlist { items: vec![], current: None, volume: 1.0, live: false, subtitle_delay: 0.0, audio_delay: 0.0, prev: None, next: Some(1) })), r#"{"type":"playlist","value":{"items":[],"current":null,"volume":1.0,"live":false,"subtitle_delay":0.0,"audio_delay":0.0,"prev":null,"next":1}}"#);
    }
}
