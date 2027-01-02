use crate::eq::{EqProfile, EQ_MAX_PROFILES};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use windows::core::PCWSTR;
use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::Storage::FileSystem::{
    MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};
use windows::Win32::UI::Input::KeyboardAndMouse::VkKeyScanW;

const MAX_CONFIG_BYTES: u64 = 2 * 1024 * 1024;
static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiLanguage {
    Japanese,
    English,
}

impl Default for UiLanguage {
    fn default() -> Self {
        Self::detect_system()
    }
}

impl UiLanguage {
    /// Maps a Windows LANGID to Japanese when primary language is `LANG_JAPANESE` (0x0011),
    /// defaulting to English for all other languages.
    pub fn from_win32_lang_id(lang_id: u16) -> Self {
        if (lang_id & 0x03FF) == 0x0011 {
            UiLanguage::Japanese
        } else {
            UiLanguage::English
        }
    }

    pub fn detect_system() -> Self {
        let lang_id = unsafe { GetUserDefaultUILanguage() };
        Self::from_win32_lang_id(lang_id)
    }

    pub fn label(self) -> &'static str {
        match self {
            UiLanguage::Japanese => "日本語",
            UiLanguage::English => "English",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Action {
    PlayPause,
    SeekBack,
    SeekForward,
    SeekBackFine,
    SeekForwardFine,
    LongSeekBack,
    LongSeekForward,
    VolumeUp,
    VolumeDown,
    Mute,
    ToggleLoudnessNorm,
    AudioDelayPlus,
    AudioDelayMinus,
    AudioDelayReset,
    SubDelayPlus,
    SubDelayMinus,
    SubDelayReset,
    Fullscreen,
    OriginalSize,
    FitWindow,
    RotateCw,
    RotateCcw,
    FlipHorizontal,
    TogglePip,
    AlwaysOnTop,
    NextFile,
    PrevFile,
    ToggleLoop,
    ToggleShuffle,
    SpeedUp,
    SpeedDown,
    SpeedReset,
    FrameStep,
    FrameBackStep,
    Screenshot,
    CopyImage,
    ToggleSlideshow,
    CycleSubtitle,
    CycleAudio,
    ZoomIn,
    ZoomOut,
    OpenFile,
    ToggleMediaInfo,
    OpenSettings,
    Quit,
}

impl Action {
    pub const ALL: &'static [Action] = &[
        Action::PlayPause,
        Action::SeekBack,
        Action::SeekForward,
        Action::SeekBackFine,
        Action::SeekForwardFine,
        Action::LongSeekBack,
        Action::LongSeekForward,
        Action::VolumeUp,
        Action::VolumeDown,
        Action::Mute,
        Action::ToggleLoudnessNorm,
        Action::AudioDelayPlus,
        Action::AudioDelayMinus,
        Action::AudioDelayReset,
        Action::SubDelayPlus,
        Action::SubDelayMinus,
        Action::SubDelayReset,
        Action::Fullscreen,
        Action::OriginalSize,
        Action::FitWindow,
        Action::RotateCw,
        Action::RotateCcw,
        Action::FlipHorizontal,
        Action::TogglePip,
        Action::AlwaysOnTop,
        Action::NextFile,
        Action::PrevFile,
        Action::ToggleLoop,
        Action::ToggleShuffle,
        Action::SpeedUp,
        Action::SpeedDown,
        Action::SpeedReset,
        Action::FrameStep,
        Action::FrameBackStep,
        Action::Screenshot,
        Action::CopyImage,
        Action::ToggleSlideshow,
        Action::CycleSubtitle,
        Action::CycleAudio,
        Action::ZoomIn,
        Action::ZoomOut,
        Action::OpenFile,
        Action::ToggleMediaInfo,
        Action::OpenSettings,
        Action::Quit,
    ];

    pub const GROUPS: &'static [(&'static str, &'static [Action])] = &[
        (
            "再生・シーク",
            &[
                Action::PlayPause,
                Action::SeekBack,
                Action::SeekForward,
                Action::SeekBackFine,
                Action::SeekForwardFine,
                Action::LongSeekBack,
                Action::LongSeekForward,
                Action::FrameStep,
                Action::FrameBackStep,
                Action::SpeedUp,
                Action::SpeedDown,
                Action::SpeedReset,
                Action::ToggleLoop,
                Action::ToggleShuffle,
            ],
        ),
        (
            "音量・トラック",
            &[
                Action::VolumeUp,
                Action::VolumeDown,
                Action::Mute,
                Action::ToggleLoudnessNorm,
                Action::CycleAudio,
                Action::CycleSubtitle,
                Action::AudioDelayPlus,
                Action::AudioDelayMinus,
                Action::AudioDelayReset,
                Action::SubDelayPlus,
                Action::SubDelayMinus,
                Action::SubDelayReset,
            ],
        ),
        (
            "表示・ウィンドウ",
            &[
                Action::Fullscreen,
                Action::OriginalSize,
                Action::FitWindow,
                Action::ZoomIn,
                Action::ZoomOut,
                Action::RotateCw,
                Action::RotateCcw,
                Action::FlipHorizontal,
                Action::ToggleSlideshow,
                Action::TogglePip,
                Action::AlwaysOnTop,
            ],
        ),
        (
            "ファイル・その他",
            &[
                Action::PrevFile,
                Action::NextFile,
                Action::OpenFile,
                Action::Screenshot,
                Action::CopyImage,
                Action::ToggleMediaInfo,
                Action::OpenSettings,
                Action::Quit,
            ],
        ),
    ];

    pub fn is_repeatable(self) -> bool {
        matches!(
            self,
            Action::SeekBack
                | Action::SeekForward
                | Action::SeekBackFine
                | Action::SeekForwardFine
                | Action::LongSeekBack
                | Action::LongSeekForward
                | Action::VolumeUp
                | Action::VolumeDown
                | Action::AudioDelayPlus
                | Action::AudioDelayMinus
                | Action::SubDelayPlus
                | Action::SubDelayMinus
                | Action::FrameStep
                | Action::FrameBackStep
                | Action::ZoomIn
                | Action::ZoomOut
                | Action::SpeedUp
                | Action::SpeedDown
        )
    }

