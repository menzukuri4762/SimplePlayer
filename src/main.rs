#![windows_subsystem = "windows"]

mod anim;
mod app;
mod audio_meter;
mod config;
mod dialogs;
mod file_assoc;
mod glass;
mod glass_shader;
mod image_viewer;
mod metadata;
mod mpv_ffi;
mod player;
mod playlist;
mod thumbnail;
mod ui_renderer;
mod ui_state;

use std::path::PathBuf;
use windows::core::PCWSTR;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::{
    SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_SINGLETHREADED};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK,
};

fn show_msg_box(title: &str, text: &str, error: bool) {
    let t: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let b: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let flags = MB_OK | if error { MB_ICONERROR } else { MB_ICONINFORMATION };
    unsafe {
        MessageBoxW(None, PCWSTR(b.as_ptr()), PCWSTR(t.as_ptr()), flags);
    }
}

fn main() {
    let (ro_ok, com_ok) = unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if RoInitialize(RO_INIT_SINGLETHREADED).is_ok() {
            (true, false)
        } else {
            (false, CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok())
        }
    };
    let cleanup_apartment = || {
        unsafe {
            if ro_ok {
                RoUninitialize();
            } else if com_ok {
                CoUninitialize();
            }
        }
    };

    let mut silent = false;
    let mut do_register = false;
    let mut do_unregister = false;
    let mut literal_paths = false;
    let mut open_files = Vec::new();

    for arg in std::env::args_os().skip(1) {
        if !literal_paths {
            if let Some(s) = arg.to_str() {
                match s {
                    "--register" => {
                        do_register = true;
                        continue;
                    }
                    "--unregister" => {
                        do_unregister = true;
                        continue;
                    }
                    "--silent" => {
                        silent = true;
                        continue;
                    }
                    "--" => {
                        literal_paths = true;
                        continue;
                    }
                    _ => {}
                }
            }
        }
        open_files.push(PathBuf::from(arg));
    }

    if do_register {
        let code = match file_assoc::register_current_user() {
            Ok(()) => {
                if !silent {
                    show_msg_box(
                        "SimplePlayer",
                        "Windows の「既定のアプリ」および「プログラムから開く」へ登録しました。",
                        false,
                    );
                }
                0
            }
            Err(e) => {
                if !silent {
                    show_msg_box("SimplePlayer - 登録エラー", &e, true);
                }
                1
            }
        };
        cleanup_apartment();
        std::process::exit(code);
    }

    if do_unregister {
        let code = match file_assoc::unregister_current_user() {
            Ok(()) => {
                if !silent {
                    show_msg_box("SimplePlayer", "Windows の関連付け登録を解除しました。", false);
                }
                0
            }
            Err(e) => {
                if !silent {
                    show_msg_box("SimplePlayer - 解除エラー", &e, true);
                }
                1
            }
        };
        cleanup_apartment();
        std::process::exit(code);
    }

    if let Err(err) = app::run(open_files) {
        show_msg_box("SimplePlayer - 起動エラー", &err, true);
    }

    cleanup_apartment();
}
