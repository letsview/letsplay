use crate::{ffi, Mpv};
use lp_core::{FrameRenderer, Graphics, NativeDisplay, RedrawFn, RenderTarget};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::{atomic::Ordering, Arc, Mutex};

pub(crate) struct MpvRenderer {
    mpv: Arc<Mpv>,
    ctx: ffi::render_ctx,
    clear: Option<Clear>,
}
unsafe impl Send for MpvRenderer {}

impl MpvRenderer {
    pub fn new(mpv: Arc<Mpv>) -> Self {
        Self { mpv, ctx: std::ptr::null_mut(), clear: None }
    }
}

/// 화면을 검게 지우는 데 쓰는 OpenGL 함수
struct Clear {
    bind: unsafe extern "system" fn(u32, u32),
    color: unsafe extern "system" fn(f32, f32, f32, f32),
    clear: unsafe extern "system" fn(u32),
}
impl Clear {
    fn new(load: Loader) -> Option<Self> {
        let [bind, color, clear] = ["glBindFramebuffer", "glClearColor", "glClear"].map(load);
        if bind.is_null() || color.is_null() || clear.is_null() {
            return None;
        }
        unsafe { Some(Self { bind: std::mem::transmute::<*const c_void, unsafe extern "system" fn(u32, u32)>(bind), color: std::mem::transmute::<*const c_void, unsafe extern "system" fn(f32, f32, f32, f32)>(color), clear: std::mem::transmute::<*const c_void, unsafe extern "system" fn(u32)>(clear) }) }
    }
    unsafe fn black(&self, fbo: u32) {
        const FRAMEBUFFER: u32 = 0x8D40;
        const COLOR_BUFFER_BIT: u32 = 0x4000;
        (self.bind)(FRAMEBUFFER, fbo);
        (self.color)(0.0, 0.0, 0.0, 1.0);
        (self.clear)(COLOR_BUFFER_BIT);
    }
}

type Loader<'a> = &'a dyn Fn(&str) -> *const c_void;

extern "C" fn load(ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    let f = unsafe { &*(ctx as *const Loader) };
    unsafe { CStr::from_ptr(name) }.to_str().map_or(std::ptr::null_mut(), |n| f(n) as *mut c_void)
}
extern "C" fn updated(ctx: *mut c_void) {
    let f = unsafe { &*(ctx as *const Mutex<Option<RedrawFn>>) }.lock().unwrap().clone();
    if let Some(f) = f {
        f();
    }
}

const VENDOR: u32 = 0x1F00;
const RENDERER: u32 = 0x1F01;
/// 화면을 그리는 드라이버가 알려 주는 이름
fn graphics(load: Loader, what: u32) -> String {
    let f = load("glGetString");
    if f.is_null() {
        return String::new();
    }
    let name = unsafe { std::mem::transmute::<*const c_void, unsafe extern "system" fn(u32) -> *const c_char>(f)(what) };
    if name.is_null() { String::new() } else { unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned() }
}
fn software(name: &str) -> bool {
    ["llvmpipe", "softpipe", "swrast", "SwiftShader"].iter().any(|n| name.contains(n))
}

impl FrameRenderer for MpvRenderer {
    fn init(&mut self, gfx: &Graphics<'_>) -> Result<(), String> {
        let Graphics::OpenGl { load: loader, display } = gfx else { return Err("OpenGL 이 아님".into()) };
        self.release();
        self.clear = Clear::new(loader);
        self.mpv.nvidia.store(graphics(loader, VENDOR).contains("NVIDIA"), Ordering::SeqCst);
        self.mpv.choose_decoder().map_err(|e| e.message)?;
        // 그래픽 카드 없이 CPU 로 그릴 때(가상 머신 등) mpv 0.37 + Mesa 25 는 자주 검은 화면을 낸다.
        // 단순한 그리기는 괜찮고 훨씬 가볍다
        self.mpv.set("gpu-dumb-mode", if software(&graphics(loader, RENDERER)) { "yes" } else { "auto" }).map_err(|e| e.message)?;
        // 함수 주소는 만드는 동안에만 찾는다
        let mut init = ffi::opengl_init { get_proc_address: load, ctx: loader as *const Loader as *mut c_void, extra_exts: std::ptr::null() };
        let mut params = vec![
            ffi::render_param { kind: ffi::PARAM_API_TYPE, data: c"opengl".as_ptr() as *mut c_void },
            ffi::render_param { kind: ffi::PARAM_OPENGL_INIT, data: (&raw mut init).cast() },
        ];
        match *display {
            NativeDisplay::X11(d) => params.push(ffi::render_param { kind: ffi::PARAM_X11_DISPLAY, data: d }),
            NativeDisplay::Wayland(d) => params.push(ffi::render_param { kind: ffi::PARAM_WL_DISPLAY, data: d }),
            _ => {}
        }
        params.push(ffi::render_param { kind: 0, data: std::ptr::null_mut() });
        let api = &self.mpv.api;
        unsafe {
            let r = (api.render_create)(&mut self.ctx, self.mpv.h, params.as_mut_ptr());
            if r < 0 {
                self.ctx = std::ptr::null_mut();
                return Err(self.mpv.err(r));
            }
            (api.render_on_update)(self.ctx, Some(updated), &self.mpv.redraw as *const _ as *mut c_void);
        }
        Ok(())
    }

    fn on_redraw(&mut self, f: RedrawFn) {
        *self.mpv.redraw.lock().unwrap() = Some(f);
    }

    fn render(&mut self, target: RenderTarget) {
        let RenderTarget::OpenGlFramebuffer { id, width, height } = target else { return };
        if self.ctx.is_null() {
            return;
        }
        let mut fbo = ffi::opengl_fbo { fbo: id as c_int, w: width, h: height, internal_format: 0 };
        // 화면 스레드를 다음 프레임 때까지 붙잡지 않는다(웹 화면도 같은 스레드다)
        let (mut flip, mut block): (c_int, c_int) = (1, 0);
        let mut params = [
            ffi::render_param { kind: ffi::PARAM_OPENGL_FBO, data: (&raw mut fbo).cast() },
            ffi::render_param { kind: ffi::PARAM_FLIP_Y, data: (&raw mut flip).cast() },
            ffi::render_param { kind: ffi::PARAM_BLOCK_FOR_TARGET_TIME, data: (&raw mut block).cast() },
            ffi::render_param { kind: 0, data: std::ptr::null_mut() },
        ];
        unsafe {
            (self.mpv.api.render_update)(self.ctx);
            // 가리는 동안에도 그리게 해야 mpv 가 기다리지 않는다
            (self.mpv.api.render)(self.ctx, params.as_mut_ptr());
            if self.mpv.cover.load(Ordering::SeqCst) != crate::SHOWN {
                if let Some(c) = &self.clear {
                    c.black(id);
                }
            }
        }
    }

    fn release(&mut self) {
        if !self.ctx.is_null() {
            unsafe {
                (self.mpv.api.render_on_update)(self.ctx, None, std::ptr::null_mut());
                (self.mpv.api.render_free)(self.ctx);
            }
            self.ctx = std::ptr::null_mut();
        }
    }
}

impl Drop for MpvRenderer {
    fn drop(&mut self) {
        self.release();
    }
}
