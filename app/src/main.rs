#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! 엔진을 고르고, 플랫폼을 붙이고, 화면의 명령을 Player 로 넘긴다. 동작은 lp-session 에 있다.
mod platform;
mod secrets;

use lp_core::*;
use lp_session::*;
use std::ffi::OsString;
use std::io::Read;
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock, Mutex};
use tauri::{AppHandle, DragDropEvent, Emitter, Manager, RunEvent, State as Tauri, WindowEvent};
use tauri_plugin_dialog::DialogExt;

/// 이 빌드에 든 엔진. 첫 번째가 기본이다.
/// libmpv 는 NVIDIA + Wayland 에서 최대화하면 창이 멈추는 일이 있어 뒤에 둔다
const ENGINES: &[&str] = &[#[cfg(feature = "ffmpeg")] "ffmpeg", "mpv"];

/// 설정에 적힌 것으로 실제로 쓸 엔진
fn engine_name(name: &str) -> &str {
    if ENGINES.contains(&name) { name } else { ENGINES[0] }
}

/// `name` 은 설정에 적힌 것. 환경 변수가 있으면 그쪽을 쓴다
fn make_engine(name: &str, sink: EventSink) -> Result<Box<dyn MediaEngine>, PlayError> {
    let forced = std::env::var("LETSPLAY_ENGINE").ok();
    match forced.as_deref().unwrap_or(engine_name(name)) {
        "fake" => Ok(Box::new(fake::FakeEngine::new(sink))),
        #[cfg(feature = "ffmpeg")]
        "ffmpeg" => Ok(Box::new(lp_engine_ffmpeg::FfmpegEngine::new(sink, Some(Arc::new(lp_audio_cpal::System)))?)),
        "mpv" => {
            let e = lp_engine_mpv::MpvEngine::new(sink)?;
            #[cfg(target_os = "linux")]
            let e = e.with_speakers(lp_platform_linux::speakers);
            #[cfg(windows)]
            let e = e.with_speakers(lp_platform_windows::speakers);
            Ok(Box::new(e))
        }
        other => Err(PlayError::new(ErrorKind::Engine, format!("이 빌드에 없는 재생 엔진: {other}"))),
    }
}

fn log(m: impl FnOnce() -> String) {
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var_os("LETSPLAY_LOG").is_some());
    if *ON {
        eprintln!("[lp] {}", m());
    }
}

/// 명령줄로 받은 것. AppImage 는 앱을 켜기 전에 작업 폴더를 자기 안(usr)으로 옮기므로, 상대 경로는 사용자가 있던 폴더에서 찾는다.
/// 묶인 라이브러리가 그 자리를 쓰니 작업 폴더를 되돌리지는 않는다
fn from_command_line() -> Vec<Media> {
    let moved = || {
        let inside = std::fs::canonicalize(std::env::var_os("APPDIR")?).ok()?;
        std::env::current_dir().ok()?.starts_with(inside).then_some(())?;
        // PWD 는 AppRun(bash)이 옮기기 전에 적은 것, OWD 는 AppImage 가 적은 것
        ["PWD", "OWD"].iter().filter_map(std::env::var_os).map(std::path::PathBuf::from).find(|p| p.is_absolute())
    };
    let from = moved().unwrap_or_default();
    from_os(std::env::args_os().skip(1).map(|a| if a.to_str().is_some_and(|s| s.contains("://")) { a } else { from.join(a).into() }))
}

/// 명령줄이나 끌어다 놓기로 받은 것. 주소처럼 보이면 주소, 아니면 파일(글자로 바꾸지 않는다)
fn from_os(list: impl IntoIterator<Item = OsString>) -> Vec<Media> {
    list.into_iter()
        .filter_map(|a| match a.to_str() {
            Some(s) if s.contains("://") => Media::parse(s).map_err(|e| eprintln!("{e}")).ok(),
            _ => Some(Media::file(a)),
        })
        .collect()
}

