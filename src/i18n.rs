use crate::config::UiLanguage;

/// Zero-allocation bilingual text selector (Japanese / English).
#[inline]
pub fn tr(lang: UiLanguage, ja: &'static str, en: &'static str) -> &'static str {
    match lang {
        UiLanguage::Japanese => ja,
        UiLanguage::English => en,
    }
}

#[inline]
pub fn is_en(lang: UiLanguage) -> bool {
    lang == UiLanguage::English
}

/// Translates `Action::GROUPS` category headers.
pub fn action_group_label(ja_group: &'static str, lang: UiLanguage) -> &'static str {
    if !is_en(lang) {
        return ja_group;
    }
    match ja_group {
        "再生・シーク" => "Playback & Seek",
        "音量・トラック" => "Audio & Tracks",
        "表示・ウィンドウ" => "View & Window",
        "ファイル・その他" => "Files & General",
        _ => ja_group,
    }
}

/// Translates common toast/status phrases with dynamic numeric values.
pub fn fmt_delay_toast(lang: UiLanguage, is_audio: bool, sec: f64) -> String {
    let ms = (sec * 1000.0).round() as i64;
    let sign = if ms > 0 { "+" } else { "" };
    if is_en(lang) {
        let kind = if is_audio { "Audio delay" } else { "Subtitle delay" };
        if ms == 0 {
            format!("{}: 0 ms (Reset)", kind)
        } else {
            format!("{}: {}{} ms", kind, sign, ms)
        }
    } else {
        let kind = if is_audio { "音声タイミング" } else { "字幕タイミング" };
        if ms == 0 {
            format!("{}: 0 ms (リセット)", kind)
        } else {
            format!("{}: {}{} ms", kind, sign, ms)
        }
    }
}

pub fn fmt_rotation_toast(lang: UiLanguage, deg: i32) -> String {
    if is_en(lang) {
        format!("Rotation: {}°", deg)
    } else {
        format!("回転: {}°", deg)
    }
}

pub fn fmt_flip_toast(lang: UiLanguage, flipped: bool) -> String {
    if is_en(lang) {
        if flipped { "Horizontal flip: On".into() } else { "Horizontal flip: Off".into() }
    } else if flipped {
        "左右反転: オン".into()
    } else {
        "左右反転: オフ".into()
    }
}

pub fn fmt_slideshow_toast(lang: UiLanguage, running: bool, interval_sec: f64) -> String {
    let sec = interval_sec.round() as i32;
    if is_en(lang) {
        if running {
            format!("Slideshow: On ({}s)", sec)
        } else {
            "Slideshow: Off".into()
        }
    } else if running {
        format!("スライドショー: 開始 ({}秒間隔)", sec)
    } else {
        "スライドショー: 停止".into()
    }
}

pub fn fmt_loudness_toast(lang: UiLanguage, enabled: bool) -> String {
    if is_en(lang) {
        if enabled { "Loudness normalization: On".into() } else { "Loudness normalization: Off".into() }
    } else if enabled {
        "音量正規化: オン".into()
    } else {
        "音量正規化: オフ".into()
    }
}
