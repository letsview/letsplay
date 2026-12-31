//! 리눅스(X11·Wayland): 웹 화면 아래에 GtkGLArea 를 깔고 거기에 영상을 그린다.
//! 창 번호를 넘기는 방식(wid)은 Wayland 에서 안 되므로 쓰지 않는다.
#![cfg(target_os = "linux")]
use glib::translate::ToGlibPtr;
use gtk::{gio, prelude::*};
use lp_core::{FrameRenderer, Graphics, NativeDisplay, RenderTarget, VideoSurface};
use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_uint, c_void, CString};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

mod speakers;
pub use speakers::speakers;

pub struct GtkVideoSurface {
    area: gtk::GLArea,
    slot: Rc<RefCell<Slot>>,
    drawn: Arc<AtomicU64>,
}
#[derive(Default)]
struct Slot {
    renderer: Option<Box<dyn FrameRenderer>>,
    gl: Option<GlLoader>,
}

static DROPPED: Mutex<Vec<PathBuf>> = Mutex::new(vec![]);

/// 웹 화면(wry)은 끌어온 경로를 글자로 바꿔, UTF-8 이 아닌 이름이 깨진다. 같은 것을 여기서도 받아 둔다
fn watch_drops(ui: &gtk::Widget) {
    ui.connect_drag_data_received(|_, _, _, _, data, _, _| {
        let uris = data.uris();
        if !uris.is_empty() {
            *DROPPED.lock().unwrap() = uris.iter().map(|u| from_uri(u)).collect();
        }
    });
}
/// 파일이 아닌 것(웹 주소)은 그대로 둔다
fn from_uri(uri: &str) -> PathBuf {
    glib::filename_from_uri(uri).map_or_else(|_| uri.into(), |(p, _)| p)
}
/// 놓은 것의 원래 경로. `seen` 은 웹 화면이 알려 준 것
pub fn dropped_paths(seen: &[PathBuf]) -> Vec<PathBuf> {
    let d = std::mem::take(&mut *DROPPED.lock().unwrap());
    if d.len() == seen.len() { d } else { seen.to_vec() }
}

/// 창을 만들기 전, 다른 스레드가 없을 때 한 번 부른다.
/// 우분투의 WebKitGTK 는 NVIDIA 드라이버를 보면 가속을 끄는데, 가속이 꺼진 웹 화면은 투명해진 곳의 지난 그림을 지우지 않아
/// 첫 화면이 영상을 가린다(2.50). 그렇다고 NVIDIA 로 그리게 하면 웹 화면이 멈춘다.
/// 그래서 웹 화면(따로 도는 프로세스)만 Mesa 로 그리고, 영상을 그리는 이 프로세스는 NVIDIA 를 그대로 쓴다
pub fn prepare() {
    if !Path::new("/proc/driver/nvidia/version").exists() || WEBVIEW_CHOICES.iter().any(|k| std::env::var_os(k).is_some()) {
        return;
    }
    let Some(mesa) = ["/etc/glvnd/egl_vendor.d", "/usr/share/glvnd/egl_vendor.d"].iter().find_map(|d| mesa_in(Path::new(d))) else { return };
    // EGL 은 드라이버 목록을 처음 쓸 때 한 번만 읽는다. 먼저 읽혀 두면 아래의 환경 변수는 새로 뜨는 프로세스에만 듣는다
    if load_egl_drivers().is_none() {
        return;
    }
    std::env::set_var(EGL_DRIVERS, mesa);
    std::env::set_var("WEBKIT_FORCE_DMABUF_RENDERER", "1"); // NVIDIA 검사를 건너뛴다
    std::env::set_var("WEBKIT_DMABUF_RENDERER_FORCE_SHM", "1"); // 그림은 보통 메모리로 주고받는다
}
const EGL_DRIVERS: &str = "__EGL_VENDOR_LIBRARY_FILENAMES";
/// 사용자가 이 가운데 하나라도 정했으면 건드리지 않는다
const WEBVIEW_CHOICES: [&str; 6] = [EGL_DRIVERS, "__EGL_VENDOR_LIBRARY_DIRS", "WEBKIT_FORCE_DMABUF_RENDERER", "WEBKIT_DMABUF_RENDERER_FORCE_SHM", "WEBKIT_DISABLE_DMABUF_RENDERER", "WEBKIT_DISABLE_COMPOSITING_MODE"];

