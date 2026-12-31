//! Windows: 웹 화면 아래에 자식 창을 깔고 거기에 OpenGL(WGL)로 영상을 그린다.
//! 그리는 일은 따로 도는 스레드가 한다 — 창을 끌거나 크기를 바꾸는 동안 화면 스레드는 Windows 가 붙들고 있다.
#![cfg(windows)]
use lp_core::{FrameRenderer, Graphics, NativeDisplay, RenderTarget};
use std::cell::Cell;
use std::ffi::{c_void, CString};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows_sys::core::{w, PCSTR};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::OpenGL::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::Power::*;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

mod speakers;
pub use speakers::speakers;

enum Job {
    /// 그리는 쪽을 바꾼다. 앞의 것은 놓아 준다
    Attach(Box<dyn FrameRenderer>, Sender<Result<(), String>>),
    Draw,
    Size(i32, i32),
    /// 창이 사라진다. 그래픽 자원을 놓고 끝낸다
    Quit(Sender<()>),
}

#[derive(Clone, Copy)]
struct Surface {
    jobs: &'static Sender<Job>,
    drawn: &'static Arc<AtomicU64>,
}
thread_local!(static SURFACE: Cell<Option<Surface>> = const { Cell::new(None) });

/// 영상을 웹 화면 아래에 건다. 다시 부르면 그리는 쪽만 바꾼다. 창을 만든 스레드에서만 부른다.
/// 돌려주는 것은 그린 횟수(측정용)
pub fn attach(window: *mut c_void, renderer: Box<dyn FrameRenderer>) -> Result<Arc<AtomicU64>, String> {
    let surface = match SURFACE.get() {
        Some(s) => s,
        None => {
            let s = install(window)?;
            SURFACE.set(Some(s));
            s
        }
    };
    let (tx, rx) = channel();
    surface.jobs.send(Job::Attach(renderer, tx)).map_err(|_| "영상 화면이 닫힘")?;
    wait(&rx).ok_or("영상 화면이 답하지 않음")??;
    Ok(surface.drawn.clone())
}

/// 그래픽 드라이버가 이 스레드의 창에 말을 걸 수 있어, 기다리는 동안에도 그것은 받아 준다
fn wait<T>(rx: &Receiver<T>) -> Option<T> {
    loop {
        match rx.recv_timeout(Duration::from_millis(5)) {
            Ok(v) => return Some(v),
            Err(RecvTimeoutError::Disconnected) => return None,
            Err(RecvTimeoutError::Timeout) => unsafe {
                let mut m = std::mem::zeroed();
                PeekMessageW(&mut m, null_mut(), 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
            },
        }
    }
}

fn failed(what: &str) -> String {
    format!("{what}: {}", std::io::Error::last_os_error())
}

fn install(parent: HWND) -> Result<Surface, String> {
    unsafe {
        let module = GetModuleHandleW(null());
        let class = WNDCLASSW {
            style: CS_OWNDC, // 다른 스레드가 이 창의 DC 를 계속 쥔다
            lpfnWndProc: Some(on_video),
            hInstance: module,
            lpszClassName: w!("LetsPlayVideo"),
            ..std::mem::zeroed()
        };
        if RegisterClassW(&class) == 0 {
            return Err(failed("영상 창을 등록하지 못함"));
        }
        let (width, height) = size(parent);
        // 마우스와 글쇠는 위에 있는 웹 화면의 것이라 꺼 둔다(WS_DISABLED).
        // WS_CLIPSIBLINGS 는 쓰지 않는다. 투명해도 웹 화면의 창이 위를 다 덮고 있어, 그리는 것이 모두 잘려 나간다
        let child = CreateWindowExW(WS_EX_NOPARENTNOTIFY, class.lpszClassName, null(), WS_CHILD | WS_VISIBLE | WS_DISABLED, 0, 0, width, height, parent, null_mut(), module, null());
        if child.is_null() {
            return Err(failed("영상 창을 만들지 못함"));
        }
        let screen = match Screen::new(child) {
            Ok(s) => s,
            Err(e) => {
                DestroyWindow(child);
                return Err(e);
            }
        };
        SetWindowPos(child, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        let (tx, rx) = channel();
        let s = Surface { jobs: Box::leak(Box::new(tx)), drawn: Box::leak(Box::default()) };
        std::thread::Builder::new().name("video".into()).spawn(move || run(screen, rx, s, width, height)).map_err(|e| e.to_string())?;
        SetWindowSubclass(parent, Some(on_parent), 1, child as usize);
        Ok(s)
    }
}

unsafe fn size(w: HWND) -> (i32, i32) {
    let mut r = std::mem::zeroed();
    GetClientRect(w, &mut r);
    (r.right, r.bottom)
}

/// 앱의 창이 커지면 영상 창도 커진다
unsafe extern "system" fn on_parent(w: HWND, m: u32, a: WPARAM, b: LPARAM, _: usize, child: usize) -> LRESULT {
    let r = DefSubclassProc(w, m, a, b);
    // Tauri 는 투명한 창의 바탕을 영상 위에까지 칠한다. 멈춰 있으면 다음 그림이 없으므로 다시 그린다
    if m == WM_PAINT {
        if let Some(s) = SURFACE.get() {
            let _ = s.jobs.send(Job::Draw);
        }
    }
    if m == WM_SIZE && a != SIZE_MINIMIZED as usize {
        let (width, height) = size(w);
        SetWindowPos(child as HWND, HWND_BOTTOM, 0, 0, width, height, SWP_NOACTIVATE);
        // Tauri 는 장식 없는 창의 가장자리를 크기 조절에 쓰는데, 전체 화면에서도 그래서 화면 구석의 단추가 눌리지 않는다
        let edges = FindWindowExW(w, null_mut(), w!("TAURI_DRAG_RESIZE_BORDERS"), null());
        if !edges.is_null() {
            ShowWindow(edges, if fills_monitor(w) { SW_HIDE } else { SW_SHOWNA });
        }
    }
    r
}

unsafe fn fills_monitor(w: HWND) -> bool {
    let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..std::mem::zeroed() };
    let mut r: RECT = std::mem::zeroed();
    GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut i);
    GetWindowRect(w, &mut r);
    let m = i.rcMonitor;
    r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
}

