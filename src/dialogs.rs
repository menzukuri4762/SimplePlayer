use crate::config::UiLanguage;
use crate::i18n::tr;
use crate::playlist::{AUDIO_EXTENSIONS, IMAGE_EXTENSIONS, SUBTITLE_EXTENSIONS, VIDEO_EXTENSIONS};
use std::path::PathBuf;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileOpenDialog, IFileSaveDialog, FOS_ALLOWMULTISELECT,
    FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn exts_to_pattern(exts: &[&str]) -> String {
    exts.iter()
        .map(|e| format!("*.{}", e))
        .collect::<Vec<_>>()
        .join(";")
}

pub fn open_media_files_dialog(owner: HWND, lang: UiLanguage) -> Vec<PathBuf> {
    let mut results = Vec::new();
    unsafe {
        let Ok(dialog): Result<IFileOpenDialog, _> =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
        else {
            return results;
        };

        let title = to_wide(tr(lang, "メディアファイルを開く", "Open Media Files"));
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));

        let opts = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(
            opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_ALLOWMULTISELECT,
        );

        let vid_pat = exts_to_pattern(VIDEO_EXTENSIONS);
        let aud_pat = exts_to_pattern(AUDIO_EXTENSIONS);
        let img_pat = exts_to_pattern(IMAGE_EXTENSIONS);
        let all_pat = format!("{};{};{}", vid_pat, aud_pat, img_pat);

        let n_all = to_wide(tr(lang, "対応メディア (動画・音声・画像)", "Supported Media (Video, Audio, Image)"));
        let p_all = to_wide(&all_pat);
        let n_vid = to_wide(tr(lang, "動画ファイル", "Video Files"));
        let p_vid = to_wide(&vid_pat);
        let n_aud = to_wide(tr(lang, "音声ファイル", "Audio Files"));
        let p_aud = to_wide(&aud_pat);
        let n_img = to_wide(tr(lang, "画像ファイル", "Image Files"));
        let p_img = to_wide(&img_pat);
        let n_any = to_wide(tr(lang, "すべてのファイル (*.*)", "All Files (*.*)"));
        let p_any = to_wide("*.*");

        let specs = [
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(n_all.as_ptr()),
                pszSpec: PCWSTR(p_all.as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(n_vid.as_ptr()),
                pszSpec: PCWSTR(p_vid.as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(n_aud.as_ptr()),
                pszSpec: PCWSTR(p_aud.as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(n_img.as_ptr()),
                pszSpec: PCWSTR(p_img.as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(n_any.as_ptr()),
                pszSpec: PCWSTR(p_any.as_ptr()),
            },
        ];
        let _ = dialog.SetFileTypes(&specs);

        if dialog.Show(owner).is_ok() {
            if let Ok(items) = dialog.GetResults() {
                let count = items.GetCount().unwrap_or(0);
                for i in 0..count {
                    if let Ok(item) = items.GetItemAt(i) {
                        if let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                            if let Some(p) = pwstr_to_path(pwstr) {
                                results.push(p);
                            }
                            CoTaskMemFree(Some(pwstr.0 as *const _));
                        }
                    }
                }
            }
        }
    }
    results
}

pub fn open_subtitle_dialog(owner: HWND, lang: UiLanguage) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let title = to_wide(tr(lang, "字幕ファイルを開く", "Open Subtitle File"));
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
        let opts = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST);

        let sub_pat = exts_to_pattern(SUBTITLE_EXTENSIONS);
        let n_sub = to_wide(tr(lang, "字幕ファイル", "Subtitle Files"));
        let p_sub = to_wide(&sub_pat);
        let n_any = to_wide(tr(lang, "すべてのファイル (*.*)", "All Files (*.*)"));
        let p_any = to_wide("*.*");
        let specs = [
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(n_sub.as_ptr()),
                pszSpec: PCWSTR(p_sub.as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(n_any.as_ptr()),
                pszSpec: PCWSTR(p_any.as_ptr()),
            },
        ];
        let _ = dialog.SetFileTypes(&specs);

        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = pwstr_to_path(pwstr);
        CoTaskMemFree(Some(pwstr.0 as *const _));
        path
    }
}

pub fn pick_folder_dialog(owner: HWND, title_str: &str) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let title = to_wide(title_str);
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
        let opts = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);

        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = pwstr_to_path(pwstr);
        CoTaskMemFree(Some(pwstr.0 as *const _));
        path
    }
}

