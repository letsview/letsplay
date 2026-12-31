//! 소리 서버(PulseAudio·PipeWire)에 장치의 채널 수를 묻는다. libmpv 는 소리 서버를 쓸 때 이것을 알려 주지 않는다
use std::ffi::CString;
use std::time::Duration;

/// `device` 는 소리 서버가 부르는 이름, 비었거나 없는 것이면 기본 장치. 소리 서버가 없거나 답이 늦으면 None
pub fn speakers(device: &str) -> Option<usize> {
    let (tx, rx) = std::sync::mpsc::channel();
    let device = CString::new(device).ok()?;
    std::thread::spawn(move || tx.send(futures::executor::block_on(ask(device))));
    rx.recv_timeout(Duration::from_millis(500)).ok()?
}

async fn ask(device: CString) -> Option<usize> {
    let server = pulseaudio::Client::from_env(c"LetsPlay").ok()?;
    let sinks = server.list_sinks().await.ok()?;
    let find = |name: &CString| sinks.iter().find(|s| s.name == *name).map(|s| s.sample_spec.channels as usize);
    match find(&device) {
        Some(n) => Some(n),
        None => find(&server.server_info().await.ok()?.default_sink_name?),
    }
}
