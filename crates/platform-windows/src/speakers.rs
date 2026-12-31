//! 소리 장치의 채널 수
use std::time::Duration;
use windows::core::HSTRING;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

/// `device` 는 엔진이 부르는 이름("{…}"), 비었거나 없는 것이면 기본 장치. 장치가 없거나 답이 늦으면 None
pub fn speakers(device: &str) -> Option<usize> {
    let (tx, rx) = std::sync::mpsc::channel();
    // 엔진은 재생 장치마다 같은 앞부분을 떼고 부른다
    let device = HSTRING::from(if device.starts_with("{0.") { device.to_string() } else { format!("{{0.0.0.00000000}}.{device}") });
    std::thread::spawn(move || unsafe {
        let ready = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let _ = tx.send(ask(&device));
        if ready {
            CoUninitialize();
        }
    });
    rx.recv_timeout(Duration::from_millis(500)).ok()?
}

unsafe fn ask(device: &HSTRING) -> Option<usize> {
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let d = all.GetDevice(device).or_else(|_| all.GetDefaultAudioEndpoint(eRender, eConsole)).ok()?;
        let format = d.Activate::<IAudioClient>(CLSCTX_ALL, None).ok()?.GetMixFormat().ok()?;
        let n = (*format).nChannels as usize;
        CoTaskMemFree(Some(format as _));
        Some(n)
    }
}

/// 장치가 있든 없든 탈 없이 답한다
#[test]
fn answers() {
    assert!(speakers("").is_none_or(|n| n > 0));
    assert_eq!(speakers("없는 장치"), speakers(""));
}
