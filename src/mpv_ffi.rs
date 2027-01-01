#![allow(non_camel_case_types, dead_code)]

use crate::config::exe_dir;
use libloading::os::windows::{Library as WinLibrary, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32};
use libloading::Library;
use std::ffi::{c_char, c_double, c_int, c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::Arc;

#[repr(C)]
pub struct MpvHandle {
    _private: [u8; 0],
}

#[repr(C)]
pub struct MpvRenderContext {
    _private: [u8; 0],
}

pub const MPV_FORMAT_NONE: c_int = 0;
pub const MPV_FORMAT_STRING: c_int = 1;
pub const MPV_FORMAT_OSD_STRING: c_int = 2;
pub const MPV_FORMAT_FLAG: c_int = 3;
pub const MPV_FORMAT_INT64: c_int = 4;
pub const MPV_FORMAT_DOUBLE: c_int = 5;
pub const MPV_FORMAT_NODE: c_int = 6;
pub const MPV_FORMAT_NODE_ARRAY: c_int = 7;
pub const MPV_FORMAT_NODE_MAP: c_int = 8;

pub const MPV_EVENT_NONE: c_int = 0;
pub const MPV_EVENT_SHUTDOWN: c_int = 1;
pub const MPV_EVENT_LOG_MESSAGE: c_int = 2;
pub const MPV_EVENT_START_FILE: c_int = 6;
pub const MPV_EVENT_END_FILE: c_int = 7;
pub const MPV_EVENT_FILE_LOADED: c_int = 8;
pub const MPV_EVENT_VIDEO_RECONFIG: c_int = 17;
pub const MPV_EVENT_AUDIO_RECONFIG: c_int = 18;
pub const MPV_EVENT_SEEK: c_int = 20;
pub const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
pub const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;

pub const MPV_END_FILE_REASON_EOF: c_int = 0;
pub const MPV_END_FILE_REASON_ERROR: c_int = 4;

pub const MPV_RENDER_PARAM_INVALID: c_int = 0;
pub const MPV_RENDER_PARAM_API_TYPE: c_int = 1;
pub const MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME: c_int = 12;
pub const MPV_RENDER_PARAM_SW_SIZE: c_int = 17;
pub const MPV_RENDER_PARAM_SW_FORMAT: c_int = 18;
pub const MPV_RENDER_PARAM_SW_STRIDE: c_int = 19;
pub const MPV_RENDER_PARAM_SW_POINTER: c_int = 20;
pub const MPV_RENDER_PARAM_D3D11_INIT_PARAMS: c_int = 21;
pub const MPV_RENDER_PARAM_D3D11_FBO: c_int = 22;
pub const MPV_RENDER_PARAM_RENDERER: c_int = 23;

pub const MPV_RENDER_UPDATE_FRAME: u64 = 1 << 0;

#[repr(C)]
#[derive(Copy, Clone)]
pub union MpvNodeUnion {
    pub string: *mut c_char,
    pub flag: c_int,
    pub int64: i64,
    pub double_: c_double,
    pub list: *mut MpvNodeList,
    pub ba: *mut c_void,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct MpvNode {
    pub u: MpvNodeUnion,
    pub format: c_int,
}

#[repr(C)]
pub struct MpvNodeList {
    pub num: c_int,
    pub values: *mut MpvNode,
    pub keys: *mut *mut c_char,
}

#[repr(C)]
pub struct MpvEvent {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct MpvEventProperty {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct MpvEventLogMessage {
    pub prefix: *const c_char,
    pub level: *const c_char,
    pub text: *const c_char,
    pub log_level: c_int,
}

#[repr(C)]
pub struct MpvEventEndFile {
    pub reason: c_int,
    pub error: c_int,
    pub playlist_entry_id: i64,
    pub playlist_insert_id: i64,
    pub playlist_insert_num_entries: c_int,
}

#[repr(C)]
pub struct MpvRenderParam {
    pub param_type: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct MpvD3d11InitParams {
    pub device: *mut c_void,
}

#[repr(C)]
pub struct MpvD3d11Fbo {
    pub tex: *mut c_void,
}

pub type WakeupCallback = extern "C" fn(*mut c_void);
pub type RenderUpdateCallback = extern "C" fn(*mut c_void);

pub struct MpvApi {
    _lib: Library,
    pub create: unsafe extern "C" fn() -> *mut MpvHandle,
    pub initialize: unsafe extern "C" fn(*mut MpvHandle) -> c_int,
    pub terminate_destroy: unsafe extern "C" fn(*mut MpvHandle),
    pub set_option_string:
        unsafe extern "C" fn(*mut MpvHandle, *const c_char, *const c_char) -> c_int,
    pub set_option:
        unsafe extern "C" fn(*mut MpvHandle, *const c_char, c_int, *mut c_void) -> c_int,
    pub set_property_string:
        unsafe extern "C" fn(*mut MpvHandle, *const c_char, *const c_char) -> c_int,
    pub set_property:
        unsafe extern "C" fn(*mut MpvHandle, *const c_char, c_int, *mut c_void) -> c_int,
    pub get_property:
        unsafe extern "C" fn(*mut MpvHandle, *const c_char, c_int, *mut c_void) -> c_int,
    pub get_property_string: unsafe extern "C" fn(*mut MpvHandle, *const c_char) -> *mut c_char,
    pub free: unsafe extern "C" fn(*mut c_void),
    pub free_node_contents: unsafe extern "C" fn(*mut MpvNode),
    pub observe_property: unsafe extern "C" fn(*mut MpvHandle, u64, *const c_char, c_int) -> c_int,
    pub command: unsafe extern "C" fn(*mut MpvHandle, *const *const c_char) -> c_int,
    pub command_async: unsafe extern "C" fn(*mut MpvHandle, u64, *const *const c_char) -> c_int,
    pub command_string: unsafe extern "C" fn(*mut MpvHandle, *const c_char) -> c_int,
    pub wait_event: unsafe extern "C" fn(*mut MpvHandle, c_double) -> *mut MpvEvent,
    pub set_wakeup_callback: unsafe extern "C" fn(*mut MpvHandle, WakeupCallback, *mut c_void),
    pub request_log_messages: unsafe extern "C" fn(*mut MpvHandle, *const c_char) -> c_int,
    pub render_context_create:
        unsafe extern "C" fn(*mut *mut MpvRenderContext, *mut MpvHandle, *mut MpvRenderParam) -> c_int,
    pub render_context_set_update_callback:
        unsafe extern "C" fn(*mut MpvRenderContext, Option<RenderUpdateCallback>, *mut c_void),
    pub render_context_render:
        unsafe extern "C" fn(*mut MpvRenderContext, *mut MpvRenderParam) -> c_int,
    pub render_context_update: unsafe extern "C" fn(*mut MpvRenderContext) -> u64,
    pub render_context_report_swap: unsafe extern "C" fn(*mut MpvRenderContext),
    pub render_context_free: unsafe extern "C" fn(*mut MpvRenderContext),
}

unsafe impl Send for MpvApi {}
unsafe impl Sync for MpvApi {}

impl MpvApi {
    pub fn load() -> Result<Arc<Self>, String> {
        let dir = exe_dir();
        // Release builds strictly load absolute paths next to executable (mitigating DLL hijacking).
        #[cfg_attr(not(any(debug_assertions, test)), allow(unused_mut))]
        let mut candidates: Vec<PathBuf> = vec![dir.join("libmpv-2.dll"), dir.join("mpv-2.dll")];

        #[cfg(any(debug_assertions, test))]
        {
            candidates.push(dir.join(r"..\..\vendor\mpv-dev\libmpv-2.dll"));
            candidates.push(dir.join(r"..\..\..\vendor\mpv-dev\libmpv-2.dll"));
            candidates.push(dir.join(r"..\..\..\..\vendor\mpv-dev\libmpv-2.dll"));
            if let Ok(manifest_dir) = std::env::var("CARGO_MANIFEST_DIR") {
                candidates.push(PathBuf::from(manifest_dir).join(r"vendor\mpv-dev\libmpv-2.dll"));
            }
        }

        let mut last_err = String::new();
        let mut loaded: Option<Library> = None;
        for path in &candidates {
            if !path.is_file() {
                continue;
            }
            let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
            match unsafe { WinLibrary::load_with_flags(path, flags) } {
                Ok(wlib) => {
                    loaded = Some(wlib.into());
                    break;
                }
                Err(e) => {
                    last_err = format!("{}: {}", path.display(), e);
                }
            }
        }

        let lib = loaded.ok_or_else(|| {
            if crate::config::UiLanguage::detect_system() == crate::config::UiLanguage::English {
                format!(
                    "Failed to load libmpv-2.dll. Please place libmpv-2.dll in the same folder as simpleplayer.exe.\nDetails: {}",
                    last_err
                )
            } else {
                format!(
                    "libmpv-2.dll を読み込めませんでした。実行ファイルと同じフォルダに libmpv-2.dll を配置してください。\n詳細: {}",
                    last_err
                )
            }
        })?;

        unsafe {
            let create = *lib.get(b"mpv_create\0").map_err(|e| e.to_string())?;
            let initialize = *lib.get(b"mpv_initialize\0").map_err(|e| e.to_string())?;
            let terminate_destroy = *lib
                .get(b"mpv_terminate_destroy\0")
                .map_err(|e| e.to_string())?;
            let set_option_string = *lib
                .get(b"mpv_set_option_string\0")
                .map_err(|e| e.to_string())?;
            let set_option = *lib.get(b"mpv_set_option\0").map_err(|e| e.to_string())?;
            let set_property_string = *lib
                .get(b"mpv_set_property_string\0")
                .map_err(|e| e.to_string())?;
            let set_property = *lib.get(b"mpv_set_property\0").map_err(|e| e.to_string())?;
            let get_property = *lib.get(b"mpv_get_property\0").map_err(|e| e.to_string())?;
            let get_property_string = *lib
                .get(b"mpv_get_property_string\0")
                .map_err(|e| e.to_string())?;
            let free = *lib.get(b"mpv_free\0").map_err(|e| e.to_string())?;
            let free_node_contents = *lib
                .get(b"mpv_free_node_contents\0")
                .map_err(|e| e.to_string())?;
            let observe_property = *lib
                .get(b"mpv_observe_property\0")
                .map_err(|e| e.to_string())?;
            let command = *lib.get(b"mpv_command\0").map_err(|e| e.to_string())?;
            let command_async = *lib
                .get(b"mpv_command_async\0")
                .map_err(|e| e.to_string())?;
            let command_string = *lib
                .get(b"mpv_command_string\0")
                .map_err(|e| e.to_string())?;
            let wait_event = *lib.get(b"mpv_wait_event\0").map_err(|e| e.to_string())?;
            let set_wakeup_callback = *lib
                .get(b"mpv_set_wakeup_callback\0")
                .map_err(|e| e.to_string())?;
            let request_log_messages = *lib
                .get(b"mpv_request_log_messages\0")
                .map_err(|e| e.to_string())?;
            let render_context_create = *lib
                .get(b"mpv_render_context_create\0")
                .map_err(|e| e.to_string())?;
            let render_context_set_update_callback = *lib
                .get(b"mpv_render_context_set_update_callback\0")
                .map_err(|e| e.to_string())?;
            let render_context_render = *lib
                .get(b"mpv_render_context_render\0")
                .map_err(|e| e.to_string())?;
            let render_context_update = *lib
                .get(b"mpv_render_context_update\0")
                .map_err(|e| e.to_string())?;
            let render_context_report_swap = *lib
                .get(b"mpv_render_context_report_swap\0")
                .map_err(|e| e.to_string())?;
            let render_context_free = *lib
                .get(b"mpv_render_context_free\0")
                .map_err(|e| e.to_string())?;

            Ok(Arc::new(Self {
                _lib: lib,
                create,
                initialize,
                terminate_destroy,
                set_option_string,
                set_option,
                set_property_string,
                set_property,
                get_property,
                get_property_string,
                free,
                free_node_contents,
                observe_property,
                command,
                command_async,
                command_string,
                wait_event,
                set_wakeup_callback,
                request_log_messages,
                render_context_create,
                render_context_set_update_callback,
                render_context_render,
                render_context_update,
                render_context_report_swap,
                render_context_free,
            }))
        }
    }

    pub unsafe fn set_opt_str(&self, h: *mut MpvHandle, name: &str, val: &str) -> c_int {
        let Ok(cn) = CString::new(name) else { return -1 };
        let Ok(cv) = CString::new(val) else { return -1 };
        (self.set_option_string)(h, cn.as_ptr(), cv.as_ptr())
    }

    pub unsafe fn set_opt_i64(&self, h: *mut MpvHandle, name: &str, mut val: i64) -> c_int {
        let Ok(cn) = CString::new(name) else { return -1 };
        (self.set_option)(h, cn.as_ptr(), MPV_FORMAT_INT64, &mut val as *mut i64 as *mut c_void)
    }

    pub unsafe fn set_prop_str(&self, h: *mut MpvHandle, name: &str, val: &str) -> c_int {
        let Ok(cn) = CString::new(name) else { return -1 };
        let Ok(cv) = CString::new(val) else { return -1 };
        (self.set_property_string)(h, cn.as_ptr(), cv.as_ptr())
    }

    pub unsafe fn set_prop_flag(&self, h: *mut MpvHandle, name: &str, val: bool) -> c_int {
        let Ok(cn) = CString::new(name) else { return -1 };
        let mut flag: c_int = if val { 1 } else { 0 };
        (self.set_property)(h, cn.as_ptr(), MPV_FORMAT_FLAG, &mut flag as *mut c_int as *mut c_void)
    }

    pub unsafe fn set_prop_f64(&self, h: *mut MpvHandle, name: &str, mut val: f64) -> c_int {
        let Ok(cn) = CString::new(name) else { return -1 };
        (self.set_property)(h, cn.as_ptr(), MPV_FORMAT_DOUBLE, &mut val as *mut f64 as *mut c_void)
    }

    pub unsafe fn set_prop_i64(&self, h: *mut MpvHandle, name: &str, mut val: i64) -> c_int {
        let Ok(cn) = CString::new(name) else { return -1 };
        (self.set_property)(h, cn.as_ptr(), MPV_FORMAT_INT64, &mut val as *mut i64 as *mut c_void)
    }

    pub unsafe fn get_prop_str(&self, h: *mut MpvHandle, name: &str) -> Option<String> {
        let cn = CString::new(name).ok()?;
        let ptr = (self.get_property_string)(h, cn.as_ptr());
        if ptr.is_null() {
            return None;
        }
        let s = CStr::from_ptr(ptr).to_string_lossy().into_owned();
        (self.free)(ptr as *mut c_void);
        Some(s)
    }

    pub unsafe fn get_prop_i64(&self, h: *mut MpvHandle, name: &str) -> Option<i64> {
        let cn = CString::new(name).ok()?;
        let mut val: i64 = 0;
        let rc = (self.get_property)(h, cn.as_ptr(), MPV_FORMAT_INT64, &mut val as *mut i64 as *mut c_void);
        if rc >= 0 { Some(val) } else { None }
    }

    pub unsafe fn get_prop_f64(&self, h: *mut MpvHandle, name: &str) -> Option<f64> {
        let cn = CString::new(name).ok()?;
        let mut val: f64 = 0.0;
        let rc = (self.get_property)(h, cn.as_ptr(), MPV_FORMAT_DOUBLE, &mut val as *mut f64 as *mut c_void);
        if rc >= 0 { Some(val) } else { None }
    }

    pub unsafe fn observe(&self, h: *mut MpvHandle, id: u64, name: &str, fmt: c_int) {
        if let Ok(cn) = CString::new(name) {
            (self.observe_property)(h, id, cn.as_ptr(), fmt);
        }
    }

    pub unsafe fn cmd(&self, h: *mut MpvHandle, args: &[&str]) -> c_int {
        let cstrings: Vec<CString> = match args.iter().map(|s| CString::new(*s)).collect() {
            Ok(v) => v,
            Err(_) => return -1,
        };
        let mut ptrs: Vec<*const c_char> = cstrings.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        (self.command)(h, ptrs.as_ptr())
    }

    pub unsafe fn cmd_async(&self, h: *mut MpvHandle, args: &[&str]) -> c_int {
        let cstrings: Vec<CString> = match args.iter().map(|s| CString::new(*s)).collect() {
            Ok(v) => v,
            Err(_) => return -1,
        };
        let mut ptrs: Vec<*const c_char> = cstrings.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        (self.command_async)(h, 0, ptrs.as_ptr())
    }

    pub unsafe fn cmd_str(&self, h: *mut MpvHandle, cmd: &str) -> c_int {
        let Ok(cs) = CString::new(cmd) else { return -1 };
        (self.command_string)(h, cs.as_ptr())
    }
}