// ── 명령: 모두 (async) — mpv 를 화면 스레드에서 기다리면 그리기와 서로 막힐 수 있다
type P<'a> = Tauri<'a, Player>;
type Done = Result<(), PlayError>;

#[derive(serde::Serialize)]
struct Info {
    engine: &'static str,
    capabilities: Capabilities,
    /// 명령줄로 받은 것을 여는 중 — 시작 화면을 보이지 않고 기다린다
    opening: bool,
}
/// 화면이 준비되면 부른다(말을 바꾸면 다시). 명령줄로 받은 것은 처음에만 연다
#[tauri::command(async)]
fn player_ready(p: P) -> Result<Info, PlayError> {
    static FIRST: std::sync::Once = std::sync::Once::new();
    let (engine, capabilities) = p.info()?;
    p.refresh();
    let mut r = Ok(());
    let mut opening = false;
    FIRST.call_once(|| {
        let list = from_command_line();
        opening = !list.is_empty();
        r = p.open(list);
    });
    r.map(|_| Info { engine, capabilities, opening })
}
#[tauri::command(async)]
fn player_open_address(p: P, input: String) -> Done {
    p.open(vec![Media::parse(&input)?])
}
#[tauri::command(async)]
fn player_pick(app: AppHandle, p: P, add: bool, names: [String; 2]) -> Done {
    let picked = app.dialog().file().add_filter(&names[0], MEDIA_EXTENSIONS).add_filter(&names[1], &["*"]).blocking_pick_files().unwrap_or_default();
    let list = picked.into_iter().filter_map(|f| f.into_path().ok()).map(Media::file).collect();
    if add { p.enqueue(list) } else { p.open(list) }
}
/// 보고 있는 영상에 붙일 자막. names 는 고르는 창에 보일 [자막, 모든 파일]. 고른 것이 없으면 false
#[tauri::command(async)]
fn player_pick_subtitle(app: AppHandle, p: P, names: [String; 2]) -> Result<bool, PlayError> {
    let mut d = app.dialog().file().add_filter(&names[0], SUBTITLE_EXTENSIONS).add_filter(&names[1], &["*"]);
    if let Some(f) = p.folder() {
        d = d.set_directory(f);
    }
    let Some(f) = d.blocking_pick_file().and_then(|f| f.into_path().ok()) else { return Ok(false) };
    p.add_subtitles(vec![Media::file(f)]).map(|_| true)
}
#[tauri::command(async)]
fn player_play(p: P, index: usize) -> Done {
    p.play(index)
}
#[tauri::command(async)]
fn player_step(p: P, by: isize) -> Done {
    p.step(by)
}
#[tauri::command(async)]
fn player_stop(p: P) -> Done {
    p.stop()
}
#[tauri::command(async)]
fn player_pause(p: P, paused: bool) -> Done {
    p.pause(paused)
}
#[tauri::command(async)]
fn player_seek(p: P, seconds: f64) -> Done {
    p.seek(seconds)
}
#[tauri::command(async)]
fn player_volume(p: P, volume: f64) -> Done {
    p.volume(volume)
}
#[tauri::command(async)]
fn player_fit(p: P, fit: lp_core::Fit) -> Done {
    p.fit(fit)
}
#[tauri::command(async)]
fn player_speed(p: P, speed: f64) -> Done {
    p.speed(speed)
}
#[tauri::command(async)]
fn player_delay(p: P, kind: TrackKind, seconds: f64) -> Result<f64, PlayError> {
    p.delay(kind, seconds)
}
#[tauri::command(async)]
fn player_track(p: P, kind: TrackKind, id: Option<i64>) -> Done {
    p.track(kind, id)
}
#[tauri::command(async)]
fn player_subtitle_inset(p: P, fraction: f64) -> Done {
    p.subtitle_inset(fraction)
}
/// 설정 창의 "정보"
#[derive(serde::Serialize)]
struct About {
    version: &'static str,
    engine: String,
    config: String,
}
#[tauri::command(async)]
fn about(app: AppHandle, p: P) -> About {
    let config = app.path().app_config_dir().map(|d| d.display().to_string()).unwrap_or_default();
    About { version: env!("CARGO_PKG_VERSION"), engine: p.info().map_or_else(|e| e.message, |(n, _)| n.to_string()), config }
}
/// 처음 물을 때 화면 스레드에서 한 번만 센다
#[tauri::command(async)]
fn fonts(w: tauri::WebviewWindow) -> Vec<String> {
    static ALL: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        let w2 = w.clone();
        let _ = w.run_on_main_thread(move || drop(tx.send(platform::fonts(&w2))));
        rx.recv().unwrap_or_default()
    })
    .clone()
}
/// 설정 창에는 실제로 쓰는 엔진을 보인다
fn shown(p: Preferences) -> Preferences {
    Preferences { engine: engine_name(&p.engine).into(), ..p }
}
#[tauri::command(async)]
fn preferences_get(p: P) -> Preferences {
    shown(p.preferences())
}
#[tauri::command(async)]
fn preferences_set(p: P, value: Preferences) -> Result<Preferences, PlayError> {
    p.set_preferences(value).map(shown)
}
/// 고를 수 있는 엔진. 환경 변수로 정해 두었으면 고를 수 없다
#[tauri::command(async)]
fn engine_list() -> Vec<&'static str> {
    if std::env::var_os("LETSPLAY_ENGINE").is_some() { vec![] } else { ENGINES.to_vec() }
}
/// 재생 중인 것의 정보
#[tauri::command(async)]
fn media_details(p: P) -> Option<Details> {
    p.details()
}
/// 고를 수 있는 소리 장치
#[tauri::command(async)]
fn audio_devices(p: P) -> Vec<AudioDevice> {
    p.audio_devices()
}
/// 엔진을 바꾸고 보던 것을 이어 연다
#[tauri::command(async)]
fn engine_set(w: tauri::WebviewWindow, p: P, name: String) -> Result<Info, PlayError> {
    let bad = |m: String| PlayError::new(ErrorKind::Engine, m);
    if !ENGINES.contains(&name.as_str()) {
        return Err(bad(format!("이 빌드에 없는 재생 엔진: {name}")));
    }
    p.switch(&name, |v| {
        let (tx, rx) = std::sync::mpsc::channel();
        let (w2, r) = (w.clone(), renderer(v));
        w.run_on_main_thread(move || drop(tx.send(platform::attach_video(&w2, r)))).map_err(|e| bad(e.to_string()))?;
        rx.recv().map_err(|e| bad(e.to_string()))?.map(drop).map_err(bad)
    })?;
    let (engine, capabilities) = p.info()?;
    Ok(Info { engine, capabilities, opening: false })
}
#[tauri::command(async)]
fn recent_list(p: P) -> Vec<Recent> {
    p.recent(8)
}
#[tauri::command(async)]
fn recent_still(p: P, id: u64) -> tauri::ipc::Response {
    tauri::ipc::Response::new(p.still(id))
}
#[tauri::command(async)]
fn recent_open(p: P, index: usize, anew: Option<bool>) -> Done {
    p.open_recent(index, anew == Some(true))
}
#[tauri::command(async)]
fn recent_hide(p: P, index: Option<usize>) {
    p.hide_recent(index)
}
#[tauri::command(async)]
fn history_clear(p: P) {
    p.clear_history()
}

