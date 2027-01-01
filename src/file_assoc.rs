use crate::config::exe_path;
use crate::playlist::{AUDIO_EXTENSIONS, IMAGE_EXTENSIONS, VIDEO_EXTENSIONS};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegDeleteTreeW, RegOpenKeyExW,
    RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_NONE,
    REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::UI::Shell::{SHChangeNotify, ShellExecuteW, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const APP_NAME: &str = "SimplePlayer";
const APP_DESC_JA: &str = "幅広い動画・音声・画像に対応した高速軽量メディアプレーヤー";
const APP_DESC_EN: &str = "Fast, lightweight media player for video, audio, and images";
const CAPABILITIES_PATH: &str = r"Software\SimplePlayer\Capabilities";
const PROGID_VIDEO: &str = "SimplePlayer.Video";
const PROGID_AUDIO: &str = "SimplePlayer.Audio";
const PROGID_IMAGE: &str = "SimplePlayer.Image";

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn set_reg_sz(subkey: &str, name: Option<&str>, value: &str) -> Result<(), String> {
    let subkey_w = to_wide(subkey);
    let mut hkey = HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    if status.is_err() {
        return Err(format!("RegCreateKeyExW failed for {}: {:?}", subkey, status));
    }

    let name_w = name.map(to_wide);
    let val_w = to_wide(value);
    let val_bytes = unsafe {
        std::slice::from_raw_parts(val_w.as_ptr() as *const u8, val_w.len() * 2)
    };

    let set_status = unsafe {
        RegSetValueExW(
            hkey,
            name_w
                .as_ref()
                .map(|v| PCWSTR(v.as_ptr()))
                .unwrap_or(PCWSTR::null()),
            0,
            REG_SZ,
            Some(val_bytes),
        )
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if set_status.is_err() {
        return Err(format!(
            "RegSetValueExW failed for {} ({:?}): {:?}",
            subkey, name, set_status
        ));
    }
    Ok(())
}

fn read_reg_sz(subkey: &str, name: Option<&str>) -> Option<String> {
    let subkey_w = to_wide(subkey);
    let mut hkey = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
    };
    if status.is_err() {
        return None;
    }

    let name_w = name.map(to_wide);
    let mut size: u32 = 0;
    let q1 = unsafe {
        RegQueryValueExW(
            hkey,
            name_w
                .as_ref()
                .map(|v| PCWSTR(v.as_ptr()))
                .unwrap_or(PCWSTR::null()),
            None,
            None,
            None,
            Some(&mut size),
        )
    };
    if q1.is_err() || size == 0 {
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        return None;
    }

    let mut buf = vec![0u16; (size as usize).div_ceil(2)];
    let q2 = unsafe {
        RegQueryValueExW(
            hkey,
            name_w
                .as_ref()
                .map(|v| PCWSTR(v.as_ptr()))
                .unwrap_or(PCWSTR::null()),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut size),
        )
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if q2.is_err() {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

fn delete_reg_tree(subkey: &str) {
    let subkey_w = to_wide(subkey);
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(subkey_w.as_ptr()));
    }
}

fn set_reg_none(subkey: &str, name: &str) -> Result<(), String> {
    let subkey_w = to_wide(subkey);
    let mut hkey = HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    if status.is_err() {
        return Err(format!("RegCreateKeyExW failed for {}: {:?}", subkey, status));
    }
    let name_w = to_wide(name);
    let set_status = unsafe {
        RegSetValueExW(hkey, PCWSTR(name_w.as_ptr()), 0, REG_NONE, Some(&[]))
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if set_status.is_err() {
        return Err(format!(
            "RegSetValueExW(REG_NONE) failed for {} ({}): {:?}",
            subkey, name, set_status
        ));
    }
    Ok(())
}

fn register_progid(progid: &str, friendly: &str, exe_str: &str) -> Result<(), String> {
    let base = format!(r"Software\Classes\{}", progid);
    set_reg_sz(&base, None, friendly)?;
    set_reg_sz(&format!(r"{}\DefaultIcon", base), None, &format!("\"{}\",0", exe_str))?;
    set_reg_sz(
        &format!(r"{}\shell\open\command", base),
        None,
        &format!("\"{}\" -- \"%1\"", exe_str),
    )?;
    Ok(())
}

/// Registers SimplePlayer under HKCU so it appears in Windows "Default Apps" and "Open With".
pub fn register_current_user() -> Result<(), String> {
    let exe = exe_path();
    let exe_str = exe.to_string_lossy().to_string();
    let exe_name = exe
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("simpleplayer.exe");

    register_progid(PROGID_VIDEO, "SimplePlayer Video", &exe_str)?;
    register_progid(PROGID_AUDIO, "SimplePlayer Audio", &exe_str)?;
    register_progid(PROGID_IMAGE, "SimplePlayer Image", &exe_str)?;

    // Capabilities & RegisteredApplications (for Windows Default Apps)
    set_reg_sz(CAPABILITIES_PATH, Some("ApplicationName"), APP_NAME)?;
    let app_desc = if crate::config::UiLanguage::detect_system() == crate::config::UiLanguage::English {
        APP_DESC_EN
    } else {
        APP_DESC_JA
    };
    set_reg_sz(CAPABILITIES_PATH, Some("ApplicationDescription"), app_desc)?;
    set_reg_sz(
        CAPABILITIES_PATH,
        Some("ApplicationIcon"),
        &format!("\"{}\",0", exe_str),
    )?;

    let file_assoc_key = format!(r"{}\FileAssociations", CAPABILITIES_PATH);
    let app_base = format!(r"Software\Classes\Applications\{}", exe_name);
    let supported_types_key = format!(r"{}\SupportedTypes", app_base);

    set_reg_sz(&app_base, Some("FriendlyAppName"), APP_NAME)?;
    set_reg_sz(
        &format!(r"{}\DefaultIcon", app_base),
        None,
        &format!("\"{}\",0", exe_str),
    )?;
    set_reg_sz(
        &format!(r"{}\shell\open\command", app_base),
        None,
        &format!("\"{}\" -- \"%1\"", exe_str),
    )?;

    for ext in VIDEO_EXTENSIONS {
        let dot_ext = format!(".{}", ext);
        set_reg_sz(&file_assoc_key, Some(&dot_ext), PROGID_VIDEO)?;
        set_reg_sz(&supported_types_key, Some(&dot_ext), "")?;
        set_reg_none(&format!(r"Software\Classes\{}\OpenWithProgids", dot_ext), PROGID_VIDEO)?;
    }
    for ext in AUDIO_EXTENSIONS {
        let dot_ext = format!(".{}", ext);
        set_reg_sz(&file_assoc_key, Some(&dot_ext), PROGID_AUDIO)?;
        set_reg_sz(&supported_types_key, Some(&dot_ext), "")?;
        set_reg_none(&format!(r"Software\Classes\{}\OpenWithProgids", dot_ext), PROGID_AUDIO)?;
    }
    for ext in IMAGE_EXTENSIONS {
        let dot_ext = format!(".{}", ext);
        set_reg_sz(&file_assoc_key, Some(&dot_ext), PROGID_IMAGE)?;
        set_reg_sz(&supported_types_key, Some(&dot_ext), "")?;
        set_reg_none(&format!(r"Software\Classes\{}\OpenWithProgids", dot_ext), PROGID_IMAGE)?;
    }

    set_reg_sz(
        r"Software\RegisteredApplications",
        Some(APP_NAME),
        CAPABILITIES_PATH,
    )?;

    notify_shell();
    Ok(())
}

/// Removes HKCU file association registrations.
pub fn unregister_current_user() -> Result<(), String> {
    let exe = exe_path();
    let exe_name = exe
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("simpleplayer.exe");

    let reg_apps_w = to_wide(r"Software\RegisteredApplications");
    let app_name_w = to_wide(APP_NAME);
    unsafe {
        let _ = RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(reg_apps_w.as_ptr()),
            PCWSTR(app_name_w.as_ptr()),
        );
    }

    delete_reg_tree(r"Software\SimplePlayer");
    delete_reg_tree(&format!(r"Software\Classes\{}", PROGID_VIDEO));
    delete_reg_tree(&format!(r"Software\Classes\{}", PROGID_AUDIO));
    delete_reg_tree(&format!(r"Software\Classes\{}", PROGID_IMAGE));
    delete_reg_tree(&format!(r"Software\Classes\Applications\{}", exe_name));

    for (exts, progid) in [
        (VIDEO_EXTENSIONS, PROGID_VIDEO),
        (AUDIO_EXTENSIONS, PROGID_AUDIO),
        (IMAGE_EXTENSIONS, PROGID_IMAGE),
    ] {
        let progid_w = to_wide(progid);
        for ext in exts {
            let key_w = to_wide(&format!(r"Software\Classes\.{}\OpenWithProgids", ext));
            unsafe {
                let _ = RegDeleteKeyValueW(
                    HKEY_CURRENT_USER,
                    PCWSTR(key_w.as_ptr()),
                    PCWSTR(progid_w.as_ptr()),
                );
            }
        }
    }

    notify_shell();
    Ok(())
}

pub fn is_registered_for_current_exe() -> bool {
    let registered_cap = read_reg_sz(r"Software\RegisteredApplications", Some(APP_NAME));
    if registered_cap.as_deref() != Some(CAPABILITIES_PATH) {
        return false;
    }
    let cmd = read_reg_sz(
        &format!(r"Software\Classes\{}\shell\open\command", PROGID_VIDEO),
        None,
    );
    let expected = format!("\"{}\" -- \"%1\"", exe_path().to_string_lossy());
    cmd.map(|c| c.eq_ignore_ascii_case(&expected))
        .unwrap_or(false)
}

pub fn open_windows_default_apps_settings() {
    let op = to_wide("open");
    let target = to_wide("ms-settings:defaultapps");
    unsafe {
        let _ = ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Safely opens a verified existing directory in Windows Explorer (`explore` verb),
/// refusing files, executables, or URI schemes that could be abused via `ShellExecuteW("open")`.
pub fn open_directory_in_shell(path: &std::path::Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    let op = to_wide("explore");
    let target = to_wide(&path.to_string_lossy());
    unsafe {
        let rc = ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        (rc.0 as isize) > 32
    }
}

/// Safely opens the local JSON configuration file after verifying it is an existing `.json` file.
pub fn open_config_file_in_shell(path: &std::path::Path) -> bool {
    let is_json = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("json"))
        .unwrap_or(false);
    if !is_json || !path.is_file() {
        return false;
    }
    let op = to_wide("open");
    let target = to_wide(&path.to_string_lossy());
    unsafe {
        let rc = ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        (rc.0 as isize) > 32
    }
}

/// Safely opens a verified GitHub Releases URL for this repository in the default browser.
pub fn open_github_release_url(url: &str) -> bool {
    if !crate::updater::is_valid_github_release_page(url) {
        return false;
    }
    let op = to_wide("open");
    let target = to_wide(url);
    unsafe {
        let rc = ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        (rc.0 as isize) > 32
    }
}

fn notify_shell() {
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
}

// Keep PWSTR imported cleanly if needed later
#[allow(dead_code)]
fn _unused_pwstr(_: PWSTR) {}
