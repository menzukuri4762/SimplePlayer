#![windows_subsystem = "windows"]

mod anim;
mod app;
mod audio_meter;
mod config;
mod dialogs;
mod eq;
mod file_assoc;
mod glass;
mod glass_shader;
mod i18n;
mod image_viewer;
mod metadata;
mod mpv_ffi;
mod player;
mod playlist;
mod silence;
mod smtc;
mod thumbnail;
mod ui_renderer;
mod ui_state;
mod updater;

use std::path::PathBuf;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::{
    SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_SINGLETHREADED};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, MessageBoxW,
    SendMessageTimeoutW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, SMTO_ABORTIFHUNG, WM_COPYDATA,
};

pub const COPYDATA_OPEN_PATHS_MAGIC: usize = 0x5350_4F50;

fn try_forward_to_existing_instance(files: &[PathBuf]) -> bool {
    unsafe {
        let Ok(existing) = FindWindowW(w!("SimplePlayerMainWnd"), PCWSTR::null()) else {
            return false;
        };
        if existing.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(existing, Some(&mut pid));
        if pid != 0 {
            let _ = AllowSetForegroundWindow(pid);
        }
        let strings: Vec<String> = files
            .iter()
            .map(|p| {
                std::fs::canonicalize(p)
                    .unwrap_or_else(|_| p.clone())
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let Ok(payload) = serde_json::to_vec(&strings) else {
            return false;
        };
        let cds = COPYDATASTRUCT {
            dwData: COPYDATA_OPEN_PATHS_MAGIC,
            cbData: payload.len() as u32,
            lpData: payload.as_ptr() as *mut _,
        };
        let mut res = 0usize;
        let sent = SendMessageTimeoutW(
            existing,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM(&cds as *const _ as isize),
            SMTO_ABORTIFHUNG,
            1500,
            Some(&mut res),
        );
        sent.0 != 0 && res == 1
    }
}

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
    let mut force_new_window = false;
    let mut updated_from_pid: Option<u32> = None;
    let mut literal_paths = false;
    let mut open_files = Vec::new();

    let mut args_iter = std::env::args_os().skip(1);
    while let Some(arg) = args_iter.next() {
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
                    "--new-window" => {
                        force_new_window = true;
                        continue;
                    }
                    "--updated-from" => {
                        if let Some(pid_arg) = args_iter.next() {
                            if let Some(pid_num) = pid_arg.to_str().and_then(|v| v.parse::<u32>().ok()) {
                                updated_from_pid = Some(pid_num);
                            }
                        }
                        force_new_window = true;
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

    if let Some(old_pid) = updated_from_pid {
        updater::wait_for_old_process_and_cleanup(old_pid, &config::exe_dir());
    } else {
        updater::cleanup_old_update_files(&config::exe_dir());
    }

    let sys_en = config::UiLanguage::detect_system() == config::UiLanguage::English;

    if do_register {
        let code = match file_assoc::register_current_user() {
            Ok(()) => {
                if !silent {
                    show_msg_box(
                        "SimplePlayer",
                        if sys_en {
                            "Registered SimplePlayer in Windows Default Apps and \"Open With\"."
                        } else {
                            "Windows の「既定のアプリ」および「プログラムから開く」へ登録しました。"
                        },
                        false,
                    );
                }
                0
            }
            Err(e) => {
                if !silent {
                    show_msg_box(
                        if sys_en { "SimplePlayer - Registration Error" } else { "SimplePlayer - 登録エラー" },
                        &e,
                        true,
                    );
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
                    show_msg_box(
                        "SimplePlayer",
                        if sys_en {
                            "Removed SimplePlayer Windows file associations."
                        } else {
                            "Windows の関連付け登録を解除しました。"
                        },
                        false,
                    );
                }
                0
            }
            Err(e) => {
                if !silent {
                    show_msg_box(
                        if sys_en { "SimplePlayer - Unregister Error" } else { "SimplePlayer - 解除エラー" },
                        &e,
                        true,
                    );
                }
                1
            }
        };
        cleanup_apartment();
        std::process::exit(code);
    }

    if !force_new_window {
        let (cfg, _, _) = config::AppConfig::load();
        if cfg.single_instance && try_forward_to_existing_instance(&open_files) {
            cleanup_apartment();
            return;
        }
    }

    if let Err(err) = app::run(open_files) {
        show_msg_box(
            if sys_en { "SimplePlayer - Startup Error" } else { "SimplePlayer - 起動エラー" },
            &err,
            true,
        );
    }

    cleanup_apartment();
}
