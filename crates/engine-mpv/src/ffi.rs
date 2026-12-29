//! libmpv 를 실행 중에 불러온다. 22.04 는 libmpv.so.1, 24.04 는 .so.2, Windows 는 DLL —
//! 링크하지 않으면 하나의 실행 파일로 모두 쓰고, 사용자가 자기 libmpv 로 바꿀 수도 있다(LGPL).
#![allow(non_camel_case_types)]
use std::ffi::{c_char, c_int, c_void};

pub type handle = *mut c_void;
pub type render_ctx = *mut c_void;

pub const FORMAT_NONE: c_int = 0;
pub const FORMAT_FLAG: c_int = 3;
pub const FORMAT_DOUBLE: c_int = 5;

pub const EVENT_NONE: c_int = 0;
pub const EVENT_SHUTDOWN: c_int = 1;
pub const EVENT_LOG_MESSAGE: c_int = 2;
pub const EVENT_START_FILE: c_int = 6;
pub const EVENT_END_FILE: c_int = 7;
pub const EVENT_FILE_LOADED: c_int = 8;
pub const EVENT_PLAYBACK_RESTART: c_int = 21;
pub const EVENT_PROPERTY_CHANGE: c_int = 22;

pub const END_FILE_ERROR: c_int = 4;
pub const ERR_NOTHING_TO_PLAY: c_int = -15;
pub const ERR_UNKNOWN_FORMAT: c_int = -17;

#[repr(C)]
pub struct event {
    pub id: c_int,
    pub error: c_int,
    pub userdata: u64,
    pub data: *mut c_void,
}
#[repr(C)]
pub struct event_property {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}
#[repr(C)]
pub struct event_log {
    pub prefix: *const c_char,
    pub level: *const c_char,
    pub text: *const c_char,
}
/// 앞의 두 칸만 쓴다(뒤는 판마다 다르다)
#[repr(C)]
pub struct event_end_file {
    pub reason: c_int,
    pub error: c_int,
}

pub const PARAM_API_TYPE: c_int = 1;
pub const PARAM_OPENGL_INIT: c_int = 2;
pub const PARAM_OPENGL_FBO: c_int = 3;
pub const PARAM_FLIP_Y: c_int = 4;
pub const PARAM_X11_DISPLAY: c_int = 8;
pub const PARAM_WL_DISPLAY: c_int = 9;
pub const PARAM_BLOCK_FOR_TARGET_TIME: c_int = 12;

#[repr(C)]
pub struct render_param {
    pub kind: c_int,
    pub data: *mut c_void,
}
#[repr(C)]
pub struct opengl_init {
    pub get_proc_address: extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    pub ctx: *mut c_void,
    /// API 1.x 에만 있다. 2.x 는 읽지 않는다
    pub extra_exts: *const c_char,
}
#[repr(C)]
pub struct opengl_fbo {
    pub fbo: c_int,
    pub w: c_int,
    pub h: c_int,
    pub internal_format: c_int,
}