type S<'a> = Tauri<'a, Arc<Servers>>;
#[derive(serde::Serialize)]
struct Added {
    server: Server,
    warning: Option<String>,
}
#[tauri::command(async)]
fn server_list(s: S) -> Vec<Server> {
    s.list()
}
#[tauri::command(async)]
fn server_save(s: S, id: Option<String>, form: ServerForm) -> Result<Added, PlayError> {
    s.save(id.as_deref(), form).map(|(server, warning)| Added { server, warning })
}
#[derive(serde::Serialize)]
struct KeyFile {
    name: String,
    text: String,
}
/// SFTP 에 로그인할 개인 열쇠를 고른다. 고른 것이 없으면 None
#[tauri::command(async)]
fn server_pick_key(app: AppHandle) -> Result<Option<KeyFile>, PlayError> {
    let mut d = app.dialog().file();
    // 이름이 점으로 시작해 고르는 창에서는 찾아가기 어렵다
    if let Some(f) = app.path().home_dir().ok().map(|h| h.join(".ssh")).filter(|f| f.is_dir()) {
        d = d.set_directory(f);
    }
    let Some(f) = d.blocking_pick_file().and_then(|f| f.into_path().ok()) else { return Ok(None) };
    let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
    key_file(name, std::fs::File::open(f)).map(Some)
}
fn key_file(name: String, file: std::io::Result<std::fs::File>) -> Result<KeyFile, PlayError> {
    let mut b = vec![];
    file.and_then(|f| f.take(1 << 20).read_to_end(&mut b)).map_err(|e| PlayError::new(ErrorKind::Open, e.to_string()))?;
    Ok(KeyFile { name, text: lp_remote::key_text(b)? })
}
#[tauri::command(async)]
fn server_remove(s: S, id: String) -> Done {
    s.remove(&id)
}
#[tauri::command(async)]
fn server_browse(s: S, id: String, folder: String) -> Result<Vec<Entry>, PlayError> {
    s.browse(&id, &folder)
}
/// 고른 영상부터, 같은 폴더의 영상을 재생 목록으로. `only` 면 그것 하나만, `anew` 면 보던 자리를 잊고 처음부터
#[tauri::command(async)]
fn server_play(s: S, p: P, id: String, path: String, only: Option<bool>, anew: Option<bool>) -> Done {
    let (mut list, mut first) = s.playlist(&id, &path)?;
    if only == Some(true) {
        (list, first) = (vec![list.swap_remove(first)], 0);
    }
    if anew == Some(true) { p.open_anew(list, first) } else { p.open_at(list, first) }
}

