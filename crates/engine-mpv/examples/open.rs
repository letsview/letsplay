//! 화면 없이 주소만 열어 본다: open 주소
//! 열지 못한 까닭은 LETSPLAY_MPV_LOG 의 기록에 남는다(scripts/certs.sh 가 읽는다)
use lp_core::*;
use std::sync::{mpsc::channel, Arc, Mutex};

fn main() {
    let address = std::env::args().nth(1).expect("주소");
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let sink: EventSink = Arc::new(move |e| drop(tx.lock().unwrap().send(e)));
    let mut e = lp_engine_mpv::MpvEngine::new(sink).unwrap();
    e.open(&Media::parse(&address).unwrap(), 0.0).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        match rx.recv_timeout(end.saturating_duration_since(std::time::Instant::now())) {
            Ok(Event::State(State::Playing)) => return println!("열림"),
            Ok(Event::Error(e)) => return println!("못 엶: {e:?}"),
            Ok(_) => {}
            Err(_) => return println!("시간이 다 됨"),
        }
    }
}