/// 끄라는 신호(SIGTERM, Ctrl+C)를 받으면 부른다. 주 스레드에서, 엔진을 만들기 전에 부를 것 —
/// libmpv 가 소리를 내려고 부르는 SDL 은 아무도 받지 않는 신호를 가로채고는 끄지 않는다
pub fn on_quit(f: impl Fn() + Clone + 'static) {
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;
    for n in [SIGINT, SIGTERM] {
        let f = f.clone();
        glib::unix_signal_add_local(n, move || {
            f();
            glib::ControlFlow::Continue
        });
    }
}

/// 이만큼 지나도 끝나지 않았으면 뒷정리를 건너뛰고 끝낸다. 저장은 그 전에 되어 있어야 한다
pub fn quit_within(limit: std::time::Duration) {
    unsafe extern "C" {
        fn _exit(code: i32) -> !;
    }
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        eprintln!("끝내다가 멈춰 강제로 끝냄");
        unsafe { _exit(0) }
    });
}

/// 보는 동안 화면이 꺼지거나 잠기지 않게 한다. 돌려준 것을 true 로 부르면 막고 false 로 부르면 푼다.
/// 데스크톱이 답하지 않아도 재생이 기다리지 않게 따로 도는 스레드에서 부탁한다. 앱이 꺼지면 데스크톱이 스스로 푼다
pub fn keep_awake() -> impl Fn(bool) + Send + Sync {
    let (tx, rx) = std::sync::mpsc::channel::<bool>();
    let r = std::thread::Builder::new().name("awake".into()).spawn(move || {
        let (mut bus, mut held) = (None, None::<(usize, u32)>);
        while let Ok(mut on) = rx.recv() {
            on = rx.try_iter().last().unwrap_or(on); // 밀렸으면 마지막 것만
            if on == held.is_some() {
                continue;
            }
            if bus.is_none() {
                bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok();
            }
            let Some(b) = &bus else { continue };
            held = match held.take() {
                Some((i, cookie)) => {
                    let _ = ask(b, &AWAKE[i], AWAKE[i].release, &(cookie,).to_variant());
                    None
                }
                None => AWAKE.iter().enumerate().find_map(|(i, w)| Some((i, ask(b, w, w.hold, &(w.args)())?.child_value(0).get::<u32>()?))),
            };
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
struct Awake {
    name: &'static str,
    path: &'static str,
    hold: &'static str,
    release: &'static str,
    args: fn() -> glib::Variant,
}
const WHY_AWAKE: &str = "영상 재생 중";
/// 앞의 것부터 해 본다. 첫째는 KDE·GNOME·Xfce·Cinnamon 이 함께 쓰는 것
const AWAKE: [Awake; 2] = [
    Awake { name: "org.freedesktop.ScreenSaver", path: "/org/freedesktop/ScreenSaver", hold: "Inhibit", release: "UnInhibit", args: || ("LetsPlay", WHY_AWAKE).to_variant() },
    // 8 = 화면을 쉬게 하지 않는다
    Awake { name: "org.gnome.SessionManager", path: "/org/gnome/SessionManager", hold: "Inhibit", release: "Uninhibit", args: || ("LetsPlay", 0u32, WHY_AWAKE, 8u32).to_variant() },
];
fn ask(bus: &gio::DBusConnection, w: &Awake, method: &str, args: &glib::Variant) -> Option<glib::Variant> {
    bus.call_sync(Some(w.name), w.path, w.name, method, Some(args), None, gio::DBusCallFlags::NONE, 3000, gio::Cancellable::NONE).ok()
}

fn mesa_in(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "json") && p.file_name().is_some_and(|n| n.to_string_lossy().contains("mesa")))
}
fn load_egl_drivers() -> Option<()> {
    const EXTENSIONS: c_int = 0x3055;
    unsafe {
        let lib = libloading::Library::new("libEGL.so.1").ok()?;
        let query = *lib.get::<unsafe extern "C" fn(*const c_void, c_int) -> *const c_char>(b"eglQueryString\0").ok()?;
        let ok = !query(std::ptr::null(), EXTENSIONS).is_null();
        std::mem::forget(lib); // 내리면 읽은 목록도 사라진다
        ok.then_some(())
    }
}

/// 창에 영상 화면을 붙인다. `content` 는 웹 화면이 든 상자. 돌려주는 것은 그린 횟수(측정용)
/// 설치된 글꼴 이름. 화면 스레드에서 부른다
pub fn fonts(content: &gtk::Box) -> Vec<String> {
    let mut v: Vec<String> = content.pango_context().list_families().iter().map(|f| f.name().to_string()).collect();
    v.sort_by_key(|n| n.to_lowercase());
    v.dedup();
    v
}

/// Tauri 는 장식 없는 창의 가장자리 5px 을 크기 조절에 쓰는데, 전체 화면에서도 그래서 화면 구석의 단추가 눌리지 않는다.
/// 전체 화면 동안에는 그 처리기를 멈춘다. 웹 화면 자신은 신호 처리기가 아니라서 그대로 받는다
fn free_edges(ui: &gtk::Widget) {
    use glib::gobject_ffi::*;
    let Some(window) = ui.toplevel() else { return };
    // 웹 화면(tauri)과 창(tao)에 하나씩 있다
    let both = [ui.downgrade(), window.downgrade()];
    let stopped = RefCell::new(vec![]);
    window.connect_window_state_event(move |_, e| {
        let full = e.new_window_state().contains(gtk::gdk::WindowState::FULLSCREEN);
        let mut stopped = stopped.borrow_mut();
        if full == stopped.is_empty() {
            let old = std::mem::take(&mut *stopped);
            for (i, w) in both.iter().enumerate() {
                let Some(w) = w.upgrade() else { continue };
                let o: *mut GObject = w.upcast_ref::<glib::Object>().to_glib_none().0;
                unsafe {
                    old.iter().filter(|(k, _)| *k == i).for_each(|(_, id)| g_signal_handler_unblock(o, *id));
                    for name in [c"button-press-event", c"motion-notify-event"].iter().filter(|_| full) {
                        let signal = g_signal_lookup(name.as_ptr(), gtk::ffi::gtk_widget_get_type());
                        // 한꺼번에 멈추는 함수는 옛 GLib 에서 신호만으로는 되지 않는다
                        let next = || g_signal_handler_find(o, G_SIGNAL_MATCH_ID | G_SIGNAL_MATCH_UNBLOCKED, signal, 0, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
                        for id in std::iter::from_fn(|| Some(next()).filter(|id| *id != 0)) {
                            g_signal_handler_block(o, id);
                            stopped.push((i, id));
                        }
                    }
                }
            }
        }
        glib::Propagation::Proceed
    });
}

/// 영상을 웹 화면 아래에 건다. 다시 부르면 그리는 쪽만 바꾼다. 화면 스레드에서만 부른다
pub fn attach(content: &gtk::Box, renderer: Box<dyn FrameRenderer>) -> Result<Arc<AtomicU64>, String> {
    // 창이 사라질 때까지 산다. 그래픽 자원은 창이 닫힐 때(unrealize) 놓는다
    thread_local!(static SURFACE: std::cell::Cell<Option<&'static GtkVideoSurface>> = const { std::cell::Cell::new(None) });
    let surface = match SURFACE.get() {
        Some(s) => s,
        None => {
            let ui = content.children().pop().ok_or("웹 화면이 없음")?;
            watch_drops(&ui);
            let s = &*Box::leak(Box::new(GtkVideoSurface::install(&ui)?));
            free_edges(&ui);
            SURFACE.set(Some(s));
            s
        }
    };
    surface.attach(renderer)?;
    Ok(surface.draw_counter())
}

impl GtkVideoSurface {
    /// `ui`(투명한 웹 화면)를 영상 위에 얹는다. ui 가 있던 자리에 [영상 + ui] 가 들어간다
    pub fn install(ui: &gtk::Widget) -> Result<Self, String> {
        let parent = ui.parent().and_then(|p| p.downcast::<gtk::Box>().ok()).ok_or("웹 화면이 놓인 상자를 찾지 못함")?;
        let area = gtk::GLArea::new();
        area.set_auto_render(false); // 새 그림이 있을 때만
        area.set_has_alpha(false);
        let slot = Rc::new(RefCell::new(Slot::default()));
        let drawn = Arc::new(AtomicU64::new(0));

        area.connect_realize({
            let slot = slot.clone();
            move |a| {
                if let Err(e) = init(a, &mut slot.borrow_mut()) {
                    eprintln!("영상 화면: {e}");
                }
            }
        });
        area.connect_unrealize({
            let slot = slot.clone();
            move |a| {
                a.make_current();
                let mut s = slot.borrow_mut();
                if let Some(r) = &mut s.renderer {
                    r.release();
                }
                s.gl = None;
            }
        });
        area.connect_render({
            let (slot, drawn) = (slot.clone(), drawn.clone());
            move |a, _| {
                let s = &mut *slot.borrow_mut();
                let Some(gl) = &s.gl else { return glib::Propagation::Stop };
                let k = a.scale_factor();
                let (width, height) = (a.allocated_width() * k, a.allocated_height() * k);
                match &mut s.renderer {
                    Some(r) => r.render(RenderTarget::OpenGlFramebuffer { id: gl.framebuffer(), width, height }),
                    None => gl.clear_black(),
                }
                drawn.fetch_add(1, Ordering::Relaxed);
                glib::Propagation::Stop
            }
        });
        area.connect_resize(|a, _, _| a.queue_render());

        let overlay = gtk::Overlay::new();
        parent.remove(ui);
        overlay.add(&area);
        overlay.add_overlay(ui);
        parent.pack_start(&overlay, true, true, 0);
        overlay.show_all();
        ui.grab_focus();
        Ok(Self { area, slot, drawn })
    }

    /// 지금까지 그린 횟수(측정용)
    pub fn draw_counter(&self) -> Arc<AtomicU64> {
        self.drawn.clone()
    }
}

impl VideoSurface for GtkVideoSurface {
    fn attach(&self, mut renderer: Box<dyn FrameRenderer>) -> Result<(), String> {
        self.detach();
        let (weak, asked) = (glib::SendWeakRef::from(self.area.downgrade()), Arc::new(AtomicBool::new(false)));
        renderer.on_redraw(Arc::new(move || {
            // 여러 번 불려도 화면 스레드에는 한 번만 부탁한다
            if !asked.swap(true, Ordering::AcqRel) {
                let (weak, asked) = (weak.clone(), asked.clone());
                glib::idle_add_full(glib::Priority::HIGH_IDLE, move || {
                    asked.store(false, Ordering::Release);
                    if let Some(a) = weak.upgrade() {
                        a.queue_render();
                    }
                    glib::ControlFlow::Break
                });
            }
        }));
        let mut s = self.slot.borrow_mut();
        s.renderer = Some(renderer);
        let r = if self.area.is_realized() { init(&self.area, &mut s) } else { Ok(()) };
        drop(s);
        self.area.queue_render();
        r
    }

    fn detach(&self) {
        if let Some(mut r) = self.slot.borrow_mut().renderer.take() {
            if self.area.is_realized() {
                self.area.make_current();
            }
            r.release();
        }
        self.area.queue_render();
    }
}

fn init(area: &gtk::GLArea, slot: &mut Slot) -> Result<(), String> {
    area.make_current();
    if let Some(e) = area.error() {
        return Err(format!("OpenGL 을 쓸 수 없음: {e}"));
    }
    if slot.gl.is_none() {
        slot.gl = Some(GlLoader::new(&area.display())?);
    }
    let gl = slot.gl.as_ref().unwrap();
    match &mut slot.renderer {
        Some(r) => r.init(&Graphics::OpenGl { load: &|n| gl.get(n), display: gl.display }),
        None => Ok(()),
    }
}

/// GTK3 는 X11 에서 GLX, Wayland 에서 EGL 을 쓴다. 함수 주소도 같은 쪽에서 찾아야 한다
struct GlLoader {
    find: unsafe extern "C" fn(*const c_char) -> *const c_void,
    display: NativeDisplay,
    _lib: libloading::Library,
}

impl GlLoader {
    fn new(display: &gdk::Display) -> Result<Self, String> {
        let raw: *mut gdk::ffi::GdkDisplay = display.to_glib_none().0;
        let wayland = display.type_().name().contains("Wayland");
        let (gl, find, get) = if wayland {
            ("libEGL.so.1", &b"eglGetProcAddress\0"[..], &b"gdk_wayland_display_get_wl_display\0"[..])
        } else {
            ("libGL.so.1", &b"glXGetProcAddressARB\0"[..], &b"gdk_x11_display_get_xdisplay\0"[..])
        };
        unsafe {
            let lib = libloading::Library::new(gl).map_err(|e| e.to_string())?;
            let find = *lib.get(find).map_err(|e| e.to_string())?;
            // gdk 는 이미 올라와 있다. 한쪽만 넣고 빌드한 gdk 도 있어 링크하지 않고 찾는다
            let gdk = libloading::Library::new("libgdk-3.so.0").map_err(|e| e.to_string())?;
            let get: libloading::Symbol<unsafe extern "C" fn(*mut gdk::ffi::GdkDisplay) -> *mut c_void> = gdk.get(get).map_err(|e| e.to_string())?;
            let native = get(raw);
            Ok(Self { find, display: if wayland { NativeDisplay::Wayland(native) } else { NativeDisplay::X11(native) }, _lib: lib })
        }
    }
    fn get(&self, name: &str) -> *const c_void {
        CString::new(name).map_or(std::ptr::null(), |n| unsafe { (self.find)(n.as_ptr()) })
    }
    /// GtkGLArea 는 자기 프레임버퍼에 그리게 한다(0 번이 아니다)
    fn framebuffer(&self) -> u32 {
        const FRAMEBUFFER_BINDING: c_uint = 0x8CA6;
        let mut id: c_int = 0;
        let p = self.get("glGetIntegerv");
        if !p.is_null() {
            unsafe { std::mem::transmute::<*const c_void, unsafe extern "C" fn(c_uint, *mut c_int)>(p)(FRAMEBUFFER_BINDING, &mut id) };
        }
        id as u32
    }
    fn clear_black(&self) {
        let (color, clear) = (self.get("glClearColor"), self.get("glClear"));
        if !color.is_null() && !clear.is_null() {
            unsafe {
                std::mem::transmute::<*const c_void, unsafe extern "C" fn(f32, f32, f32, f32)>(color)(0.0, 0.0, 0.0, 1.0);
                std::mem::transmute::<*const c_void, unsafe extern "C" fn(c_uint)>(clear)(0x4000);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_mesa_driver_file() {
        let d = std::env::temp_dir().join(format!("lp-egl-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("10_nvidia.json"), "").unwrap();
        assert_eq!(mesa_in(&d), None);
        std::fs::write(d.join("50_mesa.json"), "").unwrap();
        assert_eq!(mesa_in(&d), Some(d.join("50_mesa.json")));
        std::fs::remove_dir_all(d).unwrap();
        assert_eq!(mesa_in(Path::new("/없는 폴더")), None);
    }
    #[test]
    fn dropped_names_keep_their_bytes() {
        use std::os::unix::ffi::OsStrExt;
        assert_eq!(from_uri("file:///a/%BF%B5%20%BB%F3.mkv").as_os_str().as_bytes(), b"/a/\xbf\xb5 \xbb\xf3.mkv");
        assert_eq!(from_uri("https://h/v.mp4"), PathBuf::from("https://h/v.mp4"));
        *DROPPED.lock().unwrap() = vec!["/a".into()];
        assert_eq!(dropped_paths(&["/x".into()]), [PathBuf::from("/a")]);
        assert_eq!(dropped_paths(&["/x".into()]), [PathBuf::from("/x")]);
    }
}