/// 보고 있는 영상의 서버에서 자막을 고른다. `folder` 가 없으면 영상이 든 폴더
#[derive(serde::Serialize)]
struct Subtitles {
    folder: String,
    entries: Vec<Entry>,
}
fn watching(p: &Player) -> Result<Origin, PlayError> {
    p.origin().ok_or_else(|| PlayError::new(ErrorKind::Subtitle, "서버의 영상을 보고 있지 않음"))
}
#[tauri::command(async)]
fn subtitle_browse(s: S, p: P, folder: Option<String>) -> Result<Subtitles, PlayError> {
    let o = watching(&p)?;
    let folder = folder.unwrap_or_else(|| parent(&o.path).into());
    Ok(Subtitles { entries: s.browse_subtitles(&o.library, &folder)?, folder })
}
#[tauri::command(async)]
fn subtitle_add(s: S, p: P, path: String) -> Done {
    let o = watching(&p)?;
    p.add_subtitles(vec![s.media(&Origin { path, ..o })?])
}

type C<'a> = Tauri<'a, Cameras>;
#[tauri::command(async)]
fn camera_list(c: C) -> Vec<Camera> {
    c.list()
}
/// 돌려주는 것은 알릴 말(비밀번호를 저장하지 못함)
#[tauri::command(async)]
fn camera_add(c: C, name: String, url: String, user: String, password: String, transport: Transport) -> Result<Option<String>, PlayError> {
    c.add(&name, &url, &user, &password, transport)
}
#[tauri::command(async)]
fn camera_remove(c: C, id: String) -> Done {
    c.remove(&id)
}
#[tauri::command(async)]
fn camera_play(c: C, p: P, id: String) -> Done {
    let (list, first) = c.playlist(&id)?;
    p.open_at(list, first)
}

