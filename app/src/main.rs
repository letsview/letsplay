#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! 어떤 엔진과 플랫폼을 쓸지는 여기서만 정한다. 나머지는 lp-core 의 트레이트로만 다룬다.
use lp_core::*;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State as Tauri};
use tauri_plugin_dialog::DialogExt;

/// 엔진을 못 켜면 이유를 갖고 있다가 화면에 보인다
struct Player(Mutex<Result<Box<dyn MediaEngine>, PlayError>>);

impl Player {
    fn with<T>(&self, f: impl FnOnce(&mut dyn MediaEngine) -> Result<T, PlayError>) -> Result<T, PlayError> {
        match &mut *self.0.lock().unwrap() {
            Ok(e) => f(e.as_mut()),
            Err(e) => Err(e.clone()),
        }
    }
}

fn make_engine(sink: EventSink) -> Result<Box<dyn MediaEngine>, PlayError> {
    match std::env::var("LETSPLAY_ENGINE").as_deref() {
        Ok("fake") => Ok(Box::new(fake::FakeEngine::new(sink))),
        #[cfg(feature = "ffmpeg")]
        Ok("ffmpeg") => Ok(Box::new(lp_engine_ffmpeg::FfmpegEngine::new(sink)?)),
        Ok("mpv") | Err(_) => Ok(Box::new(lp_engine_mpv::MpvEngine::new(sink)?)),
        Ok(other) => Err(PlayError::new(ErrorKind::Engine, format!("이 빌드에 없는 재생 엔진: {other}"))),
    }
}

fn log(m: impl FnOnce() -> String) {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("LETSPLAY_LOG").is_some());
    if *ON {
        eprintln!("[lp] {}", m());
    }
}

// ── 명령: 모두 (async) — mpv 를 화면 스레드에서 기다리면 그리기와 서로 막힐 수 있다

#[derive(serde::Serialize)]
struct Info {
    engine: &'static str,
    capabilities: Capabilities,
    /// 명령줄로 받은 파일이나 주소
    initial: Option<String>,
}

#[tauri::command(async)]
fn player_info(p: Tauri<Player>) -> Result<Info, PlayError> {
    p.with(|e| Ok(Info { engine: e.name(), capabilities: e.capabilities(), initial: std::env::args().nth(1) }))
}

/// 화면에 보일 이름을 돌려준다(주소 안의 비밀번호는 뺀 것)
#[tauri::command(async)]
fn player_open(p: Tauri<Player>, input: String) -> Result<String, PlayError> {
    let m = Media::parse(&input)?;
    log(|| format!("열기 {m:?}"));
    p.with(|e| e.open(&m))?;
    Ok(m.display_name())
}

#[tauri::command(async)]
fn player_stop(p: Tauri<Player>) -> Result<(), PlayError> {
    p.with(|e| e.stop())
}
#[tauri::command(async)]
fn player_pause(p: Tauri<Player>, paused: bool) -> Result<(), PlayError> {
    p.with(|e| e.set_paused(paused))
}
#[tauri::command(async)]
fn player_seek(p: Tauri<Player>, seconds: f64) -> Result<(), PlayError> {
    p.with(|e| e.seek(seconds))
}
#[tauri::command(async)]
fn player_volume(p: Tauri<Player>, volume: f64) -> Result<(), PlayError> {
    p.with(|e| e.set_volume(volume))
}
#[tauri::command(async)]
fn player_speed(p: Tauri<Player>, speed: f64) -> Result<(), PlayError> {
    p.with(|e| e.set_speed(speed))
}
#[tauri::command(async)]
fn player_track(p: Tauri<Player>, kind: TrackKind, id: Option<i64>) -> Result<(), PlayError> {
    p.with(|e| e.select_track(kind, id))
}

#[tauri::command(async)]
fn pick_file(app: AppHandle) -> Option<String> {
    const VIDEO: &[&str] = &["mp4", "mkv", "webm", "mov", "avi", "ts", "m2ts", "mts", "mpg", "mpeg", "m4v", "wmv", "flv", "ogv", "3gp", "mp3", "flac", "m4a", "ogg", "opus", "wav"];
    let f = app.dialog().file().add_filter("영상·음악", VIDEO).add_filter("모든 파일", &["*"]).blocking_pick_file()?;
    Some(f.into_path().ok()?.to_string_lossy().into_owned())
}

#[cfg(target_os = "linux")]
fn attach_video(w: &tauri::WebviewWindow, out: VideoOutput) -> Result<(), String> {
    use gtk::prelude::*;
    let renderer: Box<dyn FrameRenderer> = match out {
        VideoOutput::Renderer(r) => r,
        VideoOutput::Frames(f) => Box::new(lp_render_gl::GlFrameRenderer::new(f)),
    };
    // 웹 화면은 tauri 가 창에 넣어 둔 상자의 마지막 자식이다
    let ui = w.default_vbox().map_err(|e| e.to_string())?.children().pop().ok_or("웹 화면이 없음")?;
    let surface = lp_platform_linux::GtkVideoSurface::install(&ui)?;
    surface.attach(renderer)?;
    let n = surface.draw_counter();
    std::thread::spawn(move || loop {
        let a = n.load(std::sync::atomic::Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_secs(1));
        let d = n.load(std::sync::atomic::Ordering::Relaxed) - a;
        if d > 0 {
            log(|| format!("그리기 {d}/초"));
        }
    });
    Box::leak(Box::new(surface)); // 창과 함께 산다
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn attach_video(_: &tauri::WebviewWindow, _: VideoOutput) -> Result<(), String> {
    Err("이 OS 의 영상 화면은 아직 없음".into())
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![player_info, player_open, player_stop, player_pause, player_seek, player_volume, player_speed, player_track, pick_file])
        .setup(|app| {
            let h = app.handle().clone();
            let mut engine = make_engine(Arc::new(move |e: Event| {
                if !matches!(e, Event::Position(_)) {
                    log(|| format!("{e:?}"));
                }
                let _ = h.emit("player", &e);
            }));
            if let Ok(e) = &mut engine {
                let w = app.get_webview_window("main").ok_or("창이 없음")?;
                if let Some(v) = e.take_video() {
                    if let Err(m) = attach_video(&w, v) {
                        engine = Err(PlayError::new(ErrorKind::Engine, m));
                    }
                }
            }
            if let Err(e) = &engine {
                eprintln!("재생 엔진: {e}");
            }
            app.manage(Player(Mutex::new(engine)));
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("앱을 켜지 못함");
}