pub fn save_config_dialog(owner: HWND, lang: UiLanguage) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let title = to_wide(tr(lang, "設定をエクスポート", "Export Settings"));
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
        let opts = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT);

        let n_json = to_wide(tr(lang, "JSON 設定ファイル (*.json)", "JSON Settings (*.json)"));
        let p_json = to_wide("*.json");
        let specs = [COMDLG_FILTERSPEC {
            pszName: PCWSTR(n_json.as_ptr()),
            pszSpec: PCWSTR(p_json.as_ptr()),
        }];
        let _ = dialog.SetFileTypes(&specs);
        let def_ext = to_wide("json");
        let _ = dialog.SetDefaultExtension(PCWSTR(def_ext.as_ptr()));
        let def_name = to_wide("simpleplayer-config.json");
        let _ = dialog.SetFileName(PCWSTR(def_name.as_ptr()));

        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = pwstr_to_path(pwstr);
        CoTaskMemFree(Some(pwstr.0 as *const _));
        path
    }
}

pub fn open_config_dialog(owner: HWND, lang: UiLanguage) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let title = to_wide(tr(lang, "設定をインポート", "Import Settings"));
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
        let opts = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST);

        let n_json = to_wide(tr(lang, "JSON 設定ファイル (*.json)", "JSON Settings (*.json)"));
        let p_json = to_wide("*.json");
        let specs = [COMDLG_FILTERSPEC {
            pszName: PCWSTR(n_json.as_ptr()),
            pszSpec: PCWSTR(p_json.as_ptr()),
        }];
        let _ = dialog.SetFileTypes(&specs);

        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = pwstr_to_path(pwstr);
        CoTaskMemFree(Some(pwstr.0 as *const _));
        path
    }
}

pub fn open_eq_profile_dialog(owner: HWND, lang: UiLanguage) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let title = to_wide(tr(lang, "EQ プロファイルを読み込み", "Import EQ Profile"));
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
        let opts = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST);

        let n_eq = to_wide(tr(
            lang,
            "EQ プロファイル (Equalizer APO / AutoEq / JSON)",
            "EQ Profiles (Equalizer APO / AutoEq / JSON)",
        ));
        let p_eq = to_wide("*.txt;*.json;*.eq");
        let n_any = to_wide(tr(lang, "すべてのファイル (*.*)", "All Files (*.*)"));
        let p_any = to_wide("*.*");
        let specs = [
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(n_eq.as_ptr()),
                pszSpec: PCWSTR(p_eq.as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(n_any.as_ptr()),
                pszSpec: PCWSTR(p_any.as_ptr()),
            },
        ];
        let _ = dialog.SetFileTypes(&specs);

        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = pwstr_to_path(pwstr);
        CoTaskMemFree(Some(pwstr.0 as *const _));
        path
    }
}

pub fn save_eq_profile_dialog(owner: HWND, lang: UiLanguage, suggested_name: &str) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let title = to_wide(tr(lang, "EQ プロファイルを書き出し", "Export EQ Profile"));
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
        let opts = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT);

        let n_txt = to_wide(tr(
            lang,
            "Equalizer APO / AutoEq テキスト (*.txt)",
            "Equalizer APO / AutoEq Text (*.txt)",
        ));
        let p_txt = to_wide("*.txt");
        let n_json = to_wide(tr(lang, "SimplePlayer EQ JSON (*.json)", "SimplePlayer EQ JSON (*.json)"));
        let p_json = to_wide("*.json");
        let specs = [
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(n_txt.as_ptr()),
                pszSpec: PCWSTR(p_txt.as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(n_json.as_ptr()),
                pszSpec: PCWSTR(p_json.as_ptr()),
            },
        ];
        let _ = dialog.SetFileTypes(&specs);
        let def_ext = to_wide("txt");
        let _ = dialog.SetDefaultExtension(PCWSTR(def_ext.as_ptr()));
        let safe_stem: String = suggested_name
            .chars()
            .filter(|c| !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') && !c.is_control())
            .take(48)
            .collect();
        let fname = if safe_stem.trim().is_empty() {
            "custom-eq".to_string()
        } else {
            safe_stem.trim().to_string()
        };
        let def_name = to_wide(&fname);
        let _ = dialog.SetFileName(PCWSTR(def_name.as_ptr()));

        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = pwstr_to_path(pwstr);
        CoTaskMemFree(Some(pwstr.0 as *const _));
        path
    }
}

unsafe fn pwstr_to_path(pwstr: PWSTR) -> Option<PathBuf> {
    if pwstr.is_null() {
        return None;
    }
    let mut len = 0usize;
    while *pwstr.0.add(len) != 0 {
        len += 1;
    }
    let slice = std::slice::from_raw_parts(pwstr.0, len);
    Some(PathBuf::from(String::from_utf16_lossy(slice)))
}