/// 영상을 보고 있나 — 그동안만 화면이 꺼지지 않게 한다. 소리만 있는 것은 화면을 꺼도 된다
#[derive(Default)]
struct Watching {
    picture: bool,
    playing: bool,
    told: bool,
}
impl Watching {
    /// 바뀌었으면 바뀐 값
    fn see(&mut self, u: &Update) -> Option<bool> {
        match u {
            Update::Engine(Event::Video(_)) => self.picture = true,
            Update::Engine(Event::State(State::Opening)) => {
                self.picture = false; // 다음 영상으로 넘어가는 사이에는 그대로
                return None;
            }
            Update::Engine(Event::State(s)) => self.playing = matches!(s, State::Playing | State::Buffering),
            _ => return None,
        }
        let on = self.playing && self.picture;
        (std::mem::replace(&mut self.told, on) != on).then_some(on)
    }
}

fn renderer(v: VideoOutput) -> Box<dyn FrameRenderer> {
    match v {
        VideoOutput::Renderer(r) => r,
        VideoOutput::Frames(f) => Box::new(lp_render_gl::GlFrameRenderer::new(f)),
    }
}

/// 서버의 종류는 주소가 말한다
fn connect(s: &Server, who: Option<Credentials>, key: Option<&str>) -> Result<Box<dyn Library>, PlayError> {
    let scheme = s.url.split_once("://").map_or("", |(x, _)| x);
    Ok(if lp_remote::SCHEMES.iter().any(|x| x.eq_ignore_ascii_case(scheme)) {
        Box::new(lp_remote::Remote::new(&s.id, &s.url, who, key, s.key.clone())?.show_hidden(s.hidden))
    } else {
        Box::new(lp_webdav::WebDav::new(&s.id, &s.url, who)?.show_hidden(s.hidden))
    })
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    // 오른쪽 버튼 메뉴의 붙여넣기에 필요하다. 설정 파일로는 켤 수 없어 창을 여기서 만든다
    tauri::WebviewWindowBuilder::from_config(app.handle(), &app.config().app.windows[0])?.enable_clipboard_access().build()?;
    let h = app.handle().clone();
    // 창을 닫을 때와 같은 길로 끝낸다 — 보던 자리도 저장된다
    platform::on_quit(move || h.exit(0));
    let h = app.handle().clone();
    let paths = AppPaths { config: app.path().app_config_dir()?, data: app.path().app_data_dir()? };
    paths.adopt("com.makers.letsplay"); // v0.1.0 까지의 이름
    let keyring: Arc<dyn Secrets> = Arc::new(InPieces(secrets::Keyring, secrets::MOST));
    app.manage(Cameras::new(paths.clone(), keyring.clone()));
    let servers = Arc::new(Servers::new(paths.clone(), keyring, connect));
    let (awake, watching) = (platform::keep_awake(), Mutex::new(Watching::default()));
    let player = Player::new(
        paths,
        make_engine,
        servers.clone(),
        Arc::new(move |u| {
            if !matches!(u, Update::Engine(Event::Position(_) | Event::Buffered(_))) {
                log(|| format!("{u:?}"));
            }
            if let Some(on) = watching.lock().unwrap().see(&u) {
                awake(on);
            }
            let _ = h.emit("player", &u);
        }),
    );
    if let Some(v) = player.take_video() {
        match platform::attach_video(&app.get_webview_window("main").ok_or("창이 없음")?, renderer(v)) {
            Ok(n) => {
                // 기록할 때만 돈다. 멈칫한 것도 보이게 그림 사이가 가장 길었던 때를 함께 적는다
                if std::env::var_os("LETSPLAY_LOG").is_some() {
                    std::thread::spawn(move || {
                        let (mut seen, mut last) = (n.load(Ordering::Relaxed), std::time::Instant::now());
                        loop {
                            let (before, mut gap) = (seen, 0);
                            for _ in 0..100 {
                                std::thread::sleep(std::time::Duration::from_millis(10));
                                let now = n.load(Ordering::Relaxed);
                                if now != seen {
                                    gap = gap.max(last.elapsed().as_millis());
                                    (seen, last) = (now, std::time::Instant::now());
                                }
                            }
                            if seen != before {
                                log(|| format!("그리기 {}/초, 가장 긴 사이 {gap}ms", seen - before));
                            }
                        }
                    });
                }
            }
            Err(m) => player.disable(PlayError::new(ErrorKind::Engine, m)),
        }
    }
    if let Err(e) = player.info() {
        eprintln!("재생 엔진: {e}");
    }
    app.manage(servers);
    app.manage(player);
    // 창은 화면이 보일 것이 생겼을 때 띄운다(window_show). 끝내 준비되지 않더라도 창은 보인다
    let w = app.get_webview_window("main").ok_or("창이 없음")?;
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(3));
        let _ = w.show();
    });
    Ok(())
}