unsafe extern "system" fn on_video(w: HWND, m: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    let tell = |j| SURFACE.get().is_some_and(|s| s.jobs.send(j).is_ok());
    match m {
        WM_ERASEBKGND => return 1, // 지우면 깜빡인다. 늘 전체를 그린다
        WM_PAINT => {
            ValidateRect(w, null());
            tell(Job::Draw);
            return 0;
        }
        WM_SIZE => {
            tell(Job::Size((b & 0xffff) as i32, (b >> 16 & 0xffff) as i32));
        }
        WM_DESTROY => {
            let (tx, rx) = channel();
            if tell(Job::Quit(tx)) {
                wait(&rx);
            }
        }
        _ => {}
    }
    DefWindowProcW(w, m, a, b)
}

/// 창 하나의 OpenGL. 창의 스레드에서 만들고, 그 뒤로는 그리는 스레드만 쓴다
struct Screen {
    dc: HDC,
    context: HGLRC,
    library: HMODULE,
}
unsafe impl Send for Screen {}

impl Screen {
    fn new(window: HWND) -> Result<Self, String> {
        unsafe {
            let dc = GetDC(window);
            let want = PIXELFORMATDESCRIPTOR {
                nSize: size_of::<PIXELFORMATDESCRIPTOR>() as u16,
                nVersion: 1,
                dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
                iPixelType: PFD_TYPE_RGBA,
                cColorBits: 24,
                iLayerType: PFD_MAIN_PLANE as u8,
                ..std::mem::zeroed()
            };
            let format = ChoosePixelFormat(dc, &want);
            if format == 0 || SetPixelFormat(dc, format, &want) == 0 {
                return Err(failed("OpenGL 화면을 고르지 못함"));
            }
            // 판을 정하지 않으면 드라이버의 가장 높은 호환 판을 준다
            let context = wglCreateContext(dc);
            if context.is_null() {
                return Err(failed("OpenGL 을 쓸 수 없음"));
            }
            Ok(Self { dc, context, library: LoadLibraryExW(w!("opengl32.dll"), null_mut(), LOAD_LIBRARY_SEARCH_DEFAULT_DIRS) })
        }
    }
    /// 1.1 까지의 함수는 DLL 에, 그 뒤의 것은 드라이버에 있다
    fn find(&self, name: &str) -> *const c_void {
        let Ok(c) = CString::new(name) else { return null() };
        let n = c.as_ptr() as PCSTR;
        unsafe {
            match wglGetProcAddress(n).map_or(0, |f| f as usize) {
                // 드라이버에 따라 없다는 뜻으로 돌려주는 값들
                0..=3 | usize::MAX => GetProcAddress(self.library, n).map_or(null(), |f| f as *const c_void),
                f => f as *const c_void,
            }
        }
    }
    fn begin(&self) -> Result<(), String> {
        unsafe {
            if wglMakeCurrent(self.dc, self.context) == 0 {
                return Err(failed("OpenGL 을 시작하지 못함"));
            }
            if std::env::var_os("LETSPLAY_LOG").is_some() {
                let s = |n| Some(glGetString(n)).filter(|p| !p.is_null()).map_or("?".into(), |p| std::ffi::CStr::from_ptr(p.cast()).to_string_lossy());
                eprintln!("[lp] OpenGL {} / {}", s(GL_RENDERER), s(GL_VERSION));
            }
            // 기본 드라이버(1.1)로는 셰이더를 쓸 수 없다
            if self.find("glCreateShader").is_null() {
                return Err("그래픽 드라이버가 OpenGL 2 이상을 지원하지 않음. 그래픽 드라이버를 설치해 보세요".into());
            }
            let f = self.find("wglSwapIntervalEXT");
            if !f.is_null() {
                std::mem::transmute::<*const c_void, unsafe extern "system" fn(i32) -> i32>(f)(1); // 찢어지지 않게
            }
        }
        Ok(())
    }
}

