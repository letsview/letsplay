//! 앱 없이 영상 자리만 본다: window 영상 [초]
//! 재생하면서 창 크기를 바꾸고, 그리는 쪽을 갈아 끼우고, 닫는다
#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    use lp_core::*;
    use std::sync::{atomic::Ordering, Arc};
    use std::time::{Duration, Instant};
    use windows_sys::core::w;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    let a: Vec<String> = std::env::args().collect();
    let long: u64 = a.get(2).map_or(12, |s| s.parse().unwrap());
    let start = Instant::now();
    let make = move || {
        let sink: EventSink = Arc::new(move |e| {
            if !matches!(e, Event::Position(_)) {
                println!("{:.2} {e:?}", start.elapsed().as_secs_f32());
            }
        });
        let mut e = lp_engine_mpv::MpvEngine::new(sink).unwrap();
        let r: Box<dyn FrameRenderer> = match e.take_video().unwrap() {
            VideoOutput::Renderer(r) => r,
            VideoOutput::Frames(f) => Box::new(lp_render_gl::GlFrameRenderer::new(f)),
        };
        (e, r)
    };
    let pump = |until: u64| unsafe {
        let mut m = std::mem::zeroed();
        while start.elapsed() < Duration::from_secs(until) {
            while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&m);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    unsafe {
        let class = WNDCLASSW { lpfnWndProc: Some(DefWindowProcW), hInstance: GetModuleHandleW(std::ptr::null()), lpszClassName: w!("Test"), ..std::mem::zeroed() };
        RegisterClassW(&class);
        let window = CreateWindowExW(0, w!("Test"), w!("LetsPlay 시험"), WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN, 0, 0, 640, 360, std::ptr::null_mut(), std::ptr::null_mut(), class.hInstance, std::ptr::null());
        println!("글꼴 {}개 {:?}", lp_platform_windows::fonts().len(), lp_platform_windows::fonts().first());
        let awake = lp_platform_windows::keep_awake();
        awake(true);
        let (mut e, r) = make();
        let drawn = lp_platform_windows::attach(window, r).unwrap();
        println!("{:.2} 붙임", start.elapsed().as_secs_f32());
        e.open(&Media::parse(&a[1]).unwrap(), 0.0).unwrap();
        let part = long / 3;
        pump(part);
        let n = drawn.load(Ordering::Relaxed);
        SetWindowPos(window, std::ptr::null_mut(), 0, 0, 960, 700, SWP_NOMOVE | SWP_NOZORDER);
        println!("{:.2} 크기 바꿈, 그린 횟수 {n}", start.elapsed().as_secs_f32());
        pump(part * 2);
        let (mut e2, r) = make();
        let again = lp_platform_windows::attach(window, r).unwrap();
        drop(e);
        println!("{:.2} 엔진 바꿈, 그린 횟수 {}", start.elapsed().as_secs_f32(), again.load(Ordering::Relaxed));
        e2.open(&Media::parse(&a[1]).unwrap(), 0.0).unwrap();
        pump(long);
        println!("그린 횟수 {}", again.load(Ordering::Relaxed));
        awake(false);
        DestroyWindow(window);
        println!("{:.2} 창 닫음", start.elapsed().as_secs_f32());
        drop(e2);
        println!("{:.2} 끝", start.elapsed().as_secs_f32());
    }
}