/// 숨겨 둔 창을 띄운다. 일찍 띄우면 검은 바탕만 보인다
#[tauri::command]
fn window_show(w: tauri::WebviewWindow) {
    let _ = w.show();
}

fn main() {
    platform::prepare();
    lp_remote::spare_proxy();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            window_show, player_ready, player_open_address, player_pick, player_pick_subtitle, player_play, player_step, player_stop, player_pause, player_seek, player_volume, player_speed, player_fit, player_track, player_delay, player_subtitle_inset, about, fonts, preferences_get, preferences_set, engine_list, audio_devices, media_details, engine_set, recent_list, recent_still, recent_open, recent_hide, history_clear,
            server_list, server_save, server_pick_key, server_remove, server_browse, server_play,
            subtitle_browse, subtitle_add, camera_list, camera_add, camera_remove, camera_play
        ])
        .setup(setup)
        // 끌어다 놓은 파일은 여기서 받는다 — 화면(JS)을 거치면 글자로 바뀐다
        .on_window_event(|w, e| {
            if let WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) = e {
                let (app, list) = (w.app_handle().clone(), from_os(platform::dropped_paths(paths).into_iter().map(Into::into)));
                std::thread::spawn(move || {
                    if let Err(e) = app.state::<Player>().open(list) {
                        let _ = app.emit("player", Update::Engine(Event::Error(e)));
                    }
                });
            }
        })
        .build(tauri::generate_context!())
        .expect("앱을 켜지 못함")
        .run(|app, e| {
            if let RunEvent::Exit = e {
                platform::quit_within(std::time::Duration::from_secs(3));
                app.state::<Player>().close();
            }
        });
}

#[cfg(all(test, feature = "ffmpeg"))]
mod tests {
    use super::*;

    /// 엔진을 바꾸면 한 앱에서 둘을 번갈아 쓴다. libmpv 를 닫은 뒤에도 FFmpeg 이 멀쩡해야 한다
    #[test]
    fn engines_share_one_process() {
        let f = std::env::temp_dir().join(format!("lp-both-{}", std::process::id()));
        std::fs::write(&f, [7u8; 4096]).unwrap();
        for _ in 0..2 {
            drop(lp_engine_mpv::MpvEngine::new(Arc::new(|_| {})).unwrap());
            let (tx, rx) = std::sync::mpsc::channel();
            let tx = Mutex::new(tx);
            let mut e = lp_engine_ffmpeg::FfmpegEngine::new(Arc::new(move |e| drop(tx.lock().unwrap().send(e))), None).unwrap();
            e.open(&Media::file(&f), 0.0).unwrap(); // 무슨 형식인지 모든 것과 견줘 본다
            while !matches!(rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap(), Event::Error(_)) {}
        }
        std::fs::remove_file(f).unwrap();
    }
}