    pub fn label_ja(self) -> &'static str {
        match self {
            Action::PlayPause => "再生 / 一時停止",
            Action::SeekBack => "シーク (戻る)",
            Action::SeekForward => "シーク (進む)",
            Action::SeekBackFine => "精密シーク (戻る)",
            Action::SeekForwardFine => "精密シーク (進む)",
            Action::LongSeekBack => "ロングシーク (戻る)",
            Action::LongSeekForward => "ロングシーク (進む)",
            Action::VolumeUp => "音量を上げる",
            Action::VolumeDown => "音量を下げる",
            Action::Mute => "ミュート切替",
            Action::ToggleLoudnessNorm => "音量正規化の切替",
            Action::AudioDelayPlus => "音声タイミング (+50ms)",
            Action::AudioDelayMinus => "音声タイミング (-50ms)",
            Action::AudioDelayReset => "音声タイミングをリセット",
            Action::SubDelayPlus => "字幕タイミング (+50ms)",
            Action::SubDelayMinus => "字幕タイミング (-50ms)",
            Action::SubDelayReset => "字幕タイミングをリセット",
            Action::Fullscreen => "フルスクリーン切替",
            Action::OriginalSize => "オリジナルサイズ (1:1)",
            Action::FitWindow => "ウィンドウにフィット / ズームリセット",
            Action::RotateCw => "右へ 90° 回転",
            Action::RotateCcw => "左へ 90° 回転",
            Action::FlipHorizontal => "左右反転の切替",
            Action::TogglePip => "ミニウィンドウ (PiP) 切替",
            Action::AlwaysOnTop => "最前面表示の切替",
            Action::NextFile => "次のファイル",
            Action::PrevFile => "前のファイル",
            Action::ToggleLoop => "ループ再生の切替",
            Action::ToggleShuffle => "シャッフル切替",
            Action::SpeedUp => "再生速度を上げる",
            Action::SpeedDown => "再生速度を下げる",
            Action::SpeedReset => "再生速度をリセット (1.0x)",
            Action::FrameStep => "コマ送り",
            Action::FrameBackStep => "コマ戻し",
            Action::Screenshot => "スクリーンショット保存",
            Action::CopyImage => "画像をクリップボードにコピー",
            Action::ToggleSlideshow => "スライドショー再生 / 停止",
            Action::CycleSubtitle => "字幕トラック切替",
            Action::CycleAudio => "音声トラック切替",
            Action::ZoomIn => "拡大 (ズームイン)",
            Action::ZoomOut => "縮小 (ズームアウト)",
            Action::OpenFile => "ファイルを開く",
            Action::ToggleMediaInfo => "メディア情報を表示",
            Action::OpenSettings => "設定を開く",
            Action::Quit => "終了",
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            Action::PlayPause => "Play / Pause",
            Action::SeekBack => "Seek Back",
            Action::SeekForward => "Seek Forward",
            Action::SeekBackFine => "Fine Seek Back",
            Action::SeekForwardFine => "Fine Seek Forward",
            Action::LongSeekBack => "Long Seek Back",
            Action::LongSeekForward => "Long Seek Forward",
            Action::VolumeUp => "Volume Up",
            Action::VolumeDown => "Volume Down",
            Action::Mute => "Toggle Mute",
            Action::ToggleLoudnessNorm => "Toggle Loudness Normalization",
            Action::AudioDelayPlus => "Audio Delay (+50ms)",
            Action::AudioDelayMinus => "Audio Delay (-50ms)",
            Action::AudioDelayReset => "Reset Audio Delay",
            Action::SubDelayPlus => "Subtitle Delay (+50ms)",
            Action::SubDelayMinus => "Subtitle Delay (-50ms)",
            Action::SubDelayReset => "Reset Subtitle Delay",
            Action::Fullscreen => "Toggle Fullscreen",
            Action::OriginalSize => "Original Size (1:1)",
            Action::FitWindow => "Fit Window / Reset Zoom",
            Action::RotateCw => "Rotate 90° Right",
            Action::RotateCcw => "Rotate 90° Left",
            Action::FlipHorizontal => "Toggle Horizontal Flip",
            Action::TogglePip => "Toggle Picture-in-Picture (PiP)",
            Action::AlwaysOnTop => "Toggle Always on Top",
            Action::NextFile => "Next File",
            Action::PrevFile => "Previous File",
            Action::ToggleLoop => "Cycle Loop Mode",
            Action::ToggleShuffle => "Toggle Shuffle",
            Action::SpeedUp => "Speed Up",
            Action::SpeedDown => "Speed Down",
            Action::SpeedReset => "Reset Speed (1.0x)",
            Action::FrameStep => "Frame Step Forward",
            Action::FrameBackStep => "Frame Step Back",
            Action::Screenshot => "Save Screenshot",
            Action::CopyImage => "Copy Image to Clipboard",
            Action::ToggleSlideshow => "Toggle Slideshow",
            Action::CycleSubtitle => "Cycle Subtitle Track",
            Action::CycleAudio => "Cycle Audio Track",
            Action::ZoomIn => "Zoom In",
            Action::ZoomOut => "Zoom Out",
            Action::OpenFile => "Open File",
            Action::ToggleMediaInfo => "Show Media Info",
            Action::OpenSettings => "Open Settings",
            Action::Quit => "Quit",
        }
    }

    pub fn label(self, lang: UiLanguage) -> &'static str {
        match lang {
            UiLanguage::Japanese => self.label_ja(),
            UiLanguage::English => self.label_en(),
        }
    }

    pub fn default_key(self) -> &'static str {
        match self {
            Action::PlayPause => "Space",
            Action::SeekBack => "Left",
            Action::SeekForward => "Right",
            Action::SeekBackFine => "Shift+Left",
            Action::SeekForwardFine => "Shift+Right",
            Action::LongSeekBack => "Alt+Left",
            Action::LongSeekForward => "Alt+Right",
            Action::VolumeUp => "Up",
            Action::VolumeDown => "Down",
            Action::Mute => "M",
            Action::ToggleLoudnessNorm => "",
            Action::AudioDelayPlus => "",
            Action::AudioDelayMinus => "",
            Action::AudioDelayReset => "",
            Action::SubDelayPlus => "",
            Action::SubDelayMinus => "",
            Action::SubDelayReset => "",
            Action::Fullscreen => "F",
            Action::OriginalSize => "1",
            Action::FitWindow => "0",
            Action::RotateCw => "Ctrl+R",
            Action::RotateCcw => "Ctrl+Shift+R",
            Action::FlipHorizontal => "H",
            Action::TogglePip => "Alt+P",
            Action::AlwaysOnTop => "T",
            Action::NextFile => "PageDown",
            Action::PrevFile => "PageUp",
            Action::ToggleLoop => "",
            Action::ToggleShuffle => "",
            Action::SpeedUp => "]",
            Action::SpeedDown => "[",
            Action::SpeedReset => "Backspace",
            Action::FrameStep => ".",
            Action::FrameBackStep => ",",
            Action::Screenshot => "",
            Action::CopyImage => "Ctrl+C",
            Action::ToggleSlideshow => "",
            Action::CycleSubtitle => "V",
            Action::CycleAudio => "A",
            Action::ZoomIn => "+",
            Action::ZoomOut => "-",
            Action::OpenFile => "Ctrl+O",
            Action::ToggleMediaInfo => "I",
            Action::OpenSettings => "Ctrl+,",
            Action::Quit => "Q",
        }
    }

    pub fn default_alt_key(self) -> &'static str {
        match self {
            Action::PlayPause => "K",
            Action::LongSeekBack => "J",
            Action::LongSeekForward => "L",
            Action::SpeedUp => "D",
            Action::SpeedDown => "S",
            Action::SpeedReset => "R",
            _ => "",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LeftClickAction {
    PlayPause,
    None,
}

impl LeftClickAction {
    pub fn label_ja(self) -> &'static str {
        match self {
            LeftClickAction::PlayPause => "再生 / 一時停止",
            LeftClickAction::None => "なし",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, LeftClickAction::PlayPause) => "Play / Pause",
            (UiLanguage::English, LeftClickAction::None) => "None",
        }
    }
    pub fn next(self) -> Self {
        match self {
            LeftClickAction::PlayPause => LeftClickAction::None,
            LeftClickAction::None => LeftClickAction::PlayPause,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DoubleClickAction {
    Fullscreen,
    OriginalSize,
    None,
}

impl DoubleClickAction {
    pub fn label_ja(self) -> &'static str {
        match self {
            DoubleClickAction::Fullscreen => "フルスクリーン",
            DoubleClickAction::OriginalSize => "オリジナルサイズ",
            DoubleClickAction::None => "なし",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, DoubleClickAction::Fullscreen) => "Fullscreen",
            (UiLanguage::English, DoubleClickAction::OriginalSize) => "Original Size",
            (UiLanguage::English, DoubleClickAction::None) => "None",
        }
    }
    pub fn next(self) -> Self {
        match self {
            DoubleClickAction::Fullscreen => DoubleClickAction::OriginalSize,
            DoubleClickAction::OriginalSize => DoubleClickAction::None,
            DoubleClickAction::None => DoubleClickAction::Fullscreen,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MiddleClickAction {
    Mute,
    PlayPause,
    Fullscreen,
    OriginalSize,
    None,
}

impl Default for MiddleClickAction {
    fn default() -> Self {
        Self::Mute
    }
}

impl MiddleClickAction {
    pub fn label_ja(self) -> &'static str {
        match self {
            MiddleClickAction::Mute => "ミュート切替",
            MiddleClickAction::PlayPause => "再生 / 一時停止",
            MiddleClickAction::Fullscreen => "フルスクリーン",
            MiddleClickAction::OriginalSize => "オリジナルサイズ",
            MiddleClickAction::None => "なし",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, MiddleClickAction::Mute) => "Toggle Mute",
            (UiLanguage::English, MiddleClickAction::PlayPause) => "Play / Pause",
            (UiLanguage::English, MiddleClickAction::Fullscreen) => "Fullscreen",
            (UiLanguage::English, MiddleClickAction::OriginalSize) => "Original Size",
            (UiLanguage::English, MiddleClickAction::None) => "None",
        }
    }
    pub fn next(self) -> Self {
        match self {
            MiddleClickAction::Mute => MiddleClickAction::PlayPause,
            MiddleClickAction::PlayPause => MiddleClickAction::Fullscreen,
            MiddleClickAction::Fullscreen => MiddleClickAction::OriginalSize,
            MiddleClickAction::OriginalSize => MiddleClickAction::None,
            MiddleClickAction::None => MiddleClickAction::Mute,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EmptyBgStyle {
    AnimatedGradient,
    SolidDark,
}

impl Default for EmptyBgStyle {
    fn default() -> Self {
        Self::AnimatedGradient
    }
}

impl EmptyBgStyle {
    pub fn label_ja(self) -> &'static str {
        match self {
            EmptyBgStyle::AnimatedGradient => "アニメーション",
            EmptyBgStyle::SolidDark => "単色ダーク",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, EmptyBgStyle::AnimatedGradient) => "Animated",
            (UiLanguage::English, EmptyBgStyle::SolidDark) => "Solid Dark",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WheelAction {
    Volume,
    Seek,
    Zoom,
}

impl WheelAction {
    pub fn label_ja(self) -> &'static str {
        match self {
            WheelAction::Volume => "音量調整",
            WheelAction::Seek => "シーク",
            WheelAction::Zoom => "ズーム",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, WheelAction::Volume) => "Volume",
            (UiLanguage::English, WheelAction::Seek) => "Seek",
            (UiLanguage::English, WheelAction::Zoom) => "Zoom",
        }
    }
    pub fn next(self) -> Self {
        match self {
            WheelAction::Volume => WheelAction::Seek,
            WheelAction::Seek => WheelAction::Zoom,
            WheelAction::Zoom => WheelAction::Volume,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageWheelAction {
    Zoom,
    PrevNext,
}

impl ImageWheelAction {
    pub fn label_ja(self) -> &'static str {
        match self {
            ImageWheelAction::Zoom => "ズーム",
            ImageWheelAction::PrevNext => "前/次の画像",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, ImageWheelAction::Zoom) => "Zoom",
            (UiLanguage::English, ImageWheelAction::PrevNext) => "Prev / Next",
        }
    }
    pub fn next(self) -> Self {
        match self {
            ImageWheelAction::Zoom => ImageWheelAction::PrevNext,
            ImageWheelAction::PrevNext => ImageWheelAction::Zoom,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlBarPosition {
    Bottom,
    Top,
    Left,
    Right,
}

impl Default for ControlBarPosition {
    fn default() -> Self {
        Self::Bottom
    }
}

impl ControlBarPosition {
    pub fn label_ja(self) -> &'static str {
        match self {
            ControlBarPosition::Bottom => "下",
            ControlBarPosition::Top => "上",
            ControlBarPosition::Left => "左",
            ControlBarPosition::Right => "右",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, ControlBarPosition::Bottom) => "Bottom",
            (UiLanguage::English, ControlBarPosition::Top) => "Top",
            (UiLanguage::English, ControlBarPosition::Left) => "Left",
            (UiLanguage::English, ControlBarPosition::Right) => "Right",
        }
    }
    pub fn is_vertical(self) -> bool {
        matches!(self, ControlBarPosition::Left | ControlBarPosition::Right)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoopMode {
    Off,
    All,
    One,
}

impl Default for LoopMode {
    fn default() -> Self {
        Self::Off
    }
}

impl LoopMode {
    pub fn label_ja(self) -> &'static str {
        match self {
            LoopMode::Off => "オフ",
            LoopMode::All => "全ループ",
            LoopMode::One => "1曲ループ",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, LoopMode::Off) => "Off",
            (UiLanguage::English, LoopMode::All) => "Loop All",
            (UiLanguage::English, LoopMode::One) => "Loop One",
        }
    }
    pub fn next(self) -> Self {
        match self {
            LoopMode::Off => LoopMode::All,
            LoopMode::All => LoopMode::One,
            LoopMode::One => LoopMode::Off,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaylistSortBy {
    Name,
    Modified,
    Size,
    Kind,
}

impl Default for PlaylistSortBy {
    fn default() -> Self {
        Self::Name
    }
}

impl PlaylistSortBy {
    pub fn label_ja(self) -> &'static str {
        match self {
            PlaylistSortBy::Name => "名前",
            PlaylistSortBy::Modified => "更新日時",
            PlaylistSortBy::Size => "サイズ",
            PlaylistSortBy::Kind => "種類",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, PlaylistSortBy::Name) => "Name",
            (UiLanguage::English, PlaylistSortBy::Modified) => "Modified",
            (UiLanguage::English, PlaylistSortBy::Size) => "Size",
            (UiLanguage::English, PlaylistSortBy::Kind) => "Type",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EndAction {
    Stop,
    NextFile,
    LoopAll,
    #[serde(alias = "Loop")]
    LoopOne,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StartupSizeMode {
    RememberLast,
    FitVideo,
}

impl StartupSizeMode {
    pub fn label_ja(self) -> &'static str {
        match self {
            StartupSizeMode::RememberLast => "前回サイズ",
            StartupSizeMode::FitVideo => "映像に合わせる",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, StartupSizeMode::RememberLast) => "Remember",
            (UiLanguage::English, StartupSizeMode::FitVideo) => "Fit Media",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QualityProfile {
    Lightweight,
    Balanced,
    HighSharp,
}

impl QualityProfile {
    pub fn label_ja(self) -> &'static str {
        match self {
            QualityProfile::Lightweight => "軽量",
            QualityProfile::Balanced => "標準",
            QualityProfile::HighSharp => "高精細",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, QualityProfile::Lightweight) => "Light",
            (UiLanguage::English, QualityProfile::Balanced) => "Balanced",
            (UiLanguage::English, QualityProfile::HighSharp) => "High",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioVisStyle {
    Bars,
    Spectrum,
    Waveform,
    MirrorBars,
    MirrorSpectrum,
}

impl Default for AudioVisStyle {
    fn default() -> Self {
        Self::Spectrum
    }
}

impl AudioVisStyle {
    pub fn label_ja(self) -> &'static str {
        match self {
            AudioVisStyle::Bars => "バー",
            AudioVisStyle::Spectrum => "スペクトル",
            AudioVisStyle::Waveform => "実波形",
            AudioVisStyle::MirrorBars => "ミラー",
            AudioVisStyle::MirrorSpectrum => "ミラーFFT",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, AudioVisStyle::Bars) => "Bars",
            (UiLanguage::English, AudioVisStyle::Spectrum) => "Spectrum",
            (UiLanguage::English, AudioVisStyle::Waveform) => "Waveform",
            (UiLanguage::English, AudioVisStyle::MirrorBars) => "Mirror",
            (UiLanguage::English, AudioVisStyle::MirrorSpectrum) => "Mirror FFT",
        }
    }

    pub fn next(self) -> Self {
        match self {
            AudioVisStyle::Bars => AudioVisStyle::Spectrum,
            AudioVisStyle::Spectrum => AudioVisStyle::Waveform,
            AudioVisStyle::Waveform => AudioVisStyle::MirrorBars,
            AudioVisStyle::MirrorBars => AudioVisStyle::MirrorSpectrum,
            AudioVisStyle::MirrorSpectrum => AudioVisStyle::Bars,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccentColor {
    Blue,
    Cyan,
    Green,
    Purple,
    Pink,
    Orange,
    Album,
    Custom,
}

impl Default for AccentColor {
    fn default() -> Self {
        Self::Album
    }
}

impl AccentColor {
    pub const ALL: &'static [AccentColor] = &[
        AccentColor::Blue,
        AccentColor::Cyan,
        AccentColor::Green,
        AccentColor::Purple,
        AccentColor::Pink,
        AccentColor::Orange,
        AccentColor::Album,
        AccentColor::Custom,
    ];

    pub fn base_rgb(self) -> (f32, f32, f32) {
        match self {
            AccentColor::Blue | AccentColor::Album | AccentColor::Custom => (0.26, 0.62, 1.00),
            AccentColor::Cyan => (0.18, 0.78, 0.90),
            AccentColor::Green => (0.20, 0.78, 0.38),
            AccentColor::Purple => (0.64, 0.44, 0.98),
            AccentColor::Pink => (0.95, 0.34, 0.58),
            AccentColor::Orange => (0.98, 0.58, 0.18),
        }
    }
}

pub fn hsv_to_rgb(h_deg: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let h = h_deg.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = match h as u32 {
        0..=59 => (c, x, 0.0),
        60..=119 => (x, c, 0.0),
        120..=179 => (0.0, c, x),
        180..=239 => (0.0, x, c),
        240..=299 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        (r1 + m).clamp(0.0, 1.0),
        (g1 + m).clamp(0.0, 1.0),
        (b1 + m).clamp(0.0, 1.0),
    )
}

pub fn rgb_to_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let r = r.clamp(0.0, 1.0);
    let g = g.clamp(0.0, 1.0);
    let b = b.clamp(0.0, 1.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d < 1e-6 {
        0.0
    } else if (max - r).abs() < 1e-6 {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if (max - g).abs() < 1e-6 {
        60.0 * (((b - r) / d) + 2.0)
    } else {
        60.0 * (((r - g) / d) + 4.0)
    };
    let s = if max < 1e-6 { 0.0 } else { d / max };
    (h.rem_euclid(360.0), s.clamp(0.0, 1.0), max.clamp(0.0, 1.0))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlBarZone {
    Left,
    Center,
    Right,
}

impl Default for ControlBarZone {
    fn default() -> Self {
        Self::Right
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ControlBarItem {
    Prev,
    SeekBack,
    PlayPause,
    SeekForward,
    Next,
    Time,
    Shuffle,
    Loop,
    Speed,
    Mute,
    Volume,
    Fullscreen,
}

impl ControlBarItem {
    pub const ALL: &'static [ControlBarItem] = &[
        ControlBarItem::Time,
        ControlBarItem::Prev,
        ControlBarItem::SeekBack,
        ControlBarItem::PlayPause,
        ControlBarItem::SeekForward,
        ControlBarItem::Next,
        ControlBarItem::Loop,
        ControlBarItem::Shuffle,
        ControlBarItem::Speed,
        ControlBarItem::Mute,
        ControlBarItem::Volume,
        ControlBarItem::Fullscreen,
    ];

    pub fn label_ja(self) -> &'static str {
        match self {
            ControlBarItem::Prev => "前へ",
            ControlBarItem::SeekBack => "戻るスキップ",
            ControlBarItem::PlayPause => "再生 / 一時停止",
            ControlBarItem::SeekForward => "進むスキップ",
            ControlBarItem::Next => "次へ",
            ControlBarItem::Time => "再生時間",
            ControlBarItem::Loop => "ループ",
            ControlBarItem::Shuffle => "シャッフル",
            ControlBarItem::Speed => "再生速度",
            ControlBarItem::Mute => "ミュート",
            ControlBarItem::Volume => "音量スライダー",
            ControlBarItem::Fullscreen => "フルスクリーン",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, ControlBarItem::Prev) => "Previous",
            (UiLanguage::English, ControlBarItem::SeekBack) => "Skip Back",
            (UiLanguage::English, ControlBarItem::PlayPause) => "Play / Pause",
            (UiLanguage::English, ControlBarItem::SeekForward) => "Skip Forward",
            (UiLanguage::English, ControlBarItem::Next) => "Next",
            (UiLanguage::English, ControlBarItem::Time) => "Time",
            (UiLanguage::English, ControlBarItem::Loop) => "Loop",
            (UiLanguage::English, ControlBarItem::Shuffle) => "Shuffle",
            (UiLanguage::English, ControlBarItem::Speed) => "Speed",
            (UiLanguage::English, ControlBarItem::Mute) => "Mute",
            (UiLanguage::English, ControlBarItem::Volume) => "Volume",
            (UiLanguage::English, ControlBarItem::Fullscreen) => "Fullscreen",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlBarSlot {
    pub item: ControlBarItem,
    pub visible: bool,
    #[serde(default)]
    pub zone: ControlBarZone,
}

impl ControlBarSlot {
    pub fn default_video_list() -> Vec<Self> {
        vec![
            Self { item: ControlBarItem::Time, visible: true, zone: ControlBarZone::Left },
            Self { item: ControlBarItem::Speed, visible: true, zone: ControlBarZone::Left },
            Self { item: ControlBarItem::Loop, visible: true, zone: ControlBarZone::Center },
            Self { item: ControlBarItem::Prev, visible: true, zone: ControlBarZone::Center },
            Self { item: ControlBarItem::SeekBack, visible: true, zone: ControlBarZone::Center },
            Self { item: ControlBarItem::PlayPause, visible: true, zone: ControlBarZone::Center },
            Self { item: ControlBarItem::SeekForward, visible: true, zone: ControlBarZone::Center },
            Self { item: ControlBarItem::Next, visible: true, zone: ControlBarZone::Center },
            Self { item: ControlBarItem::Shuffle, visible: true, zone: ControlBarZone::Center },
            Self { item: ControlBarItem::Mute, visible: true, zone: ControlBarZone::Right },
            Self { item: ControlBarItem::Volume, visible: true, zone: ControlBarZone::Right },
            Self { item: ControlBarItem::Fullscreen, visible: true, zone: ControlBarZone::Right },
        ]
    }

    pub fn default_audio_list() -> Vec<Self> {
        vec![
            Self { item: ControlBarItem::Time, visible: true, zone: ControlBarZone::Left },
            Self { item: ControlBarItem::Loop, visible: true, zone: ControlBarZone::Center },
            Self { item: ControlBarItem::Prev, visible: true, zone: ControlBarZone::Center },
            Self { item: ControlBarItem::SeekBack, visible: true, zone: ControlBarZone::Center },
            Self { item: ControlBarItem::PlayPause, visible: true, zone: ControlBarZone::Center },
            Self { item: ControlBarItem::SeekForward, visible: true, zone: ControlBarZone::Center },
            Self { item: ControlBarItem::Next, visible: true, zone: ControlBarZone::Center },
            Self { item: ControlBarItem::Shuffle, visible: true, zone: ControlBarZone::Center },
            Self { item: ControlBarItem::Speed, visible: false, zone: ControlBarZone::Right },
            Self { item: ControlBarItem::Mute, visible: true, zone: ControlBarZone::Right },
            Self { item: ControlBarItem::Volume, visible: true, zone: ControlBarZone::Right },
            Self { item: ControlBarItem::Fullscreen, visible: false, zone: ControlBarZone::Right },
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiTheme {
    LiquidGlass,
    DarkSmoke,
    Solid,
}

impl Default for UiTheme {
    fn default() -> Self {
        Self::LiquidGlass
    }
}

impl UiTheme {
    pub fn label_ja(self) -> &'static str {
        match self {
            UiTheme::LiquidGlass => "Liquid Glass",
            UiTheme::DarkSmoke => "ダークスモーク",
            UiTheme::Solid => "透過オフ",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, UiTheme::LiquidGlass) => "Liquid Glass",
            (UiLanguage::English, UiTheme::DarkSmoke) => "Dark Smoke",
            (UiLanguage::English, UiTheme::Solid) => "Solid",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowCornerStyle {
    Standard,
    MatchUi,
    Square,
}

impl Default for WindowCornerStyle {
    fn default() -> Self {
        Self::Standard
    }
}

impl WindowCornerStyle {
    pub fn label_ja(self) -> &'static str {
        match self {
            WindowCornerStyle::Standard => "標準 (8px)",
            WindowCornerStyle::MatchUi => "UIに合わせる",
            WindowCornerStyle::Square => "なし",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, WindowCornerStyle::Standard) => "Standard",
            (UiLanguage::English, WindowCornerStyle::MatchUi) => "Match UI",
            (UiLanguage::English, WindowCornerStyle::Square) => "Square",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioQualityProfile {
    Standard,
    HighPrecision,
}

impl Default for AudioQualityProfile {
    fn default() -> Self {
        Self::HighPrecision
    }
}

impl AudioQualityProfile {
    pub fn label_ja(self) -> &'static str {
        match self {
            AudioQualityProfile::Standard => "標準",
            AudioQualityProfile::HighPrecision => "高音質 (SoX)",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, AudioQualityProfile::Standard) => "Standard",
            (UiLanguage::English, AudioQualityProfile::HighPrecision) => "High (SoX)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoudnessNormMode {
    Off,
    TrackLufs,
    Dynamic,
}

impl Default for LoudnessNormMode {
    fn default() -> Self {
        Self::Off
    }
}

impl LoudnessNormMode {
    pub fn is_active(self) -> bool {
        !matches!(self, LoudnessNormMode::Off)
    }

    pub fn label_ja(self) -> &'static str {
        match self {
            LoudnessNormMode::Off => "オフ",
            LoudnessNormMode::TrackLufs => "曲ごと (LUFS)",
            LoudnessNormMode::Dynamic => "動的",
        }
    }

    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, LoudnessNormMode::Off) => "Off",
            (UiLanguage::English, LoudnessNormMode::TrackLufs) => "Per-Track",
            (UiLanguage::English, LoudnessNormMode::Dynamic) => "Dynamic",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModePlaybackState {
    pub volume: f64,
    pub muted: bool,
    pub shuffle: bool,
    pub loop_mode: LoopMode,
    pub end_action: EndAction,
    pub playback_speed: f64,
}

impl Default for ModePlaybackState {
    fn default() -> Self {
        Self {
            volume: 80.0,
            muted: false,
            shuffle: false,
            loop_mode: LoopMode::All,
            end_action: EndAction::LoopAll,
            playback_speed: 1.0,
        }
    }
}

impl ModePlaybackState {
    pub fn sanitized(mut self, volume_max: f64) -> Self {
        let vmax = volume_max.clamp(100.0, 200.0);
        self.volume = if self.volume.is_finite() {
            self.volume.clamp(0.0, vmax)
        } else {
            80.0
        };
        self.playback_speed = if self.playback_speed.is_finite() {
            self.playback_speed.clamp(0.25, 4.0)
        } else {
            1.0
        };
        match self.loop_mode {
            LoopMode::One => self.end_action = EndAction::LoopOne,
            LoopMode::All => self.end_action = EndAction::LoopAll,
            LoopMode::Off => {
                if matches!(self.end_action, EndAction::LoopOne | EndAction::LoopAll) {
                    self.end_action = EndAction::Stop;
                }
            }
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BitPerfectMode {
    Off,
    DspBypass,
    Strict,
}

impl Default for BitPerfectMode {
    fn default() -> Self {
        Self::Off
    }
}

impl BitPerfectMode {
    pub fn is_active(self) -> bool {
        !matches!(self, BitPerfectMode::Off)
    }

    pub fn label_ja(self) -> &'static str {
        match self {
            BitPerfectMode::Off => "オフ",
            BitPerfectMode::DspBypass => "DSPバイパス",
            BitPerfectMode::Strict => "厳密 (100%)",
        }
    }

    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, BitPerfectMode::Off) => "Off",
            (UiLanguage::English, BitPerfectMode::DspBypass) => "DSP Bypass",
            (UiLanguage::English, BitPerfectMode::Strict) => "Strict (100%)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WasapiBufferMode {
    Default,
    Min,
    Safe50ms,
}

impl Default for WasapiBufferMode {
    fn default() -> Self {
        Self::Default
    }
}

impl WasapiBufferMode {
    pub fn mpv_value(self) -> &'static str {
        match self {
            WasapiBufferMode::Default => "default",
            WasapiBufferMode::Min => "min",
            WasapiBufferMode::Safe50ms => "50000",
        }
    }

    pub fn label_ja(self) -> &'static str {
        match self {
            WasapiBufferMode::Default => "標準",
            WasapiBufferMode::Min => "最小遅延",
            WasapiBufferMode::Safe50ms => "安定 (50ms)",
        }
    }

    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, WasapiBufferMode::Default) => "Default",
            (UiLanguage::English, WasapiBufferMode::Min) => "Minimum",
            (UiLanguage::English, WasapiBufferMode::Safe50ms) => "Safe (50ms)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioUpsampleMode {
    Off,
    IntegerMultiple,
    Fixed96k,
    Fixed192k,
    Fixed384k,
}

impl Default for AudioUpsampleMode {
    fn default() -> Self {
        Self::Off
    }
}

impl AudioUpsampleMode {
    pub fn label_ja(self) -> &'static str {
        match self {
            AudioUpsampleMode::Off => "オフ",
            AudioUpsampleMode::IntegerMultiple => "整数倍",
            AudioUpsampleMode::Fixed96k => "96k",
            AudioUpsampleMode::Fixed192k => "192k",
            AudioUpsampleMode::Fixed384k => "384k",
        }
    }

    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, AudioUpsampleMode::Off) => "Off",
            (UiLanguage::English, AudioUpsampleMode::IntegerMultiple) => "Integer",
            (UiLanguage::English, AudioUpsampleMode::Fixed96k) => "96k",
            (UiLanguage::English, AudioUpsampleMode::Fixed192k) => "192k",
            (UiLanguage::English, AudioUpsampleMode::Fixed384k) => "384k",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioUpsampleMaxRate {
    K96,
    K192,
    K384,
    K768,
}

impl Default for AudioUpsampleMaxRate {
    fn default() -> Self {
        Self::K192
    }
}

impl AudioUpsampleMaxRate {
    pub fn hz(self) -> i64 {
        match self {
            AudioUpsampleMaxRate::K96 => 96_000,
            AudioUpsampleMaxRate::K192 => 192_000,
            AudioUpsampleMaxRate::K384 => 384_000,
            AudioUpsampleMaxRate::K768 => 768_000,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AudioUpsampleMaxRate::K96 => "96 kHz",
            AudioUpsampleMaxRate::K192 => "192 kHz",
            AudioUpsampleMaxRate::K384 => "384 kHz",
            AudioUpsampleMaxRate::K768 => "768 kHz",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SoxFilterMode {
    Standard,
    Chebyshev,
    Ultra33,
}

impl Default for SoxFilterMode {
    fn default() -> Self {
        Self::Standard
    }
}

impl SoxFilterMode {
    pub fn swresample_opt(self) -> &'static str {
        match self {
            SoxFilterMode::Standard => "resampler=soxr,precision=28",
            SoxFilterMode::Chebyshev => "resampler=soxr,precision=28,cheby=1",
            SoxFilterMode::Ultra33 => "resampler=soxr,precision=33,cheby=1",
        }
    }

    pub fn label_ja(self) -> &'static str {
        match self {
            SoxFilterMode::Standard => "VHQ 28bit",
            SoxFilterMode::Chebyshev => "平坦 Cheby",
            SoxFilterMode::Ultra33 => "Ultra 33bit",
        }
    }

    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, SoxFilterMode::Standard) => "VHQ 28-bit",
            (UiLanguage::English, SoxFilterMode::Chebyshev) => "Cheby Flat",
            (UiLanguage::English, SoxFilterMode::Ultra33) => "Ultra 33-bit",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioOutputFormat {
    Auto,
    Float32,
    Int32,
}

impl Default for AudioOutputFormat {
    fn default() -> Self {
        Self::Auto
    }
}

impl AudioOutputFormat {
    /// Returns mpv `format` filter token, or `None` when native/automatic format should be preserved.
    pub fn mpv_af_format(self) -> Option<&'static str> {
        match self {
            AudioOutputFormat::Auto => None,
            AudioOutputFormat::Float32 => Some("float"),
            AudioOutputFormat::Int32 => Some("s32"),
        }
    }

    pub fn label_ja(self) -> &'static str {
        match self {
            AudioOutputFormat::Auto => "自動",
            AudioOutputFormat::Float32 => "32-bit Float",
            AudioOutputFormat::Int32 => "32-bit PCM",
        }
    }

    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, AudioOutputFormat::Auto) => "Auto",
            (UiLanguage::English, AudioOutputFormat::Float32) => "32-bit Float",
            (UiLanguage::English, AudioOutputFormat::Int32) => "32-bit PCM",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DsdOutputMode {
    Pcm,
    Dop,
}

impl Default for DsdOutputMode {
    fn default() -> Self {
        Self::Pcm
    }
}

impl DsdOutputMode {
    pub fn label_ja(self) -> &'static str {
        match self {
            DsdOutputMode::Pcm => "PCM 変換",
            DsdOutputMode::Dop => "DoP (WASAPI)",
        }
    }

    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, DsdOutputMode::Pcm) => "PCM Convert",
            (UiLanguage::English, DsdOutputMode::Dop) => "DoP (WASAPI)",
        }
    }
}

/// Computes target audio output sample rate in Hz (`0` = native / no resampling).
/// Never downsamples: waits for source rate (`Some`) before applying upsampling, and returns `0`
/// if the source sample rate already meets or exceeds the target/ceiling or has no strict integer multiple.
pub fn compute_upsample_target_hz(
    mode: AudioUpsampleMode,
    max_rate: AudioUpsampleMaxRate,
    src_hz: Option<i64>,
) -> i64 {
    let Some(src) = src_hz.filter(|&r| r > 0) else {
        return 0;
    };
    match mode {
        AudioUpsampleMode::Off => 0,
        AudioUpsampleMode::Fixed96k => if src >= 96_000 { 0 } else { 96_000 },
        AudioUpsampleMode::Fixed192k => if src >= 192_000 { 0 } else { 192_000 },
        AudioUpsampleMode::Fixed384k => if src >= 384_000 { 0 } else { 384_000 },
        AudioUpsampleMode::IntegerMultiple => {
            let ceil = max_rate.hz();
            if src >= ceil {
                return 0;
            }
            // Strict integer-multiple grid for 44.1 kHz and 48 kHz standard DAC clock families
            let grid: &[i64] = if src == 11_025 || src == 22_050 || src % 44_100 == 0 {
                &[88_200, 176_400, 352_800, 705_600]
            } else {
                &[96_000, 192_000, 384_000, 768_000]
            };
            grid.iter()
                .copied()
                .filter(|&r| r > src && r <= ceil && r % src == 0)
                .max()
                .unwrap_or(0)
        }
    }
}

/// Builds a valid comma-separated `audio-swresample-o` value for libmpv/libswresample.
pub fn build_sox_swresample_opt(
    quality: AudioQualityProfile,
    sox_mode: SoxFilterMode,
    upsampling_active: bool,
) -> &'static str {
    if upsampling_active || quality == AudioQualityProfile::HighPrecision {
        sox_mode.swresample_opt()
    } else {
        ""
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VolumeCurve {
    Linear,
    Logarithmic,
}

impl Default for VolumeCurve {
    fn default() -> Self {
        Self::Linear
    }
}

impl VolumeCurve {
    const LOG_EXP: f64 = 1.85;

    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, VolumeCurve::Linear) => "標準 (線形)",
            (UiLanguage::Japanese, VolumeCurve::Logarithmic) => "対数 (小音量向け)",
            (UiLanguage::English, VolumeCurve::Linear) => "Linear",
            (UiLanguage::English, VolumeCurve::Logarithmic) => "Logarithmic",
        }
    }

    /// Maps UI volume percentage (`0..=max`) to mpv software volume percentage.
    /// Keeps 0%, 100%, and boost (>100%) strictly continuous and monotonic.
    pub fn to_mpv_volume(self, ui_vol: f64) -> f64 {
        if !ui_vol.is_finite() || ui_vol <= 0.0 {
            return 0.0;
        }
        match self {
            VolumeCurve::Linear => ui_vol,
            VolumeCurve::Logarithmic => {
                if ui_vol <= 100.0 {
                    let p = (ui_vol / 100.0).clamp(0.0, 1.0);
                    100.0 * p.powf(Self::LOG_EXP)
                } else {
                    ui_vol
                }
            }
        }
    }

    /// Inverse mapping from mpv software volume percentage back to UI percentage.
    pub fn from_mpv_volume(self, mpv_vol: f64) -> f64 {
        if !mpv_vol.is_finite() || mpv_vol <= 0.0 {
            return 0.0;
        }
        match self {
            VolumeCurve::Linear => mpv_vol,
            VolumeCurve::Logarithmic => {
                if mpv_vol <= 100.0 {
                    let p = (mpv_vol / 100.0).clamp(0.0, 1.0);
                    100.0 * p.powf(1.0 / Self::LOG_EXP)
                } else {
                    mpv_vol
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplayGainMode {
    Off,
    Track,
    Album,
}

impl Default for ReplayGainMode {
    fn default() -> Self {
        Self::Off
    }
}

impl ReplayGainMode {
    pub fn mpv_value(self) -> &'static str {
        match self {
            ReplayGainMode::Off => "no",
            ReplayGainMode::Track => "track",
            ReplayGainMode::Album => "album",
        }
    }
    pub fn label_ja(self) -> &'static str {
        match self {
            ReplayGainMode::Off => "オフ",
            ReplayGainMode::Track => "トラック",
            ReplayGainMode::Album => "アルバム",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, ReplayGainMode::Off) => "Off",
            (UiLanguage::English, ReplayGainMode::Track) => "Track",
            (UiLanguage::English, ReplayGainMode::Album) => "Album",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EqPreset {
    Flat,
    BassBoost,
    Vocal,
    Treble,
    Rock,
    Classical,
    Night,
}

impl Default for EqPreset {
    fn default() -> Self {
        Self::Flat
    }
}

impl EqPreset {
    pub const ALL: &'static [EqPreset] = &[
        EqPreset::Flat,
        EqPreset::BassBoost,
        EqPreset::Vocal,
        EqPreset::Treble,
        EqPreset::Rock,
        EqPreset::Classical,
        EqPreset::Night,
    ];

    pub fn label_ja(self) -> &'static str {
        match self {
            EqPreset::Flat => "フラット",
            EqPreset::BassBoost => "重低音",
            EqPreset::Vocal => "ボーカル",
            EqPreset::Treble => "高音重視",
            EqPreset::Rock => "ロック",
            EqPreset::Classical => "クラシック",
            EqPreset::Night => "ナイト",
        }
    }

    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, EqPreset::Flat) => "Flat",
            (UiLanguage::English, EqPreset::BassBoost) => "Bass",
            (UiLanguage::English, EqPreset::Vocal) => "Vocal",
            (UiLanguage::English, EqPreset::Treble) => "Treble",
            (UiLanguage::English, EqPreset::Rock) => "Rock",
            (UiLanguage::English, EqPreset::Classical) => "Classical",
            (UiLanguage::English, EqPreset::Night) => "Night",
        }
    }

    /// Validated FFmpeg `lavfi` parametric EQ graph (`None` for `Flat` = zero filter overhead).
    pub fn lavfi_graph(self) -> Option<&'static str> {
        match self {
            EqPreset::Flat => None,
            EqPreset::BassBoost => Some(
                "equalizer=f=60:t=q:w=1.2:g=5.0,equalizer=f=150:t=q:w=1.3:g=3.0,equalizer=f=320:t=q:w=1.4:g=1.0",
            ),
            EqPreset::Vocal => Some(
                "equalizer=f=220:t=q:w=1.4:g=-1.5,equalizer=f=1000:t=q:w=1.3:g=2.5,equalizer=f=3000:t=q:w=1.4:g=3.5,equalizer=f=6000:t=q:w=1.5:g=1.5",
            ),
            EqPreset::Treble => Some(
                "equalizer=f=3500:t=q:w=1.4:g=2.5,equalizer=f=8000:t=q:w=1.3:g=4.0,equalizer=f=14000:t=q:w=1.2:g=3.0",
            ),
            EqPreset::Rock => Some(
                "equalizer=f=60:t=q:w=1.2:g=4.0,equalizer=f=170:t=q:w=1.3:g=2.5,equalizer=f=1000:t=q:w=1.3:g=-1.5,equalizer=f=4000:t=q:w=1.4:g=2.5,equalizer=f=10000:t=q:w=1.3:g=3.5",
            ),
            EqPreset::Classical => Some(
                "equalizer=f=60:t=q:w=1.2:g=2.0,equalizer=f=250:t=q:w=1.3:g=1.0,equalizer=f=3000:t=q:w=1.4:g=-1.0,equalizer=f=8000:t=q:w=1.3:g=2.0,equalizer=f=14000:t=q:w=1.2:g=3.0",
            ),
            EqPreset::Night => Some(
                "equalizer=f=60:t=q:w=1.1:g=-4.5,equalizer=f=170:t=q:w=1.3:g=-2.0,equalizer=f=2000:t=q:w=1.4:g=3.0,equalizer=f=4000:t=q:w=1.4:g=2.0",
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VideoColorParam {
    Brightness,
    Contrast,
    Saturation,
    Gamma,
}

impl VideoColorParam {
    pub const ALL: &'static [VideoColorParam] = &[
        VideoColorParam::Brightness,
        VideoColorParam::Contrast,
        VideoColorParam::Saturation,
        VideoColorParam::Gamma,
    ];

    pub fn mpv_prop(self) -> &'static str {
        match self {
            VideoColorParam::Brightness => "brightness",
            VideoColorParam::Contrast => "contrast",
            VideoColorParam::Saturation => "saturation",
            VideoColorParam::Gamma => "gamma",
        }
    }

    pub fn label_ja(self) -> &'static str {
        match self {
            VideoColorParam::Brightness => "明るさ",
            VideoColorParam::Contrast => "コントラスト",
            VideoColorParam::Saturation => "彩度",
            VideoColorParam::Gamma => "ガンマ",
        }
    }

    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, VideoColorParam::Brightness) => "Brightness",
            (UiLanguage::English, VideoColorParam::Contrast) => "Contrast",
            (UiLanguage::English, VideoColorParam::Saturation) => "Saturation",
            (UiLanguage::English, VideoColorParam::Gamma) => "Gamma",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GlassStyle {
    UltraClear,
    Clear,
    Standard,
    Subtle,
}

impl GlassStyle {
    pub fn label_ja(self) -> &'static str {
        match self {
            GlassStyle::UltraClear => "透明",
            GlassStyle::Clear => "クリア",
            GlassStyle::Standard => "標準",
            GlassStyle::Subtle => "濃いめ",
        }
    }
    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, _) => self.label_ja(),
            (UiLanguage::English, GlassStyle::UltraClear) => "Ultra Clear",
            (UiLanguage::English, GlassStyle::Clear) => "Clear",
            (UiLanguage::English, GlassStyle::Standard) => "Standard",
            (UiLanguage::English, GlassStyle::Subtle) => "Subtle",
        }
    }
    /// Direct2D translucent tint alpha over the glass surface (preserves >=4.5:1 contrast on white frames)
    pub fn d2d_tint_alpha(self) -> f32 {
        match self {
            GlassStyle::UltraClear => 0.24,
            GlassStyle::Clear => 0.48,
            GlassStyle::Standard => 0.66,
            GlassStyle::Subtle => 0.80,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenshotFormat {
    Png,
    Jpg,
    Webp,
}

impl ScreenshotFormat {
    pub fn mpv_name(self) -> &'static str {
        match self {
            ScreenshotFormat::Png => "png",
            ScreenshotFormat::Jpg => "jpg",
            ScreenshotFormat::Webp => "webp",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            ScreenshotFormat::Png => "PNG",
            ScreenshotFormat::Jpg => "JPG",
            ScreenshotFormat::Webp => "WebP",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MouseBindings {
    pub left_click: LeftClickAction,
    pub double_click: DoubleClickAction,
    pub middle_click: MiddleClickAction,
    pub wheel: WheelAction,
    pub image_wheel: ImageWheelAction,
}

impl Default for MouseBindings {
    fn default() -> Self {
        Self {
            left_click: LeftClickAction::PlayPause,
            double_click: DoubleClickAction::Fullscreen,
            middle_click: MiddleClickAction::Mute,
            wheel: WheelAction::Zoom,
            image_wheel: ImageWheelAction::Zoom,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub window_x: Option<i32>,
    pub window_y: Option<i32>,
    pub window_w: i32,
    pub window_h: i32,
    pub window_maximized: bool,
    pub audio_window_x: Option<i32>,
    pub audio_window_y: Option<i32>,
    pub audio_window_w: i32,
    pub audio_window_h: i32,
    pub audio_window_maximized: bool,
    pub volume: f64,
    pub volume_max: f64,
    pub volume_step: f64,
    pub muted: bool,
    pub remember_volume: bool,
    pub always_on_top: bool,
    pub loop_file: bool,
    pub loop_mode: LoopMode,
    pub shuffle: bool,
    pub seek_step_sec: f64,
    pub seek_fine_sec: f64,
    pub edge_seek_sec: f64,
    pub speed_step: f64,
    pub hr_seek: bool,
    pub hwdec_enabled: bool,
    pub audio_pitch_correction: bool,
    #[serde(default)]
    pub loudness_norm: bool,
    #[serde(default)]
    pub loudness_norm_mode: LoudnessNormMode,
    #[serde(default = "default_loudness_target_lufs")]
    pub loudness_target_lufs: i32,
    #[serde(default)]
    pub audio_limiter_enabled: bool,
    #[serde(default = "default_audio_limiter_ceiling_db")]
    pub audio_limiter_ceiling_db: f32,
    #[serde(default = "default_true")]
    pub audio_micro_fade: bool,
    #[serde(default)]
    pub volume_curve: VolumeCurve,
    #[serde(default)]
    pub separate_mode_playback_state: bool,
    #[serde(default = "default_true")]
    pub hold_speed_enabled: bool,
    #[serde(default = "default_hold_speed_rate")]
    pub hold_speed_rate: f64,
    #[serde(default = "default_true")]
    pub smooth_zoom_pan: bool,
    #[serde(default = "default_true")]
    pub high_refresh_anim: bool,
    #[serde(default)]
    pub video_mode_state: Option<ModePlaybackState>,
    #[serde(default)]
    pub audio_mode_state: Option<ModePlaybackState>,
    #[serde(default)]
    pub audio_quality: AudioQualityProfile,
    #[serde(default = "default_true")]
    pub gapless_audio: bool,
    #[serde(default)]
    pub replaygain: ReplayGainMode,
    #[serde(default)]
    pub audio_exclusive: bool,
    #[serde(default)]
    pub bit_perfect_mode: BitPerfectMode,
    #[serde(default)]
    pub wasapi_buffer_mode: WasapiBufferMode,
    #[serde(default)]
    pub audio_upsample_mode: AudioUpsampleMode,
    #[serde(default)]
    pub audio_upsample_max_rate: AudioUpsampleMaxRate,
    #[serde(default)]
    pub sox_filter_mode: SoxFilterMode,
    #[serde(default)]
    pub audio_output_format: AudioOutputFormat,
    #[serde(default)]
    pub dsd_output_mode: DsdOutputMode,
    #[serde(default)]
    pub skip_silence_enabled: bool,
    #[serde(default = "default_skip_silence_db")]
    pub skip_silence_threshold_db: i32,
    #[serde(default = "default_skip_silence_min_ms")]
    pub skip_silence_min_ms: u32,
    #[serde(default = "default_true")]
    pub sleep_timer_finish_track: bool,
    #[serde(default = "default_true")]
    pub sleep_timer_fade_out: bool,
    #[serde(default = "default_sleep_fade_sec")]
    pub sleep_timer_fade_sec: u32,
    #[serde(default = "default_sleep_last_min")]
    pub sleep_timer_last_min: u32,
    #[serde(default = "default_audio_device")]
    pub audio_device: String,
    #[serde(default)]
    pub eq_preset: EqPreset,
    #[serde(default)]
    pub eq_custom_enabled: bool,
    #[serde(default)]
    pub custom_eq: EqProfile,
    #[serde(default)]
    pub eq_profiles: Vec<EqProfile>,
    #[serde(default)]
    pub active_eq_profile_idx: Option<usize>,
    #[serde(default)]
    pub video_brightness: i32,
    #[serde(default)]
    pub video_contrast: i32,
    #[serde(default)]
    pub video_saturation: i32,
    #[serde(default)]
    pub video_gamma: i32,
    #[serde(default)]
    pub window_corner_style: WindowCornerStyle,
    pub sub_scale: f64,
    pub sub_auto_load: bool,
    pub prevent_sleep: bool,
    #[serde(default)]
    pub single_instance: bool,
    #[serde(default = "default_true")]
    pub smtc_enabled: bool,
    #[serde(default = "default_true")]
    pub process_loopback: bool,
    #[serde(default = "default_slideshow_sec")]
    pub slideshow_interval_sec: f64,
    #[serde(default)]
    pub ui_language: UiLanguage,
    #[serde(default)]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub skipped_update_version: String,
    pub edge_dblclick_seek: bool,
    pub end_action: EndAction,
    pub startup_size: StartupSizeMode,
    pub quality_profile: QualityProfile,
    pub overlay_hide_ms: u32,
    pub control_bar_pos: ControlBarPosition,
    pub control_bar_items: Vec<ControlBarSlot>,
    #[serde(default = "ControlBarSlot::default_audio_list")]
    pub audio_control_bar_items: Vec<ControlBarSlot>,
    #[serde(default)]
    pub control_bar_layout_v2: bool,
    pub wavy_seekbar: bool,
    pub show_title_pill: bool,
    pub ui_theme: UiTheme,
    pub glass_style: GlassStyle,
    #[serde(default)]
    pub accent_color: AccentColor,
    #[serde(default = "default_custom_accent_rgb")]
    pub custom_accent_rgb: [u8; 3],
    pub dynamic_transparency: bool,
    pub empty_bg: EmptyBgStyle,
    pub playlist_sort_by: PlaylistSortBy,
    pub playlist_sort_asc: bool,
    pub thumbnail_preview: bool,
    pub audio_visualizer: bool,
    pub audio_vis_style: AudioVisStyle,
    pub osd_toast: bool,
    pub screenshot_dir: String,
    pub screenshot_format: ScreenshotFormat,
    pub vsr_enabled: bool,
    pub mouse: MouseBindings,
    pub keys: BTreeMap<Action, String>,
    pub keys_alt: BTreeMap<Action, String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        let mut keys = BTreeMap::new();
        let mut keys_alt = BTreeMap::new();
        for &action in Action::ALL {
            keys.insert(action, action.default_key().to_string());
            keys_alt.insert(action, action.default_alt_key().to_string());
        }
        Self {
            window_x: None,
            window_y: None,
            window_w: 1120,
            window_h: 630,
            window_maximized: false,
            audio_window_x: None,
            audio_window_y: None,
            audio_window_w: 516,
            audio_window_h: 188,
            audio_window_maximized: false,
            volume: 80.0,
            volume_max: 100.0,
            volume_step: 5.0,
            muted: false,
            remember_volume: true,
            always_on_top: false,
            loop_file: false,
            loop_mode: LoopMode::All,
            shuffle: false,
            seek_step_sec: 5.0,
            seek_fine_sec: 1.0,
            edge_seek_sec: 10.0,
            speed_step: 0.25,
            hr_seek: true,
            hwdec_enabled: true,
            audio_pitch_correction: true,
            loudness_norm: false,
            loudness_norm_mode: LoudnessNormMode::Off,
            loudness_target_lufs: default_loudness_target_lufs(),
            audio_limiter_enabled: false,
            audio_limiter_ceiling_db: default_audio_limiter_ceiling_db(),
            audio_micro_fade: true,
            volume_curve: VolumeCurve::Linear,
            separate_mode_playback_state: false,
            hold_speed_enabled: true,
            hold_speed_rate: default_hold_speed_rate(),
            smooth_zoom_pan: true,
            high_refresh_anim: true,
            video_mode_state: None,
            audio_mode_state: None,
            audio_quality: AudioQualityProfile::HighPrecision,
            gapless_audio: true,
            replaygain: ReplayGainMode::Off,
            audio_exclusive: false,
            bit_perfect_mode: BitPerfectMode::Off,
            wasapi_buffer_mode: WasapiBufferMode::Default,
            audio_upsample_mode: AudioUpsampleMode::Off,
            audio_upsample_max_rate: AudioUpsampleMaxRate::K192,
            sox_filter_mode: SoxFilterMode::Standard,
            audio_output_format: AudioOutputFormat::Auto,
            dsd_output_mode: DsdOutputMode::Pcm,
            skip_silence_enabled: false,
            skip_silence_threshold_db: -50,
            skip_silence_min_ms: 250,
            sleep_timer_finish_track: true,
            sleep_timer_fade_out: true,
            sleep_timer_fade_sec: 15,
            sleep_timer_last_min: 30,
            audio_device: "auto".to_string(),
            eq_preset: EqPreset::Flat,
            eq_custom_enabled: false,
            custom_eq: EqProfile::default_10band(),
            eq_profiles: Vec::new(),
            active_eq_profile_idx: None,
            video_brightness: 0,
            video_contrast: 0,
            video_saturation: 0,
            video_gamma: 0,
            window_corner_style: WindowCornerStyle::Standard,
            sub_scale: 1.0,
            sub_auto_load: true,
            prevent_sleep: true,
            single_instance: false,
            smtc_enabled: true,
            process_loopback: true,
            slideshow_interval_sec: 4.0,
            ui_language: UiLanguage::default(),
            auto_check_updates: false,
            skipped_update_version: String::new(),
            edge_dblclick_seek: true,
            end_action: EndAction::LoopAll,
            startup_size: StartupSizeMode::RememberLast,
            quality_profile: QualityProfile::HighSharp,
            overlay_hide_ms: 500, // Fast, unobtrusive hide after cursor stops
            control_bar_pos: ControlBarPosition::Bottom,
            control_bar_items: ControlBarSlot::default_video_list(),
            audio_control_bar_items: ControlBarSlot::default_audio_list(),
            control_bar_layout_v2: true,
            wavy_seekbar: false,
            show_title_pill: true,
            ui_theme: UiTheme::LiquidGlass,
            glass_style: GlassStyle::Clear,
            accent_color: AccentColor::Album,
            custom_accent_rgb: default_custom_accent_rgb(),
            dynamic_transparency: true,
            empty_bg: EmptyBgStyle::AnimatedGradient,
            playlist_sort_by: PlaylistSortBy::Name,
            playlist_sort_asc: true,
            thumbnail_preview: true,
            audio_visualizer: true,
            audio_vis_style: AudioVisStyle::Spectrum,
            osd_toast: true,
            screenshot_dir: String::new(),
            screenshot_format: ScreenshotFormat::Png,
            vsr_enabled: true,
            mouse: MouseBindings::default(),
            keys,
            keys_alt,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyChord {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub vk: u32,
}

/// Resolves an ASCII punctuation char to the virtual key (and shift flag if any)
/// on the active Windows keyboard layout (supports both JIS and US layouts).
fn layout_vk_for_char(ch: char) -> Option<(u32, bool)> {
    let raw = unsafe { VkKeyScanW(ch as u16) };
    if raw == -1 {
        return None;
    }
    let vk = (raw & 0xFF) as u32;
    let shift = ((raw >> 8) & 1) != 0;
    Some((vk, shift))
}

impl KeyChord {
    pub fn parse(s: &str) -> Option<Self> {
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        let mut main_token = None;

        let trimmed = s.trim();
        if trimmed.is_empty() {
            return None;
        }

        if trimmed == "+" {
            if let Some((vk, need_shift)) = layout_vk_for_char('+') {
                return Some(KeyChord {
                    ctrl: false,
                    shift: need_shift,
                    alt: false,
                    vk,
                });
            }
            return Some(KeyChord {
                ctrl: false,
                shift: false,
                alt: false,
                vk: 0xBB,
            });
        }

        let parts: Vec<&str> = if let Some(prefix) = trimmed.strip_suffix("++") {
            let mut v: Vec<&str> = prefix.split('+').collect();
            v.push("+");
            v
        } else {
            trimmed.split('+').collect()
        };

        for part in parts {
            let p = part.trim();
            if p.eq_ignore_ascii_case("ctrl") || p.eq_ignore_ascii_case("control") {
                ctrl = true;
            } else if p.eq_ignore_ascii_case("shift") {
                shift = true;
            } else if p.eq_ignore_ascii_case("alt") {
                alt = true;
            } else {
                main_token = Some(p);
            }
        }

        let tok = main_token?;
        let (vk, extra_shift) = token_to_vk_with_layout(tok)?;
        Some(KeyChord {
            ctrl,
            shift: shift || extra_shift,
            alt,
            vk,
        })
    }

    pub fn format(self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.alt {
            parts.push("Alt");
        }
        let key_name = vk_to_token(self.vk);
        if parts.is_empty() {
            key_name
        } else {
            format!("{}+{}", parts.join("+"), key_name)
        }
    }
}

fn token_to_vk_with_layout(tok: &str) -> Option<(u32, bool)> {
    let up = tok.to_ascii_uppercase();
    if let Some(hex) = up.strip_prefix("VK_") {
        if let Ok(v) = u32::from_str_radix(hex, 16) {
            return Some((v, false));
        }
    }
    if up.len() == 1 {
        let ch = up.as_bytes()[0];
        if ch.is_ascii_uppercase() || ch.is_ascii_digit() {
            return Some((ch as u32, false));
        }
        // Single OEM punctuation: resolve against current keyboard layout (JIS / US)
        let raw_ch = tok.chars().next()?;
        if let Some((vk, need_shift)) = layout_vk_for_char(raw_ch) {
            return Some((vk, need_shift));
        }
    }
    let vk = match up.as_str() {
        "SPACE" => 0x20,
        "ENTER" | "RETURN" => 0x0D,
        "ESC" | "ESCAPE" => 0x1B,
        "TAB" => 0x09,
        "BACKSPACE" | "BS" => 0x08,
        "DELETE" | "DEL" => 0x2E,
        "INSERT" | "INS" => 0x2D,
        "HOME" => 0x24,
        "END" => 0x23,
        "PAGEUP" | "PGUP" => 0x21,
        "PAGEDOWN" | "PGDN" => 0x22,
        "LEFT" => 0x25,
        "UP" => 0x26,
        "RIGHT" => 0x27,
        "DOWN" => 0x28,
        "F1" => 0x70,
        "F2" => 0x71,
        "F3" => 0x72,
        "F4" => 0x73,
        "F5" => 0x74,
        "F6" => 0x75,
        "F7" => 0x76,
        "F8" => 0x77,
        "F9" => 0x78,
        "F10" => 0x79,
        "F11" => 0x7A,
        "F12" => 0x7B,
        "NUM0" => 0x60,
        "NUM1" => 0x61,
        "NUM2" => 0x62,
        "NUM3" => 0x63,
        "NUM4" => 0x64,
        "NUM5" => 0x65,
        "NUM6" => 0x66,
        "NUM7" => 0x67,
        "NUM8" => 0x68,
        "NUM9" => 0x69,
        "NUM+" | "ADD" => 0x6B,
        "NUM-" | "SUBTRACT" => 0x6D,
        "NUM*" | "MULTIPLY" => 0x6A,
        "NUM/" | "DIVIDE" => 0x6F,
        "[" => 0xDB,
        "]" => 0xDD,
        ";" => 0xBA,
        "'" => 0xDE,
        "," => 0xBC,
        "." => 0xBE,
        "/" => 0xBF,
        "\\" => 0xDC,
        "-" => 0xBD,
        "+" | "=" => 0xBB,
        "`" => 0xC0,
        _ => return None,
    };
    Some((vk, false))
}

pub fn vk_to_token(vk: u32) -> String {
    if (0x30..=0x39).contains(&vk) || (0x41..=0x5A).contains(&vk) {
        return (vk as u8 as char).to_string();
    }
    if (0x60..=0x69).contains(&vk) {
        return format!("Num{}", vk - 0x60);
    }
    match vk {
        0x20 => "Space".into(),
        0x0D => "Enter".into(),
        0x1B => "Esc".into(),
        0x09 => "Tab".into(),
        0x08 => "Backspace".into(),
        0x2E => "Delete".into(),
        0x2D => "Insert".into(),
        0x24 => "Home".into(),
        0x23 => "End".into(),
        0x21 => "PageUp".into(),
        0x22 => "PageDown".into(),
        0x25 => "Left".into(),
        0x26 => "Up".into(),
        0x27 => "Right".into(),
        0x28 => "Down".into(),
        0x70..=0x7B => format!("F{}", vk - 0x6F),
        0x6B => "Num+".into(),
        0x6D => "Num-".into(),
        0x6A => "Num*".into(),
        0x6F => "Num/".into(),
        0xBC => ",".into(),
        0xBE => ".".into(),
        0xBF => "/".into(),
        0xBD => "-".into(),
        _ => {
            // Check current layout unshifted character for OEM keys (works cleanly on JIS & US)
            for candidate in ['[', ']', ';', ':', '@', '^', '\\', '+', '=', '\'', '`'] {
                if let Some((cvk, false)) = layout_vk_for_char(candidate) {
                    if cvk == vk {
                        return candidate.to_string();
                    }
                }
            }
            format!("VK_{:02X}", vk)
        }
    }
}

pub fn is_modifier_vk(vk: u32) -> bool {
    matches!(
        vk,
        0x10 | 0x11 | 0x12 | 0xA0 | 0xA1 | 0xA2 | 0xA3 | 0xA4 | 0xA5 | 0x5B | 0x5C | 0xE5
    )
}

impl AppConfig {
    pub fn ensure_all_keys(&mut self) {
        for &action in Action::ALL {
            self.keys
                .entry(action)
                .or_insert_with(|| action.default_key().to_string());
            self.keys_alt.entry(action).or_default();
        }
        self.volume_max = self.volume_max.clamp(100.0, 200.0);
        self.volume = self.volume.clamp(0.0, self.volume_max);
        self.volume_step = self.volume_step.clamp(1.0, 25.0);
        self.seek_step_sec = self.seek_step_sec.clamp(1.0, 60.0);
        self.seek_fine_sec = self.seek_fine_sec.clamp(0.25, 15.0);
        self.edge_seek_sec = self.edge_seek_sec.clamp(1.0, 120.0);
        self.speed_step = self.speed_step.clamp(0.05, 0.50);
        self.sub_scale = self.sub_scale.clamp(0.50, 2.00);
        self.slideshow_interval_sec = self.slideshow_interval_sec.clamp(1.0, 60.0);
        self.video_brightness = self.video_brightness.clamp(-100, 100);
        self.video_contrast = self.video_contrast.clamp(-100, 100);
        self.video_saturation = self.video_saturation.clamp(-100, 100);
        self.video_gamma = self.video_gamma.clamp(-100, 100);
        if self.audio_device.trim().is_empty() {
            self.audio_device = "auto".to_string();
        }
        if self.audio_window_w < 420 {
            self.audio_window_w = 516;
        }
        if self.audio_window_h < 160 {
            self.audio_window_h = 188;
        }
        // Migrate v1 flat control_bar_items once into centered 3-zone v2 layout (preserving explicit hidden items)
        if !self.control_bar_layout_v2 {
            let mut hidden_items = std::collections::HashSet::new();
            for s in &self.control_bar_items {
                if !s.visible {
                    hidden_items.insert(s.item);
                }
            }
            let mut v = ControlBarSlot::default_video_list();
            for s in &mut v {
                if hidden_items.contains(&s.item) {
                    s.visible = false;
                }
            }
            self.control_bar_items = v;
            self.audio_control_bar_items = ControlBarSlot::default_audio_list();
            self.control_bar_layout_v2 = true;
        }
        fn sanitize_bar(list: &mut Vec<ControlBarSlot>, defaults: Vec<ControlBarSlot>) {
            let mut sanitized: Vec<ControlBarSlot> = Vec::with_capacity(ControlBarItem::ALL.len());
            for slot in list.drain(..) {
                if !sanitized.iter().any(|s| s.item == slot.item) {
                    sanitized.push(slot);
                }
            }
            for def in defaults {
                if !sanitized.iter().any(|s| s.item == def.item) {
                    sanitized.push(def);
                }
            }
            *list = sanitized;
        }
        sanitize_bar(&mut self.control_bar_items, ControlBarSlot::default_video_list());
        sanitize_bar(&mut self.audio_control_bar_items, ControlBarSlot::default_audio_list());
        // Keep loop_mode, end_action, and legacy loop_file strictly synchronized
        if self.loop_mode == LoopMode::One {
            self.end_action = EndAction::LoopOne;
            self.loop_file = true;
        } else if self.end_action == EndAction::LoopOne || self.loop_file {
            self.loop_mode = LoopMode::One;
            self.end_action = EndAction::LoopOne;
            self.loop_file = true;
        } else if self.loop_mode == LoopMode::All {
            self.end_action = EndAction::LoopAll;
            self.loop_file = false;
        } else if self.end_action == EndAction::LoopAll && self.loop_mode != LoopMode::Off {
            self.loop_mode = LoopMode::All;
            self.loop_file = false;
        } else {
            self.loop_mode = LoopMode::Off;
            if self.end_action == EndAction::LoopAll {
                self.end_action = EndAction::Stop;
            }
            self.loop_file = false;
        }
        if self.window_w < 360 {
            self.window_w = 1120;
        }
        if self.window_h < 220 {
            self.window_h = 630;
        }
        self.custom_eq.sanitize();
        self.loudness_target_lufs = self.loudness_target_lufs.clamp(-30, -6);
        if !self.audio_limiter_ceiling_db.is_finite() {
            self.audio_limiter_ceiling_db = -1.0;
        }
        self.audio_limiter_ceiling_db = self.audio_limiter_ceiling_db.clamp(-12.0, -0.1);
        if self.loudness_norm_mode != LoudnessNormMode::Off {
            self.loudness_norm = true;
        }
        if let Some(st) = self.video_mode_state.take() {
            self.video_mode_state = Some(st.sanitized(self.volume_max));
        }
        if let Some(st) = self.audio_mode_state.take() {
            self.audio_mode_state = Some(st.sanitized(self.volume_max));
        }
        self.skip_silence_threshold_db = self.skip_silence_threshold_db.clamp(-70, -25);
        self.skip_silence_min_ms = self.skip_silence_min_ms.clamp(100, 2000);
        self.sleep_timer_fade_sec = self.sleep_timer_fade_sec.clamp(5, 120);
        self.sleep_timer_last_min = self.sleep_timer_last_min.clamp(1, 480);
        if self.eq_profiles.len() > EQ_MAX_PROFILES {
            self.eq_profiles.truncate(EQ_MAX_PROFILES);
        }
        for p in &mut self.eq_profiles {
            p.sanitize();
        }
        if let Some(idx) = self.active_eq_profile_idx {
            if idx >= self.eq_profiles.len() {
                self.active_eq_profile_idx = None;
            }
        }
    }

    pub fn set_loudness_norm_mode(&mut self, mode: LoudnessNormMode) {
        self.loudness_norm_mode = mode;
        self.loudness_norm = mode.is_active();
    }

    pub fn effective_loudness_norm_mode(&self) -> LoudnessNormMode {
        if self.loudness_norm_mode != LoudnessNormMode::Off {
            self.loudness_norm_mode
        } else if self.loudness_norm {
            LoudnessNormMode::Dynamic
        } else {
            LoudnessNormMode::Off
        }
    }

    pub fn limiter_linear_limit(&self) -> f64 {
        let db = if self.audio_limiter_ceiling_db.is_finite() {
            self.audio_limiter_ceiling_db.clamp(-12.0, -0.1) as f64
        } else {
            -1.0
        };
        10.0_f64.powf(db / 20.0).clamp(0.0625, 0.999)
    }

    pub fn resolved_accent_rgb(&self, album_rgb: Option<(f32, f32, f32)>) -> (f32, f32, f32) {
        match self.accent_color {
            AccentColor::Album => album_rgb.unwrap_or_else(|| AccentColor::Blue.base_rgb()),
            AccentColor::Custom => (
                self.custom_accent_rgb[0] as f32 / 255.0,
                self.custom_accent_rgb[1] as f32 / 255.0,
                self.custom_accent_rgb[2] as f32 / 255.0,
            ),
            other => other.base_rgb(),
        }
    }

    pub fn active_eq_lavfi_graph(&self) -> Option<String> {
        if self.eq_custom_enabled {
            self.custom_eq.to_lavfi_graph()
        } else {
            self.eq_preset.lavfi_graph().map(str::to_string)
        }
    }

    pub fn active_eq_display_name(&self) -> String {
        if self.eq_custom_enabled {
            if let Some(idx) = self.active_eq_profile_idx {
                if let Some(p) = self.eq_profiles.get(idx) {
                    return p.name.clone();
                }
            }
            if !self.custom_eq.name.trim().is_empty() && self.custom_eq.name != "Custom" {
                return self.custom_eq.name.clone();
            }
            return if self.ui_language == UiLanguage::English {
                "Custom".into()
            } else {
                "カスタム".into()
            };
        }
        self.eq_preset.label(self.ui_language).to_string()
    }

    pub fn add_or_replace_eq_profile(&mut self, mut prof: EqProfile) -> usize {
        prof.sanitize();
        if let Some(existing) = self
            .eq_profiles
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(&prof.name))
        {
            self.eq_profiles[existing] = prof;
            return existing;
        }
        if self.eq_profiles.len() >= EQ_MAX_PROFILES {
            self.eq_profiles.remove(0);
        }
        self.eq_profiles.push(prof);
        self.eq_profiles.len() - 1
    }

    pub fn video_color_value(&self, param: VideoColorParam) -> i32 {
        match param {
            VideoColorParam::Brightness => self.video_brightness,
            VideoColorParam::Contrast => self.video_contrast,
            VideoColorParam::Saturation => self.video_saturation,
            VideoColorParam::Gamma => self.video_gamma,
        }
    }

    pub fn set_video_color_value(&mut self, param: VideoColorParam, val: i32) -> i32 {
        let clamped = val.clamp(-100, 100);
        match param {
            VideoColorParam::Brightness => self.video_brightness = clamped,
            VideoColorParam::Contrast => self.video_contrast = clamped,
            VideoColorParam::Saturation => self.video_saturation = clamped,
            VideoColorParam::Gamma => self.video_gamma = clamped,
        }
        clamped
    }

    pub fn has_custom_video_color(&self) -> bool {
        self.video_brightness != 0
            || self.video_contrast != 0
            || self.video_saturation != 0
            || self.video_gamma != 0
    }

    pub fn reset_video_color(&mut self) {
        self.video_brightness = 0;
        self.video_contrast = 0;
        self.video_saturation = 0;
        self.video_gamma = 0;
    }

    pub fn key_for(&self, action: Action, slot: u8) -> &str {
        if slot == 0 {
            self.keys.get(&action).map(|s| s.as_str()).unwrap_or("")
        } else {
            self.keys_alt.get(&action).map(|s| s.as_str()).unwrap_or("")
        }
    }

    pub fn set_key_for(&mut self, action: Action, slot: u8, val: String) {
        if slot == 0 {
            self.keys.insert(action, val);
        } else {
            self.keys_alt.insert(action, val);
        }
    }

    pub fn match_key(&self, ctrl: bool, shift: bool, alt: bool, vk: u32) -> Option<Action> {
        for map in [&self.keys, &self.keys_alt] {
            for (&action, spec) in map {
                if let Some(chord) = KeyChord::parse(spec) {
                    if chord.ctrl == ctrl
                        && chord.shift == shift
                        && chord.alt == alt
                        && chord.vk == vk
                    {
                        return Some(action);
                    }
                }
            }
        }
        // Numpad +/- fallback to ZoomIn / ZoomOut if not explicitly bound
        if !ctrl && !shift && !alt {
            if vk == 0x6B {
                return Some(Action::ZoomIn);
            }
            if vk == 0x6D {
                return Some(Action::ZoomOut);
            }
        }
        if alt && !ctrl && !shift && vk == 0x0D {
            return Some(Action::Fullscreen);
        }
        if !ctrl && !shift && !alt && vk == 0x7A {
            return Some(Action::Fullscreen);
        }
        None
    }

    pub fn reset_keybinds(&mut self) {
        self.keys.clear();
        self.keys_alt.clear();
        for &action in Action::ALL {
            self.keys.insert(action, action.default_key().to_string());
            self.keys_alt.insert(action, action.default_alt_key().to_string());
        }
        self.mouse = MouseBindings::default();
    }

    pub fn reset_all(&mut self) {
        let win = (
            self.window_x,
            self.window_y,
            self.window_w,
            self.window_h,
            self.window_maximized,
            self.audio_window_x,
            self.audio_window_y,
            self.audio_window_w,
            self.audio_window_h,
            self.audio_window_maximized,
        );
        *self = AppConfig::default();
        self.window_x = win.0;
        self.window_y = win.1;
        self.window_w = win.2;
        self.window_h = win.3;
        self.window_maximized = win.4;
        self.audio_window_x = win.5;
        self.audio_window_y = win.6;
        self.audio_window_w = win.7;
        self.audio_window_h = win.8;
        self.audio_window_maximized = win.9;
        self.ensure_all_keys();
    }

    pub fn resolved_screenshot_dir(&self) -> PathBuf {
        if !self.screenshot_dir.trim().is_empty() {
            return PathBuf::from(self.screenshot_dir.trim());
        }
        if let Ok(profile) = std::env::var("USERPROFILE") {
            return PathBuf::from(profile)
                .join("Pictures")
                .join("SimplePlayer");
        }
        exe_dir().join("Screenshots")
    }

    pub fn load_from_path(path: &Path) -> Self {
        let size_ok = fs::metadata(path)
            .map(|m| m.is_file() && m.len() > 0 && m.len() <= MAX_CONFIG_BYTES)
            .unwrap_or(false);
        if size_ok {
            if let Ok(text) = fs::read_to_string(path) {
                let clean = text.trim_start_matches('\u{FEFF}');
                if let Ok(mut cfg) = serde_json::from_str::<AppConfig>(clean) {
                    if !clean.contains("\"loudness_norm_mode\"") && cfg.loudness_norm {
                        cfg.loudness_norm_mode = LoudnessNormMode::Dynamic;
                    }
                    cfg.ensure_all_keys();
                    return cfg;
                }
            }
        }
        let mut cfg = AppConfig::default();
        cfg.ensure_all_keys();
        cfg
    }

    pub fn load() -> (Self, PathBuf, bool) {
        let (path, portable) = config_path();
        (Self::load_from_path(&path), path, portable)
    }

    pub fn save(&self, path: &Path) {
        let _ = self.export_to_path(path);
    }

    pub fn export_to_path(&self, path: &Path) -> Result<(), String> {
        let Some(parent) = path.parent() else {
            return Err("invalid destination path".into());
        };
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("config.json");
        let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!("{}.tmp.{}.{}", file_name, std::process::id(), seq));

        let write_res = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .and_then(|mut f| {
                f.write_all(json.as_bytes())?;
                f.sync_all()
            });
        if let Err(e) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(e.to_string());
        }

        let src_w: Vec<u16> = tmp_path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let dst_w: Vec<u16> = path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let moved = unsafe {
            MoveFileExW(
                PCWSTR(src_w.as_ptr()),
                PCWSTR(dst_w.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if let Err(e) = moved {
            let _ = fs::remove_file(&tmp_path);
            return Err(e.to_string());
        }
        Ok(())
    }

    pub fn import_from_path(path: &Path) -> Result<Self, String> {
        let meta = fs::metadata(path).map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_CONFIG_BYTES {
            return Err("invalid or oversized config file".into());
        }
        let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
        let clean = text.trim_start_matches('\u{FEFF}');
        let mut cfg: AppConfig = serde_json::from_str(clean).map_err(|e| e.to_string())?;
        if !clean.contains("\"loudness_norm_mode\"") && cfg.loudness_norm {
            cfg.loudness_norm_mode = LoudnessNormMode::Dynamic;
        }
        cfg.ensure_all_keys();
        Ok(cfg)
    }
}

fn default_true() -> bool {
    true
}

fn default_audio_device() -> String {
    "auto".to_string()
}

fn default_loudness_target_lufs() -> i32 {
    -14
}

fn default_audio_limiter_ceiling_db() -> f32 {
    -1.0
}

fn default_hold_speed_rate() -> f64 {
    2.0
}

fn default_custom_accent_rgb() -> [u8; 3] {
    [66, 158, 255]
}

fn default_skip_silence_db() -> i32 {
    -50
}

fn default_skip_silence_min_ms() -> u32 {
    250
}

fn default_sleep_fade_sec() -> u32 {
    15
}

fn default_sleep_last_min() -> u32 {
    30
}

fn default_slideshow_sec() -> f64 {
    4.0
}

pub fn exe_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("simpleplayer.exe"))
}

pub fn exe_dir() -> PathBuf {
    exe_path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_path() -> (PathBuf, bool) {
    let dir = exe_dir();
    let dir_lower = dir.to_string_lossy().to_ascii_lowercase();
    let in_install_dir = dir_lower.contains("\\program files\\")
        || dir_lower.contains("\\program files (x86)\\")
        || dir_lower.contains("\\appdata\\local\\programs\\");

    // Portable mode only when an explicit `portable` marker or an existing local `config.json`
    // is present beside the executable (never writes probe files into Downloads/Desktop/OneDrive).
    if dir.join("portable").exists() || (!in_install_dir && dir.join("config.json").is_file()) {
        return (dir.join("config.json"), true);
    }

    let appdata = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| dir.clone());
    (appdata.join("SimplePlayer").join("config.json"), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keychord_roundtrip() {
        for &action in Action::ALL {
            for def in [action.default_key(), action.default_alt_key()] {
                if def.is_empty() {
                    continue;
                }
                let parsed = KeyChord::parse(def).expect("default key must parse");
                let formatted = parsed.format();
                let reparsed = KeyChord::parse(&formatted).expect("formatted key must parse");
                assert_eq!(parsed, reparsed, "action {:?} ({})", action, def);
            }
        }
        // Verify VK_XX roundtrip
        let custom = KeyChord {
            ctrl: true,
            shift: false,
            alt: false,
            vk: 0xE2, // VK_OEM_102
        };
        let s = custom.format();
        assert_eq!(KeyChord::parse(&s), Some(custom));
    }

    #[test]
    fn config_key_matching() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.match_key(false, false, false, 0x20), Some(Action::PlayPause));
        assert_eq!(cfg.match_key(true, false, false, 0xBC), Some(Action::OpenSettings));
        assert_eq!(cfg.match_key(false, true, false, 0x27), Some(Action::SeekForwardFine));
        assert_eq!(cfg.match_key(false, false, true, 0x0D), Some(Action::Fullscreen));
    }

    #[test]
    fn action_groups_cover_all_exactly_once() {
        let mut seen = BTreeMap::new();
        for &(_cat, actions) in Action::GROUPS {
            for &a in actions {
                *seen.entry(a).or_insert(0usize) += 1;
            }
        }
        for &a in Action::ALL {
            assert_eq!(seen.get(&a).copied(), Some(1), "Action {:?} must appear exactly once in GROUPS", a);
        }
        assert_eq!(seen.len(), Action::ALL.len());
    }

    #[test]
    fn config_serde_backwards_compat_and_defaults() {
        let legacy = r#"{"volume":65.0,"ui_theme":"LiquidGlass"}"#;
        let mut cfg: AppConfig = serde_json::from_str(legacy).expect("legacy json must parse");
        cfg.ensure_all_keys();
        assert_eq!(cfg.volume, 65.0);
        assert_eq!(cfg.empty_bg, EmptyBgStyle::AnimatedGradient);
        assert_eq!(cfg.mouse.middle_click, MiddleClickAction::Mute);
        assert_eq!(cfg.speed_step, 0.25);
        assert!(cfg.hwdec_enabled);
        assert!(cfg.audio_pitch_correction);
        assert!(cfg.hr_seek);
        assert_eq!(cfg.sub_scale, 1.0);
        assert!(cfg.sub_auto_load);
        assert!(cfg.show_title_pill);
        assert!(cfg.remember_volume);
        assert!(cfg.prevent_sleep);

        let with_bom = "\u{FEFF}{\"empty_bg\":\"SolidDark\",\"volume\":42.0}";
        let parsed_bom: AppConfig =
            serde_json::from_str(with_bom.trim_start_matches('\u{FEFF}')).expect("BOM-stripped json");
        assert_eq!(parsed_bom.empty_bg, EmptyBgStyle::SolidDark);
        assert_eq!(parsed_bom.volume, 42.0);

        let legacy_loop = r#"{"end_action":"Loop"}"#;
        let mut loop_cfg: AppConfig = serde_json::from_str(legacy_loop).expect("legacy Loop alias");
        loop_cfg.ensure_all_keys();
        assert_eq!(loop_cfg.end_action, EndAction::LoopOne);
        assert_eq!(loop_cfg.loop_mode, LoopMode::One);
        assert!(loop_cfg.loop_file);

        assert_eq!(LoopMode::Off.next(), LoopMode::All);
        assert_eq!(LoopMode::All.next(), LoopMode::One);
        assert_eq!(LoopMode::One.next(), LoopMode::Off);
        assert_eq!(loop_cfg.control_bar_pos, ControlBarPosition::Bottom);
        assert!(loop_cfg.edge_dblclick_seek);
        assert_eq!(loop_cfg.playlist_sort_by, PlaylistSortBy::Name);
        assert!(loop_cfg.playlist_sort_asc);
        assert_eq!(loop_cfg.edge_seek_sec, 10.0);
        assert_eq!(loop_cfg.audio_vis_style, AudioVisStyle::Spectrum);
        assert_eq!(loop_cfg.glass_style, GlassStyle::Clear);
        assert_eq!(loop_cfg.accent_color, AccentColor::Album);
        assert_eq!(loop_cfg.quality_profile, QualityProfile::HighSharp);
        assert_eq!(loop_cfg.overlay_hide_ms, 500);
        assert_eq!(loop_cfg.volume_max, 100.0);
        assert_eq!(loop_cfg.mouse.wheel, WheelAction::Zoom);
        assert!(loop_cfg.dynamic_transparency);
        assert!(!loop_cfg.wavy_seekbar);
        assert_eq!(loop_cfg.control_bar_items.len(), ControlBarItem::ALL.len());
        assert_eq!(loop_cfg.key_for(Action::PlayPause, 1), "K");
        assert_eq!(loop_cfg.key_for(Action::LongSeekBack, 1), "J");
        assert_eq!(loop_cfg.key_for(Action::LongSeekForward, 1), "L");
        assert_eq!(loop_cfg.key_for(Action::SpeedDown, 1), "S");
        assert_eq!(loop_cfg.key_for(Action::SpeedUp, 1), "D");
        assert_eq!(loop_cfg.key_for(Action::SpeedReset, 1), "R");
    }

    #[test]
    fn dual_keybinds_and_control_bar_sanitization() {
        let mut cfg = AppConfig::default();
        cfg.set_key_for(Action::PlayPause, 1, "K".to_string());
        assert_eq!(cfg.key_for(Action::PlayPause, 0), "Space");
        assert_eq!(cfg.key_for(Action::PlayPause, 1), "K");
        assert_eq!(cfg.match_key(false, false, false, 0x20), Some(Action::PlayPause));
        assert_eq!(cfg.match_key(false, false, false, b'K' as u32), Some(Action::PlayPause));
        assert_eq!(cfg.match_key(false, false, true, 0x27), Some(Action::LongSeekForward));

        // Dedupe & append missing slots
        cfg.control_bar_items = vec![
            ControlBarSlot { item: ControlBarItem::Fullscreen, visible: false, zone: ControlBarZone::Left },
            ControlBarSlot { item: ControlBarItem::Fullscreen, visible: true, zone: ControlBarZone::Right },
        ];
        cfg.ensure_all_keys();
        assert_eq!(cfg.control_bar_items.len(), ControlBarItem::ALL.len());
        assert_eq!(cfg.control_bar_items[0].item, ControlBarItem::Fullscreen);
        assert!(!cfg.control_bar_items[0].visible);
        assert_eq!(cfg.control_bar_items[0].zone, ControlBarZone::Left);
        assert_eq!(cfg.audio_control_bar_items.len(), ControlBarItem::ALL.len());
    }

    #[test]
    fn atomic_save_and_oversized_load_guard() {
        let dir = std::env::temp_dir().join(format!("sp_cfg_atomic_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");

        let mut cfg = AppConfig::default();
        cfg.volume = 63.0;
        cfg.overlay_hide_ms = 900;
        cfg.save(&cfg_path);

        let loaded = AppConfig::load_from_path(&cfg_path);
        assert_eq!(loaded.volume, 63.0);
        assert_eq!(loaded.overlay_hide_ms, 900);

        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {:?}", leftovers);

        let big = vec![b' '; (MAX_CONFIG_BYTES as usize) + 64];
        fs::write(&cfg_path, big).unwrap();
        let fallback = AppConfig::load_from_path(&cfg_path);
        assert_eq!(fallback.overlay_hide_ms, AppConfig::default().overlay_hide_ms);

        // Export & import roundtrip with new feature settings
        let exp_path = dir.join("exported.json");
        let mut custom = AppConfig::default();
        custom.ui_language = UiLanguage::English;
        custom.single_instance = true;
        custom.smtc_enabled = false;
        custom.process_loopback = false;
        custom.loudness_norm = true;
        custom.slideshow_interval_sec = 10.0;
        custom.export_to_path(&exp_path).expect("export ok");

        let imported = AppConfig::import_from_path(&exp_path).expect("import ok");
        assert_eq!(imported.ui_language, UiLanguage::English);
        assert!(imported.single_instance);
        assert!(!imported.smtc_enabled);
        assert!(!imported.process_loopback);
        assert!(imported.loudness_norm);
        assert_eq!(imported.slideshow_interval_sec, 10.0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ui_language_auto_detect_defaults_to_english_except_japanese() {
        assert_eq!(UiLanguage::from_win32_lang_id(0x0411), UiLanguage::Japanese); // ja-JP
        assert_eq!(UiLanguage::from_win32_lang_id(0x0011), UiLanguage::Japanese); // primary ja
        assert_eq!(UiLanguage::from_win32_lang_id(0x0409), UiLanguage::English);  // en-US
        assert_eq!(UiLanguage::from_win32_lang_id(0x0809), UiLanguage::English);  // en-GB
        assert_eq!(UiLanguage::from_win32_lang_id(0x0412), UiLanguage::English);  // ko-KR
        assert_eq!(UiLanguage::from_win32_lang_id(0x0804), UiLanguage::English);  // zh-CN
        assert_eq!(UiLanguage::from_win32_lang_id(0x0407), UiLanguage::English);  // de-DE
        assert_eq!(UiLanguage::from_win32_lang_id(0x0000), UiLanguage::English);  // neutral
    }

    #[test]
    fn audio_quality_eq_video_color_and_window_corners_roundtrip() {
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.window_corner_style, WindowCornerStyle::Standard);
        assert_eq!(cfg.audio_quality, AudioQualityProfile::HighPrecision);
        assert!(cfg.gapless_audio);
        assert_eq!(cfg.replaygain, ReplayGainMode::Off);
        assert!(!cfg.audio_exclusive);
        assert_eq!(cfg.audio_device, "auto");
        assert_eq!(cfg.eq_preset, EqPreset::Flat);
        assert!(!cfg.has_custom_video_color());
        assert!(EqPreset::Flat.lavfi_graph().is_none());
        assert!(EqPreset::BassBoost.lavfi_graph().is_some());

        cfg.window_corner_style = WindowCornerStyle::MatchUi;
        cfg.replaygain = ReplayGainMode::Album;
        cfg.audio_exclusive = true;
        cfg.audio_device = "wasapi/{test-guid}".into();
        cfg.eq_preset = EqPreset::Vocal;
        cfg.video_brightness = 250; // clamped on ensure_all_keys
        cfg.video_contrast = -150;
        cfg.video_saturation = 15;
        cfg.video_gamma = -10;
        let json = serde_json::to_string(&cfg).unwrap();
        let mut parsed: AppConfig = serde_json::from_str(&json).unwrap();
        parsed.ensure_all_keys();
        assert_eq!(parsed.window_corner_style, WindowCornerStyle::MatchUi);
        assert_eq!(parsed.replaygain, ReplayGainMode::Album);
        assert!(parsed.audio_exclusive);
        assert_eq!(parsed.audio_device, "wasapi/{test-guid}");
        assert_eq!(parsed.eq_preset, EqPreset::Vocal);
        assert_eq!(parsed.video_brightness, 100);
        assert_eq!(parsed.video_contrast, -100);
        assert_eq!(parsed.video_saturation, 15);
        assert_eq!(parsed.video_gamma, -10);
        assert!(parsed.has_custom_video_color());
        parsed.reset_video_color();
        assert!(!parsed.has_custom_video_color());
    }

    #[test]
    fn phase1_audio_upsample_integer_and_config_roundtrip() {
        // Off returns 0
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::Off, AudioUpsampleMaxRate::K384, Some(44_100)), 0);

        // Integer multiple strictly respects 44.1 kHz vs 48 kHz family and never downsamples
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::IntegerMultiple, AudioUpsampleMaxRate::K96, Some(44_100)), 88_200);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::IntegerMultiple, AudioUpsampleMaxRate::K192, Some(44_100)), 176_400);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::IntegerMultiple, AudioUpsampleMaxRate::K384, Some(44_100)), 352_800);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::IntegerMultiple, AudioUpsampleMaxRate::K768, Some(44_100)), 705_600);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::IntegerMultiple, AudioUpsampleMaxRate::K192, Some(88_200)), 176_400);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::IntegerMultiple, AudioUpsampleMaxRate::K192, Some(176_400)), 0);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::IntegerMultiple, AudioUpsampleMaxRate::K192, Some(352_800)), 0);

        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::IntegerMultiple, AudioUpsampleMaxRate::K96, Some(48_000)), 96_000);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::IntegerMultiple, AudioUpsampleMaxRate::K192, Some(48_000)), 192_000);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::IntegerMultiple, AudioUpsampleMaxRate::K384, Some(48_000)), 384_000);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::IntegerMultiple, AudioUpsampleMaxRate::K768, Some(48_000)), 768_000);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::IntegerMultiple, AudioUpsampleMaxRate::K192, Some(192_000)), 0);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::IntegerMultiple, AudioUpsampleMaxRate::K192, None), 0);
        // Non-standard rates without a strict integer multiple on standard DAC grids remain native (0)
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::IntegerMultiple, AudioUpsampleMaxRate::K96, Some(64_000)), 0);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::IntegerMultiple, AudioUpsampleMaxRate::K192, Some(50_000)), 0);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::IntegerMultiple, AudioUpsampleMaxRate::K192, Some(32_000)), 192_000);

        // Fixed target never downsamples higher-rate sources and waits for known source rate
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::Fixed96k, AudioUpsampleMaxRate::K192, None), 0);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::Fixed96k, AudioUpsampleMaxRate::K192, Some(44_100)), 96_000);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::Fixed96k, AudioUpsampleMaxRate::K192, Some(96_000)), 0);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::Fixed96k, AudioUpsampleMaxRate::K192, Some(192_000)), 0);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::Fixed192k, AudioUpsampleMaxRate::K192, Some(48_000)), 192_000);
        assert_eq!(compute_upsample_target_hz(AudioUpsampleMode::Fixed384k, AudioUpsampleMaxRate::K192, Some(48_000)), 384_000);

        // SoX swresample options must strictly use comma separation (never colon)
        for m in [SoxFilterMode::Standard, SoxFilterMode::Chebyshev, SoxFilterMode::Ultra33] {
            let opt = m.swresample_opt();
            assert!(opt.contains("resampler=soxr,"));
            assert!(!opt.contains(':'));
        }
        assert_eq!(build_sox_swresample_opt(AudioQualityProfile::Standard, SoxFilterMode::Standard, false), "");
        assert_eq!(build_sox_swresample_opt(AudioQualityProfile::Standard, SoxFilterMode::Chebyshev, true), "resampler=soxr,precision=28,cheby=1");

        // Config roundtrip & backward compat defaults
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.bit_perfect_mode, BitPerfectMode::Off);
        assert_eq!(cfg.wasapi_buffer_mode, WasapiBufferMode::Default);
        assert_eq!(cfg.audio_upsample_mode, AudioUpsampleMode::Off);
        assert_eq!(cfg.audio_upsample_max_rate, AudioUpsampleMaxRate::K192);
        assert_eq!(cfg.sox_filter_mode, SoxFilterMode::Standard);
        assert_eq!(cfg.audio_output_format, AudioOutputFormat::Auto);
        assert_eq!(cfg.dsd_output_mode, DsdOutputMode::Pcm);

        cfg.bit_perfect_mode = BitPerfectMode::Strict;
        cfg.wasapi_buffer_mode = WasapiBufferMode::Safe50ms;
        cfg.audio_upsample_mode = AudioUpsampleMode::IntegerMultiple;
        cfg.audio_upsample_max_rate = AudioUpsampleMaxRate::K384;
        cfg.sox_filter_mode = SoxFilterMode::Ultra33;
        cfg.audio_output_format = AudioOutputFormat::Int32;
        cfg.dsd_output_mode = DsdOutputMode::Dop;
        let json = serde_json::to_string(&cfg).unwrap();
        let parsed: AppConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.bit_perfect_mode, BitPerfectMode::Strict);
        assert_eq!(parsed.wasapi_buffer_mode, WasapiBufferMode::Safe50ms);
        assert_eq!(parsed.audio_upsample_mode, AudioUpsampleMode::IntegerMultiple);
        assert_eq!(parsed.audio_upsample_max_rate, AudioUpsampleMaxRate::K384);
        assert_eq!(parsed.sox_filter_mode, SoxFilterMode::Ultra33);
        assert_eq!(parsed.audio_output_format, AudioOutputFormat::Int32);
        assert_eq!(parsed.dsd_output_mode, DsdOutputMode::Dop);
    }

    #[test]
    fn v041_loudness_limiter_custom_accent_and_mode_separation() {
        let legacy_json = r#"{"loudness_norm": true}"#;
        let mut legacy: AppConfig = serde_json::from_str(legacy_json).unwrap();
        if !legacy_json.contains("\"loudness_norm_mode\"") && legacy.loudness_norm {
            legacy.loudness_norm_mode = LoudnessNormMode::Dynamic;
        }
        legacy.ensure_all_keys();
        assert_eq!(legacy.effective_loudness_norm_mode(), LoudnessNormMode::Dynamic);

        let mut cfg = AppConfig::default();
        cfg.set_loudness_norm_mode(LoudnessNormMode::TrackLufs);
        cfg.loudness_target_lufs = -16;
        cfg.audio_limiter_enabled = true;
        cfg.audio_limiter_ceiling_db = -3.0;
        cfg.accent_color = AccentColor::Custom;
        cfg.custom_accent_rgb = [255, 80, 140];
        cfg.separate_mode_playback_state = true;
        cfg.audio_mode_state = Some(ModePlaybackState {
            volume: 62.0,
            muted: false,
            shuffle: true,
            loop_mode: LoopMode::One,
            end_action: EndAction::LoopOne,
            playback_speed: 1.0,
        });
        cfg.video_mode_state = Some(ModePlaybackState {
            volume: 90.0,
            muted: false,
            shuffle: false,
            loop_mode: LoopMode::Off,
            end_action: EndAction::Stop,
            playback_speed: 1.5,
        });
        let s = serde_json::to_string(&cfg).unwrap();
        let mut parsed: AppConfig = serde_json::from_str(&s).unwrap();
        parsed.ensure_all_keys();
        assert_eq!(parsed.loudness_norm_mode, LoudnessNormMode::TrackLufs);
        assert!(parsed.loudness_norm);
        assert_eq!(parsed.loudness_target_lufs, -16);
        assert!(parsed.audio_limiter_enabled);
        assert!((parsed.limiter_linear_limit() - 0.707945).abs() < 0.002);
        let (r, g, b) = parsed.resolved_accent_rgb(None);
        assert!((r - 1.0).abs() < 0.01 && (g - 80.0 / 255.0).abs() < 0.01 && (b - 140.0 / 255.0).abs() < 0.01);
        let (h, sat, val) = rgb_to_hsv(r, g, b);
        let (r2, g2, b2) = hsv_to_rgb(h, sat, val);
        assert!((r - r2).abs() < 0.01 && (g - g2).abs() < 0.01 && (b - b2).abs() < 0.01);
        assert!(parsed.separate_mode_playback_state);
        assert_eq!(parsed.audio_mode_state.unwrap().volume, 62.0);
        assert_eq!(parsed.video_mode_state.unwrap().playback_speed, 1.5);

        // VolumeCurve monotonicity, roundtrip reversibility, and >100% continuity
        for pct in [0.0, 5.0, 15.0, 30.0, 50.0, 80.0, 100.0, 125.0, 200.0] {
            let m = VolumeCurve::Logarithmic.to_mpv_volume(pct);
            let inv = VolumeCurve::Logarithmic.from_mpv_volume(m);
            assert!((inv - pct).abs() < 1e-5, "roundtrip failed at {}: m={} inv={}", pct, m, inv);
        }
        assert!(VolumeCurve::Logarithmic.to_mpv_volume(20.0) < 10.0);
        assert!((VolumeCurve::Logarithmic.to_mpv_volume(100.0) - 100.0).abs() < 1e-6);
        assert!((VolumeCurve::Logarithmic.to_mpv_volume(150.0) - 150.0).abs() < 1e-6);
    }
}
