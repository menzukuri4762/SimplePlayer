use crate::audio_meter::AudioVisualizer;
use crate::config::*;
use crate::dialogs;
use crate::eq::{
    import_profiles_from_path, norm_to_freq, norm_to_q, EqBand, EqProfile, EQ_MAX_BANDS,
};
use crate::file_assoc;
use crate::glass;
use crate::glass_shader::GlassPassParams;
use crate::i18n::{
    fmt_delay_toast, fmt_flip_toast, fmt_loudness_toast, fmt_rotation_toast, fmt_slideshow_toast,
    is_en, tr,
};
use crate::image_viewer::{
    copy_still_image_to_clipboard, save_still_image_wic_transformed, DecodedStillImage,
    ImageCacheService, WM_APP_IMAGE_READY,
};
use crate::metadata::{read_audio_metadata, read_audio_preload_info_quick, AudioMeta, DecodedImage};
use crate::mpv_ffi::MpvApi;
use crate::player::{
    describe_audio_sample_fmt, describe_channels, describe_hdr_transfer,
    describe_pixel_format_bits, format_aspect_ratio, format_bitrate_bps, format_duration_detail,
    format_file_size, AoReloadPolicy, Player, PlayerNotification, WM_APP_MPV_RENDER,
    WM_APP_MPV_WAKEUP,
};
use crate::playlist::{classify_path, is_animated_image_ext, is_subtitle_path, MediaKind, Playlist};
use crate::silence::{
    compute_track_lufs_gain_db, resolve_quick_rg_track_lufs, SilenceBounds, SilenceCacheKey,
    SilenceWorker, WM_APP_SILENCE_READY,
};
use crate::smtc::{
    SmtcController, SMTC_CMD_NEXT, SMTC_CMD_PAUSE, SMTC_CMD_PLAY, SMTC_CMD_PREV, SMTC_CMD_STOP,
    WM_APP_SMTC_CMD,
};
use crate::thumbnail::{ThumbnailService, WM_APP_THUMB_READY};
use crate::ui_renderer::{
    compute_audio_layout, compute_audio_top_buttons, compute_empty_layout,
    generate_audio_canvas_bgra, top_chrome_pill_width, DrawCtx, HwndSurface, InWindowGlassCard,
    UiResources,
};
use crate::ui_state::*;
use crate::updater::{UpdateController, UpdateStatus, WM_APP_UPDATE_EVENT};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GlobalFree, COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateSolidBrush, DeleteObject, EnumDisplaySettingsW, GetMonitorInfoW,
    MonitorFromPoint, MonitorFromRect, MonitorFromWindow, ValidateRect, DEVMODEW,
    ENUM_CURRENT_SETTINGS, HBRUSH, MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData, COPYDATASTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::Ime::{ImmAssociateContext, HIMC};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetDoubleClickTime, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent,
    TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL, VK_DELETE, VK_ESCAPE, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, SHAppBarMessage, ABM_GETSTATE, ABS_AUTOHIDE,
    APPBARDATA, HDROP,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const TIMER_HIDE_OVERLAY: usize = 1;
const TIMER_SINGLE_CLICK: usize = 2;
const TIMER_TOAST_HIDE: usize = 4;
const TIMER_VSR_DEBOUNCE: usize = 5;
const TIMER_SAVE_CONFIG: usize = 6;
const TIMER_SUBMENU_CLOSE: usize = 7;
const TIMER_ANIM: usize = 9;
const TIMER_INFO_REFRESH: usize = 10;
const TIMER_SLIDESHOW: usize = 11;
const TIMER_AUTO_UPDATE: usize = 12;
const TIMER_SLEEP_TICK: usize = 13;
const TIMER_HOLD_SPEED: usize = 14;

const WM_APP_SYNC_GEOM: u32 = 0x8000 + 103;
const WM_APP_OPEN_DIALOG: u32 = 0x8000 + 104;
const WM_APP_META_READY: u32 = 0x8000 + 105;

const AUDIO_WIN_W: i32 = 516;
const AUDIO_WIN_H: i32 = 188;
const SETTINGS_WIN_W: i32 = 640;
const SETTINGS_WIN_H: i32 = 560;
const PLAYLIST_WIN_W: i32 = 340;
const PLAYLIST_WIN_H: i32 = 420;
const INFO_WIN_W: i32 = 420;
const INFO_WIN_H: i32 = 500;
const RESIZE_BORDER_DIP: f32 = 7.0;

const ES_CONTINUOUS: u32 = 0x8000_0000;
const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;

extern "system" {
    fn SetThreadExecutionState(es_flags: u32) -> u32;
}

struct DoneGuard(Arc<(Mutex<bool>, Condvar)>);

impl Drop for DoneGuard {
    fn drop(&mut self) {
        let (lk, cv) = &*self.0;
        if let Ok(mut d) = lk.lock() {
            *d = true;
            cv.notify_all();
        }
    }
}

struct MetaWorker {
    req: Arc<(Mutex<Option<(u64, PathBuf)>>, Condvar)>,
    result: Arc<Mutex<Option<(u64, AudioMeta)>>>,
    shutdown: Arc<AtomicBool>,
    done: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl MetaWorker {
    fn new(notify_hwnd: HWND) -> Self {
        let req = Arc::new((Mutex::new(None::<(u64, PathBuf)>), Condvar::new()));
        let result = Arc::new(Mutex::new(None::<(u64, AudioMeta)>));
        let shutdown = Arc::new(AtomicBool::new(false));
        let done = Arc::new((Mutex::new(false), Condvar::new()));
        let req_w = Arc::clone(&req);
        let res_w = Arc::clone(&result);
        let sd_w = Arc::clone(&shutdown);
        let done_w = Arc::clone(&done);
        let raw_hwnd = notify_hwnd.0 as isize;
        let thread = std::thread::Builder::new()
            .name("sp-meta".into())
            .spawn(move || {
                let _done_guard = DoneGuard(done_w);
                let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
                loop {
                    let job = {
                        let (lk, cv) = &*req_w;
                        let mut g = match lk.lock() { Ok(v) => v, Err(_) => break };
                        while g.is_none() && !sd_w.load(Ordering::Acquire) {
                            g = match cv.wait(g) { Ok(v) => v, Err(_) => { if com_ok { unsafe { CoUninitialize(); } } return; } };
                        }
                        if sd_w.load(Ordering::Acquire) { break; }
                        g.take()
                    };
                    let Some((gen, path)) = job else { continue };
                    let meta = read_audio_metadata(&path);
                    if sd_w.load(Ordering::Acquire) { break; }
                    if let Ok(mut slot) = res_w.lock() {
                        *slot = Some((gen, meta));
                    }
                    if raw_hwnd != 0 && !sd_w.load(Ordering::Acquire) {
                        unsafe {
                            let _ = PostMessageW(HWND(raw_hwnd as *mut c_void), WM_APP_META_READY, WPARAM(0), LPARAM(0));
                        }
                    }
                }
                if com_ok {
                    unsafe { CoUninitialize(); }
                }
            })
            .ok();
        Self { req, result, shutdown, done, thread }
    }

    fn request(&self, gen: u64, path: PathBuf) {
        let (lk, cv) = &*self.req;
        if let Ok(mut g) = lk.lock() {
            *g = Some((gen, path));
            cv.notify_one();
        }
    }

    fn take_result(&self) -> Option<(u64, AudioMeta)> {
        self.result.lock().ok().and_then(|mut g| g.take())
    }

    fn begin_shutdown(&self) {
        let (lk, cv) = &*self.req;
        if let Ok(mut g) = lk.lock() {
            *g = None;
            self.shutdown.store(true, Ordering::Release);
            cv.notify_all();
        } else {
            self.shutdown.store(true, Ordering::Release);
            cv.notify_all();
        }
    }

    fn shutdown_bounded(&mut self, timeout_ms: u64) {
        self.begin_shutdown();
        if self.thread.is_none() {
            return;
        }
        let finished = 'wait: {
            let (lk, cv) = &*self.done;
            let deadline = Instant::now() + std::time::Duration::from_millis(timeout_ms);
            match lk.lock() {
                Ok(mut g) => {
                    while !*g {
                        let rem = deadline.saturating_duration_since(Instant::now());
                        if rem.is_zero() {
                            break;
                        }
                        match cv.wait_timeout(g, rem) {
                            Ok((ng, _)) => g = ng,
                            Err(_) => break 'wait false,
                        }
                    }
                    *g
                }
                Err(_) => false,
            }
        };
        if let Some(h) = self.thread.take() {
            if finished {
                let _ = h.join();
            }
        }
    }
}

impl Drop for MetaWorker {
    fn drop(&mut self) {
        self.shutdown_bounded(2000);
    }
}

#[derive(Debug, Clone, Copy)]
enum PendingDialog {
    OpenMedia,
    OpenSubtitle,
    PickScreenshotDir,
    ExportConfig,
    ImportConfig,
    ImportEqProfile,
    ExportEqProfile,
}

#[derive(Debug, Clone)]
struct SleepTimerRuntime {
    end_at: Instant,
    waiting_track_end: bool,
    fade_origin_vol: Option<f64>,
    loop_one_overridden: bool,
    last_drawn_rem_sec: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MicroFadeKind {
    FadeOutPause,
    FadeInResume,
    FadeOutMute,
    FadeInUnmute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MicroFadeCancelMode {
    /// Same-track interruption: commit pending FadeOutPause / FadeOutMute target state and restore volume.
    CommitAndRestore,
    /// Track switch / new file load: preserve FadeOutMute onto the next track, but do not pause the next track.
    TrackChange,
    /// Engine shutdown: discard without mutating mpv state.
    Discard,
}

/// Resolves `(commit_pause, commit_mute, restore_volume)` when interrupting an active micro-fade.
pub(crate) fn resolve_micro_fade_cancel(
    kind: MicroFadeKind,
    mode: MicroFadeCancelMode,
) -> (bool, bool, bool) {
    match mode {
        MicroFadeCancelMode::CommitAndRestore => match kind {
            MicroFadeKind::FadeOutPause => (true, false, true),
            MicroFadeKind::FadeOutMute => (false, true, true),
            MicroFadeKind::FadeInResume | MicroFadeKind::FadeInUnmute => (false, false, true),
        },
        MicroFadeCancelMode::TrackChange => match kind {
            MicroFadeKind::FadeOutMute => (false, true, true),
            MicroFadeKind::FadeOutPause
            | MicroFadeKind::FadeInResume
            | MicroFadeKind::FadeInUnmute => (false, false, true),
        },
        MicroFadeCancelMode::Discard => (false, false, false),
    }
}

#[derive(Debug, Clone, Copy)]
struct AudioMicroFade {
    kind: MicroFadeKind,
    start_at: Instant,
    duration_ms: f32,
    from_vol: f64,
    to_vol: f64,
    restore_vol: f64,
}

impl AudioMicroFade {
    fn current_volume(&self, now: Instant) -> (f64, bool) {
        let elapsed = now.duration_since(self.start_at).as_secs_f32() * 1000.0;
        let t = (elapsed / self.duration_ms.max(1.0)).clamp(0.0, 1.0);
        let smooth = t * t * (3.0 - 2.0 * t);
        let vol = self.from_vol + (self.to_vol - self.from_vol) * smooth as f64;
        (vol, t >= 1.0)
    }
}

/// Computes iOS-style variable-precision scrubbing position & re-anchors cleanly on tier changes
/// so pulling perpendicular to the seekbar never causes a position jump.
pub(crate) fn compute_fine_scrub(
    axis_cur: f32,
    perp_dist_dip: f32,
    bar_len: f32,
    dur: f64,
    prev_scale: f32,
    anchor_axis: f32,
    anchor_pos: f64,
) -> (f64, f32, f32, f64) {
    let new_scale = if perp_dist_dip >= 90.0 {
        0.25_f32
    } else if perp_dist_dip >= 36.0 {
        0.50_f32
    } else {
        1.0_f32
    };
    if bar_len <= 1.0 || dur <= 0.01 {
        return (anchor_pos.clamp(0.0, dur.max(0.0)), new_scale, axis_cur, anchor_pos);
    }
    let delta_frac = ((axis_cur - anchor_axis) / bar_len) as f64;
    let pos = (anchor_pos + delta_frac * dur * prev_scale as f64).clamp(0.0, dur);
    if (new_scale - prev_scale).abs() > 0.01 {
        (pos, new_scale, axis_cur, pos)
    } else {
        (pos, new_scale, anchor_axis, anchor_pos)
    }
}

/// Computes cursor-anchored target `(zoom, pan_x, pan_y)` when zooming from `z0` to `z1`.
pub(crate) fn compute_cursor_zoom_pan(
    z0: f64,
    z1: f64,
    pan_x: f64,
    pan_y: f64,
    cursor_norm_x: f64,
    cursor_norm_y: f64,
) -> (f64, f64, f64) {
    let z1 = z1.clamp(-2.0, 4.0);
    if z1 <= 0.001 {
        return (z1, 0.0, 0.0);
    }
    let inv0 = 1.0 / 2.0_f64.powf(z0).max(0.5);
    let inv1 = 1.0 / 2.0_f64.powf(z1).max(0.5);
    let nx = cursor_norm_x.clamp(-0.5, 0.5);
    let ny = cursor_norm_y.clamp(-0.5, 0.5);
    let new_px = (pan_x + nx * (inv1 - inv0)).clamp(-2.0, 2.0);
    let new_py = (pan_y + ny * (inv1 - inv0)).clamp(-2.0, 2.0);
    (z1, new_px, new_py)
}

#[derive(Debug, Clone, Copy)]
struct PreloadModeRollback {
    expected_kind: MediaKind,
    prev_mode: Option<bool>,
    prev_active_snap: ModePlaybackState,
    prev_audio_state: Option<ModePlaybackState>,
    prev_video_state: Option<ModePlaybackState>,
}

pub(crate) fn compute_track_end_fade_sec(configured_fade_sec: u32, eff_end_sec: f64) -> f64 {
    let cfg = (configured_fade_sec.clamp(5, 120)) as f64;
    if !eff_end_sec.is_finite() || eff_end_sec <= 0.5 {
        return cfg;
    }
    cfg.min((eff_end_sec * 0.45).max(1.5))
}

pub(crate) fn compute_sleep_fade_volume(origin_vol: f64, remaining_sec: f64, fade_sec: f64) -> f64 {
    if !origin_vol.is_finite() || origin_vol <= 0.0 || !fade_sec.is_finite() || fade_sec <= 0.0 {
        return 0.0;
    }
    let ratio = (remaining_sec / fade_sec).clamp(0.0, 1.0);
    // Gentle perceptual curve (ratio^1.35) so volume drops smoothly to silence without abrupt cutoff
    (origin_vol * ratio.powf(1.35)).clamp(0.0, origin_vol)
}

/// Lock-free window flags readable from synchronous Win32 callbacks (WM_NCCALCSIZE / WM_NCHITTEST)
/// without ever borrowing `APP_STATE`.
struct WinFlags {
    fullscreen: Cell<bool>,
    in_audio_layout: Cell<bool>,
    always_on_top: Cell<bool>,
    main_hwnd: Cell<isize>,
}

impl WinFlags {
    const fn new() -> Self {
        Self {
            fullscreen: Cell::new(false),
            in_audio_layout: Cell::new(false),
            always_on_top: Cell::new(false),
            main_hwnd: Cell::new(0),
        }
    }
}

thread_local! {
    static WIN_FLAGS: WinFlags = const { WinFlags::new() };
    static APP_STATE: RefCell<Option<Box<App>>> = const { RefCell::new(None) };
}

struct App {
    main_hwnd: HWND,
    canvas_hwnd: HWND,
    video_hwnd: HWND,
    top_title_hwnd: HWND,
    top_chrome_hwnd: HWND,
    bottom_hwnd: HWND,
    thumb_hwnd: HWND,
    toast_hwnd: HWND,
    menu_hwnd: HWND,
    submenu_hwnd: HWND,
    settings_hwnd: HWND,
    playlist_hwnd: HWND,
    info_hwnd: HWND,
    main_surf: HwndSurface,
    top_title_surf: HwndSurface,
    top_chrome_surf: HwndSurface,
    bottom_surf: HwndSurface,
    thumb_surf: HwndSurface,
    toast_surf: HwndSurface,
    menu_surf: HwndSurface,
    submenu_surf: HwndSurface,
    settings_surf: HwndSurface,
    playlist_surf: HwndSurface,
    info_surf: HwndSurface,
    // Declare `player` strictly before `res` so `mpv_render_context_free` runs before `d3d` drops on unwind!
    player: Option<Player>,
    mpv_api: Arc<MpvApi>,
    direct_main_surf: bool,
    smtc: Option<SmtcController>,
    updater: UpdateController,
    res: UiResources,
    config: AppConfig,
    config_path: PathBuf,
    portable_mode: bool,
    playlist: Playlist,
    thumbs: Option<ThumbnailService>,
    image_cache: Option<ImageCacheService>,
    active_still_image: Option<Arc<DecodedStillImage>>,
    image_gen: u64,
    visualizer: AudioVisualizer,
    audio_meta: AudioMeta,
    prev_audio_cover: Option<DecodedImage>,
    meta_worker: Option<MetaWorker>,
    meta_generation: u64,
    silence_worker: Option<SilenceWorker>,
    silence_generation: u64,
    active_silence_bounds: Option<SilenceBounds>,
    silence_head_applied: bool,
    silence_tail_suppressed: bool,
    silence_tail_triggered: bool,
    sleep_timer: Option<SleepTimerRuntime>,
    last_active_media_mode: Option<bool>,
    preload_mode_rollback: Option<PreloadModeRollback>,
    ui: UiState,
    pre_fs_rect: RECT,
    pre_fs_maximized: bool,
    saved_video_rect: RECT,
    pending_fit_video: bool,
    pending_subtitles: Vec<PathBuf>,
    last_time_redraw: Instant,
    last_drawn_sec: i64,
    last_drawn_bar_x: i32,
    last_drawn_bar_y: i32,
    last_drawn_bar_w: i32,
    left_down_pt: Option<(i32, i32)>,
    left_dragged: bool,
    pan_last_pt: Option<(i32, i32)>,
    drag_hwnd_origin: Option<(HWND, i32, i32)>,
    main_active: bool,
    anim_timer_ms: u32,
    high_res_timer_active: bool,
    video_frame_valid: bool,
    last_luma_sample: Instant,
    last_backdrop_cap: Instant,
    last_cursor_draw: Instant,
    cursor_dirty: bool,
    last_main_origin: POINT,
    canvas_bg_key: Option<(bool, u32, u32, u64, UiTheme, EmptyBgStyle)>,
    empty_bg_epoch: Instant,
    sleep_inhibited: bool,
    last_maximized: bool,
    last_gpu_recovery: Option<Instant>,
    last_playlist_close: Option<Instant>,
    closing: bool,
    loading_file: bool,
    slideshow_active: bool,
    cursor_hidden: bool,
    dirty_main: bool,
    dirty_settings: bool,
    dirty_playlist: bool,
    dirty_info: bool,
    dirty_menu: bool,
    last_settings_draw: Instant,
    last_playlist_draw: Instant,
    last_info_draw: Instant,
    art_swipe_down: Option<(f32, Instant)>,
    art_swipe_dx: f32,
    art_swipe_active: bool,
    menu_screen_rect: RECT,
    submenu_item_rects: Vec<RectF>,
    pending_dialog: Option<PendingDialog>,
    saved_pre_lock_volume: Option<(f64, bool)>,
    pending_eq_apply_at: Option<Instant>,
    refresh_hz: u32,
    audio_micro_fade: Option<AudioMicroFade>,
    hold_speed_origin: Option<f64>,
    hold_speed_mouse_armed: bool,
    hold_speed_key_armed: bool,
    hold_speed_key_vk: Option<u32>,
    hold_speed_suppressed_click: bool,
    scrub_anchor_axis: f32,
    scrub_anchor_pos: f64,
    pre_pip_state: Option<(RECT, bool, bool)>,
    pan_vel_x: f32,
    pan_vel_y: f32,
    pan_last_time: Option<Instant>,
}

impl App {
    #[inline]
    fn t(&self, ja: &'static str, en: &'static str) -> &'static str {
        tr(self.config.ui_language, ja, en)
    }

    fn stop_slideshow(&mut self) {
        if self.slideshow_active {
            self.slideshow_active = false;
            unsafe {
                let _ = KillTimer(self.main_hwnd, TIMER_SLIDESHOW);
            }
        }
    }

    fn set_slideshow(&mut self, active: bool) {
        if !active {
            self.stop_slideshow();
            return;
        }
        if !self.is_still_image() || self.playlist.items.len() <= 1 {
            self.stop_slideshow();
            return;
        }
        self.slideshow_active = true;
        let ms = (self.config.slideshow_interval_sec.clamp(1.0, 60.0) * 1000.0).round() as u32;
        unsafe {
            let _ = SetTimer(self.main_hwnd, TIMER_SLIDESHOW, ms, None);
        }
    }

    fn sync_smtc(&mut self) {
        if self.smtc.is_none() {
            return;
        }
        let has_prev = self.playlist.has_prev() || (self.config.loop_mode == LoopMode::All && self.playlist.items.len() > 1);
        let has_next = self.playlist.has_next() || (self.config.loop_mode == LoopMode::All && self.playlist.items.len() > 1);
        let is_audio = self.is_audio_mode();
        let (loaded, is_still_image, paused, eof_reached, time_pos, duration, media_title_opt) = match self.player.as_ref() {
            Some(p) => (
                p.state.loaded,
                p.state.is_still_image,
                p.state.paused,
                p.state.eof_reached,
                p.state.time_pos,
                p.state.duration,
                (!p.state.media_title.is_empty()).then_some(p.state.media_title.as_str()),
            ),
            None => (false, false, false, false, 0.0, 0.0, None),
        };
        let fallback_name;
        let title: &str = if is_audio && !self.audio_meta.title.is_empty() {
            self.audio_meta.title.as_str()
        } else if let Some(mt) = media_title_opt {
            mt
        } else {
            fallback_name = self
                .playlist
                .current()
                .and_then(|p| p.file_name())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            fallback_name.as_str()
        };
        let Some(smtc) = self.smtc.as_mut() else {
            return;
        };
        smtc.update_playback(
            loaded,
            is_still_image,
            paused,
            eof_reached,
            has_prev,
            has_next,
            time_pos,
            duration,
        );
        if loaded && !is_still_image {
            let artist = if is_audio { self.audio_meta.artist.as_str() } else { "" };
            let album = if is_audio { self.audio_meta.album.as_str() } else { "" };
            let cover = if is_audio { self.audio_meta.cover.as_ref() } else { None };
            smtc.update_metadata(is_audio, title, artist, album, cover);
        } else {
            smtc.clear();
        }
    }

    fn start_sleep_timer(&mut self, minutes: u32) {
        let mins = minutes.clamp(1, 480);
        self.config.sleep_timer_last_min = mins;
        self.restore_sleep_timer_side_effects();
        let dur = Duration::from_secs(mins as u64 * 60);
        self.sleep_timer = Some(SleepTimerRuntime {
            end_at: Instant::now() + dur,
            waiting_track_end: false,
            fade_origin_vol: None,
            loop_one_overridden: false,
            last_drawn_rem_sec: mins * 60,
        });
        unsafe {
            let _ = SetTimer(self.main_hwnd, TIMER_SLEEP_TICK, 100, None);
        }
        self.sync_sleep_timer_ui_state();
        self.schedule_config_save();
        let lang = self.config.ui_language;
        let msg = if is_en(lang) {
            format!("Sleep timer set for {} min", mins)
        } else {
            format!("スリープタイマーを {} 分後に設定しました", mins)
        };
        self.show_toast(msg);
        if self.ui.settings.open {
            self.draw_settings();
        }
    }

    fn restore_sleep_timer_side_effects(&mut self) {
        let (orig_vol, loop_ovr) = if let Some(st) = self.sleep_timer.as_mut() {
            let v = st.fade_origin_vol.take();
            let lo = st.loop_one_overridden;
            st.loop_one_overridden = false;
            (v, lo)
        } else {
            return;
        };
        if let Some(orig) = orig_vol {
            if !self.is_audio_volume_locked() {
                let max_v = self.config.volume_max;
                let v = orig.clamp(0.0, max_v);
                if let Some(p) = self.player.as_mut() {
                    p.set_volume_preserve_mute(v, max_v);
                }
                self.ui.anim.vol_display.set_target(v as f32);
            }
        }
        if loop_ovr {
            if let Some(p) = self.player.as_mut() {
                p.set_loop(self.config.loop_mode == LoopMode::One);
            }
        }
    }

    fn cancel_sleep_timer(&mut self, toast: bool) {
        if self.sleep_timer.is_none() {
            return;
        }
        self.restore_sleep_timer_side_effects();
        self.sleep_timer = None;
        unsafe {
            let _ = KillTimer(self.main_hwnd, TIMER_SLEEP_TICK);
        }
        self.sync_sleep_timer_ui_state();
        if toast {
            self.show_toast(self.t("スリープタイマーを解除しました", "Sleep timer canceled"));
        }
        if self.ui.settings.open {
            self.draw_settings();
        }
    }

    fn finish_sleep_timer_pause(&mut self) {
        self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
        if let Some(p) = self.player.as_mut() {
            if p.state.loaded && !p.state.is_still_image && !p.state.paused {
                p.set_paused(true);
            }
        }
        self.restore_sleep_timer_side_effects();
        self.sleep_timer = None;
        unsafe {
            let _ = KillTimer(self.main_hwnd, TIMER_SLEEP_TICK);
        }
        self.sync_sleep_timer_ui_state();
        self.update_vis_timer();
        self.update_sleep_inhibition();
        self.sync_smtc();
        self.wake_overlay();
        self.show_toast(self.t("スリープタイマーにより再生を一時停止しました", "Playback paused by sleep timer"));
        self.sync_floating_geometry_and_draw();
        if self.ui.settings.open {
            self.draw_settings();
        }
    }

    fn sync_sleep_timer_ui_state(&mut self) {
        if let Some(st) = self.sleep_timer.as_ref() {
            self.ui.settings.sleep_timer_active = true;
            self.ui.settings.sleep_timer_waiting_track_end = st.waiting_track_end;
            self.ui.settings.sleep_timer_remaining_sec = st
                .end_at
                .saturating_duration_since(Instant::now())
                .as_secs() as u32;
        } else {
            self.ui.settings.sleep_timer_active = false;
            self.ui.settings.sleep_timer_waiting_track_end = false;
            self.ui.settings.sleep_timer_remaining_sec = 0;
        }
    }

    fn on_sleep_timer_option_changed(&mut self) {
        let Some(st_copy) = self.sleep_timer.clone() else {
            return;
        };
        // If Finish-Track is turned OFF while already waiting for track end, pause immediately
        if st_copy.waiting_track_end && !self.config.sleep_timer_finish_track {
            self.finish_sleep_timer_pause();
            return;
        }
        // If fade-out was disabled or switched from direct-countdown fade to track-end wait, restore volume
        let should_restore_fade = !self.config.sleep_timer_fade_out
            || (!st_copy.waiting_track_end && self.config.sleep_timer_finish_track);
        if should_restore_fade {
            let orig = self.sleep_timer.as_mut().and_then(|s| s.fade_origin_vol.take());
            if let Some(v_orig) = orig {
                if !self.is_audio_volume_locked() {
                    let max_v = self.config.volume_max;
                    let v = v_orig.clamp(0.0, max_v);
                    if let Some(p) = self.player.as_mut() {
                        p.set_volume_preserve_mute(v, max_v);
                    }
                    self.ui.anim.vol_display.set_target(v as f32);
                }
            }
        }
    }

    fn on_sleep_timer_tick(&mut self) {
        let Some(st_copy) = self.sleep_timer.clone() else {
            unsafe {
                let _ = KillTimer(self.main_hwnd, TIMER_SLEEP_TICK);
            }
            return;
        };

        let now = Instant::now();
        let (is_playing_media, is_muted) = self
            .player
            .as_ref()
            .map(|p| (p.state.loaded && !p.state.is_still_image && !p.state.paused && !p.state.eof_reached, p.state.muted))
            .unwrap_or((false, false));
        let vol_locked = self.is_audio_volume_locked();

        if !st_copy.waiting_track_end {
            let rem_sec = st_copy.end_at.saturating_duration_since(now).as_secs_f64();
            if rem_sec > 0.0 {
                // Direct countdown fade-out only when Finish-Current-Track is OFF and not muted/locked
                if self.config.sleep_timer_fade_out
                    && !self.config.sleep_timer_finish_track
                    && is_playing_media
                    && !is_muted
                    && !vol_locked
                {
                    let fade_sec = self.config.sleep_timer_fade_sec.clamp(5, 120) as f64;
                    if rem_sec <= fade_sec {
                        self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
                        let still_audible = self
                            .player
                            .as_ref()
                            .map(|p| !p.state.paused && !p.state.muted)
                            .unwrap_or(false);
                        if still_audible {
                            let orig = if let Some(v) = st_copy.fade_origin_vol {
                                v
                            } else {
                                let cur = self.player.as_ref().map(|p| p.state.volume).unwrap_or(self.config.volume);
                                if let Some(st) = self.sleep_timer.as_mut() {
                                    st.fade_origin_vol = Some(cur);
                                }
                                cur
                            };
                            let target_v = compute_sleep_fade_volume(orig, rem_sec, fade_sec);
                            let max_v = self.config.volume_max;
                            if let Some(p) = self.player.as_mut() {
                                if (p.state.volume - target_v).abs() >= 0.2 {
                                    p.set_volume_preserve_mute(target_v, max_v);
                                    self.ui.anim.vol_display.set_target(target_v as f32);
                                }
                            }
                        }
                    }
                }
                let rem_u32 = rem_sec.ceil() as u32;
                let changed = self
                    .sleep_timer
                    .as_mut()
                    .map(|s| {
                        let c = s.last_drawn_rem_sec != rem_u32;
                        s.last_drawn_rem_sec = rem_u32;
                        c
                    })
                    .unwrap_or(false);
                self.sync_sleep_timer_ui_state();
                if changed && self.ui.settings.open && self.ui.settings.tab == SettingsTab::Playback {
                    self.draw_settings();
                }
                return;
            }

            // Timer expired!
            if self.config.sleep_timer_finish_track && is_playing_media {
                let need_loop_override = self.config.loop_mode == LoopMode::One;
                if let Some(st) = self.sleep_timer.as_mut() {
                    st.waiting_track_end = true;
                    st.loop_one_overridden = need_loop_override;
                }
                if need_loop_override {
                    if let Some(p) = self.player.as_mut() {
                        p.set_loop(false);
                    }
                }
                self.sync_sleep_timer_ui_state();
                self.show_toast(self.t(
                    "スリープタイマー満了：現在の曲の最後で一時停止します",
                    "Sleep timer reached: pausing at end of current track",
                ));
                if self.ui.settings.open && self.ui.settings.tab == SettingsTab::Playback {
                    self.draw_settings();
                }
                return;
            }
            self.finish_sleep_timer_pause();
            return;
        }

        // Waiting for current track to end: if playback already paused/ended, finalize immediately
        if !is_playing_media {
            self.finish_sleep_timer_pause();
            return;
        }
        // Guard against single-file loop re-arming during track-end wait (e.g., manual track change or mode switch)
        if self.player.as_ref().map(|p| p.state.loop_file).unwrap_or(false) {
            if let Some(st) = self.sleep_timer.as_mut() {
                st.loop_one_overridden = true;
            }
            if let Some(p) = self.player.as_mut() {
                p.set_loop(false);
            }
        }

        // Fade out gently at the end of the current track when both options are enabled (respecting mute/lock)
        if self.config.sleep_timer_fade_out && !is_muted && !vol_locked {
            let (time_pos, dur) = self
                .player
                .as_ref()
                .map(|p| (p.state.time_pos, p.state.duration))
                .unwrap_or((0.0, 0.0));
            let eff_end = if self.config.skip_silence_enabled && !self.silence_tail_suppressed {
                self.active_silence_bounds
                    .and_then(|b| b.trim_end)
                    .filter(|&te| te > 0.5 && te <= dur.max(te))
                    .unwrap_or(dur)
            } else {
                dur
            };
            if eff_end > 1.0 && time_pos.is_finite() {
                let track_rem = (eff_end - time_pos).max(0.0);
                if track_rem <= 0.08 {
                    self.finish_sleep_timer_pause();
                    return;
                }
                let eff_fade = compute_track_end_fade_sec(self.config.sleep_timer_fade_sec, eff_end);
                if track_rem <= eff_fade {
                    self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
                    let still_audible = self
                        .player
                        .as_ref()
                        .map(|p| !p.state.paused && !p.state.muted)
                        .unwrap_or(false);
                    if still_audible {
                        let orig = if let Some(v) = st_copy.fade_origin_vol {
                            v
                        } else {
                            let cur = self.player.as_ref().map(|p| p.state.volume).unwrap_or(self.config.volume);
                            if let Some(st) = self.sleep_timer.as_mut() {
                                st.fade_origin_vol = Some(cur);
                            }
                            cur
                        };
                        let target_v = compute_sleep_fade_volume(orig, track_rem, eff_fade);
                        let max_v = self.config.volume_max;
                        if let Some(p) = self.player.as_mut() {
                            if (p.state.volume - target_v).abs() >= 0.2 {
                                p.set_volume_preserve_mute(target_v, max_v);
                                self.ui.anim.vol_display.set_target(target_v as f32);
                            }
                        }
                    }
                }
            }
        }
    }

    fn prefetch_next_track_silence(&mut self) {
        let len = self.playlist.items.len();
        if len <= 1 {
            return;
        }
        let next_idx = if self.config.loop_mode == LoopMode::All {
            (self.playlist.index + 1) % len
        } else if self.playlist.index + 1 < len {
            self.playlist.index + 1
        } else {
            len
        };
        let Some(next_path) = self.playlist.items.get(next_idx).cloned() else {
            return;
        };
        let nkind = classify_path(&next_path);
        let n_sil = self.config.skip_silence_enabled && nkind == Some(MediaKind::Audio);
        let n_lufs = self.config.effective_loudness_norm_mode() == LoudnessNormMode::TrackLufs
            && matches!(nkind, Some(MediaKind::Audio) | Some(MediaKind::Video));
        if !n_sil && !n_lufs {
            return;
        }
        let nkey = SilenceCacheKey {
            path: next_path,
            threshold_db: self.config.skip_silence_threshold_db,
            min_ms: self.config.skip_silence_min_ms,
            want_silence: n_sil,
            want_loudness: n_lufs,
        };
        let sw = self
            .silence_worker
            .get_or_insert_with(|| SilenceWorker::new(Arc::clone(&self.mpv_api), self.main_hwnd));
        let _ = sw.request(self.silence_generation, nkey, false);
    }

    /// Pre-load Track-LUFS & silence resolver called BEFORE `mpv loadfile`:
    /// - 0ms on cache hit (prefetched / replayed tracks)
    /// - <1ms if file carries embedded ReplayGain / R128 track gain tags (already probed with sample rate)
    /// - Bounded fast scan for first-time untagged tracks so loudness applies cleanly from sample 0
    fn prepare_preload_silence_and_lufs(
        &mut self,
        path: &Path,
        kind: MediaKind,
        quick_rg: Option<(f64, Option<f64>)>,
        cold_start: bool,
    ) -> Option<f64> {
        self.silence_generation = self.silence_generation.wrapping_add(1);
        self.active_silence_bounds = None;
        self.silence_head_applied = false;
        self.silence_tail_suppressed = false;
        self.silence_tail_triggered = false;

        let want_silence = self.config.skip_silence_enabled && kind == MediaKind::Audio;
        let want_loudness = self.config.effective_loudness_norm_mode() == LoudnessNormMode::TrackLufs
            && matches!(kind, MediaKind::Audio | MediaKind::Video);
        if !want_silence && !want_loudness {
            return None;
        }

        let key = SilenceCacheKey {
            path: path.to_path_buf(),
            threshold_db: self.config.skip_silence_threshold_db,
            min_ms: self.config.skip_silence_min_ms,
            want_silence,
            want_loudness,
        };
        let gen = self.silence_generation;
        let sw = self
            .silence_worker
            .get_or_insert_with(|| SilenceWorker::new(Arc::clone(&self.mpv_api), self.main_hwnd));

        // 1. Instant 0ms read-only cache hit check (does NOT enqueue redundant decode work)
        if let Some(cached) = sw.lookup_cache(&key) {
            self.active_silence_bounds = Some(cached);
            self.prefetch_next_track_silence();
            if want_loudness {
                return cached.integrated_lufs.map(|lufs| {
                    compute_track_lufs_gain_db(
                        lufs,
                        cached.sample_peak_dbfs,
                        self.config.loudness_target_lufs as f64,
                        self.config.audio_limiter_enabled,
                    )
                });
            }
            return None;
        }

        // 2. If Track-LUFS is wanted, use <1ms embedded ReplayGain / R128 tag if present.
        // If REPLAYGAIN_TRACK_PEAK is missing and limiter is OFF with a positive boost, clamp initial
        // gain to <= 0 dB to avoid unverified clipping and measure exact peak asynchronously.
        if want_loudness {
            if let Some((rg_lufs, rg_peak)) = quick_rg {
                let (init_gain, needs_peak_scan) = resolve_quick_rg_track_lufs(
                    rg_lufs,
                    rg_peak,
                    self.config.loudness_target_lufs as f64,
                    self.config.audio_limiter_enabled,
                );
                if want_silence || needs_peak_scan {
                    let _ = sw.request(gen, key, true);
                }
                self.prefetch_next_track_silence();
                return Some(init_gain);
            }
            // 3. First-time untagged track: keep main-thread wait short (<= 50ms) so UI remains
            // immediately responsive after ShowWindow; late results apply seamlessly via WM_APP_SILENCE_READY.
            let wait_ms = if cold_start { 50 } else { 40 };
            if let Some(bounds) = sw.request_and_wait_bounded(gen, key, wait_ms) {
                self.active_silence_bounds = Some(bounds);
                self.prefetch_next_track_silence();
                return bounds.integrated_lufs.map(|lufs| {
                    compute_track_lufs_gain_db(
                        lufs,
                        bounds.sample_peak_dbfs,
                        self.config.loudness_target_lufs as f64,
                        self.config.audio_limiter_enabled,
                    )
                });
            }
        } else {
            let _ = sw.request(gen, key, true);
        }
        self.prefetch_next_track_silence();
        None
    }

    fn request_silence_analysis_for_current(&mut self, path: &Path) {
        self.silence_generation = self.silence_generation.wrapping_add(1);
        self.active_silence_bounds = None;
        self.silence_head_applied = false;
        self.silence_tail_suppressed = false;
        self.silence_tail_triggered = false;
        let path_str = path.to_string_lossy();
        let kind = self
            .player
            .as_ref()
            .filter(|p| p.state.loaded && p.state.file_path == path_str.as_ref())
            .map(|p| p.state.media_kind)
            .or_else(|| classify_path(path));
        let want_silence = self.config.skip_silence_enabled && kind == Some(MediaKind::Audio);
        let want_loudness = self.config.effective_loudness_norm_mode() == LoudnessNormMode::TrackLufs
            && matches!(kind, Some(MediaKind::Audio) | Some(MediaKind::Video));
        if !want_silence && !want_loudness {
            return;
        }
        let key = SilenceCacheKey {
            path: path.to_path_buf(),
            threshold_db: self.config.skip_silence_threshold_db,
            min_ms: self.config.skip_silence_min_ms,
            want_silence,
            want_loudness,
        };
        let sw = self
            .silence_worker
            .get_or_insert_with(|| SilenceWorker::new(Arc::clone(&self.mpv_api), self.main_hwnd));
        let cached_hit = sw.request(self.silence_generation, key, true);
        self.prefetch_next_track_silence();
        if let Some(cached) = cached_hit {
            self.active_silence_bounds = Some(cached);
            if want_loudness {
                self.apply_track_lufs_from_bounds(cached);
            }
        }
    }

    fn apply_track_lufs_from_bounds(&mut self, bounds: SilenceBounds) {
        if self.config.effective_loudness_norm_mode() != LoudnessNormMode::TrackLufs {
            return;
        }
        let gain_opt = bounds.integrated_lufs.map(|lufs| {
            compute_track_lufs_gain_db(
                lufs,
                bounds.sample_peak_dbfs,
                self.config.loudness_target_lufs as f64,
                self.config.audio_limiter_enabled,
            )
        });
        if let Some(p) = self.player.as_mut() {
            p.set_track_lufs_gain_db(gain_opt, &self.config);
        }
        self.refresh_audio_signal_path();
        if self.ui.settings.open && self.ui.settings.tab == SettingsTab::Audio {
            self.dirty_settings = true;
        }
    }

    fn capture_mode_playback_state(&self, prev_slot: Option<ModePlaybackState>) -> ModePlaybackState {
        let (vol, muted) = if let Some((ov, om)) = self.saved_pre_lock_volume {
            (ov, om)
        } else if let Some(fade) = self.audio_micro_fade {
            let m = match fade.kind {
                MicroFadeKind::FadeOutMute => true,
                MicroFadeKind::FadeInUnmute => false,
                _ => self.player.as_ref().map(|p| p.state.muted).unwrap_or(self.config.muted),
            };
            (fade.restore_vol, m)
        } else if let Some(fade_orig) = self.sleep_timer.as_ref().and_then(|s| s.fade_origin_vol) {
            let m = self.player.as_ref().map(|p| p.state.muted).unwrap_or(self.config.muted);
            (fade_orig, m)
        } else if let Some(p) = self.player.as_ref() {
            (p.state.volume, p.state.muted)
        } else {
            (self.config.volume, self.config.muted)
        };
        let speed = if self.is_audio_speed_locked() {
            prev_slot.map(|s| s.playback_speed).unwrap_or(1.0)
        } else if let Some(orig) = self.hold_speed_origin {
            orig
        } else {
            self.player.as_ref().map(|p| p.state.speed).unwrap_or(1.0)
        };
        ModePlaybackState {
            volume: vol,
            muted,
            shuffle: self.config.shuffle,
            loop_mode: self.config.loop_mode,
            end_action: self.config.end_action,
            playback_speed: speed,
        }
        .sanitized(self.config.volume_max)
    }

    fn apply_mode_playback_state(&mut self, st: ModePlaybackState) {
        let st = st.sanitized(self.config.volume_max);
        self.config.volume = st.volume;
        self.config.muted = st.muted;
        self.config.shuffle = st.shuffle;
        self.config.loop_mode = st.loop_mode;
        self.config.end_action = st.end_action;
        self.config.loop_file = st.loop_mode == LoopMode::One;
        self.playlist.set_shuffle(st.shuffle);

        let max_v = self.config.volume_max;
        let vol_locked = self.is_audio_volume_locked();
        let spd_locked = self.is_audio_speed_locked();
        let waiting_sleep = self
            .sleep_timer
            .as_ref()
            .map(|s| s.waiting_track_end)
            .unwrap_or(false);

        if vol_locked {
            self.saved_pre_lock_volume = Some((st.volume, st.muted));
        } else {
            if let Some(p) = self.player.as_mut() {
                p.set_volume_preserve_mute(st.volume, max_v);
                p.set_mute(st.muted);
            }
            self.ui.anim.vol_display.set_target(st.volume as f32);
        }
        if waiting_sleep && st.loop_mode == LoopMode::One {
            if let Some(s) = self.sleep_timer.as_mut() {
                s.loop_one_overridden = true;
            }
            if let Some(p) = self.player.as_mut() {
                p.set_loop(false);
            }
        } else {
            if waiting_sleep {
                if let Some(s) = self.sleep_timer.as_mut() {
                    s.loop_one_overridden = false;
                }
            }
            if let Some(p) = self.player.as_mut() {
                p.set_loop(st.loop_mode == LoopMode::One);
            }
        }
        if !spd_locked {
            if let Some(p) = self.player.as_mut() {
                p.set_speed(st.playback_speed);
            }
        }
        self.update_vis_timer();
        if self.ui.settings.open {
            self.seed_settings_controls();
            self.dirty_settings = true;
        }
    }

    fn sync_active_playback_state_to_config(&mut self) {
        if let Some(p) = self.player.as_ref() {
            if self.config.remember_volume {
                if let Some((orig_vol, orig_muted)) = self.saved_pre_lock_volume {
                    self.config.volume = orig_vol;
                    self.config.muted = orig_muted;
                } else if let Some(fade) = self.audio_micro_fade {
                    self.config.volume = fade.restore_vol;
                    self.config.muted = match fade.kind {
                        MicroFadeKind::FadeOutMute => true,
                        MicroFadeKind::FadeInUnmute => false,
                        _ => p.state.muted,
                    };
                } else if let Some(fade_orig) = self.sleep_timer.as_ref().and_then(|s| s.fade_origin_vol) {
                    self.config.volume = fade_orig;
                    self.config.muted = p.state.muted;
                } else {
                    self.config.volume = p.state.volume;
                    self.config.muted = p.state.muted;
                }
            }
            if !self
                .sleep_timer
                .as_ref()
                .map(|s| s.loop_one_overridden)
                .unwrap_or(false)
            {
                self.config.loop_file = p.state.loop_file;
            }
        }
        if self.config.separate_mode_playback_state {
            if let Some(is_aud) = self.last_active_media_mode {
                let prev_slot = if is_aud {
                    self.config.audio_mode_state
                } else {
                    self.config.video_mode_state
                };
                let snap = self.capture_mode_playback_state(prev_slot);
                if is_aud {
                    self.config.audio_mode_state = Some(snap);
                } else {
                    self.config.video_mode_state = Some(snap);
                }
            }
        }
    }

    fn on_playback_speed_changed(&mut self, _speed: f64) {
        if self.config.separate_mode_playback_state {
            if let Some(is_aud) = self.last_active_media_mode {
                let prev_slot = if is_aud {
                    self.config.audio_mode_state
                } else {
                    self.config.video_mode_state
                };
                let snap = self.capture_mode_playback_state(prev_slot);
                if is_aud {
                    self.config.audio_mode_state = Some(snap);
                } else {
                    self.config.video_mode_state = Some(snap);
                }
            }
            self.schedule_config_save();
        }
    }

    fn is_dsp_bypassed(&self) -> bool {
        self.config.bit_perfect_mode.is_active()
            || self
                .player
                .as_ref()
                .map(|p| p.active_audio_mode() == crate::player::ActiveAudioMode::DsdDop)
                .unwrap_or(false)
    }

    fn sync_mode_playback_state_for_kind(&mut self, kind: MediaKind) {
        if kind == MediaKind::Image {
            return;
        }
        let target_is_audio = kind == MediaKind::Audio;
        let prev_mode = self.last_active_media_mode;
        self.last_active_media_mode = Some(target_is_audio);
        if !self.config.separate_mode_playback_state {
            return;
        }
        if let Some(prev_is_audio) = prev_mode {
            if prev_is_audio == target_is_audio {
                return;
            }
            // Save outgoing mode state before switching
            let prev_slot = if prev_is_audio {
                self.config.audio_mode_state
            } else {
                self.config.video_mode_state
            };
            let snap = self.capture_mode_playback_state(prev_slot);
            if prev_is_audio {
                self.config.audio_mode_state = Some(snap);
            } else {
                self.config.video_mode_state = Some(snap);
            }
            // Restore target mode state if previously stored; otherwise snapshot current as its initial state
            let next_opt = if target_is_audio {
                self.config.audio_mode_state
            } else {
                self.config.video_mode_state
            };
            if let Some(next_st) = next_opt {
                self.apply_mode_playback_state(next_st);
            } else {
                let init_snap = self.capture_mode_playback_state(None);
                if target_is_audio {
                    self.config.audio_mode_state = Some(init_snap);
                } else {
                    self.config.video_mode_state = Some(init_snap);
                }
            }
            self.schedule_config_save();
        } else {
            // First media load in this session: if target mode already has saved state, restore it
            let saved_opt = if target_is_audio {
                self.config.audio_mode_state
            } else {
                self.config.video_mode_state
            };
            if let Some(st) = saved_opt {
                self.apply_mode_playback_state(st);
            } else {
                let init_snap = self.capture_mode_playback_state(None);
                if target_is_audio {
                    self.config.audio_mode_state = Some(init_snap);
                } else {
                    self.config.video_mode_state = Some(init_snap);
                }
            }
        }
    }

    fn try_apply_leading_silence_skip(&mut self) {
        if !self.config.skip_silence_enabled || self.silence_head_applied {
            return;
        }
        let Some(bounds) = self.active_silence_bounds else {
            return;
        };
        let Some(ts) = bounds.trim_start else {
            self.silence_head_applied = true;
            return;
        };
        if let Some(p) = self.player.as_mut() {
            if p.state.loaded
                && p.state.media_kind == MediaKind::Audio
                && !p.state.is_still_image
                && p.state.time_pos < ts - 0.08
            {
                self.silence_head_applied = true;
                p.seek_absolute(ts);
            } else if p.state.loaded {
                self.silence_head_applied = true;
            }
        }
    }

    fn effective_track_start_sec(&self) -> f64 {
        let is_audio = self
            .player
            .as_ref()
            .map(|p| p.state.media_kind == MediaKind::Audio)
            .unwrap_or(false);
        if self.config.skip_silence_enabled && is_audio {
            self.active_silence_bounds
                .and_then(|b| b.trim_start)
                .filter(|t| t.is_finite() && *t > 0.0)
                .unwrap_or(0.0)
        } else {
            0.0
        }
    }

    fn mark_manual_seek(&mut self, approx_target_sec: Option<f64>) {
        self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
        if let Some(p) = self.player.as_mut() {
            p.disarm_initial_ao_reload_rewind();
        }
        self.silence_head_applied = true;
        if let (Some(target), Some(te)) = (
            approx_target_sec,
            self.active_silence_bounds.and_then(|b| b.trim_end),
        ) {
            if target >= te - 0.5 {
                self.silence_tail_suppressed = true;
            } else {
                self.silence_tail_suppressed = false;
                self.silence_tail_triggered = false;
            }
        }
    }

    fn handle_track_end_or_tail_skip(&mut self, from_tail_silence: bool) -> bool {
        if self
            .sleep_timer
            .as_ref()
            .map(|s| s.waiting_track_end)
            .unwrap_or(false)
        {
            self.finish_sleep_timer_pause();
            return true;
        }
        self.update_vis_timer();
        if self.config.loop_mode == LoopMode::One {
            if from_tail_silence {
                let start_pos = self
                    .active_silence_bounds
                    .and_then(|b| b.trim_start)
                    .unwrap_or(0.0);
                // Keep `silence_tail_triggered = true` until `TimeChanged` observes position < trim_end - 0.5s
                if let Some(p) = self.player.as_mut() {
                    p.seek_absolute(start_pos);
                    p.set_paused(false);
                }
            }
            return false;
        }
        if self.config.loop_mode == LoopMode::All {
            if self.playlist.items.len() > 1 {
                self.next_file_continuous();
            } else if let Some(p) = self.player.as_mut() {
                if from_tail_silence {
                    let start_pos = self
                        .active_silence_bounds
                        .and_then(|b| b.trim_start)
                        .unwrap_or(0.0);
                    p.seek_absolute(start_pos);
                    p.set_paused(false);
                } else {
                    p.restart_from_start();
                }
            }
            return false;
        }
        if self.config.end_action == EndAction::NextFile && self.playlist.has_next() {
            self.next_file_continuous();
            return false;
        }
        if let Some(p) = self.player.as_mut() {
            p.set_audio_wait_open(Player::AUDIO_WAIT_OPEN_COLD);
            if from_tail_silence {
                p.set_paused(true);
            }
        }
        self.wake_overlay();
        true
    }

    fn cancel_audio_micro_fade(&mut self, mode: MicroFadeCancelMode) {
        let Some(fade) = self.audio_micro_fade.take() else {
            return;
        };
        let max_v = self.config.volume_max;
        let (commit_pause, commit_mute, restore_vol) = resolve_micro_fade_cancel(fade.kind, mode);
        if let Some(p) = self.player.as_mut() {
            if commit_pause && !p.state.paused {
                p.set_paused(true);
            }
            if commit_mute && !p.state.muted {
                p.set_mute(true);
            }
            if restore_vol && !p.is_volume_locked_100() {
                let v = fade.restore_vol.clamp(0.0, max_v);
                p.set_micro_fade_volume(false, v, max_v);
                self.ui.anim.vol_display.set_target(v as f32);
            } else {
                p.set_micro_fade_volume(false, p.state.volume, max_v);
            }
        }
        if commit_mute {
            self.config.muted = true;
        }
        if commit_pause || commit_mute {
            self.update_vis_timer();
            self.sync_smtc();
            self.dirty_main = true;
        }
    }

    fn apply_audio_volume_lock(&mut self, lock_100: bool, warn_if_boost: bool) {
        let micro_orig = self.audio_micro_fade.map(|f| f.restore_vol);
        self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
        if lock_100 {
            self.release_hold_speed();
            let newly_locked = self.saved_pre_lock_volume.is_none();
            // If sleep fade or micro-fade was in progress, preserve the true pre-fade original volume
            let sleep_orig = self
                .sleep_timer
                .as_mut()
                .and_then(|s| s.fade_origin_vol.take());
            let mut paused_for_safety = false;
            if let Some(p) = self.player.as_mut() {
                let eff_max = self.config.volume_max.max(100.0);
                let prev_vol = micro_orig.or(sleep_orig).unwrap_or(p.state.volume);
                let prev_muted = p.state.muted;
                if newly_locked {
                    self.saved_pre_lock_volume = Some((prev_vol, prev_muted));
                }
                if newly_locked
                    && warn_if_boost
                    && p.state.loaded
                    && !p.state.is_still_image
                    && !p.state.paused
                    && (prev_vol < 99.5 || prev_muted)
                {
                    p.set_paused(true);
                    paused_for_safety = true;
                }
                if (p.state.volume - 100.0).abs() > 0.05 {
                    p.set_volume(100.0, eff_max);
                }
                if p.state.muted {
                    p.set_mute(false);
                }
            }
            self.ui.anim.vol_display.set_target(100.0);
            if paused_for_safety {
                self.show_toast(self.t(
                    "厳密ビットパーフェクト／DoP のため一時停止し音量を 100% に固定しました（DAC側で調整してください）",
                    "Paused for safety: volume locked to 100% for Strict Bit-Perfect / DoP (adjust on your DAC)",
                ));
            }
        } else if let Some((orig_vol, orig_muted)) = self.saved_pre_lock_volume.take() {
            let max_v = self.config.volume_max;
            let restore_vol = orig_vol.clamp(0.0, max_v);
            if let Some(p) = self.player.as_mut() {
                p.set_micro_fade_volume(false, restore_vol, max_v);
                p.set_volume_preserve_mute(restore_vol, max_v);
                p.set_mute(orig_muted);
            }
            self.ui.anim.vol_display.set_target(restore_vol as f32);
        }
    }

    fn flush_pending_eq_apply(&mut self) {
        if self.pending_eq_apply_at.take().is_some() {
            self.sync_audio_pipeline_live(false, false);
        }
    }

    fn refresh_audio_signal_path(&mut self) {
        if let Some(p) = self.player.as_ref() {
            self.ui.settings.audio_signal_path = p.query_audio_signal_path(&self.config);
        }
    }

    fn sync_audio_pipeline_live(&mut self, allow_ao_reload: bool, warn_on_vol_lock: bool) {
        let policy = if allow_ao_reload {
            AoReloadPolicy::ReloadKeepPosition
        } else {
            AoReloadPolicy::NoReload
        };
        self.sync_audio_pipeline_with_policy(policy, warn_on_vol_lock);
    }

    fn sync_audio_pipeline_with_policy(
        &mut self,
        reload_policy: AoReloadPolicy,
        warn_on_vol_lock: bool,
    ) {
        let was_speed_locked = self.is_audio_speed_locked();
        let outcome = if let Some(p) = self.player.as_mut() {
            Some(p.sync_audio_pipeline(&self.config, reload_policy))
        } else {
            None
        };
        if let Some(out) = outcome {
            if out.reloaded_ao {
                self.visualizer.invalidate_meter();
            }
            self.apply_audio_volume_lock(out.lock_volume_100, warn_on_vol_lock);
            if was_speed_locked && !out.lock_speed_1x && self.config.separate_mode_playback_state {
                if let Some(is_aud) = self.last_active_media_mode {
                    let stored_spd = if is_aud {
                        self.config.audio_mode_state.map(|s| s.playback_speed)
                    } else {
                        self.config.video_mode_state.map(|s| s.playback_speed)
                    };
                    if let Some(spd) = stored_spd {
                        if let Some(p) = self.player.as_mut() {
                            p.set_speed(spd);
                        }
                    }
                }
            }
        }
        self.refresh_audio_signal_path();
        self.refresh_media_info_if_open();
    }

    fn is_audio_volume_locked(&self) -> bool {
        self.player
            .as_ref()
            .map(|p| p.is_volume_locked_100())
            .unwrap_or(false)
    }

    fn is_audio_speed_locked(&self) -> bool {
        self.player
            .as_ref()
            .map(|p| p.is_speed_locked_1x())
            .unwrap_or(false)
    }

    fn apply_full_config_live(&mut self) {
        let mut imported_mode_speed: Option<f64> = None;
        if self.config.separate_mode_playback_state {
            if let Some(is_aud) = self.last_active_media_mode {
                let slot = if is_aud {
                    self.config.audio_mode_state
                } else {
                    self.config.video_mode_state
                };
                if let Some(st) = slot {
                    let st = st.sanitized(self.config.volume_max);
                    self.config.volume = st.volume;
                    self.config.muted = st.muted;
                    self.config.shuffle = st.shuffle;
                    self.config.loop_mode = st.loop_mode;
                    self.config.end_action = st.end_action;
                    self.config.loop_file = st.loop_mode == LoopMode::One;
                    imported_mode_speed = Some(st.playback_speed);
                }
            }
        }
        self.playlist.set_sort(self.config.playlist_sort_by, self.config.playlist_sort_asc);
        self.playlist.set_shuffle(self.config.shuffle);
        self.visualizer.set_process_loopback(self.config.process_loopback);
        self.visualizer.set_loopback_needed(false);
        self.ui.settings.audio_device_dropdown_open = false;
        self.ui.settings.audio_device_dropdown_scroll = 0.0;
        self.ui.settings.accent_picker_open = self.config.accent_color == AccentColor::Custom;
        {
            let (cr, cg, cb) = (
                self.config.custom_accent_rgb[0] as f32 / 255.0,
                self.config.custom_accent_rgb[1] as f32 / 255.0,
                self.config.custom_accent_rgb[2] as f32 / 255.0,
            );
            let (ch, _, _) = rgb_to_hsv(cr, cg, cb);
            self.ui.settings.accent_hue = ch;
        }
        self.active_silence_bounds = None;
        self.silence_head_applied = false;
        self.silence_tail_suppressed = false;
        self.silence_tail_triggered = false;
        self.canvas_bg_key = None;
        WIN_FLAGS.with(|f| f.always_on_top.set(self.config.always_on_top));

        let waiting_sleep = self
            .sleep_timer
            .as_ref()
            .map(|s| s.waiting_track_end)
            .unwrap_or(false);
        let want_loop = self.config.loop_mode == LoopMode::One || self.config.loop_file;
        let max_v = self.config.volume_max;
        let cfg_vol = self.config.volume.clamp(0.0, max_v);
        let cfg_muted = self.config.muted;
        self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
        let is_track_lufs = self.config.effective_loudness_norm_mode() == LoudnessNormMode::TrackLufs;
        if let Some(p) = self.player.as_mut() {
            p.reset_audio_fallbacks();
            p.set_volume_curve(self.config.volume_curve, max_v);
            p.set_volume_max(max_v);
            if self.saved_pre_lock_volume.is_some() {
                self.saved_pre_lock_volume = Some((cfg_vol, cfg_muted));
            } else {
                p.set_volume_preserve_mute(cfg_vol, max_v);
                p.set_mute(cfg_muted);
                self.ui.anim.vol_display.set_target(cfg_vol as f32);
            }
            if waiting_sleep && want_loop {
                if let Some(st) = self.sleep_timer.as_mut() {
                    st.loop_one_overridden = true;
                }
                p.set_loop(false);
            } else {
                if waiting_sleep {
                    if let Some(st) = self.sleep_timer.as_mut() {
                        st.loop_one_overridden = false;
                    }
                }
                p.set_loop(want_loop);
            }
            if !is_track_lufs {
                p.set_track_lufs_gain_db(None, &self.config);
            }
            p.apply_quality_profile(self.config.quality_profile);
            p.set_hwdec(self.config.hwdec_enabled);
            p.set_audio_pitch_correction(self.config.audio_pitch_correction);
            p.set_audio_device(&self.config.audio_device);
            p.apply_video_color_all(&self.config);
            p.set_hr_seek(self.config.hr_seek);
            p.set_sub_scale(self.config.sub_scale);
            p.set_sub_auto_load(self.config.sub_auto_load);
        }
        self.sync_audio_pipeline_live(true, true);
        if let Some(spd) = imported_mode_speed {
            if !self.is_audio_speed_locked() {
                if let Some(p) = self.player.as_mut() {
                    p.set_speed(spd);
                }
            }
        }
        if self.config.skip_silence_enabled || is_track_lufs {
            if let Some(cur) = self.playlist.current().cloned() {
                self.request_silence_analysis_for_current(&cur);
            }
        }
        self.on_sleep_timer_option_changed();
        if let Some(smtc) = self.smtc.as_mut() {
            smtc.set_enabled(self.config.smtc_enabled);
        }
        self.sync_smtc();
        self.sync_accent_color();
        self.apply_glass_style_all();
        self.sync_z_order_all();
        self.update_vis_timer();
        self.seed_settings_controls();
        if self.slideshow_active {
            self.set_slideshow(true);
        }
        if self.in_audio_layout() || !self.is_loaded() {
            self.draw_main_window();
        } else if self.is_unified_video() {
            self.draw_video_canvas(false);
        }
        if self.ui.playlist_panel.open {
            self.draw_playlist_panel();
        }
        if self.ui.info_panel.open {
            self.ui.info_panel.snapshot = self.build_media_info_snapshot();
            self.draw_info_panel();
        }
        if self.ui.settings.open {
            self.draw_settings();
        }
        self.ensure_anim_timer();
    }

    #[inline]
    fn is_unified_video(&self) -> bool {
        self.player.as_ref().map(|p| p.is_d3d11_render()).unwrap_or(false)
    }

    fn playback(&self) -> crate::player::PlaybackState {
        self.player
            .as_ref()
            .map(|p| p.state.clone())
            .unwrap_or_default()
    }

    fn dpi_scale(&self) -> f32 {
        dpi_scale_for(self.main_hwnd)
    }

    fn client_size(&self) -> (i32, i32) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.main_hwnd, &mut rc);
        }
        ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1))
    }

    fn client_screen_origin(&self) -> POINT {
        let mut pt = POINT { x: 0, y: 0 };
        unsafe {
            let _ = ClientToScreen(self.main_hwnd, &mut pt);
        }
        pt
    }

    fn is_maximized(&self) -> bool {
        unsafe { IsZoomed(self.main_hwnd).as_bool() }
    }

    fn is_minimized(&self) -> bool {
        unsafe { IsIconic(self.main_hwnd).as_bool() }
    }

    fn is_fullscreen(&self) -> bool {
        WIN_FLAGS.with(|f| f.fullscreen.get())
    }

    fn in_audio_layout(&self) -> bool {
        WIN_FLAGS.with(|f| f.in_audio_layout.get())
    }

    fn is_loaded(&self) -> bool {
        self.player.as_ref().map(|p| p.state.loaded).unwrap_or(false)
    }

    fn is_audio_mode(&self) -> bool {
        self.player
            .as_ref()
            .map(|p| p.state.loaded && p.state.media_kind == MediaKind::Audio)
            .unwrap_or(false)
    }

    fn is_still_image(&self) -> bool {
        self.player
            .as_ref()
            .map(|p| p.state.loaded && p.state.is_still_image)
            .unwrap_or(false)
    }

    fn audio_window_size_px(&self) -> (i32, i32) {
        let s = self.dpi_scale();
        let min_w = (AUDIO_WIN_W as f32 * s).round() as i32;
        let min_h = (AUDIO_WIN_H as f32 * s).round() as i32;
        (
            self.config.audio_window_w.max(min_w),
            self.config.audio_window_h.max(min_h),
        )
    }

    fn set_cursor_hidden(&mut self, hide: bool) {
        if self.cursor_hidden == hide {
            return;
        }
        self.cursor_hidden = hide;
        unsafe {
            let _ = ShowCursor(!hide);
        }
    }

    fn is_wavy_active(&self) -> bool {
        self.config.wavy_seekbar
            && self.is_loaded()
            && !self.is_still_image()
            && self
                .player
                .as_ref()
                .map(|p| !p.state.paused && !p.state.eof_reached)
                .unwrap_or(false)
            && (self.in_audio_layout() || self.ui.overlay_visible || self.ui.anim.overlay_alpha.value > 0.01)
    }

    fn is_audio_vis_active(&self) -> bool {
        self.is_audio_mode()
            && self.config.audio_visualizer
            && !self.is_minimized()
            && self
                .player
                .as_ref()
                .map(|p| !p.state.paused && !p.state.eof_reached && !p.state.muted && p.state.volume > 0.05)
                .unwrap_or(false)
    }

    fn is_audio_vis_decaying(&self) -> bool {
        self.in_audio_layout()
            && self.config.audio_visualizer
            && !self.is_minimized()
            && self.visualizer.has_visual_energy()
    }

    fn current_monitor_work_area(&self) -> RECT {
        monitor_work_for_window(self.main_hwnd)
    }

    fn current_monitor_full_area(&self) -> RECT {
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            let hmon = MonitorFromWindow(self.main_hwnd, MONITOR_DEFAULTTONEAREST);
            let _ = GetMonitorInfoW(hmon, &mut mi);
        }
        mi.rcMonitor
    }

    fn owned_windows(&self) -> [HWND; 10] {
        [
            self.top_title_hwnd,
            self.top_chrome_hwnd,
            self.bottom_hwnd,
            self.thumb_hwnd,
            self.toast_hwnd,
            self.menu_hwnd,
            self.submenu_hwnd,
            self.settings_hwnd,
            self.playlist_hwnd,
            self.info_hwnd,
        ]
    }

    fn sync_z_order_all(&self) {
        let z = if self.config.always_on_top || self.ui.pip_active { HWND_TOPMOST } else { HWND_NOTOPMOST };
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        unsafe {
            let _ = SetWindowPos(self.main_hwnd, z, 0, 0, 0, 0, flags);
            for h in self.owned_windows() {
                let _ = SetWindowPos(h, z, 0, 0, 0, 0, flags);
            }
        }
    }

    /// Fast move-only repositioning via BeginDeferWindowPos (zero D2D redraws during window drag!).
    fn reposition_floating_windows_only(&mut self) {
        if self.ui.context_menu.is_some() {
            self.close_menus();
        }
        if self.ui.seek_hover.active || self.ui.anim.thumb_alpha.value > 0.01 {
            self.ui.seek_hover.active = false;
            self.ui.anim.thumb_alpha.snap(0.0);
            self.ui.anim.thumb_x_seeded = false;
            unsafe {
                let _ = ShowWindow(self.thumb_hwnd, SW_HIDE);
            }
        }
        if self.is_minimized() {
            return;
        }
        let (cw, ch) = self.client_size();
        let s = self.dpi_scale();
        let origin = self.client_screen_origin();
        let dx = origin.x - self.last_main_origin.x;
        let dy = origin.y - self.last_main_origin.y;
        self.last_main_origin = origin;

        if self.ui.toast_render_text().is_some() {
            let mut tr = RECT::default();
            if unsafe { GetWindowRect(self.toast_hwnd, &mut tr) }.is_ok() {
                let tw = (tr.right - tr.left).max(1);
                let th = (tr.bottom - tr.top).max(1);
                let tx = origin.x + (cw - tw) / 2;
                let ty = if self.in_audio_layout() {
                    origin.y - th - (8.0 * s).round() as i32
                } else {
                    origin.y + (58.0 * s).round() as i32
                };
                let work = self.current_monitor_work_area();
                let (cx, cy) = clamp_rect_to_work(tx, ty, tw, th, work);
                unsafe {
                    let _ = SetWindowPos(self.toast_hwnd, HWND::default(), cx, cy, 0, 0, SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE);
                }
            }
        }

        // Keep backdrop screen rect aligned 1:1 with the moved canvas_hwnd / video_hwnd in fallback modes
        if dx != 0 || dy != 0 {
            self.res.shift_backdrop_rect(dx, dy);
        }

        if !self.is_loaded() || self.in_audio_layout() || self.is_unified_video() {
            return;
        }
        if (!self.ui.overlay_visible && self.ui.anim.overlay_alpha.value <= 0.01) || self.ui.settings.open {
            return;
        }
        let lw = cw as f32 / s;

        let chrome_lw = top_chrome_pill_width(self.is_loaded() && !self.in_audio_layout() && !self.is_still_image());
        let slide = self.ui.anim.overlay_slide.value;
        let pad_top = 12.0_f32 - slide * 7.0;
        let pad_side = 14.0_f32;
        let chrome_px_w = (chrome_lw * s).round() as i32;
        let chrome_x = origin.x + cw - chrome_px_w - (pad_side * s).round() as i32;
        let top_y = origin.y + (pad_top * s).round() as i32;
        let title_x = origin.x + (pad_side * s).round() as i32;

        let is_still = self.is_still_image();
        let max_bar_lw = (lw - 28.0).max(200.0);
        let (bar_lw, bar_lh) = if is_still {
            (max_bar_lw.min(580.0), 46.0_f32)
        } else {
            (max_bar_lw.min(1080.0), 76.0_f32)
        };
        let bar_px_w = (bar_lw * s).round() as i32;
        let bar_px_h = (bar_lh * s).round() as i32;
        let bar_x = origin.x + (cw - bar_px_w) / 2;
        let bar_y = origin.y + ch - bar_px_h - ((16.0 - slide * 9.0) * s).round() as i32;
        self.last_drawn_bar_x = bar_x;
        self.last_drawn_bar_y = bar_y;
        self.last_drawn_bar_w = bar_px_w;

        let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE;
        unsafe {
            if let Ok(hdwp) = BeginDeferWindowPos(3) {
                if let Ok(hdwp) = DeferWindowPos(hdwp, self.top_title_hwnd, HWND::default(), title_x, top_y, 0, 0, flags) {
                    if let Ok(hdwp) = DeferWindowPos(hdwp, self.top_chrome_hwnd, HWND::default(), chrome_x, top_y, 0, 0, flags) {
                        if let Ok(hdwp) = DeferWindowPos(hdwp, self.bottom_hwnd, HWND::default(), bar_x, bar_y, 0, 0, flags) {
                            let _ = EndDeferWindowPos(hdwp);
                        }
                    }
                }
            }
        }
    }

    fn ensure_canvas_layer0(&mut self, pw: u32, ph: u32) {
        let loaded = self.is_loaded();
        let cover_id = if loaded {
            self.audio_meta.cover.as_ref().map(|c| c.id).unwrap_or(0)
        } else {
            0
        };
        // Smooth Empty-state background is rendered on GPU (capped at 640px for low-power 60fps animation)
        let (gw, gh) = if !loaded {
            let max_dim = pw.max(ph).max(1) as f32;
            let scale = (640.0 / max_dim).min(1.0);
            let q = |v: u32| (((v.max(1) as f32 * scale) / 16.0).round() as u32 * 16).clamp(64, 640);
            (q(pw), q(ph))
        } else {
            (pw.max(1), ph.max(1))
        };
        if !loaded {
            if self.loading_file {
                let key = (false, gw, gh, 0, self.config.ui_theme, EmptyBgStyle::SolidDark);
                if self.canvas_bg_key == Some(key) && self.res.has_valid_canvas() {
                    return;
                }
                if self.res.render_empty_bg_to_canvas(
                    gw,
                    gh,
                    0.0,
                    EmptyBgStyle::SolidDark,
                    self.config.ui_theme,
                ) {
                    self.canvas_bg_key = Some(key);
                }
                return;
            }
            if self.config.empty_bg == EmptyBgStyle::AnimatedGradient {
                let t = self
                    .empty_bg_epoch
                    .elapsed()
                    .as_secs_f64()
                    .rem_euclid(std::f64::consts::TAU * 64.0) as f32;
                if self.res.render_empty_bg_to_canvas(
                    gw,
                    gh,
                    t,
                    EmptyBgStyle::AnimatedGradient,
                    self.config.ui_theme,
                ) {
                    self.canvas_bg_key = None;
                }
                return;
            }
            let key = (false, gw, gh, 0, self.config.ui_theme, EmptyBgStyle::SolidDark);
            if self.canvas_bg_key == Some(key) && self.res.has_valid_canvas() {
                return;
            }
            if self.res.render_empty_bg_to_canvas(
                gw,
                gh,
                0.0,
                EmptyBgStyle::SolidDark,
                self.config.ui_theme,
            ) {
                self.canvas_bg_key = Some(key);
            }
            return;
        }
        let key = (loaded, gw, gh, cover_id, self.config.ui_theme, self.config.empty_bg);
        if self.canvas_bg_key == Some(key) && self.res.has_valid_canvas() {
            return;
        }
        let bgra = generate_audio_canvas_bgra(
            gw,
            gh,
            self.audio_meta.cover.as_ref(),
            self.config.ui_theme,
        );
        if self.res.upload_canvas_layer0(&bgra, gw, gh) {
            self.canvas_bg_key = Some(key);
        }
    }

    fn invalidate_all_gpu_surfaces(&mut self) {
        self.main_surf.invalidate();
        self.top_title_surf.invalidate();
        self.top_chrome_surf.invalidate();
        self.bottom_surf.invalidate();
        self.thumb_surf.invalidate();
        self.toast_surf.invalidate();
        self.menu_surf.invalidate();
        self.submenu_surf.invalidate();
        self.settings_surf.invalidate();
        self.playlist_surf.invalidate();
        self.info_surf.invalidate();
    }

    /// Recovers shared Direct3D11 / Direct2D / DirectComposition devices after GPU TDR / device loss.
    /// Rate-limited to at most once every 1.5s so sustained failure can never spin CPU.
    fn handle_gpu_failure(&mut self) {
        let now = Instant::now();
        if let Some(prev) = self.last_gpu_recovery {
            if now.duration_since(prev).as_millis() < 1500 {
                return;
            }
        }
        self.last_gpu_recovery = Some(now);
        self.video_frame_valid = false;
        self.canvas_bg_key = None;
        let was_unified = self.player.as_ref().map(|p| p.is_d3d11_render()).unwrap_or(false);
        if was_unified {
            if let Some(p) = self.player.as_mut() {
                p.detach_d3d11_render_context();
            }
        }
        self.res.invalidate_canvas();
        self.invalidate_all_gpu_surfaces();
        if self.res.recreate_gpu_devices() {
            if was_unified {
                if let (Some(p), Some(dev)) = (self.player.as_mut(), self.res.d3d.as_ref()) {
                    let _ = p.reattach_d3d11_render_context(dev, self.main_hwnd);
                }
            }
            unsafe {
                let _ = PostMessageW(self.main_hwnd, WM_APP_SYNC_GEOM, WPARAM(0), LPARAM(0));
            }
            if self.ui.settings.open {
                let s = dpi_scale_for(self.settings_hwnd);
                let cfg = &self.config;
                let cfg_str = self.config_path.to_string_lossy().into_owned();
                let gp = GlassPassParams {
                    corner_radius_dip: 18.0,
                    style: cfg.glass_style,
                    theme: cfg.ui_theme,
                    light_backdrop: 0.0,
                    surface_kind: 3,
                    materialize: self.ui.anim.settings_alpha.value,
                    opacity: self.ui.anim.settings_alpha.value,
                    content_scale: self.ui.anim.settings_scale.value,
                    cursor_dip: self.ui.anim.cur_settings,
                    cursor_active: self.ui.anim.cur_settings_a.value,
                    press_swell: 0.0,
                    screen_rect: hwnd_client_screen_rect(self.settings_hwnd),
                };
                let res = &self.res;
                let anim_ref = &self.ui.anim;
                let st = &mut self.ui.settings;
                let _ = self.settings_surf.draw(res, s, &gp, Some(anim_ref), |ctx, w, h, _| {
                    ctx.draw_settings_window(w, h, cfg, &cfg_str, st);
                });
            }
        }
    }

    fn is_fallback_wid_video_active(&self) -> bool {
        self.is_loaded() && !self.in_audio_layout() && !self.is_unified_video()
    }

    fn main_window_corner_radius_dip(&self) -> f32 {
        if self.direct_main_surf
            && !self.is_fullscreen()
            && !self.is_maximized()
            && !self.is_fallback_wid_video_active()
            && self.config.window_corner_style == WindowCornerStyle::MatchUi
        {
            20.0
        } else {
            0.0
        }
    }

    fn apply_glass_style_all(&self) {
        let effective_corner = if self.is_fallback_wid_video_active()
            && self.config.window_corner_style == WindowCornerStyle::MatchUi
        {
            WindowCornerStyle::Standard
        } else {
            self.config.window_corner_style
        };
        glass::apply_main_window_chrome(
            self.main_hwnd,
            effective_corner,
            self.is_fullscreen(),
            self.is_maximized(),
        );
        for h in [
            self.top_title_hwnd,
            self.top_chrome_hwnd,
            self.bottom_hwnd,
            self.thumb_hwnd,
            self.toast_hwnd,
            self.menu_hwnd,
            self.submenu_hwnd,
            self.settings_hwnd,
            self.playlist_hwnd,
            self.info_hwnd,
        ] {
            // Pure DirectComposition premultiplied-alpha surfaces: never enable DWMSBT_TRANSIENTWINDOW
            // or 8px DWMWCP_ROUND, preventing inactive-gray slabs and 8px corner ears on Windows 11.
            glass::apply_acrylic_glass(h, false);
        }
    }

    fn hide_video_floating_bars(&mut self) {
        self.ui.anim.overlay_alpha.snap(0.0);
        self.ui.anim.overlay_slide.snap(1.0);
        self.ui.anim.thumb_alpha.snap(0.0);
        self.ui.anim.thumb_x_seeded = false;
        self.ui.video_title_rect = None;
        self.ui.video_info_btn_rect = None;
        self.ui.video_chrome_rect = None;
        self.ui.video_bottom_rect = None;
        self.ui.video_thumb_rect = None;
        self.ui.video_toast_rect = None;
        self.hide_popup_bar_windows();
        self.ensure_anim_timer();
    }

    fn hide_popup_bar_windows(&self) {
        unsafe {
            let _ = ShowWindow(self.top_title_hwnd, SW_HIDE);
            let _ = ShowWindow(self.top_chrome_hwnd, SW_HIDE);
            let _ = ShowWindow(self.bottom_hwnd, SW_HIDE);
            let _ = ShowWindow(self.thumb_hwnd, SW_HIDE);
        }
    }

    fn any_floating_glass_visible(&self) -> bool {
        self.ui.overlay_visible
            || self.ui.anim.overlay_alpha.value > 0.01
            || self.ui.settings.open
            || self.ui.anim.settings_alpha.value > 0.01
            || self.ui.context_menu.is_some()
            || self.ui.toast_render_text().is_some()
    }

    /// Adaptive live-video backdrop capture cadence when falling back to `PrintWindow`.
    fn video_capture_interval_ms(&self) -> u32 {
        let (cw, ch) = self.client_size();
        let px = (cw.max(1) as u64) * (ch.max(1) as u64);
        if px <= 1_000_000 {
            16
        } else if px <= 2_200_000 {
            25
        } else {
            33
        }
    }

    fn set_high_res_timer(&mut self, enable: bool) {
        if self.high_res_timer_active == enable {
            return;
        }
        self.high_res_timer_active = enable;
        unsafe {
            if enable {
                let _ = timeBeginPeriod(1);
            } else {
                let _ = timeEndPeriod(1);
            }
        }
    }

    /// Smart 120Hz/60Hz/adaptive/0Hz animation & fallback live-refraction timer controller:
    /// - 8ms (120fps) on >=110Hz monitors when `high_refresh_anim` is enabled, else 16ms (60fps)
    /// - 16ms for smooth Empty-state GPU animated gradient whenever not minimized
    /// - 0Hz (completely idle!) when minimized or idle in unified D3D11 video mode
    fn active_anim_interval_ms(&self) -> u32 {
        if self.config.high_refresh_anim && self.refresh_hz >= 110 {
            8
        } else {
            16
        }
    }

    fn ensure_anim_timer(&mut self) {
        let active_ms = self.active_anim_interval_ms();
        let want_ms: u32 = if self.is_minimized() {
            0
        } else if self.ui.anim.is_animating()
            || self.audio_micro_fade.is_some()
            || self.dirty_main
            || self.dirty_settings
            || self.dirty_playlist
            || self.dirty_info
            || self.dirty_menu
            || self.cursor_dirty
            || self.pending_eq_apply_at.is_some()
            || self.is_wavy_active()
            || self.is_audio_vis_active()
            || self.is_audio_vis_decaying()
            || (self.is_unified_video() && self.res.has_canvas_luma_in_flight())
        {
            active_ms
        } else if !self.is_loaded()
            && !self.loading_file
            && self.config.empty_bg == EmptyBgStyle::AnimatedGradient
        {
            16
        } else if !self.is_unified_video()
            && self.is_loaded()
            && !self.in_audio_layout()
            && !self.is_still_image()
            && self.any_floating_glass_visible()
            && self
                .player
                .as_ref()
                .map(|p| !p.state.paused && !p.state.eof_reached)
                .unwrap_or(false)
        {
            self.video_capture_interval_ms()
        } else {
            0
        };
        self.set_high_res_timer(want_ms > 0 && want_ms <= 16);
        if want_ms == self.anim_timer_ms {
            return;
        }
        self.anim_timer_ms = want_ms;
        unsafe {
            if want_ms == 0 {
                let _ = KillTimer(self.main_hwnd, TIMER_ANIM);
            } else {
                self.ui.anim.last_tick = Instant::now();
                let _ = SetTimer(self.main_hwnd, TIMER_ANIM, want_ms, None);
            }
        }
    }

    fn update_adaptive_luma_targets_video(&mut self, lw: f32, lh: f32) {
        if self.config.ui_theme != UiTheme::LiquidGlass {
            self.ui.anim.luma_title.set_target(0.0);
            self.ui.anim.luma_chrome.set_target(0.0);
            self.ui.anim.luma_bottom.set_target(0.0);
            self.ui.anim.luma_toast.set_target(0.0);
            return;
        }
        let hyst = |prev_target: f32, luma: f32| -> f32 {
            let was_light = prev_target > 0.5;
            if was_light {
                if luma > 0.65 { 1.0 } else { 0.0 }
            } else if luma > 0.75 {
                1.0
            } else {
                0.0
            }
        };
        let l_title = self
            .ui
            .video_title_rect
            .and_then(|r| self.res.sample_canvas_luma(r.x, r.y, r.w, r.h, lw, lh));
        let l_chrome = self
            .ui
            .video_chrome_rect
            .and_then(|r| self.res.sample_canvas_luma(r.x, r.y, r.w, r.h, lw, lh));
        let top_luma = match (l_title, l_chrome) {
            (Some(a), Some(b)) => Some((a + b) * 0.5),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        if let Some(l) = top_luma {
            let nt = hyst(self.ui.anim.luma_title.target, l);
            self.ui.anim.luma_title.set_target(nt);
            self.ui.anim.luma_chrome.set_target(nt);
        }
        if let Some(r) = self.ui.video_bottom_rect {
            if let Some(l) = self.res.sample_canvas_luma(r.x, r.y, r.w, r.h, lw, lh) {
                let nt = hyst(self.ui.anim.luma_bottom.target, l);
                self.ui.anim.luma_bottom.set_target(nt);
            }
        }
        if let Some(r) = self.ui.video_toast_rect {
            if let Some(l) = self.res.sample_canvas_luma(r.x, r.y, r.w, r.h, lw, lh) {
                let nt = hyst(self.ui.anim.luma_toast.target, l);
                self.ui.anim.luma_toast.set_target(nt);
            }
        }
    }

    fn update_adaptive_luma_targets(&mut self) {
        if self.config.ui_theme != UiTheme::LiquidGlass {
            self.ui.anim.luma_title.set_target(0.0);
            self.ui.anim.luma_chrome.set_target(0.0);
            self.ui.anim.luma_bottom.set_target(0.0);
            self.ui.anim.luma_toast.set_target(0.0);
            return;
        }
        let hyst = |prev_target: f32, luma: f32| -> f32 {
            let was_light = prev_target > 0.5;
            if was_light {
                if luma > 0.65 { 1.0 } else { 0.0 }
            } else if luma > 0.75 {
                1.0
            } else {
                0.0
            }
        };
        let l_title = if unsafe { IsWindowVisible(self.top_title_hwnd).as_bool() } {
            self.res.sample_backdrop_luma(hwnd_client_screen_rect(self.top_title_hwnd))
        } else {
            None
        };
        let l_chrome = self.res.sample_backdrop_luma(hwnd_client_screen_rect(self.top_chrome_hwnd));
        let top_luma = match (l_title, l_chrome) {
            (Some(a), Some(b)) => Some((a + b) * 0.5),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        if let Some(l) = top_luma {
            let nt = hyst(self.ui.anim.luma_title.target, l);
            self.ui.anim.luma_title.set_target(nt);
            self.ui.anim.luma_chrome.set_target(nt);
        }
        if let Some(l) = self.res.sample_backdrop_luma(hwnd_client_screen_rect(self.bottom_hwnd)) {
            let nt = hyst(self.ui.anim.luma_bottom.target, l);
            self.ui.anim.luma_bottom.set_target(nt);
        }
        if let Some(l) = self.res.sample_backdrop_luma(hwnd_client_screen_rect(self.toast_hwnd)) {
            let nt = hyst(self.ui.anim.luma_toast.target, l);
            self.ui.anim.luma_toast.set_target(nt);
        }
    }

    /// Unified zero-latency video + Liquid Glass compositor:
    /// 1) `mpv` renders directly into `canvas_tex.raw_tex` (same `ID3D11Device`!).
    /// 2) When overlays/toast are visible, runs 2-pass blur + non-blocking luma downsample.
    /// 3) Draws all visible glass pills & D2D controls into `canvas_hwnd`'s single swapchain
    ///    in the EXACT same command buffer -> 0.0 ms translucency latency!
    fn draw_video_canvas(&mut self, force_mpv: bool) {
        if self.is_minimized() || !self.is_loaded() || self.in_audio_layout() || !self.is_unified_video() {
            return;
        }
        let (cw, ch) = self.client_size();
        let pw = cw.max(1) as u32;
        let ph = ch.max(1) as u32;
        let s = self.dpi_scale();
        let lw = pw as f32 / s;
        let lh = ph as f32 / s;

        let Some((raw_tex, reallocated)) = self.res.ensure_canvas_video_target(pw, ph) else {
            self.handle_gpu_failure();
            return;
        };
        if reallocated {
            self.video_frame_valid = false;
        }

        let is_still = self.is_still_image();
        let bars_visible = !self.ui.settings.open
            && (self.ui.overlay_visible || self.ui.anim.overlay_alpha.value > 0.01);
        let oa = self.ui.anim.overlay_alpha.value.clamp(0.0, 1.0);
        let slide = self.ui.anim.overlay_slide.value;
        let bar_pos = self.config.control_bar_pos;
        let is_vert_bar = !is_still && bar_pos.is_vertical();

        let title_str = self
            .playlist
            .current()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("SimplePlayer")
            .to_string();
        let pos_str = self.playlist.position_text();

        let show_pip_btn = !is_still;
        let (title_rect, info_btn_rect, playlist_btn_rect, chrome_rect, bottom_rect) = if bars_visible {
            let chrome_lw = top_chrome_pill_width(show_pip_btn);
            let chrome_lh = 36.0_f32;
            let pad_top = 12.0_f32 - slide * 7.0;
            let pad_side = 14.0_f32;
            let chrome_r = RectF::new(lw - chrome_lw - pad_side, pad_top, chrome_lw, chrome_lh);

            let pl_r = if !pos_str.is_empty() && lw >= 360.0 {
                let pl_w = (self.res.measure_text_width_tabular(&pos_str, &self.res.fmt_small) + 32.0)
                    .clamp(64.0, 124.0);
                Some(RectF::new(chrome_r.x - 8.0 - pl_w, pad_top, pl_w, chrome_lh))
            } else {
                None
            };

            let right_after_pl = pl_r.map(|p| p.x).unwrap_or(chrome_r.x);
            let info_r = if lw >= 300.0 {
                Some(RectF::new(right_after_pl - 8.0 - chrome_lh, pad_top, chrome_lh, chrome_lh))
            } else {
                None
            };

            let right_edge = info_r.map(|p| p.x).unwrap_or(right_after_pl);
            let avail_title_lw = right_edge - pad_side - 14.0;
            let title_r = if self.config.show_title_pill && avail_title_lw >= 72.0 {
                let upper = avail_title_lw.min(580.0);
                let lower = 96.0_f32.min(upper);
                let measured = self.res.measure_text_width(&title_str, &self.res.fmt_body_med) + 34.0;
                Some(RectF::new(pad_side, pad_top, measured.clamp(lower, upper), chrome_lh))
            } else {
                None
            };

            let bar_r = if is_still {
                let max_bar_lw = (lw - 28.0).max(200.0);
                let (bar_lw, bar_lh) = (max_bar_lw.min(580.0), 46.0_f32);
                RectF::new((lw - bar_lw) * 0.5, lh - bar_lh - (16.0 - slide * 9.0), bar_lw, bar_lh)
            } else {
                match bar_pos {
                    ControlBarPosition::Bottom => {
                        let max_bar_lw = (lw - 28.0).max(200.0);
                        let (bar_lw, bar_lh) = (max_bar_lw.min(1080.0), 76.0_f32);
                        RectF::new((lw - bar_lw) * 0.5, lh - bar_lh - (16.0 - slide * 9.0), bar_lw, bar_lh)
                    }
                    ControlBarPosition::Top => {
                        let max_bar_lw = (lw - 28.0).max(200.0);
                        let (bar_lw, bar_lh) = (max_bar_lw.min(1080.0), 76.0_f32);
                        RectF::new((lw - bar_lw) * 0.5, 56.0 - slide * 7.0, bar_lw, bar_lh)
                    }
                    ControlBarPosition::Left => {
                        let bar_lw = 72.0_f32;
                        let avail_h = (lh - 68.0).max(180.0);
                        let bar_lh = avail_h.min(760.0);
                        let by = 52.0 + (avail_h - bar_lh) * 0.5;
                        RectF::new(14.0 - slide * 9.0, by, bar_lw, bar_lh)
                    }
                    ControlBarPosition::Right => {
                        let bar_lw = 72.0_f32;
                        let avail_h = (lh - 68.0).max(180.0);
                        let bar_lh = avail_h.min(760.0);
                        let by = 52.0 + (avail_h - bar_lh) * 0.5;
                        RectF::new(lw - bar_lw - (14.0 - slide * 9.0), by, bar_lw, bar_lh)
                    }
                }
            };
            (title_r, info_r, pl_r, Some(chrome_r), Some(bar_r))
        } else {
            (None, None, None, None, None)
        };

        let thumb_visible = bars_visible
            && self.config.thumbnail_preview
            && !is_still
            && (self.ui.seek_hover.active || self.ui.anim.thumb_alpha.value > 0.01);
        let thumb_data = if thumb_visible { self.ui.seek_hover.thumb.clone() } else { None };
        let ta_thumb = (self.ui.anim.thumb_alpha.value * oa).clamp(0.0, 1.0);
        let thumb_rect = if let (true, Some(br)) = (thumb_visible, bottom_rect) {
            let (tw_dip, th_dip) = if let Some(im) = thumb_data.as_ref() {
                (im.width as f32 + 12.0, im.height as f32 + 34.0)
            } else {
                (68.0, 28.0)
            };
            if is_vert_bar {
                let target_hy = self.ui.seek_hover.hover_y;
                if !self.ui.anim.thumb_x_seeded {
                    self.ui.anim.thumb_x.snap(target_hy);
                    self.ui.anim.thumb_x_seeded = true;
                } else {
                    self.ui.anim.thumb_x.set_target(target_hy);
                }
                let ty_abs = (br.y + self.ui.anim.thumb_x.value - th_dip * 0.5)
                    .clamp(br.y, (br.bottom() - th_dip).max(br.y));
                let tx_abs = if bar_pos == ControlBarPosition::Left {
                    br.right() + (12.0 - (1.0 - ta_thumb) * 5.0)
                } else {
                    br.x - tw_dip - (12.0 - (1.0 - ta_thumb) * 5.0)
                };
                Some(RectF::new(tx_abs, ty_abs, tw_dip, th_dip))
            } else {
                let target_hx = self.ui.seek_hover.hover_x;
                if !self.ui.anim.thumb_x_seeded {
                    self.ui.anim.thumb_x.snap(target_hx);
                    self.ui.anim.thumb_x_seeded = true;
                } else {
                    self.ui.anim.thumb_x.set_target(target_hx);
                }
                let tx_abs = (br.x + self.ui.anim.thumb_x.value - tw_dip * 0.5)
                    .clamp(br.x, (br.right() - tw_dip).max(br.x));
                let ty_abs = if bar_pos == ControlBarPosition::Top {
                    br.bottom() + (12.0 - (1.0 - ta_thumb) * 5.0)
                } else {
                    br.y - th_dip - (12.0 - (1.0 - ta_thumb) * 5.0)
                };
                Some(RectF::new(tx_abs, ty_abs, tw_dip, th_dip))
            }
        } else {
            None
        };

        let show_upd_banner = !self.ui.settings.open
            && self.ui.should_show_update_banner(&self.config.skipped_update_version)
            && (!self.is_fullscreen()
                || bars_visible
                || matches!(
                    self.ui.update_status,
                    UpdateStatus::Downloading { .. } | UpdateStatus::Applying { .. }
                ));
        let update_banner_rect = if show_upd_banner {
            Some(DrawCtx::compute_update_banner_rect(
                lw,
                lh,
                false,
                bar_pos,
                !is_still && bars_visible,
            ))
        } else {
            None
        };

        let hold_badge_visible = !is_still && self.ui.anim.hold_speed_alpha.value > 0.01;
        let mut hold_badge_top = if bars_visible {
            if bar_pos == ControlBarPosition::Top { 142.0 } else { 58.0 }
        } else {
            16.0
        };
        if let Some(br) = update_banner_rect {
            if (br.y - hold_badge_top).abs() < 40.0 {
                hold_badge_top = br.bottom() + 8.0;
            }
        }

        let toast_txt = self.ui.toast_render_text().map(str::to_string);
        let ta_toast = self.ui.anim.toast_alpha.value.clamp(0.0, 1.0);
        let ts_toast = self.ui.anim.toast_scale.value;
        let mut toast_base_y = if !is_still && bars_visible && bar_pos == ControlBarPosition::Top {
            142.0
        } else {
            58.0
        };
        if let Some(br) = update_banner_rect {
            if (br.y - toast_base_y).abs() < 42.0 {
                toast_base_y = br.bottom() + 8.0;
            }
        }
        if hold_badge_visible && (toast_base_y - hold_badge_top).abs() < 36.0 {
            toast_base_y = hold_badge_top + 36.0;
        }
        let toast_rect = toast_txt.as_ref().map(|txt| {
            let max_tw = (lw - 28.0).clamp(96.0, 360.0);
            let tw_dip = (self.res.measure_text_width(txt, &self.res.fmt_small) + 34.0).clamp(96.0, max_tw);
            let th_dip = 32.0_f32;
            let tx = (lw - tw_dip) * 0.5;
            let ty = toast_base_y - (1.0 - ta_toast) * 5.0;
            RectF::new(tx, ty, tw_dip, th_dip)
        });

        self.ui.video_title_rect = title_rect;
        self.ui.video_info_btn_rect = info_btn_rect;
        self.ui.video_playlist_btn_rect = playlist_btn_rect;
        self.ui.video_chrome_rect = chrome_rect;
        self.ui.video_bottom_rect = bottom_rect;
        self.ui.video_thumb_rect = thumb_rect;
        self.ui.video_toast_rect = toast_rect;
        self.ui.update_banner_rect = update_banner_rect;

        if !bars_visible {
            self.ui.hits_chrome.clear();
            self.ui.hits_bottom.clear();
        }
        if update_banner_rect.is_none() {
            self.ui.hits_update_banner.clear();
        }

        let need_blur = self.config.ui_theme != UiTheme::Solid
            && (title_rect.is_some()
                || info_btn_rect.is_some()
                || playlist_btn_rect.is_some()
                || chrome_rect.is_some()
                || bottom_rect.is_some()
                || thumb_rect.is_some()
                || toast_rect.is_some()
                || update_banner_rect.is_some());
        let dyn_opt = self.config.dynamic_transparency;
        let video_paused = self
            .player
            .as_ref()
            .map(|p| p.state.paused || p.state.eof_reached)
            .unwrap_or(false);
        let update_luma = self.last_luma_sample.elapsed().as_millis() >= 66;

        let mut rendered_mpv = false;
        if let Some(img) = self.active_still_image.as_ref() {
            drop(raw_tex);
            let (zoom, pan_x, pan_y, rot_deg, flip_h) = self
                .player
                .as_ref()
                .map(|p| (p.state.zoom, p.state.pan_x, p.state.pan_y, p.state.user_rotate, p.state.flip_h))
                .unwrap_or((0.0, 0.0, 0.0, 0, false));
            let ok = self.res.render_still_image_to_canvas(
                pw,
                ph,
                img.id,
                img.width,
                img.height,
                &img.pbgra,
                zoom,
                pan_x,
                pan_y,
                rot_deg,
                flip_h,
                need_blur,
                need_blur && (update_luma || !self.video_frame_valid),
                dyn_opt,
            );
            if ok {
                self.video_frame_valid = true;
                if need_blur && update_luma {
                    self.last_luma_sample = Instant::now();
                    self.update_adaptive_luma_targets_video(lw, lh);
                }
            }
        } else {
            let need_poll = self.player.as_ref().map(|p| p.poll_render_update()).unwrap_or(false);
            if force_mpv || reallocated || !self.video_frame_valid || need_poll {
                if let (Some(p), Some(d3d_ctx)) = (self.player.as_ref(), self.res.d3d_ctx.as_ref()) {
                    rendered_mpv = p.render_d3d11_frame(&raw_tex, d3d_ctx);
                    if rendered_mpv {
                        self.video_frame_valid = true;
                    }
                }
            }
            drop(raw_tex);

            let update_mpv_luma = need_poll || update_luma;
            if rendered_mpv {
                let _ = self.res.finalize_canvas_video_frame(need_blur, update_mpv_luma);
                if need_blur && update_mpv_luma {
                    self.last_luma_sample = Instant::now();
                    self.update_adaptive_luma_targets_video(lw, lh);
                }
            } else if need_blur {
                if !self.res.has_canvas_blur() {
                    let _ = self.res.ensure_canvas_blur(true);
                    self.last_luma_sample = Instant::now();
                    self.update_adaptive_luma_targets_video(lw, lh);
                } else if dyn_opt && video_paused {
                    // Static paused frame with valid blur: skip redundant blur/luma work
                } else if self.res.has_canvas_luma_in_flight() {
                    if self.res.poll_canvas_luma_only() {
                        self.update_adaptive_luma_targets_video(lw, lh);
                    }
                } else if update_mpv_luma {
                    self.last_luma_sample = Instant::now();
                    self.update_adaptive_luma_targets_video(lw, lh);
                }
            }
        }

        let main_rc = hwnd_client_screen_rect(self.main_hwnd);
        let style = self.config.glass_style;
        let theme = self.config.ui_theme;
        let swell = self.ui.anim.press_swell.value;
        let mut cards: Vec<InWindowGlassCard> = Vec::with_capacity(6);
        if let Some(r) = title_rect {
            cards.push(InWindowGlassCard {
                rect_dip: (r.x, r.y, r.w, r.h),
                params: GlassPassParams {
                    corner_radius_dip: 18.0,
                    style,
                    theme,
                    light_backdrop: self.ui.anim.luma_title.value,
                    surface_kind: 4,
                    materialize: oa,
                    opacity: oa,
                    content_scale: 1.0,
                    cursor_dip: (r.x + self.ui.anim.cur_title.0, r.y + self.ui.anim.cur_title.1),
                    cursor_active: self.ui.anim.cur_title_a.value,
                    press_swell: 0.0,
                    screen_rect: main_rc,
                },
            });
        }
        if let Some(r) = info_btn_rect {
            cards.push(InWindowGlassCard {
                rect_dip: (r.x, r.y, r.w, r.h),
                params: GlassPassParams {
                    corner_radius_dip: r.h * 0.5,
                    style,
                    theme,
                    light_backdrop: self.ui.anim.luma_chrome.value,
                    surface_kind: 4,
                    materialize: oa,
                    opacity: oa,
                    content_scale: 1.0,
                    cursor_dip: (0.0, 0.0),
                    cursor_active: 0.0,
                    press_swell: 0.0,
                    screen_rect: main_rc,
                },
            });
        }
        if let Some(r) = playlist_btn_rect {
            cards.push(InWindowGlassCard {
                rect_dip: (r.x, r.y, r.w, r.h),
                params: GlassPassParams {
                    corner_radius_dip: 18.0,
                    style,
                    theme,
                    light_backdrop: self.ui.anim.luma_chrome.value,
                    surface_kind: 4,
                    materialize: oa,
                    opacity: oa,
                    content_scale: 1.0,
                    cursor_dip: (0.0, 0.0),
                    cursor_active: 0.0,
                    press_swell: 0.0,
                    screen_rect: main_rc,
                },
            });
        }
        if let Some(r) = chrome_rect {
            cards.push(InWindowGlassCard {
                rect_dip: (r.x, r.y, r.w, r.h),
                params: GlassPassParams {
                    corner_radius_dip: 18.0,
                    style,
                    theme,
                    light_backdrop: self.ui.anim.luma_chrome.value,
                    surface_kind: 4,
                    materialize: oa,
                    opacity: oa,
                    content_scale: 1.0,
                    cursor_dip: (r.x + self.ui.anim.cur_chrome.0, r.y + self.ui.anim.cur_chrome.1),
                    cursor_active: self.ui.anim.cur_chrome_a.value,
                    press_swell: swell,
                    screen_rect: main_rc,
                },
            });
        }
        if let Some(r) = bottom_rect {
            let rad = if is_still { 23.0 } else { 22.0 };
            cards.push(InWindowGlassCard {
                rect_dip: (r.x, r.y, r.w, r.h),
                params: GlassPassParams {
                    corner_radius_dip: rad,
                    style,
                    theme,
                    light_backdrop: self.ui.anim.luma_bottom.value,
                    surface_kind: 4,
                    materialize: oa,
                    opacity: oa,
                    content_scale: 1.0,
                    cursor_dip: (r.x + self.ui.anim.cur_bottom.0, r.y + self.ui.anim.cur_bottom.1),
                    cursor_active: self.ui.anim.cur_bottom_a.value,
                    press_swell: swell,
                    screen_rect: main_rc,
                },
            });
        }
        if let Some(r) = thumb_rect {
            cards.push(InWindowGlassCard {
                rect_dip: (r.x, r.y, r.w, r.h),
                params: GlassPassParams {
                    corner_radius_dip: 14.0,
                    style,
                    theme,
                    light_backdrop: self.ui.anim.luma_bottom.value,
                    surface_kind: 4,
                    materialize: ta_thumb,
                    opacity: ta_thumb,
                    content_scale: 0.94 + ta_thumb * 0.06,
                    cursor_dip: (0.0, 0.0),
                    cursor_active: 0.0,
                    press_swell: 0.0,
                    screen_rect: main_rc,
                },
            });
        }
        if let Some(r) = toast_rect {
            cards.push(InWindowGlassCard {
                rect_dip: (r.x, r.y, r.w, r.h),
                params: GlassPassParams {
                    corner_radius_dip: 16.0,
                    style,
                    theme,
                    light_backdrop: self.ui.anim.luma_toast.value,
                    surface_kind: 4,
                    materialize: ta_toast,
                    opacity: ta_toast,
                    content_scale: ts_toast,
                    cursor_dip: (0.0, 0.0),
                    cursor_active: 0.0,
                    press_swell: 0.0,
                    screen_rect: main_rc,
                },
            });
        }
        if let Some(r) = update_banner_rect {
            cards.push(InWindowGlassCard {
                rect_dip: (r.x, r.y, r.w, r.h),
                params: GlassPassParams {
                    corner_radius_dip: r.h * 0.5,
                    style,
                    theme,
                    light_backdrop: self.ui.anim.luma_toast.value,
                    surface_kind: 4,
                    materialize: 1.0,
                    opacity: 1.0,
                    content_scale: 1.0,
                    cursor_dip: (0.0, 0.0),
                    cursor_active: 0.0,
                    press_swell: 0.0,
                    screen_rect: main_rc,
                },
            });
        }

        let Some(player) = self.player.as_ref() else { return };
        let pb = &player.state;
        let aot = self.config.always_on_top;
        let settings_open = self.ui.settings.open;
        let maximized = self.is_maximized();
        let fs = self.is_fullscreen();
        let has_prev = self.playlist.has_prev() || (self.config.loop_mode == LoopMode::All && self.playlist.items.len() > 1);
        let has_next = self.playlist.has_next() || (self.config.loop_mode == LoopMode::All && self.playlist.items.len() > 1);
        let time_sec = self.ui.seek_hover.time_sec;
        let playlist_open = self.ui.playlist_panel.open;
        let info_open = self.ui.info_panel.open;
        let slideshow_active = self.slideshow_active;
        let cfg = &self.config;
        let corner_rad = self.main_window_corner_radius_dip();
        let anim_snap = self.ui.anim.clone();
        let res = &mut self.res;
        let ui = &mut self.ui;

        let ok = self.main_surf.draw_opaque_canvas(res, s, corner_rad, &cards, None, Some(&anim_snap), |ctx, _w, _h, cache| {
            if let Some(r) = title_rect {
                ctx.with_pill_transform(r, anim_snap.luma_title.value, oa, 1.0, |pctx| {
                    pctx.draw_top_title_pill(r.w, r.h, &title_str, "", style);
                });
            }
            let mut chrome_hits_all: Vec<HitBox> = Vec::new();
            if let Some(r) = info_btn_rect {
                let mut info_hits = Vec::new();
                let info_hov = ui.hovered_chrome.as_ref() == Some(&HitId::BtnMediaInfo);
                ctx.with_pill_transform(r, anim_snap.luma_chrome.value, oa, 1.0, |pctx| {
                    pctx.draw_top_info_pill(r.w, r.h, info_open, info_hov, style, &mut info_hits);
                });
                for mut hb in info_hits {
                    hb.rect.x += r.x;
                    hb.rect.y += r.y;
                    chrome_hits_all.push(hb);
                }
            }
            if let Some(r) = playlist_btn_rect {
                let mut pl_hits = Vec::new();
                let pl_hov = ui.hovered_chrome.as_ref() == Some(&HitId::BtnPlaylist);
                ctx.with_pill_transform(r, anim_snap.luma_chrome.value, oa, 1.0, |pctx| {
                    pctx.draw_top_playlist_pill(r.w, r.h, &pos_str, playlist_open, pl_hov, style, &mut pl_hits);
                });
                for mut hb in pl_hits {
                    hb.rect.x += r.x;
                    hb.rect.y += r.y;
                    chrome_hits_all.push(hb);
                }
            }
            if let Some(r) = chrome_rect {
                let mut local_hits = Vec::new();
                let pip_opt = if show_pip_btn { Some(ui.pip_active) } else { None };
                ctx.with_pill_transform(r, anim_snap.luma_chrome.value, oa, 1.0, |pctx| {
                    pctx.draw_top_chrome_pill_ex(
                        r.w,
                        r.h,
                        pip_opt,
                        aot,
                        settings_open,
                        maximized,
                        style,
                        ui.hovered_chrome.as_ref(),
                        &mut local_hits,
                    );
                });
                for mut hb in local_hits {
                    hb.rect.x += r.x;
                    hb.rect.y += r.y;
                    chrome_hits_all.push(hb);
                }
            }
            ui.hits_chrome = chrome_hits_all;
            if let Some(r) = bottom_rect {
                ctx.with_pill_transform(r, anim_snap.luma_bottom.value, oa, 1.0, |pctx| {
                    if pb.is_still_image {
                        pctx.draw_image_bottom_capsule(r.w, r.h, pb, style, fs, has_prev, has_next, slideshow_active, ui);
                    } else if is_vert_bar {
                        pctx.draw_video_vertical_capsule(r.w, r.h, pb, cfg, fs, has_prev, has_next, ui);
                    } else {
                        pctx.draw_video_bottom_capsule(r.w, r.h, pb, cfg, fs, has_prev, has_next, ui);
                    }
                });
                if !pb.is_still_image {
                    ui.seek_bar_rect.x += r.x;
                    ui.seek_bar_rect.y += r.y;
                    if ui.volume_bar_rect.w > 0.0 && ui.volume_bar_rect.h > 0.0 {
                        ui.volume_bar_rect.x += r.x;
                        ui.volume_bar_rect.y += r.y;
                    }
                }
                for hb in &mut ui.hits_bottom {
                    hb.rect.x += r.x;
                    hb.rect.y += r.y;
                }
            }
            if let Some(r) = thumb_rect {
                let fine_sc = if ui.dragging_seek { ui.fine_scrub_scale } else { 1.0 };
                ctx.with_pill_transform(r, anim_snap.luma_bottom.value, ta_thumb, 0.94 + ta_thumb * 0.06, |pctx| {
                    pctx.draw_thumb_preview_window_ex(r.w, r.h, time_sec, fine_sc, thumb_data.as_deref(), style, cache);
                });
            } else if let Some(br) = bottom_rect {
                if ui.dragging_seek && ui.fine_scrub_scale < 0.99 && !pb.is_still_image {
                    let frac = if pb.duration > 0.01 {
                        (pb.time_pos / pb.duration).clamp(0.0, 1.0) as f32
                    } else {
                        0.0
                    };
                    ctx.draw_fine_scrub_badge(br, ui.seek_bar_rect, frac, ui.fine_scrub_scale, bar_pos, lw, lh);
                }
            }
            if let Some(rip) = ui.seek_ripple.as_ref().filter(|_| !pb.is_still_image) {
                ctx.draw_seek_ripple_overlay(lw, lh, rip, anim_snap.seek_ripple_t.value);
            }
            if hold_badge_visible {
                ctx.draw_hold_speed_badge(lw, hold_badge_top, ui.hold_speed_rate, anim_snap.hold_speed_alpha.value);
            }
            if let (Some(r), Some(txt)) = (toast_rect, toast_txt.as_deref()) {
                ctx.with_pill_transform(r, anim_snap.luma_toast.value, ta_toast, ts_toast, |pctx| {
                    pctx.draw_toast_window(r.w, r.h, txt, style);
                });
            }
            if let Some(r) = update_banner_rect {
                let mut bh = Vec::new();
                let upd_snap = ui.update_status.clone();
                let hov_b = ui.hovered_update_banner.clone();
                ctx.with_pill_transform(r, anim_snap.luma_toast.value, 1.0, 1.0, |pctx| {
                    pctx.draw_update_banner_pill(r.w, r.h, &upd_snap, cfg.ui_language, style, hov_b.as_ref(), &mut bh);
                });
                for hb in &mut bh {
                    hb.rect.x += r.x;
                    hb.rect.y += r.y;
                }
                ui.hits_update_banner = bh;
            } else {
                ui.hits_update_banner.clear();
            }
        });

        if rendered_mpv && ok {
            if let Some(p) = self.player.as_ref() {
                p.report_d3d11_swap();
            }
        }
        if !ok {
            self.handle_gpu_failure();
        } else if self.ui.anim.is_animating() || self.res.has_canvas_luma_in_flight() {
            self.ensure_anim_timer();
        }
    }

    /// Captures live video (`PrintWindow` fallback ONLY when legacy `wid` mode is active).
    /// Unified D3D11 video mode never scrapes DWM/desktop.
    fn refresh_backdrop_if_needed(&mut self, force: bool) {
        if self.is_minimized() || !self.is_loaded() || self.in_audio_layout() || self.is_unified_video() {
            return;
        }
        if !self.any_floating_glass_visible() {
            return;
        }
        let now = Instant::now();
        let elapsed_ms = now.duration_since(self.last_backdrop_cap).as_millis() as u64;
        let cap_ms = self.video_capture_interval_ms() as u64;
        if !force && elapsed_ms < cap_ms.saturating_sub(4) {
            return;
        }
        self.last_backdrop_cap = now;

        if self.res.capture_video_backdrop(self.video_hwnd) {
            self.update_adaptive_luma_targets();
        } else if self.config.ui_theme != UiTheme::LiquidGlass {
            self.update_adaptive_luma_targets();
        }
    }

    fn on_anim_tick(&mut self) {
        if self.is_minimized() {
            self.flush_pending_eq_apply();
            self.dirty_main = false;
            self.dirty_settings = false;
            self.dirty_playlist = false;
            self.dirty_info = false;
            self.dirty_menu = false;
            self.cursor_dirty = false;
            self.ensure_anim_timer();
            return;
        }
        // Debounced live EQ filter application while dragging sliders (avoids audio crackles)
        if let Some(t) = self.pending_eq_apply_at {
            if t.elapsed().as_millis() >= 45 {
                self.pending_eq_apply_at = None;
                self.sync_audio_pipeline_live(false, false);
            }
        }

        // Expire toast smoothly into dissolve
        if self.ui.toast.is_some() && self.ui.toast_active().is_none() {
            self.ui.anim.toast_alpha.set_target(0.0);
            self.ui.anim.toast_scale.set_target(0.95);
        }

        let wavy_target = self.is_wavy_active();
        self.ui.anim.seek_wave_amp.set_target(if wavy_target { 1.0 } else { 0.0 });
        let zoom_was_active = self.ui.anim.zoom_anim.is_active()
            || self.ui.anim.pan_x_anim.is_active()
            || self.ui.anim.pan_y_anim.is_active();
        let accent_was_active = self.ui.anim.accent_r.is_active()
            || self.ui.anim.accent_g.is_active()
            || self.ui.anim.accent_b.is_active();
        let _anim_active = self.ui.anim.tick();
        let wavy_vis = wavy_target && self.ui.anim.seek_wave_amp.value > 0.01;

        // Smooth accent color crossfade
        if self.ui.anim.accent_seeded {
            self.res.accent_rgb = (
                self.ui.anim.accent_r.value.clamp(0.0, 1.0),
                self.ui.anim.accent_g.value.clamp(0.0, 1.0),
                self.ui.anim.accent_b.value.clamp(0.0, 1.0),
            );
            if accent_was_active {
                self.dirty_main = true;
                if self.ui.settings.open {
                    self.dirty_settings = true;
                }
            }
        }
        if self.prev_audio_cover.is_some() && self.ui.anim.art_xfade_t.value >= 0.995 {
            self.prev_audio_cover = None;
        }
        if self.ui.seek_ripple.is_some() && self.ui.anim.seek_ripple_t.value >= 0.995 {
            self.ui.seek_ripple = None;
            self.dirty_main = true;
        }

        // Advance smooth audio micro-fade (~70ms pause/resume/mute anti-click)
        if let Some(fade) = self.audio_micro_fade {
            let now = Instant::now();
            let (cur_v, done) = fade.current_volume(now);
            let max_v = self.config.volume_max;
            if done {
                self.audio_micro_fade = None;
                if let Some(p) = self.player.as_mut() {
                    match fade.kind {
                        MicroFadeKind::FadeOutPause => {
                            if !p.state.paused {
                                p.set_paused(true);
                            }
                            p.set_micro_fade_volume(false, fade.restore_vol, max_v);
                        }
                        MicroFadeKind::FadeInResume => {
                            p.set_micro_fade_volume(false, fade.restore_vol, max_v);
                        }
                        MicroFadeKind::FadeOutMute => {
                            p.set_mute(true);
                            p.set_micro_fade_volume(false, fade.restore_vol, max_v);
                        }
                        MicroFadeKind::FadeInUnmute => {
                            p.set_micro_fade_volume(false, fade.restore_vol, max_v);
                        }
                    }
                }
                self.update_vis_timer();
                self.sync_smtc();
                self.dirty_main = true;
            } else if let Some(p) = self.player.as_mut() {
                p.set_micro_fade_volume(true, cur_v, max_v);
            }
        }

        // Advance spring-interpolated zoom & inertial pan
        let zoom_now_active = self.ui.anim.zoom_anim.is_active()
            || self.ui.anim.pan_x_anim.is_active()
            || self.ui.anim.pan_y_anim.is_active();
        if (zoom_was_active || zoom_now_active) && self.is_loaded() && !self.in_audio_layout() {
            let z = self.ui.anim.zoom_anim.value as f64;
            let px = self.ui.anim.pan_x_anim.value as f64;
            let py = self.ui.anim.pan_y_anim.value as f64;
            if let Some(p) = self.player.as_mut() {
                p.set_zoom_pan_direct(z, px, py, !zoom_now_active);
            }
            if zoom_was_active && !zoom_now_active && !self.is_still_image() {
                unsafe {
                    let _ = SetTimer(self.main_hwnd, TIMER_VSR_DEBOUNCE, 180, None);
                }
            }
            self.dirty_main = true;
        }

        let vis_active = self.is_audio_vis_active();
        let force_dummy_vis = self
            .player
            .as_ref()
            .map(|p| p.is_exclusive_output_active())
            .unwrap_or(false);
        let mut vis_dirty = false;
        if self.in_audio_layout() && self.config.audio_visualizer {
            if vis_active || self.visualizer.has_visual_energy() {
                self.visualizer.tick(vis_active, self.config.audio_vis_style, force_dummy_vis);
                self.ui.vis_dummy_fallback = self.visualizer.dummy_fallback_active;
                vis_dirty = true;
            } else if self.ui.vis_dummy_fallback {
                self.ui.vis_dummy_fallback = false;
                vis_dirty = true;
            }
        }

        let need_main = self.dirty_main
            || self.cursor_dirty
            || vis_dirty
            || self.ui.anim.is_main_animating()
            || wavy_vis
            || (!self.is_loaded()
                && !self.loading_file
                && self.config.empty_bg == EmptyBgStyle::AnimatedGradient)
            || (self.is_unified_video() && self.res.has_canvas_luma_in_flight());
        let need_settings = self.dirty_settings || self.ui.anim.is_settings_animating();
        let need_playlist = self.dirty_playlist || self.ui.anim.is_playlist_animating();
        let need_info = self.dirty_info || self.ui.anim.is_info_animating();
        let need_menu = self.dirty_menu || self.ui.anim.is_menu_animating();
        self.dirty_main = false;
        self.dirty_settings = false;
        self.dirty_playlist = false;
        self.dirty_info = false;
        self.dirty_menu = false;
        self.cursor_dirty = false;

        // Complete smooth hides once opacity reaches 0
        if !self.ui.overlay_visible && self.ui.anim.overlay_alpha.value <= 0.01 {
            self.hide_video_floating_bars();
        }
        if !self.ui.settings.open && self.ui.anim.settings_alpha.value <= 0.01 {
            unsafe {
                let _ = ShowWindow(self.settings_hwnd, SW_HIDE);
            }
        }
        if !self.ui.playlist_panel.open && self.ui.anim.playlist_alpha.value <= 0.01 {
            unsafe {
                let _ = ShowWindow(self.playlist_hwnd, SW_HIDE);
            }
        }
        if !self.ui.info_panel.open && self.ui.anim.info_alpha.value <= 0.01 {
            unsafe {
                let _ = ShowWindow(self.info_hwnd, SW_HIDE);
            }
        }
        if self.ui.toast.is_some()
            && self.ui.toast_active().is_none()
            && self.ui.anim.toast_alpha.value <= 0.01
        {
            self.ui.toast = None;
            unsafe {
                let _ = ShowWindow(self.toast_hwnd, SW_HIDE);
            }
        }
        if !self.ui.seek_hover.active && self.ui.anim.thumb_alpha.value <= 0.01 {
            self.ui.anim.thumb_x_seeded = false;
            unsafe {
                let _ = ShowWindow(self.thumb_hwnd, SW_HIDE);
            }
        }

        let (cw, ch) = self.client_size();
        let s = self.dpi_scale();
        let origin = self.client_screen_origin();

        if !self.is_loaded() || self.in_audio_layout() {
            if need_main {
                self.refresh_backdrop_if_needed(false);
                self.draw_main_window();
                if self.ui.toast_render_text().is_some() {
                    self.position_and_draw_toast(origin, cw, s);
                }
            }
            if need_settings && (self.ui.settings.open || self.ui.anim.settings_alpha.value > 0.01) {
                self.draw_settings();
            }
            if need_playlist && (self.ui.playlist_panel.open || self.ui.anim.playlist_alpha.value > 0.01) {
                self.draw_playlist_panel();
            }
            if need_info && (self.ui.info_panel.open || self.ui.anim.info_alpha.value > 0.01) {
                self.draw_info_panel();
            }
            if need_menu && self.ui.context_menu.is_some() {
                self.draw_menu();
                self.draw_submenu();
            }
            self.ensure_anim_timer();
            return;
        }

        if self.is_unified_video() {
            if need_main {
                self.draw_video_canvas(false);
            }
            if need_settings && (self.ui.settings.open || self.ui.anim.settings_alpha.value > 0.01) {
                self.draw_settings();
            }
            if need_playlist && (self.ui.playlist_panel.open || self.ui.anim.playlist_alpha.value > 0.01) {
                self.draw_playlist_panel();
            }
            if need_info && (self.ui.info_panel.open || self.ui.anim.info_alpha.value > 0.01) {
                self.draw_info_panel();
            }
            if need_menu && self.ui.context_menu.is_some() {
                self.draw_menu();
                self.draw_submenu();
            }
            self.ensure_anim_timer();
            return;
        }

        // Legacy `wid` Video / Image mode fallback
        self.refresh_backdrop_if_needed(false);

        if need_main && (self.ui.overlay_visible || self.ui.anim.overlay_alpha.value > 0.01) && !self.ui.settings.open {
            // Apply silky vertical entrance/exit slide while overlay_slide spring is moving
            if self.ui.anim.overlay_slide.is_active() || self.ui.anim.overlay_alpha.is_active() {
                let lw = cw as f32 / s;
                let slide = self.ui.anim.overlay_slide.value;
                let chrome_lw = top_chrome_pill_width(!self.is_still_image());
                let pad_top = 12.0_f32 - slide * 7.0;
                let pad_side = 14.0_f32;
                let chrome_px_w = (chrome_lw * s).round() as i32;
                let chrome_x = origin.x + cw - chrome_px_w - (pad_side * s).round() as i32;
                let top_y = origin.y + (pad_top * s).round() as i32;
                let title_x = origin.x + (pad_side * s).round() as i32;
                let is_still = self.is_still_image();
                let max_bar_lw = (lw - 28.0).max(200.0);
                let (bar_lw, bar_lh) = if is_still {
                    (max_bar_lw.min(580.0), 46.0_f32)
                } else {
                    (max_bar_lw.min(1080.0), 76.0_f32)
                };
                let bar_px_w = (bar_lw * s).round() as i32;
                let bar_px_h = (bar_lh * s).round() as i32;
                let bar_x = origin.x + (cw - bar_px_w) / 2;
                let bar_y = origin.y + ch - bar_px_h - ((16.0 - slide * 9.0) * s).round() as i32;
                self.last_drawn_bar_x = bar_x;
                self.last_drawn_bar_y = bar_y;
                self.last_drawn_bar_w = bar_px_w;
                let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE;
                unsafe {
                    if let Ok(hdwp) = BeginDeferWindowPos(3) {
                        if let Ok(hdwp) = DeferWindowPos(hdwp, self.top_title_hwnd, HWND::default(), title_x, top_y, 0, 0, flags) {
                            if let Ok(hdwp) = DeferWindowPos(hdwp, self.top_chrome_hwnd, HWND::default(), chrome_x, top_y, 0, 0, flags) {
                                if let Ok(hdwp) = DeferWindowPos(hdwp, self.bottom_hwnd, HWND::default(), bar_x, bar_y, 0, 0, flags) {
                                    let _ = EndDeferWindowPos(hdwp);
                                }
                            }
                        }
                    }
                }
            }
            self.draw_top_bars();
            self.draw_bottom_bar();
            if self.ui.seek_hover.active || self.ui.anim.thumb_alpha.value > 0.01 {
                self.position_and_draw_thumb(self.last_drawn_bar_x, self.last_drawn_bar_y, self.last_drawn_bar_w, s);
            }
        }
        if need_main && self.ui.toast_render_text().is_some() {
            self.position_and_draw_toast(origin, cw, s);
        }
        if need_settings && (self.ui.settings.open || self.ui.anim.settings_alpha.value > 0.01) {
            self.draw_settings();
        }
        if need_playlist && (self.ui.playlist_panel.open || self.ui.anim.playlist_alpha.value > 0.01) {
            self.draw_playlist_panel();
        }
        if need_info && (self.ui.info_panel.open || self.ui.anim.info_alpha.value > 0.01) {
            self.draw_info_panel();
        }
        if need_menu && self.ui.context_menu.is_some() {
            self.draw_menu();
            self.draw_submenu();
        }
        self.ensure_anim_timer();
    }

    fn sync_floating_geometry_and_draw(&mut self) {
        self.update_vis_timer();
        if self.is_minimized() {
            self.hide_video_floating_bars();
            unsafe {
                let _ = ShowWindow(self.toast_hwnd, SW_HIDE);
            }
            return;
        }

        let cur_max = self.is_maximized();
        if cur_max && self.ui.pip_active {
            self.exit_pip_silent(false);
        }
        if cur_max != self.last_maximized {
            self.last_maximized = cur_max;
            self.apply_glass_style_all();
        }

        let (cw, ch) = self.client_size();
        let s = self.dpi_scale();
        let lw = cw as f32 / s;
        let origin = self.client_screen_origin();
        self.last_main_origin = origin;

        if !self.is_loaded() || self.in_audio_layout() {
            unsafe {
                let _ = ShowWindow(self.video_hwnd, SW_HIDE);
                if self.direct_main_surf {
                    let _ = ShowWindow(self.canvas_hwnd, SW_HIDE);
                } else {
                    let _ = MoveWindow(self.canvas_hwnd, 0, 0, cw, ch, false);
                    let _ = ShowWindow(self.canvas_hwnd, SW_SHOW);
                }
            }
            if self.ui.toast_render_text().is_some() {
                self.ui.anim.luma_toast.set_target(0.0);
            } else {
                self.ui.anim.luma_toast.snap(0.0);
            }
            self.hide_video_floating_bars();
            self.draw_main_window();
            if self.ui.settings.open {
                self.draw_settings();
            }
            self.position_and_draw_toast(origin, cw, s);
            self.ensure_anim_timer();
            return;
        }

        if self.is_unified_video() {
            unsafe {
                let _ = ShowWindow(self.video_hwnd, SW_HIDE);
                if self.direct_main_surf {
                    let _ = ShowWindow(self.canvas_hwnd, SW_HIDE);
                } else {
                    let _ = MoveWindow(self.canvas_hwnd, 0, 0, cw, ch, false);
                    let _ = ShowWindow(self.canvas_hwnd, SW_SHOW);
                }
                let _ = ShowWindow(self.toast_hwnd, SW_HIDE);
            }
            self.hide_popup_bar_windows();
            if let Some(p) = self.player.as_mut() {
                p.set_viewport_size(cw, ch);
            }
            unsafe {
                let _ = SetTimer(self.main_hwnd, TIMER_VSR_DEBOUNCE, 180, None);
            }
            if self.ui.overlay_visible && !self.ui.settings.open && self.ui.anim.overlay_alpha.target < 0.5 {
                self.ui.anim.overlay_alpha.set_target(1.0);
                self.ui.anim.overlay_slide.set_target(0.0);
            }
            self.draw_video_canvas(false);
            self.ensure_anim_timer();
            return;
        }

        if self.direct_main_surf {
            // Release main_hwnd's DComp visual when falling back to child `video_hwnd` (`wid` mode)
            self.main_surf.invalidate();
            self.apply_glass_style_all();
        }
        unsafe {
            let _ = ShowWindow(self.canvas_hwnd, SW_HIDE);
            let _ = MoveWindow(self.video_hwnd, 0, 0, cw, ch, true);
            let _ = ShowWindow(self.video_hwnd, SW_SHOW);
        }

        if let Some(p) = self.player.as_mut() {
            p.set_viewport_size(cw, ch);
        }
        unsafe {
            let _ = SetTimer(self.main_hwnd, TIMER_VSR_DEBOUNCE, 180, None);
        }

        // Hide underlying floating bars while settings modal is open or overlay completely faded out
        if self.ui.settings.open || (!self.ui.overlay_visible && self.ui.anim.overlay_alpha.value <= 0.01) {
            self.hide_video_floating_bars();
            self.refresh_backdrop_if_needed(true);
            self.position_and_draw_toast(origin, cw, s);
            self.ensure_anim_timer();
            return;
        }
        // Recover from hide_video_floating_bars() snap(0.0) (e.g., minimize-restore or cancelled file dialog)
        if self.ui.overlay_visible && self.ui.anim.overlay_alpha.target < 0.5 {
            self.ui.anim.overlay_alpha.set_target(1.0);
            self.ui.anim.overlay_slide.set_target(0.0);
        }

        let slide = self.ui.anim.overlay_slide.value;
        let show_pip = !self.is_still_image();
        let chrome_lw = top_chrome_pill_width(show_pip);
        let chrome_lh = 36.0_f32;
        let pad_top = 12.0_f32 - slide * 7.0;
        let pad_side = 14.0_f32;
        let chrome_px_w = (chrome_lw * s).round() as i32;
        let chrome_px_h = (chrome_lh * s).round() as i32;
        let chrome_x = origin.x + cw - chrome_px_w - (pad_side * s).round() as i32;
        let top_y = origin.y + (pad_top * s).round() as i32;

        // 2. Top-left dynamic title pill (safe clamp at all DPIs; hides gracefully if too narrow)
        let title_str = self
            .playlist
            .current()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("SimplePlayer");
        let pos_str = self.playlist.position_text();
        let display_title = if pos_str.is_empty() {
            title_str.to_string()
        } else {
            format!("{}   ·   {}", title_str, pos_str)
        };
        let avail_title_lw = lw - chrome_lw - pad_side * 2.0 - 14.0;
        let show_title_pill = self.config.show_title_pill && avail_title_lw >= 72.0;
        let title_lw = if show_title_pill {
            let upper = avail_title_lw.min(580.0);
            let lower = 96.0_f32.min(upper);
            let measured = self.res.measure_text_width(&display_title, &self.res.fmt_body_med) + 34.0;
            measured.clamp(lower, upper)
        } else {
            0.0
        };
        let title_px_w = (title_lw * s).round() as i32;
        let title_x = origin.x + (pad_side * s).round() as i32;

        // 3. Bottom floating glass capsule (safe clamp at all DPIs)
        let is_still = self.is_still_image();
        let max_bar_lw = (lw - 28.0).max(200.0);
        let (bar_lw, bar_lh) = if is_still {
            (max_bar_lw.min(580.0), 46.0_f32)
        } else {
            (max_bar_lw.min(1080.0), 76.0_f32)
        };
        let bar_px_w = (bar_lw * s).round() as i32;
        let bar_px_h = (bar_lh * s).round() as i32;
        let bar_x = origin.x + (cw - bar_px_w) / 2;
        let bar_y = origin.y + ch - bar_px_h - ((16.0 - slide * 9.0) * s).round() as i32;
        self.last_drawn_bar_x = bar_x;
        self.last_drawn_bar_y = bar_y;
        self.last_drawn_bar_w = bar_px_w;

        let z_flag = SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOZORDER;
        unsafe {
            if show_title_pill {
                let _ = SetWindowPos(self.top_title_hwnd, HWND::default(), title_x, top_y, title_px_w, chrome_px_h, z_flag);
            } else {
                let _ = ShowWindow(self.top_title_hwnd, SW_HIDE);
            }
            let _ = SetWindowPos(self.top_chrome_hwnd, HWND::default(), chrome_x, top_y, chrome_px_w, chrome_px_h, z_flag);
            let _ = SetWindowPos(self.bottom_hwnd, HWND::default(), bar_x, bar_y, bar_px_w, bar_px_h, z_flag);
        }

        // Capture live video backdrop + luma AFTER positioning so UV coordinates match 1:1!
        self.refresh_backdrop_if_needed(true);
        self.draw_top_bars();
        self.draw_bottom_bar();
        self.position_and_draw_thumb(bar_x, bar_y, bar_px_w, s);
        self.position_and_draw_toast(origin, cw, s);
        self.ensure_anim_timer();
    }

    fn draw_main_window(&mut self) {
        let (cw, ch) = self.client_size();
        let s = self.dpi_scale();
        let lw = cw as f32 / s;
        let lh = ch as f32 / s;
        self.ensure_canvas_layer0(cw as u32, ch as u32);

        let loaded = self.is_loaded();
        let maximized = self.is_maximized();
        let file_label = self
            .playlist
            .current()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let pos_str = self.playlist.position_text();
        let has_prev = self.playlist.has_prev() || (self.config.loop_mode == LoopMode::All && self.playlist.items.len() > 1);
        let has_next = self.playlist.has_next() || (self.config.loop_mode == LoopMode::All && self.playlist.items.len() > 1);
        let main_rc = hwnd_client_screen_rect(self.main_hwnd);
        let cfg = &self.config;
        let cur = self.ui.anim.cur_main;
        let cur_a = self.ui.anim.cur_main_a.value;
        let swell = self.ui.anim.press_swell.value;

        let make_card = |rect: RectF, rad: f32| InWindowGlassCard {
            rect_dip: (rect.x, rect.y, rect.w, rect.h),
            params: GlassPassParams {
                corner_radius_dip: rad,
                style: cfg.glass_style,
                theme: cfg.ui_theme,
                light_backdrop: 0.0,
                surface_kind: 4,
                materialize: 1.0,
                opacity: 1.0,
                content_scale: 1.0,
                cursor_dip: cur,
                cursor_active: cur_a,
                press_swell: swell,
                screen_rect: main_rc,
            },
        };

        let loading = !loaded && self.loading_file;
        let mut cards = if loading {
            let lay = compute_empty_layout(lw, lh);
            vec![make_card(lay.chrome_pill, lay.chrome_pill.h * 0.5)]
        } else if !loaded {
            let lay = compute_empty_layout(lw, lh);
            vec![
                make_card(lay.chrome_pill, lay.chrome_pill.h * 0.5),
                make_card(lay.drop_card, lay.drop_radius),
            ]
        } else {
            let lay = compute_audio_layout(lw, lh);
            let mut c = vec![
                make_card(lay.chrome_pill, lay.chrome_pill.h * 0.5),
                make_card(lay.dock_rect, lay.dock_radius),
            ];
            let (pl_rect, info_rect, _) = compute_audio_top_buttons(&lay, &pos_str, &self.res);
            if let Some(r) = pl_rect {
                c.push(make_card(r, r.h * 0.5));
            }
            if let Some(r) = info_rect {
                c.push(make_card(r, r.h * 0.5));
            }
            c
        };

        // In-window OSD toast in Audio mode (strictly clamped inside the 516x188 window, zero overflow!)
        let toast_txt = if loaded {
            self.ui.toast_render_text().map(str::to_string)
        } else {
            None
        };
        let ta_toast = self.ui.anim.toast_alpha.value.clamp(0.0, 1.0);
        let ts_toast = self.ui.anim.toast_scale.value;
        let toast_rect = toast_txt.as_ref().map(|txt| {
            let max_tw = (lw - 28.0).clamp(88.0, 320.0);
            let tw_dip = (self.res.measure_text_width(txt, &self.res.fmt_small) + 34.0).clamp(88.0, max_tw);
            crate::ui_renderer::compute_audio_toast_rect(lw, lh, tw_dip, ta_toast)
        });
        if let Some(tr) = toast_rect {
            cards.push(InWindowGlassCard {
                rect_dip: (tr.x, tr.y, tr.w, tr.h),
                params: GlassPassParams {
                    corner_radius_dip: tr.h * 0.5,
                    style: cfg.glass_style,
                    theme: cfg.ui_theme,
                    light_backdrop: 0.0,
                    surface_kind: 4,
                    materialize: ta_toast,
                    opacity: ta_toast,
                    content_scale: ts_toast,
                    cursor_dip: (0.0, 0.0),
                    cursor_active: 0.0,
                    press_swell: 0.0,
                    screen_rect: main_rc,
                },
            });
        }

        let show_upd_banner = !loading
            && !self.ui.settings.open
            && self.ui.should_show_update_banner(&cfg.skipped_update_version);
        let update_banner_rect = if show_upd_banner {
            Some(DrawCtx::compute_update_banner_rect(
                lw,
                lh,
                loaded && lh < 320.0,
                ControlBarPosition::Bottom,
                true,
            ))
        } else {
            None
        };
        self.ui.update_banner_rect = update_banner_rect;
        if let Some(br) = update_banner_rect {
            cards.push(make_card(br, br.h * 0.5));
        }

        let capture_rc = if self.ui.settings.open
            || self.ui.playlist_panel.open
            || self.ui.info_panel.open
            || self.ui.context_menu.is_some()
        {
            Some(main_rc)
        } else {
            None
        };
        let is_fs = self.is_fullscreen();
        let corner_rad = self.main_window_corner_radius_dip();
        let res = &mut self.res;
        let meta = &self.audio_meta;
        let vis_bars = &self.visualizer.bars;
        let vis_spec = &self.visualizer.spectrum;
        let vis_wave = &self.visualizer.waveform;
        let ui = &mut self.ui;
        let anim_snap = ui.anim.clone();
        let prev_cover = self.prev_audio_cover.as_ref();
        let ok = if loading {
            ui.hits_update_banner.clear();
            let lay = compute_empty_layout(lw, lh);
            let aot = cfg.always_on_top;
            let settings_open = ui.settings.open;
            let glass_style = cfg.glass_style;
            self.main_surf.draw_opaque_canvas(res, s, corner_rad, &cards, capture_rc, Some(&anim_snap), |ctx, _w, _h, _| {
                ui.hits_main.clear();
                let mut local_hits = Vec::new();
                ctx.with_pill_transform(lay.chrome_pill, 0.0, 1.0, 1.0, |pctx| {
                    pctx.draw_top_chrome_pill(
                        lay.chrome_pill.w,
                        lay.chrome_pill.h,
                        aot,
                        settings_open,
                        maximized,
                        glass_style,
                        ui.hovered_main.as_ref(),
                        &mut local_hits,
                    );
                });
                for mut hb in local_hits {
                    hb.rect.x += lay.chrome_pill.x;
                    hb.rect.y += lay.chrome_pill.y;
                    ui.hits_main.push(hb);
                }
            })
        } else if !loaded {
            self.main_surf.draw_opaque_canvas(res, s, corner_rad, &cards, capture_rc, Some(&anim_snap), |ctx, w, h, _| {
                ctx.draw_empty_window(w, h, maximized, cfg, ui.hovered_main.as_ref(), &mut ui.hits_main);
                if let Some(br) = update_banner_rect {
                    let mut bh = Vec::new();
                    let upd_snap = ui.update_status.clone();
                    let hov_b = ui.hovered_update_banner.clone();
                    ctx.with_pill_transform(br, 0.0, 1.0, 1.0, |pctx| {
                        pctx.draw_update_banner_pill(br.w, br.h, &upd_snap, cfg.ui_language, cfg.glass_style, hov_b.as_ref(), &mut bh);
                    });
                    for hb in &mut bh {
                        hb.rect.x += br.x;
                        hb.rect.y += br.y;
                    }
                    ui.hits_update_banner = bh;
                } else {
                    ui.hits_update_banner.clear();
                }
            })
        } else if let Some(player) = self.player.as_ref() {
            let pb = &player.state;
            self.main_surf.draw_opaque_canvas(res, s, corner_rad, &cards, capture_rc, Some(&anim_snap), |ctx, w, h, cache| {
                ctx.draw_audio_mini_player_ex(
                    w, h, &file_label, &pos_str, has_prev, has_next, pb, meta, prev_cover,
                    vis_bars, vis_spec, vis_wave, cfg, maximized, is_fs, ui, cache,
                );
                if let (Some(tr), Some(txt)) = (toast_rect, toast_txt.as_deref()) {
                    ctx.with_pill_transform(tr, 0.0, ta_toast, ts_toast, |pctx| {
                        pctx.draw_audio_toast_pill(tr.w, tr.h, txt, cfg.glass_style);
                    });
                }
                if let Some(br) = update_banner_rect {
                    let mut bh = Vec::new();
                    let upd_snap = ui.update_status.clone();
                    let hov_b = ui.hovered_update_banner.clone();
                    ctx.with_pill_transform(br, 0.0, 1.0, 1.0, |pctx| {
                        pctx.draw_update_banner_pill(br.w, br.h, &upd_snap, cfg.ui_language, cfg.glass_style, hov_b.as_ref(), &mut bh);
                    });
                    for hb in &mut bh {
                        hb.rect.x += br.x;
                        hb.rect.y += br.y;
                    }
                    ui.hits_update_banner = bh;
                } else {
                    ui.hits_update_banner.clear();
                }
            })
        } else {
            true
        };
        if !ok {
            self.handle_gpu_failure();
        }
    }

    fn draw_top_bars(&mut self) {
        if self.is_unified_video() {
            self.draw_video_canvas(false);
            return;
        }
        let s_title = dpi_scale_for(self.top_title_hwnd);
        let s_chrome = dpi_scale_for(self.top_chrome_hwnd);
        let title_str = self
            .playlist
            .current()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("SimplePlayer")
            .to_string();
        let pos_str = self.playlist.position_text();
        let theme = self.config.ui_theme;
        let style = self.config.glass_style;
        let aot = self.config.always_on_top;
        let settings_open = self.ui.settings.open;
        let maximized = self.is_maximized();
        let oa = self.ui.anim.overlay_alpha.value.clamp(0.0, 1.0);
        let gp_title = GlassPassParams {
            corner_radius_dip: 18.0,
            style,
            theme,
            light_backdrop: self.ui.anim.luma_title.value,
            surface_kind: 0,
            materialize: oa,
            opacity: oa,
            content_scale: 1.0,
            cursor_dip: self.ui.anim.cur_title,
            cursor_active: self.ui.anim.cur_title_a.value,
            press_swell: 0.0,
            screen_rect: hwnd_client_screen_rect(self.top_title_hwnd),
        };
        let gp_chrome = GlassPassParams {
            corner_radius_dip: 18.0,
            style,
            theme,
            light_backdrop: self.ui.anim.luma_chrome.value,
            surface_kind: 0,
            materialize: oa,
            opacity: oa,
            content_scale: 1.0,
            cursor_dip: self.ui.anim.cur_chrome,
            cursor_active: self.ui.anim.cur_chrome_a.value,
            press_swell: self.ui.anim.press_swell.value,
            screen_rect: hwnd_client_screen_rect(self.top_chrome_hwnd),
        };
        let show_pip_legacy = self.is_loaded() && !self.in_audio_layout() && !self.is_still_image();
        let anim_snap = self.ui.anim.clone();
        let res = &self.res;
        let ui = &mut self.ui;

        let ok1 = self.top_title_surf.draw(res, s_title, &gp_title, Some(&anim_snap), |ctx, w, h, _| {
            ctx.draw_top_title_pill(w, h, &title_str, &pos_str, style);
        });
        let pip_opt_legacy = if show_pip_legacy { Some(ui.pip_active) } else { None };
        let ok2 = self.top_chrome_surf.draw(res, s_chrome, &gp_chrome, Some(&anim_snap), |ctx, w, h, _| {
            ctx.draw_top_chrome_pill_ex(
                w, h, pip_opt_legacy, aot, settings_open, maximized, style, ui.hovered_chrome.as_ref(), &mut ui.hits_chrome,
            );
        });
        if !ok1 || !ok2 {
            self.handle_gpu_failure();
        }
    }

    fn draw_bottom_bar(&mut self) {
        if self.is_unified_video() {
            self.draw_video_canvas(false);
            return;
        }
        let s = dpi_scale_for(self.bottom_hwnd);
        let Some(player) = self.player.as_ref() else { return };
        let pb = &player.state;
        let fs = self.is_fullscreen();
        let has_prev = self.playlist.has_prev();
        let has_next = self.playlist.has_next();
        let cfg = &self.config;
        let oa = self.ui.anim.overlay_alpha.value.clamp(0.0, 1.0);
        let rad = if pb.is_still_image { 23.0 } else { 22.0 };
        let gp = GlassPassParams {
            corner_radius_dip: rad,
            style: cfg.glass_style,
            theme: cfg.ui_theme,
            light_backdrop: self.ui.anim.luma_bottom.value,
            surface_kind: 0,
            materialize: oa,
            opacity: oa,
            content_scale: 1.0,
            cursor_dip: self.ui.anim.cur_bottom,
            cursor_active: self.ui.anim.cur_bottom_a.value,
            press_swell: self.ui.anim.press_swell.value,
            screen_rect: hwnd_client_screen_rect(self.bottom_hwnd),
        };
        let anim_snap = self.ui.anim.clone();
        let res = &self.res;
        let ui = &mut self.ui;

        let slideshow_active = self.slideshow_active;
        let ok = self.bottom_surf.draw(res, s, &gp, Some(&anim_snap), |ctx, w, h, _| {
            if pb.is_still_image {
                ctx.draw_image_bottom_capsule(w, h, pb, cfg.glass_style, fs, has_prev, has_next, slideshow_active, ui);
            } else {
                ctx.draw_video_bottom_capsule(w, h, pb, cfg, fs, has_prev, has_next, ui);
            }
        });
        if !ok {
            self.handle_gpu_failure();
        }
    }

    fn redraw_thumb_if_visible(&mut self) {
        if self.config.thumbnail_preview
            && (self.ui.seek_hover.active || self.ui.anim.thumb_alpha.value > 0.01)
            && (self.ui.overlay_visible || self.ui.anim.overlay_alpha.value > 0.01)
            && !self.ui.settings.open
            && !self.in_audio_layout()
            && !self.is_still_image()
        {
            let s = dpi_scale_for(self.thumb_hwnd);
            let thumb = self.ui.seek_hover.thumb.clone();
            let time_sec = self.ui.seek_hover.time_sec;
            let style = self.config.glass_style;
            let ta = (self.ui.anim.thumb_alpha.value * self.ui.anim.overlay_alpha.value).clamp(0.0, 1.0);
            let gp = GlassPassParams {
                corner_radius_dip: 14.0,
                style,
                theme: self.config.ui_theme,
                light_backdrop: self.ui.anim.luma_bottom.value,
                surface_kind: 0,
                materialize: ta,
                opacity: ta,
                content_scale: 0.94 + ta * 0.06,
                cursor_dip: (0.0, 0.0),
                cursor_active: 0.0,
                press_swell: 0.0,
                screen_rect: hwnd_client_screen_rect(self.thumb_hwnd),
            };
            let fine_sc = if self.ui.dragging_seek { self.ui.fine_scrub_scale } else { 1.0 };
            let res = &self.res;
            let ok = self.thumb_surf.draw(res, s, &gp, None, |ctx, w, h, cache| {
                ctx.draw_thumb_preview_window_ex(w, h, time_sec, fine_sc, thumb.as_deref(), style, cache);
            });
            if !ok {
                self.handle_gpu_failure();
            }
        }
    }

    fn redraw_toast_if_visible(&mut self) {
        if self.in_audio_layout() {
            return;
        }
        if self.is_unified_video() && self.is_loaded() && !self.in_audio_layout() {
            self.draw_video_canvas(false);
            return;
        }
        if let Some(txt) = self.ui.toast_render_text().map(str::to_string) {
            let s = dpi_scale_for(self.toast_hwnd);
            let style = self.config.glass_style;
            let ta = self.ui.anim.toast_alpha.value.clamp(0.0, 1.0);
            let ts = self.ui.anim.toast_scale.value;
            let gp = GlassPassParams {
                corner_radius_dip: 16.0,
                style,
                theme: self.config.ui_theme,
                light_backdrop: self.ui.anim.luma_toast.value,
                surface_kind: 0,
                materialize: ta,
                opacity: ta,
                content_scale: ts,
                cursor_dip: (0.0, 0.0),
                cursor_active: 0.0,
                press_swell: 0.0,
                screen_rect: hwnd_client_screen_rect(self.toast_hwnd),
            };
            let res = &self.res;
            let ok = self.toast_surf.draw(res, s, &gp, None, |ctx, w, h, _| {
                ctx.draw_toast_window(w, h, &txt, style);
            });
            if !ok {
                self.handle_gpu_failure();
            }
        }
    }

    fn position_and_draw_thumb(&mut self, bar_x: i32, bar_y: i32, bar_px_w: i32, s: f32) {
        if !self.config.thumbnail_preview
            || (!self.ui.seek_hover.active && self.ui.anim.thumb_alpha.value <= 0.01)
            || (!self.ui.overlay_visible && self.ui.anim.overlay_alpha.value <= 0.01)
            || self.ui.settings.open
            || self.is_still_image()
            || self.in_audio_layout()
        {
            unsafe {
                let _ = ShowWindow(self.thumb_hwnd, SW_HIDE);
            }
            return;
        }
        let thumb = self.ui.seek_hover.thumb.clone();
        let (pw_dip, ph_dip) = if let Some(im) = thumb.as_ref() {
            (im.width as f32 + 12.0, im.height as f32 + 34.0)
        } else {
            (68.0, 28.0)
        };
        let pw = (pw_dip * s).round() as i32;
        let ph = (ph_dip * s).round() as i32;
        let target_hx = self.ui.seek_hover.hover_x;
        if !self.ui.anim.thumb_x_seeded {
            self.ui.anim.thumb_x.snap(target_hx);
            self.ui.anim.thumb_x_seeded = true;
        } else {
            self.ui.anim.thumb_x.set_target(target_hx);
        }
        let hx = bar_x + (self.ui.anim.thumb_x.value * s).round() as i32;
        let tx = (hx - pw / 2).clamp(bar_x, (bar_x + bar_px_w - pw).max(bar_x));
        let ta = (self.ui.anim.thumb_alpha.value * self.ui.anim.overlay_alpha.value).clamp(0.0, 1.0);
        let ty = bar_y - ph - ((12.0 - (1.0 - ta) * 5.0) * s).round() as i32;

        unsafe {
            let _ = SetWindowPos(
                self.thumb_hwnd,
                HWND::default(),
                tx,
                ty,
                pw,
                ph,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOZORDER,
            );
        }
        let time_sec = self.ui.seek_hover.time_sec;
        let style = self.config.glass_style;
        let gp = GlassPassParams {
            corner_radius_dip: 14.0,
            style,
            theme: self.config.ui_theme,
            light_backdrop: self.ui.anim.luma_bottom.value,
            surface_kind: 0,
            materialize: ta,
            opacity: ta,
            content_scale: 0.94 + ta * 0.06,
            cursor_dip: (0.0, 0.0),
            cursor_active: 0.0,
            press_swell: 0.0,
            screen_rect: hwnd_client_screen_rect(self.thumb_hwnd),
        };
        let res = &self.res;
        let ok = self.thumb_surf.draw(res, s, &gp, None, |ctx, w, h, cache| {
            ctx.draw_thumb_preview_window(w, h, time_sec, thumb.as_deref(), style, cache);
        });
        if !ok {
            self.handle_gpu_failure();
        }
    }

    fn position_and_draw_toast(&mut self, origin: POINT, cw: i32, s: f32) {
        if self.in_audio_layout() {
            unsafe {
                let _ = ShowWindow(self.toast_hwnd, SW_HIDE);
            }
            self.draw_main_window();
            return;
        }
        if self.is_unified_video() && self.is_loaded() {
            unsafe {
                let _ = ShowWindow(self.toast_hwnd, SW_HIDE);
            }
            self.draw_video_canvas(false);
            return;
        }
        let Some(txt) = self.ui.toast_render_text().map(str::to_string) else {
            unsafe {
                let _ = ShowWindow(self.toast_hwnd, SW_HIDE);
            }
            return;
        };
        let tw_dip = (self.res.measure_text_width(&txt, &self.res.fmt_small) + 34.0).clamp(96.0, 360.0);
        let th_dip = 32.0_f32;
        let tw = (tw_dip * s).round() as i32;
        let th = (th_dip * s).round() as i32;
        let tx = origin.x + (cw - tw) / 2;
        let ta = self.ui.anim.toast_alpha.value.clamp(0.0, 1.0);
        let slide_y = ((1.0 - ta) * 5.0 * s).round() as i32;
        let ty = if self.in_audio_layout() {
            origin.y - th - (8.0 * s).round() as i32 + slide_y
        } else {
            origin.y + (58.0 * s).round() as i32 - slide_y
        };
        let work = self.current_monitor_work_area();
        let (cx, cy) = clamp_rect_to_work(tx, ty, tw, th, work);
        // Ensure opaque canvas_hwnd VRAM CopyResource backdrop exists before showing toast in Empty/Audio mode
        if (!self.is_loaded() || self.in_audio_layout()) && !self.res.has_valid_backdrop() {
            self.draw_main_window();
        }
        unsafe {
            let _ = SetWindowPos(
                self.toast_hwnd,
                HWND::default(),
                cx,
                cy,
                tw,
                th,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOZORDER,
            );
        }
        let style = self.config.glass_style;
        let ts = self.ui.anim.toast_scale.value;
        let gp = GlassPassParams {
            corner_radius_dip: 16.0,
            style,
            theme: self.config.ui_theme,
            light_backdrop: self.ui.anim.luma_toast.value,
            surface_kind: 0,
            materialize: ta,
            opacity: ta,
            content_scale: ts,
            cursor_dip: (0.0, 0.0),
            cursor_active: 0.0,
            press_swell: 0.0,
            screen_rect: hwnd_client_screen_rect(self.toast_hwnd),
        };
        let res = &self.res;
        let ok = self.toast_surf.draw(res, s, &gp, None, |ctx, w, h, _| {
            ctx.draw_toast_window(w, h, &txt, style);
        });
        if !ok {
            self.handle_gpu_failure();
        }
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.ui.show_toast(msg, self.config.osd_toast);
        if self.config.osd_toast {
            unsafe {
                let _ = SetTimer(self.main_hwnd, TIMER_TOAST_HIDE, 1250, None);
            }
            let (cw, _) = self.client_size();
            let origin = self.client_screen_origin();
            let s = self.dpi_scale();
            self.refresh_backdrop_if_needed(false);
            self.position_and_draw_toast(origin, cw, s);
            self.ensure_anim_timer();
        }
    }

    fn wake_overlay(&mut self) {
        self.set_cursor_hidden(false);
        self.ui.last_mouse_move = Instant::now();
        if !self.is_loaded() || self.in_audio_layout() || self.ui.settings.open {
            return;
        }
        let need_redraw = !self.ui.overlay_visible || self.ui.anim.overlay_alpha.target < 0.5;
        self.ui.overlay_visible = true;
        self.ui.anim.overlay_alpha.set_target(1.0);
        self.ui.anim.overlay_slide.set_target(0.0);
        if need_redraw {
            self.sync_floating_geometry_and_draw();
        }
        self.ensure_anim_timer();
        self.arm_hide_timer(false);
    }

    fn arm_hide_timer(&self, fast_leave: bool) {
        unsafe {
            let _ = KillTimer(self.main_hwnd, TIMER_HIDE_OVERLAY);
        }
        if !self.is_loaded()
            || self.in_audio_layout()
            || self.config.overlay_hide_ms == 0
            || self.ui.settings.open
            || self.ui.context_menu.is_some()
            || self.ui.dragging_seek
            || self.ui.dragging_volume
            || self.ui.mouse_inside_bar
        {
            return;
        }
        let paused = self.player.as_ref().map(|p| p.state.paused && !p.state.is_still_image).unwrap_or(false);
        if paused {
            return;
        }
        let delay = if fast_leave {
            140
        } else {
            self.config.overlay_hide_ms.max(250)
        };
        unsafe {
            let _ = SetTimer(self.main_hwnd, TIMER_HIDE_OVERLAY, delay, None);
        }
    }

    fn on_hide_overlay_timer(&mut self) {
        unsafe {
            let _ = KillTimer(self.main_hwnd, TIMER_HIDE_OVERLAY);
        }
        if self.config.overlay_hide_ms == 0
            || self.ui.settings.open
            || self.ui.context_menu.is_some()
            || self.ui.dragging_seek
            || self.ui.dragging_volume
            || self.ui.mouse_inside_bar
        {
            return;
        }
        let paused = self.player.as_ref().map(|p| p.state.paused && !p.state.is_still_image).unwrap_or(false);
        if paused {
            return;
        }
        self.ui.overlay_visible = false;
        self.ui.seek_hover.active = false;
        self.ui.anim.overlay_alpha.set_target(0.0);
        self.ui.anim.overlay_slide.set_target(1.0);
        self.ui.anim.thumb_alpha.set_target(0.0);
        if !self.in_audio_layout()
            && self.is_loaded()
            && self.ui.mouse_inside_main
            && !self.ui.settings.open
            && !self.ui.playlist_panel.open
            && self.ui.context_menu.is_none()
            && unsafe { GetForegroundWindow() == self.main_hwnd }
        {
            self.set_cursor_hidden(true);
        }
        self.ensure_anim_timer();
    }

    fn update_sleep_inhibition(&mut self) {
        let want = self.config.prevent_sleep
            && !self.is_minimized()
            && self.is_loaded()
            && !self.in_audio_layout()
            && !self.is_still_image()
            && self
                .player
                .as_ref()
                .map(|p| !p.state.paused && !p.state.eof_reached)
                .unwrap_or(false);
        if want == self.sleep_inhibited {
            return;
        }
        self.sleep_inhibited = want;
        unsafe {
            let flags = if want {
                ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
            } else {
                ES_CONTINUOUS
            };
            SetThreadExecutionState(flags);
        }
    }

    fn update_vis_timer(&mut self) {
        self.update_sleep_inhibition();
        let should_run = self.is_audio_vis_active();
        let excl_active = self
            .player
            .as_ref()
            .map(|p| p.is_exclusive_output_active())
            .unwrap_or(false);
        let need_loopback = should_run
            && !excl_active
            && matches!(
                self.config.audio_vis_style,
                AudioVisStyle::Spectrum | AudioVisStyle::Waveform | AudioVisStyle::MirrorSpectrum
            );
        self.visualizer.set_loopback_needed(need_loopback);
        if !self.config.audio_visualizer {
            self.visualizer.reset_visual_energy();
            self.ui.vis_dummy_fallback = false;
            if self.in_audio_layout() {
                self.dirty_main = true;
            }
        } else if !should_run && self.in_audio_layout() {
            if self.visualizer.has_visual_energy() {
                self.dirty_main = true;
            } else {
                self.ui.vis_dummy_fallback = false;
            }
        }
        self.ensure_anim_timer();
    }

    fn schedule_config_save(&self) {
        unsafe {
            let _ = SetTimer(self.main_hwnd, TIMER_SAVE_CONFIG, 500, None);
        }
    }

    fn save_config_now(&self) {
        unsafe {
            let _ = KillTimer(self.main_hwnd, TIMER_SAVE_CONFIG);
        }
        self.config.save(&self.config_path);
    }

    fn request_dialog(&mut self, dlg: PendingDialog) {
        self.pending_dialog = Some(dlg);
        unsafe {
            let _ = PostMessageW(self.main_hwnd, WM_APP_OPEN_DIALOG, WPARAM(0), LPARAM(0));
        }
    }

    // =========================================================================
    // MEDIA LOADING & LAYOUT TRANSITIONS
    // =========================================================================
    fn open_paths(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        // Expand dropped folders (1 level)
        let mut expanded = Vec::new();
        for p in paths {
            if p.is_dir() {
                if let Ok(rd) = std::fs::read_dir(&p) {
                    for ent in rd.flatten() {
                        let ep = ent.path();
                        if ent.file_type().map(|t| t.is_file()).unwrap_or(false)
                            && classify_path(&ep).is_some()
                        {
                            expanded.push(ep);
                        }
                    }
                }
            } else if p.is_file() {
                expanded.push(p);
            }
        }
        if expanded.is_empty() {
            self.loading_file = false;
            if !self.is_loaded() {
                self.sync_floating_geometry_and_draw();
            }
            return;
        }

        let subs: Vec<PathBuf> = expanded.iter().filter(|p| is_subtitle_path(p)).cloned().collect();
        let media: Vec<PathBuf> = expanded
            .into_iter()
            .filter(|p| !is_subtitle_path(p))
            .collect();

        if media.is_empty() && !subs.is_empty() && self.is_loaded() {
            for s in &subs {
                if let Some(p) = self.player.as_ref() {
                    p.add_subtitle(s);
                }
            }
            self.show_toast(self.t("外部字幕を読み込みました", "External subtitle loaded"));
            return;
        }

        // Filter out non-media files when multiple files are dropped together, and block
        // unsafe playlist/URI/script inputs even for single-file opens so local-only playback holds.
        let is_blocked_single_input = |p: &Path| -> bool {
            let s = p.to_string_lossy();
            if s.contains("://") {
                return true;
            }
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .unwrap_or_default();
            matches!(
                ext.as_str(),
                "m3u" | "m3u8" | "pls" | "xspf" | "asx" | "strm" | "ram" | "cue"
                    | "url" | "lnk" | "exe" | "bat" | "cmd" | "ps1" | "vbs" | "js" | "hta"
            )
        };
        let valid_media: Vec<PathBuf> = if media.len() > 1 {
            media.into_iter().filter(|p| classify_path(p).is_some()).collect()
        } else {
            let blocked = media.iter().any(|p| is_blocked_single_input(p));
            if blocked {
                self.loading_file = false;
                if !self.is_loaded() {
                    self.sync_floating_geometry_and_draw();
                }
                self.show_toast(self.t("この形式は再生できません", "Unsupported file format"));
                return;
            }
            media
        };
        if valid_media.is_empty() {
            self.loading_file = false;
            if !self.is_loaded() {
                self.sync_floating_geometry_and_draw();
            }
            return;
        }

        if valid_media.len() == 1 {
            self.playlist.open_single_with_folder(valid_media[0].clone());
        } else {
            self.playlist.open_multiple(valid_media);
        }

        if let Some(cur) = self.playlist.current().cloned() {
            // Queue simultaneous dropped subtitles until MPV_EVENT_FILE_LOADED!
            self.pending_subtitles = subs;
            self.load_current_file(&cur);
        }
    }

    fn activate_still_image(&mut self, img: Arc<DecodedStillImage>) {
        self.loading_file = false;
        if let Some(p) = self.player.as_mut() {
            if p.state.loaded && !p.state.is_still_image {
                p.stop_playback();
            }
            p.reset_zoom_pan();
            p.state.loaded = true;
            p.state.file_path = img.path.to_string_lossy().into_owned();
            p.state.media_kind = MediaKind::Image;
            p.state.is_animated_image = false;
            p.state.is_still_image = true;
            p.state.eof_reached = false;
            p.state.video_w = img.width as i32;
            p.state.video_h = img.height as i32;
            p.state.rotate = 0;
            p.state.user_rotate = 0;
            p.state.flip_h = false;
            p.state.audio_delay = 0.0;
            p.state.sub_delay = 0.0;
            p.state.duration = 0.0;
            p.state.time_pos = 0.0;
        }
        let (iw, ih) = (img.width, img.height);
        self.active_still_image = Some(img);
        self.video_frame_valid = false;
        self.snap_zoom_pan_anim(0.0, 0.0, 0.0);
        if self.pending_fit_video && iw > 0 && ih > 0 {
            self.pending_fit_video = false;
            self.resize_to_original_size(true);
        }
        self.sync_smtc();
        self.sync_floating_geometry_and_draw();
        self.wake_overlay();
        self.refresh_media_info_if_open();
    }

    fn load_current_file(&mut self, path: &Path) {
        self.load_current_file_ex(path, false);
    }

    fn load_current_file_ex(&mut self, path: &Path, continuous_auto_advance: bool) {
        self.release_hold_speed();
        self.cancel_audio_micro_fade(MicroFadeCancelMode::TrackChange);
        self.snap_zoom_pan_anim(0.0, 0.0, 0.0);
        self.pan_vel_x = 0.0;
        self.pan_vel_y = 0.0;
        self.pan_last_time = None;
        if !self.is_loaded() {
            self.loading_file = true;
        }
        unsafe {
            let _ = KillTimer(self.main_hwnd, TIMER_SINGLE_CLICK);
        }
        let kind = classify_path(path).unwrap_or(MediaKind::Video);
        if kind == MediaKind::Image && self.ui.pip_active {
            self.exit_pip_silent(true);
        }
        if kind != MediaKind::Image || is_animated_image_ext(path) {
            self.stop_slideshow();
        }
        if let Some(t) = self.thumbs.as_ref() {
            t.clear_for_file(Some(path));
        }
        self.ui.seek_hover.thumb = None;
        self.ui.seek_hover.active = false;
        self.pending_fit_video = self.config.startup_size == StartupSizeMode::FitVideo && kind != MediaKind::Audio;

        self.meta_generation += 1;
        if kind == MediaKind::Audio {
            self.active_still_image = None;
            if let Some(old_cov) = self.audio_meta.cover.take() {
                self.prev_audio_cover = Some(old_cov);
                // Hold previous cover at t=0.0 until WM_APP_META_READY delivers the new track's cover,
                // ensuring a single smooth crossfade with zero double-fade snap.
                self.ui.anim.art_xfade_t.snap(0.0);
            }
            self.audio_meta = AudioMeta {
                title: path.file_stem().and_then(|s| s.to_str()).unwrap_or("Audio").to_string(),
                ..Default::default()
            };
            let mw = self
                .meta_worker
                .get_or_insert_with(|| MetaWorker::new(self.main_hwnd));
            mw.request(self.meta_generation, path.to_path_buf());
        } else {
            self.prev_audio_cover = None;
            self.ui.anim.art_xfade_t.snap(1.0);
            self.audio_meta = AudioMeta::default();
        }
        // Defer Album accent transition until WM_APP_META_READY so colors glide Cover A -> Cover B directly
        if !(kind == MediaKind::Audio && self.config.accent_color == AccentColor::Album) {
            self.sync_accent_color();
        }

        // Fast native WIC + GPU still-image path (handles CMYK/YCCK/EXIF JPEGs & instant prefetched switching!)
        let try_native_wic = kind == MediaKind::Image && !is_animated_image_ext(path) && self.is_unified_video();
        if try_native_wic {
            self.image_gen += 1;
            let gen = self.image_gen;
            let len = self.playlist.items.len();
            let cur_i = self.playlist.index;
            let wrap = self.config.loop_mode == LoopMode::All && len > 1;
            let mut neighbors = Vec::new();
            for off in [1isize, -1, 2, -2] {
                if len <= 1 {
                    break;
                }
                let ni = if wrap {
                    ((cur_i as isize + off).rem_euclid(len as isize)) as usize
                } else {
                    let cand = cur_i as isize + off;
                    if cand < 0 || cand >= len as isize {
                        continue;
                    }
                    cand as usize
                };
                if ni == cur_i {
                    continue;
                }
                if let Some(np) = self.playlist.items.get(ni) {
                    if classify_path(np) == Some(MediaKind::Image) && !is_animated_image_ext(np) {
                        neighbors.push(np.clone());
                    }
                }
            }
            let cached = self
                .image_cache
                .as_ref()
                .and_then(|ic| ic.request_current_and_prefetch(gen, path.to_path_buf(), neighbors));
            self.apply_layout_for_kind(kind);
            self.update_window_title(path);
            if let Some(img) = cached {
                self.activate_still_image(img);
            }
            self.wake_overlay();
            self.update_vis_timer();
            return;
        }

        // If a sleep fade had lowered volume before manual track switch, restore volume for the new track
        let fade_restore = self
            .sleep_timer
            .as_mut()
            .and_then(|st| st.fade_origin_vol.take());
        if let Some(orig) = fade_restore {
            if !self.is_audio_volume_locked() {
                let max_v = self.config.volume_max;
                let v = orig.clamp(0.0, max_v);
                if let Some(p) = self.player.as_mut() {
                    p.set_volume_preserve_mute(v, max_v);
                }
                self.ui.anim.vol_display.set_target(v as f32);
            }
        }

        // Apply separate audio/video mode playback state before loading so volume/speed/loop
        // are already set prior to Bit-Perfect/DoP safety checks.
        let prev_mode = self.last_active_media_mode;
        let was_speed_locked = self.is_audio_speed_locked();
        let prev_audio_st = self.config.audio_mode_state;
        let prev_video_st = self.config.video_mode_state;
        let prev_active_snap = self.capture_mode_playback_state(match prev_mode {
            Some(true) => prev_audio_st,
            Some(false) => prev_video_st,
            None => None,
        });
        self.preload_mode_rollback = Some(PreloadModeRollback {
            expected_kind: kind,
            prev_mode,
            prev_active_snap,
            prev_audio_state: prev_audio_st,
            prev_video_state: prev_video_st,
        });
        self.sync_mode_playback_state_for_kind(kind);

        let was_loaded = self.is_loaded();
        self.active_still_image = None;
        self.image_gen += 1;
        // Single <1ms header probe reads both native sample rate (for glitch-free upsampling without
        // mid-playback `ao-reload`) and ReplayGain/R128 track gain tags across audio AND video containers.
        let preload = if kind != MediaKind::Image {
            read_audio_preload_info_quick(path)
        } else {
            Default::default()
        };
        let initial_lufs_gain =
            self.prepare_preload_silence_and_lufs(path, kind, preload.replaygain_lufs, !was_loaded);
        let pre_outcome = if let Some(p) = self.player.as_mut() {
            self.video_frame_valid = false;
            self.res.invalidate_canvas();
            Some(p.load_file_with_config(
                path,
                &self.config,
                initial_lufs_gain,
                preload.sample_rate,
                continuous_auto_advance,
            ))
        } else {
            None
        };
        if let Some(out) = pre_outcome {
            self.apply_audio_volume_lock(out.lock_volume_100, true);
            // If previous track was speed-locked (e.g. DSD DoP) or mode switched, apply stored target speed now that new lock state is known
            if self.config.separate_mode_playback_state
                && !out.lock_speed_1x
                && kind != MediaKind::Image
                && (prev_mode != Some(kind == MediaKind::Audio) || was_speed_locked)
            {
                let target_spd = if kind == MediaKind::Audio {
                    self.config.audio_mode_state.map(|s| s.playback_speed)
                } else {
                    self.config.video_mode_state.map(|s| s.playback_speed)
                };
                if let Some(spd) = target_spd {
                    if let Some(p) = self.player.as_mut() {
                        p.set_speed(spd);
                    }
                }
            }
        }
        self.refresh_audio_signal_path();
        self.apply_layout_for_kind(kind);
        self.update_window_title(path);
        self.wake_overlay();
        self.update_vis_timer();
    }

    fn update_window_title(&self, path: &Path) {
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("SimplePlayer");
        let title = format!("{} - SimplePlayer", name);
        let w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let _ = SetWindowTextW(self.main_hwnd, PCWSTR(w.as_ptr()));
        }
    }

    fn apply_layout_for_kind(&mut self, kind: MediaKind) {
        let want_audio = kind == MediaKind::Audio;
        let currently_audio = self.in_audio_layout();

        if want_audio == currently_audio {
            self.apply_glass_style_all();
            self.sync_floating_geometry_and_draw();
            return;
        }
        self.res.invalidate_backdrop();
        self.res.invalidate_canvas();
        self.canvas_bg_key = None;
        self.video_frame_valid = false;

        if want_audio {
            let mut preserved_video_rect = false;
            if self.ui.pip_active {
                self.ui.pip_active = false;
                if let Some((orig_rc, _was_max, _prev_aot)) = self.pre_pip_state.take() {
                    self.saved_video_rect = orig_rc;
                    preserved_video_rect = true;
                }
                self.sync_z_order_all();
            }
            self.set_cursor_hidden(false);
            if self.is_fullscreen() {
                self.set_fullscreen(false);
            }
            if !preserved_video_rect && !self.is_maximized() && !self.is_minimized() {
                unsafe {
                    let _ = GetWindowRect(self.main_hwnd, &mut self.saved_video_rect);
                }
            }
            if self.is_maximized() {
                unsafe {
                    let _ = ShowWindow(self.main_hwnd, SW_RESTORE);
                }
            }
            WIN_FLAGS.with(|f| f.in_audio_layout.set(true));
            self.apply_glass_style_all();

            let (aw, ah) = self.audio_window_size_px();
            let work = self.current_monitor_work_area();
            let (ax, ay) = match (self.config.audio_window_x, self.config.audio_window_y) {
                (Some(x), Some(y)) => (x, y),
                _ => (work.left + (work.right - work.left - aw) / 2, work.top + (work.bottom - work.top - ah) / 2),
            };
            let (cx, cy) = clamp_rect_to_work(ax, ay, aw, ah, work);
            unsafe {
                let _ = SetWindowPos(self.main_hwnd, HWND::default(), cx, cy, aw, ah, SWP_NOZORDER);
                if self.config.audio_window_maximized {
                    let _ = ShowWindow(self.main_hwnd, SW_MAXIMIZE);
                }
            }
        } else {
            self.visualizer.set_loopback_needed(false);
            if self.is_fullscreen() {
                self.set_fullscreen(false);
            }
            if !self.is_minimized() && !self.is_fullscreen() {
                let amax = self.is_maximized();
                self.config.audio_window_maximized = amax;
                if !amax {
                    let mut rc = RECT::default();
                    unsafe {
                        let _ = GetWindowRect(self.main_hwnd, &mut rc);
                    }
                    let s = self.dpi_scale();
                    self.config.audio_window_x = Some(rc.left);
                    self.config.audio_window_y = Some(rc.top);
                    self.config.audio_window_w = (rc.right - rc.left).max((AUDIO_WIN_W as f32 * s).round() as i32);
                    self.config.audio_window_h = (rc.bottom - rc.top).max((AUDIO_WIN_H as f32 * s).round() as i32);
                } else {
                    unsafe {
                        let _ = ShowWindow(self.main_hwnd, SW_RESTORE);
                    }
                }
            }
            WIN_FLAGS.with(|f| f.in_audio_layout.set(false));
            self.apply_glass_style_all();

            let vw = (self.saved_video_rect.right - self.saved_video_rect.left).max(480);
            let vh = (self.saved_video_rect.bottom - self.saved_video_rect.top).max(300);
            let work = self.current_monitor_work_area();
            let (cx, cy) = clamp_rect_to_work(self.saved_video_rect.left, self.saved_video_rect.top, vw, vh, work);
            unsafe {
                let _ = SetWindowPos(self.main_hwnd, HWND::default(), cx, cy, vw, vh, SWP_NOZORDER);
            }
        }
        self.sync_floating_geometry_and_draw();
    }

    fn set_fullscreen(&mut self, enable: bool) {
        if self.is_fullscreen() == enable {
            return;
        }
        if enable && self.ui.pip_active {
            self.exit_pip_silent(true);
        }
        WIN_FLAGS.with(|f| f.fullscreen.set(enable));
        self.apply_glass_style_all();
        if enable {
            self.pre_fs_maximized = self.is_maximized();
            if !self.pre_fs_maximized {
                unsafe {
                    let _ = GetWindowRect(self.main_hwnd, &mut self.pre_fs_rect);
                }
            }
            let mon = self.current_monitor_full_area();
            unsafe {
                if self.pre_fs_maximized {
                    let _ = ShowWindow(self.main_hwnd, SW_RESTORE);
                }
                let _ = SetWindowPos(
                    self.main_hwnd,
                    HWND_TOP,
                    mon.left,
                    mon.top,
                    mon.right - mon.left,
                    mon.bottom - mon.top,
                    SWP_FRAMECHANGED,
                );
            }
        } else {
            let z = if self.config.always_on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
            unsafe {
                if self.pre_fs_maximized {
                    let _ = ShowWindow(self.main_hwnd, SW_MAXIMIZE);
                    let _ = SetWindowPos(self.main_hwnd, z, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                } else {
                    let w = (self.pre_fs_rect.right - self.pre_fs_rect.left).max(400);
                    let h = (self.pre_fs_rect.bottom - self.pre_fs_rect.top).max(188);
                    let _ = SetWindowPos(
                        self.main_hwnd,
                        z,
                        self.pre_fs_rect.left,
                        self.pre_fs_rect.top,
                        w,
                        h,
                        SWP_FRAMECHANGED,
                    );
                }
            }
        }
        self.sync_floating_geometry_and_draw();
    }

    fn toggle_maximize(&mut self) {
        if self.is_fullscreen() {
            self.set_fullscreen(false);
            return;
        }
        if self.ui.pip_active {
            self.exit_pip_silent(false);
        }
        unsafe {
            let _ = ShowWindow(self.main_hwnd, if self.is_maximized() { SW_RESTORE } else { SW_MAXIMIZE });
        }
    }

    fn exit_pip_silent(&mut self, restore_rect: bool) {
        if !self.ui.pip_active {
            return;
        }
        self.ui.pip_active = false;
        let saved = self.pre_pip_state.take();
        self.sync_z_order_all();
        if restore_rect {
            if let Some((rc, was_max, _prev_aot)) = saved {
                unsafe {
                    if was_max {
                        let _ = ShowWindow(self.main_hwnd, SW_MAXIMIZE);
                    } else {
                        let w = (rc.right - rc.left).max(360);
                        let h = (rc.bottom - rc.top).max(220);
                        let work = self.current_monitor_work_area();
                        let (cx, cy) = clamp_rect_to_work(rc.left, rc.top, w, h, work);
                        let _ = SetWindowPos(self.main_hwnd, HWND::default(), cx, cy, w, h, SWP_NOZORDER);
                    }
                }
            }
        }
    }

    fn toggle_pip_mode(&mut self) {
        if self.ui.pip_active {
            self.exit_pip_silent(true);
            self.show_toast(self.t("ピクチャーインピクチャー: オフ", "Picture-in-Picture: Off"));
            self.sync_floating_geometry_and_draw();
            return;
        }
        if !self.is_loaded() || self.in_audio_layout() || self.is_still_image() {
            return;
        }
        if self.is_fullscreen() {
            self.set_fullscreen(false);
        }
        let was_max = self.is_maximized();
        let saved_rc = if !was_max && !self.is_minimized() {
            let mut rc = RECT::default();
            unsafe {
                let _ = GetWindowRect(self.main_hwnd, &mut rc);
            }
            rc
        } else {
            self.saved_video_rect
        };
        let prev_aot = self.config.always_on_top;
        self.pre_pip_state = Some((saved_rc, was_max, prev_aot));
        if was_max {
            unsafe {
                let _ = ShowWindow(self.main_hwnd, SW_RESTORE);
            }
        }

        let s = self.dpi_scale();
        let work = self.current_monitor_work_area();
        let (vw, vh) = self
            .player
            .as_ref()
            .map(|p| p.state.effective_video_size())
            .unwrap_or((16, 9));
        let aspect = if vw > 0 && vh > 0 {
            (vw as f64 / vh as f64).clamp(0.45, 2.8)
        } else {
            16.0 / 9.0
        };
        let min_w = (360.0 * s).round() as i32;
        let min_h = (220.0 * s).round() as i32;
        let mut pw = (420.0 * s).round() as i32;
        let mut ph = (pw as f64 / aspect).round() as i32;
        if ph < min_h {
            ph = min_h;
            pw = (ph as f64 * aspect).round() as i32;
        }
        if pw < min_w {
            pw = min_w;
            ph = (pw as f64 / aspect).round().max(min_h as f64) as i32;
        }
        let work_w = (work.right - work.left).max(min_w);
        let work_h = (work.bottom - work.top).max(min_h);
        pw = pw.min((work_w as f32 * 0.45) as i32).max(min_w).min(work_w);
        ph = ph.min((work_h as f32 * 0.45) as i32).max(min_h).min(work_h);

        let margin = (20.0 * s).round() as i32;
        let px = work.right - pw - margin;
        let py = work.bottom - ph - margin;
        let (cx, cy) = clamp_rect_to_work(px, py, pw, ph, work);

        self.ui.pip_active = true;
        unsafe {
            let _ = SetWindowPos(self.main_hwnd, HWND_TOPMOST, cx, cy, pw, ph, SWP_SHOWWINDOW);
        }
        self.sync_z_order_all();
        self.show_toast(self.t("ピクチャーインピクチャー: オン", "Picture-in-Picture: On"));
        self.sync_floating_geometry_and_draw();
    }

    fn snap_zoom_pan_anim(&mut self, z: f64, px: f64, py: f64) {
        self.ui.anim.zoom_anim.snap(z as f32);
        self.ui.anim.pan_x_anim.snap(px as f32);
        self.ui.anim.pan_y_anim.snap(py as f32);
    }

    fn apply_zoom_delta(&mut self, delta_zoom: f64, cursor_client_px: Option<(i32, i32)>) {
        if self.in_audio_layout() || !self.is_loaded() {
            return;
        }
        if !self.config.smooth_zoom_pan {
            let pct = self.player.as_mut().map(|p| p.adjust_zoom(delta_zoom)).unwrap_or(100);
            if let Some(p) = self.player.as_ref() {
                self.snap_zoom_pan_anim(p.state.zoom, p.state.pan_x, p.state.pan_y);
            }
            self.show_toast(format!("{}: {}%", self.t("ズーム", "Zoom"), pct));
            self.sync_floating_geometry_and_draw();
            return;
        }

        let (cur_z, cur_px, cur_py) = if self.ui.anim.zoom_anim.is_active()
            || self.ui.anim.pan_x_anim.is_active()
            || self.ui.anim.pan_y_anim.is_active()
        {
            (
                self.ui.anim.zoom_anim.target as f64,
                self.ui.anim.pan_x_anim.target as f64,
                self.ui.anim.pan_y_anim.target as f64,
            )
        } else {
            let (z, px, py) = self
                .player
                .as_ref()
                .map(|p| (p.state.zoom, p.state.pan_x, p.state.pan_y))
                .unwrap_or((0.0, 0.0, 0.0));
            self.snap_zoom_pan_anim(z, px, py);
            (z, px, py)
        };
        let (cw, ch) = self.client_size();
        let (nx, ny) = cursor_client_px
            .map(|(cx, cy)| (cx as f64 / cw.max(1) as f64 - 0.5, cy as f64 / ch.max(1) as f64 - 0.5))
            .unwrap_or((0.0, 0.0));
        let (nz, npx, npy) = compute_cursor_zoom_pan(cur_z, cur_z + delta_zoom, cur_px, cur_py, nx, ny);
        self.ui.anim.zoom_anim.set_target(nz as f32);
        self.ui.anim.pan_x_anim.set_target(npx as f32);
        self.ui.anim.pan_y_anim.set_target(npy as f32);
        let pct = (2.0_f64.powf(nz) * 100.0).round() as i32;
        self.show_toast(format!("{}: {}%", self.t("ズーム", "Zoom"), pct));
        self.ensure_anim_timer();
    }

    fn trigger_seek_ripple(&mut self, delta_sec: f64) {
        if self.is_still_image() {
            return;
        }
        let side: i8 = if delta_sec >= 0.0 { 1 } else { -1 };
        let step_i = delta_sec.round() as i32;
        let now = Instant::now();
        let new_expires = now + Duration::from_millis(900);
        let total = if let Some(prev) = self.ui.seek_ripple.as_mut() {
            if prev.side == side && now <= prev.expires_at {
                prev.acc_sec = prev.acc_sec.saturating_add(step_i);
                prev.expires_at = new_expires;
                prev.acc_sec
            } else {
                prev.side = side;
                prev.acc_sec = step_i;
                prev.expires_at = new_expires;
                step_i
            }
        } else {
            self.ui.seek_ripple = Some(SeekRippleState {
                side,
                acc_sec: step_i,
                expires_at: new_expires,
            });
            step_i
        };
        self.ui.anim.seek_ripple_t.snap(0.0);
        self.ui.anim.seek_ripple_t.set_target(1.0);
        if self.is_unified_video() && !self.in_audio_layout() {
            self.dirty_main = true;
            self.ensure_anim_timer();
        } else {
            let unit = self.t("秒", "s");
            let msg = if total >= 0 {
                format!("+{}{}", total, unit)
            } else {
                format!("{}{}", total, unit)
            };
            self.show_toast(msg);
        }
    }

    fn can_engage_hold_speed(&self) -> bool {
        self.config.hold_speed_enabled
            && self.is_loaded()
            && !self.is_still_image()
            && !self.in_audio_layout()
            && !self.is_audio_speed_locked()
            && !matches!(
                self.audio_micro_fade,
                Some(f) if f.kind == MicroFadeKind::FadeOutPause
            )
            && self
                .player
                .as_ref()
                .map(|p| !p.state.paused && !p.state.eof_reached)
                .unwrap_or(false)
    }

    fn engage_hold_speed(&mut self) {
        if !self.can_engage_hold_speed() || self.ui.hold_speed_active {
            return;
        }
        self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
        let cur = self.player.as_ref().map(|p| p.state.speed).unwrap_or(1.0);
        let rate = self.config.hold_speed_rate.clamp(1.25, 4.0);
        self.hold_speed_origin = Some(cur);
        if let Some(p) = self.player.as_mut() {
            p.set_speed(rate);
        }
        self.ui.hold_speed_active = true;
        self.ui.hold_speed_rate = rate;
        self.ui.anim.hold_speed_alpha.set_target(1.0);
        if !self.is_unified_video() {
            self.show_toast(format!("» {:.1}x", rate));
        }
        self.dirty_main = true;
        self.ensure_anim_timer();
    }

    fn release_hold_speed(&mut self) {
        unsafe {
            let _ = KillTimer(self.main_hwnd, TIMER_HOLD_SPEED);
        }
        self.hold_speed_mouse_armed = false;
        self.hold_speed_key_armed = false;
        self.hold_speed_key_vk = None;
        if self.ui.hold_speed_active {
            self.ui.hold_speed_active = false;
            self.ui.anim.hold_speed_alpha.set_target(0.0);
            if let Some(orig) = self.hold_speed_origin.take() {
                if !self.is_audio_speed_locked() {
                    if let Some(p) = self.player.as_mut() {
                        p.set_speed(orig);
                    }
                }
            }
            self.dirty_main = true;
            self.ensure_anim_timer();
        } else {
            self.hold_speed_origin = None;
        }
    }

    fn should_use_audio_micro_fade(&self) -> bool {
        self.config.audio_micro_fade
            && self.is_loaded()
            && !self.is_still_image()
            && !self.is_audio_volume_locked()
            && !self.is_dsp_bypassed()
            && self
                .sleep_timer
                .as_ref()
                .and_then(|s| s.fade_origin_vol)
                .is_none()
    }

    fn toggle_play_pause_with_fade(&mut self) {
        self.release_hold_speed();
        if !self.should_use_audio_micro_fade() {
            self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
            if let Some(p) = self.player.as_mut() {
                p.toggle_pause();
            }
            self.ui.anim.play_pulse.impulse(6.5);
            self.wake_overlay();
            self.update_vis_timer();
            self.sync_smtc();
            self.sync_floating_geometry_and_draw();
            return;
        }
        let max_v = self.config.volume_max;
        let now = Instant::now();
        // Rapid double-press reversal during an active pause/resume fade
        if let Some(prev) = self.audio_micro_fade {
            if matches!(prev.kind, MicroFadeKind::FadeOutPause | MicroFadeKind::FadeInResume) {
                let (cur_v, _) = prev.current_volume(now);
                let next_kind = if prev.kind == MicroFadeKind::FadeOutPause {
                    MicroFadeKind::FadeInResume
                } else {
                    MicroFadeKind::FadeOutPause
                };
                let to_vol = if next_kind == MicroFadeKind::FadeOutPause { 0.0 } else { prev.restore_vol };
                self.audio_micro_fade = Some(AudioMicroFade {
                    kind: next_kind,
                    start_at: now,
                    duration_ms: 68.0,
                    from_vol: cur_v,
                    to_vol,
                    restore_vol: prev.restore_vol,
                });
                self.ui.anim.play_pulse.impulse(6.5);
                self.wake_overlay();
                self.ensure_anim_timer();
                return;
            }
            self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
        }
        let (paused, eof, muted, cur_vol) = match self.player.as_ref() {
            Some(p) => (p.state.paused, p.state.eof_reached, p.state.muted, p.state.volume),
            None => return,
        };
        if muted || cur_vol <= 0.5 || eof {
            if let Some(p) = self.player.as_mut() {
                p.toggle_pause();
            }
            self.ui.anim.play_pulse.impulse(6.5);
            self.wake_overlay();
            self.update_vis_timer();
            self.sync_smtc();
            self.sync_floating_geometry_and_draw();
            return;
        }
        if paused {
            // Unpause silently at 0% then fade up over 70ms
            if let Some(p) = self.player.as_mut() {
                p.set_micro_fade_volume(true, 0.0, max_v);
                p.set_paused(false);
            }
            self.audio_micro_fade = Some(AudioMicroFade {
                kind: MicroFadeKind::FadeInResume,
                start_at: now,
                duration_ms: 70.0,
                from_vol: 0.0,
                to_vol: cur_vol,
                restore_vol: cur_vol,
            });
        } else {
            // Fade down to 0% over 68ms, then pause and restore state volume cleanly
            self.audio_micro_fade = Some(AudioMicroFade {
                kind: MicroFadeKind::FadeOutPause,
                start_at: now,
                duration_ms: 68.0,
                from_vol: cur_vol,
                to_vol: 0.0,
                restore_vol: cur_vol,
            });
        }
        self.ui.anim.play_pulse.impulse(6.5);
        self.wake_overlay();
        self.update_vis_timer();
        self.sync_smtc();
        self.sync_floating_geometry_and_draw();
        self.ensure_anim_timer();
    }

    fn toggle_mute_with_fade(&mut self) {
        if self.is_audio_volume_locked() {
            self.show_toast(self.t(
                "厳密ビットパーフェクト／DoP 中は音量 100% 固定です（DAC側で調整してください）",
                "Volume is locked at 100% in Strict Bit-Perfect / DoP mode",
            ));
            return;
        }
        let max_v = self.config.volume_max;
        let playing = self
            .player
            .as_ref()
            .map(|p| !p.state.paused && !p.state.eof_reached)
            .unwrap_or(false);
        if !self.should_use_audio_micro_fade() || !playing {
            self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
            let muted = if let Some(p) = self.player.as_mut() {
                p.toggle_mute();
                p.state.muted
            } else {
                false
            };
            self.config.muted = muted;
            self.schedule_config_save();
            self.update_vis_timer();
            self.show_toast(if muted {
                self.t("ミュート", "Muted")
            } else {
                self.t("ミュート解除", "Unmuted")
            });
            self.sync_floating_geometry_and_draw();
            return;
        }
        let now = Instant::now();
        if let Some(prev) = self.audio_micro_fade {
            if matches!(prev.kind, MicroFadeKind::FadeOutMute | MicroFadeKind::FadeInUnmute) {
                let (cur_v, _) = prev.current_volume(now);
                let next_kind = if prev.kind == MicroFadeKind::FadeOutMute {
                    MicroFadeKind::FadeInUnmute
                } else {
                    MicroFadeKind::FadeOutMute
                };
                let will_mute = next_kind == MicroFadeKind::FadeOutMute;
                self.audio_micro_fade = Some(AudioMicroFade {
                    kind: next_kind,
                    start_at: now,
                    duration_ms: 65.0,
                    from_vol: cur_v,
                    to_vol: if will_mute { 0.0 } else { prev.restore_vol },
                    restore_vol: prev.restore_vol,
                });
                self.config.muted = will_mute;
                self.schedule_config_save();
                self.show_toast(if will_mute { self.t("ミュート", "Muted") } else { self.t("ミュート解除", "Unmuted") });
                self.ensure_anim_timer();
                return;
            }
            self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
            // If committing FadeOutPause just paused playback, toggle mute immediately without starting a fade
            let still_playing = self
                .player
                .as_ref()
                .map(|p| !p.state.paused && !p.state.eof_reached)
                .unwrap_or(false);
            if !still_playing {
                let muted = if let Some(p) = self.player.as_mut() {
                    p.toggle_mute();
                    p.state.muted
                } else {
                    false
                };
                self.config.muted = muted;
                self.schedule_config_save();
                self.update_vis_timer();
                self.show_toast(if muted {
                    self.t("ミュート", "Muted")
                } else {
                    self.t("ミュート解除", "Unmuted")
                });
                self.sync_floating_geometry_and_draw();
                return;
            }
        }
        let (was_muted, cur_vol) = match self.player.as_ref() {
            Some(p) => (p.state.muted, p.state.volume),
            None => return,
        };
        if cur_vol <= 0.5 {
            let muted = if let Some(p) = self.player.as_mut() {
                p.toggle_mute();
                p.state.muted
            } else {
                !was_muted
            };
            self.config.muted = muted;
            self.schedule_config_save();
            self.update_vis_timer();
            self.show_toast(if muted { self.t("ミュート", "Muted") } else { self.t("ミュート解除", "Unmuted") });
            self.sync_floating_geometry_and_draw();
            return;
        }
        if was_muted {
            if let Some(p) = self.player.as_mut() {
                p.set_micro_fade_volume(true, 0.0, max_v);
                p.set_mute(false);
            }
            self.audio_micro_fade = Some(AudioMicroFade {
                kind: MicroFadeKind::FadeInUnmute,
                start_at: now,
                duration_ms: 68.0,
                from_vol: 0.0,
                to_vol: cur_vol,
                restore_vol: cur_vol,
            });
            self.config.muted = false;
            self.show_toast(self.t("ミュート解除", "Unmuted"));
        } else {
            self.audio_micro_fade = Some(AudioMicroFade {
                kind: MicroFadeKind::FadeOutMute,
                start_at: now,
                duration_ms: 65.0,
                from_vol: cur_vol,
                to_vol: 0.0,
                restore_vol: cur_vol,
            });
            self.config.muted = true;
            self.show_toast(self.t("ミュート", "Muted"));
        }
        self.schedule_config_save();
        self.update_vis_timer();
        self.sync_floating_geometry_and_draw();
        self.ensure_anim_timer();
    }

    fn set_always_on_top(&mut self, enable: bool) {
        self.config.always_on_top = enable;
        WIN_FLAGS.with(|f| f.always_on_top.set(enable));
        self.sync_z_order_all();
        self.schedule_config_save();
        self.show_toast(if enable {
            self.t("最前面表示: オン", "Always on Top: On")
        } else {
            self.t("最前面表示: オフ", "Always on Top: Off")
        });
        self.sync_floating_geometry_and_draw();
    }

    fn resize_to_original_size(&mut self, silent: bool) {
        if self.in_audio_layout() || !self.is_loaded() {
            return;
        }
        let (vw, vh) = self
            .player
            .as_ref()
            .map(|p| p.state.effective_video_size())
            .unwrap_or((0, 0));
        if vw <= 0 || vh <= 0 {
            return;
        }
        if self.is_fullscreen() {
            self.set_fullscreen(false);
        }
        if self.is_maximized() {
            unsafe {
                let _ = ShowWindow(self.main_hwnd, SW_RESTORE);
            }
        }
        if let Some(p) = self.player.as_mut() {
            p.reset_zoom_pan();
        }
        self.snap_zoom_pan_anim(0.0, 0.0, 0.0);

        let s = self.dpi_scale();
        let min_w = (360.0 * s).round() as i32;
        let min_h = (220.0 * s).round() as i32;
        let work = self.current_monitor_work_area();
        let max_w = (work.right - work.left).max(min_w);
        let max_h = (work.bottom - work.top).max(min_h);

        // Preserve exact aspect ratio; scale down if exceeding monitor work area
        let (mut tw, mut th, fitted) = if vw <= max_w && vh <= max_h {
            (vw, vh, false)
        } else {
            let scale = (max_w as f64 / vw as f64).min(max_h as f64 / vh as f64);
            (
                (vw as f64 * scale).round() as i32,
                (vh as f64 * scale).round() as i32,
                true,
            )
        };
        let mut min_clamped = false;
        if tw < min_w || th < min_h {
            min_clamped = true;
            let up = (min_w as f64 / tw.max(1) as f64).max(min_h as f64 / th.max(1) as f64);
            tw = ((tw as f64 * up).round() as i32).min(max_w);
            th = ((th as f64 * up).round() as i32).min(max_h);
        }

        let mut cur = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.main_hwnd, &mut cur);
        }
        let cx = (cur.left + cur.right) / 2;
        let cy = (cur.top + cur.bottom) / 2;
        let (nx, ny) = clamp_rect_to_work(cx - tw / 2, cy - th / 2, tw, th, work);

        unsafe {
            let _ = SetWindowPos(self.main_hwnd, HWND::default(), nx, ny, tw, th, SWP_NOZORDER);
        }
        self.sync_floating_geometry_and_draw();
        if !silent {
            if fitted {
                self.show_toast(format!("{} ({}×{})", self.t("画面にフィット", "Fit to Screen"), tw, th));
            } else if min_clamped {
                self.show_toast(format!("{} ({}×{})", self.t("最小サイズに調整", "Adjusted to Min Size"), tw, th));
            } else {
                self.show_toast(format!("{} ({}×{})", self.t("オリジナルサイズ", "Original Size"), vw, vh));
            }
        }
    }

    // =========================================================================
    // ACTIONS, CONTEXT MENU & INDEPENDENT SETTINGS WINDOW
    // =========================================================================
    fn execute_action(&mut self, action: Action) {
        let lang = self.config.ui_language;
        match action {
            Action::PlayPause => {
                if self.is_still_image() {
                    self.execute_action(Action::ToggleSlideshow);
                } else {
                    self.toggle_play_pause_with_fade();
                }
            }
            Action::SeekBack => {
                if self.is_still_image() {
                    self.prev_file();
                } else {
                    let step = self.config.seek_step_sec;
                    let est = self.player.as_ref().map(|p| (p.state.time_pos - step).max(0.0));
                    self.mark_manual_seek(est);
                    if let Some(p) = self.player.as_mut() {
                        p.seek_relative(-step);
                    }
                    self.trigger_seek_ripple(-step);
                }
            }
            Action::SeekForward => {
                if self.is_still_image() {
                    self.next_file();
                } else {
                    let step = self.config.seek_step_sec;
                    let est = self.player.as_ref().map(|p| p.state.time_pos + step);
                    self.mark_manual_seek(est);
                    if let Some(p) = self.player.as_mut() {
                        p.seek_relative(step);
                    }
                    self.trigger_seek_ripple(step);
                }
            }
            Action::SeekBackFine => {
                if !self.is_still_image() {
                    let step = self.config.seek_fine_sec;
                    let est = self.player.as_ref().map(|p| (p.state.time_pos - step).max(0.0));
                    self.mark_manual_seek(est);
                    if let Some(p) = self.player.as_mut() {
                        p.seek_relative(-step);
                    }
                    self.show_toast(if is_en(lang) { format!("-{}s", step) } else { format!("-{}秒", step) });
                }
            }
            Action::SeekForwardFine => {
                if !self.is_still_image() {
                    let step = self.config.seek_fine_sec;
                    let est = self.player.as_ref().map(|p| p.state.time_pos + step);
                    self.mark_manual_seek(est);
                    if let Some(p) = self.player.as_mut() {
                        p.seek_relative(step);
                    }
                    self.show_toast(if is_en(lang) { format!("+{}s", step) } else { format!("+{}秒", step) });
                }
            }
            Action::LongSeekBack => {
                if !self.is_still_image() {
                    let step = self.config.edge_seek_sec;
                    let est = self.player.as_ref().map(|p| (p.state.time_pos - step).max(0.0));
                    self.mark_manual_seek(est);
                    if let Some(p) = self.player.as_mut() {
                        p.seek_relative(-step);
                    }
                    self.trigger_seek_ripple(-step);
                }
            }
            Action::LongSeekForward => {
                if !self.is_still_image() {
                    let step = self.config.edge_seek_sec;
                    let est = self.player.as_ref().map(|p| p.state.time_pos + step);
                    self.mark_manual_seek(est);
                    if let Some(p) = self.player.as_mut() {
                        p.seek_relative(step);
                    }
                    self.trigger_seek_ripple(step);
                }
            }
            Action::ToggleShuffle => {
                let next = !self.config.shuffle;
                self.config.shuffle = next;
                self.playlist.set_shuffle(next);
                self.schedule_config_save();
                self.show_toast(if next {
                    self.t("シャッフル: オン", "Shuffle: On")
                } else {
                    self.t("シャッフル: オフ", "Shuffle: Off")
                });
                if self.in_audio_layout() {
                    self.draw_main_window();
                } else if self.is_unified_video() && self.is_loaded() {
                    self.draw_video_canvas(false);
                }
            }
            Action::VolumeUp => {
                let step = self.config.volume_step;
                self.adjust_volume(step);
            }
            Action::VolumeDown => {
                let step = self.config.volume_step;
                self.adjust_volume(-step);
            }
            Action::Mute => {
                self.toggle_mute_with_fade();
            }
            Action::ToggleLoudnessNorm => {
                let next_mode = if self.config.effective_loudness_norm_mode() == LoudnessNormMode::Off {
                    LoudnessNormMode::TrackLufs
                } else {
                    LoudnessNormMode::Off
                };
                self.config.set_loudness_norm_mode(next_mode);
                self.ui.anim.seg_pos[32].set_target(match next_mode {
                    LoudnessNormMode::Off => 0.0,
                    LoudnessNormMode::TrackLufs => 1.0,
                    LoudnessNormMode::Dynamic => 2.0,
                });
                if next_mode == LoudnessNormMode::TrackLufs {
                    if let Some(cur) = self.playlist.current().cloned() {
                        self.request_silence_analysis_for_current(&cur);
                    }
                } else if let Some(p) = self.player.as_mut() {
                    p.set_track_lufs_gain_db(None, &self.config);
                }
                self.sync_audio_pipeline_live(false, false);
                self.schedule_config_save();
                let bypassed = self.is_dsp_bypassed();
                let mut msg = match next_mode {
                    LoudnessNormMode::TrackLufs => format!(
                        "{}: {} ({} LUFS)",
                        tr(lang, "音量正規化", "Loudness Norm"),
                        next_mode.label(lang),
                        self.config.loudness_target_lufs
                    ),
                    _ => fmt_loudness_toast(lang, false),
                };
                if bypassed && next_mode != LoudnessNormMode::Off {
                    msg.push_str(tr(lang, "（ビットパーフェクト／DoP 中はバイパス）", " (bypassed in Bit-Perfect / DoP)"));
                }
                self.show_toast(msg);
                if self.ui.settings.open {
                    self.draw_settings();
                }
            }
            Action::AudioDelayPlus => {
                if !self.is_loaded() || self.is_still_image() {
                    return;
                }
                if let Some(sec) = self.player.as_mut().map(|p| p.adjust_audio_delay(0.05)) {
                    self.show_toast(fmt_delay_toast(lang, true, sec));
                }
            }
            Action::AudioDelayMinus => {
                if !self.is_loaded() || self.is_still_image() {
                    return;
                }
                if let Some(sec) = self.player.as_mut().map(|p| p.adjust_audio_delay(-0.05)) {
                    self.show_toast(fmt_delay_toast(lang, true, sec));
                }
            }
            Action::AudioDelayReset => {
                if !self.is_loaded() || self.is_still_image() {
                    return;
                }
                if let Some(sec) = self.player.as_mut().map(|p| p.set_audio_delay(0.0)) {
                    self.show_toast(fmt_delay_toast(lang, true, sec));
                }
            }
            Action::SubDelayPlus => {
                if !self.is_loaded() || self.is_still_image() || self.in_audio_layout() {
                    return;
                }
                if let Some(sec) = self.player.as_mut().map(|p| p.adjust_sub_delay(0.05)) {
                    self.show_toast(fmt_delay_toast(lang, false, sec));
                }
            }
            Action::SubDelayMinus => {
                if !self.is_loaded() || self.is_still_image() || self.in_audio_layout() {
                    return;
                }
                if let Some(sec) = self.player.as_mut().map(|p| p.adjust_sub_delay(-0.05)) {
                    self.show_toast(fmt_delay_toast(lang, false, sec));
                }
            }
            Action::SubDelayReset => {
                if !self.is_loaded() || self.is_still_image() || self.in_audio_layout() {
                    return;
                }
                if let Some(sec) = self.player.as_mut().map(|p| p.set_sub_delay(0.0)) {
                    self.show_toast(fmt_delay_toast(lang, false, sec));
                }
            }
            Action::RotateCw => {
                if !self.is_loaded() || self.in_audio_layout() {
                    return;
                }
                if let Some(deg) = self.player.as_mut().map(|p| p.rotate_step(90)) {
                    self.video_frame_valid = false;
                    self.show_toast(fmt_rotation_toast(lang, deg));
                    self.sync_floating_geometry_and_draw();
                }
            }
            Action::RotateCcw => {
                if !self.is_loaded() || self.in_audio_layout() {
                    return;
                }
                if let Some(deg) = self.player.as_mut().map(|p| p.rotate_step(-90)) {
                    self.video_frame_valid = false;
                    self.show_toast(fmt_rotation_toast(lang, deg));
                    self.sync_floating_geometry_and_draw();
                }
            }
            Action::FlipHorizontal => {
                if !self.is_loaded() || self.in_audio_layout() {
                    return;
                }
                if let Some(flipped) = self.player.as_mut().map(|p| p.toggle_flip_h()) {
                    self.video_frame_valid = false;
                    self.show_toast(fmt_flip_toast(lang, flipped));
                    self.sync_floating_geometry_and_draw();
                }
            }
            Action::CopyImage => {
                if let Some(img) = self.active_still_image.as_ref() {
                    let (rot, flip) = self
                        .player
                        .as_ref()
                        .map(|p| (p.state.user_rotate, p.state.flip_h))
                        .unwrap_or((0, false));
                    match copy_still_image_to_clipboard(self.main_hwnd, img, rot, flip) {
                        Ok(()) => self.show_toast(self.t("画像をクリップボードにコピーしました", "Image copied to clipboard")),
                        Err(e) => self.show_toast(e),
                    }
                } else if self.is_loaded() {
                    self.show_toast(self.t("画像表示中のみコピーできます", "Copy image is available for still images"));
                }
            }
            Action::ToggleSlideshow => {
                if !self.is_still_image() {
                    return;
                }
                if self.playlist.items.len() <= 1 {
                    self.show_toast(self.t("フォルダ内に他の画像がありません", "No other images in folder"));
                    return;
                }
                let next = !self.slideshow_active;
                self.set_slideshow(next);
                self.show_toast(fmt_slideshow_toast(lang, next, self.config.slideshow_interval_sec));
                self.sync_floating_geometry_and_draw();
            }
            Action::Fullscreen => self.set_fullscreen(!self.is_fullscreen()),
            Action::TogglePip => self.toggle_pip_mode(),
            Action::OriginalSize => self.resize_to_original_size(false),
            Action::FitWindow => {
                if self.in_audio_layout() || !self.is_loaded() {
                    return;
                }
                if self.config.smooth_zoom_pan {
                    if let Some(p) = self.player.as_ref() {
                        if !self.ui.anim.zoom_anim.is_active() {
                            self.snap_zoom_pan_anim(p.state.zoom, p.state.pan_x, p.state.pan_y);
                        }
                    }
                    self.ui.anim.zoom_anim.set_target(0.0);
                    self.ui.anim.pan_x_anim.set_target(0.0);
                    self.ui.anim.pan_y_anim.set_target(0.0);
                    self.show_toast(self.t("ウィンドウにフィット", "Fit to window"));
                    self.ensure_anim_timer();
                } else {
                    if let Some(p) = self.player.as_mut() {
                        p.reset_zoom_pan();
                    }
                    self.snap_zoom_pan_anim(0.0, 0.0, 0.0);
                    self.show_toast(self.t("ウィンドウにフィット", "Fit to window"));
                    self.sync_floating_geometry_and_draw();
                }
            }
            Action::AlwaysOnTop => self.set_always_on_top(!self.config.always_on_top),
            Action::NextFile => self.next_file(),
            Action::PrevFile => self.prev_file(),
            Action::ToggleLoop => {
                let next_mode = self.config.loop_mode.next();
                self.config.loop_mode = next_mode;
                self.config.loop_file = next_mode == LoopMode::One;
                self.config.end_action = match next_mode {
                    LoopMode::Off => EndAction::Stop,
                    LoopMode::All => EndAction::LoopAll,
                    LoopMode::One => EndAction::LoopOne,
                };
                let waiting_sleep = self
                    .sleep_timer
                    .as_ref()
                    .map(|s| s.waiting_track_end)
                    .unwrap_or(false);
                if waiting_sleep && next_mode == LoopMode::One {
                    if let Some(st) = self.sleep_timer.as_mut() {
                        st.loop_one_overridden = true;
                    }
                    if let Some(p) = self.player.as_mut() {
                        p.set_loop(false);
                    }
                } else {
                    if waiting_sleep {
                        if let Some(st) = self.sleep_timer.as_mut() {
                            st.loop_one_overridden = false;
                        }
                    }
                    if let Some(p) = self.player.as_mut() {
                        p.set_loop(next_mode == LoopMode::One);
                    }
                }
                self.schedule_config_save();
                self.show_toast(format!("{}: {}", self.t("ループ", "Loop"), next_mode.label(lang)));
                self.sync_floating_geometry_and_draw();
            }
            Action::SpeedUp => {
                if self.is_audio_speed_locked() {
                    self.show_toast(self.t(
                        "厳密ビットパーフェクト／DoP 中は再生速度 1.00x 固定です",
                        "Speed is locked at 1.00x in Strict Bit-Perfect / DoP mode",
                    ));
                    return;
                }
                self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
                self.release_hold_speed();
                let step = self.config.speed_step;
                let s = self.player.as_mut().map(|p| p.adjust_speed(step)).unwrap_or(1.0);
                self.on_playback_speed_changed(s);
                self.show_toast(format!("{}: {:.2}x", self.t("再生速度", "Speed"), s));
                self.sync_floating_geometry_and_draw();
            }
            Action::SpeedDown => {
                if self.is_audio_speed_locked() {
                    self.show_toast(self.t(
                        "厳密ビットパーフェクト／DoP 中は再生速度 1.00x 固定です",
                        "Speed is locked at 1.00x in Strict Bit-Perfect / DoP mode",
                    ));
                    return;
                }
                self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
                self.release_hold_speed();
                let step = self.config.speed_step;
                let s = self.player.as_mut().map(|p| p.adjust_speed(-step)).unwrap_or(1.0);
                self.on_playback_speed_changed(s);
                self.show_toast(format!("{}: {:.2}x", self.t("再生速度", "Speed"), s));
                self.sync_floating_geometry_and_draw();
            }
            Action::SpeedReset => {
                self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
                self.release_hold_speed();
                if let Some(p) = self.player.as_mut() {
                    p.set_speed(1.0);
                }
                self.on_playback_speed_changed(1.0);
                self.show_toast(format!("{}: 1.00x", self.t("再生速度", "Speed")));
                self.sync_floating_geometry_and_draw();
            }
            Action::FrameStep => {
                if let Some(p) = self.player.as_ref() {
                    p.frame_step();
                }
                self.show_toast(self.t("コマ送り", "Frame step forward"));
            }
            Action::FrameBackStep => {
                if let Some(p) = self.player.as_ref() {
                    p.frame_back_step();
                }
                self.show_toast(self.t("コマ戻し", "Frame step back"));
            }
            Action::Screenshot => {
                let dir = self.config.resolved_screenshot_dir();
                let fmt = self.config.screenshot_format;
                let res = if let Some(img) = self.active_still_image.as_ref() {
                    let (rot, flip) = self
                        .player
                        .as_ref()
                        .map(|p| (p.state.user_rotate, p.state.flip_h))
                        .unwrap_or((0, false));
                    let ext = if fmt == ScreenshotFormat::Webp { "png" } else { fmt.mpv_name() };
                    let stem = img
                        .path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("image");
                    let out = dir.join(format!("SimplePlayer_{}.{}", stem, ext));
                    save_still_image_wic_transformed(img, rot, flip, &out, fmt)
                        .map(|()| out.to_string_lossy().into_owned())
                } else {
                    self.player
                        .as_ref()
                        .map(|p| p.take_screenshot(&dir, fmt, lang))
                        .unwrap_or_else(|| Err(self.t("映像がありません", "No video available").into()))
                };
                match res {
                    Ok(_) => self.show_toast(self.t("スクリーンショットを保存しました", "Screenshot saved")),
                    Err(e) => self.show_toast(e),
                }
            }
            Action::CycleSubtitle => {
                let msg = if let Some(p) = self.player.as_mut() {
                    p.refresh_tracks();
                    p.cycle_subtitle(lang)
                } else {
                    String::new()
                };
                if !msg.is_empty() {
                    self.show_toast(msg);
                }
            }
            Action::CycleAudio => {
                let msg = if let Some(p) = self.player.as_mut() {
                    p.refresh_tracks();
                    p.cycle_audio(lang)
                } else {
                    String::new()
                };
                if !msg.is_empty() {
                    self.show_toast(msg);
                }
            }
            Action::ZoomIn => {
                self.apply_zoom_delta(0.15, None);
            }
            Action::ZoomOut => {
                self.apply_zoom_delta(-0.15, None);
            }
            Action::OpenFile => self.request_dialog(PendingDialog::OpenMedia),
            Action::ToggleMediaInfo => self.toggle_media_info(),
            Action::OpenSettings => self.toggle_settings(),
            Action::Quit => unsafe {
                let _ = PostMessageW(self.main_hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            },
        }
    }

    fn adjust_volume(&mut self, delta: f64) {
        if self.is_audio_volume_locked() {
            self.show_toast(self.t(
                "厳密ビットパーフェクト／DoP 中は音量 100% 固定です（DAC側で調整してください）",
                "Volume is locked at 100% in Strict Bit-Perfect / DoP mode",
            ));
            return;
        }
        self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
        let max_v = self.config.volume_max;
        let (vol, muted) = if let Some(p) = self.player.as_mut() {
            let next = p.state.volume + delta;
            p.set_volume(next, max_v);
            (p.state.volume, p.state.muted)
        } else {
            return;
        };
        self.config.volume = vol;
        self.config.muted = muted;
        self.ui.anim.vol_display.set_target(vol as f32);
        self.schedule_config_save();
        self.update_vis_timer();
        self.show_toast(format!("{}: {}%", self.t("音量", "Volume"), vol.round() as i32));
        self.sync_floating_geometry_and_draw();
        self.ensure_anim_timer();
    }

    fn prev_file(&mut self) {
        let wrap = self.config.loop_mode == LoopMode::All;
        if let Some(p) = self.playlist.move_prev_wrap(wrap).cloned() {
            self.load_current_file(&p);
        } else {
            self.show_toast(self.t("最初のファイルです", "First file in folder"));
        }
    }

    fn next_file(&mut self) {
        let wrap = self.config.loop_mode == LoopMode::All;
        if let Some(p) = self.playlist.move_next_wrap(wrap).cloned() {
            self.load_current_file(&p);
        } else {
            self.show_toast(self.t("最後のファイルです", "Last file in folder"));
        }
    }

    fn next_file_continuous(&mut self) {
        let wrap = self.config.loop_mode == LoopMode::All;
        if let Some(p) = self.playlist.move_next_wrap(wrap).cloned() {
            self.load_current_file_ex(&p, true);
        }
    }

    fn toggle_playlist_panel(&mut self) {
        if self.ui.playlist_panel.open {
            self.close_playlist_panel();
        } else {
            if self.last_playlist_close.map(|t| t.elapsed().as_millis() < 220).unwrap_or(false) {
                return;
            }
            self.open_playlist_panel();
        }
    }

    fn open_playlist_panel(&mut self) {
        if self.playlist.items.is_empty() {
            return;
        }
        self.set_cursor_hidden(false);
        self.close_menus();
        self.close_settings();
        self.ui.playlist_panel.open = true;
        self.ui.playlist_panel.hovered = None;
        self.ui.playlist_panel.dragging_scroll = false;

        let s = self.dpi_scale();
        let (cw, ch) = self.client_size();
        let ch_dip = ch as f32 / s;
        let row_h = 30.0_f32;
        let max_h = if !self.in_audio_layout() && self.config.control_bar_pos == ControlBarPosition::Bottom {
            (ch_dip - 56.0 - 102.0).clamp(132.0, PLAYLIST_WIN_H as f32)
        } else {
            PLAYLIST_WIN_H as f32
        };
        let ph_dip = (112.0 + self.playlist.items.len().max(1) as f32 * row_h + 10.0).clamp(156.0, max_h);

        // Auto-scroll so the currently playing item is cleanly visible near top-third
        let list_h = (ph_dip - 118.0).max(32.0);
        let max_s = (self.playlist.items.len() as f32 * row_h + 4.0 - list_h).max(0.0);
        let desired = (self.playlist.index as f32 * row_h - list_h * 0.35).clamp(0.0, max_s);
        self.ui.playlist_panel.scroll_y = desired;
        self.ui.playlist_panel.scroll_target = desired;
        self.ui.anim.playlist_scroll_y.snap(desired);
        self.ui.anim.playlist_alpha.snap(0.0);
        self.ui.anim.playlist_alpha.set_target(1.0);

        let pw = (PLAYLIST_WIN_W as f32 * s).round() as i32;
        let ph = (ph_dip * s).round() as i32;
        let origin = self.client_screen_origin();
        let (ax, ay) = if self.in_audio_layout() {
            if let Some(hb) = self.ui.hits_main.iter().find(|h| h.id == HitId::BtnPlaylist) {
                (
                    origin.x + (hb.rect.right() * s).round() as i32 - pw,
                    origin.y + ((hb.rect.bottom() + 8.0) * s).round() as i32,
                )
            } else {
                (origin.x + cw - pw - (12.0 * s).round() as i32, origin.y + (50.0 * s).round() as i32)
            }
        } else if let Some(r) = self.ui.video_playlist_btn_rect {
            (origin.x + (r.right() * s).round() as i32 - pw, origin.y + ((r.bottom() + 8.0) * s).round() as i32)
        } else {
            (origin.x + cw - pw - (14.0 * s).round() as i32, origin.y + (56.0 * s).round() as i32)
        };
        let work = self.current_monitor_work_area();
        let (px, py) = clamp_rect_to_work(ax, ay, pw, ph, work);
        let z = if self.config.always_on_top { HWND_TOPMOST } else { HWND_TOP };
        unsafe {
            let _ = SetWindowPos(self.playlist_hwnd, z, px, py, pw, ph, SWP_SHOWWINDOW);
            let _ = SetForegroundWindow(self.playlist_hwnd);
            let _ = SetFocus(self.playlist_hwnd);
        }
        self.draw_playlist_panel();
        self.ensure_anim_timer();
    }

    fn close_playlist_panel(&mut self) {
        if !self.ui.playlist_panel.open {
            return;
        }
        self.ui.playlist_panel.open = false;
        self.ui.playlist_panel.search_focused = false;
        self.ui.playlist_panel.pending_high_surrogate = None;
        self.ui.playlist_panel.search_query.clear();
        self.last_playlist_close = Some(Instant::now());
        let was_dragging = self.ui.playlist_panel.dragging_scroll;
        self.ui.playlist_panel.dragging_scroll = false;
        self.ui.anim.playlist_alpha.set_target(0.0);
        if was_dragging {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        if self.in_audio_layout() {
            self.draw_main_window();
        } else if self.is_unified_video() && self.is_loaded() {
            self.draw_video_canvas(false);
        }
        self.ensure_anim_timer();
    }

    fn draw_playlist_panel(&mut self) {
        if !self.ui.playlist_panel.open && self.ui.anim.playlist_alpha.value <= 0.01 {
            return;
        }
        let s = dpi_scale_for(self.playlist_hwnd);
        let pa = self.ui.anim.playlist_alpha.value.clamp(0.0, 1.0);
        let cfg = &self.config;
        let gp = GlassPassParams {
            corner_radius_dip: 16.0,
            style: cfg.glass_style,
            theme: cfg.ui_theme,
            light_backdrop: 0.0,
            surface_kind: 2,
            materialize: pa,
            opacity: pa,
            content_scale: 0.96 + 0.04 * pa,
            cursor_dip: self.ui.anim.cur_playlist,
            cursor_active: self.ui.anim.cur_playlist_a.value,
            press_swell: 0.0,
            screen_rect: hwnd_client_screen_rect(self.playlist_hwnd),
        };
        let anim_snap = self.ui.anim.clone();
        let res = &self.res;
        let pl = &self.playlist;
        let st = &mut self.ui.playlist_panel;
        let ok = self.playlist_surf.draw(res, s, &gp, Some(&anim_snap), |ctx, w, h, _| {
            ctx.draw_playlist_window(w, h, pl, cfg, st);
        });
        self.last_playlist_draw = Instant::now();
        if !ok {
            self.handle_gpu_failure();
        }
    }

    fn update_playlist_scroll_from_y(&mut self, y_dip: f32) {
        let tr = self.ui.playlist_panel.scroll_track;
        if tr.h <= 1.0 || self.ui.playlist_panel.max_scroll_y <= 0.0 {
            return;
        }
        let frac = ((y_dip - tr.y) / tr.h).clamp(0.0, 1.0);
        let sy = frac * self.ui.playlist_panel.max_scroll_y;
        self.ui.playlist_panel.scroll_y = sy;
        self.ui.playlist_panel.scroll_target = sy;
        self.ui.anim.playlist_scroll_y.snap(sy);
        self.draw_playlist_panel();
    }

    fn toggle_media_info(&mut self) {
        if self.ui.info_panel.open {
            self.close_media_info();
        } else {
            self.open_media_info();
        }
    }

    fn open_media_info(&mut self) {
        self.close_menus();
        self.ui.info_panel.open = true;
        self.ui.info_panel.hovered = None;
        self.ui.info_panel.dragging_scroll = false;
        self.ui.info_panel.scroll_y = 0.0;
        self.ui.info_panel.scroll_target = 0.0;
        self.ui.info_panel.snapshot = self.build_media_info_snapshot();
        self.ui.anim.info_scroll_y.snap(0.0);
        self.ui.anim.info_alpha.snap(0.0);
        self.ui.anim.info_alpha.set_target(1.0);
        self.ui.anim.info_scale.snap(0.95);
        self.ui.anim.info_scale.set_target(1.0);

        let s = self.dpi_scale();
        let iw = (INFO_WIN_W as f32 * s).round() as i32;
        let ih = (INFO_WIN_H as f32 * s).round() as i32;
        let mut mrc = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.main_hwnd, &mut mrc);
        }
        let work = self.current_monitor_work_area();
        let desired_x = if mrc.right + 12 + iw <= work.right {
            mrc.right + 12
        } else {
            (mrc.left + mrc.right) / 2 - iw / 2
        };
        let desired_y = if mrc.right + 12 + iw <= work.right {
            mrc.top
        } else {
            (mrc.top + mrc.bottom) / 2 - ih / 2
        };
        let (ix, iy) = clamp_rect_to_work(desired_x, desired_y, iw, ih, work);
        let z = if self.config.always_on_top { HWND_TOPMOST } else { HWND_TOP };
        unsafe {
            let _ = SetWindowPos(self.info_hwnd, z, ix, iy, iw, ih, SWP_SHOWWINDOW);
            let _ = SetForegroundWindow(self.info_hwnd);
            let _ = SetFocus(self.info_hwnd);
            let _ = SetTimer(self.main_hwnd, TIMER_INFO_REFRESH, 500, None);
        }
        if self.in_audio_layout() {
            self.draw_main_window();
        } else if self.is_unified_video() && self.is_loaded() {
            self.draw_video_canvas(false);
        }
        self.draw_info_panel();
        self.ensure_anim_timer();
    }

    fn close_media_info(&mut self) {
        if !self.ui.info_panel.open {
            return;
        }
        self.ui.info_panel.open = false;
        let was_dragging = self.ui.info_panel.dragging_scroll;
        self.ui.info_panel.dragging_scroll = false;
        self.ui.anim.info_alpha.set_target(0.0);
        self.ui.anim.info_scale.set_target(0.95);
        unsafe {
            let _ = KillTimer(self.main_hwnd, TIMER_INFO_REFRESH);
            if was_dragging {
                let _ = ReleaseCapture();
            }
        }
        if self.in_audio_layout() {
            self.draw_main_window();
        } else if self.is_unified_video() && self.is_loaded() {
            self.draw_video_canvas(false);
        }
        self.ensure_anim_timer();
    }

    fn refresh_media_info_if_open(&mut self) {
        if !self.ui.info_panel.open {
            return;
        }
        let next = self.build_media_info_snapshot();
        let copy_flashing = self.ui.info_panel.is_copied_flash();
        let changed = next != self.ui.info_panel.snapshot || copy_flashing;
        if changed {
            self.ui.info_panel.snapshot = next;
            if self.ui.info_panel.copied_until.is_some() && !copy_flashing {
                self.ui.info_panel.copied_until = None;
            }
            self.draw_info_panel();
        }
    }

    fn draw_info_panel(&mut self) {
        if !self.ui.info_panel.open && self.ui.anim.info_alpha.value <= 0.01 {
            return;
        }
        let s = dpi_scale_for(self.info_hwnd);
        let ia = self.ui.anim.info_alpha.value.clamp(0.0, 1.0);
        let isc = self.ui.anim.info_scale.value.clamp(0.92, 1.04);
        let cfg = &self.config;
        let gp = GlassPassParams {
            corner_radius_dip: 16.0,
            style: cfg.glass_style,
            theme: cfg.ui_theme,
            light_backdrop: 0.0,
            surface_kind: 2,
            materialize: ia,
            opacity: ia,
            content_scale: isc,
            cursor_dip: self.ui.anim.cur_info,
            cursor_active: self.ui.anim.cur_info_a.value,
            press_swell: 0.0,
            screen_rect: hwnd_client_screen_rect(self.info_hwnd),
        };
        let anim_snap = self.ui.anim.clone();
        let res = &self.res;
        let st = &mut self.ui.info_panel;
        let ok = self.info_surf.draw(res, s, &gp, Some(&anim_snap), |ctx, w, h, _| {
            ctx.draw_info_window(w, h, cfg, st);
        });
        self.last_info_draw = Instant::now();
        if !ok {
            self.handle_gpu_failure();
        }
    }

    fn update_info_scroll_from_y(&mut self, y_dip: f32) {
        let tr = self.ui.info_panel.scroll_track;
        if tr.h <= 1.0 || self.ui.info_panel.max_scroll_y <= 0.0 {
            return;
        }
        let frac = ((y_dip - tr.y) / tr.h).clamp(0.0, 1.0);
        let sy = frac * self.ui.info_panel.max_scroll_y;
        self.ui.info_panel.scroll_y = sy;
        self.ui.info_panel.scroll_target = sy;
        self.ui.anim.info_scroll_y.snap(sy);
        self.draw_info_panel();
    }

    fn copy_media_info_to_clipboard(&mut self) {
        let text = self.ui.info_panel.snapshot.to_plain_text();
        if text.is_empty() {
            return;
        }
        let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = utf16.len() * std::mem::size_of::<u16>();
        let ok = unsafe {
            if OpenClipboard(self.info_hwnd).is_err() {
                false
            } else {
                let _ = EmptyClipboard();
                let mut copied = false;
                if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
                    let ptr = GlobalLock(hmem) as *mut u16;
                    if !ptr.is_null() {
                        std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
                        let _ = GlobalUnlock(hmem);
                        // CF_UNICODETEXT = 13
                        if SetClipboardData(13, windows::Win32::Foundation::HANDLE(hmem.0)).is_ok() {
                            copied = true;
                        }
                    }
                    if !copied {
                        let _ = GlobalFree(hmem);
                    }
                }
                let _ = CloseClipboard();
                copied
            }
        };
        if ok {
            self.ui.info_panel.copied_until = Some(Instant::now() + Duration::from_millis(1600));
            self.show_toast(self.t("メディア情報をコピーしました", "Media info copied"));
            self.draw_info_panel();
        } else {
            self.show_toast(self.t("クリップボードへのコピーに失敗しました", "Failed to copy to clipboard"));
        }
    }

    fn handle_info_click(&mut self, hit: HitId, y_dip: f32) {
        match hit {
            HitId::InfoClose => self.close_media_info(),
            HitId::InfoCopy => self.copy_media_info_to_clipboard(),
            HitId::InfoScrollTrack => {
                self.ui.info_panel.dragging_scroll = true;
                self.update_info_scroll_from_y(y_dip);
                unsafe { SetCapture(self.info_hwnd); }
            }
            _ => {}
        }
    }

    fn build_media_info_snapshot(&self) -> MediaInfoSnapshot {
        let Some(player) = self.player.as_ref() else {
            return MediaInfoSnapshot::default();
        };
        if !player.state.loaded && self.active_still_image.is_none() {
            return MediaInfoSnapshot::default();
        }

        let lang = self.config.ui_language;
        let en = is_en(lang);
        let pb = &player.state;
        let path_str = if let Some(img) = self.active_still_image.as_ref() {
            img.path.to_string_lossy().into_owned()
        } else {
            pb.file_path.clone()
        };
        let path = Path::new(&path_str);
        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&path_str)
            .to_string();
        let parent_dir = path
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let file_size_fs = std::fs::metadata(path).ok().map(|m| m.len());

        let is_still_wic = self.active_still_image.is_some();
        let is_audio = pb.media_kind == MediaKind::Audio && !is_still_wic;
        let details = if !is_still_wic {
            player.query_media_details()
        } else {
            Default::default()
        };

        let push = |rows: &mut Vec<MediaInfoRow>, label: &str, value: String| {
            let v = value.trim();
            if !v.is_empty() {
                rows.push(MediaInfoRow {
                    label: label.to_string(),
                    value: v.to_string(),
                });
            }
        };

        let mut sections = Vec::new();
        let mut sub_parts: Vec<String> = Vec::new();

        // 1. File section
        let mut file_rows = Vec::new();
        push(&mut file_rows, tr(lang, "ファイル名", "File Name"), file_name.clone());
        let format_label = if let Some(img) = self.active_still_image.as_ref() {
            img.container_format.clone()
        } else if is_audio && !self.audio_meta.file_type_label.is_empty() {
            self.audio_meta.file_type_label.clone()
        } else if !details.file_format.is_empty() {
            details.file_format.to_ascii_uppercase()
        } else {
            path.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_uppercase())
                .unwrap_or_default()
        };
        push(&mut file_rows, tr(lang, "形式 / コンテナ", "Container"), format_label.clone());

        let size_bytes = details.file_size.or(file_size_fs);
        if let Some(sz) = size_bytes {
            push(&mut file_rows, tr(lang, "ファイルサイズ", "File Size"), format_file_size(sz));
        }
        let duration_opt = details
            .duration
            .or_else(|| self.audio_meta.duration_sec)
            .or_else(|| (pb.duration > 0.0).then_some(pb.duration));
        if let Some(dur) = duration_opt {
            push(&mut file_rows, tr(lang, "再生時間", "Duration"), format_duration_detail(dur));
        }
        let overall_bps = if let Some(kbps) = self.audio_meta.overall_bitrate_kbps.filter(|&k| k > 0) {
            Some(kbps as f64 * 1_000.0)
        } else if let (Some(sz), Some(dur)) = (size_bytes, duration_opt) {
            (dur > 0.05).then_some((sz as f64 * 8.0) / dur)
        } else {
            None
        };
        if let Some(bps) = overall_bps {
            push(&mut file_rows, tr(lang, "総ビットレート", "Overall Bitrate"), format_bitrate_bps(bps));
        }
        push(&mut file_rows, tr(lang, "保存先", "Location"), parent_dir);
        sections.push(MediaInfoSection {
            title: tr(lang, "ファイル", "File").into(),
            rows: file_rows,
        });

        // 2. Video / Image section
        if let Some(img) = self.active_still_image.as_ref() {
            let mut vrows = Vec::new();
            let res_str = if img.orig_width != img.width || img.orig_height != img.height {
                if en {
                    format!("{} × {} (Display: {} × {})", img.orig_width, img.orig_height, img.width, img.height)
                } else {
                    format!("{} × {} (表示: {} × {})", img.orig_width, img.orig_height, img.width, img.height)
                }
            } else {
                format!("{} × {}", img.orig_width, img.orig_height)
            };
            push(&mut vrows, tr(lang, "解像度", "Resolution"), res_str);
            push(&mut vrows, tr(lang, "アスペクト比", "Aspect Ratio"), format_aspect_ratio(img.orig_width as i32, img.orig_height as i32));
            let mp = (img.orig_width as f64 * img.orig_height as f64) / 1_000_000.0;
            push(&mut vrows, tr(lang, "画素数", "Megapixels"), format!("{:.2} MP", mp));
            push(&mut vrows, tr(lang, "フォーマット", "Format"), if img.container_format == "Image" && !en { "画像".into() } else { img.container_format.clone() });
            let px_lbl = if en {
                img.pixel_format_label.clone()
            } else {
                match img.pixel_format_label.as_str() {
                    "8-bit Grayscale" => "8-bit グレースケール".into(),
                    "16-bit Grayscale" => "16-bit グレースケール".into(),
                    "8-bit Indexed" => "8-bit インデックスカラー".into(),
                    other => other.to_string(),
                }
            };
            push(&mut vrows, tr(lang, "ピクセル形式", "Pixel Format"), px_lbl.clone());
            push(
                &mut vrows,
                tr(lang, "カラープロファイル", "Color Profile"),
                if img.has_icc_profile {
                    tr(lang, "ICC プロファイル適用 (sRGB 変換)", "ICC Profile Applied (sRGB)").into()
                } else {
                    "sRGB".into()
                },
            );
            if img.exif_orientation != 1 {
                push(&mut vrows, tr(lang, "EXIF 向き", "EXIF Orientation"), format!("Orientation {}", img.exif_orientation));
            }
            sub_parts.push(if img.container_format == "Image" && !en { "画像".into() } else { img.container_format.clone() });
            sub_parts.push(format!("{}×{}", img.orig_width, img.orig_height));
            sub_parts.push(px_lbl);
            sections.push(MediaInfoSection {
                title: tr(lang, "画像", "Image").into(),
                rows: vrows,
            });
        } else if !is_audio {
            let mut vrows = Vec::new();
            let w = details.video_w.unwrap_or(pb.video_w as i64) as i32;
            let h = details.video_h.unwrap_or(pb.video_h as i64) as i32;
            let dw = details.video_dw.unwrap_or(w as i64) as i32;
            let dh = details.video_dh.unwrap_or(h as i64) as i32;
            if w > 0 && h > 0 {
                let res_s = if dw > 0 && dh > 0 && (dw != w || dh != h) {
                    if en {
                        format!("{} × {} (Display: {} × {})", w, h, dw, dh)
                    } else {
                        format!("{} × {} (表示: {} × {})", w, h, dw, dh)
                    }
                } else {
                    format!("{} × {}", w, h)
                };
                push(&mut vrows, tr(lang, "解像度", "Resolution"), res_s);
                sub_parts.push(format!("{}×{}", w, h));
                push(&mut vrows, tr(lang, "アスペクト比", "Aspect Ratio"), format_aspect_ratio(dw.max(w), dh.max(h)));
            }
            let rot = ((details.rotate % 360) + 360) % 360;
            if rot != 0 {
                push(&mut vrows, tr(lang, "回転", "Rotation"), format!("{}°", rot));
            }
            let fps_str = match (details.container_fps, details.estimated_vf_fps) {
                (Some(cf), Some(ef)) if (cf - ef).abs() >= 0.25 && !pb.is_still_image => {
                    sub_parts.push(format!("{:.2} fps", cf));
                    if en {
                        format!("{:.3} fps (actual {:.2} fps)", cf, ef)
                    } else {
                        format!("{:.3} fps (実測 {:.2} fps)", cf, ef)
                    }
                }
                (Some(cf), _) => {
                    sub_parts.push(format!("{:.2} fps", cf));
                    format!("{:.3} fps", cf)
                }
                (None, Some(ef)) => {
                    sub_parts.push(format!("{:.2} fps", ef));
                    format!("{:.2} fps", ef)
                }
                _ => String::new(),
            };
            push(&mut vrows, tr(lang, "フレームレート", "Frame Rate"), fps_str);
            if let Some(fc) = details.estimated_frame_count {
                let ftxt = if en {
                    format!("{} frames", fc)
                } else {
                    format!("{} フレーム", fc)
                };
                push(&mut vrows, tr(lang, "総フレーム数", "Total Frames"), ftxt);
            }
            let vcodec = if !details.video_codec.is_empty() {
                details.video_codec.clone()
            } else {
                details.video_format.to_ascii_uppercase()
            };
            if !vcodec.is_empty() {
                sub_parts.push(vcodec.split(' ').next().unwrap_or(&vcodec).to_string());
                push(&mut vrows, tr(lang, "映像コーデック", "Video Codec"), vcodec);
            }
            if let Some(bps) = details.video_bitrate {
                push(&mut vrows, tr(lang, "映像ビットレート", "Video Bitrate"), format_bitrate_bps(bps));
            }
            let active_pf = if !details.hw_pixelformat.is_empty() {
                details.hw_pixelformat.as_str()
            } else {
                details.pixelformat.as_str()
            };
            if !active_pf.is_empty() {
                let pf_label = match describe_pixel_format_bits(active_pf) {
                    Some(desc) => format!("{} ({})", active_pf, desc),
                    None => active_pf.to_string(),
                };
                push(&mut vrows, tr(lang, "ピクセル形式", "Pixel Format"), pf_label);
            }
            let mut color_parts = Vec::new();
            let hdr_label = describe_hdr_transfer(&details.gamma, &details.primaries);
            color_parts.push(hdr_label);
            if !details.primaries.is_empty() {
                color_parts.push(details.primaries.to_ascii_uppercase());
            }
            if !details.colormatrix.is_empty() && details.colormatrix != details.primaries {
                color_parts.push(details.colormatrix.to_ascii_uppercase());
            }
            if !details.colorlevels.is_empty() {
                color_parts.push(details.colorlevels.clone());
            }
            if !color_parts.is_empty() {
                push(&mut vrows, tr(lang, "色空間 / レンジ", "Color Space"), color_parts.join(" · "));
            }
            let hw = details.hwdec_current.trim();
            if !pb.is_still_image {
                let dec_label = if !hw.is_empty() && hw != "no" {
                    if en {
                        format!("Hardware ({})", hw)
                    } else {
                        format!("ハードウェア ({})", hw)
                    }
                } else {
                    tr(lang, "ソフトウェア", "Software").into()
                };
                push(&mut vrows, tr(lang, "デコード方式", "Decoder"), dec_label);
            }
            let vtrack_count = pb.tracks.iter().filter(|t| t.kind == "video" && !t.albumart).count();
            if vtrack_count > 1 {
                let ttxt = if en {
                    format!("{} tracks", vtrack_count)
                } else {
                    format!("{} トラック", vtrack_count)
                };
                push(&mut vrows, tr(lang, "映像トラック数", "Video Tracks"), ttxt);
            }
            if !vrows.is_empty() {
                sections.push(MediaInfoSection {
                    title: tr(lang, "映像", "Video").into(),
                    rows: vrows,
                });
            }
        }

        // 3. Audio section
        let has_audio_info = is_audio
            || !details.audio_codec.is_empty()
            || !details.audio_codec_name.is_empty()
            || details.audio_samplerate.is_some();
        if has_audio_info {
            let mut arows = Vec::new();
            let acodec = if !details.audio_codec.is_empty() {
                details.audio_codec.clone()
            } else if !details.audio_codec_name.is_empty() {
                details.audio_codec_name.to_ascii_uppercase()
            } else if !self.audio_meta.file_type_label.is_empty() {
                self.audio_meta.file_type_label.clone()
            } else {
                String::new()
            };
            if is_audio && !format_label.is_empty() {
                sub_parts.push(format_label);
            } else if !details.audio_codec_name.is_empty() {
                sub_parts.push(details.audio_codec_name.to_ascii_uppercase());
            }
            push(&mut arows, tr(lang, "音声コーデック", "Audio Codec"), acodec);

            let sr = self
                .audio_meta
                .sample_rate
                .map(|v| v as i64)
                .or(details.audio_samplerate);
            if let Some(hz) = sr {
                let khz = hz as f64 / 1000.0;
                let sr_str = if (khz - khz.round()).abs() < 0.01 {
                    format!("{:.0} kHz ({} Hz)", khz, hz)
                } else {
                    format!("{:.1} kHz ({} Hz)", khz, hz)
                };
                if is_audio {
                    sub_parts.push(if (khz - khz.round()).abs() < 0.01 {
                        format!("{:.0}kHz", khz)
                    } else {
                        format!("{:.1}kHz", khz)
                    });
                }
                push(&mut arows, tr(lang, "サンプリング周波数", "Sample Rate"), sr_str);
            }

            let out_fmt = describe_audio_sample_fmt(&details.audio_format, lang);
            let bd_str = match (self.audio_meta.bit_depth.filter(|&b| b > 0), out_fmt.is_empty()) {
                (Some(bd), false) => {
                    if is_audio {
                        sub_parts.push(format!("{}-bit", bd));
                    }
                    if en {
                        format!("{}-bit (Output: {})", bd, out_fmt)
                    } else {
                        format!("{}-bit (出力: {})", bd, out_fmt)
                    }
                }
                (Some(bd), true) => {
                    if is_audio {
                        sub_parts.push(format!("{}-bit", bd));
                    }
                    format!("{}-bit", bd)
                }
                (None, false) => if en {
                    format!("Output: {}", out_fmt)
                } else {
                    format!("出力: {}", out_fmt)
                },
                (None, true) => String::new(),
            };
            push(&mut arows, tr(lang, "量子化 / 出力形式", "Bit Depth / Format"), bd_str);

            let ch = self
                .audio_meta
                .channels
                .map(|c| c as u32)
                .or_else(|| details.audio_channels.map(|c| c as u32))
                .unwrap_or(0);
            let ch_str = describe_channels(ch, &details.audio_hr_channels, lang);
            if is_audio && ch > 0 {
                sub_parts.push(format!("{}ch", ch));
            }
            push(&mut arows, tr(lang, "チャンネル構成", "Channels"), ch_str);

            let abps = details
                .audio_bitrate
                .or_else(|| self.audio_meta.audio_bitrate_kbps.filter(|&k| k > 0).map(|k| k as f64 * 1000.0));
            if let Some(bps) = abps {
                push(&mut arows, tr(lang, "音声ビットレート", "Audio Bitrate"), format_bitrate_bps(bps));
            }

            // Verified live signal path (input vs actual hardware output)
            let sig = player.query_audio_signal_path(&self.config);
            if !sig.badge_text.is_empty() {
                push(&mut arows, tr(lang, "シグナルパス", "Signal Path"), sig.badge_text);
            }
            if let Some(out_hz) = details.out_audio_samplerate {
                let okhz = out_hz as f64 / 1000.0;
                let out_sr_str = if (okhz - okhz.round()).abs() < 0.01 {
                    format!("{:.0} kHz ({} Hz)", okhz, out_hz)
                } else {
                    format!("{:.1} kHz ({} Hz)", okhz, out_hz)
                };
                push(&mut arows, tr(lang, "実出力周波数", "Output Sample Rate"), out_sr_str);
            }
            let real_out_fmt = describe_audio_sample_fmt(&details.out_audio_format, lang);
            if !real_out_fmt.is_empty() {
                let ao_mode = if details.current_ao.eq_ignore_ascii_case("wasapi") {
                    if details.audio_exclusive_active {
                        tr(lang, "WASAPI 排他", "WASAPI Exclusive")
                    } else {
                        tr(lang, "WASAPI 共有", "WASAPI Shared")
                    }
                } else if !details.current_ao.is_empty() {
                    details.current_ao.as_str()
                } else {
                    ""
                };
                let val = if ao_mode.is_empty() {
                    real_out_fmt
                } else {
                    format!("{} ({})", real_out_fmt, ao_mode)
                };
                push(&mut arows, tr(lang, "実出力形式 / 経路", "Actual Output"), val);
            }

            let atracks: Vec<_> = pb.tracks.iter().filter(|t| t.kind == "audio").collect();
            if atracks.len() > 1 {
                let sel = atracks
                    .iter()
                    .find(|t| t.selected)
                    .map(|t| t.display_label(lang))
                    .unwrap_or_default();
                let txt = if sel.is_empty() {
                    if en { format!("{} tracks", atracks.len()) } else { format!("{} トラック", atracks.len()) }
                } else if en {
                    format!("{} ({} tracks)", sel, atracks.len())
                } else {
                    format!("{} ({} トラック中)", sel, atracks.len())
                };
                push(&mut arows, tr(lang, "音声トラック", "Audio Track"), txt);
            }
            if !arows.is_empty() {
                sections.push(MediaInfoSection {
                    title: tr(lang, "音声", "Audio").into(),
                    rows: arows,
                });
            }
        }

        // 4. Tag metadata section (only shown when non-empty)
        let mut trows = Vec::new();
        let t_title = if is_audio && !self.audio_meta.title.is_empty() {
            self.audio_meta.title.clone()
        } else if !details.tag_title.is_empty() {
            details.tag_title.clone()
        } else {
            String::new()
        };
        let t_artist = if !self.audio_meta.artist.is_empty() {
            self.audio_meta.artist.clone()
        } else {
            details.tag_artist.clone()
        };
        let t_album = if !self.audio_meta.album.is_empty() {
            self.audio_meta.album.clone()
        } else {
            details.tag_album.clone()
        };
        let t_date = if let Some(y) = self.audio_meta.year {
            y.to_string()
        } else {
            details.tag_date.clone()
        };
        let t_track = match (self.audio_meta.track, self.audio_meta.track_total) {
            (Some(tr), Some(tot)) if tot > 0 => format!("{} / {}", tr, tot),
            (Some(tr), _) => tr.to_string(),
            _ => details.tag_track.clone(),
        };
        let t_genre = if !self.audio_meta.genre.is_empty() {
            self.audio_meta.genre.clone()
        } else {
            details.tag_genre.clone()
        };
        push(&mut trows, tr(lang, "タイトル", "Title"), t_title);
        push(&mut trows, tr(lang, "アーティスト", "Artist"), t_artist);
        push(&mut trows, tr(lang, "アルバム", "Album"), t_album);
        push(&mut trows, tr(lang, "年 / 日付", "Year / Date"), t_date);
        push(&mut trows, tr(lang, "トラック", "Track"), t_track);
        push(&mut trows, tr(lang, "ジャンル", "Genre"), t_genre);
        push(&mut trows, tr(lang, "エンコーダ", "Encoder"), self.audio_meta.encoder.clone());
        if !trows.is_empty() {
            sections.push(MediaInfoSection {
                title: tr(lang, "タグ情報", "Tags").into(),
                rows: trows,
            });
        }

        MediaInfoSnapshot {
            headline: file_name,
            subtitle: sub_parts.join(" · "),
            sections,
        }
    }

    fn handle_playlist_click(&mut self, hit: HitId, y_dip: f32) {
        match hit {
            HitId::PlaylistClose => self.close_playlist_panel(),
            HitId::PlaylistSort(by) => {
                let asc = if self.playlist.sort_by == by {
                    !self.playlist.sort_asc
                } else {
                    true
                };
                self.playlist.set_sort(by, asc);
                self.config.playlist_sort_by = by;
                self.config.playlist_sort_asc = asc;
                self.schedule_config_save();
                self.draw_playlist_panel();
                if self.in_audio_layout() {
                    self.draw_main_window();
                } else if self.is_unified_video() && self.is_loaded() {
                    self.draw_video_canvas(false);
                }
            }
            HitId::PlaylistSortDir => {
                let asc = !self.playlist.sort_asc;
                self.playlist.set_sort(self.playlist.sort_by, asc);
                self.config.playlist_sort_asc = asc;
                self.schedule_config_save();
                self.draw_playlist_panel();
                if self.in_audio_layout() {
                    self.draw_main_window();
                } else if self.is_unified_video() && self.is_loaded() {
                    self.draw_video_canvas(false);
                }
            }
            HitId::PlaylistReload => {
                if self.playlist.reload_current_folder() {
                    let count = self.playlist.items.len();
                    let msg = if is_en(self.config.ui_language) {
                        format!("Reloaded folder ({} items)", count)
                    } else {
                        format!("一覧を再読み込み ({}件)", count)
                    };
                    self.show_toast(msg);
                } else {
                    self.show_toast(self.t("再読み込みに失敗しました", "Failed to reload folder"));
                }
                self.draw_playlist_panel();
                if self.in_audio_layout() {
                    self.draw_main_window();
                } else if self.is_unified_video() && self.is_loaded() {
                    self.draw_video_canvas(false);
                }
            }
            HitId::PlaylistItem(idx) => {
                if let Some(p) = self.playlist.jump_to(idx).cloned() {
                    self.load_current_file(&p);
                    self.draw_playlist_panel();
                }
            }
            HitId::PlaylistSearchBox => {
                self.ui.playlist_panel.search_focused = true;
                self.draw_playlist_panel();
            }
            HitId::PlaylistSearchClear => {
                self.ui.playlist_panel.search_query.clear();
                self.ui.playlist_panel.search_focused = true;
                self.ui.playlist_panel.scroll_y = 0.0;
                self.ui.playlist_panel.scroll_target = 0.0;
                self.ui.anim.playlist_scroll_y.snap(0.0);
                self.draw_playlist_panel();
            }
            HitId::PlaylistScrollTrack => {
                self.ui.playlist_panel.dragging_scroll = true;
                self.update_playlist_scroll_from_y(y_dip);
                unsafe { SetCapture(self.playlist_hwnd); }
            }
            _ => {}
        }
    }

    fn close_menus(&mut self) {
        self.ui.context_menu = None;
        self.ui.anim.menu_hover_seeded = false;
        self.ui.anim.menu_hover_a.snap(0.0);
        self.ui.anim.submenu_hover_seeded = false;
        self.ui.anim.submenu_hover_a.snap(0.0);
        unsafe {
            let _ = KillTimer(self.main_hwnd, TIMER_SUBMENU_CLOSE);
            let _ = ShowWindow(self.menu_hwnd, SW_HIDE);
            let _ = ShowWindow(self.submenu_hwnd, SW_HIDE);
        }
        self.arm_hide_timer(false);
    }

    fn open_context_menu_at_cursor(&mut self) {
        self.set_cursor_hidden(false);
        unsafe {
            let _ = KillTimer(self.main_hwnd, TIMER_SINGLE_CLICK);
            // Bring main_hwnd to foreground so clicking outside ALWAYS fires WA_INACTIVE (no zombie menu!)
            let _ = SetForegroundWindow(self.main_hwnd);
        }
        let mut cp = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut cp);
        }
        self.close_settings();
        self.close_playlist_panel();
        if let Some(p) = self.player.as_mut() {
            p.refresh_tracks();
        }
        let pb = self.playback();
        let loaded = pb.loaded;
        let is_still = pb.is_still_image;
        let is_audio = self.is_audio_mode();
        let lang = self.config.ui_language;
        let key_of = |a: Action| self.config.keys.get(&a).cloned().unwrap_or_default();

        let mut items = Vec::new();
        items.push(MenuEntry {
            label: tr(lang, "ファイルを開く...", "Open File...").into(),
            shortcut: key_of(Action::OpenFile),
            checked: false,
            has_submenu: false,
            enabled: true,
            command: MenuCommand::OpenFile,
        });
        if loaded && !is_still {
            items.push(MenuEntry {
                label: if pb.paused || pb.eof_reached {
                    tr(lang, "再生", "Play").into()
                } else {
                    tr(lang, "一時停止", "Pause").into()
                },
                shortcut: key_of(Action::PlayPause),
                checked: false,
                has_submenu: false,
                enabled: true,
                command: MenuCommand::PlayPause,
            });
        }
        if loaded {
            items.push(MenuEntry {
                label: tr(lang, "前のファイル", "Previous File").into(),
                shortcut: key_of(Action::PrevFile),
                checked: false,
                has_submenu: false,
                enabled: self.playlist.has_prev(),
                command: MenuCommand::PrevFile,
            });
            items.push(MenuEntry {
                label: tr(lang, "次のファイル", "Next File").into(),
                shortcut: key_of(Action::NextFile),
                checked: false,
                has_submenu: false,
                enabled: self.playlist.has_next(),
                command: MenuCommand::NextFile,
            });
        }
        items.push(MenuEntry { label: String::new(), shortcut: String::new(), checked: false, has_submenu: false, enabled: false, command: MenuCommand::Separator });

        if loaded && !is_audio {
            items.push(MenuEntry {
                label: tr(lang, "オリジナルサイズ (1:1)", "Original Size (1:1)").into(),
                shortcut: key_of(Action::OriginalSize),
                checked: false,
                has_submenu: false,
                enabled: true,
                command: MenuCommand::OriginalSize,
            });
            items.push(MenuEntry {
                label: tr(lang, "ウィンドウにフィット", "Fit Window").into(),
                shortcut: key_of(Action::FitWindow),
                checked: false,
                has_submenu: false,
                enabled: true,
                command: MenuCommand::FitWindow,
            });
            items.push(MenuEntry {
                label: tr(lang, "回転・反転", "Rotate / Flip").into(),
                shortcut: String::new(),
                checked: pb.user_rotate != 0 || pb.flip_h,
                has_submenu: true,
                enabled: true,
                command: MenuCommand::SubMenu(SubMenuKind::Transform),
            });
        }
        if loaded && is_still {
            items.push(MenuEntry {
                label: tr(lang, "画像をコピー", "Copy Image").into(),
                shortcut: key_of(Action::CopyImage),
                checked: false,
                has_submenu: false,
                enabled: true,
                command: MenuCommand::CopyImage,
            });
            items.push(MenuEntry {
                label: tr(lang, "スライドショー", "Slideshow").into(),
                shortcut: key_of(Action::ToggleSlideshow),
                checked: self.slideshow_active,
                has_submenu: false,
                enabled: self.playlist.items.len() > 1,
                command: MenuCommand::ToggleSlideshow,
            });
        }
        if loaded && !is_still {
            let speed_locked = self.is_audio_speed_locked();
            let dsp_bypassed = self.is_dsp_bypassed();
            items.push(MenuEntry {
                label: format!("{} ({:.2}x)", tr(lang, "再生速度", "Speed"), pb.speed),
                shortcut: String::new(),
                checked: false,
                has_submenu: !speed_locked,
                enabled: !speed_locked,
                command: if speed_locked {
                    MenuCommand::Disabled
                } else {
                    MenuCommand::SubMenu(SubMenuKind::Speed)
                },
            });
            items.push(MenuEntry {
                label: tr(lang, "音声トラック", "Audio Track").into(),
                shortcut: String::new(),
                checked: false,
                has_submenu: true,
                enabled: true,
                command: MenuCommand::SubMenu(SubMenuKind::AudioTracks),
            });
            items.push(MenuEntry {
                label: tr(lang, "出力デバイス", "Audio Device").into(),
                shortcut: String::new(),
                checked: !self.config.audio_device.is_empty() && self.config.audio_device != "auto",
                has_submenu: true,
                enabled: true,
                command: MenuCommand::SubMenu(SubMenuKind::AudioDevices),
            });
            items.push(MenuEntry {
                label: format!("{}: {}", tr(lang, "イコライザ", "Equalizer"), self.config.active_eq_display_name()),
                shortcut: String::new(),
                checked: !dsp_bypassed && (self.config.eq_custom_enabled || self.config.eq_preset != EqPreset::Flat),
                has_submenu: !dsp_bypassed,
                enabled: !dsp_bypassed,
                command: if dsp_bypassed {
                    MenuCommand::Disabled
                } else {
                    MenuCommand::SubMenu(SubMenuKind::Equalizer)
                },
            });
            let sleep_lbl = if let Some(st) = self.sleep_timer.as_ref() {
                if st.waiting_track_end {
                    format!("{}: {}", tr(lang, "スリープタイマー", "Sleep Timer"), tr(lang, "曲終了待ち", "End of Track"))
                } else {
                    let r = st.end_at.saturating_duration_since(Instant::now()).as_secs();
                    format!("{}: {:02}:{:02}", tr(lang, "スリープタイマー", "Sleep Timer"), r / 60, r % 60)
                }
            } else {
                tr(lang, "スリープタイマー", "Sleep Timer").into()
            };
            items.push(MenuEntry {
                label: sleep_lbl,
                shortcut: String::new(),
                checked: self.sleep_timer.is_some(),
                has_submenu: true,
                enabled: true,
                command: MenuCommand::SubMenu(SubMenuKind::SleepTimer),
            });
            if !is_audio {
                items.push(MenuEntry {
                    label: tr(lang, "映像カラー調整", "Video Color").into(),
                    shortcut: String::new(),
                    checked: self.config.has_custom_video_color(),
                    has_submenu: true,
                    enabled: true,
                    command: MenuCommand::SubMenu(SubMenuKind::VideoColor),
                });
                items.push(MenuEntry {
                    label: tr(lang, "字幕トラック", "Subtitle Track").into(),
                    shortcut: String::new(),
                    checked: false,
                    has_submenu: true,
                    enabled: true,
                    command: MenuCommand::SubMenu(SubMenuKind::SubTracks),
                });
            }
            items.push(MenuEntry {
                label: tr(lang, "音声・字幕タイミング", "Audio / Subtitle Sync").into(),
                shortcut: String::new(),
                checked: pb.audio_delay.abs() > 0.001 || pb.sub_delay.abs() > 0.001,
                has_submenu: true,
                enabled: true,
                command: MenuCommand::SubMenu(SubMenuKind::Timing),
            });
            items.push(MenuEntry {
                label: tr(lang, "音量正規化", "Loudness Normalization").into(),
                shortcut: key_of(Action::ToggleLoudnessNorm),
                checked: !dsp_bypassed && self.config.effective_loudness_norm_mode().is_active(),
                has_submenu: false,
                enabled: !dsp_bypassed,
                command: MenuCommand::ToggleLoudnessNorm,
            });
            items.push(MenuEntry {
                label: tr(lang, "爆音抑制リミッター", "Peak Limiter").into(),
                shortcut: String::new(),
                checked: !dsp_bypassed && self.config.audio_limiter_enabled,
                has_submenu: false,
                enabled: !dsp_bypassed,
                command: MenuCommand::ToggleAudioLimiter,
            });
            items.push(MenuEntry { label: String::new(), shortcut: String::new(), checked: false, has_submenu: false, enabled: false, command: MenuCommand::Separator });
            if !is_audio {
                items.push(MenuEntry {
                    label: tr(lang, "コマ送り", "Frame Step Forward").into(),
                    shortcut: key_of(Action::FrameStep),
                    checked: false,
                    has_submenu: false,
                    enabled: true,
                    command: MenuCommand::FrameStep,
                });
                items.push(MenuEntry {
                    label: tr(lang, "コマ戻し", "Frame Step Back").into(),
                    shortcut: key_of(Action::FrameBackStep),
                    checked: false,
                    has_submenu: false,
                    enabled: true,
                    command: MenuCommand::FrameBackStep,
                });
            }
        }
        if loaded && !is_audio {
            items.push(MenuEntry {
                label: tr(lang, "スクリーンショット保存", "Save Screenshot").into(),
                shortcut: key_of(Action::Screenshot),
                checked: false,
                has_submenu: false,
                enabled: true,
                command: MenuCommand::Screenshot,
            });
        }
        if loaded && !is_still {
            items.push(MenuEntry {
                label: format!("{}: {}", tr(lang, "ループ", "Loop"), self.config.loop_mode.label(lang)),
                shortcut: key_of(Action::ToggleLoop),
                checked: self.config.loop_mode != LoopMode::Off,
                has_submenu: false,
                enabled: true,
                command: MenuCommand::ToggleLoop,
            });
        }
        if loaded && !is_audio && !is_still {
            items.push(MenuEntry {
                label: tr(lang, "ピクチャーインピクチャー (PiP)", "Picture-in-Picture (PiP)").into(),
                shortcut: key_of(Action::TogglePip),
                checked: self.ui.pip_active,
                has_submenu: false,
                enabled: true,
                command: MenuCommand::TogglePip,
            });
        }
        items.push(MenuEntry {
            label: tr(lang, "最前面表示", "Always on Top").into(),
            shortcut: key_of(Action::AlwaysOnTop),
            checked: self.config.always_on_top,
            has_submenu: false,
            enabled: true,
            command: MenuCommand::ToggleAlwaysOnTop,
        });
        items.push(MenuEntry { label: String::new(), shortcut: String::new(), checked: false, has_submenu: false, enabled: false, command: MenuCommand::Separator });
        items.push(MenuEntry {
            label: tr(lang, "メディア情報...", "Media Info...").into(),
            shortcut: key_of(Action::ToggleMediaInfo),
            checked: self.ui.info_panel.open,
            has_submenu: false,
            enabled: loaded,
            command: MenuCommand::ToggleMediaInfo,
        });
        items.push(MenuEntry {
            label: tr(lang, "設定...", "Settings...").into(),
            shortcut: key_of(Action::OpenSettings),
            checked: false,
            has_submenu: false,
            enabled: true,
            command: MenuCommand::OpenSettings,
        });
        items.push(MenuEntry {
            label: tr(lang, "終了", "Quit").into(),
            shortcut: key_of(Action::Quit),
            checked: false,
            has_submenu: false,
            enabled: true,
            command: MenuCommand::Quit,
        });

        let (mw_dip, mh_dip) = self.res.measure_menu_size(&items);
        let s = dpi_scale_for_point(cp, self.dpi_scale());
        let mw = (mw_dip * s).round() as i32;
        let mh = (mh_dip * s).round() as i32;

        // Clamp strictly inside the monitor work area containing the cursor (works even from compact mini-player!)
        let work = monitor_work_for_point(cp);
        let (mx, my) = clamp_rect_to_work(cp.x, cp.y, mw, mh, work);
        self.menu_screen_rect = RECT { left: mx, top: my, right: mx + mw, bottom: my + mh };

        self.ui.context_menu = Some(ContextMenuState {
            items,
            item_rects: Vec::new(),
            open_sub: None,
            hovered_main: None,
            hovered_sub: None,
        });

        let z = if self.config.always_on_top { HWND_TOPMOST } else { HWND_TOP };
        unsafe {
            let _ = ShowWindow(self.submenu_hwnd, SW_HIDE);
        }
        // Ensure opaque canvas_hwnd VRAM CopyResource backdrop exists before showing menu in Empty/Audio mode
        if (!self.is_loaded() || self.in_audio_layout()) && !self.res.has_valid_backdrop() {
            self.draw_main_window();
        }
        unsafe {
            let _ = SetWindowPos(self.menu_hwnd, z, mx, my, mw, mh, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        self.ui.anim.menu_hover_a.snap(0.0);
        self.ui.anim.menu_hover_seeded = false;
        self.ui.anim.submenu_hover_a.snap(0.0);
        self.ui.anim.submenu_hover_seeded = false;
        self.ui.anim.menu_alpha.snap(0.0);
        self.ui.anim.menu_alpha.set_target(1.0);
        self.refresh_backdrop_if_needed(true);
        self.draw_menu();
        self.ensure_anim_timer();
        unsafe {
            let _ = KillTimer(self.main_hwnd, TIMER_HIDE_OVERLAY);
        }
    }

    fn draw_menu(&mut self) {
        let s = dpi_scale_for(self.menu_hwnd);
        let style = self.config.glass_style;
        let ma = self.ui.anim.menu_alpha.value.clamp(0.0, 1.0);
        let gp = GlassPassParams {
            corner_radius_dip: 14.0,
            style,
            theme: self.config.ui_theme,
            light_backdrop: 0.0,
            surface_kind: 2,
            materialize: ma,
            opacity: ma,
            content_scale: 0.96 + ma * 0.04,
            cursor_dip: self.ui.anim.cur_menu,
            cursor_active: self.ui.anim.cur_menu_a.value,
            press_swell: 0.0,
            screen_rect: hwnd_client_screen_rect(self.menu_hwnd),
        };
        let Some(menu) = self.ui.context_menu.as_mut() else { return };
        let res = &self.res;
        let items = &menu.items;
        let hovered = menu.hovered_main;
        let hover_slide = if self.ui.anim.menu_hover_a.value > 0.01 {
            Some((self.ui.anim.menu_hover_y.value, self.ui.anim.menu_hover_a.value))
        } else {
            None
        };
        let out_rects = &mut menu.item_rects;
        let ok = self.menu_surf.draw(res, s, &gp, None, |ctx, w, h, _| {
            ctx.draw_menu_window(w, h, items, hovered, hover_slide, style, out_rects);
        });
        if !ok {
            self.handle_gpu_failure();
        }
    }

    fn open_submenu_for_row(&mut self, row_idx: usize, kind: SubMenuKind) {
        let pb = self.playback();
        let lang = self.config.ui_language;
        let key_of = |a: Action| self.config.keys.get(&a).cloned().unwrap_or_default();
        let sub_items = match kind {
            SubMenuKind::Speed => [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0]
                .into_iter()
                .map(|sp| MenuEntry {
                    label: format!("{:.2}x", sp),
                    shortcut: String::new(),
                    checked: (pb.speed - sp).abs() < 0.01,
                    has_submenu: false,
                    enabled: true,
                    command: MenuCommand::SetSpeed(sp),
                })
                .collect(),
            SubMenuKind::AudioTracks => {
                let mut v: Vec<MenuEntry> = pb
                    .tracks
                    .iter()
                    .filter(|t| t.kind == "audio")
                    .map(|t| MenuEntry {
                        label: t.display_label(lang),
                        shortcut: String::new(),
                        checked: t.selected,
                        has_submenu: false,
                        enabled: true,
                        command: MenuCommand::SelectAudio(t.id),
                    })
                    .collect();
                if v.is_empty() {
                    v.push(MenuEntry {
                        label: tr(lang, "(音声トラックなし)", "(No audio tracks)").into(),
                        shortcut: String::new(),
                        checked: false,
                        has_submenu: false,
                        enabled: false,
                        command: MenuCommand::Disabled,
                    });
                }
                v
            }
            SubMenuKind::AudioDevices => {
                let devs = self
                    .player
                    .as_ref()
                    .map(|p| p.query_audio_devices())
                    .unwrap_or_default();
                self.ui.settings.audio_devices = devs.clone();
                let cur = if self.config.audio_device.trim().is_empty() {
                    "auto"
                } else {
                    self.config.audio_device.trim()
                };
                devs.into_iter()
                    .map(|d| {
                        let lbl = if d.name == "auto" {
                            tr(lang, "システム既定 (自動)", "System Default (Auto)").to_string()
                        } else {
                            d.description
                        };
                        let checked = d.name == cur;
                        MenuEntry {
                            label: lbl,
                            shortcut: String::new(),
                            checked,
                            has_submenu: false,
                            enabled: true,
                            command: MenuCommand::SelectAudioDevice(d.name),
                        }
                    })
                    .collect()
            }
            SubMenuKind::Equalizer => {
                let mut entries: Vec<MenuEntry> = EqPreset::ALL
                    .iter()
                    .map(|&preset| MenuEntry {
                        label: preset.label(lang).into(),
                        shortcut: String::new(),
                        checked: !self.config.eq_custom_enabled && self.config.eq_preset == preset,
                        has_submenu: false,
                        enabled: true,
                        command: MenuCommand::SetEqPreset(preset),
                    })
                    .collect();
                entries.push(MenuEntry {
                    label: String::new(),
                    shortcut: String::new(),
                    checked: false,
                    has_submenu: false,
                    enabled: false,
                    command: MenuCommand::Separator,
                });
                entries.push(MenuEntry {
                    label: format!(
                        "{} ({})",
                        tr(lang, "カスタム", "Custom"),
                        self.config.custom_eq.name
                    ),
                    shortcut: String::new(),
                    checked: self.config.eq_custom_enabled && self.config.active_eq_profile_idx.is_none(),
                    has_submenu: false,
                    enabled: true,
                    command: MenuCommand::SelectEqCustom,
                });
                for (idx, prof) in self.config.eq_profiles.iter().take(16).enumerate() {
                    entries.push(MenuEntry {
                        label: prof.name.clone(),
                        shortcut: String::new(),
                        checked: self.config.eq_custom_enabled && self.config.active_eq_profile_idx == Some(idx),
                        has_submenu: false,
                        enabled: true,
                        command: MenuCommand::SelectEqProfile(idx),
                    });
                }
                entries
            }
            SubMenuKind::SleepTimer => {
                let mut v = Vec::new();
                for &mins in &[15u32, 30, 45, 60, 90] {
                    v.push(MenuEntry {
                        label: if is_en(lang) { format!("{} min", mins) } else { format!("{} 分後に一時停止", mins) },
                        shortcut: String::new(),
                        checked: false,
                        has_submenu: false,
                        enabled: true,
                        command: MenuCommand::SleepTimerStart(mins),
                    });
                }
                v.push(MenuEntry {
                    label: String::new(),
                    shortcut: String::new(),
                    checked: false,
                    has_submenu: false,
                    enabled: false,
                    command: MenuCommand::Separator,
                });
                v.push(MenuEntry {
                    label: tr(lang, "再生中の曲を最後まで再生", "Finish Current Track").into(),
                    shortcut: String::new(),
                    checked: self.config.sleep_timer_finish_track,
                    has_submenu: false,
                    enabled: true,
                    command: MenuCommand::ToggleSleepFinishTrack,
                });
                v.push(MenuEntry {
                    label: tr(lang, "徐々に音量を下げる（フェードアウト）", "Fade Out Volume").into(),
                    shortcut: String::new(),
                    checked: self.config.sleep_timer_fade_out,
                    has_submenu: false,
                    enabled: true,
                    command: MenuCommand::ToggleSleepFadeOut,
                });
                if self.sleep_timer.is_some() {
                    v.push(MenuEntry {
                        label: String::new(),
                        shortcut: String::new(),
                        checked: false,
                        has_submenu: false,
                        enabled: false,
                        command: MenuCommand::Separator,
                    });
                    v.push(MenuEntry {
                        label: tr(lang, "スリープタイマーを解除", "Cancel Sleep Timer").into(),
                        shortcut: String::new(),
                        checked: false,
                        has_submenu: false,
                        enabled: true,
                        command: MenuCommand::SleepTimerCancel,
                    });
                }
                v
            }
            SubMenuKind::VideoColor => {
                let mut v = Vec::new();
                for &param in VideoColorParam::ALL {
                    let val = self.config.video_color_value(param);
                    v.push(MenuEntry {
                        label: format!("{} +5 ({:+})", param.label(lang), val),
                        shortcut: String::new(),
                        checked: false,
                        has_submenu: false,
                        enabled: val < 100,
                        command: MenuCommand::AdjustVideoColor(param, 5),
                    });
                    v.push(MenuEntry {
                        label: format!("{} -5 ({:+})", param.label(lang), val),
                        shortcut: String::new(),
                        checked: false,
                        has_submenu: false,
                        enabled: val > -100,
                        command: MenuCommand::AdjustVideoColor(param, -5),
                    });
                }
                v.push(MenuEntry { label: String::new(), shortcut: String::new(), checked: false, has_submenu: false, enabled: false, command: MenuCommand::Separator });
                v.push(MenuEntry {
                    label: tr(lang, "カラー設定をリセット", "Reset Video Color").into(),
                    shortcut: String::new(),
                    checked: false,
                    has_submenu: false,
                    enabled: self.config.has_custom_video_color(),
                    command: MenuCommand::ResetVideoColor,
                });
                v
            }
            SubMenuKind::SubTracks => {
                let any_sel = pb.tracks.iter().any(|t| t.kind == "sub" && t.selected);
                let mut v = vec![MenuEntry {
                    label: tr(lang, "オフ", "Off").into(),
                    shortcut: String::new(),
                    checked: !any_sel,
                    has_submenu: false,
                    enabled: true,
                    command: MenuCommand::SelectSubtitle(None),
                }];
                for t in pb.tracks.iter().filter(|t| t.kind == "sub") {
                    v.push(MenuEntry {
                        label: t.display_label(lang),
                        shortcut: String::new(),
                        checked: t.selected,
                        has_submenu: false,
                        enabled: true,
                        command: MenuCommand::SelectSubtitle(Some(t.id)),
                    });
                }
                v.push(MenuEntry {
                    label: tr(lang, "外部字幕を読み込む...", "Load External Subtitle...").into(),
                    shortcut: String::new(),
                    checked: false,
                    has_submenu: false,
                    enabled: true,
                    command: MenuCommand::LoadExternalSubtitle,
                });
                v
            }
            SubMenuKind::Transform => vec![
                MenuEntry {
                    label: tr(lang, "右へ 90° 回転", "Rotate 90° Right").into(),
                    shortcut: key_of(Action::RotateCw),
                    checked: false,
                    has_submenu: false,
                    enabled: true,
                    command: MenuCommand::RotateCw,
                },
                MenuEntry {
                    label: tr(lang, "左へ 90° 回転", "Rotate 90° Left").into(),
                    shortcut: key_of(Action::RotateCcw),
                    checked: false,
                    has_submenu: false,
                    enabled: true,
                    command: MenuCommand::RotateCcw,
                },
                MenuEntry {
                    label: tr(lang, "左右反転", "Flip Horizontal").into(),
                    shortcut: key_of(Action::FlipHorizontal),
                    checked: pb.flip_h,
                    has_submenu: false,
                    enabled: true,
                    command: MenuCommand::FlipHorizontal,
                },
                MenuEntry { label: String::new(), shortcut: String::new(), checked: false, has_submenu: false, enabled: false, command: MenuCommand::Separator },
                MenuEntry {
                    label: tr(lang, "回転・反転をリセット", "Reset Transform").into(),
                    shortcut: String::new(),
                    checked: false,
                    has_submenu: false,
                    enabled: pb.user_rotate != 0 || pb.flip_h,
                    command: MenuCommand::ResetTransform,
                },
            ],
            SubMenuKind::Timing => {
                let a_ms = (pb.audio_delay * 1000.0).round() as i64;
                let s_ms = (pb.sub_delay * 1000.0).round() as i64;
                let mut v = vec![
                    MenuEntry {
                        label: tr(lang, "音声タイミング +50ms", "Audio Delay +50ms").into(),
                        shortcut: key_of(Action::AudioDelayPlus),
                        checked: false,
                        has_submenu: false,
                        enabled: true,
                        command: MenuCommand::AudioDelayPlus,
                    },
                    MenuEntry {
                        label: tr(lang, "音声タイミング -50ms", "Audio Delay -50ms").into(),
                        shortcut: key_of(Action::AudioDelayMinus),
                        checked: false,
                        has_submenu: false,
                        enabled: true,
                        command: MenuCommand::AudioDelayMinus,
                    },
                    MenuEntry {
                        label: format!("{} ({:+}ms)", tr(lang, "音声タイミングをリセット", "Reset Audio Delay"), a_ms),
                        shortcut: key_of(Action::AudioDelayReset),
                        checked: false,
                        has_submenu: false,
                        enabled: a_ms != 0,
                        command: MenuCommand::AudioDelayReset,
                    },
                ];
                if !self.is_audio_mode() {
                    v.push(MenuEntry { label: String::new(), shortcut: String::new(), checked: false, has_submenu: false, enabled: false, command: MenuCommand::Separator });
                    v.push(MenuEntry {
                        label: tr(lang, "字幕タイミング +50ms", "Subtitle Delay +50ms").into(),
                        shortcut: key_of(Action::SubDelayPlus),
                        checked: false,
                        has_submenu: false,
                        enabled: true,
                        command: MenuCommand::SubDelayPlus,
                    });
                    v.push(MenuEntry {
                        label: tr(lang, "字幕タイミング -50ms", "Subtitle Delay -50ms").into(),
                        shortcut: key_of(Action::SubDelayMinus),
                        checked: false,
                        has_submenu: false,
                        enabled: true,
                        command: MenuCommand::SubDelayMinus,
                    });
                    v.push(MenuEntry {
                        label: format!("{} ({:+}ms)", tr(lang, "字幕タイミングをリセット", "Reset Subtitle Delay"), s_ms),
                        shortcut: key_of(Action::SubDelayReset),
                        checked: false,
                        has_submenu: false,
                        enabled: s_ms != 0,
                        command: MenuCommand::SubDelayReset,
                    });
                }
                v
            }
        };

        let (sw_dip, sh_dip) = self.res.measure_menu_size(&sub_items);
        let menu_anchor = POINT {
            x: self.menu_screen_rect.left,
            y: self.menu_screen_rect.top,
        };
        let s = dpi_scale_for_point(menu_anchor, dpi_scale_for(self.menu_hwnd));
        let sw = (sw_dip * s).round() as i32;
        let sh = (sh_dip * s).round() as i32;

        let row_top_dip = self
            .ui
            .context_menu
            .as_ref()
            .and_then(|m| m.item_rects.get(row_idx))
            .map(|r| r.y)
            .unwrap_or(9.0);
        let sy_raw = self.menu_screen_rect.top + ((row_top_dip - 9.0) * s).round() as i32;

        let work = monitor_work_for_point(POINT {
            x: self.menu_screen_rect.left,
            y: self.menu_screen_rect.top,
        });
        let sx = if self.menu_screen_rect.right + 6 + sw <= work.right {
            self.menu_screen_rect.right + 6
        } else {
            (self.menu_screen_rect.left - sw - 6).max(work.left)
        };
        let (_, sy) = clamp_rect_to_work(sx, sy_raw, sw, sh, work);

        if let Some(m) = self.ui.context_menu.as_mut() {
            m.open_sub = Some((kind, sub_items, row_top_dip));
            m.hovered_sub = None;
        }
        let z = if self.config.always_on_top { HWND_TOPMOST } else { HWND_TOP };
        unsafe {
            let _ = KillTimer(self.main_hwnd, TIMER_SUBMENU_CLOSE);
            let _ = SetWindowPos(self.submenu_hwnd, z, sx, sy, sw, sh, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        self.ui.anim.submenu_hover_a.snap(0.0);
        self.ui.anim.submenu_hover_seeded = false;
        self.ui.anim.submenu_alpha.snap(0.0);
        self.ui.anim.submenu_alpha.set_target(1.0);
        self.draw_submenu();
        self.ensure_anim_timer();
    }

    fn draw_submenu(&mut self) {
        let s = dpi_scale_for(self.submenu_hwnd);
        let style = self.config.glass_style;
        let sa = self.ui.anim.submenu_alpha.value.clamp(0.0, 1.0);
        let gp = GlassPassParams {
            corner_radius_dip: 14.0,
            style,
            theme: self.config.ui_theme,
            light_backdrop: 0.0,
            surface_kind: 2,
            materialize: sa,
            opacity: sa,
            content_scale: 0.96 + sa * 0.04,
            cursor_dip: self.ui.anim.cur_submenu,
            cursor_active: self.ui.anim.cur_submenu_a.value,
            press_swell: 0.0,
            screen_rect: hwnd_client_screen_rect(self.submenu_hwnd),
        };
        let Some(menu) = self.ui.context_menu.as_ref() else { return };
        let Some((_, ref items, _)) = menu.open_sub else { return };
        let hovered = menu.hovered_sub;
        let hover_slide = if self.ui.anim.submenu_hover_a.value > 0.01 {
            Some((self.ui.anim.submenu_hover_y.value, self.ui.anim.submenu_hover_a.value))
        } else {
            None
        };
        let res = &self.res;
        let rects = &mut self.submenu_item_rects;
        let ok = self.submenu_surf.draw(res, s, &gp, None, |ctx, w, h, _| {
            ctx.draw_menu_window(w, h, items, hovered, hover_slide, style, rects);
        });
        if !ok {
            self.handle_gpu_failure();
        }
    }

    fn execute_menu_command(&mut self, cmd: MenuCommand, row_idx: usize) {
        match cmd {
            MenuCommand::SubMenu(kind) => {
                self.open_submenu_for_row(row_idx, kind);
                return;
            }
            MenuCommand::Separator | MenuCommand::Disabled => return,
            _ => self.close_menus(),
        }
        match cmd {
            MenuCommand::OpenFile => self.execute_action(Action::OpenFile),
            MenuCommand::PlayPause => self.execute_action(Action::PlayPause),
            MenuCommand::PrevFile => self.execute_action(Action::PrevFile),
            MenuCommand::NextFile => self.execute_action(Action::NextFile),
            MenuCommand::OriginalSize => self.execute_action(Action::OriginalSize),
            MenuCommand::FitWindow => self.execute_action(Action::FitWindow),
            MenuCommand::RotateCw => self.execute_action(Action::RotateCw),
            MenuCommand::RotateCcw => self.execute_action(Action::RotateCcw),
            MenuCommand::FlipHorizontal => self.execute_action(Action::FlipHorizontal),
            MenuCommand::ResetTransform => {
                if let Some(p) = self.player.as_mut() {
                    p.set_user_rotate(0);
                    p.set_flip_h(false);
                }
                self.video_frame_valid = false;
                self.show_toast(self.t("回転・反転をリセットしました", "Transform reset"));
                self.sync_floating_geometry_and_draw();
            }
            MenuCommand::AudioDelayPlus => self.execute_action(Action::AudioDelayPlus),
            MenuCommand::AudioDelayMinus => self.execute_action(Action::AudioDelayMinus),
            MenuCommand::AudioDelayReset => self.execute_action(Action::AudioDelayReset),
            MenuCommand::SubDelayPlus => self.execute_action(Action::SubDelayPlus),
            MenuCommand::SubDelayMinus => self.execute_action(Action::SubDelayMinus),
            MenuCommand::SubDelayReset => self.execute_action(Action::SubDelayReset),
            MenuCommand::ToggleLoudnessNorm => self.execute_action(Action::ToggleLoudnessNorm),
            MenuCommand::ToggleAudioLimiter => {
                self.config.audio_limiter_enabled = !self.config.audio_limiter_enabled;
                self.ui.anim.set_toggle_target(24, self.config.audio_limiter_enabled);
                if let Some(bounds) = self.active_silence_bounds.filter(|b| b.integrated_lufs.is_some()) {
                    self.apply_track_lufs_from_bounds(bounds);
                } else if self.config.effective_loudness_norm_mode() == LoudnessNormMode::TrackLufs {
                    if let Some(cur) = self.playlist.current().cloned() {
                        self.request_silence_analysis_for_current(&cur);
                    }
                }
                self.sync_audio_pipeline_live(false, false);
                self.schedule_config_save();
                let lang = self.config.ui_language;
                let mut msg = if self.config.audio_limiter_enabled {
                    format!(
                        "{}: {} ({:.1} dB)",
                        tr(lang, "爆音抑制リミッター", "Peak Limiter"),
                        tr(lang, "オン", "On"),
                        self.config.audio_limiter_ceiling_db
                    )
                } else {
                    format!(
                        "{}: {}",
                        tr(lang, "爆音抑制リミッター", "Peak Limiter"),
                        tr(lang, "オフ", "Off")
                    )
                };
                if self.is_dsp_bypassed() && self.config.audio_limiter_enabled {
                    msg.push_str(tr(lang, "（ビットパーフェクト／DoP 中はバイパス）", " (bypassed in Bit-Perfect / DoP)"));
                }
                self.show_toast(msg);
                if self.ui.settings.open {
                    self.draw_settings();
                }
            }
            MenuCommand::CopyImage => self.execute_action(Action::CopyImage),
            MenuCommand::ToggleSlideshow => self.execute_action(Action::ToggleSlideshow),
            MenuCommand::SetSpeed(sp) => {
                if self.is_audio_speed_locked() && (sp - 1.0).abs() > 0.001 {
                    self.show_toast(self.t(
                        "厳密ビットパーフェクト／DoP 中は再生速度 1.00x 固定です",
                        "Speed is locked at 1.00x in Strict Bit-Perfect / DoP mode",
                    ));
                    return;
                }
                self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
                self.release_hold_speed();
                if let Some(p) = self.player.as_mut() {
                    p.set_speed(sp);
                }
                self.on_playback_speed_changed(sp);
                self.show_toast(format!("{}: {:.2}x", self.t("再生速度", "Speed"), sp));
                self.sync_floating_geometry_and_draw();
            }
            MenuCommand::SelectAudio(id) => {
                let lang = self.config.ui_language;
                if let Some(p) = self.player.as_mut() {
                    p.select_audio(id);
                    p.refresh_tracks();
                    let msg = p.current_track_description("audio", lang);
                    self.show_toast(msg);
                }
            }
            MenuCommand::SelectAudioDevice(dev_name) => {
                self.select_audio_device_by_name(dev_name, true);
            }
            MenuCommand::SetEqPreset(preset) => {
                self.config.eq_custom_enabled = false;
                self.config.eq_preset = preset;
                self.sync_audio_pipeline_live(false, false);
                self.schedule_config_save();
                let lang = self.config.ui_language;
                let mut msg = format!("{}: {}", tr(lang, "イコライザ", "Equalizer"), preset.label(lang));
                if self.is_dsp_bypassed() && preset != EqPreset::Flat {
                    msg.push_str(tr(lang, "（ビットパーフェクト／DoP 中はバイパス）", " (bypassed in Bit-Perfect / DoP)"));
                }
                self.show_toast(msg);
            }
            MenuCommand::SelectEqCustom => {
                self.activate_custom_eq_mode();
                let lang = self.config.ui_language;
                let mut msg = format!("{}: {}", tr(lang, "イコライザ", "Equalizer"), self.config.active_eq_display_name());
                if self.is_dsp_bypassed() {
                    msg.push_str(tr(lang, "（ビットパーフェクト／DoP 中はバイパス）", " (bypassed in Bit-Perfect / DoP)"));
                }
                self.show_toast(msg);
            }
            MenuCommand::SelectEqProfile(idx) => {
                self.select_eq_profile_index(idx, true);
            }
            MenuCommand::SleepTimerStart(mins) => {
                self.start_sleep_timer(mins);
            }
            MenuCommand::SleepTimerCancel => {
                self.cancel_sleep_timer(true);
            }
            MenuCommand::ToggleSleepFinishTrack => {
                self.config.sleep_timer_finish_track = !self.config.sleep_timer_finish_track;
                self.ui.anim.set_toggle_target(22, self.config.sleep_timer_finish_track);
                self.on_sleep_timer_option_changed();
                self.schedule_config_save();
                self.show_toast(if self.config.sleep_timer_finish_track {
                    self.t("スリープ時: 曲の最後まで再生 オン", "Sleep Timer: Finish Current Track On")
                } else {
                    self.t("スリープ時: 曲の最後まで再生 オフ", "Sleep Timer: Finish Current Track Off")
                });
            }
            MenuCommand::ToggleSleepFadeOut => {
                self.config.sleep_timer_fade_out = !self.config.sleep_timer_fade_out;
                self.ui.anim.set_toggle_target(23, self.config.sleep_timer_fade_out);
                self.on_sleep_timer_option_changed();
                self.schedule_config_save();
                self.show_toast(if self.config.sleep_timer_fade_out {
                    self.t("スリープ時: フェードアウト オン", "Sleep Timer: Fade Out On")
                } else {
                    self.t("スリープ時: フェードアウト オフ", "Sleep Timer: Fade Out Off")
                });
            }
            MenuCommand::AdjustVideoColor(param, delta) => {
                let cur = self.config.video_color_value(param);
                let next = self.config.set_video_color_value(param, cur + delta);
                if let Some(p) = self.player.as_ref() {
                    p.set_video_color(param, next);
                }
                self.schedule_config_save();
                let lang = self.config.ui_language;
                self.show_toast(format!("{}: {:+}", param.label(lang), next));
            }
            MenuCommand::ResetVideoColor => {
                self.config.reset_video_color();
                if let Some(p) = self.player.as_ref() {
                    p.apply_video_color_all(&self.config);
                }
                self.schedule_config_save();
                self.show_toast(self.t("映像カラー設定をリセットしました", "Video color reset"));
            }
            MenuCommand::SelectSubtitle(id) => {
                let lang = self.config.ui_language;
                if let Some(p) = self.player.as_mut() {
                    p.select_subtitle(id);
                    p.refresh_tracks();
                    let msg = p.current_track_description("sub", lang);
                    self.show_toast(msg);
                }
            }
            MenuCommand::LoadExternalSubtitle => self.request_dialog(PendingDialog::OpenSubtitle),
            MenuCommand::FrameStep => self.execute_action(Action::FrameStep),
            MenuCommand::FrameBackStep => self.execute_action(Action::FrameBackStep),
            MenuCommand::Screenshot => self.execute_action(Action::Screenshot),
            MenuCommand::ToggleLoop => self.execute_action(Action::ToggleLoop),
            MenuCommand::TogglePip => self.toggle_pip_mode(),
            MenuCommand::ToggleAlwaysOnTop => self.execute_action(Action::AlwaysOnTop),
            MenuCommand::ToggleMediaInfo => self.toggle_media_info(),
            MenuCommand::OpenSettings => self.toggle_settings(),
            MenuCommand::Quit => self.execute_action(Action::Quit),
            _ => {}
        }
    }

    fn toggle_settings(&mut self) {
        if self.ui.settings.open {
            self.close_settings();
        } else {
            self.open_settings();
        }
    }

    fn seed_settings_controls(&mut self) {
        let seek_i = match self.config.seek_step_sec.round() as u32 { 3 => 0.0, 5 => 1.0, 10 => 2.0, _ => 3.0 };
        let fine_i = match self.config.seek_fine_sec.round() as u32 { 1 => 0.0, 2 => 1.0, _ => 2.0 };
        let vstep_i = match self.config.volume_step.round() as u32 { 2 => 0.0, 5 => 1.0, _ => 2.0 };
        let vmax_i = match self.config.volume_max.round() as u32 { 100 => 0.0, 150 => 1.0, _ => 2.0 };
        let end_i = match self.config.end_action { EndAction::Stop => 0.0, EndAction::NextFile => 1.0, EndAction::LoopAll => 2.0, EndAction::LoopOne => 3.0 };
        let start_i = match self.config.startup_size { StartupSizeMode::RememberLast => 0.0, StartupSizeMode::FitVideo => 1.0 };
        let qual_i = match self.config.quality_profile { QualityProfile::Lightweight => 0.0, QualityProfile::Balanced => 1.0, QualityProfile::HighSharp => 2.0 };
        let theme_i = match self.config.ui_theme { UiTheme::LiquidGlass => 0.0, UiTheme::DarkSmoke => 1.0, UiTheme::Solid => 2.0 };
        let glass_i = match self.config.glass_style {
            GlassStyle::UltraClear => 0.0,
            GlassStyle::Clear => 1.0,
            GlassStyle::Standard => 2.0,
            GlassStyle::Subtle => 3.0,
        };
        let hide_i = match self.config.overlay_hide_ms { 500 => 0.0, 900 => 1.0, 1500 => 2.0, 2500 => 3.0, _ => 4.0 };
        let ss_i = match self.config.screenshot_format { ScreenshotFormat::Png => 0.0, ScreenshotFormat::Jpg => 1.0, ScreenshotFormat::Webp => 2.0 };
        let empty_i = match self.config.empty_bg { EmptyBgStyle::AnimatedGradient => 0.0, EmptyBgStyle::SolidDark => 1.0 };
        let speed_i = match (self.config.speed_step * 100.0).round() as u32 { 5 => 0.0, 10 => 1.0, _ => 2.0 };
        let sub_i = match (self.config.sub_scale * 100.0).round() as u32 { 80 => 0.0, 100 => 1.0, 125 => 2.0, _ => 3.0 };
        let pos_i = match self.config.control_bar_pos {
            ControlBarPosition::Bottom => 0.0,
            ControlBarPosition::Top => 1.0,
            ControlBarPosition::Left => 2.0,
            ControlBarPosition::Right => 3.0,
        };
        let edge_i = match self.config.edge_seek_sec.round() as u32 { 5 => 0.0, 10 => 1.0, 15 => 2.0, 30 => 3.0, _ => 4.0 };
        let vis_i = match self.config.audio_vis_style {
            AudioVisStyle::Bars => 0.0,
            AudioVisStyle::Spectrum => 1.0,
            AudioVisStyle::Waveform => 2.0,
            AudioVisStyle::MirrorBars => 3.0,
            AudioVisStyle::MirrorSpectrum => 4.0,
        };
        let lang_i = match self.config.ui_language {
            UiLanguage::Japanese => 0.0,
            UiLanguage::English => 1.0,
        };
        let ss_int_i = match self.config.slideshow_interval_sec.round() as u32 {
            2 => 0.0,
            4 => 1.0,
            6 => 2.0,
            10 => 3.0,
            _ => 4.0,
        };
        let aqual_i = match self.config.audio_quality {
            AudioQualityProfile::Standard => 0.0,
            AudioQualityProfile::HighPrecision => 1.0,
        };
        let rg_i = match self.config.replaygain {
            ReplayGainMode::Off => 0.0,
            ReplayGainMode::Track => 1.0,
            ReplayGainMode::Album => 2.0,
        };
        let corner_i = match self.config.window_corner_style {
            WindowCornerStyle::Standard => 0.0,
            WindowCornerStyle::MatchUi => 1.0,
            WindowCornerStyle::Square => 2.0,
        };
        let bp_i = match self.config.bit_perfect_mode {
            BitPerfectMode::Off => 0.0,
            BitPerfectMode::DspBypass => 1.0,
            BitPerfectMode::Strict => 2.0,
        };
        let wbuf_i = match self.config.wasapi_buffer_mode {
            WasapiBufferMode::Default => 0.0,
            WasapiBufferMode::Min => 1.0,
            WasapiBufferMode::Safe50ms => 2.0,
        };
        let up_i = match self.config.audio_upsample_mode {
            AudioUpsampleMode::Off => 0.0,
            AudioUpsampleMode::IntegerMultiple => 1.0,
            AudioUpsampleMode::Fixed96k => 2.0,
            AudioUpsampleMode::Fixed192k => 3.0,
            AudioUpsampleMode::Fixed384k => 4.0,
        };
        let upmax_i = match self.config.audio_upsample_max_rate {
            AudioUpsampleMaxRate::K96 => 0.0,
            AudioUpsampleMaxRate::K192 => 1.0,
            AudioUpsampleMaxRate::K384 => 2.0,
            AudioUpsampleMaxRate::K768 => 3.0,
        };
        let sox_i = match self.config.sox_filter_mode {
            SoxFilterMode::Standard => 0.0,
            SoxFilterMode::Chebyshev => 1.0,
            SoxFilterMode::Ultra33 => 2.0,
        };
        let afmt_i = match self.config.audio_output_format {
            AudioOutputFormat::Auto => 0.0,
            AudioOutputFormat::Float32 => 1.0,
            AudioOutputFormat::Int32 => 2.0,
        };
        let dsd_i = match self.config.dsd_output_mode {
            DsdOutputMode::Pcm => 0.0,
            DsdOutputMode::Dop => 1.0,
        };
        let sil_db_i = match self.config.skip_silence_threshold_db {
            v if v <= -55 => 0.0,
            v if v <= -45 => 1.0,
            _ => 2.0,
        };
        let sil_ms_i = match self.config.skip_silence_min_ms {
            v if v <= 200 => 0.0,
            v if v <= 375 => 1.0,
            _ => 2.0,
        };
        let fade_i = match self.config.sleep_timer_fade_sec {
            v if v <= 12 => 0.0,
            v if v <= 22 => 1.0,
            v if v <= 45 => 2.0,
            _ => 3.0,
        };
        let norm_i = match self.config.effective_loudness_norm_mode() {
            LoudnessNormMode::Off => 0.0,
            LoudnessNormMode::TrackLufs => 1.0,
            LoudnessNormMode::Dynamic => 2.0,
        };
        let lufs_i = match self.config.loudness_target_lufs {
            v if v >= -15 => 0.0,
            v if v >= -17 => 1.0,
            v if v >= -20 => 2.0,
            _ => 3.0,
        };
        let lim_db10 = (self.config.audio_limiter_ceiling_db * 10.0).round() as i32;
        let lim_i = match lim_db10 {
            v if v >= -7 => 0.0,
            v if v >= -20 => 1.0,
            v if v >= -45 => 2.0,
            _ => 3.0,
        };
        let hold_r_i = match (self.config.hold_speed_rate * 100.0).round() as u32 {
            v if v <= 175 => 0.0,
            v if v <= 225 => 1.0,
            v if v <= 275 => 2.0,
            _ => 3.0,
        };
        let vcurve_i = match self.config.volume_curve {
            VolumeCurve::Linear => 0.0,
            VolumeCurve::Logarithmic => 1.0,
        };
        self.ui.anim.seed_segments(&[
            seek_i, fine_i, vstep_i, vmax_i, end_i, start_i, qual_i, theme_i, glass_i, hide_i,
            ss_i, empty_i, speed_i, sub_i, pos_i, edge_i, vis_i, lang_i, ss_int_i, aqual_i, rg_i,
            corner_i, bp_i, wbuf_i, up_i, upmax_i, sox_i, afmt_i, dsd_i, sil_db_i, sil_ms_i, fade_i,
            norm_i, lufs_i, lim_i, hold_r_i, vcurve_i,
        ]);
        self.ui.anim.seed_toggles(&[
            self.config.thumbnail_preview,
            self.config.audio_visualizer,
            self.config.osd_toast,
            self.config.show_title_pill,
            self.config.always_on_top,
            self.config.hwdec_enabled,
            self.config.audio_pitch_correction,
            self.config.hr_seek,
            self.config.sub_auto_load,
            self.config.remember_volume,
            self.config.prevent_sleep,
            self.config.edge_dblclick_seek,
            self.config.dynamic_transparency,
            self.config.wavy_seekbar,
            self.config.loudness_norm,
            self.config.process_loopback,
            self.config.smtc_enabled,
            self.config.single_instance,
            self.config.auto_check_updates,
            self.config.gapless_audio,
            self.config.audio_exclusive || self.config.bit_perfect_mode.is_active(),
            self.config.skip_silence_enabled,
            self.config.sleep_timer_finish_track,
            self.config.sleep_timer_fade_out,
            self.config.audio_limiter_enabled,
            self.config.separate_mode_playback_state,
            self.config.audio_micro_fade,
            self.config.hold_speed_enabled,
            self.config.smooth_zoom_pan,
            self.config.high_refresh_anim,
        ]);
        self.ui.anim.settings_scroll_y.snap(self.ui.settings.scroll_y);
        self.ui.settings.scroll_target = self.ui.settings.scroll_y;
    }

    fn is_toggle_enabled(&self, id: &HitId) -> bool {
        match id {
            HitId::ToggleThumbPreview => self.config.thumbnail_preview,
            HitId::ToggleAudioVis => self.config.audio_visualizer,
            HitId::ToggleOsdToast => self.config.osd_toast,
            HitId::ToggleShowTitlePill => self.config.show_title_pill,
            HitId::ToggleAlwaysOnTop => self.config.always_on_top,
            HitId::ToggleHwdec => self.config.hwdec_enabled,
            HitId::TogglePitchCorrection => self.config.audio_pitch_correction,
            HitId::ToggleHrSeek => self.config.hr_seek,
            HitId::ToggleSubAutoLoad => self.config.sub_auto_load,
            HitId::ToggleRememberVolume => self.config.remember_volume,
            HitId::TogglePreventSleep => self.config.prevent_sleep,
            HitId::ToggleEdgeDblClickSeek => self.config.edge_dblclick_seek,
            HitId::ToggleDynamicTransparency => self.config.dynamic_transparency,
            HitId::ToggleWavySeekbar => self.config.wavy_seekbar,
            HitId::ToggleProcessLoopback => self.config.process_loopback,
            HitId::ToggleSmtc => self.config.smtc_enabled,
            HitId::ToggleSingleInstance => self.config.single_instance,
            HitId::ToggleAutoCheckUpdates => self.config.auto_check_updates,
            HitId::ToggleGaplessAudio => self.config.gapless_audio,
            HitId::ToggleAudioExclusive => self.config.audio_exclusive,
            HitId::ToggleSkipSilence => self.config.skip_silence_enabled,
            HitId::ToggleSleepFinishTrack => self.config.sleep_timer_finish_track,
            HitId::ToggleSleepFadeOut => self.config.sleep_timer_fade_out,
            HitId::ToggleAudioLimiter => self.config.audio_limiter_enabled,
            HitId::ToggleSeparateModeState => self.config.separate_mode_playback_state,
            HitId::ToggleAudioMicroFade => self.config.audio_micro_fade,
            HitId::ToggleHoldSpeed => self.config.hold_speed_enabled,
            HitId::ToggleSmoothZoomPan => self.config.smooth_zoom_pan,
            HitId::ToggleHighRefreshAnim => self.config.high_refresh_anim,
            _ => false,
        }
    }

    fn settings_tab_index(tab: SettingsTab) -> f32 {
        match tab {
            SettingsTab::Playback => 0.0,
            SettingsTab::Audio => 1.0,
            SettingsTab::Appearance => 2.0,
            SettingsTab::Keybinds => 3.0,
            SettingsTab::AppsAndFiles => 4.0,
        }
    }

    fn settings_tab_from_index(idx: usize) -> SettingsTab {
        match idx {
            0 => SettingsTab::Playback,
            1 => SettingsTab::Audio,
            2 => SettingsTab::Appearance,
            3 => SettingsTab::Keybinds,
            _ => SettingsTab::AppsAndFiles,
        }
    }

    fn refresh_audio_devices(&mut self) {
        if let Some(p) = self.player.as_ref() {
            self.ui.settings.audio_devices = p.query_audio_devices();
        }
    }

    fn select_audio_device_by_name(&mut self, dev_name: String, toast: bool) {
        let clean = if dev_name.trim().is_empty() {
            "auto".to_string()
        } else {
            dev_name.trim().to_string()
        };
        self.config.audio_device = clean.clone();
        if let Some(p) = self.player.as_mut() {
            p.reset_audio_fallbacks();
            p.set_audio_device(&clean);
        }
        self.visualizer.invalidate_meter();
        self.sync_audio_pipeline_live(true, false);
        self.schedule_config_save();
        if toast {
            if clean != "auto" && self.ui.settings.audio_devices.is_empty() {
                self.refresh_audio_devices();
            }
            let lang = self.config.ui_language;
            let disp = if clean == "auto" {
                tr(lang, "システム既定 (自動)", "System Default (Auto)").to_string()
            } else {
                self.ui
                    .settings
                    .audio_devices
                    .iter()
                    .find(|d| d.name == clean)
                    .map(|d| d.description.clone())
                    .unwrap_or(clean)
            };
            self.show_toast(format!("{}: {}", tr(lang, "出力デバイス", "Audio Device"), disp));
        }
    }

    fn activate_custom_eq_mode(&mut self) {
        if !self.config.eq_custom_enabled {
            // Seed custom EQ from current built-in preset if custom EQ is still completely flat
            if self.config.eq_preset != EqPreset::Flat && self.config.custom_eq.is_effectively_flat() {
                self.config.custom_eq = EqProfile::from_preset(self.config.eq_preset);
                self.config.active_eq_profile_idx = None;
            }
            self.config.eq_custom_enabled = true;
        }
        self.sync_audio_pipeline_live(false, false);
        self.schedule_config_save();
    }

    fn select_eq_profile_index(&mut self, idx: usize, toast: bool) {
        if let Some(prof) = self.config.eq_profiles.get(idx).cloned() {
            let name = prof.name.clone();
            self.config.custom_eq = prof;
            self.config.active_eq_profile_idx = Some(idx);
            self.config.eq_custom_enabled = true;
            if self.ui.settings.eq_selected_band >= self.config.custom_eq.bands.len() {
                self.ui.settings.eq_selected_band = 0;
            }
            self.sync_audio_pipeline_live(false, false);
            self.schedule_config_save();
            if toast {
                let lang = self.config.ui_language;
                let mut msg = format!("{}: {}", tr(lang, "EQ プロファイル", "EQ Profile"), name);
                if self.is_dsp_bypassed() {
                    msg.push_str(tr(lang, "（ビットパーフェクト／DoP 中はバイパス）", " (bypassed in Bit-Perfect / DoP)"));
                }
                self.show_toast(msg);
            }
        }
    }

    fn ensure_custom_eq_for_edit(&mut self) {
        if !self.config.eq_custom_enabled {
            self.config.custom_eq = EqProfile::from_preset(self.config.eq_preset);
            self.config.active_eq_profile_idx = None;
            self.config.eq_custom_enabled = true;
            if self.ui.settings.eq_selected_band >= self.config.custom_eq.bands.len() {
                self.ui.settings.eq_selected_band = 0;
            }
        }
    }

    fn update_eq_slider_from_pt(&mut self, kind: EqSliderKind, rect: RectF, dx: f32, dy: f32) {
        self.ensure_custom_eq_for_edit();
        match kind {
            EqSliderKind::Preamp => {
                let frac = ((dx - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
                let raw = -18.0 + frac * 30.0;
                let snapped = if raw.abs() < 0.35 { 0.0 } else { (raw * 2.0).round() * 0.5 };
                self.config.custom_eq.auto_preamp = false;
                self.config.custom_eq.preamp_db = snapped.clamp(-18.0, 12.0);
            }
            EqSliderKind::GeqBand(slot) => {
                let frac = (1.0 - (dy - rect.y) / rect.h.max(1.0)).clamp(0.0, 1.0);
                let raw = -12.0 + frac * 24.0;
                let snapped = if raw.abs() < 0.35 { 0.0 } else { (raw * 2.0).round() * 0.5 };
                self.config.custom_eq.set_geq_band_gain(slot, snapped.clamp(-12.0, 12.0));
            }
            EqSliderKind::PeqFreq(bi) => {
                if let Some(b) = self.config.custom_eq.bands.get_mut(bi) {
                    let frac = ((dx - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
                    b.freq_hz = norm_to_freq(frac);
                }
            }
            EqSliderKind::PeqGain(bi) => {
                if let Some(b) = self.config.custom_eq.bands.get_mut(bi) {
                    let frac = ((dx - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
                    let raw = -18.0 + frac * 36.0;
                    b.gain_db = if raw.abs() < 0.35 { 0.0 } else { (raw * 2.0).round() * 0.5 };
                }
            }
            EqSliderKind::PeqQ(bi) => {
                if let Some(b) = self.config.custom_eq.bands.get_mut(bi) {
                    let frac = ((dx - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
                    b.q = norm_to_q(frac);
                }
            }
        }
        self.pending_eq_apply_at = Some(Instant::now());
        self.schedule_config_save();
        if self.last_settings_draw.elapsed().as_millis() >= 12 {
            self.draw_settings();
        } else {
            self.dirty_settings = true;
        }
        self.ensure_anim_timer();
    }

    fn update_video_color_from_x(&mut self, param: VideoColorParam, track: RectF, dx: f32) {
        let frac = ((dx - track.x) / track.w.max(1.0)).clamp(0.0, 1.0);
        let raw = ((frac * 200.0) - 100.0).round() as i32;
        // Snap gently to 0 when within ±2 of center so returning to neutral is effortless
        let snapped = if raw.abs() <= 2 { 0 } else { raw.clamp(-100, 100) };
        if self.config.video_color_value(param) == snapped {
            return;
        }
        self.config.set_video_color_value(param, snapped);
        if let Some(p) = self.player.as_ref() {
            p.set_video_color(param, snapped);
        }
        self.schedule_config_save();
        if self.last_settings_draw.elapsed().as_millis() >= 12 {
            self.draw_settings();
        } else {
            self.dirty_settings = true;
        }
        self.ensure_anim_timer();
    }

    fn switch_settings_tab(&mut self, tab: SettingsTab, animate_pill: bool) {
        if self.ui.settings.tab == tab {
            return;
        }
        let old_idx = Self::settings_tab_index(self.ui.settings.tab);
        let new_idx = Self::settings_tab_index(tab);
        self.ui.settings.tab = tab;
        self.ui.settings.audio_device_dropdown_open = false;
        self.ui.settings.capturing_action = None;
        self.ui.settings.confirm_reset_all = false;
        self.ui.settings.key_status_msg.clear();
        self.ui.settings.active_hint = None;
        self.ui.settings.scroll_y = 0.0;
        self.ui.settings.scroll_target = 0.0;
        self.ui.anim.settings_scroll_y.snap(0.0);
        self.ui.anim.settings_content_dir = if new_idx >= old_idx { 1.0 } else { -1.0 };
        self.ui.anim.settings_content_t.snap(0.0);
        self.ui.anim.settings_content_t.set_target(1.0);
        if animate_pill {
            self.ui.anim.settings_tab_pos.set_target(new_idx);
        }
        if tab == SettingsTab::Audio {
            self.refresh_audio_devices();
        } else if tab == SettingsTab::AppsAndFiles {
            self.ui.settings.is_registered = file_assoc::is_registered_for_current_exe();
        }
    }

    fn reset_settings_drags(&mut self, release_capture: bool) {
        let was_dragging = self.ui.settings.dragging_scroll
            || self.ui.settings.dragging_tab
            || self.ui.settings.dragging_seg.is_some()
            || self.ui.settings.dragging_toggle.is_some()
            || self.ui.settings.dragging_color.is_some()
            || self.ui.settings.dragging_eq.is_some()
            || self.ui.settings.dragging_accent_sv
            || self.ui.settings.dragging_accent_hue
            || self.ui.settings.dragging_cbar.is_some();
        self.ui.settings.dragging_scroll = false;
        self.ui.settings.dragging_tab = false;
        self.ui.settings.tab_drag_moved = false;
        self.ui.settings.tab_drag_on_active = false;
        self.ui.settings.tab_drag_vel = 0.0;
        self.ui.settings.tab_drag_last_t = None;
        self.ui.settings.dragging_seg = None;
        self.ui.settings.dragging_toggle = None;
        self.ui.settings.dragging_color = None;
        self.ui.settings.dragging_eq = None;
        self.ui.settings.dragging_accent_sv = false;
        self.ui.settings.dragging_accent_hue = false;
        self.ui.settings.dragging_cbar = None;
        self.flush_pending_eq_apply();
        self.ui.anim.settings_tab_press.snap(0.0);
        self.ui.anim.settings_tab_stretch.snap(0.0);
        for p in &mut self.ui.anim.seg_press {
            p.snap(0.0);
        }
        for p in &mut self.ui.anim.toggle_press {
            p.snap(0.0);
        }
        if release_capture && was_dragging {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
    }

    fn open_settings(&mut self) {
        self.set_cursor_hidden(false);
        unsafe {
            let _ = KillTimer(self.main_hwnd, TIMER_SINGLE_CLICK);
        }
        self.close_menus();
        self.close_playlist_panel();
        self.reset_settings_drags(false);
        self.ui.settings.open = true;
        self.ui.settings.audio_device_dropdown_open = false;
        self.ui.settings.hover_cursor = None;
        self.ui.settings.active_hint = None;
        let (cr, cg, cb) = (
            self.config.custom_accent_rgb[0] as f32 / 255.0,
            self.config.custom_accent_rgb[1] as f32 / 255.0,
            self.config.custom_accent_rgb[2] as f32 / 255.0,
        );
        let (ch, cs, _) = rgb_to_hsv(cr, cg, cb);
        if cs > 0.01 {
            self.ui.settings.accent_hue = ch;
        }
        self.ui.settings.cbar_edit_audio = self.in_audio_layout();
        self.ui.settings.capturing_action = None;
        self.ui.settings.selected_key_action = None;
        self.ui.settings.key_status_msg.clear();
        self.ui.settings.confirm_reset_all = false;
        self.ui.settings.is_registered = file_assoc::is_registered_for_current_exe();
        self.ui.settings.portable_mode = self.portable_mode;
        self.ui.settings.update_status = self.ui.update_status.clone();
        self.ui.settings.status_msg.clear();
        self.refresh_audio_devices();
        self.refresh_audio_signal_path();
        self.sync_sleep_timer_ui_state();

        let tab_idx = Self::settings_tab_index(self.ui.settings.tab);
        self.ui.anim.settings_tab_pos.snap(tab_idx);
        self.ui.anim.settings_tab_press.snap(0.0);
        self.ui.anim.settings_tab_stretch.snap(0.0);
        self.ui.anim.settings_content_t.snap(1.0);
        self.seed_settings_controls();
        if self.ui.anim.settings_alpha.value <= 0.01 {
            self.ui.anim.settings_alpha.snap(0.0);
            self.ui.anim.settings_scale.snap(0.95);
        }
        self.ui.anim.settings_alpha.set_target(1.0);
        self.ui.anim.settings_scale.set_target(1.0);

        self.hide_video_floating_bars();

        let s = self.dpi_scale();
        let sw = (SETTINGS_WIN_W as f32 * s).round() as i32;
        let sh = (SETTINGS_WIN_H as f32 * s).round() as i32;
        let mut mrc = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.main_hwnd, &mut mrc);
        }
        let cx = (mrc.left + mrc.right) / 2 - sw / 2;
        let cy = (mrc.top + mrc.bottom) / 2 - sh / 2;
        let work = self.current_monitor_work_area();
        let (sx, sy) = clamp_rect_to_work(cx, cy, sw, sh, work);
        let z = if self.config.always_on_top { HWND_TOPMOST } else { HWND_TOP };

        // Ensure opaque canvas_hwnd VRAM CopyResource backdrop exists before showing settings in Empty/Audio mode
        if (!self.is_loaded() || self.in_audio_layout()) && !self.res.has_valid_backdrop() {
            self.draw_main_window();
        }
        if self.is_unified_video() && self.is_loaded() && !self.in_audio_layout() {
            self.draw_video_canvas(false);
        }
        unsafe {
            let _ = SetWindowPos(self.settings_hwnd, z, sx, sy, sw, sh, SWP_SHOWWINDOW);
            let _ = SetForegroundWindow(self.settings_hwnd);
            let _ = SetFocus(self.settings_hwnd);
        }
        self.refresh_backdrop_if_needed(true);
        self.draw_settings();
        self.ensure_anim_timer();
    }

    fn close_settings(&mut self) {
        if !self.ui.settings.open {
            return;
        }
        self.reset_settings_drags(true);
        self.ui.settings.open = false;
        self.ui.settings.audio_device_dropdown_open = false;
        self.ui.settings.hover_cursor = None;
        self.ui.settings.active_hint = None;
        self.ui.settings.capturing_action = None;
        self.ui.settings.confirm_reset_all = false;
        self.ui.settings.key_status_msg.clear();
        self.ui.anim.settings_alpha.set_target(0.0);
        self.ui.anim.settings_scale.set_target(0.96);
        if self.is_loaded() && !self.in_audio_layout() && self.ui.overlay_visible {
            self.ui.anim.overlay_alpha.set_target(1.0);
            self.ui.anim.overlay_slide.set_target(0.0);
        }
        unsafe {
            let _ = SetForegroundWindow(self.main_hwnd);
            let _ = SetFocus(self.main_hwnd);
        }
        self.sync_floating_geometry_and_draw();
        self.arm_hide_timer(false);
        self.ensure_anim_timer();
    }

    fn draw_settings(&mut self) {
        if !self.ui.settings.open && self.ui.anim.settings_alpha.value <= 0.01 {
            return;
        }
        let s = dpi_scale_for(self.settings_hwnd);
        let cfg = &self.config;
        let cfg_str = self.config_path.to_string_lossy().into_owned();
        let sa = self.ui.anim.settings_alpha.value.clamp(0.0, 1.0);
        let sc = self.ui.anim.settings_scale.value;
        let gp = GlassPassParams {
            corner_radius_dip: 18.0,
            style: cfg.glass_style,
            theme: cfg.ui_theme,
            light_backdrop: 0.0,
            surface_kind: 3,
            materialize: sa,
            opacity: sa,
            content_scale: sc,
            cursor_dip: self.ui.anim.cur_settings,
            cursor_active: self.ui.anim.cur_settings_a.value,
            press_swell: 0.0,
            screen_rect: hwnd_client_screen_rect(self.settings_hwnd),
        };
        let anim_snap = self.ui.anim.clone();
        let res = &self.res;
        let st = &mut self.ui.settings;
        let ok = self.settings_surf.draw(res, s, &gp, Some(&anim_snap), |ctx, w, h, _| {
            ctx.draw_settings_window(w, h, cfg, &cfg_str, st);
        });
        self.last_settings_draw = Instant::now();
        if !ok {
            self.handle_gpu_failure();
        }
    }

    fn clear_keybind(&mut self, action: Action, slot: u8) {
        self.config.set_key_for(action, slot, String::new());
        self.ui.settings.capturing_action = None;
        self.ui.settings.selected_key_action = Some((action, slot));
        let lang = self.config.ui_language;
        let slot_label = if slot == 0 {
            tr(lang, "メイン", "Primary")
        } else {
            tr(lang, "サブ", "Secondary")
        };
        self.ui.settings.key_status_msg = if is_en(lang) {
            format!("Cleared {} binding for \"{}\"", slot_label, action.label(lang))
        } else {
            format!("「{}」({})を未設定にしました", action.label(lang), slot_label)
        };
        self.schedule_config_save();
        self.draw_settings();
    }

    fn sync_accent_color(&mut self) {
        self.res.album_accent_rgb = self.audio_meta.accent_rgb;
        let (tr, tg, tb) = self.config.resolved_accent_rgb(self.audio_meta.accent_rgb);
        let immediate = !self.ui.anim.accent_seeded
            || self.ui.settings.dragging_accent_sv
            || self.ui.settings.dragging_accent_hue;
        if immediate {
            self.ui.anim.accent_r.snap(tr);
            self.ui.anim.accent_g.snap(tg);
            self.ui.anim.accent_b.snap(tb);
            self.ui.anim.accent_seeded = true;
            self.res.accent_rgb = (tr, tg, tb);
        } else {
            self.ui.anim.accent_r.set_target(tr);
            self.ui.anim.accent_g.set_target(tg);
            self.ui.anim.accent_b.set_target(tb);
            self.ensure_anim_timer();
        }
    }

    fn update_custom_accent_from_hsv(&mut self, h: f32, s: f32, v: f32) {
        let (r, g, b) = hsv_to_rgb(h, s, v);
        self.config.accent_color = AccentColor::Custom;
        self.config.custom_accent_rgb = [
            (r * 255.0).round().clamp(0.0, 255.0) as u8,
            (g * 255.0).round().clamp(0.0, 255.0) as u8,
            (b * 255.0).round().clamp(0.0, 255.0) as u8,
        ];
        self.sync_accent_color();
        self.schedule_config_save();
        self.redraw_control_bar_surfaces();
        if self.ui.playlist_panel.open {
            self.draw_playlist_panel();
        }
        if self.ui.info_panel.open {
            self.draw_info_panel();
        }
        if self.last_settings_draw.elapsed().as_millis() >= 12 {
            self.draw_settings();
        } else {
            self.dirty_settings = true;
        }
        self.ensure_anim_timer();
    }

    fn update_accent_sv_from_pt(&mut self, dx: f32, dy: f32) {
        let r = self.ui.settings.accent_sv_rect;
        if r.w < 1.0 || r.h < 1.0 {
            return;
        }
        let sat = ((dx - r.x) / r.w).clamp(0.0, 1.0);
        let val = (1.0 - (dy - r.y) / r.h).clamp(0.0, 1.0);
        let hue = self.ui.settings.accent_hue;
        self.update_custom_accent_from_hsv(hue, sat, val);
    }

    fn update_accent_hue_from_y(&mut self, dy: f32) {
        let r = self.ui.settings.accent_hue_rect;
        if r.h < 1.0 {
            return;
        }
        let hue = (((dy - r.y) / r.h).clamp(0.0, 0.999) * 360.0).rem_euclid(360.0);
        self.ui.settings.accent_hue = hue;
        let (cr, cg, cb) = (
            self.config.custom_accent_rgb[0] as f32 / 255.0,
            self.config.custom_accent_rgb[1] as f32 / 255.0,
            self.config.custom_accent_rgb[2] as f32 / 255.0,
        );
        let (_, cur_s, cur_v) = rgb_to_hsv(cr, cg, cb);
        let s = if cur_s < 0.05 { 0.78 } else { cur_s };
        let v = if cur_v < 0.12 { 0.95 } else { cur_v };
        self.update_custom_accent_from_hsv(hue, s, v);
    }

    fn redraw_control_bar_surfaces(&mut self) {
        if self.in_audio_layout() {
            self.draw_main_window();
        } else if self.is_unified_video() && self.is_loaded() {
            self.draw_video_canvas(false);
        } else if self.is_loaded() {
            self.draw_bottom_bar();
        }
    }

    fn handle_settings_lbutton_down(&mut self, hwnd: HWND, x: i32, y: i32) {
        if !self.ui.settings.open {
            return;
        }
        let s = dpi_scale_for(hwnd);
        let dx = x as f32 / s;
        let dy = y as f32 / s;

        // Close audio device dropdown when clicking outside the dropdown & its trigger,
        // consuming the click so shifting layout below never triggers an unintended setting.
        if self.ui.settings.audio_device_dropdown_open {
            let hit_now = self.ui.settings.hit_test(dx, dy);
            let in_dd = matches!(
                hit_now,
                Some(HitId::AudioDeviceDropdownToggle)
                    | Some(HitId::AudioDeviceSelect(_))
                    | Some(HitId::AudioDeviceRefresh)
            ) || self.ui.settings.audio_device_dropdown_rect.contains(dx, dy);
            if !in_dd {
                self.ui.settings.audio_device_dropdown_open = false;
                self.draw_settings();
                return;
            }
        }

        // 0. Custom Accent HSV Color Picker drag (gate start on clipped hit-test so scrolled-out picker never steals tab bar clicks)
        if self.ui.settings.accent_picker_open {
            match self.ui.settings.hit_test(dx, dy) {
                Some(HitId::AccentPickerSv) if self.ui.settings.accent_sv_rect.w > 1.0 => {
                    self.ui.settings.dragging_accent_sv = true;
                    self.update_accent_sv_from_pt(dx, dy);
                    unsafe { SetCapture(hwnd); }
                    return;
                }
                Some(HitId::AccentPickerHue) if self.ui.settings.accent_hue_rect.w > 1.0 => {
                    self.ui.settings.dragging_accent_hue = true;
                    self.update_accent_hue_from_y(dy);
                    unsafe { SetCapture(hwnd); }
                    return;
                }
                _ => {}
            }
        }

        // 1. Draggable Settings Tab Bar pill (5 tabs)
        let tb = self.ui.settings.tab_bar_rect;
        if tb.w > 1.0 && tb.contains(dx, dy) {
            let seg_w = ((tb.w - 6.0) / 5.0).max(1.0);
            let cur_pos = self.ui.anim.settings_tab_pos.value;
            let pill_x = tb.x + 3.0 + cur_pos * seg_w;
            let on_active = dx >= pill_x && dx <= pill_x + seg_w;
            let grab_off = if on_active {
                dx - (pill_x + seg_w * 0.5)
            } else {
                0.0
            };
            self.ui.settings.dragging_tab = true;
            self.ui.settings.tab_drag_grab_off = grab_off;
            self.ui.settings.tab_drag_pos = cur_pos;
            self.ui.settings.tab_drag_vel = 0.0;
            self.ui.settings.tab_drag_down_x = dx;
            self.ui.settings.tab_drag_last_x = dx;
            self.ui.settings.tab_drag_last_t = Some(Instant::now());
            self.ui.settings.tab_drag_on_active = on_active;
            self.ui.settings.tab_drag_moved = false;
            if on_active {
                self.ui.anim.settings_tab_press.set_target(1.0);
            }
            unsafe { SetCapture(hwnd); }
            self.draw_settings();
            self.ensure_anim_timer();
            return;
        }

        // 2. Draggable Segmented Controls
        if let Some((ri, seg_box, ids)) = self.ui.settings.seg_tracks.iter().find(|(_, r, _)| r.contains(dx, dy)).cloned() {
            let n = ids.len().max(1);
            let iw = ((seg_box.w - 4.0) / n as f32).max(1.0);
            let cur_pos = self.ui.anim.seg_pos.get(ri).map(|sp| sp.value).unwrap_or(0.0);
            let pill_x = seg_box.x + 2.0 + cur_pos * iw;
            let on_active = dx >= pill_x && dx <= pill_x + iw;
            let grab_off = if on_active {
                dx - (pill_x + iw * 0.5)
            } else {
                0.0
            };
            self.ui.settings.dragging_seg = Some(SegDragState {
                row_idx: ri,
                rect: seg_box,
                ids,
                drag_pos: cur_pos,
                grab_off,
                down_x: dx,
                on_active,
                moved: false,
            });
            if on_active {
                if let Some(sp) = self.ui.anim.seg_press.get_mut(ri) {
                    sp.set_target(1.0);
                }
            }
            unsafe { SetCapture(hwnd); }
            self.draw_settings();
            self.ensure_anim_timer();
            return;
        }

        // 3. Draggable iOS 26 Toggle Switches (expand grab area slightly)
        if let Some((ai, id, sw)) = self.ui.settings.toggle_tracks.iter().find(|(_, _, r)| {
            RectF::new(r.x - 4.0, r.y - 4.0, r.w + 8.0, r.h + 8.0).contains(dx, dy)
        }).cloned() {
            let cur_t = self.ui.anim.toggle_t.get(ai).map(|v| v.value).unwrap_or(0.0);
            self.ui.settings.dragging_toggle = Some(ToggleDragState {
                anim_idx: ai,
                id,
                rect: sw,
                drag_t: cur_t,
                down_x: dx,
                moved: false,
            });
            if let Some(tp) = self.ui.anim.toggle_press.get_mut(ai) {
                tp.set_target(1.0);
            }
            unsafe { SetCapture(hwnd); }
            self.draw_settings();
            self.ensure_anim_timer();
            return;
        }

        // 3b. Draggable Video Color Sliders
        if let Some((param, track)) = self
            .ui
            .settings
            .color_tracks
            .iter()
            .find(|(_, r)| r.contains(dx, dy))
            .copied()
        {
            self.ui.settings.dragging_color = Some((param, track));
            self.update_video_color_from_x(param, track, dx);
            unsafe { SetCapture(hwnd); }
            return;
        }

        // 3c. Draggable EQ Sliders (GEQ vertical faders, Preamp & PEQ horizontal sliders)
        if let Some((kind, rect)) = self
            .ui
            .settings
            .eq_sliders
            .iter()
            .find(|(_, r)| r.contains(dx, dy))
            .copied()
        {
            self.ui.settings.dragging_eq = Some((kind, rect));
            self.update_eq_slider_from_pt(kind, rect, dx, dy);
            unsafe { SetCapture(hwnd); }
            return;
        }

        if let Some(hit) = self.ui.settings.hit_test(dx, dy) {
            if let HitId::ControlBarPreviewItem(idx) | HitId::ControlBarTrayItem(idx) = hit {
                let from_tray = matches!(hit, HitId::ControlBarTrayItem(_));
                let list = if self.ui.settings.cbar_edit_audio {
                    &self.config.audio_control_bar_items
                } else {
                    &self.config.control_bar_items
                };
                if let Some(slot) = list.get(idx) {
                    self.ui.settings.dragging_cbar = Some(ControlBarDragState {
                        slot_idx: idx,
                        item: slot.item,
                        from_tray,
                        cursor_x: dx,
                        cursor_y: dy,
                        down_x: dx,
                        down_y: dy,
                        moved: false,
                        over_tray: false,
                        drop_zone: slot.zone,
                        drop_insert_in_zone: 0,
                        drop_indicator_x: None,
                    });
                    unsafe { SetCapture(hwnd); }
                    self.draw_settings();
                    self.ensure_anim_timer();
                    return;
                }
            }
            self.handle_settings_click(hit, dy, false);
        } else {
            self.ui.settings.capturing_action = None;
            self.ui.settings.confirm_reset_all = false;
            self.draw_settings();
            // Allow dragging settings window by header or empty chrome
            self.drag_hwnd_origin = Some((hwnd, x, y));
            unsafe { SetCapture(hwnd); }
        }
    }

    fn handle_settings_click(&mut self, hit: HitId, y_dip: f32, right_click: bool) {
        if right_click {
            if let HitId::SettingsKeySlot(action, slot) = hit {
                self.clear_keybind(action, slot);
            }
            return;
        }
        if hit != HitId::SettingsResetAll {
            self.ui.settings.confirm_reset_all = false;
        }

        match hit {
            HitId::SettingsClose => self.close_settings(),
            HitId::SettingsTab(tab) => {
                self.switch_settings_tab(tab, true);
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SettingsScrollTrack => {
                self.ui.settings.dragging_scroll = true;
                self.update_settings_scroll_from_y(y_dip);
                unsafe { SetCapture(self.settings_hwnd); }
            }
            HitId::SetSeekStep(sec) => {
                self.config.seek_step_sec = sec as f64;
                self.ui.anim.seg_pos[0].set_target(match sec { 3 => 0.0, 5 => 1.0, 10 => 2.0, _ => 3.0 });
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetSeekFine(sec) => {
                self.config.seek_fine_sec = sec as f64;
                self.ui.anim.seg_pos[1].set_target(match sec { 1 => 0.0, 2 => 1.0, _ => 2.0 });
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetEdgeSeekSec(sec) => {
                self.config.edge_seek_sec = sec as f64;
                self.ui.anim.seg_pos[15].set_target(match sec { 5 => 0.0, 10 => 1.0, 15 => 2.0, 30 => 3.0, _ => 4.0 });
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetAudioVisStyle(st) => {
                self.config.audio_vis_style = st;
                self.ui.anim.seg_pos[16].set_target(match st {
                    AudioVisStyle::Bars => 0.0,
                    AudioVisStyle::Spectrum => 1.0,
                    AudioVisStyle::Waveform => 2.0,
                    AudioVisStyle::MirrorBars => 3.0,
                    AudioVisStyle::MirrorSpectrum => 4.0,
                });
                self.schedule_config_save();
                self.update_vis_timer();
                if self.in_audio_layout() {
                    self.draw_main_window();
                }
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetUiLanguage(lang) => {
                self.config.ui_language = lang;
                self.ui.anim.seg_pos[17].set_target(match lang {
                    UiLanguage::Japanese => 0.0,
                    UiLanguage::English => 1.0,
                });
                self.ui.settings.status_msg.clear();
                self.ui.settings.key_status_msg.clear();
                self.schedule_config_save();
                if self.in_audio_layout() || !self.is_loaded() {
                    self.draw_main_window();
                } else if self.is_unified_video() {
                    self.draw_video_canvas(false);
                }
                if self.ui.playlist_panel.open {
                    self.draw_playlist_panel();
                }
                if self.ui.info_panel.open {
                    self.ui.info_panel.snapshot = self.build_media_info_snapshot();
                    self.draw_info_panel();
                }
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetSlideshowInterval(sec) => {
                self.config.slideshow_interval_sec = (sec as f64).clamp(1.0, 60.0);
                self.ui.anim.seg_pos[18].set_target(match sec {
                    2 => 0.0,
                    4 => 1.0,
                    6 => 2.0,
                    10 => 3.0,
                    _ => 4.0,
                });
                if self.slideshow_active {
                    self.set_slideshow(true);
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetLoudnessNormMode(mode) => {
                self.config.set_loudness_norm_mode(mode);
                self.ui.anim.seg_pos[32].set_target(match mode {
                    LoudnessNormMode::Off => 0.0,
                    LoudnessNormMode::TrackLufs => 1.0,
                    LoudnessNormMode::Dynamic => 2.0,
                });
                if mode == LoudnessNormMode::TrackLufs {
                    if let Some(cur) = self.playlist.current().cloned() {
                        self.request_silence_analysis_for_current(&cur);
                    }
                } else if let Some(p) = self.player.as_mut() {
                    p.set_track_lufs_gain_db(None, &self.config);
                }
                self.sync_audio_pipeline_live(false, false);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetLoudnessTargetLufs(lufs) => {
                self.config.loudness_target_lufs = lufs.clamp(-30, -6);
                self.ui.anim.seg_pos[33].set_target(match lufs {
                    v if v >= -15 => 0.0,
                    v if v >= -17 => 1.0,
                    v if v >= -20 => 2.0,
                    _ => 3.0,
                });
                if let Some(bounds) = self.active_silence_bounds.filter(|b| b.integrated_lufs.is_some()) {
                    self.apply_track_lufs_from_bounds(bounds);
                } else if self.config.effective_loudness_norm_mode() == LoudnessNormMode::TrackLufs {
                    if let Some(cur) = self.playlist.current().cloned() {
                        self.request_silence_analysis_for_current(&cur);
                    }
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleAudioLimiter => {
                self.config.audio_limiter_enabled = !self.config.audio_limiter_enabled;
                self.ui.anim.set_toggle_target(24, self.config.audio_limiter_enabled);
                if let Some(bounds) = self.active_silence_bounds.filter(|b| b.integrated_lufs.is_some()) {
                    self.apply_track_lufs_from_bounds(bounds);
                } else if self.config.effective_loudness_norm_mode() == LoudnessNormMode::TrackLufs {
                    if let Some(cur) = self.playlist.current().cloned() {
                        self.request_silence_analysis_for_current(&cur);
                    }
                }
                self.sync_audio_pipeline_live(false, false);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetAudioLimiterCeiling(db10) => {
                self.config.audio_limiter_ceiling_db = (db10 as f32 / 10.0).clamp(-12.0, -0.1);
                self.ui.anim.seg_pos[34].set_target(match db10 {
                    v if v >= -7 => 0.0,
                    v if v >= -20 => 1.0,
                    v if v >= -45 => 2.0,
                    _ => 3.0,
                });
                self.sync_audio_pipeline_live(false, false);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleSeparateModeState => {
                self.config.separate_mode_playback_state = !self.config.separate_mode_playback_state;
                self.ui.anim.set_toggle_target(25, self.config.separate_mode_playback_state);
                if self.config.separate_mode_playback_state {
                    let is_aud = self.last_active_media_mode.unwrap_or_else(|| self.in_audio_layout());
                    let prev_slot = if is_aud {
                        self.config.audio_mode_state
                    } else {
                        self.config.video_mode_state
                    };
                    let snap = self.capture_mode_playback_state(prev_slot);
                    if is_aud {
                        self.config.audio_mode_state = Some(snap);
                    } else {
                        self.config.video_mode_state = Some(snap);
                    }
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleAudioMicroFade => {
                self.config.audio_micro_fade = !self.config.audio_micro_fade;
                self.ui.anim.set_toggle_target(26, self.config.audio_micro_fade);
                if !self.config.audio_micro_fade {
                    self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetVolumeCurve(curve) => {
                self.config.volume_curve = curve;
                self.ui.anim.seg_pos[36].set_target(match curve {
                    VolumeCurve::Linear => 0.0,
                    VolumeCurve::Logarithmic => 1.0,
                });
                let max_v = self.config.volume_max;
                if let Some(p) = self.player.as_mut() {
                    p.set_volume_curve(curve, max_v);
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleHoldSpeed => {
                self.config.hold_speed_enabled = !self.config.hold_speed_enabled;
                self.ui.anim.set_toggle_target(27, self.config.hold_speed_enabled);
                if !self.config.hold_speed_enabled {
                    self.release_hold_speed();
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetHoldSpeedRate(rate_x100) => {
                let rate = (rate_x100 as f64 / 100.0).clamp(1.25, 4.0);
                self.config.hold_speed_rate = rate;
                self.ui.anim.seg_pos[35].set_target(match rate_x100 {
                    v if v <= 175 => 0.0,
                    v if v <= 225 => 1.0,
                    v if v <= 275 => 2.0,
                    _ => 3.0,
                });
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleSmoothZoomPan => {
                self.config.smooth_zoom_pan = !self.config.smooth_zoom_pan;
                self.ui.anim.set_toggle_target(28, self.config.smooth_zoom_pan);
                if !self.config.smooth_zoom_pan {
                    if let Some(p) = self.player.as_ref() {
                        self.snap_zoom_pan_anim(p.state.zoom, p.state.pan_x, p.state.pan_y);
                    }
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleHighRefreshAnim => {
                self.config.high_refresh_anim = !self.config.high_refresh_anim;
                self.ui.anim.set_toggle_target(29, self.config.high_refresh_anim);
                self.refresh_hz = monitor_refresh_hz(self.main_hwnd);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetAudioQuality(prof) => {
                self.config.audio_quality = prof;
                self.ui.anim.seg_pos[19].set_target(match prof {
                    AudioQualityProfile::Standard => 0.0,
                    AudioQualityProfile::HighPrecision => 1.0,
                });
                if let Some(p) = self.player.as_mut() {
                    p.reset_audio_fallbacks();
                }
                self.sync_audio_pipeline_live(true, false);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleGaplessAudio => {
                self.config.gapless_audio = !self.config.gapless_audio;
                self.ui.anim.set_toggle_target(19, self.config.gapless_audio);
                self.sync_audio_pipeline_live(false, false);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleSkipSilence => {
                self.config.skip_silence_enabled = !self.config.skip_silence_enabled;
                self.ui.anim.set_toggle_target(21, self.config.skip_silence_enabled);
                if self.config.skip_silence_enabled {
                    if let Some(cur) = self.playlist.current().cloned() {
                        self.request_silence_analysis_for_current(&cur);
                    }
                } else {
                    if let Some(b) = self.active_silence_bounds.as_mut() {
                        b.trim_start = None;
                        b.trim_end = None;
                    }
                    self.silence_head_applied = false;
                    self.silence_tail_suppressed = false;
                    self.silence_tail_triggered = false;
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetSkipSilenceThreshold(db) => {
                self.config.skip_silence_threshold_db = db.clamp(-70, -25);
                self.ui.anim.seg_pos[29].set_target(match db {
                    v if v <= -55 => 0.0,
                    v if v <= -45 => 1.0,
                    _ => 2.0,
                });
                if self.config.skip_silence_enabled {
                    if let Some(cur) = self.playlist.current().cloned() {
                        self.request_silence_analysis_for_current(&cur);
                    }
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetSkipSilenceMinMs(ms) => {
                self.config.skip_silence_min_ms = ms.clamp(100, 2000);
                self.ui.anim.seg_pos[30].set_target(match ms {
                    v if v <= 200 => 0.0,
                    v if v <= 375 => 1.0,
                    _ => 2.0,
                });
                if self.config.skip_silence_enabled {
                    if let Some(cur) = self.playlist.current().cloned() {
                        self.request_silence_analysis_for_current(&cur);
                    }
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SleepTimerStart(mins) => {
                self.start_sleep_timer(mins);
            }
            HitId::SleepTimerAdjustMin(delta) => {
                let next = (self.config.sleep_timer_last_min as i32 + delta).clamp(1, 480) as u32;
                self.config.sleep_timer_last_min = next;
                self.schedule_config_save();
                self.draw_settings();
            }
            HitId::SleepTimerStartCustom => {
                let mins = self.config.sleep_timer_last_min;
                self.start_sleep_timer(mins);
            }
            HitId::SleepTimerCancel => {
                self.cancel_sleep_timer(true);
            }
            HitId::ToggleSleepFinishTrack => {
                self.config.sleep_timer_finish_track = !self.config.sleep_timer_finish_track;
                self.ui.anim.set_toggle_target(22, self.config.sleep_timer_finish_track);
                self.on_sleep_timer_option_changed();
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleSleepFadeOut => {
                self.config.sleep_timer_fade_out = !self.config.sleep_timer_fade_out;
                self.ui.anim.set_toggle_target(23, self.config.sleep_timer_fade_out);
                self.on_sleep_timer_option_changed();
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetSleepFadeSec(sec) => {
                self.config.sleep_timer_fade_sec = sec.clamp(5, 120);
                self.ui.anim.seg_pos[31].set_target(match sec {
                    v if v <= 12 => 0.0,
                    v if v <= 22 => 1.0,
                    v if v <= 45 => 2.0,
                    _ => 3.0,
                });
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetReplayGain(mode) => {
                self.config.replaygain = mode;
                self.ui.anim.seg_pos[20].set_target(match mode {
                    ReplayGainMode::Off => 0.0,
                    ReplayGainMode::Track => 1.0,
                    ReplayGainMode::Album => 2.0,
                });
                self.sync_audio_pipeline_live(false, false);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleAudioExclusive => {
                self.config.audio_exclusive = !self.config.audio_exclusive;
                self.ui.anim.set_toggle_target(20, self.config.audio_exclusive);
                if let Some(p) = self.player.as_mut() {
                    p.reset_audio_fallbacks();
                }
                self.sync_audio_pipeline_live(true, false);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetBitPerfectMode(mode) => {
                self.config.bit_perfect_mode = mode;
                self.ui.anim.seg_pos[22].set_target(match mode {
                    BitPerfectMode::Off => 0.0,
                    BitPerfectMode::DspBypass => 1.0,
                    BitPerfectMode::Strict => 2.0,
                });
                self.ui
                    .anim
                    .set_toggle_target(20, self.config.audio_exclusive || mode.is_active());
                if let Some(p) = self.player.as_mut() {
                    p.reset_audio_fallbacks();
                }
                self.sync_audio_pipeline_live(true, true);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetWasapiBufferMode(mode) => {
                self.config.wasapi_buffer_mode = mode;
                self.ui.anim.seg_pos[23].set_target(match mode {
                    WasapiBufferMode::Default => 0.0,
                    WasapiBufferMode::Min => 1.0,
                    WasapiBufferMode::Safe50ms => 2.0,
                });
                if let Some(p) = self.player.as_mut() {
                    p.reset_audio_fallbacks();
                }
                self.sync_audio_pipeline_live(true, false);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetAudioUpsampleMode(mode) => {
                self.config.audio_upsample_mode = mode;
                self.ui.anim.seg_pos[24].set_target(match mode {
                    AudioUpsampleMode::Off => 0.0,
                    AudioUpsampleMode::IntegerMultiple => 1.0,
                    AudioUpsampleMode::Fixed96k => 2.0,
                    AudioUpsampleMode::Fixed192k => 3.0,
                    AudioUpsampleMode::Fixed384k => 4.0,
                });
                if let Some(p) = self.player.as_mut() {
                    p.reset_audio_fallbacks();
                }
                self.sync_audio_pipeline_live(true, false);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetAudioUpsampleMaxRate(rate) => {
                self.config.audio_upsample_max_rate = rate;
                self.ui.anim.seg_pos[25].set_target(match rate {
                    AudioUpsampleMaxRate::K96 => 0.0,
                    AudioUpsampleMaxRate::K192 => 1.0,
                    AudioUpsampleMaxRate::K384 => 2.0,
                    AudioUpsampleMaxRate::K768 => 3.0,
                });
                if let Some(p) = self.player.as_mut() {
                    p.reset_audio_fallbacks();
                }
                self.sync_audio_pipeline_live(true, false);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetSoxFilterMode(mode) => {
                self.config.sox_filter_mode = mode;
                self.ui.anim.seg_pos[26].set_target(match mode {
                    SoxFilterMode::Standard => 0.0,
                    SoxFilterMode::Chebyshev => 1.0,
                    SoxFilterMode::Ultra33 => 2.0,
                });
                if let Some(p) = self.player.as_mut() {
                    p.reset_audio_fallbacks();
                }
                self.sync_audio_pipeline_live(true, false);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetAudioOutputFormat(fmt) => {
                self.config.audio_output_format = fmt;
                self.ui.anim.seg_pos[27].set_target(match fmt {
                    AudioOutputFormat::Auto => 0.0,
                    AudioOutputFormat::Float32 => 1.0,
                    AudioOutputFormat::Int32 => 2.0,
                });
                if let Some(p) = self.player.as_mut() {
                    p.reset_audio_fallbacks();
                }
                self.sync_audio_pipeline_live(true, false);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetDsdOutputMode(mode) => {
                self.config.dsd_output_mode = mode;
                self.ui.anim.seg_pos[28].set_target(match mode {
                    DsdOutputMode::Pcm => 0.0,
                    DsdOutputMode::Dop => 1.0,
                });
                if let Some(p) = self.player.as_mut() {
                    p.reset_audio_fallbacks();
                }
                self.sync_audio_pipeline_live(true, true);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::AudioDeviceDropdownToggle => {
                let next = !self.ui.settings.audio_device_dropdown_open;
                if next {
                    self.refresh_audio_devices();
                    self.ui.settings.audio_device_dropdown_scroll = 0.0;
                }
                self.ui.settings.audio_device_dropdown_open = next;
                self.draw_settings();
            }
            HitId::AudioDeviceSelect(sel_id) => {
                let chosen = if sel_id == 0 {
                    "auto".to_string()
                } else {
                    self.ui
                        .settings
                        .audio_devices
                        .get(sel_id - 1)
                        .map(|d| d.name.clone())
                        .unwrap_or_else(|| "auto".to_string())
                };
                self.ui.settings.audio_device_dropdown_open = false;
                self.select_audio_device_by_name(chosen, false);
                self.draw_settings();
            }
            HitId::AudioDeviceRefresh => {
                self.refresh_audio_devices();
                self.draw_settings();
            }
            HitId::SetEqPreset(preset) => {
                self.config.eq_custom_enabled = false;
                self.config.eq_preset = preset;
                self.ui.settings.eq_status_msg.clear();
                self.sync_audio_pipeline_live(false, false);
                self.schedule_config_save();
                self.draw_settings();
            }
            HitId::SetEqCustom => {
                self.ui.settings.eq_status_msg.clear();
                self.activate_custom_eq_mode();
                self.draw_settings();
            }
            HitId::EqEditorTab(mode) => {
                self.ui.settings.eq_editor_mode = mode;
                if mode == EqEditorMode::Parametric
                    && self.ui.settings.eq_selected_band >= self.config.custom_eq.bands.len()
                {
                    self.ui.settings.eq_selected_band = 0;
                }
                self.draw_settings();
            }
            HitId::EqProfilePrev | HitId::EqProfileNext => {
                let len = self.config.eq_profiles.len();
                if len > 0 {
                    let next_idx = match self.config.active_eq_profile_idx {
                        Some(cur) => {
                            if matches!(hit, HitId::EqProfileNext) {
                                (cur + 1) % len
                            } else if cur == 0 {
                                len - 1
                            } else {
                                cur - 1
                            }
                        }
                        None => 0,
                    };
                    self.select_eq_profile_index(next_idx, false);
                    self.draw_settings();
                } else {
                    self.ui.settings.eq_status_msg = self
                        .t("保存済みプロファイルがありません（保存または読込を行ってください）", "No saved profiles yet (click Save or Import)")
                        .into();
                    self.draw_settings();
                }
            }
            HitId::EqProfileSave => {
                self.ensure_custom_eq_for_edit();
                let mut prof = self.config.custom_eq.clone();
                if prof.name.trim().is_empty() || prof.name == "Custom" {
                    prof.name = format!("Custom {}", self.config.eq_profiles.len() + 1);
                }
                let saved_name = prof.name.clone();
                let idx = self.config.add_or_replace_eq_profile(prof);
                self.config.custom_eq.name = saved_name.clone();
                self.config.active_eq_profile_idx = Some(idx);
                self.ui.settings.eq_status_msg = format!(
                    "{}: {}",
                    self.t("プロファイルを保存しました", "Saved EQ profile"),
                    saved_name
                );
                self.sync_audio_pipeline_live(false, false);
                self.schedule_config_save();
                self.draw_settings();
            }
            HitId::EqProfileImport => {
                self.request_dialog(PendingDialog::ImportEqProfile);
            }
            HitId::EqProfileExport => {
                self.request_dialog(PendingDialog::ExportEqProfile);
            }
            HitId::EqProfileDelete => {
                if let Some(idx) = self.config.active_eq_profile_idx {
                    if idx < self.config.eq_profiles.len() {
                        let removed = self.config.eq_profiles.remove(idx);
                        self.config.active_eq_profile_idx = None;
                        self.ui.settings.eq_status_msg = format!(
                            "{}: {}",
                            self.t("プロファイルを削除しました", "Deleted EQ profile"),
                            removed.name
                        );
                        self.schedule_config_save();
                        self.draw_settings();
                    }
                }
            }
            HitId::EqProfileReset => {
                self.config.custom_eq.reset_flat();
                self.config.eq_custom_enabled = true;
                self.config.active_eq_profile_idx = None;
                self.ui.settings.eq_selected_band = 0;
                self.ui.settings.eq_status_msg = self.t("カスタム EQ をフラットに戻しました", "Custom EQ reset to flat").into();
                self.sync_audio_pipeline_live(false, false);
                self.schedule_config_save();
                self.draw_settings();
            }
            HitId::EqToggleAutoPreamp => {
                self.ensure_custom_eq_for_edit();
                self.config.custom_eq.auto_preamp = !self.config.custom_eq.auto_preamp;
                self.sync_audio_pipeline_live(false, false);
                self.schedule_config_save();
                self.draw_settings();
            }
            HitId::EqBandSelect(bi) => {
                let len = if self.config.eq_custom_enabled {
                    self.config.custom_eq.bands.len()
                } else {
                    EqProfile::from_preset(self.config.eq_preset).bands.len()
                };
                if bi < len {
                    self.ui.settings.eq_selected_band = bi;
                    self.draw_settings();
                }
            }
            HitId::EqBandAdd => {
                self.ensure_custom_eq_for_edit();
                if self.config.custom_eq.bands.len() < EQ_MAX_BANDS {
                    self.config.custom_eq.bands.push(EqBand::peaking(1000.0, 0.0, 1.41));
                    self.ui.settings.eq_selected_band = self.config.custom_eq.bands.len() - 1;
                    self.sync_audio_pipeline_live(false, false);
                    self.schedule_config_save();
                    self.draw_settings();
                }
            }
            HitId::EqBandRemove => {
                self.ensure_custom_eq_for_edit();
                let len = self.config.custom_eq.bands.len();
                if len > 1 {
                    let idx = self.ui.settings.eq_selected_band.min(len - 1);
                    self.config.custom_eq.bands.remove(idx);
                    self.ui.settings.eq_selected_band = idx.min(self.config.custom_eq.bands.len() - 1);
                    self.sync_audio_pipeline_live(false, false);
                    self.schedule_config_save();
                    self.draw_settings();
                }
            }
            HitId::EqBandToggleEnabled(bi) => {
                self.ensure_custom_eq_for_edit();
                if let Some(b) = self.config.custom_eq.bands.get_mut(bi) {
                    b.enabled = !b.enabled;
                    self.sync_audio_pipeline_live(false, false);
                    self.schedule_config_save();
                    self.draw_settings();
                }
            }
            HitId::EqBandSetType(bi, ft) => {
                self.ensure_custom_eq_for_edit();
                if let Some(b) = self.config.custom_eq.bands.get_mut(bi) {
                    b.filter_type = ft;
                    self.sync_audio_pipeline_live(false, false);
                    self.schedule_config_save();
                    self.draw_settings();
                }
            }
            HitId::EqBandStepFreq(bi, dir) => {
                self.ensure_custom_eq_for_edit();
                if let Some(b) = self.config.custom_eq.bands.get_mut(bi) {
                    let factor = if dir > 0 { 1.06_f32 } else { 1.0 / 1.06_f32 };
                    let next = (b.freq_hz * factor).clamp(20.0, 20_000.0);
                    b.freq_hz = if next < 100.0 { next.round() } else { (next / 5.0).round() * 5.0 };
                    self.sync_audio_pipeline_live(false, false);
                    self.schedule_config_save();
                    self.draw_settings();
                }
            }
            HitId::EqBandStepGain(bi, dir) => {
                self.ensure_custom_eq_for_edit();
                if let Some(b) = self.config.custom_eq.bands.get_mut(bi) {
                    let next = (b.gain_db + dir as f32 * 0.5).clamp(-18.0, 18.0);
                    b.gain_db = (next * 2.0).round() * 0.5;
                    self.sync_audio_pipeline_live(false, false);
                    self.schedule_config_save();
                    self.draw_settings();
                }
            }
            HitId::EqBandStepQ(bi, dir) => {
                self.ensure_custom_eq_for_edit();
                if let Some(b) = self.config.custom_eq.bands.get_mut(bi) {
                    let factor = if dir > 0 { 1.12_f32 } else { 1.0 / 1.12_f32 };
                    b.q = ((b.q * factor).clamp(0.10, 18.0) * 100.0).round() / 100.0;
                    self.sync_audio_pipeline_live(false, false);
                    self.schedule_config_save();
                    self.draw_settings();
                }
            }
            HitId::VideoColorStep(param, delta) => {
                let cur = self.config.video_color_value(param);
                let next = self.config.set_video_color_value(param, cur + delta);
                if let Some(p) = self.player.as_ref() {
                    p.set_video_color(param, next);
                }
                self.schedule_config_save();
                self.draw_settings();
            }
            HitId::VideoColorReset => {
                self.config.reset_video_color();
                if let Some(p) = self.player.as_ref() {
                    p.apply_video_color_all(&self.config);
                }
                self.schedule_config_save();
                self.draw_settings();
            }
            HitId::SetWindowCornerStyle(style) => {
                self.config.window_corner_style = style;
                self.ui.anim.seg_pos[21].set_target(match style {
                    WindowCornerStyle::Standard => 0.0,
                    WindowCornerStyle::MatchUi => 1.0,
                    WindowCornerStyle::Square => 2.0,
                });
                self.apply_glass_style_all();
                self.schedule_config_save();
                if self.in_audio_layout() || !self.is_loaded() {
                    self.draw_main_window();
                } else if self.is_unified_video() {
                    self.draw_video_canvas(false);
                }
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleProcessLoopback => {
                self.config.process_loopback = !self.config.process_loopback;
                self.ui.anim.set_toggle_target(15, self.config.process_loopback);
                self.visualizer.set_process_loopback(self.config.process_loopback);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleSmtc => {
                self.config.smtc_enabled = !self.config.smtc_enabled;
                self.ui.anim.set_toggle_target(16, self.config.smtc_enabled);
                if let Some(smtc) = self.smtc.as_mut() {
                    smtc.set_enabled(self.config.smtc_enabled);
                }
                if self.config.smtc_enabled {
                    self.sync_smtc();
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleSingleInstance => {
                self.config.single_instance = !self.config.single_instance;
                self.ui.anim.set_toggle_target(17, self.config.single_instance);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleAutoCheckUpdates => {
                self.config.auto_check_updates = !self.config.auto_check_updates;
                self.ui.anim.set_toggle_target(18, self.config.auto_check_updates);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SettingsCheckUpdates => {
                self.ui.update_banner_dismissed = false;
                self.updater.check_now(true, self.portable_mode, exe_dir());
            }
            HitId::SettingsApplyUpdate => self.apply_available_update(),
            HitId::SettingsSkipUpdate => self.skip_available_update(),
            HitId::SettingsOpenReleaseNotes => {
                if let UpdateStatus::Available { info, .. } = &self.ui.update_status {
                    let _ = file_assoc::open_github_release_url(&info.release_url);
                }
            }
            HitId::SettingsExportConfig => self.request_dialog(PendingDialog::ExportConfig),
            HitId::SettingsImportConfig => self.request_dialog(PendingDialog::ImportConfig),
            HitId::ToggleDynamicTransparency => {
                self.config.dynamic_transparency = !self.config.dynamic_transparency;
                self.ui.anim.set_toggle_target(12, self.config.dynamic_transparency);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleWavySeekbar => {
                self.config.wavy_seekbar = !self.config.wavy_seekbar;
                self.ui.anim.set_toggle_target(13, self.config.wavy_seekbar);
                self.schedule_config_save();
                if self.in_audio_layout() {
                    self.draw_main_window();
                } else if self.is_unified_video() && self.is_loaded() {
                    self.draw_video_canvas(false);
                }
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetAccentColor(ac) => {
                if ac == AccentColor::Custom {
                    if self.config.accent_color == AccentColor::Custom {
                        self.ui.settings.accent_picker_open = !self.ui.settings.accent_picker_open;
                    } else {
                        self.config.accent_color = AccentColor::Custom;
                        self.ui.settings.accent_picker_open = true;
                        let (cr, cg, cb) = (
                            self.config.custom_accent_rgb[0] as f32 / 255.0,
                            self.config.custom_accent_rgb[1] as f32 / 255.0,
                            self.config.custom_accent_rgb[2] as f32 / 255.0,
                        );
                        let (ch, cs, _) = rgb_to_hsv(cr, cg, cb);
                        if cs > 0.01 {
                            self.ui.settings.accent_hue = ch;
                        }
                    }
                } else {
                    self.config.accent_color = ac;
                    self.ui.settings.accent_picker_open = false;
                }
                self.sync_accent_color();
                self.schedule_config_save();
                self.redraw_control_bar_surfaces();
                if self.ui.playlist_panel.open {
                    self.draw_playlist_panel();
                }
                if self.ui.info_panel.open {
                    self.draw_info_panel();
                }
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::AccentPickerSv | HitId::AccentPickerHue => {}
            HitId::ControlBarEditMode(is_audio) => {
                self.ui.settings.cbar_edit_audio = is_audio;
                self.ui.settings.dragging_cbar = None;
                self.draw_settings();
            }
            HitId::ControlBarReset => {
                if self.ui.settings.cbar_edit_audio {
                    self.config.audio_control_bar_items = ControlBarSlot::default_audio_list();
                } else {
                    self.config.control_bar_items = ControlBarSlot::default_video_list();
                }
                self.schedule_config_save();
                self.redraw_control_bar_surfaces();
                self.draw_settings();
            }
            HitId::SetVolumeStep(step) => {
                self.config.volume_step = step as f64;
                self.ui.anim.seg_pos[2].set_target(match step { 2 => 0.0, 5 => 1.0, _ => 2.0 });
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetVolMax(max_v) => {
                self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
                self.config.volume_max = max_v as f64;
                self.ui.anim.seg_pos[3].set_target(match max_v { 100 => 0.0, 150 => 1.0, _ => 2.0 });
                if let Some(p) = self.player.as_mut() {
                    p.set_volume_max(max_v as f64);
                    if p.state.volume > max_v as f64 {
                        p.set_volume_preserve_mute(max_v as f64, max_v as f64);
                        self.config.volume = max_v as f64;
                        self.ui.anim.vol_display.set_target(max_v as f32);
                    }
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetSpeedStep(step_pct) => {
                self.config.speed_step = (step_pct as f64 / 100.0).clamp(0.05, 0.50);
                self.ui.anim.seg_pos[12].set_target(match step_pct { 5 => 0.0, 10 => 1.0, _ => 2.0 });
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetSubScale(scale_pct) => {
                let sc = (scale_pct as f64 / 100.0).clamp(0.50, 2.00);
                self.config.sub_scale = sc;
                self.ui.anim.seg_pos[13].set_target(match scale_pct { 80 => 0.0, 100 => 1.0, 125 => 2.0, _ => 3.0 });
                if let Some(p) = self.player.as_ref() {
                    p.set_sub_scale(sc);
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetEndAction(act) => {
                self.config.end_action = act;
                self.config.loop_mode = match act {
                    EndAction::LoopAll => LoopMode::All,
                    EndAction::LoopOne => LoopMode::One,
                    _ => LoopMode::Off,
                };
                self.ui.anim.seg_pos[4].set_target(match act {
                    EndAction::Stop => 0.0,
                    EndAction::NextFile => 1.0,
                    EndAction::LoopAll => 2.0,
                    EndAction::LoopOne => 3.0,
                });
                let want_loop = act == EndAction::LoopOne;
                self.config.loop_file = want_loop;
                let waiting_sleep = self
                    .sleep_timer
                    .as_ref()
                    .map(|s| s.waiting_track_end)
                    .unwrap_or(false);
                if waiting_sleep && want_loop {
                    if let Some(st) = self.sleep_timer.as_mut() {
                        st.loop_one_overridden = true;
                    }
                    if let Some(p) = self.player.as_mut() {
                        p.set_loop(false);
                    }
                } else {
                    if waiting_sleep {
                        if let Some(st) = self.sleep_timer.as_mut() {
                            st.loop_one_overridden = false;
                        }
                    }
                    if let Some(p) = self.player.as_mut() {
                        p.set_loop(want_loop);
                    }
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleEdgeDblClickSeek => {
                self.config.edge_dblclick_seek = !self.config.edge_dblclick_seek;
                self.ui.anim.set_toggle_target(11, self.config.edge_dblclick_seek);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetControlBarPos(pos) => {
                self.config.control_bar_pos = pos;
                self.ui.anim.seg_pos[14].set_target(match pos {
                    ControlBarPosition::Bottom => 0.0,
                    ControlBarPosition::Top => 1.0,
                    ControlBarPosition::Left => 2.0,
                    ControlBarPosition::Right => 3.0,
                });
                self.ui.anim.thumb_x_seeded = false;
                self.schedule_config_save();
                if self.is_unified_video() && self.is_loaded() && !self.in_audio_layout() {
                    self.draw_video_canvas(false);
                }
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetStartupSize(m) => {
                self.config.startup_size = m;
                self.ui.anim.seg_pos[5].set_target(match m { StartupSizeMode::RememberLast => 0.0, StartupSizeMode::FitVideo => 1.0 });
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetQualityProfile(prof) => {
                self.config.quality_profile = prof;
                self.ui.anim.seg_pos[6].set_target(match prof { QualityProfile::Lightweight => 0.0, QualityProfile::Balanced => 1.0, QualityProfile::HighSharp => 2.0 });
                if let Some(p) = self.player.as_ref() {
                    p.apply_quality_profile(prof);
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleHwdec => {
                self.config.hwdec_enabled = !self.config.hwdec_enabled;
                self.ui.anim.set_toggle_target(5, self.config.hwdec_enabled);
                if let Some(p) = self.player.as_mut() {
                    p.set_hwdec(self.config.hwdec_enabled);
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::TogglePitchCorrection => {
                self.config.audio_pitch_correction = !self.config.audio_pitch_correction;
                self.ui.anim.set_toggle_target(6, self.config.audio_pitch_correction);
                if let Some(p) = self.player.as_ref() {
                    p.set_audio_pitch_correction(self.config.audio_pitch_correction);
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleHrSeek => {
                self.config.hr_seek = !self.config.hr_seek;
                self.ui.anim.set_toggle_target(7, self.config.hr_seek);
                if let Some(p) = self.player.as_ref() {
                    p.set_hr_seek(self.config.hr_seek);
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleSubAutoLoad => {
                self.config.sub_auto_load = !self.config.sub_auto_load;
                self.ui.anim.set_toggle_target(8, self.config.sub_auto_load);
                if let Some(p) = self.player.as_ref() {
                    p.set_sub_auto_load(self.config.sub_auto_load);
                }
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetOverlayHide(ms) => {
                self.config.overlay_hide_ms = ms;
                self.ui.anim.seg_pos[9].set_target(match ms { 500 => 0.0, 900 => 1.0, 1500 => 2.0, 2500 => 3.0, _ => 4.0 });
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SetUiTheme(theme) => {
                self.config.ui_theme = theme;
                self.canvas_bg_key = None;
                self.ui.anim.seg_pos[7].set_target(match theme {
                    UiTheme::LiquidGlass => 0.0,
                    UiTheme::DarkSmoke => 1.0,
                    UiTheme::Solid => 2.0,
                });
                self.apply_glass_style_all();
                self.refresh_backdrop_if_needed(true);
                self.schedule_config_save();
                if self.in_audio_layout() || !self.is_loaded() {
                    self.draw_main_window();
                } else if self.is_unified_video() {
                    self.draw_video_canvas(false);
                }
                self.draw_settings();
                self.redraw_toast_if_visible();
                self.ensure_anim_timer();
            }
            HitId::SetGlassStyle(st) => {
                self.config.glass_style = st;
                self.ui.anim.seg_pos[8].set_target(match st {
                    GlassStyle::UltraClear => 0.0,
                    GlassStyle::Clear => 1.0,
                    GlassStyle::Standard => 2.0,
                    GlassStyle::Subtle => 3.0,
                });
                self.apply_glass_style_all();
                self.schedule_config_save();
                if self.in_audio_layout() || !self.is_loaded() {
                    self.draw_main_window();
                } else if self.is_unified_video() {
                    self.draw_video_canvas(false);
                }
                self.draw_settings();
                self.redraw_toast_if_visible();
                self.ensure_anim_timer();
            }
            HitId::SetEmptyBg(bg) => {
                self.config.empty_bg = bg;
                self.canvas_bg_key = None;
                self.ui.anim.seg_pos[11].set_target(match bg { EmptyBgStyle::AnimatedGradient => 0.0, EmptyBgStyle::SolidDark => 1.0 });
                self.schedule_config_save();
                if !self.is_loaded() {
                    self.draw_main_window();
                }
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleThumbPreview => {
                self.config.thumbnail_preview = !self.config.thumbnail_preview;
                self.ui.anim.set_toggle_target(0, self.config.thumbnail_preview);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleAudioVis => {
                self.config.audio_visualizer = !self.config.audio_visualizer;
                self.ui.anim.set_toggle_target(1, self.config.audio_visualizer);
                self.schedule_config_save();
                self.update_vis_timer();
                if self.in_audio_layout() {
                    self.draw_main_window();
                }
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleOsdToast => {
                self.config.osd_toast = !self.config.osd_toast;
                self.ui.anim.set_toggle_target(2, self.config.osd_toast);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleShowTitlePill => {
                self.config.show_title_pill = !self.config.show_title_pill;
                self.ui.anim.set_toggle_target(3, self.config.show_title_pill);
                self.schedule_config_save();
                if self.is_unified_video() && self.is_loaded() && !self.in_audio_layout() {
                    self.draw_video_canvas(false);
                }
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleAlwaysOnTop => {
                let next = !self.config.always_on_top;
                self.ui.anim.set_toggle_target(4, next);
                self.set_always_on_top(next);
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::ToggleRememberVolume => {
                self.config.remember_volume = !self.config.remember_volume;
                self.ui.anim.set_toggle_target(9, self.config.remember_volume);
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::TogglePreventSleep => {
                self.config.prevent_sleep = !self.config.prevent_sleep;
                self.ui.anim.set_toggle_target(10, self.config.prevent_sleep);
                self.update_sleep_inhibition();
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SettingsMouseLeft => {
                self.config.mouse.left_click = self.config.mouse.left_click.next();
                self.schedule_config_save();
                self.draw_settings();
            }
            HitId::SettingsMouseDouble => {
                self.config.mouse.double_click = self.config.mouse.double_click.next();
                self.schedule_config_save();
                self.draw_settings();
            }
            HitId::SettingsMouseMiddle => {
                self.config.mouse.middle_click = self.config.mouse.middle_click.next();
                self.schedule_config_save();
                self.draw_settings();
            }
            HitId::SettingsMouseWheel => {
                self.config.mouse.wheel = self.config.mouse.wheel.next();
                self.schedule_config_save();
                self.draw_settings();
            }
            HitId::SettingsMouseImageWheel => {
                self.config.mouse.image_wheel = self.config.mouse.image_wheel.next();
                self.schedule_config_save();
                self.draw_settings();
            }
            HitId::SettingsKeySlot(action, slot) => {
                if self.ui.settings.capturing_action == Some((action, slot)) {
                    self.ui.settings.capturing_action = None;
                } else {
                    self.ui.settings.capturing_action = Some((action, slot));
                    self.ui.settings.selected_key_action = Some((action, slot));
                    self.ui.settings.key_status_msg.clear();
                }
                self.draw_settings();
            }
            HitId::SettingsKeyReset(action) => {
                let lang = self.config.ui_language;
                let def0 = action.default_key().to_string();
                let def1 = action.default_alt_key().to_string();
                let mut cleared = Vec::new();
                for ch in [KeyChord::parse(&def0), KeyChord::parse(&def1)].into_iter().flatten() {
                    for (&act, spec) in self.config.keys.iter_mut() {
                        if act != action && KeyChord::parse(spec) == Some(ch) {
                            spec.clear();
                            if !cleared.contains(&act.label(lang)) {
                                cleared.push(act.label(lang));
                            }
                        }
                    }
                    for (&act, spec) in self.config.keys_alt.iter_mut() {
                        if act != action && KeyChord::parse(spec) == Some(ch) {
                            spec.clear();
                            if !cleared.contains(&act.label(lang)) {
                                cleared.push(act.label(lang));
                            }
                        }
                    }
                }
                self.config.set_key_for(action, 0, def0.clone());
                self.config.set_key_for(action, 1, def1.clone());
                self.ui.settings.capturing_action = None;
                self.ui.settings.selected_key_action = Some((action, 0));
                let disp = match (def0.is_empty(), def1.is_empty()) {
                    (false, false) => format!("{} / {}", def0, def1),
                    (false, true) => def0,
                    (true, false) => def1,
                    (true, true) => tr(lang, "未設定", "Unbound").to_string(),
                };
                self.ui.settings.key_status_msg = if is_en(lang) {
                    if cleared.is_empty() {
                        format!("Reset \"{}\" to \"{}\"", action.label(lang), disp)
                    } else {
                        format!("Reset \"{}\" to \"{}\"; unbound {}", action.label(lang), disp, cleared.join(", "))
                    }
                } else if cleared.is_empty() {
                    format!("「{}」を「{}」に戻しました", action.label(lang), disp)
                } else {
                    format!("「{}」を「{}」に戻し、{}を解除しました", action.label(lang), disp, cleared.join("・"))
                };
                self.schedule_config_save();
                self.draw_settings();
            }
            HitId::SettingsResetKeys => {
                self.config.reset_keybinds();
                self.ui.settings.capturing_action = None;
                self.ui.settings.selected_key_action = None;
                self.ui.settings.key_status_msg = self
                    .t("キーとマウス操作をデフォルトに戻しました", "Reset keyboard and mouse bindings to defaults")
                    .into();
                self.schedule_config_save();
                self.draw_settings();
            }
            HitId::SettingsAssocRegister => match file_assoc::register_current_user() {
                Ok(()) => {
                    self.ui.settings.is_registered = true;
                    self.ui.settings.status_msg = self
                        .t("登録が完了しました。Windows の既定のアプリから選択できます。", "Registered. You can now choose SimplePlayer in Windows Default Apps.")
                        .into();
                    self.draw_settings();
                }
                Err(e) => {
                    self.ui.settings.status_msg = format!("{}: {}", self.t("登録エラー", "Registration error"), e);
                    self.draw_settings();
                }
            },
            HitId::SettingsAssocOpenWin => file_assoc::open_windows_default_apps_settings(),
            HitId::SettingsAssocUnregister => match file_assoc::unregister_current_user() {
                Ok(()) => {
                    self.ui.settings.is_registered = false;
                    self.ui.settings.status_msg = self
                        .t("関連付けの登録を解除しました。", "File association registration removed.")
                        .into();
                    self.draw_settings();
                }
                Err(e) => {
                    self.ui.settings.status_msg = format!("{}: {}", self.t("解除エラー", "Unregister error"), e);
                    self.draw_settings();
                }
            },
            HitId::SetScreenshotFormat(fmt) => {
                self.config.screenshot_format = fmt;
                self.ui.anim.seg_pos[10].set_target(match fmt { ScreenshotFormat::Png => 0.0, ScreenshotFormat::Jpg => 1.0, ScreenshotFormat::Webp => 2.0 });
                self.schedule_config_save();
                self.draw_settings();
                self.ensure_anim_timer();
            }
            HitId::SettingsPickScreenshotDir => self.request_dialog(PendingDialog::PickScreenshotDir),
            HitId::SettingsOpenScreenshotDir => {
                let dir = self.config.resolved_screenshot_dir();
                let _ = std::fs::create_dir_all(&dir);
                if !file_assoc::open_directory_in_shell(&dir) {
                    self.ui.settings.status_msg = self.t("保存先フォルダを開けませんでした", "Could not open screenshot folder").into();
                    self.draw_settings();
                }
            }
            HitId::SettingsOpenConfigFile => {
                self.sync_active_playback_state_to_config();
                self.save_config_now();
                if !file_assoc::open_config_file_in_shell(&self.config_path) {
                    self.ui.settings.status_msg = self.t("設定ファイルを開けませんでした", "Could not open config file").into();
                    self.draw_settings();
                }
            }
            HitId::SettingsResetAll => {
                if !self.ui.settings.confirm_reset_all {
                    self.ui.settings.confirm_reset_all = true;
                    self.draw_settings();
                    return;
                }
                self.ui.settings.confirm_reset_all = false;
                self.config.reset_all();
                self.ui.settings.status_msg = self.t("すべての設定を初期値に戻しました。", "All settings have been reset to defaults.").into();
                self.save_config_now();
                self.apply_full_config_live();
            }
            _ => {}
        }
    }

    fn update_settings_scroll_from_y(&mut self, y_dip: f32) {
        let tr = self.ui.settings.scroll_track;
        if tr.h <= 1.0 || self.ui.settings.max_scroll_y <= 0.0 {
            return;
        }
        let frac = ((y_dip - tr.y) / tr.h).clamp(0.0, 1.0);
        let sy = frac * self.ui.settings.max_scroll_y;
        self.ui.settings.scroll_y = sy;
        self.ui.settings.scroll_target = sy;
        self.ui.anim.settings_scroll_y.snap(sy);
        self.draw_settings();
    }

    fn compute_cbar_drop_target(
        &self,
        dx: f32,
        dy: f32,
        drag_slot: usize,
    ) -> (bool, ControlBarZone, usize, Option<f32>) {
        let preview = self.ui.settings.cbar_preview_rect;
        if dy > preview.bottom() + 18.0 {
            return (true, ControlBarZone::Right, 0, None);
        }
        let mut by_zone: [Vec<RectF>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for &(si, _it, z, r) in &self.ui.settings.cbar_preview_items {
            if si == drag_slot {
                continue;
            }
            let zi = match z {
                ControlBarZone::Left => 0,
                ControlBarZone::Center => 1,
                ControlBarZone::Right => 2,
            };
            by_zone[zi].push(r);
        }
        for v in &mut by_zone {
            v.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
        }

        // Choose zone from actual item bounds, falling back to clean 28% / 72% thirds for empty zones
        let z1 = preview.x + preview.w * 0.28;
        let z2 = preview.x + preview.w * 0.72;
        let left_max = by_zone[0].last().map(|r| r.right() + 14.0).unwrap_or(z1);
        let right_min = by_zone[2].first().map(|r| r.x - 14.0).unwrap_or(z2);
        let (zone, zi) = if dx < left_max {
            (ControlBarZone::Left, 0)
        } else if dx > right_min {
            (ControlBarZone::Right, 2)
        } else {
            (ControlBarZone::Center, 1)
        };

        let items = &by_zone[zi];
        let mut insert_idx = 0usize;
        for r in items {
            if dx > r.x + r.w * 0.5 {
                insert_idx += 1;
            }
        }
        let indicator_x = if items.is_empty() {
            match zone {
                ControlBarZone::Left => preview.x + 24.0,
                ControlBarZone::Center => preview.x + preview.w * 0.5,
                ControlBarZone::Right => preview.right() - 24.0,
            }
        } else if insert_idx == 0 {
            (items[0].x - 2.0).max(preview.x + 8.0)
        } else if insert_idx >= items.len() {
            (items[items.len() - 1].right() + 2.0).min(preview.right() - 8.0)
        } else {
            (items[insert_idx - 1].right() + items[insert_idx].x) * 0.5
        };
        (false, zone, insert_idx, Some(indicator_x))
    }

    fn apply_cbar_drop(
        &mut self,
        slot_idx: usize,
        over_tray: bool,
        zone: ControlBarZone,
        insert_in_zone: usize,
    ) {
        let list = if self.ui.settings.cbar_edit_audio {
            &mut self.config.audio_control_bar_items
        } else {
            &mut self.config.control_bar_items
        };
        if slot_idx >= list.len() {
            return;
        }
        if over_tray {
            list[slot_idx].visible = false;
        } else {
            let mut moved = list.remove(slot_idx);
            moved.visible = true;
            moved.zone = zone;
            let mut seen = 0usize;
            let mut last_zone_pos = None;
            let mut ins_pos = None;
            for (i, s) in list.iter().enumerate() {
                if s.visible && s.zone == zone {
                    if seen == insert_in_zone {
                        ins_pos = Some(i);
                        break;
                    }
                    seen += 1;
                    last_zone_pos = Some(i + 1);
                }
            }
            let final_idx = ins_pos
                .or(last_zone_pos)
                .unwrap_or_else(|| match zone {
                    ControlBarZone::Left => 0,
                    ControlBarZone::Center => list
                        .iter()
                        .position(|s| s.visible && s.zone == ControlBarZone::Right)
                        .unwrap_or(list.len()),
                    ControlBarZone::Right => list.len(),
                })
                .min(list.len());
            list.insert(final_idx, moved);
        }
        self.schedule_config_save();
        self.redraw_control_bar_surfaces();
        self.draw_settings();
    }

    fn handle_bar_click(&mut self, hit: HitId, x_dip: f32, y_dip: f32, capture_hwnd: HWND) {
        match hit {
            HitId::BtnPip => self.toggle_pip_mode(),
            HitId::BtnPin => self.execute_action(Action::AlwaysOnTop),
            HitId::BtnSettings => self.toggle_settings(),
            HitId::BtnMediaInfo => self.toggle_media_info(),
            HitId::BtnPlaylist => self.toggle_playlist_panel(),
            HitId::BtnMinimize => unsafe { let _ = ShowWindow(self.main_hwnd, SW_MINIMIZE); },
            HitId::BtnMaximize => self.toggle_maximize(),
            HitId::BtnClose => self.execute_action(Action::Quit),
            HitId::BtnPrev => self.execute_action(Action::PrevFile),
            HitId::BtnSeekBack => self.execute_action(Action::LongSeekBack),
            HitId::BtnPlayPause => self.execute_action(Action::PlayPause),
            HitId::BtnSeekForward => self.execute_action(Action::LongSeekForward),
            HitId::BtnNext => self.execute_action(Action::NextFile),
            HitId::BtnShuffle => self.execute_action(Action::ToggleShuffle),
            HitId::BtnLoop => self.execute_action(Action::ToggleLoop),
            HitId::AudioVisArea => {
                let next = self.config.audio_vis_style.next();
                self.config.audio_vis_style = next;
                self.schedule_config_save();
                self.update_vis_timer();
                let lang = self.config.ui_language;
                self.show_toast(format!("{}: {}", tr(lang, "波形表示", "Visualizer"), next.label(lang)));
                if self.in_audio_layout() {
                    self.draw_main_window();
                }
            }
            HitId::BtnSpeed => {
                if self.is_audio_speed_locked() {
                    self.show_toast(self.t(
                        "厳密ビットパーフェクト／DoP 中は再生速度 1.00x 固定です",
                        "Speed is locked at 1.00x in Strict Bit-Perfect / DoP mode",
                    ));
                    return;
                }
                self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
                self.release_hold_speed();
                let presets = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
                let cur = self.playback().speed;
                let next = presets.iter().copied().find(|&p| p > cur + 0.05).unwrap_or(presets[0]);
                if let Some(p) = self.player.as_mut() {
                    p.set_speed(next);
                }
                self.on_playback_speed_changed(next);
                self.show_toast(format!("{}: {:.2}x", self.t("再生速度", "Speed"), next));
                self.sync_floating_geometry_and_draw();
            }
            HitId::BtnMute => self.execute_action(Action::Mute),
            HitId::BtnFullscreen => self.execute_action(Action::Fullscreen),
            HitId::BtnZoomOut => self.execute_action(Action::ZoomOut),
            HitId::BtnZoomReset => self.execute_action(Action::FitWindow),
            HitId::BtnZoomIn => self.execute_action(Action::ZoomIn),
            HitId::BtnOriginalSize => self.execute_action(Action::OriginalSize),
            HitId::BtnRotateCw => self.execute_action(Action::RotateCw),
            HitId::BtnFlipH => self.execute_action(Action::FlipHorizontal),
            HitId::BtnCopyImage => self.execute_action(Action::CopyImage),
            HitId::BtnSlideshow => self.execute_action(Action::ToggleSlideshow),
            HitId::BtnOpenFile => self.execute_action(Action::OpenFile),
            HitId::SeekBar => {
                self.ui.dragging_seek = true;
                self.ui.fine_scrub_scale = 1.0;
                self.seek_to_point_initial(x_dip, y_dip);
                unsafe { SetCapture(capture_hwnd); }
            }
            HitId::VolumeBar => {
                if self.is_audio_volume_locked() {
                    self.show_toast(self.t(
                        "厳密ビットパーフェクト／DoP 中は音量 100% 固定です（DAC側で調整してください）",
                        "Volume is locked at 100% in Strict Bit-Perfect / DoP mode",
                    ));
                    return;
                }
                self.ui.dragging_volume = true;
                self.volume_to_point(x_dip, y_dip);
                unsafe { SetCapture(capture_hwnd); }
            }
            _ => {}
        }
    }

    fn seek_to_point_initial(&mut self, x_dip: f32, y_dip: f32) {
        let r = self.ui.seek_bar_rect;
        let dur = self.player.as_ref().map(|p| p.state.duration).unwrap_or(0.0);
        if dur <= 0.01 {
            return;
        }
        let is_vert = r.h > r.w;
        let (frac, axis) = if is_vert {
            if r.h <= 1.0 { return; }
            (((y_dip - r.y) / r.h).clamp(0.0, 1.0) as f64, y_dip)
        } else {
            if r.w <= 1.0 { return; }
            (((x_dip - r.x) / r.w).clamp(0.0, 1.0) as f64, x_dip)
        };
        let target = frac * dur;
        self.scrub_anchor_axis = axis;
        self.scrub_anchor_pos = target;
        self.ui.fine_scrub_scale = 1.0;
        self.mark_manual_seek(Some(target));
        if let Some(p) = self.player.as_mut() {
            p.state.time_pos = target;
            p.seek_absolute(target);
        }
        if self.in_audio_layout() {
            self.draw_main_window();
        } else {
            self.draw_bottom_bar();
        }
    }

    fn seek_to_point(&mut self, x_dip: f32, y_dip: f32) {
        let r = self.ui.seek_bar_rect;
        let dur = self.player.as_ref().map(|p| p.state.duration).unwrap_or(0.0);
        if dur <= 0.01 {
            return;
        }
        let is_vert = r.h > r.w;
        let (axis_cur, perp_dist, bar_len) = if is_vert {
            if r.h <= 1.0 { return; }
            let cx = r.x + r.w * 0.5;
            (y_dip, (x_dip - cx).abs(), r.h)
        } else {
            if r.w <= 1.0 { return; }
            let cy = r.y + r.h * 0.5;
            (x_dip, (y_dip - cy).abs(), r.w)
        };
        let prev_scale = self.ui.fine_scrub_scale;
        let (target, new_scale, new_anchor_axis, new_anchor_pos) = compute_fine_scrub(
            axis_cur,
            perp_dist,
            bar_len,
            dur,
            prev_scale,
            self.scrub_anchor_axis,
            self.scrub_anchor_pos,
        );
        self.ui.fine_scrub_scale = new_scale;
        self.scrub_anchor_axis = new_anchor_axis;
        self.scrub_anchor_pos = new_anchor_pos;
        if !self.is_unified_video()
            && !self.in_audio_layout()
            && !self.config.thumbnail_preview
            && (new_scale - prev_scale).abs() > 0.01
        {
            let lbl = if new_scale <= 0.30 {
                "1/4x"
            } else if new_scale < 0.99 {
                "1/2x"
            } else {
                "1x"
            };
            self.show_toast(format!("{}: {}", self.t("シーク精度", "Scrub Precision"), lbl));
        }
        self.mark_manual_seek(Some(target));
        if let Some(p) = self.player.as_mut() {
            p.state.time_pos = target;
            p.seek_absolute(target);
        }
        if self.in_audio_layout() {
            self.draw_main_window();
        } else {
            self.draw_bottom_bar();
        }
    }

    fn volume_to_point(&mut self, x_dip: f32, y_dip: f32) {
        if self.is_audio_volume_locked() {
            return;
        }
        self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
        let r = self.ui.volume_bar_rect;
        let frac = if r.h > r.w {
            if r.h <= 1.0 { return; }
            (1.0 - (y_dip - r.y) / r.h).clamp(0.0, 1.0) as f64
        } else {
            if r.w <= 1.0 { return; }
            ((x_dip - r.x) / r.w).clamp(0.0, 1.0) as f64
        };
        let max_v = self.config.volume_max;
        let vol = (frac * max_v).round();
        if let Some(p) = self.player.as_mut() {
            p.set_volume(vol, max_v);
            self.config.volume = p.state.volume;
            self.config.muted = p.state.muted;
        }
        self.ui.anim.vol_display.snap(vol as f32);
        self.schedule_config_save();
        self.update_vis_timer();
        self.show_toast(format!("{}: {}%", self.t("音量", "Volume"), vol as i32));
        if self.in_audio_layout() {
            self.draw_main_window();
        } else {
            self.draw_bottom_bar();
        }
    }

    fn update_seek_hover(&mut self, x_dip: f32, y_dip: f32, draw_now: bool) {
        let r = self.ui.seek_bar_rect;
        let is_vert = r.h > r.w;
        let (dur, is_video_active, ew, eh) = self
            .player
            .as_ref()
            .map(|p| {
                let (w, h) = p.state.effective_video_size();
                (
                    p.state.duration,
                    p.state.media_kind == MediaKind::Video && !p.state.is_still_image,
                    w,
                    h,
                )
            })
            .unwrap_or((0.0, false, 0, 0));
        if (is_vert && r.h <= 1.0) || (!is_vert && r.w <= 1.0) || dur <= 0.5 {
            self.ui.seek_hover.active = false;
            self.ui.anim.thumb_alpha.set_target(0.0);
            self.ensure_anim_timer();
            return;
        }
        let (frac, sec) = if self.ui.dragging_seek {
            let cur_pos = self.player.as_ref().map(|p| p.state.time_pos).unwrap_or(0.0).clamp(0.0, dur);
            ((cur_pos / dur).clamp(0.0, 1.0) as f32, cur_pos)
        } else {
            let f = if is_vert {
                ((y_dip - r.y) / r.h).clamp(0.0, 1.0)
            } else {
                ((x_dip - r.x) / r.w).clamp(0.0, 1.0)
            };
            (f, f as f64 * dur)
        };
        self.ui.seek_hover.active = true;
        self.ui.seek_hover.frac = frac;
        let (bx, by) = if self.is_unified_video() {
            self.ui.video_bottom_rect.map(|b| (b.x, b.y)).unwrap_or((0.0, 0.0))
        } else {
            (0.0, 0.0)
        };
        let anchor_x = if self.ui.dragging_seek && !is_vert {
            r.x + r.w * frac
        } else {
            x_dip.clamp(r.x, r.right())
        };
        let anchor_y = if self.ui.dragging_seek && is_vert {
            r.y + r.h * frac
        } else {
            y_dip.clamp(r.y, r.bottom())
        };
        self.ui.seek_hover.hover_x = anchor_x - bx;
        self.ui.seek_hover.hover_y = anchor_y - by;
        self.ui.seek_hover.time_sec = sec;
        self.ui.anim.thumb_alpha.set_target(1.0);
        self.ui.anim.seek_hover_t.set_target(1.0);

        if self.config.thumbnail_preview && is_video_active {
            if let Some(cur) = self.playlist.current().cloned() {
                let thumbs = self
                    .thumbs
                    .get_or_insert_with(|| ThumbnailService::new(Arc::clone(&self.mpv_api), self.main_hwnd));
                self.ui.seek_hover.thumb = thumbs.get_or_request(&cur, sec, dur, ew, eh);
            }
        } else {
            self.ui.seek_hover.thumb = None;
        }

        if draw_now {
            if self.is_unified_video() {
                self.draw_video_canvas(false);
            } else {
                let mut brc = RECT::default();
                unsafe { let _ = GetWindowRect(self.bottom_hwnd, &mut brc); }
                let bs = dpi_scale_for(self.bottom_hwnd);
                self.position_and_draw_thumb(brc.left, brc.top, brc.right - brc.left, bs);
            }
        }
        self.ensure_anim_timer();
    }

    fn cursor_client_px(&self) -> Option<(i32, i32)> {
        let mut cp = POINT::default();
        unsafe {
            if GetCursorPos(&mut cp).is_ok() {
                let origin = self.client_screen_origin();
                return Some((cp.x - origin.x, cp.y - origin.y));
            }
        }
        None
    }

    fn handle_mouse_wheel(&mut self, delta: i16) {
        if self.ui.context_menu.is_some() {
            return;
        }
        let steps = delta as f64 / 120.0;
        let ctrl = unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 };

        if self.is_still_image() {
            match self.config.mouse.image_wheel {
                ImageWheelAction::Zoom => {
                    let cpx = self.cursor_client_px();
                    self.apply_zoom_delta(steps * 0.14, cpx);
                }
                ImageWheelAction::PrevNext => {
                    if steps > 0.0 { self.prev_file(); } else { self.next_file(); }
                }
            }
            return;
        }

        if ctrl {
            let cpx = self.cursor_client_px();
            self.apply_zoom_delta(steps * 0.14, cpx);
            return;
        }

        match self.config.mouse.wheel {
            WheelAction::Volume => {
                let st = self.config.volume_step;
                self.adjust_volume(steps * st);
            }
            WheelAction::Seek => {
                let st = self.config.seek_step_sec;
                let delta = steps * st;
                let est = self.player.as_ref().map(|p| (p.state.time_pos + delta).max(0.0));
                self.mark_manual_seek(est);
                if let Some(p) = self.player.as_mut() {
                    p.seek_relative(delta);
                }
                self.trigger_seek_ripple(delta);
            }
            WheelAction::Zoom => {
                let cpx = self.cursor_client_px();
                self.apply_zoom_delta(steps * 0.14, cpx);
            }
        }
    }

    fn handle_key_down(&mut self, vk: u32, is_repeat: bool) {
        let ctrl = unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 };
        let shift = unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 };
        let alt = unsafe { (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0 };

        if let Some((target_action, target_slot)) = self.ui.settings.capturing_action {
            if vk == VK_ESCAPE.0 as u32 {
                self.ui.settings.capturing_action = None;
                self.ui.settings.key_status_msg.clear();
                self.draw_settings();
                return;
            }
            if vk == VK_DELETE.0 as u32 && !ctrl && !shift && !alt {
                self.clear_keybind(target_action, target_slot);
                return;
            }
            if is_modifier_vk(vk) {
                return;
            }
            let lang = self.config.ui_language;
            let chord = KeyChord { ctrl, shift, alt, vk };
            let formatted = chord.format();
            let mut cleared = Vec::new();
            for (&act, spec) in self.config.keys.iter_mut() {
                if !(act == target_action && target_slot == 0) && KeyChord::parse(spec) == Some(chord) {
                    spec.clear();
                    cleared.push(act.label(lang));
                }
            }
            for (&act, spec) in self.config.keys_alt.iter_mut() {
                if !(act == target_action && target_slot == 1) && KeyChord::parse(spec) == Some(chord) {
                    spec.clear();
                    cleared.push(act.label(lang));
                }
            }
            self.config.set_key_for(target_action, target_slot, formatted.clone());
            self.ui.settings.capturing_action = None;
            self.ui.settings.selected_key_action = Some((target_action, target_slot));
            self.ui.settings.key_status_msg = if is_en(lang) {
                if cleared.is_empty() {
                    format!("Bound \"{}\" to \"{}\"", target_action.label(lang), formatted)
                } else {
                    format!(
                        "Bound \"{}\" to \"{}\"; unbound {}",
                        target_action.label(lang),
                        formatted,
                        cleared.join(", ")
                    )
                }
            } else if cleared.is_empty() {
                format!("「{}」に「{}」を割り当てました", target_action.label(lang), formatted)
            } else {
                format!(
                    "「{}」に「{}」を割り当て、{}を解除しました",
                    target_action.label(lang),
                    formatted,
                    cleared.join("・")
                )
            };
            self.schedule_config_save();
            self.draw_settings();
            return;
        }

        if self.ui.settings.open
            && self.ui.settings.tab == SettingsTab::Keybinds
            && vk == VK_DELETE.0 as u32
            && !ctrl
            && !shift
            && !alt
        {
            let target = match self.ui.settings.hovered.as_ref() {
                Some(HitId::SettingsKeySlot(a, s)) => Some((*a, *s)),
                Some(HitId::SettingsKeyReset(a)) => Some((*a, 0)),
                _ => self.ui.settings.selected_key_action,
            };
            if let Some((action, slot)) = target {
                self.clear_keybind(action, slot);
                return;
            }
        }

        if vk == VK_ESCAPE.0 as u32 {
            if self.ui.context_menu.is_some() {
                self.close_menus();
                return;
            }
            if self.ui.settings.open {
                self.close_settings();
                return;
            }
            if self.ui.playlist_panel.open {
                self.close_playlist_panel();
                return;
            }
            if self.ui.info_panel.open {
                self.close_media_info();
                return;
            }
            if self.is_fullscreen() {
                self.set_fullscreen(false);
                return;
            }
        }

        if self.ui.settings.open {
            return;
        }

        // Hardware media keys (always responsive when SMTC/media keys enabled)
        if !is_repeat && !ctrl && !shift && !alt {
            match vk {
                0xB3 => {
                    // VK_MEDIA_PLAY_PAUSE
                    self.execute_action(Action::PlayPause);
                    return;
                }
                0xB2 => {
                    // VK_MEDIA_STOP
                    self.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
                    if self.is_still_image() {
                        self.stop_slideshow();
                        self.sync_floating_geometry_and_draw();
                    } else if let Some(p) = self.player.as_mut() {
                        if !p.state.paused {
                            p.toggle_pause();
                        }
                        p.seek_absolute(0.0);
                        self.sync_smtc();
                        self.sync_floating_geometry_and_draw();
                    }
                    return;
                }
                0xB0 => {
                    // VK_MEDIA_NEXT_TRACK
                    self.execute_action(Action::NextFile);
                    return;
                }
                0xB1 => {
                    // VK_MEDIA_PREV_TRACK
                    self.execute_action(Action::PrevFile);
                    return;
                }
                _ => {}
            }
        }

        if let Some(action) = self.config.match_key(ctrl, shift, alt, vk) {
            if action == Action::PlayPause {
                if is_repeat && self.hold_speed_key_vk == Some(vk) {
                    return;
                }
                if !is_repeat && !ctrl && !shift && !alt && self.can_engage_hold_speed() {
                    self.hold_speed_key_armed = true;
                    self.hold_speed_key_vk = Some(vk);
                    unsafe {
                        let _ = SetTimer(self.main_hwnd, TIMER_HOLD_SPEED, 280, None);
                    }
                    return;
                }
            }
            if is_repeat && !action.is_repeatable() {
                return;
            }
            self.execute_action(action);
            return;
        }

        // Ctrl+F opens folder playlist panel and focuses incremental search
        if !is_repeat && ctrl && !shift && !alt && vk == 0x46 && !self.playlist.items.is_empty() {
            if !self.ui.playlist_panel.open {
                self.open_playlist_panel();
            }
            self.ui.playlist_panel.search_focused = true;
            self.draw_playlist_panel();
        }
    }

    fn handle_key_up(&mut self, vk: u32) {
        if self.hold_speed_key_vk == Some(vk) {
            let was_armed = self.hold_speed_key_armed;
            let was_active = self.ui.hold_speed_active;
            self.release_hold_speed();
            if was_armed && !was_active {
                self.execute_action(Action::PlayPause);
            }
        }
    }

    fn on_mpv_events(&mut self) {
        let notes = match self.player.as_mut() {
            Some(p) => p.drain_events(),
            None => return,
        };
        if notes.is_empty() {
            return;
        }
        let mut need_bar_redraw = false;
        let mut vol_updated = false;
        for n in notes {
            match n {
                PlayerNotification::FileLoaded => {
                    self.loading_file = false;
                    // Apply any subtitles that were dropped simultaneously with this video
                    let pending_subs = std::mem::take(&mut self.pending_subtitles);
                    if !pending_subs.is_empty() {
                        if let Some(p) = self.player.as_ref() {
                            for s in &pending_subs {
                                p.add_subtitle(s);
                            }
                        }
                    }
                    let (kind, eff_w, eff_h) = self
                        .player
                        .as_ref()
                        .map(|p| {
                            let (w, h) = p.state.effective_video_size();
                            (p.state.media_kind, w, h)
                        })
                        .unwrap_or((MediaKind::Video, 0, 0));
                    if let Some(rb) = self.preload_mode_rollback.take() {
                        if rb.expected_kind != kind && kind != MediaKind::Image {
                            let actual_is_audio = kind == MediaKind::Audio;
                            self.last_active_media_mode = Some(actual_is_audio);
                            if self.config.separate_mode_playback_state {
                                self.config.audio_mode_state = rb.prev_audio_state;
                                self.config.video_mode_state = rb.prev_video_state;
                                if rb.prev_mode == Some(actual_is_audio) {
                                    // False mode transition (e.g. audio-only .mp4 loaded while in audio mode): restore exact prior state
                                    self.apply_mode_playback_state(rb.prev_active_snap);
                                } else {
                                    // Real mode transition from prev_mode -> actual_is_audio: save uncontaminated prior state & apply target
                                    if let Some(prev_is_audio) = rb.prev_mode {
                                        if prev_is_audio {
                                            self.config.audio_mode_state = Some(rb.prev_active_snap);
                                        } else {
                                            self.config.video_mode_state = Some(rb.prev_active_snap);
                                        }
                                    }
                                    let target_opt = if actual_is_audio {
                                        self.config.audio_mode_state
                                    } else {
                                        self.config.video_mode_state
                                    };
                                    if let Some(target_st) = target_opt {
                                        self.apply_mode_playback_state(target_st);
                                    } else if actual_is_audio {
                                        self.config.audio_mode_state = Some(rb.prev_active_snap);
                                    } else {
                                        self.config.video_mode_state = Some(rb.prev_active_snap);
                                    }
                                }
                                self.schedule_config_save();
                            }
                            if kind == MediaKind::Audio && self.config.skip_silence_enabled {
                                if let Some(cur) = self.playlist.current().cloned() {
                                    self.request_silence_analysis_for_current(&cur);
                                }
                            }
                        }
                    }
                    if kind == MediaKind::Audio && self.audio_meta.title.is_empty() {
                        if let Some(p) = self.playlist.current().cloned() {
                            self.meta_generation += 1;
                            let mw = self
                                .meta_worker
                                .get_or_insert_with(|| MetaWorker::new(self.main_hwnd));
                            mw.request(self.meta_generation, p);
                        }
                    }
                    self.apply_layout_for_kind(kind);
                    if self.pending_fit_video && kind != MediaKind::Audio && eff_w > 0 && eff_h > 0 {
                        self.pending_fit_video = false;
                        self.resize_to_original_size(true);
                    }
                    if !self.ui.dragging_volume {
                        if let Some(v) = self.player.as_ref().map(|p| p.state.volume as f32) {
                            self.ui.anim.vol_display.set_target(v);
                            vol_updated = true;
                        }
                    }
                    self.update_vis_timer();
                    let eff_start = self.effective_track_start_sec();
                    self.sync_audio_pipeline_with_policy(
                        AoReloadPolicy::ReloadInitialStart { effective_start: eff_start },
                        true,
                    );
                    self.try_apply_leading_silence_skip();
                    if self.ui.settings.open && self.ui.settings.tab == SettingsTab::Audio {
                        self.dirty_settings = true;
                    }
                    self.refresh_media_info_if_open();
                }
                PlayerNotification::AudioReconfig => {
                    let eff_start = self.effective_track_start_sec();
                    self.sync_audio_pipeline_with_policy(
                        AoReloadPolicy::ReloadInitialStart { effective_start: eff_start },
                        true,
                    );
                    if self.ui.settings.open && self.ui.settings.tab == SettingsTab::Audio {
                        self.dirty_settings = true;
                    }
                    need_bar_redraw = true;
                }
                PlayerNotification::DopFallback => {
                    self.sync_audio_pipeline_live(true, false);
                    self.show_toast(self.t(
                        "DoP 出力に非対応または排他取得失敗のため PCM 変換へフォールバックしました",
                        "DoP passthrough unavailable; fell back to PCM conversion",
                    ));
                    if self.ui.settings.open && self.ui.settings.tab == SettingsTab::Audio {
                        self.dirty_settings = true;
                    }
                }
                PlayerNotification::UpsampleFallback => {
                    self.sync_audio_pipeline_live(true, false);
                    self.show_toast(self.t(
                        "指定レートに非対応のためネイティブ周波数へ復帰しました",
                        "Selected sample rate unsupported by device; fell back to native rate",
                    ));
                    if self.ui.settings.open && self.ui.settings.tab == SettingsTab::Audio {
                        self.dirty_settings = true;
                    }
                }
                PlayerNotification::VideoReconfig => {
                    let (eff_w, eff_h) = self
                        .player
                        .as_ref()
                        .map(|p| p.state.effective_video_size())
                        .unwrap_or((0, 0));
                    if self.pending_fit_video && !self.in_audio_layout() && eff_w > 0 && eff_h > 0 {
                        self.pending_fit_video = false;
                        self.resize_to_original_size(true);
                    }
                    need_bar_redraw = true;
                }
                PlayerNotification::PauseChanged => {
                    self.update_vis_timer();
                    if self.player.as_ref().map(|p| p.state.paused && !p.state.is_still_image).unwrap_or(false) {
                        self.wake_overlay();
                    } else {
                        self.arm_hide_timer(false);
                    }
                    need_bar_redraw = true;
                }
                PlayerNotification::TimeChanged => {
                    if self.config.skip_silence_enabled && !self.silence_tail_suppressed {
                        if let Some(te) = self.active_silence_bounds.and_then(|b| b.trim_end) {
                            if let Some(p) = self.player.as_ref() {
                                if p.state.loaded && p.state.media_kind == MediaKind::Audio {
                                    if self.silence_tail_triggered {
                                        // Re-arm only after async seek actually moves playback well before trim_end
                                        if p.state.time_pos < te - 0.50 {
                                            self.silence_tail_triggered = false;
                                        }
                                    } else if !p.state.paused
                                        && !p.state.eof_reached
                                        && p.state.time_pos >= te
                                    {
                                        self.silence_tail_triggered = true;
                                        if self.handle_track_end_or_tail_skip(true) {
                                            need_bar_redraw = true;
                                        }
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                    if self.in_audio_layout() || self.ui.overlay_visible {
                        // Throttle high-frequency time-pos ticks to max ~16Hz unless displayed second changed
                        let cur_sec = self.player.as_ref().map(|p| p.state.time_pos.floor() as i64).unwrap_or(0);
                        if cur_sec != self.last_drawn_sec || self.last_time_redraw.elapsed().as_millis() >= 65 {
                            self.last_drawn_sec = cur_sec;
                            self.last_time_redraw = Instant::now();
                            need_bar_redraw = true;
                        }
                    }
                }
                PlayerNotification::StateChanged => {
                    if !self.ui.dragging_volume {
                        if let Some(v) = self.player.as_ref().map(|p| p.state.volume as f32) {
                            self.ui.anim.vol_display.set_target(v);
                            vol_updated = true;
                        }
                    }
                    self.update_vis_timer();
                    if self.in_audio_layout() || self.ui.overlay_visible {
                        need_bar_redraw = true;
                    }
                }
                PlayerNotification::EndOfFile => {
                    if self.handle_track_end_or_tail_skip(false) {
                        need_bar_redraw = true;
                    }
                }
                PlayerNotification::PlaybackFailed => {
                    self.loading_file = false;
                    self.show_toast(self.t("このファイルを再生できませんでした", "Failed to play this file"));
                    if !self.is_loaded() {
                        self.sync_floating_geometry_and_draw();
                    }
                }
            }
        }
        if need_bar_redraw {
            if self.in_audio_layout() {
                self.dirty_main = true;
            } else if self.ui.overlay_visible && !self.ui.settings.open {
                self.draw_bottom_bar();
            }
        }
        self.sync_smtc();
        if vol_updated || need_bar_redraw {
            self.ensure_anim_timer();
        }
    }

    fn save_window_geometry_to_config(&mut self) {
        if !self.is_minimized() && !self.is_fullscreen() {
            if self.in_audio_layout() {
                let amax = self.is_maximized();
                self.config.audio_window_maximized = amax;
                if !amax {
                    let mut rc = RECT::default();
                    unsafe { let _ = GetWindowRect(self.main_hwnd, &mut rc); }
                    let s = self.dpi_scale();
                    self.config.audio_window_x = Some(rc.left);
                    self.config.audio_window_y = Some(rc.top);
                    self.config.audio_window_w = (rc.right - rc.left).max((AUDIO_WIN_W as f32 * s).round() as i32);
                    self.config.audio_window_h = (rc.bottom - rc.top).max((AUDIO_WIN_H as f32 * s).round() as i32);
                }
            } else if self.ui.pip_active {
                // Never persist temporary PiP corner dimensions; preserve pre-PiP geometry
                if let Some((rc, was_max, _)) = self.pre_pip_state {
                    self.config.window_maximized = was_max;
                    if !was_max {
                        self.config.window_x = Some(rc.left);
                        self.config.window_y = Some(rc.top);
                        self.config.window_w = (rc.right - rc.left).max(360);
                        self.config.window_h = (rc.bottom - rc.top).max(220);
                    }
                }
            } else {
                let max = self.is_maximized();
                self.config.window_maximized = max;
                if !max {
                    let mut rc = RECT::default();
                    unsafe { let _ = GetWindowRect(self.main_hwnd, &mut rc); }
                    self.config.window_x = Some(rc.left);
                    self.config.window_y = Some(rc.top);
                    self.config.window_w = (rc.right - rc.left).max(360);
                    self.config.window_h = (rc.bottom - rc.top).max(220);
                }
            }
        }
        self.sync_active_playback_state_to_config();
        self.save_config_now();
    }

    fn on_update_event(&mut self) {
        let status = self.updater.snapshot();
        if matches!(status, UpdateStatus::Available { manual: true, .. }) {
            self.ui.update_banner_dismissed = false;
        }
        let restart_now = matches!(status, UpdateStatus::ReadyToRestart { .. });
        self.ui.update_status = status.clone();
        self.ui.settings.update_status = status;
        if self.ui.settings.open {
            self.draw_settings();
        }
        if self.is_unified_video() && self.is_loaded() {
            self.draw_video_canvas(false);
        } else {
            self.draw_main_window();
        }
        if restart_now && !self.closing {
            self.save_config_now();
            unsafe {
                let _ = PostMessageW(self.main_hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn apply_available_update(&mut self) {
        let info = match &self.ui.update_status {
            UpdateStatus::Available { info, .. } => info.clone(),
            _ => return,
        };
        if !self.config.skipped_update_version.is_empty()
            && self.config.skipped_update_version == info.version
        {
            self.config.skipped_update_version.clear();
            self.schedule_config_save();
        }
        self.ui.update_banner_dismissed = false;
        self.updater.start_apply(info, exe_dir());
    }

    fn skip_available_update(&mut self) {
        let ver = match &self.ui.update_status {
            UpdateStatus::Available { info, .. } => info.version.clone(),
            _ => return,
        };
        self.config.skipped_update_version = ver.clone();
        self.ui.update_banner_dismissed = true;
        self.ui.hovered_update_banner = None;
        self.ui.hits_update_banner.clear();
        self.schedule_config_save();
        let lang = self.config.ui_language;
        let msg = if is_en(lang) {
            format!("Skipped v{}", ver)
        } else {
            format!("v{} をスキップしました", ver)
        };
        self.show_toast(msg);
        if self.ui.settings.open {
            self.draw_settings();
        }
        if self.is_unified_video() && self.is_loaded() {
            self.draw_video_canvas(false);
        } else {
            self.draw_main_window();
        }
    }

    fn dismiss_update_banner(&mut self) {
        self.ui.update_banner_dismissed = true;
        self.ui.hovered_update_banner = None;
        self.ui.hits_update_banner.clear();
        if self.is_unified_video() && self.is_loaded() {
            self.draw_video_canvas(false);
        } else {
            self.draw_main_window();
        }
    }

    /// Explicitly terminates libmpv, timers, GPU/DComp surfaces, and workers BEFORE DestroyWindow!
    fn shutdown_engines(&mut self) {
        self.release_hold_speed();
        self.cancel_audio_micro_fade(MicroFadeCancelMode::Discard);
        self.updater.cancel_and_shutdown();
        self.stop_slideshow();
        self.smtc = None;
        self.set_cursor_hidden(false);
        self.visualizer.set_loopback_needed(false);
        self.close_menus();
        self.ui.playlist_panel.open = false;
        self.ui.anim.playlist_alpha.snap(0.0);
        self.ui.info_panel.open = false;
        self.ui.anim.info_alpha.snap(0.0);
        self.ui.settings.open = false;
        self.ui.settings.capturing_action = None;
        self.ui.settings.confirm_reset_all = false;
        self.ui.settings.key_status_msg.clear();
        self.ui.settings.dragging_scroll = false;
        self.ui.anim.settings_alpha.snap(0.0);
        unsafe {
            let _ = ShowWindow(self.settings_hwnd, SW_HIDE);
            let _ = ShowWindow(self.playlist_hwnd, SW_HIDE);
            let _ = ShowWindow(self.info_hwnd, SW_HIDE);
            let _ = ShowWindow(self.main_hwnd, SW_HIDE);
        }
        self.hide_video_floating_bars();
        if self.sleep_inhibited {
            self.sleep_inhibited = false;
            unsafe {
                SetThreadExecutionState(ES_CONTINUOUS);
            }
        }
        self.set_high_res_timer(false);
        self.anim_timer_ms = 0;
        unsafe {
            let _ = KillTimer(self.main_hwnd, TIMER_ANIM);
            let _ = KillTimer(self.main_hwnd, TIMER_INFO_REFRESH);
            let _ = KillTimer(self.main_hwnd, TIMER_HIDE_OVERLAY);
            let _ = KillTimer(self.main_hwnd, TIMER_SINGLE_CLICK);
            let _ = KillTimer(self.main_hwnd, TIMER_TOAST_HIDE);
            let _ = KillTimer(self.main_hwnd, TIMER_VSR_DEBOUNCE);
            let _ = KillTimer(self.main_hwnd, TIMER_SAVE_CONFIG);
            let _ = KillTimer(self.main_hwnd, TIMER_SUBMENU_CLOSE);
            let _ = KillTimer(self.main_hwnd, TIMER_HOLD_SPEED);
        }
        // Signal all background workers to unwind concurrently before tearing down engines
        if let Some(mw) = self.meta_worker.as_ref() {
            mw.begin_shutdown();
        }
        if let Some(ic) = self.image_cache.as_ref() {
            ic.begin_shutdown();
        }
        if let Some(th) = self.thumbs.as_ref() {
            th.begin_shutdown();
        }
        if let Some(sw) = self.silence_worker.as_ref() {
            sw.begin_shutdown();
        }
        unsafe {
            let _ = KillTimer(self.main_hwnd, TIMER_SLEEP_TICK);
        }
        self.sleep_timer = None;
        // Free libmpv render context strictly before invalidating shared D3D11/DComp surfaces
        self.player.take();
        self.invalidate_all_gpu_surfaces();
        self.res.invalidate_canvas();
        self.active_still_image = None;
        if let Some(mut ic) = self.image_cache.take() {
            ic.shutdown_bounded(120);
        }
        if let Some(mut mw) = self.meta_worker.take() {
            mw.shutdown_bounded(120);
        }
        if let Some(mut th) = self.thumbs.take() {
            th.shutdown_bounded(120);
        }
        if let Some(mut sw) = self.silence_worker.take() {
            sw.shutdown_bounded(120);
        }
    }

    fn reset_all_drags(&mut self) {
        self.ui.dragging_seek = false;
        self.ui.fine_scrub_scale = 1.0;
        self.ui.seek_hover.active = false;
        self.ui.anim.thumb_alpha.set_target(0.0);
        self.ui.dragging_volume = false;
        self.reset_settings_drags(false);
        self.release_hold_speed();
        self.hold_speed_suppressed_click = false;
        self.ui.anim.press_swell.set_target(0.0);
        self.left_down_pt = None;
        self.left_dragged = false;
        self.pan_last_pt = None;
        self.pan_last_time = None;
        self.drag_hwnd_origin = None;
        self.art_swipe_down = None;
        self.art_swipe_active = false;
        self.art_swipe_dx = 0.0;
        self.ui.anim.art_swipe_x.set_target(0.0);
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.player.take();
        if self.sleep_inhibited {
            self.sleep_inhibited = false;
            unsafe {
                SetThreadExecutionState(ES_CONTINUOUS);
            }
        }
        self.set_high_res_timer(false);
    }
}

fn hwnd_client_screen_rect(hwnd: HWND) -> RECT {
    let mut crc = RECT::default();
    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        let _ = GetClientRect(hwnd, &mut crc);
        let _ = ClientToScreen(hwnd, &mut pt);
    }
    RECT {
        left: pt.x,
        top: pt.y,
        right: pt.x + (crc.right - crc.left).max(1),
        bottom: pt.y + (crc.bottom - crc.top).max(1),
    }
}

fn dpi_scale_for(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

fn dpi_scale_for_point(pt: POINT, fallback: f32) -> f32 {
    unsafe {
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut dx = 0u32;
        let mut dy = 0u32;
        if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
            return dx as f32 / 96.0;
        }
    }
    fallback
}

fn monitor_refresh_hz(hwnd: HWND) -> u32 {
    unsafe {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFOEXW = std::mem::zeroed();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, &mut mi.monitorInfo as *mut MONITORINFO).as_bool() {
            let mut dm: DEVMODEW = std::mem::zeroed();
            dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
            if EnumDisplaySettingsW(
                PCWSTR(mi.szDevice.as_ptr()),
                ENUM_CURRENT_SETTINGS,
                &mut dm,
            )
            .as_bool()
            {
                let hz = dm.dmDisplayFrequency;
                if (24..=500).contains(&hz) {
                    return hz;
                }
            }
        }
    }
    60
}

fn monitor_info_for_window(hwnd: HWND) -> MONITORINFO {
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let _ = GetMonitorInfoW(hmon, &mut mi);
    }
    mi
}

fn monitor_work_for_window(hwnd: HWND) -> RECT {
    monitor_info_for_window(hwnd).rcWork
}

fn monitor_work_for_point(pt: POINT) -> RECT {
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let _ = GetMonitorInfoW(hmon, &mut mi);
    }
    mi.rcWork
}

fn clamp_rect_to_work(x: i32, y: i32, w: i32, h: i32, work: RECT) -> (i32, i32) {
    let max_x = (work.right - w).max(work.left);
    let max_y = (work.bottom - h).max(work.top);
    (x.clamp(work.left, max_x), y.clamp(work.top, max_y))
}

fn cursor_lparam() -> LPARAM {
    let mut cp = POINT::default();
    unsafe { let _ = GetCursorPos(&mut cp); }
    let packed = ((cp.y as u16 as usize) << 16) | (cp.x as u16 as usize);
    LPARAM(packed as isize)
}

fn is_taskbar_autohide() -> bool {
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        ..Default::default()
    };
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut abd) };
    (state & ABS_AUTOHIDE as usize) != 0
}

fn extract_dropped_files(hdrop: HDROP) -> Vec<PathBuf> {
    let mut out = Vec::new();
    unsafe {
        let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
        for i in 0..count {
            let len = DragQueryFileW(hdrop, i, None);
            if len == 0 { continue; }
            let mut buf = vec![0u16; len as usize + 1];
            DragQueryFileW(hdrop, i, Some(&mut buf));
            out.push(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])));
        }
        DragFinish(hdrop);
    }
    out
}

fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

fn track_leave(hwnd: HWND) {
    let mut tme = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    unsafe { let _ = TrackMouseEvent(&mut tme); }
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP_STATE.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return None;
        };
        borrow.as_deref_mut().map(f)
    })
}

fn is_interactive_hit(hit: Option<&HitId>) -> bool {
    hit.is_some()
}

// =============================================================================
// WINDOW PROCEDURES
// =============================================================================

unsafe extern "system" fn main_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCCALCSIZE if wparam.0 != 0 => {
            if IsZoomed(hwnd).as_bool() && !WIN_FLAGS.with(|f| f.fullscreen.get()) {
                let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                let mut work = monitor_work_for_window(hwnd);
                // Preserve 2px edge for auto-hide taskbar accessibility
                if is_taskbar_autohide() {
                    work.bottom -= 2;
                }
                params.rgrc[0] = work;
            }
            return LRESULT(0);
        }
        WM_GETMINMAXINFO => {
            let s = dpi_scale_for(hwnd);
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            if WIN_FLAGS.with(|f| f.in_audio_layout.get()) {
                mmi.ptMinTrackSize.x = (AUDIO_WIN_W as f32 * s).round() as i32;
                mmi.ptMinTrackSize.y = (AUDIO_WIN_H as f32 * s).round() as i32;
            } else {
                mmi.ptMinTrackSize.x = (360.0 * s).round() as i32;
                mmi.ptMinTrackSize.y = (220.0 * s).round() as i32;
            }
            if !WIN_FLAGS.with(|f| f.fullscreen.get()) {
                let mi = monitor_info_for_window(hwnd);
                if mi.rcWork.right > mi.rcWork.left && mi.rcWork.bottom > mi.rcWork.top {
                    let autohide_px = if is_taskbar_autohide() { 2 } else { 0 };
                    mmi.ptMaxPosition.x = mi.rcWork.left - mi.rcMonitor.left;
                    mmi.ptMaxPosition.y = mi.rcWork.top - mi.rcMonitor.top;
                    mmi.ptMaxSize.x = mi.rcWork.right - mi.rcWork.left;
                    mmi.ptMaxSize.y = (mi.rcWork.bottom - mi.rcWork.top - autohide_px).max(200);
                }
            }
            return LRESULT(0);
        }
        WM_SETTINGCHANGE => {
            let is_theme_change = lparam.0 != 0 && {
                let p = lparam.0 as *const u16;
                let mut len = 0usize;
                while len < 64 && *p.add(len) != 0 {
                    len += 1;
                }
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
                s.eq_ignore_ascii_case("ImmersiveColorSet")
            };
            if is_theme_change {
                with_app(|a| {
                    a.apply_glass_style_all();
                    a.sync_floating_geometry_and_draw();
                    if a.ui.context_menu.is_some() {
                        a.draw_menu();
                        a.draw_submenu();
                    }
                    if a.ui.settings.open {
                        a.draw_settings();
                    }
                });
            }
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let suggested = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            with_app(|a| {
                a.refresh_hz = monitor_refresh_hz(hwnd);
                a.ensure_anim_timer();
            });
            let _ = PostMessageW(hwnd, WM_APP_SYNC_GEOM, WPARAM(0), LPARAM(0));
            return LRESULT(0);
        }
        WM_DISPLAYCHANGE => {
            with_app(|a| {
                a.refresh_hz = monitor_refresh_hz(hwnd);
                a.ensure_anim_timer();
            });
            return LRESULT(0);
        }
        WM_EXITSIZEMOVE => {
            with_app(|a| {
                a.refresh_hz = monitor_refresh_hz(hwnd);
                a.ensure_anim_timer();
            });
            return LRESULT(0);
        }
        WM_NCHITTEST => {
            let resizable = !WIN_FLAGS.with(|f| f.fullscreen.get())
                && !IsZoomed(hwnd).as_bool();
            if resizable {
                let (sx, sy) = lparam_xy(lparam);
                let mut rc = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rc);
                let scale = dpi_scale_for(hwnd);
                let border = (RESIZE_BORDER_DIP * scale).round() as i32;
                // Slightly wider diagonal corner zone (12 DIP, strictly outside Close button at w-14 / y>=12)
                // for effortless diagonal resize grabs around rounded window corners.
                let corner = (12.0 * scale).round() as i32;
                let c_left = sx < rc.left + corner;
                let c_right = sx >= rc.right - corner;
                let c_top = sy < rc.top + corner;
                let c_bottom = sy >= rc.bottom - corner;
                if c_top && c_left { return LRESULT(HTTOPLEFT as isize); }
                if c_top && c_right { return LRESULT(HTTOPRIGHT as isize); }
                if c_bottom && c_left { return LRESULT(HTBOTTOMLEFT as isize); }
                if c_bottom && c_right { return LRESULT(HTBOTTOMRIGHT as isize); }
                let left = sx < rc.left + border;
                let right = sx >= rc.right - border;
                let top = sy < rc.top + border;
                let bottom = sy >= rc.bottom - border;
                if left { return LRESULT(HTLEFT as isize); }
                if right { return LRESULT(HTRIGHT as isize); }
                if top { return LRESULT(HTTOP as isize); }
                if bottom { return LRESULT(HTBOTTOM as isize); }
            }
            return LRESULT(HTCLIENT as isize);
        }
        WM_PAINT => {
            let _ = ValidateRect(hwnd, None);
            with_app(|a| {
                if !a.is_loaded() || a.in_audio_layout() {
                    a.draw_main_window();
                } else if a.is_unified_video() {
                    a.draw_video_canvas(false);
                }
            });
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SIZE => {
            if with_app(|a| a.sync_floating_geometry_and_draw()).is_none() {
                let _ = PostMessageW(hwnd, WM_APP_SYNC_GEOM, WPARAM(0), LPARAM(0));
            }
            return LRESULT(0);
        }
        WM_MOVE => {
            // Reposition floating bars atomically without expensive D2D redraws during drag!
            if with_app(|a| a.reposition_floating_windows_only()).is_none() {
                let _ = PostMessageW(hwnd, WM_APP_SYNC_GEOM, WPARAM(0), LPARAM(0));
            }
            return LRESULT(0);
        }
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) != 0;
            if !active {
                with_app(|a| {
                    a.main_active = false;
                    a.ui.mouse_inside_main = false;
                    a.release_hold_speed();
                    a.set_cursor_hidden(false);
                    a.close_menus();
                    a.ensure_anim_timer();
                });
            } else if with_app(|a| {
                a.main_active = true;
                a.refresh_hz = monitor_refresh_hz(hwnd);
                a.sync_floating_geometry_and_draw();
                a.ensure_anim_timer();
            })
            .is_none()
            {
                let _ = PostMessageW(hwnd, WM_APP_SYNC_GEOM, WPARAM(0), LPARAM(0));
            }
        }
        WM_CAPTURECHANGED => {
            with_app(|a| a.reset_all_drags());
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            track_leave(hwnd);
            let start_drag = with_app(|a| {
                if a.cursor_hidden {
                    a.set_cursor_hidden(false);
                }
                let s = a.dpi_scale();
                let dx = x as f32 / s;
                let dy = y as f32 / s;

                if !a.is_loaded() || a.in_audio_layout() {
                    a.ui.anim.cur_main = (dx, dy);
                    a.ui.anim.cur_main_a.set_target(1.0);
                    if a.in_audio_layout() {
                        if let Some((x0, _)) = a.art_swipe_down {
                            let raw_dx = dx - x0;
                            if !a.art_swipe_active && raw_dx.abs() >= 4.0 {
                                a.art_swipe_active = true;
                            }
                            let (cw, ch) = a.client_size();
                            let lay = compute_audio_layout(cw as f32 / s, ch as f32 / s);
                            let has_prev = a.playlist.has_prev()
                                || (a.config.loop_mode == LoopMode::All && a.playlist.items.len() > 1);
                            let has_next = a.playlist.has_next()
                                || (a.config.loop_mode == LoopMode::All && a.playlist.items.len() > 1);
                            let resisted = if (raw_dx < 0.0 && !has_next) || (raw_dx > 0.0 && !has_prev) {
                                raw_dx * 0.30
                            } else {
                                raw_dx
                            };
                            let limit = (lay.art_rect.w * 0.65).max(48.0);
                            let clamped = resisted.clamp(-limit, limit);
                            a.art_swipe_dx = clamped;
                            a.ui.anim.art_swipe_x.snap(clamped);
                            a.dirty_main = true;
                            a.ensure_anim_timer();
                            return false;
                        }
                    }
                    if a.ui.dragging_seek {
                        a.seek_to_point(dx, dy);
                        return false;
                    }
                    if a.ui.dragging_volume {
                        a.volume_to_point(dx, dy);
                        return false;
                    }
                    if let Some((_, ox, oy)) = a.drag_hwnd_origin {
                        if (x - ox).abs() + (y - oy).abs() >= 5 {
                            a.drag_hwnd_origin = None;
                            return true;
                        }
                    }
                    let nh_upd = UiState::hit_test_list(&a.ui.hits_update_banner, dx, dy);
                    let upd_hov_changed = nh_upd != a.ui.hovered_update_banner;
                    a.ui.hovered_update_banner = nh_upd;
                    let nh = if a.ui.hovered_update_banner.is_some() {
                        None
                    } else {
                        UiState::hit_test_list(&a.ui.hits_main, dx, dy)
                    };
                    let hov_changed = upd_hov_changed || nh != a.ui.hovered_main;
                    a.ui.anim.seek_hover_t.set_target(if nh == Some(HitId::SeekBar) || a.ui.dragging_seek { 1.0 } else { 0.0 });
                    a.ui.anim.vol_hover_t.set_target(if nh == Some(HitId::VolumeBar) || a.ui.dragging_volume { 1.0 } else { 0.0 });
                    a.ui.hovered_main = nh;
                    if hov_changed && a.last_cursor_draw.elapsed().as_millis() >= 16 {
                        a.last_cursor_draw = Instant::now();
                        a.cursor_dirty = false;
                        a.draw_main_window();
                    } else {
                        a.dirty_main = true;
                    }
                    a.ensure_anim_timer();
                    return false;
                }

                // Video / Image mode
                if a.is_unified_video() {
                    if a.ui.dragging_seek {
                        a.seek_to_point(dx, dy);
                        let draw_thumb = a.last_cursor_draw.elapsed().as_millis() >= 16;
                        if draw_thumb {
                            a.last_cursor_draw = Instant::now();
                            a.cursor_dirty = false;
                        } else {
                            a.cursor_dirty = true;
                        }
                        a.update_seek_hover(dx, dy, draw_thumb);
                        return false;
                    }
                    if a.ui.dragging_volume {
                        a.volume_to_point(dx, dy);
                        return false;
                    }
                    if let Some((oh, ox, oy)) = a.drag_hwnd_origin {
                        if oh == hwnd && (x - ox).abs() + (y - oy).abs() >= 5 {
                            a.drag_hwnd_origin = None;
                            return true;
                        }
                    }

                    let over_title = !a.ui.settings.open
                        && a.ui.overlay_visible
                        && a.ui.video_title_rect.map(|r| r.contains(dx, dy)).unwrap_or(false);
                    let over_chrome = !a.ui.settings.open
                        && a.ui.overlay_visible
                        && (a.ui.video_chrome_rect.map(|r| r.contains(dx, dy)).unwrap_or(false)
                            || a.ui.video_info_btn_rect.map(|r| r.contains(dx, dy)).unwrap_or(false)
                            || a.ui.video_playlist_btn_rect.map(|r| r.contains(dx, dy)).unwrap_or(false));
                    let over_bottom = !a.ui.settings.open
                        && a.ui.overlay_visible
                        && a.ui.video_bottom_rect.map(|r| r.contains(dx, dy)).unwrap_or(false);
                    let over_upd = !a.ui.settings.open
                        && a.ui.update_banner_rect.map(|r| r.contains(dx, dy)).unwrap_or(false);
                    let over_any_bar = over_title || over_chrome || over_bottom || over_upd;
                    a.ui.mouse_inside_bar = over_any_bar;

                    if over_title {
                        if let Some(r) = a.ui.video_title_rect {
                            a.ui.anim.cur_title = (dx - r.x, dy - r.y);
                        }
                        a.ui.anim.cur_title_a.set_target(1.0);
                    } else {
                        a.ui.anim.cur_title_a.set_target(0.0);
                    }

                    let mut hov_changed = false;
                    if over_upd {
                        let nh = UiState::hit_test_list(&a.ui.hits_update_banner, dx, dy);
                        hov_changed |= nh != a.ui.hovered_update_banner;
                        a.ui.hovered_update_banner = nh;
                    } else if a.ui.hovered_update_banner.take().is_some() {
                        hov_changed = true;
                    }
                    if over_chrome {
                        if let Some(r) = a.ui.video_chrome_rect {
                            a.ui.anim.cur_chrome = (dx - r.x, dy - r.y);
                        }
                        a.ui.anim.cur_chrome_a.set_target(1.0);
                        let nh = UiState::hit_test_list(&a.ui.hits_chrome, dx, dy);
                        hov_changed |= nh != a.ui.hovered_chrome;
                        a.ui.hovered_chrome = nh;
                    } else {
                        a.ui.anim.cur_chrome_a.set_target(0.0);
                        if a.ui.hovered_chrome.take().is_some() {
                            hov_changed = true;
                        }
                    }

                    if over_bottom {
                        if let Some(r) = a.ui.video_bottom_rect {
                            a.ui.anim.cur_bottom = (dx - r.x, dy - r.y);
                        }
                        a.ui.anim.cur_bottom_a.set_target(1.0);
                        let nh = UiState::hit_test_list(&a.ui.hits_bottom, dx, dy);
                        hov_changed |= nh != a.ui.hovered_bottom;
                        let is_seek = nh == Some(HitId::SeekBar);
                        a.ui.anim.seek_hover_t.set_target(if is_seek || a.ui.dragging_seek { 1.0 } else { 0.0 });
                        a.ui.anim.vol_hover_t.set_target(if nh == Some(HitId::VolumeBar) || a.ui.dragging_volume { 1.0 } else { 0.0 });
                        a.ui.hovered_bottom = nh;
                        if is_seek {
                            let draw_now = hov_changed || a.last_cursor_draw.elapsed().as_millis() >= 16;
                            a.update_seek_hover(dx, dy, false);
                            if draw_now {
                                a.last_cursor_draw = Instant::now();
                                a.cursor_dirty = false;
                                a.draw_video_canvas(false);
                            } else {
                                a.cursor_dirty = true;
                            }
                        } else if a.ui.seek_hover.active {
                            a.ui.seek_hover.active = false;
                            a.ui.anim.thumb_alpha.set_target(0.0);
                            hov_changed = true;
                        }
                    } else {
                        a.ui.anim.cur_bottom_a.set_target(0.0);
                        a.ui.anim.seek_hover_t.set_target(0.0);
                        a.ui.anim.vol_hover_t.set_target(0.0);
                        if a.ui.hovered_bottom.take().is_some() {
                            hov_changed = true;
                        }
                        if a.ui.seek_hover.active {
                            a.ui.seek_hover.active = false;
                            a.ui.anim.thumb_alpha.set_target(0.0);
                            hov_changed = true;
                        }
                    }

                    if over_any_bar {
                        let _ = KillTimer(a.main_hwnd, TIMER_HIDE_OVERLAY);
                        if hov_changed || a.last_cursor_draw.elapsed().as_millis() >= 16 {
                            a.last_cursor_draw = Instant::now();
                            a.cursor_dirty = false;
                            a.draw_video_canvas(false);
                        } else {
                            a.cursor_dirty = true;
                        }
                        a.ensure_anim_timer();
                    } else if hov_changed {
                        a.draw_video_canvas(false);
                    }

                    if !a.ui.mouse_inside_main || (a.ui.mouse_x - dx).abs() > 1.5 || (a.ui.mouse_y - dy).abs() > 1.5 {
                        a.ui.mouse_inside_main = true;
                        a.ui.mouse_x = dx;
                        a.ui.mouse_y = dy;
                        if over_any_bar {
                            a.ui.last_mouse_move = Instant::now();
                            if !a.ui.overlay_visible && !a.ui.settings.open {
                                a.wake_overlay();
                            }
                        } else {
                            a.wake_overlay();
                        }
                    }
                } else if !a.ui.mouse_inside_main || (a.ui.mouse_x - dx).abs() > 1.5 || (a.ui.mouse_y - dy).abs() > 1.5 {
                    a.ui.mouse_inside_main = true;
                    a.ui.mouse_x = dx;
                    a.ui.mouse_y = dy;
                    a.wake_overlay();
                }

                if !a.ui.hold_speed_active {
                    if let Some((dx0, dy0)) = a.left_down_pt {
                        if (x - dx0).abs() + (y - dy0).abs() >= 5 {
                            a.left_dragged = true;
                            let _ = KillTimer(a.main_hwnd, TIMER_SINGLE_CLICK);
                            if a.hold_speed_mouse_armed {
                                let _ = KillTimer(a.main_hwnd, TIMER_HOLD_SPEED);
                                a.hold_speed_mouse_armed = false;
                            }
                            let zoomed = a.player.as_ref().map(|p| p.state.zoom > 0.01).unwrap_or(false);
                            if zoomed {
                                let (cw, ch) = a.client_size();
                                let now = Instant::now();
                                if let Some((px, py)) = a.pan_last_pt {
                                    let ddx = (x - px) as f64 / cw.max(1) as f64;
                                    let ddy = (y - py) as f64 / ch.max(1) as f64;
                                    if let Some(p) = a.player.as_mut() {
                                        let old_x = p.state.pan_x;
                                        let old_y = p.state.pan_y;
                                        p.add_pan(ddx, ddy);
                                        let nx = p.state.pan_x;
                                        let ny = p.state.pan_y;
                                        a.ui.anim.pan_x_anim.snap(nx as f32);
                                        a.ui.anim.pan_y_anim.snap(ny as f32);
                                        let dt = a
                                            .pan_last_time
                                            .map(|t| now.duration_since(t).as_secs_f32().clamp(0.004, 0.08))
                                            .unwrap_or(0.016);
                                        let vx = ((nx - old_x) as f32) / dt;
                                        let vy = ((ny - old_y) as f32) / dt;
                                        a.pan_vel_x = a.pan_vel_x * 0.45 + vx * 0.55;
                                        a.pan_vel_y = a.pan_vel_y * 0.45 + vy * 0.55;
                                        a.dirty_main = true;
                                    }
                                }
                                a.pan_last_pt = Some((x, y));
                                a.pan_last_time = Some(now);
                                a.ensure_anim_timer();
                            } else if !a.is_fullscreen() {
                                a.left_down_pt = None;
                                return true;
                            }
                        }
                    }
                }
                false
            })
            .unwrap_or(false);

            if start_drag {
                let _ = ReleaseCapture();
                let _ = SendMessageW(hwnd, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), cursor_lparam());
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            with_app(|a| {
                a.set_cursor_hidden(false);
                a.ui.mouse_inside_main = false;
                a.ui.mouse_inside_bar = false;
                a.ui.anim.cur_main_a.set_target(0.0);
                a.ui.anim.cur_title_a.set_target(0.0);
                a.ui.anim.cur_chrome_a.set_target(0.0);
                a.ui.anim.cur_bottom_a.set_target(0.0);
                a.ui.anim.seek_hover_t.set_target(0.0);
                a.ui.anim.vol_hover_t.set_target(0.0);
                if !a.is_loaded() || a.in_audio_layout() {
                    if a.ui.hovered_main.take().is_some() || a.ui.hovered_update_banner.take().is_some() {
                        a.dirty_main = true;
                    }
                    a.ensure_anim_timer();
                } else if a.is_unified_video() {
                    let changed = a.ui.hovered_chrome.take().is_some()
                        || a.ui.hovered_bottom.take().is_some()
                        || a.ui.hovered_update_banner.take().is_some()
                        || a.ui.seek_hover.active;
                    if a.ui.seek_hover.active {
                        a.ui.seek_hover.active = false;
                        a.ui.anim.thumb_alpha.set_target(0.0);
                    }
                    if changed {
                        a.draw_video_canvas(false);
                    }
                    a.ensure_anim_timer();
                }
                // Check if cursor really left entire window rect (not moving into floating bar)
                let mut cp = POINT::default();
                let _ = GetCursorPos(&mut cp);
                let mut wr = RECT::default();
                let _ = GetWindowRect(a.main_hwnd, &mut wr);
                if cp.x < wr.left || cp.x > wr.right || cp.y < wr.top || cp.y > wr.bottom {
                    a.arm_hide_timer(true);
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            let _ = SetFocus(hwnd);
            with_app(|a| {
                a.close_menus();
                let s = a.dpi_scale();
                let dx = x as f32 / s;
                let dy = y as f32 / s;

                if let Some(hit) = UiState::hit_test_list(&a.ui.hits_update_banner, dx, dy) {
                    match hit {
                        HitId::UpdateBannerApply => a.apply_available_update(),
                        HitId::UpdateBannerSkip => a.skip_available_update(),
                        HitId::UpdateBannerDismiss => a.dismiss_update_banner(),
                        _ => {}
                    }
                    return;
                }
                if a.ui.update_banner_rect.map(|r| r.contains(dx, dy)).unwrap_or(false) {
                    return;
                }

                if !a.is_loaded() || a.in_audio_layout() {
                    if let Some(hit) = UiState::hit_test_list(&a.ui.hits_main, dx, dy) {
                        if hit == HitId::AudioArt && a.in_audio_layout() {
                            a.art_swipe_down = Some((dx, Instant::now()));
                            a.art_swipe_dx = 0.0;
                            a.art_swipe_active = false;
                            SetCapture(hwnd);
                            return;
                        }
                        // Sustained press only on SetCapture-backed sliders; tactile spring impulse on buttons (never sticks!)
                        if matches!(hit, HitId::SeekBar | HitId::VolumeBar) {
                            a.ui.anim.press_swell.set_target(-0.55);
                        } else {
                            a.ui.anim.press_swell.impulse(-4.5);
                        }
                        a.ensure_anim_timer();
                        a.handle_bar_click(hit, dx, dy, hwnd);
                    } else {
                        a.drag_hwnd_origin = Some((hwnd, x, y));
                        SetCapture(hwnd);
                    }
                    return;
                }

                if a.is_unified_video() && a.ui.overlay_visible && !a.ui.settings.open {
                    if let Some(hit) = UiState::hit_test_list(&a.ui.hits_chrome, dx, dy)
                        .or_else(|| UiState::hit_test_list(&a.ui.hits_bottom, dx, dy))
                    {
                        if matches!(hit, HitId::SeekBar | HitId::VolumeBar) {
                            a.ui.anim.press_swell.set_target(-0.55);
                        } else {
                            a.ui.anim.press_swell.impulse(-4.5);
                        }
                        a.ensure_anim_timer();
                        a.handle_bar_click(hit, dx, dy, hwnd);
                        return;
                    }
                    if a.ui.video_title_rect.map(|r| r.contains(dx, dy)).unwrap_or(false) {
                        if !a.is_fullscreen() {
                            a.drag_hwnd_origin = Some((hwnd, x, y));
                            SetCapture(hwnd);
                        }
                        return;
                    }
                    if a.ui.video_chrome_rect.map(|r| r.contains(dx, dy)).unwrap_or(false)
                        || a.ui.video_bottom_rect.map(|r| r.contains(dx, dy)).unwrap_or(false)
                    {
                        return;
                    }
                }

                a.left_down_pt = Some((x, y));
                a.pan_last_pt = Some((x, y));
                a.pan_vel_x = 0.0;
                a.pan_vel_y = 0.0;
                a.pan_last_time = None;
                if let Some(p) = a.player.as_ref() {
                    a.ui.anim.pan_x_anim.snap(p.state.pan_x as f32);
                    a.ui.anim.pan_y_anim.snap(p.state.pan_y as f32);
                }
                a.left_dragged = false;
                a.hold_speed_suppressed_click = false;
                if a.can_engage_hold_speed() {
                    a.hold_speed_mouse_armed = true;
                    let _ = SetTimer(a.main_hwnd, TIMER_HOLD_SPEED, 280, None);
                }
                SetCapture(hwnd);
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            with_app(|a| {
                a.drag_hwnd_origin = None;
                a.ui.anim.press_swell.set_target(0.0);
                a.ensure_anim_timer();
                if let Some((_, t0)) = a.art_swipe_down.take() {
                    let _ = ReleaseCapture();
                    let was_active = a.art_swipe_active;
                    let swipe_dx = a.art_swipe_dx;
                    a.art_swipe_active = false;
                    a.art_swipe_dx = 0.0;
                    if was_active && a.in_audio_layout() {
                        let s = a.dpi_scale();
                        let (cw, ch) = a.client_size();
                        let lay = compute_audio_layout(cw as f32 / s, ch as f32 / s);
                        let thresh = (lay.art_rect.w * 0.24).clamp(32.0, 72.0);
                        let vel = swipe_dx / t0.elapsed().as_secs_f32().max(0.02);
                        let has_prev = a.playlist.has_prev()
                            || (a.config.loop_mode == LoopMode::All && a.playlist.items.len() > 1);
                        let has_next = a.playlist.has_next()
                            || (a.config.loop_mode == LoopMode::All && a.playlist.items.len() > 1);
                        if swipe_dx <= -thresh || (vel <= -240.0 && swipe_dx <= -18.0) {
                            if has_next {
                                a.next_file();
                                a.ui.anim.art_swipe_x.snap(lay.art_rect.w * 0.40);
                            }
                        } else if swipe_dx >= thresh || (vel >= 240.0 && swipe_dx >= 18.0) {
                            if has_prev {
                                a.prev_file();
                                a.ui.anim.art_swipe_x.snap(-lay.art_rect.w * 0.40);
                            }
                        }
                    }
                    a.ui.anim.art_swipe_x.set_target(0.0);
                    a.dirty_main = true;
                    a.ensure_anim_timer();
                    return;
                }
                if a.ui.dragging_seek || a.ui.dragging_volume {
                    let was_seek = a.ui.dragging_seek;
                    a.ui.dragging_seek = false;
                    a.ui.fine_scrub_scale = 1.0;
                    a.ui.dragging_volume = false;
                    if was_seek {
                        let s = a.dpi_scale();
                        let dx = x as f32 / s;
                        let dy = y as f32 / s;
                        if !a.ui.seek_bar_rect.contains(dx, dy) {
                            a.ui.seek_hover.active = false;
                            a.ui.anim.thumb_alpha.set_target(0.0);
                        }
                    }
                    let _ = ReleaseCapture();
                    if a.in_audio_layout() {
                        a.draw_main_window();
                    } else if a.is_unified_video() {
                        a.draw_video_canvas(false);
                    }
                    return;
                }
                let was_down = a.left_down_pt.take().is_some();
                let dragged = a.left_dragged;
                a.left_dragged = false;
                a.pan_last_pt = None;
                let pan_t = a.pan_last_time.take();
                let _ = ReleaseCapture();

                let suppress_click = a.hold_speed_suppressed_click || a.ui.hold_speed_active;
                if suppress_click || a.hold_speed_mouse_armed {
                    a.hold_speed_suppressed_click = false;
                    a.release_hold_speed();
                }

                // Launch gentle inertial pan glide if user flicked a zoomed video/image
                if dragged && a.config.smooth_zoom_pan {
                    let zoomed = a.player.as_ref().map(|p| p.state.zoom > 0.01).unwrap_or(false);
                    if zoomed && pan_t.map(|t| t.elapsed().as_millis() <= 60).unwrap_or(false) {
                        let speed = a.pan_vel_x.hypot(a.pan_vel_y);
                        if speed > 0.025 {
                            if let Some(p) = a.player.as_ref() {
                                let vx = a.pan_vel_x.clamp(-2.5, 2.5);
                                let vy = a.pan_vel_y.clamp(-2.5, 2.5);
                                let z = p.state.zoom as f32;
                                let px = p.state.pan_x as f32;
                                let py = p.state.pan_y as f32;
                                a.ui.anim.zoom_anim.snap(z);
                                a.ui.anim.pan_x_anim.snap(px);
                                a.ui.anim.pan_y_anim.snap(py);
                                a.ui.anim.pan_x_anim.velocity = vx * 0.65;
                                a.ui.anim.pan_y_anim.velocity = vy * 0.65;
                                a.ui.anim.pan_x_anim.set_target((px + vx * 0.13).clamp(-2.0, 2.0));
                                a.ui.anim.pan_y_anim.set_target((py + vy * 0.13).clamp(-2.0, 2.0));
                                a.ensure_anim_timer();
                            }
                        }
                    }
                }

                if was_down && !dragged && !suppress_click && a.is_loaded() && !a.is_still_image() && !a.in_audio_layout() {
                    if a.config.mouse.left_click == LeftClickAction::PlayPause {
                        let (cw, _) = a.client_size();
                        let fx = x as f32 / cw.max(1) as f32;
                        let on_edge = a.config.edge_dblclick_seek && (fx < 0.25 || fx > 0.75);
                        if a.config.mouse.double_click == DoubleClickAction::None && !on_edge {
                            a.execute_action(Action::PlayPause);
                        } else {
                            let delay = GetDoubleClickTime().clamp(150, 240);
                            let _ = SetTimer(a.main_hwnd, TIMER_SINGLE_CLICK, delay, None);
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = lparam_xy(lparam);
            with_app(|a| {
                let _ = KillTimer(a.main_hwnd, TIMER_SINGLE_CLICK);
                a.release_hold_speed();
                a.hold_speed_suppressed_click = false;
                a.left_down_pt = None;
                a.left_dragged = false;
                a.drag_hwnd_origin = None;
                if !a.is_loaded() {
                    return;
                }
                let s = a.dpi_scale();
                let dx = x as f32 / s;
                let dy = y as f32 / s;
                if a.ui.update_banner_rect.map(|r| r.contains(dx, dy)).unwrap_or(false) {
                    return;
                }
                if a.in_audio_layout() {
                    let hit = UiState::hit_test_list(&a.ui.hits_main, dx, dy);
                    if hit.is_some() && !matches!(hit, Some(HitId::AudioVisArea)) {
                        return;
                    }
                    if a.config.edge_dblclick_seek {
                        let (cw, _) = a.client_size();
                        let fx = x as f32 / cw.max(1) as f32;
                        let step = a.config.edge_seek_sec;
                        if fx < 0.25 {
                            let est = a.player.as_ref().map(|p| (p.state.time_pos - step).max(0.0));
                            a.mark_manual_seek(est);
                            if let Some(p) = a.player.as_mut() {
                                p.seek_relative(-step);
                            }
                            a.trigger_seek_ripple(-step);
                        } else if fx > 0.75 {
                            let est = a.player.as_ref().map(|p| p.state.time_pos + step);
                            a.mark_manual_seek(est);
                            if let Some(p) = a.player.as_mut() {
                                p.seek_relative(step);
                            }
                            a.trigger_seek_ripple(step);
                        }
                    }
                    return;
                }
                if a.is_unified_video() && a.ui.overlay_visible && !a.ui.settings.open {
                    if a.ui.video_title_rect.map(|r| r.contains(dx, dy)).unwrap_or(false) {
                        a.toggle_maximize();
                        return;
                    }
                    if a.ui.video_chrome_rect.map(|r| r.contains(dx, dy)).unwrap_or(false)
                        || a.ui.video_info_btn_rect.map(|r| r.contains(dx, dy)).unwrap_or(false)
                        || a.ui.video_playlist_btn_rect.map(|r| r.contains(dx, dy)).unwrap_or(false)
                        || a.ui.video_bottom_rect.map(|r| r.contains(dx, dy)).unwrap_or(false)
                    {
                        return;
                    }
                }
                if !a.is_still_image() && a.config.edge_dblclick_seek {
                    let (cw, _) = a.client_size();
                    let fx = x as f32 / cw.max(1) as f32;
                    let step = a.config.edge_seek_sec;
                    if fx < 0.25 {
                        let est = a.player.as_ref().map(|p| (p.state.time_pos - step).max(0.0));
                        a.mark_manual_seek(est);
                        if let Some(p) = a.player.as_mut() {
                            p.seek_relative(-step);
                        }
                        a.trigger_seek_ripple(-step);
                        return;
                    } else if fx > 0.75 {
                        let est = a.player.as_ref().map(|p| p.state.time_pos + step);
                        a.mark_manual_seek(est);
                        if let Some(p) = a.player.as_mut() {
                            p.seek_relative(step);
                        }
                        a.trigger_seek_ripple(step);
                        return;
                    }
                }
                match a.config.mouse.double_click {
                    DoubleClickAction::Fullscreen => a.execute_action(Action::Fullscreen),
                    DoubleClickAction::OriginalSize => a.execute_action(Action::OriginalSize),
                    DoubleClickAction::None => {}
                }
            });
            return LRESULT(0);
        }
        WM_MBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            with_app(|a| {
                if !a.is_loaded() || a.in_audio_layout() || a.ui.settings.open {
                    return;
                }
                if a.is_unified_video() && a.ui.overlay_visible {
                    let s = a.dpi_scale();
                    let dx = x as f32 / s;
                    let dy = y as f32 / s;
                    if a.ui.video_title_rect.map(|r| r.contains(dx, dy)).unwrap_or(false)
                        || a.ui.video_info_btn_rect.map(|r| r.contains(dx, dy)).unwrap_or(false)
                        || a.ui.video_playlist_btn_rect.map(|r| r.contains(dx, dy)).unwrap_or(false)
                        || a.ui.video_chrome_rect.map(|r| r.contains(dx, dy)).unwrap_or(false)
                        || a.ui.video_bottom_rect.map(|r| r.contains(dx, dy)).unwrap_or(false)
                    {
                        return;
                    }
                }
                match a.config.mouse.middle_click {
                    MiddleClickAction::Mute => a.execute_action(Action::Mute),
                    MiddleClickAction::PlayPause => a.execute_action(Action::PlayPause),
                    MiddleClickAction::Fullscreen => a.execute_action(Action::Fullscreen),
                    MiddleClickAction::OriginalSize => a.execute_action(Action::OriginalSize),
                    MiddleClickAction::None => {}
                }
            });
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            with_app(|a| {
                let s = a.dpi_scale();
                if a.is_unified_video()
                    && a.is_loaded()
                    && !a.in_audio_layout()
                    && a.ui.overlay_visible
                    && !a.ui.settings.open
                    && UiState::hit_test_list(&a.ui.hits_bottom, x as f32 / s, y as f32 / s)
                        == Some(HitId::BtnSpeed)
                {
                    a.execute_action(Action::SpeedReset);
                } else {
                    a.open_context_menu_at_cursor();
                }
            });
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
            with_app(|a| a.handle_mouse_wheel(delta));
            return LRESULT(0);
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam.0 as u32;
            let is_repeat = (lparam.0 & (1 << 30)) != 0;
            // Allow standard Windows Alt+F4 and Alt+Space system menu
            if msg == WM_SYSKEYDOWN && (vk == 0x73 || vk == 0x20) {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            with_app(|a| a.handle_key_down(vk, is_repeat));
            return LRESULT(0);
        }
        WM_KEYUP | WM_SYSKEYUP => {
            let vk = wparam.0 as u32;
            with_app(|a| a.handle_key_up(vk));
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let hand = with_app(|a| {
                    if !a.is_loaded() || a.in_audio_layout() {
                        Some(is_interactive_hit(a.ui.hovered_main.as_ref()))
                    } else if a.is_unified_video() {
                        Some(
                            is_interactive_hit(a.ui.hovered_chrome.as_ref())
                                || is_interactive_hit(a.ui.hovered_bottom.as_ref()),
                        )
                    } else {
                        None
                    }
                })
                .flatten();
                if let Some(is_hand) = hand {
                    if let Ok(c) = LoadCursorW(None, if is_hand { IDC_HAND } else { IDC_ARROW }) {
                        SetCursor(c);
                        return LRESULT(1);
                    }
                }
            }
        }
        WM_DROPFILES => {
            let files = extract_dropped_files(HDROP(wparam.0 as *mut c_void));
            with_app(|a| a.open_paths(files));
            return LRESULT(0);
        }
        WM_COPYDATA => {
            let cds = unsafe { (lparam.0 as *const COPYDATASTRUCT).as_ref() };
            if let Some(cds) = cds {
                if cds.dwData == crate::COPYDATA_OPEN_PATHS_MAGIC
                    && (cds.cbData as usize) <= 1024 * 1024
                    && (!cds.lpData.is_null() || cds.cbData == 0)
                {
                    let bytes = if cds.cbData == 0 {
                        &[][..]
                    } else {
                        unsafe { std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize) }
                    };
                    if let Ok(list) = serde_json::from_slice::<Vec<String>>(bytes) {
                        let paths: Vec<PathBuf> = list.into_iter().map(PathBuf::from).collect();
                        unsafe {
                            if IsIconic(hwnd).as_bool() {
                                let _ = ShowWindow(hwnd, SW_RESTORE);
                            }
                            let _ = SetForegroundWindow(hwnd);
                        }
                        if !paths.is_empty() {
                            with_app(|a| a.open_paths(paths));
                        }
                        return LRESULT(1);
                    }
                }
            }
            return LRESULT(0);
        }
        WM_APP_SMTC_CMD => {
            let cmd = wparam.0;
            with_app(|a| match cmd {
                SMTC_CMD_PLAY => {
                    let paused_or_eof = a.player.as_ref().map(|p| p.state.paused || p.state.eof_reached).unwrap_or(false);
                    if paused_or_eof {
                        a.execute_action(Action::PlayPause);
                    }
                }
                SMTC_CMD_PAUSE => {
                    let playing = a.player.as_ref().map(|p| p.state.loaded && !p.state.paused && !p.state.eof_reached).unwrap_or(false);
                    if playing {
                        a.execute_action(Action::PlayPause);
                    }
                }
                SMTC_CMD_STOP => {
                    a.cancel_audio_micro_fade(MicroFadeCancelMode::CommitAndRestore);
                    if let Some(p) = a.player.as_mut() {
                        if !p.state.paused {
                            p.toggle_pause();
                        }
                        p.seek_absolute(0.0);
                    }
                    a.sync_smtc();
                    a.sync_floating_geometry_and_draw();
                }
                SMTC_CMD_NEXT => a.execute_action(Action::NextFile),
                SMTC_CMD_PREV => a.execute_action(Action::PrevFile),
                _ => {}
            });
            return LRESULT(0);
        }
        WM_APP_UPDATE_EVENT => {
            with_app(|a| a.on_update_event());
            return LRESULT(0);
        }
        WM_APP_MPV_WAKEUP => {
            with_app(|a| a.on_mpv_events());
            return LRESULT(0);
        }
        WM_APP_THUMB_READY => {
            with_app(|a| {
                if a.ui.seek_hover.active {
                    let (hx, hy) = if a.is_unified_video() {
                        let (bx, by) = a.ui.video_bottom_rect.map(|b| (b.x, b.y)).unwrap_or((0.0, 0.0));
                        (bx + a.ui.seek_hover.hover_x, by + a.ui.seek_hover.hover_y)
                    } else {
                        (a.ui.seek_hover.hover_x, a.ui.seek_hover.hover_y)
                    };
                    a.update_seek_hover(hx, hy, true);
                }
            });
            return LRESULT(0);
        }
        WM_APP_IMAGE_READY => {
            with_app(|a| {
                let item = a.image_cache.as_ref().and_then(|ic| ic.take_ready());
                if let Some((gen, path, res)) = item {
                    if gen == a.image_gen {
                        match res {
                            Ok(Some(img)) => a.activate_still_image(img),
                            Ok(None) | Err(()) => {
                                a.active_still_image = None;
                                if let Some(p) = a.player.as_mut() {
                                    a.video_frame_valid = false;
                                    a.res.invalidate_canvas();
                                    p.load_file(&path);
                                }
                                a.sync_floating_geometry_and_draw();
                            }
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_APP_SILENCE_READY => {
            with_app(|a| {
                let res = a.silence_worker.as_ref().and_then(|sw| sw.take_result());
                if let Some(r) = res {
                    if r.generation == a.silence_generation {
                        a.active_silence_bounds = Some(r.bounds);
                        if a.config.skip_silence_enabled {
                            a.try_apply_leading_silence_skip();
                        }
                        if a.config.effective_loudness_norm_mode() == LoudnessNormMode::TrackLufs {
                            a.apply_track_lufs_from_bounds(r.bounds);
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_APP_META_READY => {
            with_app(|a| {
                let item = a.meta_worker.as_ref().and_then(|mw| mw.take_result());
                if let Some((gen, meta)) = item {
                    if gen == a.meta_generation {
                        let had_cover = a.prev_audio_cover.is_some() || a.audio_meta.cover.is_some();
                        if let Some(cur_cov) = a.audio_meta.cover.take() {
                            a.prev_audio_cover = Some(cur_cov);
                        }
                        let new_has_cover = meta.cover.is_some();
                        a.audio_meta = meta;
                        if had_cover || new_has_cover {
                            a.ui.anim.art_xfade_t.snap(0.0);
                            a.ui.anim.art_xfade_t.set_target(1.0);
                            a.ensure_anim_timer();
                        }
                        a.sync_accent_color();
                        if a.in_audio_layout() {
                            a.draw_main_window();
                            if a.ui.settings.open {
                                a.draw_settings();
                            }
                            if a.ui.context_menu.is_some() {
                                a.draw_menu();
                                a.draw_submenu();
                            }
                            if a.ui.toast_render_text().is_some() {
                                a.redraw_toast_if_visible();
                            }
                        }
                        a.refresh_media_info_if_open();
                        a.sync_smtc();
                    }
                }
            });
            return LRESULT(0);
        }
        WM_APP_MPV_RENDER => {
            with_app(|a| {
                if a.is_minimized() || !a.is_loaded() || a.in_audio_layout() || !a.is_unified_video() {
                    if let Some(p) = a.player.as_ref() {
                        let _ = p.poll_render_update();
                    }
                    return;
                }
                a.draw_video_canvas(false);
            });
            return LRESULT(0);
        }
        WM_APP_SYNC_GEOM => {
            with_app(|a| a.sync_floating_geometry_and_draw());
            return LRESULT(0);
        }
        WM_APP_OPEN_DIALOG => {
            let (dlg, lang) = with_app(|a| {
                a.hide_video_floating_bars();
                (a.pending_dialog.take(), a.config.ui_language)
            })
            .unwrap_or((None, UiLanguage::Japanese));
            if let Some(d) = dlg {
                let owner = with_app(|a| if a.ui.settings.open { a.settings_hwnd } else { a.main_hwnd })
                    .unwrap_or(hwnd);
                match d {
                    PendingDialog::OpenMedia => {
                        let files = dialogs::open_media_files_dialog(owner, lang);
                        with_app(|a| a.open_paths(files));
                    }
                    PendingDialog::OpenSubtitle => {
                        if let Some(p) = dialogs::open_subtitle_dialog(owner, lang) {
                            with_app(|a| {
                                if let Some(pl) = a.player.as_ref() {
                                    pl.add_subtitle(&p);
                                }
                                let msg = a.t("外部字幕を読み込みました", "External subtitle loaded");
                                a.show_toast(msg);
                            });
                        }
                    }
                    PendingDialog::PickScreenshotDir => {
                        let title = tr(lang, "スクリーンショット保存先を選択", "Select Screenshot Folder");
                        if let Some(dir) = dialogs::pick_folder_dialog(owner, title) {
                            with_app(|a| {
                                a.config.screenshot_dir = dir.to_string_lossy().into_owned();
                                a.schedule_config_save();
                                a.draw_settings();
                            });
                        }
                    }
                    PendingDialog::ExportConfig => {
                        if let Some(dest) = dialogs::save_config_dialog(owner, lang) {
                            with_app(|a| {
                                a.sync_active_playback_state_to_config();
                                match a.config.export_to_path(&dest) {
                                    Ok(()) => {
                                        a.ui.settings.status_msg = a.t("設定をエクスポートしました。", "Settings exported successfully.").into();
                                    }
                                    Err(e) => {
                                        a.ui.settings.status_msg = format!("{}: {}", a.t("エクスポート失敗", "Export failed"), e);
                                    }
                                }
                                a.draw_settings();
                            });
                        }
                    }
                    PendingDialog::ImportConfig => {
                        if let Some(src) = dialogs::open_config_dialog(owner, lang) {
                            with_app(|a| {
                                match AppConfig::import_from_path(&src) {
                                    Ok(mut imported) => {
                                        // Preserve current window geometry so the active window doesn't jump off-screen
                                        imported.window_x = a.config.window_x;
                                        imported.window_y = a.config.window_y;
                                        imported.window_w = a.config.window_w;
                                        imported.window_h = a.config.window_h;
                                        imported.window_maximized = a.config.window_maximized;
                                        imported.audio_window_x = a.config.audio_window_x;
                                        imported.audio_window_y = a.config.audio_window_y;
                                        imported.audio_window_w = a.config.audio_window_w;
                                        imported.audio_window_h = a.config.audio_window_h;
                                        imported.audio_window_maximized = a.config.audio_window_maximized;
                                        a.config = imported;
                                        a.save_config_now();
                                        a.ui.settings.status_msg = a.t("設定をインポートしました。", "Settings imported successfully.").into();
                                        a.apply_full_config_live();
                                    }
                                    Err(e) => {
                                        a.ui.settings.status_msg = format!("{}: {}", a.t("インポート失敗", "Import failed"), e);
                                        a.draw_settings();
                                    }
                                }
                            });
                        }
                    }
                    PendingDialog::ImportEqProfile => {
                        if let Some(src) = dialogs::open_eq_profile_dialog(owner, lang) {
                            with_app(|a| {
                                match import_profiles_from_path(&src) {
                                    Ok(profs) => {
                                        let count = profs.len();
                                        let mut last_idx = None;
                                        for p in profs {
                                            last_idx = Some(a.config.add_or_replace_eq_profile(p));
                                        }
                                        if let Some(idx) = last_idx {
                                            let is_peq = !a.config.eq_profiles[idx].bands.is_empty();
                                            a.select_eq_profile_index(idx, true);
                                            if is_peq {
                                                a.ui.settings.eq_editor_mode = EqEditorMode::Parametric;
                                            }
                                            a.ui.settings.eq_status_msg = if is_en(lang) {
                                                format!("Imported {} EQ profile(s): {}", count, a.config.custom_eq.name)
                                            } else {
                                                format!("{} 件の EQ プロファイルを読み込みました: {}", count, a.config.custom_eq.name)
                                            };
                                        }
                                        a.save_config_now();
                                        a.draw_settings();
                                    }
                                    Err(e) => {
                                        a.ui.settings.eq_status_msg = format!("{}: {}", a.t("EQ 読込失敗", "EQ import failed"), e);
                                        a.draw_settings();
                                    }
                                }
                            });
                        }
                    }
                    PendingDialog::ExportEqProfile => {
                        let suggested = with_app(|a| a.config.active_eq_display_name())
                            .unwrap_or_else(|| "custom-eq".into());
                        if let Some(dest) = dialogs::save_eq_profile_dialog(owner, lang, &suggested) {
                            with_app(|a| {
                                let prof = if a.config.eq_custom_enabled {
                                    a.config.custom_eq.clone()
                                } else {
                                    EqProfile::from_preset(a.config.eq_preset)
                                };
                                match prof.export_to_path(&dest) {
                                    Ok(()) => {
                                        a.ui.settings.eq_status_msg = a.t("EQ プロファイルを書き出しました", "EQ profile exported").into();
                                    }
                                    Err(e) => {
                                        a.ui.settings.eq_status_msg = format!("{}: {}", a.t("EQ 書出失敗", "EQ export failed"), e);
                                    }
                                }
                                a.draw_settings();
                            });
                        }
                    }
                }
                with_app(|a| a.sync_floating_geometry_and_draw());
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_HIDE_OVERLAY => {
                    with_app(|a| a.on_hide_overlay_timer());
                }
                TIMER_SINGLE_CLICK => {
                    let _ = KillTimer(hwnd, TIMER_SINGLE_CLICK);
                    with_app(|a| a.execute_action(Action::PlayPause));
                }
                TIMER_TOAST_HIDE => {
                    let _ = KillTimer(hwnd, TIMER_TOAST_HIDE);
                    with_app(|a| {
                        a.ui.anim.toast_alpha.set_target(0.0);
                        a.ui.anim.toast_scale.set_target(0.95);
                        a.ensure_anim_timer();
                    });
                }
                TIMER_INFO_REFRESH => {
                    with_app(|a| a.refresh_media_info_if_open());
                }
                TIMER_SLIDESHOW => {
                    with_app(|a| {
                        if !a.slideshow_active || !a.is_still_image() || a.is_minimized() {
                            if !a.is_still_image() {
                                a.stop_slideshow();
                            }
                            return;
                        }
                        if let Some(p) = a.playlist.move_next_wrap(true).cloned() {
                            a.load_current_file(&p);
                        } else {
                            a.stop_slideshow();
                            a.sync_floating_geometry_and_draw();
                        }
                    });
                }
                TIMER_AUTO_UPDATE => {
                    let _ = KillTimer(hwnd, TIMER_AUTO_UPDATE);
                    with_app(|a| {
                        if a.config.auto_check_updates && !a.closing {
                            a.updater.check_now(false, a.portable_mode, exe_dir());
                        }
                    });
                }
                TIMER_SLEEP_TICK => {
                    with_app(|a| a.on_sleep_timer_tick());
                }
                TIMER_HOLD_SPEED => {
                    let _ = KillTimer(hwnd, TIMER_HOLD_SPEED);
                    with_app(|a| {
                        if a.hold_speed_mouse_armed && !a.left_dragged {
                            a.hold_speed_suppressed_click = true;
                            a.engage_hold_speed();
                        } else if a.hold_speed_key_armed {
                            a.engage_hold_speed();
                        }
                    });
                }
                TIMER_VSR_DEBOUNCE => {
                    let _ = KillTimer(hwnd, TIMER_VSR_DEBOUNCE);
                    with_app(|a| {
                        if let Some(p) = a.player.as_mut() {
                            p.poll_debounced_vsr();
                        }
                    });
                }
                TIMER_SAVE_CONFIG => {
                    with_app(|a| {
                        a.sync_active_playback_state_to_config();
                        a.save_config_now();
                    });
                }
                TIMER_SUBMENU_CLOSE => {
                    let _ = KillTimer(hwnd, TIMER_SUBMENU_CLOSE);
                    with_app(|a| {
                        // Only close submenu if cursor is not currently inside submenu_hwnd
                        let mut cp = POINT::default();
                        let _ = GetCursorPos(&mut cp);
                        let mut src = RECT::default();
                        let _ = GetWindowRect(a.submenu_hwnd, &mut src);
                        let inside_sub = cp.x >= src.left && cp.x <= src.right && cp.y >= src.top && cp.y <= src.bottom;
                        if !inside_sub {
                            if let Some(m) = a.ui.context_menu.as_mut() {
                                m.open_sub = None;
                            }
                            let _ = ShowWindow(a.submenu_hwnd, SW_HIDE);
                        }
                    });
                }
                TIMER_ANIM => {
                    with_app(|a| a.on_anim_tick());
                }
                _ => {}
            }
            return LRESULT(0);
        }
        WM_CLOSE => {
            // CRITICAL lifecycle order: save config, hide immediately, arm watchdog,
            // terminate libmpv/workers BEFORE DestroyWindow!
            let mut proceed = false;
            with_app(|a| {
                if a.closing {
                    return;
                }
                a.closing = true;
                proceed = true;
                a.save_window_geometry_to_config();
                let _ = ShowWindow(a.main_hwnd, SW_HIDE);
                let watchdog_ms = if a.updater.is_applying() { 6500 } else { 2500 };
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(watchdog_ms));
                    std::process::exit(0);
                });
                a.shutdown_engines();
            });
            if proceed {
                let _ = DestroyWindow(hwnd);
            }
            return LRESULT(0);
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn canvas_host_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => return LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let _ = ValidateRect(hwnd, None);
            with_app(|a| {
                if !a.is_loaded() || a.in_audio_layout() {
                    a.draw_main_window();
                } else if a.is_unified_video() {
                    a.draw_video_canvas(false);
                }
            });
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn video_host_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn floating_bar_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let _ = ValidateRect(hwnd, None);
            with_app(|a| {
                if hwnd == a.top_title_hwnd || hwnd == a.top_chrome_hwnd {
                    a.draw_top_bars();
                } else if hwnd == a.bottom_hwnd {
                    a.draw_bottom_bar();
                }
            });
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            with_app(|a| a.reset_all_drags());
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            track_leave(hwnd);
            let drag_main = with_app(|a| {
                a.ui.mouse_inside_bar = true;
                let _ = KillTimer(a.main_hwnd, TIMER_HIDE_OVERLAY);
                // Re-materialize immediately if cursor catches a floating bar mid fade-out
                if !a.ui.overlay_visible {
                    a.ui.overlay_visible = true;
                    a.ui.anim.overlay_alpha.set_target(1.0);
                    a.ui.anim.overlay_slide.set_target(0.0);
                    a.ensure_anim_timer();
                }
                let s = dpi_scale_for(hwnd);
                let dx = x as f32 / s;
                let dy = y as f32 / s;

                if hwnd == a.top_title_hwnd {
                    a.ui.anim.cur_title = (dx, dy);
                    a.ui.anim.cur_title_a.set_target(1.0);
                    if a.last_cursor_draw.elapsed().as_millis() >= 16 {
                        a.last_cursor_draw = Instant::now();
                        a.cursor_dirty = false;
                        a.draw_top_bars();
                    } else {
                        a.cursor_dirty = true;
                    }
                    a.ensure_anim_timer();
                    if let Some((oh, ox, oy)) = a.drag_hwnd_origin {
                        if oh == hwnd && (x - ox).abs() + (y - oy).abs() >= 5 {
                            a.drag_hwnd_origin = None;
                            return Some(a.main_hwnd);
                        }
                    }
                } else if hwnd == a.top_chrome_hwnd {
                    a.ui.anim.cur_chrome = (dx, dy);
                    a.ui.anim.cur_chrome_a.set_target(1.0);
                    let nh = UiState::hit_test_list(&a.ui.hits_chrome, dx, dy);
                    let hov_changed = nh != a.ui.hovered_chrome;
                    a.ui.hovered_chrome = nh;
                    if hov_changed || a.last_cursor_draw.elapsed().as_millis() >= 16 {
                        a.last_cursor_draw = Instant::now();
                        a.cursor_dirty = false;
                        a.draw_top_bars();
                    } else {
                        a.cursor_dirty = true;
                    }
                    a.ensure_anim_timer();
                } else if hwnd == a.bottom_hwnd {
                    a.ui.anim.cur_bottom = (dx, dy);
                    a.ui.anim.cur_bottom_a.set_target(1.0);
                    if a.ui.dragging_seek {
                        a.seek_to_point(dx, dy);
                        let draw_thumb = a.last_cursor_draw.elapsed().as_millis() >= 16;
                        if draw_thumb {
                            a.last_cursor_draw = Instant::now();
                            a.cursor_dirty = false;
                        } else {
                            a.cursor_dirty = true;
                        }
                        a.update_seek_hover(dx, dy, draw_thumb);
                        return None;
                    }
                    if a.ui.dragging_volume {
                        a.volume_to_point(dx, dy);
                        return None;
                    }
                    let nh = UiState::hit_test_list(&a.ui.hits_bottom, dx, dy);
                    let hov_changed = nh != a.ui.hovered_bottom;
                    let is_seek = nh == Some(HitId::SeekBar);
                    let should_draw = hov_changed || a.last_cursor_draw.elapsed().as_millis() >= 16;
                    a.ui.anim.seek_hover_t.set_target(if is_seek || a.ui.dragging_seek { 1.0 } else { 0.0 });
                    a.ui.anim.vol_hover_t.set_target(if nh == Some(HitId::VolumeBar) || a.ui.dragging_volume { 1.0 } else { 0.0 });
                    if is_seek {
                        a.update_seek_hover(dx, dy, should_draw);
                    } else if a.ui.seek_hover.active {
                        a.ui.seek_hover.active = false;
                        a.ui.anim.thumb_alpha.set_target(0.0);
                    }
                    a.ui.hovered_bottom = nh;
                    if should_draw {
                        a.last_cursor_draw = Instant::now();
                        a.cursor_dirty = false;
                        a.draw_bottom_bar();
                    } else {
                        a.cursor_dirty = true;
                    }
                    a.ensure_anim_timer();
                }
                None
            })
            .flatten();

            if let Some(mhwnd) = drag_main {
                let _ = ReleaseCapture();
                let _ = SendMessageW(mhwnd, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), cursor_lparam());
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            with_app(|a| {
                a.ui.mouse_inside_bar = false;
                if hwnd == a.top_title_hwnd {
                    a.ui.anim.cur_title_a.set_target(0.0);
                    a.ensure_anim_timer();
                } else if hwnd == a.top_chrome_hwnd {
                    a.ui.anim.cur_chrome_a.set_target(0.0);
                    if a.ui.hovered_chrome.take().is_some() {
                        a.draw_top_bars();
                    }
                    a.ensure_anim_timer();
                } else if hwnd == a.bottom_hwnd {
                    a.ui.anim.cur_bottom_a.set_target(0.0);
                    a.ui.anim.seek_hover_t.set_target(0.0);
                    a.ui.anim.vol_hover_t.set_target(0.0);
                    let changed = a.ui.hovered_bottom.take().is_some();
                    if !a.ui.dragging_seek && a.ui.seek_hover.active {
                        a.ui.seek_hover.active = false;
                        a.ui.anim.thumb_alpha.set_target(0.0);
                        a.draw_bottom_bar();
                    } else if changed {
                        a.draw_bottom_bar();
                    }
                    a.ensure_anim_timer();
                }
                a.arm_hide_timer(false);
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            let mhwnd = with_app(|a| {
                a.close_menus();
                if !a.ui.overlay_visible {
                    a.ui.overlay_visible = true;
                    a.ui.anim.overlay_alpha.set_target(1.0);
                    a.ui.anim.overlay_slide.set_target(0.0);
                }
                let s = dpi_scale_for(hwnd);
                let dx = x as f32 / s;
                let dy = y as f32 / s;
                if hwnd == a.top_title_hwnd {
                    if !a.is_fullscreen() {
                        a.drag_hwnd_origin = Some((hwnd, x, y));
                        SetCapture(hwnd);
                    }
                } else if hwnd == a.top_chrome_hwnd {
                    if let Some(hit) = UiState::hit_test_list(&a.ui.hits_chrome, dx, dy) {
                        a.ui.anim.press_swell.impulse(-4.5);
                        a.ensure_anim_timer();
                        a.handle_bar_click(hit, dx, dy, hwnd);
                    }
                } else if hwnd == a.bottom_hwnd {
                    if let Some(hit) = UiState::hit_test_list(&a.ui.hits_bottom, dx, dy) {
                        if matches!(hit, HitId::SeekBar | HitId::VolumeBar) {
                            a.ui.anim.press_swell.set_target(-0.55);
                        } else {
                            a.ui.anim.press_swell.impulse(-4.5);
                        }
                        a.ensure_anim_timer();
                        a.handle_bar_click(hit, dx, dy, hwnd);
                    }
                }
                if a.ui.settings.open { None } else { Some(a.main_hwnd) }
            })
            .flatten();
            if let Some(mh) = mhwnd {
                let _ = SetForegroundWindow(mh);
                let _ = SetFocus(mh);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            with_app(|a| {
                a.drag_hwnd_origin = None;
                a.ui.anim.press_swell.set_target(0.0);
                a.ensure_anim_timer();
                if a.ui.dragging_seek || a.ui.dragging_volume {
                    let was_seek = a.ui.dragging_seek;
                    a.ui.dragging_seek = false;
                    a.ui.fine_scrub_scale = 1.0;
                    a.ui.dragging_volume = false;
                    if was_seek {
                        let s = dpi_scale_for(hwnd);
                        let dx = x as f32 / s;
                        let dy = y as f32 / s;
                        if !a.ui.seek_bar_rect.contains(dx, dy) {
                            a.ui.seek_hover.active = false;
                            a.ui.anim.thumb_alpha.set_target(0.0);
                        }
                    }
                    let _ = ReleaseCapture();
                    a.draw_bottom_bar();
                    a.arm_hide_timer(false);
                } else {
                    let _ = ReleaseCapture();
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONDBLCLK => {
            if with_app(|a| hwnd == a.top_title_hwnd).unwrap_or(false) {
                with_app(|a| a.toggle_maximize());
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            with_app(|a| {
                let s = dpi_scale_for(hwnd);
                if hwnd == a.bottom_hwnd
                    && UiState::hit_test_list(&a.ui.hits_bottom, x as f32 / s, y as f32 / s)
                        == Some(HitId::BtnSpeed)
                {
                    a.execute_action(Action::SpeedReset);
                } else {
                    a.open_context_menu_at_cursor();
                }
            });
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
            with_app(|a| a.handle_mouse_wheel(delta));
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            let hand = with_app(|a| {
                if hwnd == a.top_chrome_hwnd {
                    is_interactive_hit(a.ui.hovered_chrome.as_ref())
                } else if hwnd == a.bottom_hwnd {
                    is_interactive_hit(a.ui.hovered_bottom.as_ref())
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if let Ok(c) = LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }) {
                SetCursor(c);
                return LRESULT(1);
            }
        }
        WM_DROPFILES => {
            let files = extract_dropped_files(HDROP(wparam.0 as *mut c_void));
            with_app(|a| a.open_paths(files));
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn menu_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let _ = ValidateRect(hwnd, None);
            with_app(|a| {
                if hwnd == a.menu_hwnd {
                    a.draw_menu();
                } else if hwnd == a.submenu_hwnd {
                    a.draw_submenu();
                }
            });
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            track_leave(hwnd);
            with_app(|a| {
                let s = dpi_scale_for(hwnd);
                let dx = x as f32 / s;
                let dy = y as f32 / s;

                if hwnd == a.menu_hwnd {
                    a.ui.anim.cur_menu = (dx, dy);
                    a.ui.anim.cur_menu_a.set_target(1.0);
                    let hit_idx = a.ui.context_menu.as_ref().and_then(|m| {
                        m.item_rects.iter().enumerate().find_map(|(i, r)| {
                            if r.contains(dx, dy) { Some(i) } else { None }
                        })
                    });
                    let prev = a.ui.context_menu.as_ref().and_then(|m| m.hovered_main);
                    if let Some(m) = a.ui.context_menu.as_mut() {
                        m.hovered_main = hit_idx;
                    }
                    if let Some(idx) = hit_idx {
                        let row_y = a.ui.context_menu.as_ref().and_then(|m| m.item_rects.get(idx)).map(|r| r.y);
                        let enabled = a.ui.context_menu.as_ref().and_then(|m| m.items.get(idx)).map(|e| e.enabled).unwrap_or(false);
                        if let (Some(ry), true) = (row_y, enabled) {
                            if !a.ui.anim.menu_hover_seeded {
                                a.ui.anim.menu_hover_y.snap(ry);
                                a.ui.anim.menu_hover_seeded = true;
                            } else {
                                a.ui.anim.menu_hover_y.set_target(ry);
                            }
                            a.ui.anim.menu_hover_a.set_target(1.0);
                        } else {
                            a.ui.anim.menu_hover_a.set_target(0.0);
                        }
                    } else {
                        a.ui.anim.menu_hover_a.set_target(0.0);
                    }
                    if hit_idx != prev || a.last_cursor_draw.elapsed().as_millis() >= 10 {
                        a.last_cursor_draw = Instant::now();
                        a.cursor_dirty = false;
                        a.draw_menu();
                    } else {
                        a.cursor_dirty = true;
                    }
                    a.ensure_anim_timer();
                    if hit_idx != prev {
                        if let Some(idx) = hit_idx {
                            let cmd = a
                                .ui
                                .context_menu
                                .as_ref()
                                .and_then(|m| m.items.get(idx))
                                .filter(|e| e.enabled && e.has_submenu)
                                .map(|e| e.command.clone());
                            match cmd {
                                Some(MenuCommand::SubMenu(kind)) => {
                                    let _ = KillTimer(a.main_hwnd, TIMER_SUBMENU_CLOSE);
                                    a.open_submenu_for_row(idx, kind);
                                }
                                _ => {
                                    // Brief 200ms grace delay allows diagonal cursor travel to submenu
                                    let _ = SetTimer(a.main_hwnd, TIMER_SUBMENU_CLOSE, 200, None);
                                }
                            }
                        }
                    }
                } else if hwnd == a.submenu_hwnd {
                    a.ui.anim.cur_submenu = (dx, dy);
                    a.ui.anim.cur_submenu_a.set_target(1.0);
                    let _ = KillTimer(a.main_hwnd, TIMER_SUBMENU_CLOSE);
                    let hit_idx = a.submenu_item_rects.iter().enumerate().find_map(|(i, r)| {
                        if r.contains(dx, dy) { Some(i) } else { None }
                    });
                    let prev = a.ui.context_menu.as_ref().and_then(|m| m.hovered_sub);
                    if let Some(m) = a.ui.context_menu.as_mut() {
                        m.hovered_sub = hit_idx;
                    }
                    if let Some(idx) = hit_idx {
                        let row_y = a.submenu_item_rects.get(idx).map(|r| r.y);
                        let enabled = a.ui.context_menu.as_ref()
                            .and_then(|m| m.open_sub.as_ref())
                            .and_then(|(_, items, _)| items.get(idx))
                            .map(|e| e.enabled).unwrap_or(false);
                        if let (Some(ry), true) = (row_y, enabled) {
                            if !a.ui.anim.submenu_hover_seeded {
                                a.ui.anim.submenu_hover_y.snap(ry);
                                a.ui.anim.submenu_hover_seeded = true;
                            } else {
                                a.ui.anim.submenu_hover_y.set_target(ry);
                            }
                            a.ui.anim.submenu_hover_a.set_target(1.0);
                        } else {
                            a.ui.anim.submenu_hover_a.set_target(0.0);
                        }
                    } else {
                        a.ui.anim.submenu_hover_a.set_target(0.0);
                    }
                    if hit_idx != prev || a.last_cursor_draw.elapsed().as_millis() >= 10 {
                        a.last_cursor_draw = Instant::now();
                        a.cursor_dirty = false;
                        a.draw_submenu();
                    } else {
                        a.cursor_dirty = true;
                    }
                    a.ensure_anim_timer();
                }
            });
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            with_app(|a| {
                if hwnd == a.menu_hwnd {
                    a.ui.anim.cur_menu_a.set_target(0.0);
                    a.ui.anim.menu_hover_a.set_target(0.0);
                    a.ui.anim.menu_hover_seeded = false;
                    if let Some(m) = a.ui.context_menu.as_mut() {
                        m.hovered_main = None;
                    }
                    a.draw_menu();
                    a.ensure_anim_timer();
                } else if hwnd == a.submenu_hwnd {
                    a.ui.anim.cur_submenu_a.set_target(0.0);
                    a.ui.anim.submenu_hover_a.set_target(0.0);
                    a.ui.anim.submenu_hover_seeded = false;
                    if let Some(m) = a.ui.context_menu.as_mut() {
                        m.hovered_sub = None;
                    }
                    a.draw_submenu();
                    a.ensure_anim_timer();
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            with_app(|a| {
                let s = dpi_scale_for(hwnd);
                let dx = x as f32 / s;
                let dy = y as f32 / s;
                if hwnd == a.menu_hwnd {
                    let target = a.ui.context_menu.as_ref().and_then(|m| {
                        m.item_rects.iter().enumerate().find_map(|(i, r)| {
                            if r.contains(dx, dy) {
                                m.items.get(i).filter(|e| e.enabled).map(|e| (i, e.command.clone()))
                            } else {
                                None
                            }
                        })
                    });
                    if let Some((idx, cmd)) = target {
                        a.execute_menu_command(cmd, idx);
                    }
                    // Clicking a disabled row does NOT dismiss the menu!
                } else if hwnd == a.submenu_hwnd {
                    let target = a.submenu_item_rects.iter().enumerate().find_map(|(i, r)| {
                        if r.contains(dx, dy) {
                            a.ui
                                .context_menu
                                .as_ref()
                                .and_then(|m| m.open_sub.as_ref())
                                .and_then(|(_, items, _)| items.get(i))
                                .filter(|e| e.enabled)
                                .map(|e| (i, e.command.clone()))
                        } else {
                            None
                        }
                    });
                    if let Some((idx, cmd)) = target {
                        a.execute_menu_command(cmd, idx);
                    }
                }
            });
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            if let Ok(c) = LoadCursorW(None, IDC_HAND) {
                SetCursor(c);
                return LRESULT(1);
            }
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn settings_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            if !with_app(|a| a.ui.settings.open).unwrap_or(false) {
                return LRESULT(HTTRANSPARENT as isize);
            }
            return LRESULT(HTCLIENT as isize);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOVE => {
            with_app(|a| {
                if !a.ui.settings.open && a.ui.anim.settings_alpha.value <= 0.01 {
                    return;
                }
                // Uses pre-captured full-monitor desktop (Empty/Audio) or live video backdrop — zero self-capture!
                a.draw_settings();
            });
            return LRESULT(0);
        }
        WM_PAINT => {
            let _ = ValidateRect(hwnd, None);
            with_app(|a| a.draw_settings());
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            with_app(|a| {
                a.reset_settings_drags(false);
                a.drag_hwnd_origin = None;
                if a.ui.settings.open {
                    a.draw_settings();
                }
                a.ensure_anim_timer();
            });
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            track_leave(hwnd);
            let start_drag = with_app(|a| {
                if !a.ui.settings.open {
                    return false;
                }
                let s = dpi_scale_for(hwnd);
                let dx = x as f32 / s;
                let dy = y as f32 / s;
                if a.ui.settings.dragging_scroll {
                    a.update_settings_scroll_from_y(dy);
                    return false;
                }
                if a.ui.settings.dragging_tab {
                    let tb = a.ui.settings.tab_bar_rect;
                    let tab_count = 5.0_f32;
                    let max_idx = tab_count - 1.0;
                    let seg_w = ((tb.w - 6.0) / tab_count).max(1.0);
                    if !a.ui.settings.tab_drag_moved && (dx - a.ui.settings.tab_drag_down_x).abs() > 3.5 {
                        a.ui.settings.tab_drag_moved = true;
                        a.ui.anim.settings_tab_press.set_target(1.0);
                    }
                    if a.ui.settings.tab_drag_on_active || a.ui.settings.tab_drag_moved {
                        let raw_pos = (dx - a.ui.settings.tab_drag_grab_off - (tb.x + 3.0 + seg_w * 0.5)) / seg_w;
                        let pos = crate::anim::rubber_band(raw_pos, 0.0, max_idx);
                        let now = Instant::now();
                        if let Some(pt_t) = a.ui.settings.tab_drag_last_t {
                            let dt = now.duration_since(pt_t).as_secs_f32().max(0.004);
                            let inst_v = (dx - a.ui.settings.tab_drag_last_x) / (seg_w * dt);
                            a.ui.settings.tab_drag_vel = a.ui.settings.tab_drag_vel * 0.45 + inst_v * 0.55;
                        }
                        a.ui.settings.tab_drag_last_x = dx;
                        a.ui.settings.tab_drag_last_t = Some(now);
                        a.ui.settings.tab_drag_pos = pos;
                        if a.ui.settings.tab_drag_moved {
                            a.ui.anim.settings_tab_stretch.set_target((a.ui.settings.tab_drag_vel.abs() * 0.14).clamp(0.0, 1.0));
                            let nearest = App::settings_tab_from_index(pos.round().clamp(0.0, max_idx) as usize);
                            a.switch_settings_tab(nearest, false);
                        }
                        if a.last_settings_draw.elapsed().as_millis() >= 12 {
                            a.draw_settings();
                        } else {
                            a.dirty_settings = true;
                        }
                        a.ensure_anim_timer();
                    }
                    return false;
                }
                if a.ui.settings.dragging_accent_sv {
                    a.update_accent_sv_from_pt(dx, dy);
                    return false;
                }
                if a.ui.settings.dragging_accent_hue {
                    a.update_accent_hue_from_y(dy);
                    return false;
                }
                if let Some((param, track)) = a.ui.settings.dragging_color {
                    a.update_video_color_from_x(param, track, dx);
                    return false;
                }
                if let Some((kind, rect)) = a.ui.settings.dragging_eq {
                    a.update_eq_slider_from_pt(kind, rect, dx, dy);
                    return false;
                }
                if let Some(mut d) = a.ui.settings.dragging_seg.take() {
                    let n = d.ids.len().max(1);
                    let iw = ((d.rect.w - 4.0) / n as f32).max(1.0);
                    if !d.moved && (dx - d.down_x).abs() > 3.5 {
                        d.moved = true;
                        if let Some(sp) = a.ui.anim.seg_press.get_mut(d.row_idx) {
                            sp.set_target(1.0);
                        }
                    }
                    let should_draw = d.on_active || d.moved;
                    if should_draw {
                        let raw_pos = (dx - d.grab_off - (d.rect.x + 2.0 + iw * 0.5)) / iw;
                        d.drag_pos = crate::anim::rubber_band(raw_pos, 0.0, (n - 1) as f32);
                    }
                    a.ui.settings.dragging_seg = Some(d);
                    if should_draw {
                        if a.last_settings_draw.elapsed().as_millis() >= 12 {
                            a.draw_settings();
                        } else {
                            a.dirty_settings = true;
                        }
                        a.ensure_anim_timer();
                    }
                    return false;
                }
                if let Some(mut d) = a.ui.settings.dragging_toggle.take() {
                    if !d.moved && (dx - d.down_x).abs() > 3.5 {
                        d.moved = true;
                    }
                    let should_draw = d.moved;
                    if should_draw {
                        let span = (d.rect.w - 20.0).max(1.0);
                        d.drag_t = ((dx - d.rect.x - 10.0) / span).clamp(0.0, 1.0);
                    }
                    a.ui.settings.dragging_toggle = Some(d);
                    if should_draw {
                        if a.last_settings_draw.elapsed().as_millis() >= 12 {
                            a.draw_settings();
                        } else {
                            a.dirty_settings = true;
                        }
                        a.ensure_anim_timer();
                    }
                    return false;
                }
                if let Some(mut d) = a.ui.settings.dragging_cbar.take() {
                    d.cursor_x = dx;
                    d.cursor_y = dy;
                    if !d.moved && ((dx - d.down_x).abs() + (dy - d.down_y).abs()) > 3.5 {
                        d.moved = true;
                    }
                    if d.moved {
                        let (ot, z, ins, ind) = a.compute_cbar_drop_target(dx, dy, d.slot_idx);
                        d.over_tray = ot;
                        d.drop_zone = z;
                        d.drop_insert_in_zone = ins;
                        d.drop_indicator_x = ind;
                    }
                    a.ui.settings.dragging_cbar = Some(d);
                    if a.last_settings_draw.elapsed().as_millis() >= 12 {
                        a.draw_settings();
                    } else {
                        a.dirty_settings = true;
                    }
                    a.ensure_anim_timer();
                    return false;
                }
                if let Some((oh, ox, oy)) = a.drag_hwnd_origin {
                    if oh == hwnd && (x - ox).abs() + (y - oy).abs() >= 5 {
                        a.drag_hwnd_origin = None;
                        return true;
                    }
                }
                a.ui.anim.cur_settings = (dx, dy);
                a.ui.anim.cur_settings_a.set_target(1.0);
                a.ui.settings.hover_cursor = Some((dx, dy));
                let nh = a.ui.settings.hit_test(dx, dy);
                let nhint = a.ui.settings.resolve_hint(dx, dy);
                let hov_changed = nh != a.ui.settings.hovered || nhint != a.ui.settings.active_hint;
                a.ui.settings.hovered = nh;
                a.ui.settings.active_hint = nhint;
                if hov_changed && a.last_settings_draw.elapsed().as_millis() >= 12 {
                    a.draw_settings();
                } else {
                    a.dirty_settings = true;
                }
                a.ensure_anim_timer();
                false
            })
            .unwrap_or(false);
            if start_drag {
                let _ = ReleaseCapture();
                let _ = SendMessageW(hwnd, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), cursor_lparam());
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            with_app(|a| {
                a.ui.anim.cur_settings_a.set_target(0.0);
                let _ = a.ui.settings.hovered.take();
                a.ui.settings.hover_cursor = None;
                a.ui.settings.active_hint = None;
                if a.last_settings_draw.elapsed().as_millis() >= 12 {
                    a.draw_settings();
                } else {
                    a.dirty_settings = true;
                }
                a.ensure_anim_timer();
            });
            return LRESULT(0);
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = lparam_xy(lparam);
            let _ = SetFocus(hwnd);
            with_app(|a| {
                if !a.ui.settings.open {
                    return;
                }
                let s = dpi_scale_for(hwnd);
                let dx = x as f32 / s;
                let dy = y as f32 / s;
                // Double-click EQ sliders (GEQ band / PEQ gain / Preamp) -> reset to 0.0 dB
                if !a.config.bit_perfect_mode.is_active() {
                    if let Some((kind, _)) = a
                        .ui
                        .settings
                        .eq_sliders
                        .iter()
                        .find(|(_, r)| r.contains(dx, dy))
                        .copied()
                    {
                        if matches!(kind, EqSliderKind::GeqBand(_) | EqSliderKind::PeqGain(_) | EqSliderKind::Preamp) {
                            a.ui.settings.dragging_eq = None;
                            a.pending_eq_apply_at = None;
                            let _ = ReleaseCapture();
                            match kind {
                                EqSliderKind::GeqBand(slot) => {
                                    a.ensure_custom_eq_for_edit();
                                    a.config.custom_eq.set_geq_band_gain(slot, 0.0);
                                }
                                EqSliderKind::PeqGain(idx) => {
                                    a.ensure_custom_eq_for_edit();
                                    if let Some(b) = a.config.custom_eq.bands.get_mut(idx) {
                                        b.gain_db = 0.0;
                                    }
                                }
                                EqSliderKind::Preamp => {
                                    a.ensure_custom_eq_for_edit();
                                    a.config.custom_eq.auto_preamp = false;
                                    a.config.custom_eq.preamp_db = 0.0;
                                }
                                _ => {}
                            }
                            a.sync_audio_pipeline_live(false, false);
                            a.schedule_config_save();
                            a.draw_settings();
                            return;
                        }
                    }
                }
                // Double-click Video Color slider -> reset to 0
                if let Some((param, _)) = a
                    .ui
                    .settings
                    .color_tracks
                    .iter()
                    .find(|(_, r)| r.contains(dx, dy))
                    .copied()
                {
                    a.ui.settings.dragging_color = None;
                    let _ = ReleaseCapture();
                    a.config.set_video_color_value(param, 0);
                    if let Some(p) = a.player.as_ref() {
                        p.set_video_color(param, 0);
                    }
                    a.schedule_config_save();
                    a.draw_settings();
                    return;
                }
                // Route non-slider double-clicks through normal LBUTTONDOWN so rapid clicks on +/- buttons,
                // profile arrows, and toggles always register reliably.
                a.handle_settings_lbutton_down(hwnd, x, y);
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            let _ = SetFocus(hwnd);
            with_app(|a| a.handle_settings_lbutton_down(hwnd, x, y));
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            with_app(|a| {
                let s = dpi_scale_for(hwnd);
                let dx = x as f32 / s;
                let dy = y as f32 / s;
                a.drag_hwnd_origin = None;
                if a.ui.settings.dragging_scroll {
                    a.ui.settings.dragging_scroll = false;
                }
                if a.ui.settings.dragging_accent_sv || a.ui.settings.dragging_accent_hue {
                    a.ui.settings.dragging_accent_sv = false;
                    a.ui.settings.dragging_accent_hue = false;
                    a.schedule_config_save();
                    a.draw_settings();
                }
                if a.ui.settings.dragging_color.is_some() {
                    a.ui.settings.dragging_color = None;
                    a.draw_settings();
                }
                if a.ui.settings.dragging_eq.is_some() {
                    a.ui.settings.dragging_eq = None;
                    a.pending_eq_apply_at = None;
                    a.sync_audio_pipeline_live(false, false);
                    a.draw_settings();
                }
                if a.ui.settings.dragging_tab {
                    a.ui.settings.dragging_tab = false;
                    let moved = a.ui.settings.tab_drag_moved;
                    let on_active = a.ui.settings.tab_drag_on_active;
                    let tb = a.ui.settings.tab_bar_rect;
                    let tab_count = 5.0_f32;
                    let max_idx = tab_count - 1.0;
                    let seg_w = ((tb.w - 6.0) / tab_count).max(1.0);
                    let target_f = if !moved {
                        ((dx - (tb.x + 3.0)) / seg_w).floor().clamp(0.0, max_idx)
                    } else {
                        (a.ui.settings.tab_drag_pos + a.ui.settings.tab_drag_vel * 0.12).round().clamp(0.0, max_idx)
                    };
                    let target_tab = App::settings_tab_from_index(target_f as usize);
                    if moved || on_active {
                        a.ui.anim.settings_tab_pos.snap(a.ui.settings.tab_drag_pos);
                        if moved {
                            a.ui.anim.settings_tab_pos.impulse(a.ui.settings.tab_drag_vel.clamp(-12.0, 12.0));
                        }
                    }
                    a.ui.anim.settings_tab_pos.set_target(target_f);
                    a.ui.anim.settings_tab_press.set_target(0.0);
                    a.ui.anim.settings_tab_stretch.set_target(0.0);
                    a.ui.settings.tab_drag_moved = false;
                    a.ui.settings.tab_drag_on_active = false;
                    a.ui.settings.tab_drag_vel = 0.0;
                    a.ui.settings.tab_drag_last_t = None;
                    a.switch_settings_tab(target_tab, true);
                    a.draw_settings();
                    a.ensure_anim_timer();
                }
                if let Some(d) = a.ui.settings.dragging_seg.take() {
                    if let Some(sp) = a.ui.anim.seg_press.get_mut(d.row_idx) {
                        sp.set_target(0.0);
                    }
                    let n = d.ids.len().max(1);
                    let iw = ((d.rect.w - 4.0) / n as f32).max(1.0);
                    let idx = if !d.moved {
                        ((dx - (d.rect.x + 2.0)) / iw).floor().clamp(0.0, (n - 1) as f32) as usize
                    } else {
                        d.drag_pos.round().clamp(0.0, (n - 1) as f32) as usize
                    };
                    if let Some(sp) = a.ui.anim.seg_pos.get_mut(d.row_idx) {
                        if d.moved || d.on_active {
                            sp.snap(d.drag_pos);
                        }
                        sp.set_target(idx as f32);
                    }
                    if let Some(hit) = d.ids.get(idx).cloned() {
                        a.handle_settings_click(hit, dy, false);
                    } else {
                        a.draw_settings();
                    }
                    a.ensure_anim_timer();
                }
                if let Some(d) = a.ui.settings.dragging_toggle.take() {
                    if let Some(tp) = a.ui.anim.toggle_press.get_mut(d.anim_idx) {
                        tp.set_target(0.0);
                    }
                    if d.moved {
                        if let Some(tv) = a.ui.anim.toggle_t.get_mut(d.anim_idx) {
                            tv.snap(d.drag_t);
                        }
                    }
                    let cur_on = a.is_toggle_enabled(&d.id);
                    let want_on = if !d.moved { !cur_on } else { d.drag_t >= 0.5 };
                    if want_on != cur_on {
                        a.handle_settings_click(d.id, dy, false);
                    } else {
                        a.ui.anim.set_toggle_target(d.anim_idx, cur_on);
                        a.draw_settings();
                    }
                    a.ensure_anim_timer();
                }
                if let Some(d) = a.ui.settings.dragging_cbar.take() {
                    if d.moved {
                        a.apply_cbar_drop(d.slot_idx, d.over_tray, d.drop_zone, d.drop_insert_in_zone);
                    } else if d.from_tray {
                        let zone = if a.ui.settings.cbar_edit_audio {
                            a.config.audio_control_bar_items.get(d.slot_idx).map(|s| s.zone)
                        } else {
                            a.config.control_bar_items.get(d.slot_idx).map(|s| s.zone)
                        }
                        .unwrap_or(ControlBarZone::Right);
                        a.apply_cbar_drop(d.slot_idx, false, zone, usize::MAX);
                    } else {
                        a.draw_settings();
                    }
                    a.ensure_anim_timer();
                }
                let _ = ReleaseCapture();
            });
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            with_app(|a| {
                if !a.ui.settings.open {
                    return;
                }
                let s = dpi_scale_for(hwnd);
                if let Some(hit) = a.ui.settings.hit_test(x as f32 / s, y as f32 / s) {
                    if let HitId::ControlBarPreviewItem(idx) = hit {
                        a.apply_cbar_drop(idx, true, ControlBarZone::Right, 0);
                    } else {
                        a.handle_settings_click(hit, y as f32 / s, true);
                    }
                }
            });
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
            with_app(|a| {
                if !a.ui.settings.open {
                    return;
                }
                // Scroll inside expanded output device dropdown when hovered over it
                if a.ui.settings.audio_device_dropdown_open
                    && a.ui.settings.audio_device_dropdown_max_scroll > 0.5
                {
                    if let Some((cx, cy)) = a.ui.settings.hover_cursor {
                        if a.ui.settings.audio_device_dropdown_rect.contains(cx, cy) {
                            let step = -(delta as f32 / 120.0) * 36.0;
                            a.ui.settings.audio_device_dropdown_scroll = (a.ui.settings.audio_device_dropdown_scroll
                                + step)
                                .clamp(0.0, a.ui.settings.audio_device_dropdown_max_scroll);
                            a.draw_settings();
                            return;
                        }
                    }
                }
                if a.ui.settings.max_scroll_y > 1.0 {
                    let step = -(delta as f32 / 120.0) * 52.0;
                    let tgt = (a.ui.settings.scroll_target + step).clamp(0.0, a.ui.settings.max_scroll_y);
                    a.ui.settings.scroll_target = tgt;
                    a.ui.anim.settings_scroll_y.set_target(tgt);
                    a.draw_settings();
                    a.ensure_anim_timer();
                }
            });
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let suggested = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            with_app(|a| a.draw_settings());
            return LRESULT(0);
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam.0 as u32;
            let is_repeat = (lparam.0 & (1 << 30)) != 0;
            if msg == WM_SYSKEYDOWN && (vk == 0x73 || vk == 0x20) {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            with_app(|a| a.handle_key_down(vk, is_repeat));
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            let cursor_id = with_app(|a| {
                if a.ui.settings.dragging_cbar.is_some()
                    || matches!(
                        a.ui.settings.hovered,
                        Some(HitId::ControlBarPreviewItem(_)) | Some(HitId::ControlBarTrayItem(_))
                    )
                {
                    IDC_SIZEALL
                } else if is_interactive_hit(a.ui.settings.hovered.as_ref()) {
                    IDC_HAND
                } else {
                    IDC_ARROW
                }
            })
            .unwrap_or(IDC_ARROW);
            if let Ok(c) = LoadCursorW(None, cursor_id) {
                SetCursor(c);
                return LRESULT(1);
            }
        }
        WM_CLOSE => {
            with_app(|a| a.close_settings());
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn playlist_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCHITTEST => {
            let mut open = false;
            with_app(|a| open = a.ui.playlist_panel.open);
            if !open {
                return LRESULT(HTTRANSPARENT as isize);
            }
        }
        WM_PAINT => {
            let _ = ValidateRect(hwnd, None);
            with_app(|a| a.draw_playlist_panel());
            return LRESULT(0);
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                with_app(|a| a.close_playlist_panel());
            }
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            with_app(|a| {
                a.ui.playlist_panel.dragging_scroll = false;
            });
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            track_leave(hwnd);
            with_app(|a| {
                if !a.ui.playlist_panel.open {
                    return;
                }
                let s = dpi_scale_for(hwnd);
                let dx = x as f32 / s;
                let dy = y as f32 / s;
                if a.ui.playlist_panel.dragging_scroll {
                    if a.last_playlist_draw.elapsed().as_millis() >= 12 {
                        a.update_playlist_scroll_from_y(dy);
                    } else {
                        let tr = a.ui.playlist_panel.scroll_track;
                        if tr.h > 1.0 && a.ui.playlist_panel.max_scroll_y > 0.0 {
                            let frac = ((dy - tr.y) / tr.h).clamp(0.0, 1.0);
                            let sy = frac * a.ui.playlist_panel.max_scroll_y;
                            a.ui.playlist_panel.scroll_y = sy;
                            a.ui.playlist_panel.scroll_target = sy;
                            a.ui.anim.playlist_scroll_y.snap(sy);
                            a.dirty_playlist = true;
                            a.ensure_anim_timer();
                        }
                    }
                    return;
                }
                a.ui.anim.cur_playlist = (dx, dy);
                a.ui.anim.cur_playlist_a.set_target(1.0);
                let nh = a.ui.playlist_panel.hit_test(dx, dy);
                let hov_changed = nh != a.ui.playlist_panel.hovered;
                a.ui.playlist_panel.hovered = nh;
                if hov_changed && a.last_playlist_draw.elapsed().as_millis() >= 12 {
                    a.draw_playlist_panel();
                } else {
                    a.dirty_playlist = true;
                }
                a.ensure_anim_timer();
            });
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            with_app(|a| {
                a.ui.anim.cur_playlist_a.set_target(0.0);
                if a.ui.playlist_panel.hovered.take().is_some() {
                    if a.last_playlist_draw.elapsed().as_millis() >= 12 {
                        a.draw_playlist_panel();
                    } else {
                        a.dirty_playlist = true;
                    }
                }
                a.ensure_anim_timer();
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            with_app(|a| {
                if !a.ui.playlist_panel.open {
                    return;
                }
                let s = dpi_scale_for(hwnd);
                let dx = x as f32 / s;
                let dy = y as f32 / s;
                if let Some(hit) = a.ui.playlist_panel.hit_test(dx, dy) {
                    a.handle_playlist_click(hit, dy);
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            with_app(|a| {
                if a.ui.playlist_panel.dragging_scroll {
                    a.ui.playlist_panel.dragging_scroll = false;
                    let _ = ReleaseCapture();
                }
            });
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
            with_app(|a| {
                if !a.ui.playlist_panel.open || a.ui.playlist_panel.max_scroll_y <= 1.0 {
                    return;
                }
                let step = -(delta as f32 / 120.0) * 60.0;
                let tgt = (a.ui.playlist_panel.scroll_target + step)
                    .clamp(0.0, a.ui.playlist_panel.max_scroll_y);
                a.ui.playlist_panel.scroll_target = tgt;
                a.ui.anim.playlist_scroll_y.set_target(tgt);
                a.draw_playlist_panel();
                a.ensure_anim_timer();
            });
            return LRESULT(0);
        }
        WM_CHAR => {
            let code = wparam.0 as u32;
            with_app(|a| {
                if !a.ui.playlist_panel.open {
                    a.ui.playlist_panel.pending_high_surrogate = None;
                    return;
                }
                let decoded = if (0xD800..=0xDBFF).contains(&code) {
                    a.ui.playlist_panel.pending_high_surrogate = Some(code as u16);
                    None
                } else if (0xDC00..=0xDFFF).contains(&code) {
                    a.ui.playlist_panel
                        .pending_high_surrogate
                        .take()
                        .and_then(|hi| {
                            let cp = 0x10000 + (((hi as u32 - 0xD800) << 10) | (code - 0xDC00));
                            char::from_u32(cp)
                        })
                } else {
                    a.ui.playlist_panel.pending_high_surrogate = None;
                    char::from_u32(code)
                };
                let Some(ch) = decoded else { return };
                if ch == '\x08' {
                    a.ui.playlist_panel.search_focused = true;
                    a.ui.playlist_panel.search_query.pop();
                } else if !ch.is_control() && a.ui.playlist_panel.search_query.chars().count() < 64 {
                    a.ui.playlist_panel.search_focused = true;
                    a.ui.playlist_panel.search_query.push(ch);
                } else {
                    return;
                }
                a.ui.playlist_panel.scroll_y = 0.0;
                a.ui.playlist_panel.scroll_target = 0.0;
                a.ui.anim.playlist_scroll_y.snap(0.0);
                a.draw_playlist_panel();
            });
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            if vk == VK_ESCAPE.0 as u32 {
                with_app(|a| {
                    if !a.ui.playlist_panel.search_query.is_empty() {
                        a.ui.playlist_panel.search_query.clear();
                        a.ui.playlist_panel.scroll_y = 0.0;
                        a.ui.playlist_panel.scroll_target = 0.0;
                        a.ui.anim.playlist_scroll_y.snap(0.0);
                        a.draw_playlist_panel();
                    } else {
                        a.close_playlist_panel();
                    }
                });
                return LRESULT(0);
            } else if vk == 0x0D {
                // Enter plays the first matching track when filtering
                with_app(|a| {
                    let q = a.ui.playlist_panel.search_query.trim().to_lowercase();
                    if !q.is_empty() {
                        let first_match = a.playlist.items.iter().enumerate().find_map(|(i, path)| {
                            let name = a
                                .playlist
                                .meta
                                .get(i)
                                .map(|m| m.name.as_str())
                                .or_else(|| path.file_name().and_then(|s| s.to_str()))
                                .unwrap_or("");
                            if name.to_lowercase().contains(&q) { Some(i) } else { None }
                        });
                        if let Some(idx) = first_match {
                            if let Some(p) = a.playlist.jump_to(idx).cloned() {
                                a.load_current_file(&p);
                                a.draw_playlist_panel();
                            }
                        }
                    }
                });
                return LRESULT(0);
            } else if ctrl && vk == 0x46 {
                with_app(|a| {
                    a.ui.playlist_panel.search_focused = true;
                    a.draw_playlist_panel();
                });
                return LRESULT(0);
            }
        }
        WM_SETCURSOR => {
            let hand = with_app(|a| is_interactive_hit(a.ui.playlist_panel.hovered.as_ref())).unwrap_or(false);
            if let Ok(c) = LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }) {
                SetCursor(c);
                return LRESULT(1);
            }
        }
        WM_CLOSE => {
            with_app(|a| a.close_playlist_panel());
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn info_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCHITTEST => {
            let mut open = false;
            with_app(|a| open = a.ui.info_panel.open);
            if !open {
                return LRESULT(HTTRANSPARENT as isize);
            }
        }
        WM_PAINT => {
            let _ = ValidateRect(hwnd, None);
            with_app(|a| a.draw_info_panel());
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            with_app(|a| {
                a.ui.info_panel.dragging_scroll = false;
                a.drag_hwnd_origin = None;
            });
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            track_leave(hwnd);
            let start_drag = with_app(|a| {
                if !a.ui.info_panel.open {
                    return false;
                }
                if let Some((oh, ox, oy)) = a.drag_hwnd_origin {
                    if oh == hwnd && (x - ox).abs() + (y - oy).abs() >= 5 {
                        a.drag_hwnd_origin = None;
                        return true;
                    }
                }
                let s = dpi_scale_for(hwnd);
                let dx = x as f32 / s;
                let dy = y as f32 / s;
                if a.ui.info_panel.dragging_scroll {
                    if a.last_info_draw.elapsed().as_millis() >= 12 {
                        a.update_info_scroll_from_y(dy);
                    } else {
                        let tr = a.ui.info_panel.scroll_track;
                        if tr.h > 1.0 && a.ui.info_panel.max_scroll_y > 0.0 {
                            let frac = ((dy - tr.y) / tr.h).clamp(0.0, 1.0);
                            let sy = frac * a.ui.info_panel.max_scroll_y;
                            a.ui.info_panel.scroll_y = sy;
                            a.ui.info_panel.scroll_target = sy;
                            a.ui.anim.info_scroll_y.snap(sy);
                            a.dirty_info = true;
                            a.ensure_anim_timer();
                        }
                    }
                    return false;
                }
                a.ui.anim.cur_info = (dx, dy);
                a.ui.anim.cur_info_a.set_target(1.0);
                let nh = a.ui.info_panel.hit_test(dx, dy);
                let hov_changed = nh != a.ui.info_panel.hovered;
                a.ui.info_panel.hovered = nh;
                if hov_changed && a.last_info_draw.elapsed().as_millis() >= 12 {
                    a.draw_info_panel();
                } else {
                    a.dirty_info = true;
                }
                a.ensure_anim_timer();
                false
            })
            .unwrap_or(false);
            if start_drag {
                let _ = ReleaseCapture();
                let _ = SendMessageW(hwnd, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), cursor_lparam());
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            with_app(|a| {
                a.ui.anim.cur_info_a.set_target(0.0);
                if a.ui.info_panel.hovered.take().is_some() {
                    if a.last_info_draw.elapsed().as_millis() >= 12 {
                        a.draw_info_panel();
                    } else {
                        a.dirty_info = true;
                    }
                }
                a.ensure_anim_timer();
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            let _ = SetFocus(hwnd);
            with_app(|a| {
                if !a.ui.info_panel.open {
                    return;
                }
                let s = dpi_scale_for(hwnd);
                let dx = x as f32 / s;
                let dy = y as f32 / s;
                if let Some(hit) = a.ui.info_panel.hit_test(dx, dy) {
                    a.handle_info_click(hit, dy);
                } else {
                    a.drag_hwnd_origin = Some((hwnd, x, y));
                    SetCapture(hwnd);
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            with_app(|a| {
                a.drag_hwnd_origin = None;
                if a.ui.info_panel.dragging_scroll {
                    a.ui.info_panel.dragging_scroll = false;
                }
                let _ = ReleaseCapture();
            });
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
            with_app(|a| {
                if !a.ui.info_panel.open || a.ui.info_panel.max_scroll_y <= 1.0 {
                    return;
                }
                let step = -(delta as f32 / 120.0) * 56.0;
                let tgt = (a.ui.info_panel.scroll_target + step)
                    .clamp(0.0, a.ui.info_panel.max_scroll_y);
                a.ui.info_panel.scroll_target = tgt;
                a.ui.anim.info_scroll_y.set_target(tgt);
                a.draw_info_panel();
                a.ensure_anim_timer();
            });
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let suggested = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            with_app(|a| a.draw_info_panel());
            return LRESULT(0);
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam.0 as u32;
            let is_repeat = (lparam.0 & (1 << 30)) != 0;
            if msg == WM_SYSKEYDOWN && (vk == 0x73 || vk == 0x20) {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            if vk == VK_ESCAPE.0 as u32 {
                with_app(|a| a.close_media_info());
                return LRESULT(0);
            }
            with_app(|a| a.handle_key_down(vk, is_repeat));
            return LRESULT(0);
        }
        WM_KEYUP | WM_SYSKEYUP => {
            let vk = wparam.0 as u32;
            with_app(|a| a.handle_key_up(vk));
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            let hand = with_app(|a| is_interactive_hit(a.ui.info_panel.hovered.as_ref())).unwrap_or(false);
            if let Ok(c) = LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }) {
                SetCursor(c);
                return LRESULT(1);
            }
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                with_app(|a| a.release_hold_speed());
            }
        }
        WM_CLOSE => {
            with_app(|a| a.close_media_info());
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn passive_glass_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => return LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let _ = ValidateRect(hwnd, None);
            with_app(|a| {
                if hwnd == a.thumb_hwnd {
                    a.redraw_thumb_if_visible();
                } else if hwnd == a.toast_hwnd {
                    a.redraw_toast_if_visible();
                }
            });
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// =============================================================================
// APPLICATION BOOTSTRAP
// =============================================================================

pub fn run(initial_files: Vec<PathBuf>) -> Result<(), String> {
    let api = MpvApi::load()?;
    let (config, config_path, portable_mode) = AppConfig::load();
    let mut res = UiResources::new()?;
    res.accent_rgb = config.resolved_accent_rgb(None);

    let hinstance = unsafe { GetModuleHandleW(None).map_err(|e| e.to_string())? };
    let dark_brush: HBRUSH = unsafe { CreateSolidBrush(COLORREF(0x00140E0C)) };
    let arrow = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };

    let icon_big = unsafe {
        LoadImageW(hinstance, PCWSTR(1 as *const u16), IMAGE_ICON, 32, 32, LR_DEFAULTCOLOR)
            .map(|h| HICON(h.0))
            .unwrap_or_default()
    };
    let icon_sm = unsafe {
        LoadImageW(hinstance, PCWSTR(1 as *const u16), IMAGE_ICON, 16, 16, LR_DEFAULTCOLOR)
            .map(|h| HICON(h.0))
            .unwrap_or_default()
    };

    let main_cls = w!("SimplePlayerMainWnd");
    let canvas_cls = w!("SimplePlayerCanvasHost");
    let video_cls = w!("SimplePlayerVideoHost");
    let bar_cls = w!("SimplePlayerFloatBar");
    let menu_cls = w!("SimplePlayerGlassMenu");
    let settings_cls = w!("SimplePlayerSettingsWnd");
    let passive_cls = w!("SimplePlayerPassiveGlass");

    unsafe {
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(main_wnd_proc),
            hInstance: hinstance.into(),
            hIcon: icon_big,
            hIconSm: icon_sm,
            hCursor: arrow,
            hbrBackground: dark_brush,
            lpszClassName: main_cls,
            ..Default::default()
        });
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(canvas_host_proc),
            hInstance: hinstance.into(),
            hCursor: arrow,
            hbrBackground: dark_brush,
            lpszClassName: canvas_cls,
            ..Default::default()
        });
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(video_host_proc),
            hInstance: hinstance.into(),
            hCursor: arrow,
            hbrBackground: dark_brush,
            lpszClassName: video_cls,
            ..Default::default()
        });
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(floating_bar_proc),
            hInstance: hinstance.into(),
            hCursor: arrow,
            lpszClassName: bar_cls,
            ..Default::default()
        });
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(menu_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: arrow,
            lpszClassName: menu_cls,
            ..Default::default()
        });
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(playlist_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: arrow,
            lpszClassName: w!("SimplePlayerPlaylistWnd"),
            ..Default::default()
        });
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(info_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: arrow,
            lpszClassName: w!("SimplePlayerInfoWnd"),
            ..Default::default()
        });
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(settings_wnd_proc),
            hInstance: hinstance.into(),
            hIcon: icon_big,
            hIconSm: icon_sm,
            hCursor: arrow,
            lpszClassName: settings_cls,
            ..Default::default()
        });
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(passive_glass_proc),
            hInstance: hinstance.into(),
            hCursor: arrow,
            lpszClassName: passive_cls,
            ..Default::default()
        });
    }

    let start_as_audio = !initial_files.is_empty()
        && initial_files
            .iter()
            .all(|p| classify_path(p) == Some(MediaKind::Audio));

    let (init_w, init_h) = if start_as_audio {
        (
            config.audio_window_w.max(AUDIO_WIN_W),
            config.audio_window_h.max(AUDIO_WIN_H),
        )
    } else {
        (config.window_w.max(480), config.window_h.max(300))
    };

    // Clamp saved position onto an actually connected monitor (prevents off-screen launch!)
    let (init_x, init_y) = {
        let saved = if start_as_audio {
            (config.audio_window_x, config.audio_window_y)
        } else {
            (config.window_x, config.window_y)
        };
        if let (Some(sx), Some(sy)) = saved {
            let probe = RECT { left: sx, top: sy, right: sx + init_w, bottom: sy + init_h };
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            unsafe {
                let hm = MonitorFromRect(&probe, MONITOR_DEFAULTTONEAREST);
                let _ = GetMonitorInfoW(hm, &mut mi);
            }
            clamp_rect_to_work(sx, sy, init_w, init_h, mi.rcWork)
        } else {
            (CW_USEDEFAULT, CW_USEDEFAULT)
        }
    };

    WIN_FLAGS.with(|f| {
        f.fullscreen.set(false);
        f.in_audio_layout.set(start_as_audio);
        f.always_on_top.set(config.always_on_top);
    });

    let direct_main_surf = res.dcomp.is_some() && res.d3d.is_some();
    let ex_main = WS_EX_APPWINDOW
        | if direct_main_surf { WS_EX_NOREDIRECTIONBITMAP } else { WINDOW_EX_STYLE(0) }
        | if config.always_on_top { WS_EX_TOPMOST } else { WINDOW_EX_STYLE(0) };
    let main_hwnd = unsafe {
        CreateWindowExW(
            ex_main,
            main_cls,
            w!("SimplePlayer"),
            WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_CLIPCHILDREN,
            init_x,
            init_y,
            init_w,
            init_h,
            None,
            None,
            hinstance,
            None,
        )
        .map_err(|e| format!("CreateWindowExW main: {:?}", e))?
    };

    WIN_FLAGS.with(|f| f.main_hwnd.set(main_hwnd.0 as isize));

    // Disable Japanese IME on player windows so shortcuts always work even with IME turned on!
    unsafe {
        let _ = ImmAssociateContext(main_hwnd, HIMC::default());
    }
    glass::apply_main_window_chrome(main_hwnd, config.window_corner_style, false, false);

    let canvas_hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            canvas_cls,
            PCWSTR::null(),
            WS_CHILD | WS_CLIPSIBLINGS,
            0, 0, init_w, init_h,
            main_hwnd,
            None,
            hinstance,
            None,
        )
        .map_err(|e| format!("CreateWindowExW canvas: {:?}", e))?
    };

    let video_hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            video_cls,
            PCWSTR::null(),
            WS_CHILD | WS_CLIPSIBLINGS,
            0, 0, init_w, init_h,
            main_hwnd,
            None,
            hinstance,
            None,
        )
        .map_err(|e| format!("CreateWindowExW video: {:?}", e))?
    };

    let make_float = |cls: PCWSTR, ex: WINDOW_EX_STYLE| -> Result<HWND, String> {
        unsafe {
            CreateWindowExW(ex, cls, PCWSTR::null(), WS_POPUP, 0, 0, 100, 40, main_hwnd, None, hinstance, None)
                .map_err(|e| format!("CreateWindowExW float: {:?}", e))
        }
    };

    let float_ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP;
    let top_title_hwnd = make_float(bar_cls, float_ex)?;
    let top_chrome_hwnd = make_float(bar_cls, float_ex)?;
    let bottom_hwnd = make_float(bar_cls, float_ex)?;
    let thumb_hwnd = make_float(passive_cls, float_ex | WS_EX_TRANSPARENT)?;
    let toast_hwnd = make_float(passive_cls, float_ex | WS_EX_TRANSPARENT)?;
    let menu_hwnd = make_float(menu_cls, float_ex)?;
    let submenu_hwnd = make_float(menu_cls, float_ex)?;
    let settings_hwnd = make_float(settings_cls, WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP)?;
    let playlist_hwnd = make_float(w!("SimplePlayerPlaylistWnd"), WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP)?;
    let info_hwnd = make_float(w!("SimplePlayerInfoWnd"), WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP)?;

    unsafe {
        let _ = ImmAssociateContext(settings_hwnd, HIMC::default());
        DragAcceptFiles(main_hwnd, true);
        DragAcceptFiles(top_title_hwnd, true);
        DragAcceptFiles(top_chrome_hwnd, true);
        DragAcceptFiles(bottom_hwnd, true);
    }

    let player = Player::new(Arc::clone(&api), video_hwnd, main_hwnd, &config, res.d3d.as_ref())?;
    let image_cache = ImageCacheService::new(main_hwnd);
    // Lazily spawn ThumbnailService (second libmpv instance) & MetaWorker only on first demand
    // to shave cold-start latency and baseline memory usage.
    let main_surf_hwnd = if direct_main_surf { main_hwnd } else { canvas_hwnd };

    let saved_video_rect = RECT {
        left: config.window_x.unwrap_or(160),
        top: config.window_y.unwrap_or(120),
        right: config.window_x.unwrap_or(160) + config.window_w.max(480),
        bottom: config.window_y.unwrap_or(120) + config.window_h.max(300),
    };

    let mut ui = UiState::default();
    ui.last_mouse_move = Instant::now();
    ui.settings.portable_mode = portable_mode;
    ui.anim.vol_display.snap(player.state.volume as f32);
    ui.anim.accent_r.snap(res.accent_rgb.0);
    ui.anim.accent_g.snap(res.accent_rgb.1);
    ui.anim.accent_b.snap(res.accent_rgb.2);
    ui.anim.accent_seeded = true;
    let init_refresh_hz = monitor_refresh_hz(main_hwnd);

    let mut init_playlist = Playlist::default();
    init_playlist.sort_by = config.playlist_sort_by;
    init_playlist.sort_asc = config.playlist_sort_asc;
    init_playlist.shuffle = config.shuffle;

    let app = Box::new(App {
        main_hwnd,
        canvas_hwnd,
        video_hwnd,
        top_title_hwnd,
        top_chrome_hwnd,
        bottom_hwnd,
        thumb_hwnd,
        toast_hwnd,
        menu_hwnd,
        submenu_hwnd,
        settings_hwnd,
        playlist_hwnd,
        info_hwnd,
        main_surf: HwndSurface::new_opaque_hwnd(main_surf_hwnd),
        top_title_surf: HwndSurface::new_composition(top_title_hwnd),
        top_chrome_surf: HwndSurface::new_composition(top_chrome_hwnd),
        bottom_surf: HwndSurface::new_composition(bottom_hwnd),
        thumb_surf: HwndSurface::new_composition(thumb_hwnd),
        toast_surf: HwndSurface::new_composition(toast_hwnd),
        menu_surf: HwndSurface::new_composition(menu_hwnd),
        submenu_surf: HwndSurface::new_composition(submenu_hwnd),
        settings_surf: HwndSurface::new_composition(settings_hwnd),
        playlist_surf: HwndSurface::new_composition(playlist_hwnd),
        info_surf: HwndSurface::new_composition(info_hwnd),
        res,
        smtc: SmtcController::new(main_hwnd, config.smtc_enabled),
        updater: UpdateController::new(main_hwnd),
        visualizer: AudioVisualizer::new(config.process_loopback),
        saved_pre_lock_volume: if config.bit_perfect_mode == BitPerfectMode::Strict {
            Some((config.volume, config.muted))
        } else {
            None
        },
        config,
        config_path,
        portable_mode,
        playlist: init_playlist,
        player: Some(player),
        mpv_api: Arc::clone(&api),
        direct_main_surf,
        thumbs: None,
        image_cache: Some(image_cache),
        active_still_image: None,
        image_gen: 0,
        audio_meta: AudioMeta::default(),
        prev_audio_cover: None,
        meta_worker: None,
        meta_generation: 0,
        silence_worker: None,
        silence_generation: 0,
        active_silence_bounds: None,
        silence_head_applied: false,
        silence_tail_suppressed: false,
        silence_tail_triggered: false,
        sleep_timer: None,
        last_active_media_mode: None,
        preload_mode_rollback: None,
        ui,
        pre_fs_rect: saved_video_rect,
        pre_fs_maximized: false,
        saved_video_rect,
        pending_fit_video: false,
        pending_subtitles: Vec::new(),
        last_time_redraw: Instant::now(),
        last_drawn_sec: -1,
        last_drawn_bar_x: 0,
        last_drawn_bar_y: 0,
        last_drawn_bar_w: 0,
        left_down_pt: None,
        left_dragged: false,
        pan_last_pt: None,
        drag_hwnd_origin: None,
        main_active: true,
        anim_timer_ms: 0,
        high_res_timer_active: false,
        video_frame_valid: false,
        last_luma_sample: Instant::now() - std::time::Duration::from_secs(1),
        last_backdrop_cap: Instant::now() - std::time::Duration::from_secs(1),
        last_cursor_draw: Instant::now() - std::time::Duration::from_secs(1),
        cursor_dirty: false,
        last_main_origin: POINT { x: 0, y: 0 },
        canvas_bg_key: None,
        empty_bg_epoch: Instant::now(),
        sleep_inhibited: false,
        last_maximized: false,
        last_gpu_recovery: None,
        last_playlist_close: None,
        closing: false,
        loading_file: !initial_files.is_empty(),
        slideshow_active: false,
        cursor_hidden: false,
        dirty_main: false,
        dirty_settings: false,
        dirty_playlist: false,
        dirty_info: false,
        dirty_menu: false,
        last_settings_draw: Instant::now() - std::time::Duration::from_secs(1),
        last_playlist_draw: Instant::now() - std::time::Duration::from_secs(1),
        last_info_draw: Instant::now() - std::time::Duration::from_secs(1),
        art_swipe_down: None,
        art_swipe_dx: 0.0,
        art_swipe_active: false,
        menu_screen_rect: RECT::default(),
        submenu_item_rects: Vec::new(),
        pending_dialog: None,
        pending_eq_apply_at: None,
        refresh_hz: init_refresh_hz,
        audio_micro_fade: None,
        hold_speed_origin: None,
        hold_speed_mouse_armed: false,
        hold_speed_key_armed: false,
        hold_speed_key_vk: None,
        hold_speed_suppressed_click: false,
        scrub_anchor_axis: 0.0,
        scrub_anchor_pos: 0.0,
        pre_pip_state: None,
        pan_vel_x: 0.0,
        pan_vel_y: 0.0,
        pan_last_time: None,
    });

    let start_maximized = if start_as_audio {
        app.config.audio_window_maximized
    } else {
        app.config.window_maximized
            && !(app.config.startup_size == StartupSizeMode::FitVideo && !initial_files.is_empty())
    };
    let audio_init_size = if start_as_audio { Some(app.audio_window_size_px()) } else { None };
    app.apply_glass_style_all();
    app.sync_z_order_all();

    APP_STATE.with(|cell| {
        *cell.borrow_mut() = Some(app);
    });

    if let Some((aw, ah)) = audio_init_size {
        unsafe {
            let _ = SetWindowPos(main_hwnd, HWND::default(), 0, 0, aw, ah, SWP_NOMOVE | SWP_NOZORDER);
        }
    }

    if !initial_files.is_empty() && start_as_audio {
        // For direct Explorer audio launches, present the initial Audio window & GPU swapchain FIRST
        // so first-frame GPU/DComp/blur setup never contends with WASAPI stream startup or delays `FileLoaded`.
        with_app(|a| {
            if let Some(first) = initial_files.first() {
                a.audio_meta.title = first
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Audio")
                    .to_string();
                a.update_window_title(first);
            }
            if !a.direct_main_surf {
                let (cw, ch) = a.client_size();
                unsafe {
                    let _ = MoveWindow(a.canvas_hwnd, 0, 0, cw, ch, false);
                    let _ = ShowWindow(a.canvas_hwnd, SW_SHOW);
                }
            }
            a.draw_main_window();
        });
        unsafe {
            let _ = ShowWindow(main_hwnd, if start_maximized { SW_MAXIMIZE } else { SW_SHOW });
        }
        with_app(|a| {
            a.open_paths(initial_files);
        });
    } else if !initial_files.is_empty() {
        with_app(|a| {
            a.open_paths(initial_files);
            if !a.is_loaded() && a.active_still_image.is_none() && a.image_gen > 0 {
                let item = a.image_cache.as_ref().and_then(|ic| ic.wait_ready_bounded(a.image_gen, 120));
                if let Some((gen, path, res)) = item {
                    if gen == a.image_gen {
                        match res {
                            Ok(Some(img)) => a.activate_still_image(img),
                            Ok(None) | Err(()) => {
                                a.active_still_image = None;
                                if let Some(p) = a.player.as_mut() {
                                    a.video_frame_valid = false;
                                    a.res.invalidate_canvas();
                                    p.load_file(&path);
                                }
                            }
                        }
                    }
                }
            }
            if !a.is_loaded() {
                if !a.direct_main_surf {
                    let (cw, ch) = a.client_size();
                    unsafe {
                        let _ = MoveWindow(a.canvas_hwnd, 0, 0, cw, ch, false);
                        let _ = ShowWindow(a.canvas_hwnd, SW_SHOW);
                    }
                }
                a.draw_main_window();
            }
        });
        unsafe {
            let _ = ShowWindow(main_hwnd, if start_maximized { SW_MAXIMIZE } else { SW_SHOW });
        }
    } else {
        with_app(|a| {
            if !a.direct_main_surf {
                let (cw, ch) = a.client_size();
                unsafe {
                    let _ = MoveWindow(a.canvas_hwnd, 0, 0, cw, ch, false);
                    let _ = ShowWindow(a.canvas_hwnd, SW_SHOW);
                }
            }
            a.draw_main_window();
        });
        unsafe {
            let _ = ShowWindow(main_hwnd, if start_maximized { SW_MAXIMIZE } else { SW_SHOW });
        }
    }

    with_app(|a| {
        a.sync_floating_geometry_and_draw();
        if a.config.auto_check_updates {
            unsafe {
                let _ = SetTimer(a.main_hwnd, TIMER_AUTO_UPDATE, 1800, None);
            }
        }
    });

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    APP_STATE.with(|cell| {
        *cell.borrow_mut() = None;
    });
    unsafe {
        let _ = UnregisterClassW(main_cls, hinstance);
        let _ = UnregisterClassW(canvas_cls, hinstance);
        let _ = UnregisterClassW(video_cls, hinstance);
        let _ = UnregisterClassW(bar_cls, hinstance);
        let _ = UnregisterClassW(menu_cls, hinstance);
        let _ = UnregisterClassW(settings_cls, hinstance);
        let _ = UnregisterClassW(passive_cls, hinstance);
        let _ = DeleteObject(dark_brush);
    }
    Ok(())
}

#[cfg(test)]
mod sleep_timer_tests {
    use super::*;

    #[test]
    fn sleep_fade_curve_and_short_track_clamp() {
        // Normal track uses full configured fade duration
        assert!((compute_track_end_fade_sec(15, 240.0) - 15.0).abs() < 1e-6);
        // Very short track clamps fade duration to 45% (min 1.5s) so it does not fade immediately
        assert!((compute_track_end_fade_sec(30, 20.0) - 9.0).abs() < 1e-6);
        assert!((compute_track_end_fade_sec(30, 2.0) - 1.5).abs() < 1e-6);

        // Perceptual fade curve stays strictly monotonic within [0, origin]
        let v_full = compute_sleep_fade_volume(80.0, 15.0, 15.0);
        let v_half = compute_sleep_fade_volume(80.0, 7.5, 15.0);
        let v_low = compute_sleep_fade_volume(80.0, 1.5, 15.0);
        let v_zero = compute_sleep_fade_volume(80.0, 0.0, 15.0);
        assert!((v_full - 80.0).abs() < 1e-6);
        assert!(v_half < v_full && v_half > v_low);
        assert!(v_low > 0.0 && v_low < v_half);
        assert_eq!(v_zero, 0.0);
        assert_eq!(compute_sleep_fade_volume(80.0, -2.0, 15.0), 0.0);
        assert_eq!(compute_sleep_fade_volume(f64::NAN, 5.0, 15.0), 0.0);
    }

    #[test]
    fn fine_scrub_reanchors_without_jump_and_scales_precision() {
        let dur = 100.0;
        let bar_len = 200.0;
        // Start on bar at axis=100.0 (50.0s), move +20px on bar -> +10s
        let (p1, s1, a1, ap1) = compute_fine_scrub(120.0, 10.0, bar_len, dur, 1.0, 100.0, 50.0);
        assert!((p1 - 60.0).abs() < 1e-6);
        assert!((s1 - 1.0).abs() < 1e-6);

        // Pull vertically to 50 DIP -> tier switches to 0.5x cleanly with zero position jump!
        let (p2, s2, a2, ap2) = compute_fine_scrub(120.0, 50.0, bar_len, dur, s1, a1, ap1);
        assert!((p2 - 60.0).abs() < 1e-6, "Tier transition must never jump: got {}", p2);
        assert!((s2 - 0.5).abs() < 1e-6);
        assert!((a2 - 120.0).abs() < 1e-6 && (ap2 - 60.0).abs() < 1e-6);

        // Move +20px at 0.5x -> only +5s
        let (p3, s3, a3, ap3) = compute_fine_scrub(140.0, 55.0, bar_len, dur, s2, a2, ap2);
        assert!((p3 - 65.0).abs() < 1e-6);
        assert!((s3 - 0.5).abs() < 1e-6);

        // Pull to 100 DIP -> 0.25x, zero jump, then +40px -> +5s
        let (p4, s4, a4, ap4) = compute_fine_scrub(140.0, 100.0, bar_len, dur, s3, a3, ap3);
        assert!((p4 - 65.0).abs() < 1e-6);
        assert!((s4 - 0.25).abs() < 1e-6);
        let (p5, s5, _, _) = compute_fine_scrub(180.0, 110.0, bar_len, dur, s4, a4, ap4);
        assert!((p5 - 70.0).abs() < 1e-6);
        assert!((s5 - 0.25).abs() < 1e-6);
    }

    #[test]
    fn cursor_zoom_pan_keeps_anchor_and_resets_at_fit() {
        // Zooming in from 0 -> 1 with cursor on right half (+0.25) shifts pan left (negative)
        let (z1, px1, py1) = compute_cursor_zoom_pan(0.0, 1.0, 0.0, 0.0, 0.25, -0.25);
        assert!((z1 - 1.0).abs() < 1e-6);
        assert!(px1 < -0.1, "Zooming toward right side must pan left, got {}", px1);
        assert!(py1 > 0.1, "Zooming toward top side must pan down, got {}", py1);
        // Zooming back to fit (0.0) cleanly centers pan at (0, 0)
        let (z0, px0, py0) = compute_cursor_zoom_pan(1.0, 0.0, px1, py1, 0.25, -0.25);
        assert_eq!((z0, px0, py0), (0.0, 0.0, 0.0));
    }

    #[test]
    fn micro_fade_cancel_commits_pending_pause_and_mute_consistently() {
        // Same-track interruption commits pending FadeOutPause / FadeOutMute and restores volume
        assert_eq!(
            resolve_micro_fade_cancel(MicroFadeKind::FadeOutPause, MicroFadeCancelMode::CommitAndRestore),
            (true, false, true)
        );
        assert_eq!(
            resolve_micro_fade_cancel(MicroFadeKind::FadeOutMute, MicroFadeCancelMode::CommitAndRestore),
            (false, true, true)
        );
        assert_eq!(
            resolve_micro_fade_cancel(MicroFadeKind::FadeInResume, MicroFadeCancelMode::CommitAndRestore),
            (false, false, true)
        );
        assert_eq!(
            resolve_micro_fade_cancel(MicroFadeKind::FadeInUnmute, MicroFadeCancelMode::CommitAndRestore),
            (false, false, true)
        );

        // Track change preserves pending mute onto the new track, but does NOT pause the new track
        assert_eq!(
            resolve_micro_fade_cancel(MicroFadeKind::FadeOutPause, MicroFadeCancelMode::TrackChange),
            (false, false, true)
        );
        assert_eq!(
            resolve_micro_fade_cancel(MicroFadeKind::FadeOutMute, MicroFadeCancelMode::TrackChange),
            (false, true, true)
        );

        // Shutdown discards without mutating player state
        assert_eq!(
            resolve_micro_fade_cancel(MicroFadeKind::FadeOutPause, MicroFadeCancelMode::Discard),
            (false, false, false)
        );
        assert_eq!(
            resolve_micro_fade_cancel(MicroFadeKind::FadeOutMute, MicroFadeCancelMode::Discard),
            (false, false, false)
        );
    }
}