fn run(screen: Screen, jobs: Receiver<Job>, me: Surface, mut width: i32, mut height: i32) {
    let ready = screen.begin();
    let asked = Arc::new(AtomicBool::new(false));
    let mut renderer: Option<Box<dyn FrameRenderer>> = None;
    let mut done = None;
    while let Ok(first) = jobs.recv() {
        // 밀린 것을 모아 한 번만 그린다
        for j in std::iter::once(first).chain(jobs.try_iter()) {
            match j {
                Job::Draw => {}
                Job::Size(w, h) => (width, height) = (w, h),
                Job::Quit(tx) => done = Some(tx),
                Job::Attach(mut r, tx) => {
                    if let Some(mut old) = renderer.take() {
                        old.release();
                    }
                    let _ = tx.send(ready.clone().and_then(|_| {
                        let asked = asked.clone();
                        r.on_redraw(Arc::new(move || {
                            if !asked.swap(true, Ordering::AcqRel) {
                                let _ = me.jobs.send(Job::Draw);
                            }
                        }));
                        r.init(&Graphics::OpenGl { load: &|n| screen.find(n), display: NativeDisplay::None })?;
                        renderer = Some(r);
                        Ok(())
                    }));
                }
            }
        }
        if done.is_some() {
            break;
        }
        asked.store(false, Ordering::Release);
        if ready.is_err() || width <= 0 || height <= 0 {
            continue;
        }
        match &mut renderer {
            Some(r) => r.render(RenderTarget::OpenGlFramebuffer { id: 0, width, height }),
            None => unsafe {
                glClearColor(0.0, 0.0, 0.0, 1.0);
                glClear(GL_COLOR_BUFFER_BIT);
            },
        }
        unsafe { SwapBuffers(screen.dc) };
        me.drawn.fetch_add(1, Ordering::Relaxed);
    }
    if let Some(mut r) = renderer {
        r.release();
    }
    unsafe {
        wglMakeCurrent(null_mut(), null_mut());
        wglDeleteContext(screen.context);
    }
    if let Some(tx) = done {
        let _ = tx.send(());
    }
}

/// 설치된 글꼴 이름
pub fn fonts() -> Vec<String> {
    unsafe extern "system" fn each(f: *const LOGFONTW, _: *const TEXTMETRICW, _: u32, out: LPARAM) -> i32 {
        let name = &(*f).lfFaceName;
        let name = String::from_utf16_lossy(&name[..name.iter().position(|c| *c == 0).unwrap_or(name.len())]);
        // @ 로 시작하는 것은 같은 글꼴의 세로쓰기용이다
        if !name.is_empty() && !name.starts_with('@') {
            (*(out as *mut Vec<String>)).push(name);
        }
        1
    }
    let mut v: Vec<String> = vec![];
    unsafe {
        let dc = GetDC(null_mut());
        let all = LOGFONTW { lfCharSet: DEFAULT_CHARSET, ..std::mem::zeroed() };
        EnumFontFamiliesExW(dc, &all, Some(each), &mut v as *mut _ as LPARAM, 0);
        ReleaseDC(null_mut(), dc);
    }
    v.sort_by_key(|n| n.to_lowercase());
    v.dedup(); // 글자 종류마다 한 번씩 나온다
    v
}

/// 보는 동안 화면이 꺼지거나 잠기지 않게 한다. 돌려준 것을 true 로 부르면 막고 false 로 부르면 푼다.
/// Windows 는 부탁한 스레드가 살아 있는 동안만 들어주므로 스레드 하나를 둔다. 앱이 꺼지면 저절로 풀린다
pub fn keep_awake() -> impl Fn(bool) + Send + Sync {
    let (tx, rx) = channel::<bool>();
    let r = std::thread::Builder::new().name("awake".into()).spawn(move || {
        for on in rx {
            unsafe { SetThreadExecutionState(if on { ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS }) };
        }
    });
    if let Err(e) = r {
        eprintln!("화면 꺼짐을 막지 못함: {e}");
    }
    let tx = Mutex::new(tx);
    move |on| {
        let _ = tx.lock().unwrap().send(on);
    }
}
