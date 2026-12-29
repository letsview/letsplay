//! OS 를 가르는 유일한 곳. 새 플랫폼은 여기의 함수를 채운다.
use lp_core::FrameRenderer;
use std::path::PathBuf;
use std::sync::{atomic::AtomicU64, Arc};

/// 창을 만들기 전에 할 일
pub fn prepare() {
    #[cfg(target_os = "linux")]
    lp_platform_linux::prepare();
}

/// 밖에서 끄라고 하면 부른다. 엔진을 만들기 전에 부를 것
pub fn on_quit(f: impl Fn() + Clone + 'static) {
    #[cfg(target_os = "linux")]
    lp_platform_linux::on_quit(f);
    #[cfg(not(target_os = "linux"))]
    let _ = f;
}

/// 끝내다가 드라이버나 끊긴 서버를 기다리느라 멈춰도 이 안에는 끝낸다
pub fn quit_within(limit: std::time::Duration) {
    #[cfg(target_os = "linux")]
    lp_platform_linux::quit_within(limit);
    #[cfg(not(target_os = "linux"))]
    let _ = limit;
}

#[cfg(target_os = "linux")]
pub fn attach_video(w: &tauri::WebviewWindow, r: Box<dyn FrameRenderer>) -> Result<Arc<AtomicU64>, String> {
    lp_platform_linux::attach(&w.default_vbox().map_err(|e| e.to_string())?, r)
}

#[cfg(windows)]
pub fn attach_video(w: &tauri::WebviewWindow, r: Box<dyn FrameRenderer>) -> Result<Arc<AtomicU64>, String> {
    lp_platform_windows::attach(w.hwnd().map_err(|e| e.to_string())?.0, r)
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn attach_video(_: &tauri::WebviewWindow, _: Box<dyn FrameRenderer>) -> Result<Arc<AtomicU64>, String> {
    Err("이 OS 의 영상 화면은 아직 없음".into())
}

/// 자막에 쓸 수 있는 글꼴. 모르면 빈 목록 — 화면에는 시스템 기본만 나온다
#[cfg(target_os = "linux")]
pub fn fonts(w: &tauri::WebviewWindow) -> Vec<String> {
    w.default_vbox().map(|b| lp_platform_linux::fonts(&b)).unwrap_or_default()
}
#[cfg(windows)]
pub fn fonts(_: &tauri::WebviewWindow) -> Vec<String> {
    lp_platform_windows::fonts()
}
#[cfg(not(any(target_os = "linux", windows)))]
pub fn fonts(_: &tauri::WebviewWindow) -> Vec<String> {
    vec![]
}

/// 화면이 꺼지지 않게 막고(true) 푸는(false) 것
#[cfg(target_os = "linux")]
pub fn keep_awake() -> impl Fn(bool) + Send + Sync {
    lp_platform_linux::keep_awake()
}
#[cfg(windows)]
pub fn keep_awake() -> impl Fn(bool) + Send + Sync {
    lp_platform_windows::keep_awake()
}
#[cfg(not(any(target_os = "linux", windows)))]
pub fn keep_awake() -> impl Fn(bool) + Send + Sync {
    |_| {}
}

/// 끌어다 놓은 것의 원래 경로
#[cfg(target_os = "linux")]
pub fn dropped_paths(seen: &[PathBuf]) -> Vec<PathBuf> {
    lp_platform_linux::dropped_paths(seen)
}
#[cfg(not(target_os = "linux"))]
pub fn dropped_paths(seen: &[PathBuf]) -> Vec<PathBuf> {
    seen.to_vec()
}
