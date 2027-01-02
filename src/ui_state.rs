use crate::anim::UiAnimState;
use crate::config::{
    AccentColor, Action, AudioOutputFormat, AudioQualityProfile, AudioUpsampleMaxRate,
    AudioUpsampleMode, AudioVisStyle, BitPerfectMode, ControlBarItem, ControlBarPosition,
    ControlBarZone, DsdOutputMode, EmptyBgStyle, EndAction, EqPreset, GlassStyle,
    LoudnessNormMode, PlaylistSortBy, QualityProfile, ReplayGainMode, ScreenshotFormat,
    SoxFilterMode, StartupSizeMode, UiLanguage, UiTheme, VideoColorParam, VolumeCurve,
    WasapiBufferMode, WindowCornerStyle,
};
use crate::eq::EqFilterType;
use crate::metadata::DecodedImage;
use crate::updater::UpdateStatus;
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug, Clone, Copy, Default)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(self) -> f32 {
        self.y + self.h
    }
    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }
    pub fn intersect(self, other: RectF) -> Option<RectF> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        if x1 > x0 && y1 > y0 {
            Some(RectF::new(x0, y0, x1 - x0, y1 - y0))
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HitId {
    // Window chrome
    BtnPip,
    BtnPin,
    BtnSettings,
    BtnMinimize,
    BtnMaximize,
    BtnClose,
    BtnMediaInfo,
    BtnPlaylist,
    // Playback bar
    SeekBar,
    BtnPrev,
    BtnSeekBack,
    BtnPlayPause,
    BtnSeekForward,
    BtnNext,
    BtnShuffle,
    BtnLoop,
    BtnSpeed,
    BtnMute,
    VolumeBar,
    BtnFullscreen,
    AudioVisArea,
    AudioArt,
    // Image bar
    BtnZoomOut,
    BtnZoomReset,
    BtnZoomIn,
    BtnOriginalSize,
    BtnRotateCw,
    BtnFlipH,
    BtnCopyImage,
    BtnSlideshow,
    // Empty screen
    BtnOpenFile,
    // Settings window
    SettingsClose,
    SettingsTab(SettingsTab),
    SettingsScrollTrack,
    // Playback & Quality settings
    SetSeekStep(u32),
    SetSeekFine(u32),
    SetEdgeSeekSec(u32),
    SetVolumeStep(u32),
    SetVolMax(u32),
    SetSpeedStep(u32),
    SetEndAction(EndAction),
    SetStartupSize(StartupSizeMode),
    SetQualityProfile(QualityProfile),
    SetSubScale(u32),
    SetSlideshowInterval(u32),
    ToggleHwdec,
    TogglePitchCorrection,
    SetLoudnessNormMode(LoudnessNormMode),
    SetLoudnessTargetLufs(i32),
    ToggleAudioLimiter,
    SetAudioLimiterCeiling(i32),
    ToggleAudioMicroFade,
    SetVolumeCurve(VolumeCurve),
    ToggleSeparateModeState,
    ToggleHoldSpeed,
    SetHoldSpeedRate(u32),
    ToggleSmoothZoomPan,
    ToggleHighRefreshAnim,
    SetAudioQuality(AudioQualityProfile),
    ToggleGaplessAudio,
    ToggleSkipSilence,
    SetSkipSilenceThreshold(i32),
    SetSkipSilenceMinMs(u32),
    SleepTimerStart(u32),
    SleepTimerAdjustMin(i32),
    SleepTimerStartCustom,
    SleepTimerCancel,
    ToggleSleepFinishTrack,
    ToggleSleepFadeOut,
    SetSleepFadeSec(u32),
    SetReplayGain(ReplayGainMode),
    ToggleAudioExclusive,
    SetBitPerfectMode(BitPerfectMode),
    SetWasapiBufferMode(WasapiBufferMode),
    SetAudioUpsampleMode(AudioUpsampleMode),
    SetAudioUpsampleMaxRate(AudioUpsampleMaxRate),
    SetSoxFilterMode(SoxFilterMode),
    SetAudioOutputFormat(AudioOutputFormat),
    SetDsdOutputMode(DsdOutputMode),
    AudioDeviceDropdownToggle,
    AudioDeviceSelect(usize),
    AudioDeviceRefresh,
    SetEqPreset(EqPreset),
    SetEqCustom,
    EqEditorTab(EqEditorMode),
    EqProfilePrev,
    EqProfileNext,
    EqProfileSave,
    EqProfileImport,
    EqProfileExport,
    EqProfileDelete,
    EqProfileReset,
    EqToggleAutoPreamp,
    EqBandSelect(usize),
    EqBandAdd,
    EqBandRemove,
    EqBandToggleEnabled(usize),
    EqBandSetType(usize, EqFilterType),
    EqBandStepFreq(usize, i32),
    EqBandStepGain(usize, i32),
    EqBandStepQ(usize, i32),
    EqSlider(EqSliderKind),
    VideoColorSlider(VideoColorParam),
    VideoColorStep(VideoColorParam, i32),
    VideoColorReset,
    ToggleHrSeek,
    ToggleSubAutoLoad,
    ToggleEdgeDblClickSeek,
    // UI & Appearance settings
    SetUiLanguage(UiLanguage),
    SetOverlayHide(u32),
    SetControlBarPos(ControlBarPosition),
    SetUiTheme(UiTheme),
    SetGlassStyle(GlassStyle),
    SetWindowCornerStyle(WindowCornerStyle),
    SetAccentColor(AccentColor),
    AccentPickerSv,
    AccentPickerHue,
    SetEmptyBg(EmptyBgStyle),
    SetAudioVisStyle(AudioVisStyle),
    ToggleDynamicTransparency,
    ToggleWavySeekbar,
    ToggleThumbPreview,
    ToggleAudioVis,
    ToggleProcessLoopback,
    ToggleOsdToast,
    ToggleShowTitlePill,
    ToggleAlwaysOnTop,
    ControlBarEditMode(bool),
    ControlBarPreviewItem(usize),
    ControlBarTrayItem(usize),
    ControlBarReset,
    // Keybinds settings
    SettingsMouseLeft,
    SettingsMouseDouble,
    SettingsMouseMiddle,
    SettingsMouseWheel,
    SettingsMouseImageWheel,
    SettingsKeySlot(Action, u8),
    SettingsKeyReset(Action),
    SettingsResetKeys,
    // Default apps & Management settings
    SettingsAssocRegister,
    SettingsAssocOpenWin,
    SettingsAssocUnregister,
    SetScreenshotFormat(ScreenshotFormat),
    SettingsPickScreenshotDir,
    SettingsOpenScreenshotDir,
    ToggleRememberVolume,
    TogglePreventSleep,
    ToggleSmtc,
    ToggleSingleInstance,
    ToggleAutoCheckUpdates,
    SettingsCheckUpdates,
    SettingsApplyUpdate,
    SettingsSkipUpdate,
    SettingsOpenReleaseNotes,
    SettingsOpenConfigFile,
    SettingsExportConfig,
    SettingsImportConfig,
    SettingsResetAll,
    // Subtle in-window update banner
    UpdateBannerApply,
    UpdateBannerSkip,
    UpdateBannerDismiss,
    // Folder playlist panel
    PlaylistClose,
    PlaylistReload,
    PlaylistSearchBox,
    PlaylistSearchClear,
    PlaylistSort(PlaylistSortBy),
    PlaylistSortDir,
    PlaylistItem(usize),
    PlaylistScrollTrack,
    // Media info panel
    InfoClose,
    InfoCopy,
    InfoScrollTrack,
}

#[derive(Debug, Clone)]
pub struct HitBox {
    pub id: HitId,
    pub rect: RectF,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Playback,
    Audio,
    Appearance,
    Keybinds,
    AppsAndFiles,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalPathBadge {
    Idle,
    Standard,
    Upsampled,
    BitPerfectBypass,
    BitPerfectStrict,
    DsdDop,
    Fallback,
}

impl Default for SignalPathBadge {
    fn default() -> Self {
        Self::Idle
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioSignalPathSnapshot {
    pub badge: SignalPathBadge,
    pub badge_text: String,
    pub detail_line: String,
    pub sub_line: String,
    pub dsp_bypassed: bool,
    pub volume_locked_100: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqEditorMode {
    Graphic10,
    Parametric,
}

impl Default for EqEditorMode {
    fn default() -> Self {
        Self::Graphic10
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqSliderKind {
    Preamp,
    GeqBand(usize),
    PeqFreq(usize),
    PeqGain(usize),
    PeqQ(usize),
}

#[derive(Debug, Clone)]
pub enum MenuCommand {
    OpenFile,
    PlayPause,
    PrevFile,
    NextFile,
    OriginalSize,
    FitWindow,
    RotateCw,
    RotateCcw,
    FlipHorizontal,
    ResetTransform,
    SetSpeed(f64),
    SelectAudio(i64),
    SelectAudioDevice(String),
    SetEqPreset(EqPreset),
    SelectEqCustom,
    SelectEqProfile(usize),
    SleepTimerStart(u32),
    SleepTimerCancel,
    ToggleSleepFinishTrack,
    ToggleSleepFadeOut,
    AdjustVideoColor(VideoColorParam, i32),
    ResetVideoColor,
    SelectSubtitle(Option<i64>),
    LoadExternalSubtitle,
    AudioDelayPlus,
    AudioDelayMinus,
    AudioDelayReset,
    SubDelayPlus,
    SubDelayMinus,
    SubDelayReset,
    ToggleLoudnessNorm,
    ToggleAudioLimiter,
    FrameStep,
    FrameBackStep,
    Screenshot,
    CopyImage,
    ToggleSlideshow,
    ToggleLoop,
    TogglePip,
    ToggleAlwaysOnTop,
    ToggleMediaInfo,
    OpenSettings,
    Quit,
    SubMenu(SubMenuKind),
    Disabled,
    Separator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubMenuKind {
    Speed,
    AudioTracks,
    AudioDevices,
    Equalizer,
    SleepTimer,
    VideoColor,
    SubTracks,
    Transform,
    Timing,
}

#[derive(Debug, Clone)]
pub struct MenuEntry {
    pub label: String,
    pub shortcut: String,
    pub checked: bool,
    pub has_submenu: bool,
    pub enabled: bool,
    pub command: MenuCommand,
}

#[derive(Debug, Clone)]
pub struct ContextMenuState {
    pub items: Vec<MenuEntry>,
    pub item_rects: Vec<RectF>,
    pub open_sub: Option<(SubMenuKind, Vec<MenuEntry>, f32)>,
    pub hovered_main: Option<usize>,
    pub hovered_sub: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct SegDragState {
    pub row_idx: usize,
    pub rect: RectF,
    pub ids: Vec<HitId>,
    pub drag_pos: f32,
    pub grab_off: f32,
    pub down_x: f32,
    pub on_active: bool,
    pub moved: bool,
}

#[derive(Debug, Clone)]
pub struct ToggleDragState {
    pub anim_idx: usize,
    pub id: HitId,
    pub rect: RectF,
    pub drag_t: f32,
    pub down_x: f32,
    pub moved: bool,
}

#[derive(Debug, Clone)]
pub struct ControlBarDragState {
    pub slot_idx: usize,
    pub item: ControlBarItem,
    pub from_tray: bool,
    pub cursor_x: f32,
    pub cursor_y: f32,
    pub down_x: f32,
    pub down_y: f32,
    pub moved: bool,
    pub over_tray: bool,
    pub drop_zone: ControlBarZone,
    pub drop_insert_in_zone: usize,
    pub drop_indicator_x: Option<f32>,
}

#[derive(Debug, Clone)]
pub struct SettingsState {
    pub open: bool,
    pub tab: SettingsTab,
    pub scroll_y: f32,
    pub scroll_target: f32,
    pub max_scroll_y: f32,
    pub scroll_track: RectF,
    pub dragging_scroll: bool,
    pub tab_bar_rect: RectF,
    pub dragging_tab: bool,
    pub tab_drag_grab_off: f32,
    pub tab_drag_pos: f32,
    pub tab_drag_vel: f32,
    pub tab_drag_down_x: f32,
    pub tab_drag_last_x: f32,
    pub tab_drag_last_t: Option<Instant>,
    pub tab_drag_on_active: bool,
    pub tab_drag_moved: bool,
    pub seg_tracks: Vec<(usize, RectF, Vec<HitId>)>,
    pub dragging_seg: Option<SegDragState>,
    pub toggle_tracks: Vec<(usize, HitId, RectF)>,
    pub dragging_toggle: Option<ToggleDragState>,
    pub color_tracks: Vec<(VideoColorParam, RectF)>,
    pub dragging_color: Option<(VideoColorParam, RectF)>,
    pub audio_devices: Vec<AudioDeviceInfo>,
    pub audio_device_dropdown_open: bool,
    pub audio_device_dropdown_rect: RectF,
    pub audio_device_dropdown_scroll: f32,
    pub audio_device_dropdown_max_scroll: f32,
    pub audio_signal_path: AudioSignalPathSnapshot,
    pub accent_picker_open: bool,
    pub accent_sv_rect: RectF,
    pub accent_hue_rect: RectF,
    pub dragging_accent_sv: bool,
    pub dragging_accent_hue: bool,
    pub accent_hue: f32,
    pub sleep_timer_active: bool,
    pub sleep_timer_waiting_track_end: bool,
    pub sleep_timer_remaining_sec: u32,
    pub eq_editor_mode: EqEditorMode,
    pub eq_selected_band: usize,
    pub eq_sliders: Vec<(EqSliderKind, RectF)>,
    pub dragging_eq: Option<(EqSliderKind, RectF)>,
    pub eq_status_msg: String,
    pub cbar_edit_audio: bool,
    pub cbar_preview_rect: RectF,
    pub cbar_tray_rect: RectF,
    pub cbar_preview_items: Vec<(usize, ControlBarItem, ControlBarZone, RectF)>,
    pub cbar_tray_items: Vec<(usize, ControlBarItem, RectF)>,
    pub dragging_cbar: Option<ControlBarDragState>,
    pub capturing_action: Option<(Action, u8)>,
    pub selected_key_action: Option<(Action, u8)>,
    pub key_status_msg: String,
    pub confirm_reset_all: bool,
    pub status_msg: String,
    pub is_registered: bool,
    pub portable_mode: bool,
    pub update_status: UpdateStatus,
    pub hover_cursor: Option<(f32, f32)>,
    pub hover_hints: Vec<(RectF, String, bool)>,
    pub active_hint: Option<(String, bool)>,
    pub hovered: Option<HitId>,
    pub hits: Vec<HitBox>,
}

impl Default for SettingsState {
    fn default() -> Self {
        Self {
            open: false,
            tab: SettingsTab::Playback,
            scroll_y: 0.0,
            scroll_target: 0.0,
            max_scroll_y: 0.0,
            scroll_track: RectF::default(),
            dragging_scroll: false,
            tab_bar_rect: RectF::default(),
            dragging_tab: false,
            tab_drag_grab_off: 0.0,
            tab_drag_pos: 0.0,
            tab_drag_vel: 0.0,
            tab_drag_down_x: 0.0,
            tab_drag_last_x: 0.0,
            tab_drag_last_t: None,
            tab_drag_on_active: false,
            tab_drag_moved: false,
            seg_tracks: Vec::new(),
            dragging_seg: None,
            toggle_tracks: Vec::new(),
            dragging_toggle: None,
            color_tracks: Vec::new(),
            dragging_color: None,
            audio_devices: Vec::new(),
            audio_device_dropdown_open: false,
            audio_device_dropdown_rect: RectF::default(),
            audio_device_dropdown_scroll: 0.0,
            audio_device_dropdown_max_scroll: 0.0,
            audio_signal_path: AudioSignalPathSnapshot::default(),
            accent_picker_open: false,
            accent_sv_rect: RectF::default(),
            accent_hue_rect: RectF::default(),
            dragging_accent_sv: false,
            dragging_accent_hue: false,
            accent_hue: 210.0,
            sleep_timer_active: false,
            sleep_timer_waiting_track_end: false,
            sleep_timer_remaining_sec: 0,
            eq_editor_mode: EqEditorMode::Graphic10,
            eq_selected_band: 0,
            eq_sliders: Vec::new(),
            dragging_eq: None,
            eq_status_msg: String::new(),
            cbar_edit_audio: false,
            cbar_preview_rect: RectF::default(),
            cbar_tray_rect: RectF::default(),
            cbar_preview_items: Vec::new(),
            cbar_tray_items: Vec::new(),
            dragging_cbar: None,
            capturing_action: None,
            selected_key_action: None,
            key_status_msg: String::new(),
            confirm_reset_all: false,
            status_msg: String::new(),
            is_registered: false,
            portable_mode: true,
            update_status: UpdateStatus::Idle,
            hover_cursor: None,
            hover_hints: Vec::new(),
            active_hint: None,
            hovered: None,
            hits: Vec::new(),
        }
    }
}

impl SettingsState {
    pub fn hit_test(&self, x: f32, y: f32) -> Option<HitId> {
        for hb in self.hits.iter().rev() {
            if hb.rect.contains(x, y) {
                return Some(hb.id.clone());
            }
        }
        None
    }

    pub fn resolve_hint(&self, x: f32, y: f32) -> Option<(String, bool)> {
        for (rect, text, is_disabled) in self.hover_hints.iter().rev() {
            if rect.contains(x, y) {
                return Some((text.clone(), *is_disabled));
            }
        }
        None
    }
}

pub struct SeekHoverState {
    pub active: bool,
    pub frac: f32,
    pub hover_x: f32,
    pub hover_y: f32,
    pub time_sec: f64,
    pub thumb: Option<Arc<DecodedImage>>,
}

impl Default for SeekHoverState {
    fn default() -> Self {
        Self {
            active: false,
            frac: 0.0,
            hover_x: 0.0,
            hover_y: 0.0,
            time_sec: 0.0,
            thumb: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct PlaylistPanelState {
    pub open: bool,
    pub scroll_y: f32,
    pub scroll_target: f32,
    pub max_scroll_y: f32,
    pub scroll_track: RectF,
    pub dragging_scroll: bool,
    pub search_query: String,
    pub search_focused: bool,
    pub pending_high_surrogate: Option<u16>,
    pub search_rect: RectF,
    pub hovered: Option<HitId>,
    pub hits: Vec<HitBox>,
}

impl PlaylistPanelState {
    pub fn hit_test(&self, x: f32, y: f32) -> Option<HitId> {
        for hb in self.hits.iter().rev() {
            if hb.rect.contains(x, y) {
                return Some(hb.id.clone());
            }
        }
        None
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaInfoRow {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaInfoSection {
    pub title: String,
    pub rows: Vec<MediaInfoRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaInfoSnapshot {
    pub headline: String,
    pub subtitle: String,
    pub sections: Vec<MediaInfoSection>,
}

impl MediaInfoSnapshot {
    pub fn to_plain_text(&self) -> String {
        let mut out = String::new();
        if !self.headline.is_empty() {
            out.push_str(&self.headline);
            out.push('\n');
        }
        if !self.subtitle.is_empty() {
            out.push_str(&self.subtitle);
            out.push('\n');
        }
        for sec in &self.sections {
            if sec.rows.is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push('[');
            out.push_str(&sec.title);
            out.push_str("]\n");
            for r in &sec.rows {
                out.push_str(&r.label);
                out.push_str(": ");
                out.push_str(&r.value);
                out.push('\n');
            }
        }
        out
    }
}

#[derive(Debug, Clone, Default)]
pub struct MediaInfoPanelState {
    pub open: bool,
    pub scroll_y: f32,
    pub scroll_target: f32,
    pub max_scroll_y: f32,
    pub scroll_track: RectF,
    pub dragging_scroll: bool,
    pub hovered: Option<HitId>,
    pub hits: Vec<HitBox>,
    pub snapshot: MediaInfoSnapshot,
    pub copied_until: Option<Instant>,
}

impl MediaInfoPanelState {
    pub fn hit_test(&self, x: f32, y: f32) -> Option<HitId> {
        for hb in self.hits.iter().rev() {
            if hb.rect.contains(x, y) {
                return Some(hb.id.clone());
            }
        }
        None
    }

    pub fn is_copied_flash(&self) -> bool {
        self.copied_until.map(|t| Instant::now() < t).unwrap_or(false)
    }
}

#[derive(Debug, Clone)]
pub struct SeekRippleState {
    pub side: i8, // -1 left / +1 right
    pub acc_sec: i32,
    pub expires_at: Instant,
}

pub struct OsdToast {
    pub text: String,
    pub created: Instant,
    pub duration_ms: u64,
}

pub struct UiState {
    pub overlay_visible: bool,
    pub last_mouse_move: Instant,
    pub mouse_inside_main: bool,
    pub mouse_inside_bar: bool,
    pub mouse_x: f32,
    pub mouse_y: f32,
    pub hovered_chrome: Option<HitId>,
    pub hovered_bottom: Option<HitId>,
    pub hovered_main: Option<HitId>,
    pub dragging_seek: bool,
    pub dragging_volume: bool,
    pub seek_hover: SeekHoverState,
    pub seek_bar_rect: RectF,
    pub volume_bar_rect: RectF,
    pub video_title_rect: Option<RectF>,
    pub video_info_btn_rect: Option<RectF>,
    pub video_playlist_btn_rect: Option<RectF>,
    pub video_chrome_rect: Option<RectF>,
    pub video_bottom_rect: Option<RectF>,
    pub video_thumb_rect: Option<RectF>,
    pub video_toast_rect: Option<RectF>,
    pub update_banner_rect: Option<RectF>,
    pub hits_chrome: Vec<HitBox>,
    pub hits_bottom: Vec<HitBox>,
    pub hits_main: Vec<HitBox>,
    pub hits_update_banner: Vec<HitBox>,
    pub hovered_update_banner: Option<HitId>,
    pub update_status: UpdateStatus,
    pub update_banner_dismissed: bool,
    pub context_menu: Option<ContextMenuState>,
    pub settings: SettingsState,
    pub playlist_panel: PlaylistPanelState,
    pub info_panel: MediaInfoPanelState,
    pub vis_dummy_fallback: bool,
    pub seek_ripple: Option<SeekRippleState>,
    pub fine_scrub_scale: f32,
    pub hold_speed_active: bool,
    pub hold_speed_rate: f64,
    pub pip_active: bool,
    pub toast: Option<OsdToast>,
    pub anim: UiAnimState,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            overlay_visible: true,
            last_mouse_move: Instant::now(),
            mouse_inside_main: false,
            mouse_inside_bar: false,
            mouse_x: 0.0,
            mouse_y: 0.0,
            hovered_chrome: None,
            hovered_bottom: None,
            hovered_main: None,
            dragging_seek: false,
            dragging_volume: false,
            seek_hover: SeekHoverState::default(),
            seek_bar_rect: RectF::default(),
            volume_bar_rect: RectF::default(),
            video_title_rect: None,
            video_info_btn_rect: None,
            video_playlist_btn_rect: None,
            video_chrome_rect: None,
            video_bottom_rect: None,
            video_thumb_rect: None,
            video_toast_rect: None,
            update_banner_rect: None,
            hits_chrome: Vec::new(),
            hits_bottom: Vec::new(),
            hits_main: Vec::new(),
            hits_update_banner: Vec::new(),
            hovered_update_banner: None,
            update_status: UpdateStatus::Idle,
            update_banner_dismissed: false,
            context_menu: None,
            settings: SettingsState::default(),
            playlist_panel: PlaylistPanelState::default(),
            info_panel: MediaInfoPanelState::default(),
            vis_dummy_fallback: false,
            seek_ripple: None,
            fine_scrub_scale: 1.0,
            hold_speed_active: false,
            hold_speed_rate: 2.0,
            pip_active: false,
            toast: None,
            anim: UiAnimState::default(),
        }
    }
}

impl UiState {
    /// Returns true when the subtle floating update notification banner should be visible.
    pub fn should_show_update_banner(&self, skipped_version: &str) -> bool {
        match &self.update_status {
            UpdateStatus::Available { info, manual } => {
                if self.update_banner_dismissed {
                    return false;
                }
                if !*manual && !skipped_version.is_empty() && info.version == skipped_version {
                    return false;
                }
                true
            }
            UpdateStatus::Downloading { .. } => !self.update_banner_dismissed,
            UpdateStatus::Applying { .. } => true,
            _ => false,
        }
    }
    pub fn show_toast(&mut self, text: impl Into<String>, enabled: bool) {
        if !enabled {
            return;
        }
        self.toast = Some(OsdToast {
            text: text.into(),
            created: Instant::now(),
            duration_ms: 1250,
        });
        self.anim.toast_alpha.set_target(1.0);
        self.anim.toast_scale.snap(0.92);
        self.anim.toast_scale.set_target(1.0);
    }

    pub fn toast_active(&self) -> Option<&str> {
        let t = self.toast.as_ref()?;
        if t.created.elapsed().as_millis() as u64 >= t.duration_ms {
            None
        } else {
            Some(&t.text)
        }
    }

    /// Returns toast text while either actively shown or smoothly dissolving out.
    pub fn toast_render_text(&self) -> Option<&str> {
        let t = self.toast.as_ref()?;
        if self.toast_active().is_some() || self.anim.toast_alpha.value > 0.01 {
            Some(&t.text)
        } else {
            None
        }
    }

    pub fn hit_test_list(hits: &[HitBox], x: f32, y: f32) -> Option<HitId> {
        for hb in hits.iter().rev() {
            if hb.rect.contains(x, y) {
                return Some(hb.id.clone());
            }
        }
        None
    }
}

pub fn format_time(sec: f64) -> String {
    if !sec.is_finite() || sec <= 0.0 {
        return "00:00".to_string();
    }
    let s = sec.min(3_599_999.0).floor() as u64;
    let h = s / 3600;
    let m = (s % 3600) / 60;
    let rem = s % 60;
    if h > 0 {
        format!("{}:{:02}:{:02}", h, m, rem)
    } else {
        format!("{:02}:{:02}", m, rem)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_info_snapshot_plain_text_formats_sections() {
        let snap = MediaInfoSnapshot {
            headline: "sample.mp4".into(),
            subtitle: "640×360 · 30.00 fps".into(),
            sections: vec![MediaInfoSection {
                title: "ファイル".into(),
                rows: vec![MediaInfoRow {
                    label: "サイズ".into(),
                    value: "1.20 MB".into(),
                }],
            }],
        };
        let txt = snap.to_plain_text();
        assert!(txt.contains("sample.mp4"));
        assert!(txt.contains("[ファイル]"));
        assert!(txt.contains("サイズ: 1.20 MB"));
    }

    #[test]
    fn format_time_handles_non_finite_and_negative() {
        assert_eq!(format_time(f64::NAN), "00:00");
        assert_eq!(format_time(f64::INFINITY), "00:00");
        assert_eq!(format_time(f64::NEG_INFINITY), "00:00");
        assert_eq!(format_time(-42.5), "00:00");
        assert_eq!(format_time(65.9), "01:05");
        assert_eq!(format_time(3661.0), "1:01:01");
    }
}
