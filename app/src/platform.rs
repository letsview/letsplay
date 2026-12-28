//! OS 를 가르는 유일한 곳. 새 플랫폼은 여기의 함수를 채운다.
use lp_core::FrameRenderer;
use std::path::PathBuf;
use std::sync::{atomic::AtomicU64, Arc};

#[cfg(target_os = "linux")]
pub fn attach_video(w: &tauri::WebviewWindow, r: Box<dyn FrameRenderer>) -> Result<Arc<AtomicU64>, String> {
    lp_platform_linux::attach(&w.default_vbox().map_err(|e| e.to_string())?, r)
}

#[cfg(not(target_os = "linux"))]
pub fn attach_video(_: &tauri::WebviewWindow, _: Box<dyn FrameRenderer>) -> Result<Arc<AtomicU64>, String> {
    Err("이 OS 의 영상 화면은 아직 없음".into())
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