macro_rules! api {
    ($($f:ident = $sym:literal : fn($($a:ty),*) $(-> $r:ty)?;)*) => {
        /// 한 번 올린 libmpv 는 내리지 않는다. 딸려 온 libavdevice 가 제 주소를 libavformat 에 남겨,
        /// 내린 뒤 같은 앱의 다른 것(FFmpeg 엔진)이 그 주소를 읽으면 죽는다
        pub struct Api { $(pub $f: unsafe extern "C" fn($($a),*) $(-> $r)?,)* _lib: std::mem::ManuallyDrop<libloading::Library> }
        impl Api {
            unsafe fn from(lib: libloading::Library) -> Result<Self, String> {
                Ok(Self { $($f: *lib.get(concat!($sym, "\0").as_bytes()).map_err(|e| e.to_string())?,)* _lib: std::mem::ManuallyDrop::new(lib) })
            }
        }
    };
}
api! {
    api_version = "mpv_client_api_version": fn() -> std::ffi::c_ulong;
    create = "mpv_create": fn() -> handle;
    initialize = "mpv_initialize": fn(handle) -> c_int;
    terminate = "mpv_terminate_destroy": fn(handle);
    set_option_string = "mpv_set_option_string": fn(handle, *const c_char, *const c_char) -> c_int;
    set_property_string = "mpv_set_property_string": fn(handle, *const c_char, *const c_char) -> c_int;
    get_property_string = "mpv_get_property_string": fn(handle, *const c_char) -> *mut c_char;
    observe = "mpv_observe_property": fn(handle, u64, *const c_char, c_int) -> c_int;
    command = "mpv_command": fn(handle, *mut *const c_char) -> c_int;
    wait_event = "mpv_wait_event": fn(handle, f64) -> *mut event;
    request_log = "mpv_request_log_messages": fn(handle, *const c_char) -> c_int;
    wakeup = "mpv_wakeup": fn(handle);
    error_string = "mpv_error_string": fn(c_int) -> *const c_char;
    free = "mpv_free": fn(*mut c_void);
    render_create = "mpv_render_context_create": fn(*mut render_ctx, handle, *mut render_param) -> c_int;
    render_on_update = "mpv_render_context_set_update_callback": fn(render_ctx, Option<extern "C" fn(*mut c_void)>, *mut c_void);
    render_update = "mpv_render_context_update": fn(render_ctx) -> u64;
    render = "mpv_render_context_render": fn(render_ctx, *mut render_param) -> c_int;
    render_free = "mpv_render_context_free": fn(render_ctx);
}

#[cfg(windows)]
const NAMES: &[&str] = &["libmpv-2.dll", "mpv-2.dll"];
#[cfg(target_os = "macos")]
const NAMES: &[&str] = &["libmpv.2.dylib"];
#[cfg(all(unix, not(target_os = "macos")))]
const NAMES: &[&str] = &["libmpv.so.2", "libmpv.so.1"];

/// AppImage: 그래픽 가속은 PC 의 드라이버와 짝인 시스템의 libva 로. 먼저 올려 두면 libmpv 가 그것을 쓴다.
/// 없으면 함께 넣은 것으로 — 가속은 안 되지만 libmpv 가 열린다
#[cfg(target_os = "linux")]
fn preload_va() {
    let Some(app) = std::env::var_os("APPDIR") else { return };
    let own = std::path::Path::new(&app).join("usr/lib/fallback");
    for n in ["libva.so.2", "libva-drm.so.2"] {
        if let Ok(l) = unsafe { libloading::Library::new(n) }.or_else(|_| unsafe { libloading::Library::new(own.join(n)) }) {
            std::mem::forget(l);
        }
    }
}

pub fn load() -> Result<Api, String> {
    #[cfg(target_os = "linux")]
    preload_va();
    // 앱과 함께 넣은 것(AppImage 는 ../lib) 먼저. Windows 는 그것만 — 현재 폴더의 DLL 이 끼어들지 않게
    let beside = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let mut tried: Vec<std::path::PathBuf> = beside.iter().flat_map(|d| [d.clone(), d.join("../lib")]).flat_map(|d| NAMES.iter().map(move |n| d.join(n))).filter(|p| p.exists()).collect();
    if !cfg!(windows) {
        tried.extend(NAMES.iter().map(Into::into));
    }
    let mut last = format!("{} 이 없음", NAMES[0]);
    for p in tried {
        match unsafe { libloading::Library::new(&p) } {
            Ok(lib) => {
                let api = unsafe { Api::from(lib)? };
                let v = unsafe { (api.api_version)() } as u64;
                if !(1..=2).contains(&(v >> 16)) || v < (1 << 16 | 105) {
                    return Err(format!("맞지 않는 libmpv API {}.{}", v >> 16, v & 0xffff));
                }
                return Ok(api);
            }
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}
