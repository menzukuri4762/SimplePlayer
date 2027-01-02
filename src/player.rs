use crate::config::{
    build_sox_swresample_opt, compute_upsample_target_hz, AppConfig, AudioQualityProfile,
    AudioUpsampleMode, BitPerfectMode, DsdOutputMode, LoudnessNormMode, QualityProfile,
    ReplayGainMode, ScreenshotFormat, UiLanguage, VideoColorParam, VolumeCurve,
};
use crate::mpv_ffi::*;
use crate::playlist::{classify_path, is_animated_image_ext, MediaKind};
use crate::ui_state::{AudioDeviceInfo, AudioSignalPathSnapshot, SignalPathBadge};
use std::ffi::{c_int, c_void, CStr, CString};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use windows::core::Interface;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const WM_APP_MPV_WAKEUP: u32 = 0x8000 + 101;
pub const WM_APP_MPV_RENDER: u32 = 0x8000 + 106;

const OBS_TIME_POS: u64 = 1;
const OBS_DURATION: u64 = 2;
const OBS_PAUSE: u64 = 3;
const OBS_VOLUME: u64 = 4;
const OBS_MUTE: u64 = 5;
const OBS_SPEED: u64 = 6;
const OBS_EOF_REACHED: u64 = 7;
const OBS_HWDEC_CURRENT: u64 = 8;
const OBS_VIDEO_W: u64 = 9;
const OBS_VIDEO_H: u64 = 10;
const OBS_MEDIA_TITLE: u64 = 11;
const OBS_ROTATE: u64 = 12;
const OBS_GAMMA: u64 = 13;
const OBS_PRIMARIES: u64 = 14;
const OBS_PIXELFORMAT: u64 = 15;
const OBS_HW_PIXELFORMAT: u64 = 16;

#[derive(Debug, Clone)]
pub struct TrackInfo {
    pub id: i64,
    pub kind: String,
    pub title: String,
    pub lang: String,
    pub selected: bool,
    pub albumart: bool,
}

impl TrackInfo {
    pub fn display_label(&self, lang: UiLanguage) -> String {
        let mut parts = Vec::new();
        if !self.title.is_empty() {
            parts.push(self.title.clone());
        }
        if !self.lang.is_empty() {
            parts.push(format!("[{}]", self.lang));
        }
        if parts.is_empty() {
            match lang {
                UiLanguage::Japanese => format!("トラック {}", self.id),
                UiLanguage::English => format!("Track {}", self.id),
            }
        } else {
            parts.join(" ")
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlaybackState {
    pub loaded: bool,
    pub file_path: String,
    pub media_kind: MediaKind,
    pub is_still_image: bool,
    pub is_animated_image: bool,
    pub time_pos: f64,
    pub duration: f64,
    pub paused: bool,
    pub eof_reached: bool,
    pub volume: f64,
    pub muted: bool,
    pub speed: f64,
    pub loop_file: bool, // User's preferred loop setting (not polluted by GIFs)
    pub video_w: i32,
    pub video_h: i32,
    pub rotate: i32,
    pub user_rotate: i32,
    pub flip_h: bool,
    pub audio_delay: f64,
    pub sub_delay: f64,
    pub video_gamma: String,
    pub video_primaries: String,
    pub video_pixfmt: String,
    pub video_hw_pixfmt: String,
    pub hwdec_current: String,
    pub media_title: String,
    pub zoom: f64,
    pub pan_x: f64,
    pub pan_y: f64,
    pub tracks: Vec<TrackInfo>,
}

impl Default for PlaybackState {
    fn default() -> Self {
        Self {
            loaded: false,
            file_path: String::new(),
            media_kind: MediaKind::Video,
            is_still_image: false,
            is_animated_image: false,
            time_pos: 0.0,
            duration: 0.0,
            paused: false,
            eof_reached: false,
            volume: 80.0,
            muted: false,
            speed: 1.0,
            loop_file: false,
            video_w: 0,
            video_h: 0,
            rotate: 0,
            user_rotate: 0,
            flip_h: false,
            audio_delay: 0.0,
            sub_delay: 0.0,
            video_gamma: String::new(),
            video_primaries: String::new(),
            video_pixfmt: String::new(),
            video_hw_pixfmt: String::new(),
            hwdec_current: String::new(),
            media_title: String::new(),
            zoom: 0.0,
            pan_x: 0.0,
            pan_y: 0.0,
            tracks: Vec::new(),
        }
    }
}

impl PlaybackState {
    pub fn zoom_percent(&self) -> i32 {
        (2.0_f64.powf(self.zoom) * 100.0).round() as i32
    }

    /// Returns effective (width, height) after applying stream rotation metadata (90/270 deg).
    pub fn effective_video_size(&self) -> (i32, i32) {
        let r = ((self.rotate % 360) + 360) % 360;
        if r == 90 || r == 270 {
            (self.video_h, self.video_w)
        } else {
            (self.video_w, self.video_h)
        }
    }

    pub fn is_hdr_or_high_bitdepth(&self) -> bool {
        fn is_high_bit_fmt(fmt: &str) -> bool {
            if fmt.is_empty() || fmt == "d3d11" || fmt == "nv12" || fmt == "nv21" {
                return false;
            }
            fmt.contains("p010")
                || fmt.contains("p016")
                || fmt.contains("p210")
                || fmt.contains("p410")
                || fmt.contains("p10")
                || fmt.contains("p12")
                || fmt.contains("p14")
                || fmt.contains("p16")
                || fmt.contains("y210")
                || fmt.contains("y410")
                || fmt.contains("y216")
                || fmt.contains("y416")
                || fmt.contains("rgb10")
                || fmt.contains("rgb48")
                || fmt.contains("rgba64")
                || fmt.contains("gray10")
                || fmt.contains("gray12")
                || fmt.contains("gray16")
        }
        let hdr_gamma = matches!(
            self.video_gamma.as_str(),
            "pq" | "hlg" | "v-log" | "s-log1" | "s-log2"
        );
        let wide_gamut = self.video_primaries == "bt.2020";
        let high_bit = is_high_bit_fmt(&self.video_pixfmt) || is_high_bit_fmt(&self.video_hw_pixfmt);
        hdr_gamma || wide_gamut || high_bit
    }
}

#[derive(Debug, Clone)]
pub enum PlayerNotification {
    FileLoaded,
    VideoReconfig,
    AudioReconfig,
    DopFallback,
    UpsampleFallback,
    TimeChanged,
    StateChanged,
    PauseChanged,
    EndOfFile,
    PlaybackFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveAudioMode {
    Normal,
    Upsampling,
    BitPerfectDspBypass,
    BitPerfectStrict,
    DsdDop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveAudioPlan {
    pub active_mode: ActiveAudioMode,
    pub audio_exclusive: bool,
    pub wasapi_buffer: &'static str,
    pub audio_spdif: &'static str,
    pub audio_samplerate: i64,
    pub af_format: Option<&'static str>,
    pub audio_normalize_downmix: bool,
    pub swresample_o: &'static str,
    pub resample_cutoff: &'static str,
    pub replaygain: &'static str,
    pub allow_dsp_filters: bool,
    pub lock_volume_100: bool,
    pub lock_speed_1x: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AoReloadPolicy {
    /// Pre-load configuration before `loadfile`: writes `af` property directly (never `af-command`)
    /// so the upcoming track instantiates its filter graph with exact initial gain from sample 0.
    PreLoad,
    /// Live update without triggering `ao-reload` / `audio-reload` (uses in-place `af-command`
    /// for `@norm` gain changes when filter topology is unchanged).
    NoReload,
    /// Reload AO if hardware/rate/format params changed, without rewinding playback position
    /// (used for live user setting changes, fallbacks, or device switches).
    ReloadKeepPosition,
    /// Reload AO on initial track format discovery (`FileLoaded` / `AudioReconfig`), and if
    /// playback had just passed `effective_start` within `(effective_start + 0.01, effective_start + 0.35)`,
    /// rewind cleanly to `effective_start` (never back into skipped leading silence).
    ReloadInitialStart { effective_start: f64 },
}

pub fn should_rewind_after_initial_ao_reload(time_pos: f64, effective_start: f64) -> bool {
    if !time_pos.is_finite() {
        return false;
    }
    let start = if effective_start.is_finite() && effective_start > 0.0 {
        effective_start
    } else {
        0.0
    };
    let delta = time_pos - start;
    delta > 0.01 && delta < 0.35
}

pub fn clamp_seek_target(seconds: f64, duration: f64) -> f64 {
    if !seconds.is_finite() {
        return 0.0;
    }
    if duration.is_finite() && duration > 0.0 {
        seconds.clamp(0.0, duration)
    } else {
        seconds.max(0.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioSyncOutcome {
    pub active_mode: ActiveAudioMode,
    pub lock_volume_100: bool,
    pub lock_speed_1x: bool,
    pub reloaded_ao: bool,
}

pub fn is_dsd_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("dsf") || e.eq_ignore_ascii_case("dff"))
        .unwrap_or(false)
}

pub fn is_dsd_codec_name(codec: &str) -> bool {
    let low = codec.trim().to_ascii_lowercase();
    low.starts_with("dsd_") || low == "dsd" || low.contains("dop")
}

/// Single source of truth for resolving audio pipeline precedence:
/// DSD (DoP) > Strict Bit-Perfect > DSP-Bypass Bit-Perfect > Upsampling / Normal.
pub fn compute_effective_audio_plan(
    cfg: &AppConfig,
    is_dsd_track: bool,
    dop_fallback: bool,
    upsample_fallback: bool,
    src_samplerate_hz: Option<i64>,
) -> EffectiveAudioPlan {
    let wasapi_buffer = cfg.wasapi_buffer_mode.mpv_value();

    // 1. DSD over PCM (DoP) passthrough takes top precedence for DSD tracks
    if is_dsd_track && cfg.dsd_output_mode == DsdOutputMode::Dop && !dop_fallback {
        return EffectiveAudioPlan {
            active_mode: ActiveAudioMode::DsdDop,
            audio_exclusive: true,
            wasapi_buffer,
            audio_spdif: "dsd",
            audio_samplerate: 0,
            af_format: None,
            audio_normalize_downmix: false,
            swresample_o: "",
            resample_cutoff: "0.96",
            replaygain: "no",
            allow_dsp_filters: false,
            lock_volume_100: true,
            lock_speed_1x: true,
        };
    }

    // 2. Bit-Perfect modes (Strict 100% locked or Exclusive + DSP Bypass with app volume)
    match cfg.bit_perfect_mode {
        BitPerfectMode::Strict => {
            return EffectiveAudioPlan {
                active_mode: ActiveAudioMode::BitPerfectStrict,
                audio_exclusive: true,
                wasapi_buffer,
                audio_spdif: "",
                audio_samplerate: 0,
                af_format: None,
                audio_normalize_downmix: false,
                swresample_o: "",
                resample_cutoff: "0.96",
                replaygain: "no",
                allow_dsp_filters: false,
                lock_volume_100: true,
                lock_speed_1x: true,
            };
        }
        BitPerfectMode::DspBypass => {
            return EffectiveAudioPlan {
                active_mode: ActiveAudioMode::BitPerfectDspBypass,
                audio_exclusive: true,
                wasapi_buffer,
                audio_spdif: "",
                audio_samplerate: 0,
                af_format: None,
                audio_normalize_downmix: false,
                swresample_o: "",
                resample_cutoff: "0.96",
                replaygain: "no",
                allow_dsp_filters: false,
                lock_volume_100: false,
                lock_speed_1x: false,
            };
        }
        BitPerfectMode::Off => {}
    }

    // 3. Standard / High-Precision / Audio Upsampling path
    let target_sr = if upsample_fallback {
        0
    } else {
        compute_upsample_target_hz(
            cfg.audio_upsample_mode,
            cfg.audio_upsample_max_rate,
            src_samplerate_hz,
        )
    };
    let upsampling_active = target_sr > 0;
    let swr = build_sox_swresample_opt(cfg.audio_quality, cfg.sox_filter_mode, upsampling_active);
    let cutoff = if upsampling_active || cfg.audio_quality == AudioQualityProfile::HighPrecision {
        "0.96"
    } else {
        "0.94"
    };
    // Prevent double normalization: suppress native ReplayGain whenever Loudness Norm (TrackLufs / Dynamic) is active.
    let replaygain = if cfg.effective_loudness_norm_mode() != LoudnessNormMode::Off {
        "no"
    } else {
        cfg.replaygain.mpv_value()
    };
    EffectiveAudioPlan {
        active_mode: if upsampling_active {
            ActiveAudioMode::Upsampling
        } else {
            ActiveAudioMode::Normal
        },
        audio_exclusive: cfg.audio_exclusive,
        wasapi_buffer,
        audio_spdif: "",
        audio_samplerate: target_sr,
        af_format: cfg.audio_output_format.mpv_af_format(),
        audio_normalize_downmix: true,
        swresample_o: swr,
        resample_cutoff: cutoff,
        replaygain,
        allow_dsp_filters: true,
        lock_volume_100: false,
        lock_speed_1x: false,
    }
}

extern "C" fn wakeup_trampoline(ctx: *mut c_void) {
    let raw_hwnd = ctx as isize;
    if raw_hwnd != 0 {
        unsafe {
            let _ = PostMessageW(
                HWND(raw_hwnd as *mut c_void),
                WM_APP_MPV_WAKEUP,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn has_nvidia_dxgi_adapter() -> bool {
    unsafe {
        let Ok(factory): Result<IDXGIFactory1, _> = CreateDXGIFactory1() else {
            return true; // Assume capable if DXGI query unavailable
        };
        // mpv's default d3d11 backend creates its device on DXGI adapter 0 (the OS/user-selected GPU for this process).
        // Checking adapter 0 avoids false positives on Optimus laptops running on an Intel iGPU.
        if let Ok(adapter) = factory.EnumAdapters1(0) {
            if let Ok(desc) = adapter.GetDesc1() {
                return desc.VendorId == 0x10DE;
            }
        }
    }
    false
}

struct RenderNotifyCtx {
    notify_hwnd: isize,
    pending: AtomicBool,
}

extern "C" fn render_update_trampoline(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let st = unsafe { &*(ctx as *const RenderNotifyCtx) };
    if st.notify_hwnd != 0 && !st.pending.swap(true, Ordering::AcqRel) {
        unsafe {
            let _ = PostMessageW(
                HWND(st.notify_hwnd as *mut c_void),
                WM_APP_MPV_RENDER,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

pub struct Player {
    api: Arc<MpvApi>,
    handle: *mut MpvHandle,
    render_ctx: *mut MpvRenderContext,
    render_notify: Option<Box<RenderNotifyCtx>>,
    pub state: PlaybackState,
    vsr_enabled: bool,
    has_nvidia_gpu: bool,
    vsr_failed_for_file: bool,
    vsr_consecutive_failures: u32,
    vsr_active: bool,
    vsr_pending_sync_at: Option<Instant>,
    viewport_w: i32,
    viewport_h: i32,
    stream_base_rotate: i32,
    hflip_vf_active: bool,
    current_is_dsd: bool,
    dop_fallback_for_file: bool,
    upsample_fallback_for_file: bool,
    src_audio_samplerate: Option<i64>,
    track_lufs_gain_db: Option<f64>,
    volume_curve: VolumeCurve,
    micro_fade_active: bool,
    micro_fade_guard_until: Option<Instant>,
    applied_plan: Option<EffectiveAudioPlan>,
    applied_gapless: Option<bool>,
    applied_volume_gain_db: f64,
    applied_af_spec: String,
    applied_af_option_spec: String,
    applied_af_shell: String,
    applied_audio_wait_open: &'static str,
    initial_ao_reload_rewind_armed: bool,
    file_loaded_ready: bool,
}

impl Player {
    pub const AUDIO_WAIT_OPEN_COLD: &'static str = "0.15";
    pub const AUDIO_WAIT_OPEN_WARM: &'static str = "0.0";

    /// Returns `"0.0"` for warm continuous transitions (device already open & playing, or immediate
    /// auto-advance at track end) and `"0.15"` for cold starts (idle, stopped, paused, or still image).
    pub fn compute_audio_wait_open_for_load(
        was_loaded: bool,
        was_still_image: bool,
        was_paused: bool,
        was_eof: bool,
        continuous_auto_advance: bool,
    ) -> &'static str {
        if continuous_auto_advance
            || (was_loaded && !was_still_image && !was_paused && !was_eof)
        {
            Self::AUDIO_WAIT_OPEN_WARM
        } else {
            Self::AUDIO_WAIT_OPEN_COLD
        }
    }
    fn create_instance(
        api: &Arc<MpvApi>,
        video_hwnd: HWND,
        notify_hwnd: HWND,
        cfg: &AppConfig,
        d3d: Option<&ID3D11Device>,
    ) -> Result<(*mut MpvHandle, *mut MpvRenderContext, Option<Box<RenderNotifyCtx>>), String> {
        let handle = unsafe { (api.create)() };
        if handle.is_null() {
            return Err("mpv_create failed".into());
        }

        unsafe {
            api.set_opt_str(handle, "config", "no");
            api.set_opt_str(handle, "load-scripts", "no");
            api.set_opt_str(handle, "ytdl", "no");
            api.set_opt_str(handle, "load-unsafe-playlists", "no");
            api.set_opt_str(handle, "demuxer-lavf-o", "protocol_whitelist=file,pipe,memory");
            if d3d.is_some() {
                api.set_opt_str(handle, "vo", "libmpv");
                api.set_opt_str(handle, "video-timing-offset", "0");
            } else {
                api.set_opt_i64(handle, "wid", video_hwnd.0 as isize as i64);
                api.set_opt_str(handle, "vo", "gpu-next,gpu");
                api.set_opt_str(handle, "gpu-api", "d3d11");
                api.set_opt_str(handle, "gpu-context", "d3d11");
            }
            api.set_opt_str(handle, "hwdec", if cfg.hwdec_enabled { "d3d11va,auto-safe" } else { "no" });
            api.set_opt_str(handle, "hwdec-codecs", "all");

            apply_quality_profile_opts(api, handle, cfg.quality_profile);
            api.set_opt_str(handle, "dither-depth", "auto");
            let scache_dir = persistent_shader_cache_dir();
            let _ = std::fs::create_dir_all(&scache_dir);
            api.set_opt_str(handle, "gpu-shader-cache", "yes");
            api.set_opt_str(handle, "gpu-shader-cache-dir", &scache_dir.to_string_lossy());
            api.set_opt_str(handle, "demuxer-readahead-secs", "2");
            api.set_opt_str(handle, "demuxer-max-bytes", "48MiB");
            api.set_opt_str(handle, "demuxer-max-back-bytes", "16MiB");
            api.set_opt_str(handle, "cache-pause", "no");
            api.set_opt_str(handle, "keepaspect", "yes");
            api.set_opt_str(handle, "background-color", "#0C0E14");

            api.set_opt_str(handle, "keep-open", "yes");
            api.set_opt_str(handle, "idle", "yes");
            api.set_opt_str(handle, "image-display-duration", "inf");
            api.set_opt_str(handle, "osc", "no");
            api.set_opt_str(handle, "osd-level", "0");
            api.set_opt_str(handle, "input-default-bindings", "no");
            api.set_opt_str(handle, "input-vo-keyboard", "no");
            api.set_opt_str(handle, "input-cursor", "no");
            api.set_opt_str(handle, "cursor-autohide", "no");
            api.set_opt_str(handle, "sub-auto", if cfg.sub_auto_load { "fuzzy" } else { "no" });
            api.set_opt_str(handle, "sub-font", "Yu Gothic UI");
            api.set_opt_str(handle, "sub-scale", &format!("{:.2}", cfg.sub_scale));
            api.set_opt_str(handle, "audio-file-auto", "no");
            api.set_opt_str(handle, "audio-pitch-correction", if cfg.audio_pitch_correction { "yes" } else { "no" });
            let init_plan = compute_effective_audio_plan(cfg, false, false, false, None);
            api.set_opt_str(
                handle,
                "audio-normalize-downmix",
                if init_plan.audio_normalize_downmix { "yes" } else { "no" },
            );
            api.set_opt_str(handle, "audio-swresample-o", init_plan.swresample_o);
            api.set_opt_str(handle, "audio-resample-cutoff", init_plan.resample_cutoff);
            api.set_opt_str(handle, "gapless-audio", if cfg.gapless_audio { "yes" } else { "no" });
            // Feed 150ms of clean digital silence when opening a cold audio device so WASAPI /
            // USB DACs / HDMI wake up cleanly without clicking or chopping off the first note
            // (gapless track transitions keep the device open and incur zero extra pause).
            api.set_opt_str(handle, "audio-wait-open", Self::AUDIO_WAIT_OPEN_COLD);
            api.set_opt_str(handle, "replaygain", init_plan.replaygain);
            api.set_opt_str(handle, "replaygain-clip", "no");
            api.set_opt_str(handle, "audio-exclusive", if init_plan.audio_exclusive { "yes" } else { "no" });
            api.set_opt_str(handle, "wasapi-exclusive-buffer", init_plan.wasapi_buffer);
            api.set_opt_str(handle, "audio-spdif", init_plan.audio_spdif);
            if init_plan.audio_samplerate > 0 {
                api.set_opt_i64(handle, "audio-samplerate", init_plan.audio_samplerate);
            }
            let dev = cfg.audio_device.trim();
            if !dev.is_empty() && dev != "auto" {
                api.set_opt_str(handle, "audio-device", dev);
            }
            let init_eq = if init_plan.allow_dsp_filters {
                cfg.active_eq_lavfi_graph()
            } else {
                None
            };
            let init_norm = if init_plan.allow_dsp_filters {
                cfg.effective_loudness_norm_mode()
            } else {
                LoudnessNormMode::Off
            };
            let init_lim = if init_plan.allow_dsp_filters && cfg.audio_limiter_enabled {
                Some(cfg.limiter_linear_limit())
            } else {
                None
            };
            let init_af = compose_initial_af(
                init_norm,
                None,
                init_lim,
                init_eq.as_deref(),
                init_plan.af_format,
            );
            if !init_af.is_empty() {
                api.set_opt_str(handle, "af", &init_af);
            }
            api.set_opt_i64(handle, "brightness", cfg.video_brightness.clamp(-100, 100) as i64);
            api.set_opt_i64(handle, "contrast", cfg.video_contrast.clamp(-100, 100) as i64);
            api.set_opt_i64(handle, "saturation", cfg.video_saturation.clamp(-100, 100) as i64);
            api.set_opt_i64(handle, "gamma", cfg.video_gamma.clamp(-100, 100) as i64);
            api.set_opt_str(handle, "video-sync", "audio");
            api.set_opt_str(handle, "hr-seek", if cfg.hr_seek { "yes" } else { "no" });
            let init_vol = if init_plan.lock_volume_100 {
                100.0
            } else if cfg.remember_volume {
                cfg.volume
            } else {
                80.0_f64.min(cfg.volume_max)
            };
            let init_mute = if init_plan.lock_volume_100 {
                false
            } else if cfg.remember_volume {
                cfg.muted
            } else {
                false
            };
            api.set_opt_str(handle, "volume-max", &format!("{}", cfg.volume_max as i32));
            let init_mpv_vol = if init_plan.lock_volume_100 {
                100.0
            } else {
                cfg.volume_curve.to_mpv_volume(init_vol)
            };
            api.set_opt_str(handle, "volume", &format!("{:.2}", init_mpv_vol));
            api.set_opt_str(handle, "mute", if init_mute { "yes" } else { "no" });
            api.set_opt_str(handle, "loop-file", if cfg.loop_file { "inf" } else { "no" });

            let ss_dir = cfg.resolved_screenshot_dir();
            let _ = std::fs::create_dir_all(&ss_dir);
            api.set_opt_str(handle, "screenshot-format", cfg.screenshot_format.mpv_name());
            api.set_opt_str(handle, "screenshot-directory", &ss_dir.to_string_lossy());
            api.set_opt_str(handle, "screenshot-template", "SimplePlayer_%F_%P");

            let rc = (api.initialize)(handle);
            if rc < 0 {
                (api.terminate_destroy)(handle);
                return Err(format!("mpv_initialize failed (code {})", rc));
            }

            if let Ok(lvl) = CString::new("warn") {
                (api.request_log_messages)(handle, lvl.as_ptr());
            }

            api.observe(handle, OBS_TIME_POS, "time-pos", MPV_FORMAT_DOUBLE);
            api.observe(handle, OBS_DURATION, "duration", MPV_FORMAT_DOUBLE);
            api.observe(handle, OBS_PAUSE, "pause", MPV_FORMAT_FLAG);
            api.observe(handle, OBS_VOLUME, "volume", MPV_FORMAT_DOUBLE);
            api.observe(handle, OBS_MUTE, "mute", MPV_FORMAT_FLAG);
            api.observe(handle, OBS_SPEED, "speed", MPV_FORMAT_DOUBLE);
            api.observe(handle, OBS_EOF_REACHED, "eof-reached", MPV_FORMAT_FLAG);
            api.observe(handle, OBS_HWDEC_CURRENT, "hwdec-current", MPV_FORMAT_STRING);
            api.observe(handle, OBS_VIDEO_W, "video-params/dw", MPV_FORMAT_INT64);
            api.observe(handle, OBS_VIDEO_H, "video-params/dh", MPV_FORMAT_INT64);
            api.observe(handle, OBS_MEDIA_TITLE, "media-title", MPV_FORMAT_STRING);
            api.observe(handle, OBS_ROTATE, "video-params/rotate", MPV_FORMAT_INT64);
            api.observe(handle, OBS_GAMMA, "video-params/gamma", MPV_FORMAT_STRING);
            api.observe(handle, OBS_PRIMARIES, "video-params/primaries", MPV_FORMAT_STRING);
            api.observe(handle, OBS_PIXELFORMAT, "video-params/pixelformat", MPV_FORMAT_STRING);
            api.observe(handle, OBS_HW_PIXELFORMAT, "video-params/hw-pixelformat", MPV_FORMAT_STRING);

            (api.set_wakeup_callback)(
                handle,
                wakeup_trampoline,
                notify_hwnd.0 as isize as *mut c_void,
            );
        }

        if let Some(dev) = d3d {
            match Self::create_d3d11_render_ctx(api, handle, dev, notify_hwnd) {
                Ok((rctx, notify)) => return Ok((handle, rctx, Some(notify))),
                Err(_err) => {
                    unsafe {
                        (api.set_wakeup_callback)(handle, wakeup_trampoline, std::ptr::null_mut());
                        (api.terminate_destroy)(handle);
                    }
                    return Err(_err);
                }
            }
        }
        Ok((handle, std::ptr::null_mut(), None))
    }

    fn create_d3d11_render_ctx(
        api: &MpvApi,
        handle: *mut MpvHandle,
        dev: &ID3D11Device,
        notify_hwnd: HWND,
    ) -> Result<(*mut MpvRenderContext, Box<RenderNotifyCtx>), String> {
        let mut init_params = MpvD3d11InitParams {
            device: dev.as_raw(),
        };
        let api_type = b"d3d11\0";
        let renderer = b"gpu-next\0";
        let mut params = [
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_API_TYPE,
                data: api_type.as_ptr() as *mut c_void,
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_D3D11_INIT_PARAMS,
                data: &mut init_params as *mut _ as *mut c_void,
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_RENDERER,
                data: renderer.as_ptr() as *mut c_void,
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_INVALID,
                data: std::ptr::null_mut(),
            },
        ];
        let mut rctx: *mut MpvRenderContext = std::ptr::null_mut();
        let rc = unsafe { (api.render_context_create)(&mut rctx, handle, params.as_mut_ptr()) };
        if rc < 0 || rctx.is_null() {
            return Err(format!("mpv_render_context_create(d3d11) failed (code {})", rc));
        }
        let mut notify = Box::new(RenderNotifyCtx {
            notify_hwnd: notify_hwnd.0 as isize,
            pending: AtomicBool::new(false),
        });
        unsafe {
            let notify_ptr = notify.as_mut() as *mut RenderNotifyCtx as *mut c_void;
            (api.render_context_set_update_callback)(
                rctx,
                Some(render_update_trampoline),
                notify_ptr,
            );
        }
        Ok((rctx, notify))
    }

    pub fn new(
        api: Arc<MpvApi>,
        video_hwnd: HWND,
        notify_hwnd: HWND,
        cfg: &AppConfig,
        d3d: Option<&ID3D11Device>,
    ) -> Result<Self, String> {
        let has_nvidia_gpu = has_nvidia_dxgi_adapter();

        let (handle, render_ctx, render_notify) = if let Some(dev) = d3d {
            match Self::create_instance(&api, video_hwnd, notify_hwnd, cfg, Some(dev)) {
                Ok(v) => v,
                Err(_) => Self::create_instance(&api, video_hwnd, notify_hwnd, cfg, None)?,
            }
        } else {
            Self::create_instance(&api, video_hwnd, notify_hwnd, cfg, None)?
        };

        let init_plan = compute_effective_audio_plan(cfg, false, false, false, None);
        let init_eq = if init_plan.allow_dsp_filters {
            cfg.active_eq_lavfi_graph()
        } else {
            None
        };
        let init_norm = if init_plan.allow_dsp_filters {
            cfg.effective_loudness_norm_mode()
        } else {
            LoudnessNormMode::Off
        };
        let init_lim = if init_plan.allow_dsp_filters && cfg.audio_limiter_enabled {
            Some(cfg.limiter_linear_limit())
        } else {
            None
        };
        let init_af = compose_initial_af(
            init_norm,
            None,
            init_lim,
            init_eq.as_deref(),
            init_plan.af_format,
        );
        let init_af_shell = compose_af_shell(
            init_norm,
            init_lim,
            init_eq.as_deref(),
            init_plan.af_format,
        );
        let mut state = PlaybackState::default();
        state.volume = if init_plan.lock_volume_100 {
            100.0
        } else if cfg.remember_volume {
            cfg.volume
        } else {
            80.0_f64.min(cfg.volume_max)
        };
        state.muted = if init_plan.lock_volume_100 {
            false
        } else if cfg.remember_volume {
            cfg.muted
        } else {
            false
        };
        state.loop_file = cfg.loop_file;

        Ok(Self {
            api,
            handle,
            render_ctx,
            render_notify,
            state,
            vsr_enabled: cfg.vsr_enabled,
            has_nvidia_gpu,
            vsr_failed_for_file: false,
            vsr_consecutive_failures: 0,
            vsr_active: false,
            vsr_pending_sync_at: None,
            viewport_w: cfg.window_w,
            viewport_h: cfg.window_h,
            stream_base_rotate: 0,
            hflip_vf_active: false,
            current_is_dsd: false,
            dop_fallback_for_file: false,
            upsample_fallback_for_file: false,
            src_audio_samplerate: None,
            track_lufs_gain_db: None,
            volume_curve: cfg.volume_curve,
            micro_fade_active: false,
            micro_fade_guard_until: None,
            applied_plan: Some(init_plan),
            applied_gapless: Some(cfg.gapless_audio),
            applied_volume_gain_db: 0.0,
            applied_af_spec: init_af.clone(),
            applied_af_option_spec: init_af,
            applied_af_shell: init_af_shell,
            applied_audio_wait_open: Self::AUDIO_WAIT_OPEN_COLD,
            initial_ao_reload_rewind_armed: false,
            file_loaded_ready: false,
        })
    }

    pub fn is_d3d11_render(&self) -> bool {
        !self.render_ctx.is_null()
    }

    /// Clears coalesced wake flag BEFORE calling `mpv_render_context_update` so updates
    /// queued concurrently never get dropped.
    pub fn poll_render_update(&self) -> bool {
        if self.render_ctx.is_null() {
            return false;
        }
        if let Some(n) = self.render_notify.as_ref() {
            n.pending.store(false, Ordering::Release);
        }
        let flags = unsafe { (self.api.render_context_update)(self.render_ctx) };
        (flags & MPV_RENDER_UPDATE_FRAME) != 0
    }

    /// Renders the current mpv frame directly into `target_tex` (non-blocking) with full
    /// `ClearState()` isolation before and after per `render_d3d11.h`.
    pub fn render_d3d11_frame(
        &self,
        target_tex: &ID3D11Texture2D,
        d3d_ctx: &ID3D11DeviceContext,
    ) -> bool {
        if self.render_ctx.is_null() {
            return false;
        }
        let mut fbo = MpvD3d11Fbo {
            tex: target_tex.as_raw(),
        };
        let mut block: c_int = 0;
        let mut params = [
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_D3D11_FBO,
                data: &mut fbo as *mut _ as *mut c_void,
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                data: &mut block as *mut _ as *mut c_void,
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_INVALID,
                data: std::ptr::null_mut(),
            },
        ];
        unsafe {
            d3d_ctx.ClearState();
            let rc = (self.api.render_context_render)(self.render_ctx, params.as_mut_ptr());
            d3d_ctx.ClearState();
            rc >= 0
        }
    }

    pub fn report_d3d11_swap(&self) {
        if !self.render_ctx.is_null() {
            unsafe {
                (self.api.render_context_report_swap)(self.render_ctx);
            }
        }
    }

    pub fn detach_d3d11_render_context(&mut self) {
        if !self.render_ctx.is_null() {
            unsafe {
                (self.api.render_context_set_update_callback)(
                    self.render_ctx,
                    None,
                    std::ptr::null_mut(),
                );
                (self.api.render_context_free)(self.render_ctx);
            }
            self.render_ctx = std::ptr::null_mut();
        }
        self.render_notify = None;
    }

    pub fn reattach_d3d11_render_context(&mut self, dev: &ID3D11Device, notify_hwnd: HWND) -> bool {
        self.detach_d3d11_render_context();
        if self.handle.is_null() {
            return false;
        }
        match Self::create_d3d11_render_ctx(&self.api, self.handle, dev, notify_hwnd) {
            Ok((rctx, notify)) => {
                self.render_ctx = rctx;
                self.render_notify = Some(notify);
                true
            }
            Err(_) => false,
        }
    }

    pub fn apply_quality_profile(&self, profile: QualityProfile) {
        unsafe {
            match profile {
                QualityProfile::Lightweight => {
                    self.api.set_prop_str(self.handle, "scale", "bilinear");
                    self.api.set_prop_str(self.handle, "dscale", "bilinear");
                    self.api.set_prop_str(self.handle, "cscale", "bilinear");
                    self.api.set_prop_str(self.handle, "correct-downscaling", "no");
                }
                QualityProfile::Balanced => {
                    self.api.set_prop_str(self.handle, "scale", "spline36");
                    self.api.set_prop_str(self.handle, "dscale", "hermite");
                    self.api.set_prop_str(self.handle, "cscale", "spline36");
                    self.api.set_prop_str(self.handle, "correct-downscaling", "yes");
                }
                QualityProfile::HighSharp => {
                    self.api.set_prop_str(self.handle, "scale", "ewa_lanczossharp");
                    self.api.set_prop_str(self.handle, "dscale", "catmull_rom");
                    self.api.set_prop_str(self.handle, "cscale", "spline36");
                    self.api.set_prop_str(self.handle, "correct-downscaling", "yes");
                }
            }
        }
    }

    pub fn set_hwdec(&mut self, enabled: bool) {
        unsafe {
            self.api.set_prop_str(
                self.handle,
                "hwdec",
                if enabled { "d3d11va,auto-safe" } else { "no" },
            );
        }
        if !enabled {
            self.clear_vsr();
        } else {
            self.sync_vsr();
        }
    }

    pub fn set_audio_pitch_correction(&self, enabled: bool) {
        unsafe {
            self.api.set_prop_str(
                self.handle,
                "audio-pitch-correction",
                if enabled { "yes" } else { "no" },
            );
        }
    }

    pub fn set_hr_seek(&self, enabled: bool) {
        unsafe {
            self.api
                .set_prop_str(self.handle, "hr-seek", if enabled { "yes" } else { "no" });
        }
    }

    pub fn set_sub_scale(&self, scale: f64) {
        let clamped = scale.clamp(0.5, 2.0);
        unsafe {
            self.api.set_prop_f64(self.handle, "sub-scale", clamped);
        }
    }

    pub fn set_sub_auto_load(&self, enabled: bool) {
        unsafe {
            self.api
                .set_prop_str(self.handle, "sub-auto", if enabled { "fuzzy" } else { "no" });
        }
    }

    pub fn set_audio_wait_open(&mut self, val: &'static str) {
        if self.applied_audio_wait_open != val {
            self.applied_audio_wait_open = val;
            unsafe {
                self.api.set_prop_str(self.handle, "audio-wait-open", val);
            }
        }
    }

    pub fn disarm_initial_ao_reload_rewind(&mut self) {
        self.initial_ao_reload_rewind_armed = false;
    }

    pub fn prepare_audio_for_file(
        &mut self,
        path: &Path,
        cfg: &AppConfig,
        initial_lufs_gain_db: Option<f64>,
        initial_src_samplerate: Option<i64>,
    ) -> AudioSyncOutcome {
        self.current_is_dsd = is_dsd_path(path);
        self.dop_fallback_for_file = false;
        self.upsample_fallback_for_file = false;
        self.src_audio_samplerate = initial_src_samplerate.filter(|&sr| sr > 0);
        self.track_lufs_gain_db = initial_lufs_gain_db
            .filter(|g| g.is_finite())
            .map(|g| g.clamp(-18.0, 12.0));
        // Apply pre-load options (notably `audio-spdif=dsd`, IntegerMultiple `audio-samplerate`,
        // and initial Track-LUFS `@norm`) BEFORE `loadfile` so zero mid-playback `ao-reload` occurs.
        self.sync_audio_pipeline(cfg, AoReloadPolicy::PreLoad)
    }

    pub fn set_track_lufs_gain_db(&mut self, gain_db: Option<f64>, cfg: &AppConfig) {
        let clean = gain_db.filter(|g| g.is_finite()).map(|g| g.clamp(-18.0, 12.0));
        let changed = match (self.track_lufs_gain_db, clean) {
            (Some(a), Some(b)) => (a - b).abs() >= 0.05,
            (None, None) => false,
            _ => true,
        };
        self.track_lufs_gain_db = clean;
        if changed {
            self.sync_audio_pipeline(cfg, AoReloadPolicy::NoReload);
        }
    }

    pub fn is_exclusive_output_active(&self) -> bool {
        self.applied_plan
            .as_ref()
            .map(|p| p.audio_exclusive)
            .unwrap_or(false)
    }

    pub fn load_file_with_config(
        &mut self,
        path: &Path,
        cfg: &AppConfig,
        initial_lufs_gain_db: Option<f64>,
        initial_src_samplerate: Option<i64>,
        continuous_auto_advance: bool,
    ) -> AudioSyncOutcome {
        let wait_open = Self::compute_audio_wait_open_for_load(
            self.state.loaded,
            self.state.is_still_image,
            self.state.paused,
            self.state.eof_reached,
            continuous_auto_advance,
        );
        self.set_audio_wait_open(wait_open);
        let outcome =
            self.prepare_audio_for_file(path, cfg, initial_lufs_gain_db, initial_src_samplerate);
        self.load_file(path);
        outcome
    }

    pub fn load_file(&mut self, path: &Path) {
        self.clear_vsr();
        self.vsr_failed_for_file = false;
        self.vsr_pending_sync_at = None;
        self.initial_ao_reload_rewind_armed = true;
        self.file_loaded_ready = false;
        self.reset_zoom_pan();

        self.state.loaded = true;
        self.state.file_path = path.to_string_lossy().into_owned();
        self.state.media_kind = classify_path(path).unwrap_or(MediaKind::Video);
        self.state.is_animated_image =
            self.state.media_kind == MediaKind::Image && is_animated_image_ext(path);
        self.state.is_still_image =
            self.state.media_kind == MediaKind::Image && !self.state.is_animated_image;
        self.state.time_pos = 0.0;
        self.state.duration = 0.0;
        self.state.eof_reached = false;
        self.state.video_w = 0;
        self.state.video_h = 0;
        self.state.rotate = 0;
        self.state.user_rotate = 0;
        self.state.flip_h = false;
        self.state.audio_delay = 0.0;
        self.state.sub_delay = 0.0;
        self.stream_base_rotate = 0;
        self.state.video_gamma.clear();
        self.state.video_primaries.clear();
        self.state.video_pixfmt.clear();
        self.state.video_hw_pixfmt.clear();
        self.state.tracks.clear();

        unsafe {
            self.api.set_prop_str(self.handle, "video-rotate", "no");
            self.api.set_prop_f64(self.handle, "video-scale-x", 1.0);
            if self.hflip_vf_active {
                self.api.cmd(self.handle, &["vf", "remove", "@hflip"]);
                self.hflip_vf_active = false;
            }
            self.api.set_prop_f64(self.handle, "audio-delay", 0.0);
            self.api.set_prop_f64(self.handle, "sub-delay", 0.0);
            if self.state.media_kind == MediaKind::Audio {
                self.api.set_prop_str(self.handle, "vid", "no");
            } else {
                self.api.set_prop_str(self.handle, "vid", "auto");
            }

            // Do not overwrite user's saved `state.loop_file` when auto-looping animated GIFs
            let mpv_loop = if self.state.is_animated_image || self.state.loop_file {
                "inf"
            } else {
                "no"
            };
            self.api.set_prop_str(self.handle, "loop-file", mpv_loop);
            self.state.paused = false;
            self.api.set_prop_flag(self.handle, "pause", false);
            let p_str = path.to_string_lossy();
            self.api.cmd_async(self.handle, &["loadfile", &p_str, "replace"]);
        }
    }

    pub fn add_subtitle(&self, path: &Path) {
        let p_str = path.to_string_lossy();
        unsafe {
            self.api.cmd_async(self.handle, &["sub-add", &p_str, "select"]);
        }
    }

    pub fn set_paused(&mut self, paused: bool) {
        if !self.state.loaded || self.state.is_still_image {
            return;
        }
        if paused {
            self.set_audio_wait_open(Self::AUDIO_WAIT_OPEN_COLD);
        }
        self.state.paused = paused;
        unsafe {
            self.api.set_prop_flag(self.handle, "pause", paused);
        }
    }

    pub fn toggle_pause(&mut self) {
        if !self.state.loaded || self.state.is_still_image {
            return;
        }
        unsafe {
            if self.state.eof_reached {
                self.seek_absolute(0.0);
                self.api.set_prop_flag(self.handle, "pause", false);
            } else {
                let next = !self.state.paused;
                if next {
                    self.set_audio_wait_open(Self::AUDIO_WAIT_OPEN_COLD);
                }
                self.api.set_prop_flag(self.handle, "pause", next);
            }
        }
    }

    pub fn restart_from_start(&mut self) {
        if !self.state.loaded || self.state.is_still_image {
            return;
        }
        self.seek_absolute(0.0);
        unsafe {
            self.api.set_prop_flag(self.handle, "pause", false);
        }
    }

    pub fn seek_relative(&mut self, seconds: f64) {
        if !self.state.loaded || self.state.is_still_image {
            return;
        }
        let s = format!("{:.3}", seconds);
        unsafe {
            self.api.cmd_async(self.handle, &["seek", &s, "relative"]);
        }
    }

    pub fn seek_absolute(&mut self, seconds: f64) {
        if !self.state.loaded || self.state.is_still_image {
            return;
        }
        let clamped = clamp_seek_target(seconds, self.state.duration);
        let s = format!("{:.3}", clamped);
        unsafe {
            self.api
                .cmd_async(self.handle, &["seek", &s, "absolute", "exact"]);
        }
    }

    pub fn set_volume(&mut self, vol: f64, max_vol: f64) {
        self.micro_fade_guard_until = None;
        let clamped = vol.clamp(0.0, max_vol);
        self.state.volume = clamped;
        let mpv_vol = self.volume_curve.to_mpv_volume(clamped);
        unsafe {
            self.api.set_prop_f64(self.handle, "volume", mpv_vol);
        }
        if clamped > 0.0 && self.state.muted {
            self.set_mute(false);
        }
    }

    /// Updates software volume without touching mute state (used by sleep fade-out & safe restore).
    pub fn set_volume_preserve_mute(&mut self, vol: f64, max_vol: f64) {
        self.micro_fade_guard_until = None;
        let clamped = vol.clamp(0.0, max_vol);
        self.state.volume = clamped;
        let mpv_vol = self.volume_curve.to_mpv_volume(clamped);
        unsafe {
            self.api.set_prop_f64(self.handle, "volume", mpv_vol);
        }
    }

    /// Sets temporary mpv software gain during pause/resume/mute micro-fade without altering logical UI volume.
    pub fn set_micro_fade_volume(&mut self, active: bool, ui_vol: f64, max_vol: f64) {
        self.micro_fade_active = active;
        self.micro_fade_guard_until = if active {
            None
        } else {
            // Brief guard window absorbs any stale async OBS_VOLUME events emitted while fading out/in
            Some(Instant::now() + std::time::Duration::from_millis(180))
        };
        let clamped = ui_vol.clamp(0.0, max_vol);
        let mpv_vol = self.volume_curve.to_mpv_volume(clamped);
        unsafe {
            self.api.set_prop_f64(self.handle, "volume", mpv_vol);
        }
    }

    pub fn set_volume_curve(&mut self, curve: VolumeCurve, max_vol: f64) {
        if self.volume_curve == curve {
            return;
        }
        self.volume_curve = curve;
        if !self.micro_fade_active {
            let clamped = self.state.volume.clamp(0.0, max_vol);
            let mpv_vol = self.volume_curve.to_mpv_volume(clamped);
            unsafe {
                self.api.set_prop_f64(self.handle, "volume", mpv_vol);
            }
        }
    }

    pub fn set_volume_max(&self, max_vol: f64) {
        unsafe {
            self.api
                .set_prop_str(self.handle, "volume-max", &format!("{}", max_vol as i32));
        }
    }

    pub fn set_mute(&mut self, muted: bool) {
        self.state.muted = muted;
        unsafe {
            self.api.set_prop_flag(self.handle, "mute", muted);
        }
    }

    pub fn toggle_mute(&mut self) {
        self.set_mute(!self.state.muted);
    }

    pub fn stop_playback(&mut self) {
        self.clear_vsr();
        self.vsr_failed_for_file = false;
        self.vsr_pending_sync_at = None;
        self.initial_ao_reload_rewind_armed = false;
        self.file_loaded_ready = false;
        self.set_audio_wait_open(Self::AUDIO_WAIT_OPEN_COLD);
        unsafe {
            self.api.cmd_async(self.handle, &["stop"]);
        }
    }

    pub fn set_loop(&mut self, enabled: bool) {
        self.state.loop_file = enabled;
        let mpv_loop = if self.state.is_animated_image || enabled {
            "inf"
        } else {
            "no"
        };
        unsafe {
            self.api.set_prop_str(self.handle, "loop-file", mpv_loop);
        }
    }

    pub fn set_speed(&mut self, speed: f64) {
        let clamped = ((speed * 100.0).round() / 100.0).clamp(0.25, 4.0);
        self.state.speed = clamped;
        unsafe {
            self.api.set_prop_f64(self.handle, "speed", clamped);
        }
    }

    pub fn set_user_rotate(&mut self, deg: i32) -> i32 {
        let d = deg.rem_euclid(360) / 90 * 90;
        self.state.user_rotate = d;
        if self.state.is_still_image {
            self.state.rotate = d;
            return d;
        }
        let target = (self.stream_base_rotate + d).rem_euclid(360);
        self.state.rotate = target;
        unsafe {
            if d == 0 {
                self.api.set_prop_str(self.handle, "video-rotate", "no");
            } else {
                self.api.set_prop_str(self.handle, "video-rotate", &target.to_string());
            }
        }
        self.schedule_vsr_sync();
        d
    }

    pub fn rotate_step(&mut self, delta_deg: i32) -> i32 {
        let next = (self.state.user_rotate + delta_deg).rem_euclid(360);
        self.set_user_rotate(next)
    }

    pub fn set_flip_h(&mut self, flip: bool) -> bool {
        self.state.flip_h = flip;
        if self.state.is_still_image {
            return flip;
        }
        unsafe {
            let rc = self.api.set_prop_f64(self.handle, "video-scale-x", if flip { -1.0 } else { 1.0 });
            if rc < 0 {
                if flip {
                    let _ = self.api.cmd(self.handle, &["vf", "add", "@hflip:lavfi=[hflip]"]);
                    self.hflip_vf_active = true;
                } else if self.hflip_vf_active {
                    let _ = self.api.cmd(self.handle, &["vf", "remove", "@hflip"]);
                    self.hflip_vf_active = false;
                }
            } else if self.hflip_vf_active {
                let _ = self.api.cmd(self.handle, &["vf", "remove", "@hflip"]);
                self.hflip_vf_active = false;
            }
        }
        flip
    }

    pub fn toggle_flip_h(&mut self) -> bool {
        self.set_flip_h(!self.state.flip_h)
    }

    pub fn set_audio_delay(&mut self, sec: f64) -> f64 {
        let c = (sec.clamp(-10.0, 10.0) * 1000.0).round() / 1000.0;
        self.state.audio_delay = c;
        unsafe {
            self.api.set_prop_f64(self.handle, "audio-delay", c);
        }
        c
    }

    pub fn adjust_audio_delay(&mut self, delta_sec: f64) -> f64 {
        self.set_audio_delay(self.state.audio_delay + delta_sec)
    }

    pub fn set_sub_delay(&mut self, sec: f64) -> f64 {
        let c = (sec.clamp(-60.0, 60.0) * 1000.0).round() / 1000.0;
        self.state.sub_delay = c;
        unsafe {
            self.api.set_prop_f64(self.handle, "sub-delay", c);
        }
        c
    }

    pub fn adjust_sub_delay(&mut self, delta_sec: f64) -> f64 {
        self.set_sub_delay(self.state.sub_delay + delta_sec)
    }

    pub fn reset_audio_fallbacks(&mut self) {
        self.dop_fallback_for_file = false;
        self.upsample_fallback_for_file = false;
    }

    pub fn active_audio_mode(&self) -> ActiveAudioMode {
        self.applied_plan
            .as_ref()
            .map(|p| p.active_mode)
            .unwrap_or(ActiveAudioMode::Normal)
    }

    pub fn is_volume_locked_100(&self) -> bool {
        self.applied_plan
            .as_ref()
            .map(|p| p.lock_volume_100)
            .unwrap_or(false)
    }

    pub fn is_speed_locked_1x(&self) -> bool {
        self.applied_plan
            .as_ref()
            .map(|p| p.lock_speed_1x)
            .unwrap_or(false)
    }

    /// Synchronizes all mpv audio options and filters from `AppConfig` and current track state.
    /// Guarantees single-source-of-truth precedence (DoP > Bit-Perfect > Upsampling / Normal).
    pub fn sync_audio_pipeline(
        &mut self,
        cfg: &AppConfig,
        reload_policy: AoReloadPolicy,
    ) -> AudioSyncOutcome {
        let plan = compute_effective_audio_plan(
            cfg,
            self.current_is_dsd,
            self.dop_fallback_for_file,
            self.upsample_fallback_for_file,
            self.src_audio_samplerate,
        );
        let prev = self.applied_plan.clone();
        let eq_graph = if plan.allow_dsp_filters {
            cfg.active_eq_lavfi_graph()
        } else {
            None
        };
        let norm_mode = if plan.allow_dsp_filters {
            cfg.effective_loudness_norm_mode()
        } else {
            LoudnessNormMode::Off
        };
        let limiter_limit = if plan.allow_dsp_filters && cfg.audio_limiter_enabled {
            Some(cfg.limiter_linear_limit())
        } else {
            None
        };
        // When Peak Limiter is OFF, apply Track-LUFS via mpv's native `volume-gain` dB property:
        // zero lavfi graph rebuild, zero audio flush/click on late arrival, and 100% seamless gapless transitions.
        // When Peak Limiter is ON, keep Track-LUFS in `@norm` BEFORE `@lim` so boosted peaks hit the limiter
        // and update its gain in-place via `af-command` when only the gain value changes.
        let (af_lufs_gain, target_volume_gain_db) = if norm_mode == LoudnessNormMode::TrackLufs {
            let g = self
                .track_lufs_gain_db
                .filter(|v| v.is_finite())
                .map(|v| v.clamp(-18.0, 12.0));
            if limiter_limit.is_some() {
                (Some(g.unwrap_or(0.0)), 0.0)
            } else {
                (None, g.unwrap_or(0.0))
            }
        } else {
            (None, 0.0)
        };
        let af_spec = compose_initial_af(
            norm_mode,
            af_lufs_gain,
            limiter_limit,
            eq_graph.as_deref(),
            plan.af_format,
        );
        let af_shell = compose_af_shell(
            norm_mode,
            limiter_limit,
            eq_graph.as_deref(),
            plan.af_format,
        );

        let need_ao_reload = match prev.as_ref() {
            Some(p) => {
                p.audio_exclusive != plan.audio_exclusive
                    || p.wasapi_buffer != plan.wasapi_buffer
                    || p.audio_spdif != plan.audio_spdif
                    || p.audio_samplerate != plan.audio_samplerate
                    || p.af_format != plan.af_format
                    || p.swresample_o != plan.swresample_o
                    || p.audio_normalize_downmix != plan.audio_normalize_downmix
            }
            None => true,
        };
        let need_audio_reload = match prev.as_ref() {
            Some(p) => p.audio_spdif != plan.audio_spdif,
            None => false,
        };

        // Write ONLY properties that actually changed compared to `prev` so `FileLoaded` /
        // `AudioReconfig` syncs are true zero-op when pre-load already configured the exact pipeline.
        unsafe {
            if prev.as_ref().map(|p| p.audio_exclusive != plan.audio_exclusive).unwrap_or(true) {
                self.api.set_prop_str(
                    self.handle,
                    "audio-exclusive",
                    if plan.audio_exclusive { "yes" } else { "no" },
                );
            }
            if prev.as_ref().map(|p| p.wasapi_buffer != plan.wasapi_buffer).unwrap_or(true) {
                self.api
                    .set_prop_str(self.handle, "wasapi-exclusive-buffer", plan.wasapi_buffer);
            }
            if prev.as_ref().map(|p| p.audio_spdif != plan.audio_spdif).unwrap_or(true) {
                self.api
                    .set_prop_str(self.handle, "audio-spdif", plan.audio_spdif);
            }
            if prev.as_ref().map(|p| p.audio_samplerate != plan.audio_samplerate).unwrap_or(true) {
                self.api
                    .set_prop_i64(self.handle, "audio-samplerate", plan.audio_samplerate);
            }
            if prev
                .as_ref()
                .map(|p| p.audio_normalize_downmix != plan.audio_normalize_downmix)
                .unwrap_or(true)
            {
                self.api.set_prop_str(
                    self.handle,
                    "audio-normalize-downmix",
                    if plan.audio_normalize_downmix { "yes" } else { "no" },
                );
            }
            if prev.as_ref().map(|p| p.swresample_o != plan.swresample_o).unwrap_or(true) {
                self.api
                    .set_prop_str(self.handle, "audio-swresample-o", plan.swresample_o);
            }
            if prev.as_ref().map(|p| p.resample_cutoff != plan.resample_cutoff).unwrap_or(true) {
                self.api
                    .set_prop_str(self.handle, "audio-resample-cutoff", plan.resample_cutoff);
            }
            if prev.as_ref().map(|p| p.replaygain != plan.replaygain).unwrap_or(true) {
                self.api
                    .set_prop_str(self.handle, "replaygain", plan.replaygain);
                self.api.set_prop_str(self.handle, "replaygain-clip", "no");
            }
            if self.applied_gapless != Some(cfg.gapless_audio) {
                self.api.set_prop_str(
                    self.handle,
                    "gapless-audio",
                    if cfg.gapless_audio { "yes" } else { "no" },
                );
                self.applied_gapless = Some(cfg.gapless_audio);
            }

            if (target_volume_gain_db - self.applied_volume_gain_db).abs() >= 0.01 {
                self.api
                    .set_prop_f64(self.handle, "volume-gain", target_volume_gain_db);
                self.applied_volume_gain_db = target_volume_gain_db;
            }

            if matches!(reload_policy, AoReloadPolicy::PreLoad) {
                if af_spec != self.applied_af_option_spec
                    || self.applied_af_spec != self.applied_af_option_spec
                {
                    self.api.set_prop_str(self.handle, "af", &af_spec);
                    self.applied_af_option_spec = af_spec.clone();
                }
                self.applied_af_spec = af_spec;
                self.applied_af_shell = af_shell;
            } else if af_spec != self.applied_af_spec {
                let mut updated_in_place = false;
                if af_shell == self.applied_af_shell
                    && self.file_loaded_ready
                    && self.state.loaded
                    && !self.state.is_still_image
                {
                    if let Some(gain) = af_lufs_gain {
                        let arg = format!("{:.2}dB", gain.clamp(-18.0, 12.0));
                        if self.api.cmd(
                            self.handle,
                            &["af-command", "norm", "volume", &arg, "volume@spnorm"],
                        ) >= 0
                        {
                            updated_in_place = true;
                        }
                    }
                }
                if !updated_in_place {
                    self.api.set_prop_str(self.handle, "af", &af_spec);
                    self.applied_af_option_spec = af_spec.clone();
                }
                self.applied_af_spec = af_spec;
                self.applied_af_shell = af_shell;
            }
        }

        if plan.lock_speed_1x && (self.state.speed - 1.0).abs() > 0.001 {
            self.set_speed(1.0);
        }

        let mut reloaded_ao = false;
        let allow_ao_reload = !matches!(reload_policy, AoReloadPolicy::PreLoad | AoReloadPolicy::NoReload);
        if allow_ao_reload && self.state.loaded && !self.state.is_still_image {
            if need_audio_reload {
                unsafe {
                    self.api.cmd(self.handle, &["audio-reload"]);
                }
                reloaded_ao = true;
            } else if need_ao_reload {
                unsafe {
                    self.api.cmd(self.handle, &["ao-reload"]);
                }
                reloaded_ao = true;
            }
            // Only rewind on initial track format discovery (`FileLoaded` / `AudioReconfig`),
            // never on live user setting changes, and always relative to `effective_start`
            // so leading-silence skip is never pulled back to 0.0s.
            if let AoReloadPolicy::ReloadInitialStart { effective_start } = reload_policy {
                let start = if effective_start.is_finite() && effective_start > 0.0 {
                    effective_start
                } else {
                    0.0
                };
                if reloaded_ao {
                    if self.initial_ao_reload_rewind_armed
                        && should_rewind_after_initial_ao_reload(self.state.time_pos, start)
                    {
                        self.seek_absolute(start);
                    }
                    self.initial_ao_reload_rewind_armed = false;
                } else if self.state.time_pos >= start + 0.35 {
                    self.initial_ao_reload_rewind_armed = false;
                }
            }
        }

        self.applied_plan = Some(plan.clone());
        AudioSyncOutcome {
            active_mode: plan.active_mode,
            lock_volume_100: plan.lock_volume_100,
            lock_speed_1x: plan.lock_speed_1x,
            reloaded_ao,
        }
    }

    pub fn query_audio_signal_path(&self, cfg: &AppConfig) -> AudioSignalPathSnapshot {
        let lang = cfg.ui_language;
        let en = lang == UiLanguage::English;
        let plan = self.applied_plan.clone().unwrap_or_else(|| {
            compute_effective_audio_plan(
                cfg,
                self.current_is_dsd,
                self.dop_fallback_for_file,
                self.upsample_fallback_for_file,
                self.src_audio_samplerate,
            )
        });

        if !self.state.loaded || self.state.is_still_image {
            let (badge, badge_text) = match cfg.bit_perfect_mode {
                BitPerfectMode::Strict => (
                    SignalPathBadge::BitPerfectStrict,
                    if en { "Bit-Perfect (Strict 100%)" } else { "ビットパーフェクト (厳密 100%)" },
                ),
                BitPerfectMode::DspBypass => (
                    SignalPathBadge::BitPerfectBypass,
                    if en { "Bit-Perfect (DSP Bypass)" } else { "ビットパーフェクト (DSP バイパス)" },
                ),
                BitPerfectMode::Off => match cfg.audio_upsample_mode {
                    AudioUpsampleMode::Off => {
                        if cfg.dsd_output_mode == DsdOutputMode::Dop {
                            (
                                SignalPathBadge::DsdDop,
                                if en { "Ready · DSD DoP Enabled" } else { "待機中 · DSD DoP 有効" },
                            )
                        } else {
                            (
                                SignalPathBadge::Idle,
                                if en { "Ready · Native / Standard" } else { "待機中 · 標準出力" },
                            )
                        }
                    }
                    AudioUpsampleMode::IntegerMultiple => (
                        SignalPathBadge::Upsampled,
                        if en { "Ready · Integer SoX Upsampling" } else { "待機中 · 整数倍 SoX アップスケーリング" },
                    ),
                    _ => (
                        SignalPathBadge::Upsampled,
                        if en { "Ready · Fixed SoX Upsampling" } else { "待機中 · 固定レート SoX アップスケーリング" },
                    ),
                },
            };
            let detail_line = if cfg.bit_perfect_mode.is_active() {
                if en {
                    format!(
                        "WASAPI Exclusive ({}) · Native Rate · DSP Bypassed",
                        cfg.wasapi_buffer_mode.label(lang)
                    )
                } else {
                    format!(
                        "WASAPI 排他 ({}) · ネイティブ周波数 · DSP 全バイパス",
                        cfg.wasapi_buffer_mode.label(lang)
                    )
                }
            } else {
                let mode_s = if cfg.audio_exclusive {
                    if en { "WASAPI Exclusive" } else { "WASAPI 排他" }
                } else if en {
                    "WASAPI Shared"
                } else {
                    "WASAPI 共有"
                };
                let up_s = match cfg.audio_upsample_mode {
                    AudioUpsampleMode::Off => if en { "Native Rate" } else { "ネイティブ周波数" }.to_string(),
                    AudioUpsampleMode::IntegerMultiple => {
                        if en {
                            format!("Integer up to {}", cfg.audio_upsample_max_rate.label())
                        } else {
                            format!("整数倍 (上限 {})", cfg.audio_upsample_max_rate.label())
                        }
                    }
                    other => other.label(lang).to_string(),
                };
                format!("{} · {} · {}", mode_s, up_s, cfg.sox_filter_mode.label(lang))
            };
            let sub_line = if cfg.dsd_output_mode == DsdOutputMode::Dop {
                if en {
                    "DSD files: DoP passthrough (WASAPI Exclusive)"
                } else {
                    "DSD ファイル再生時は DoP パススルー (WASAPI 排他) を自動優先"
                }
            } else if en {
                "Play an audio or video file to inspect live hardware output"
            } else {
                "音声・動画を再生すると実際の入出力シグナルパスを表示します"
            };
            return AudioSignalPathSnapshot {
                badge,
                badge_text: badge_text.into(),
                detail_line,
                sub_line: sub_line.into(),
                dsp_bypassed: !plan.allow_dsp_filters,
                volume_locked_100: plan.lock_volume_100,
            };
        }

        let d = self.query_media_details();
        let in_sr = d.audio_samplerate.or(self.src_audio_samplerate);
        let out_sr = d.out_audio_samplerate;
        let in_fmt = describe_audio_sample_fmt(&d.audio_format, lang);
        let out_fmt = describe_audio_sample_fmt(&d.out_audio_format, lang);
        let ao_label = if d.current_ao.eq_ignore_ascii_case("wasapi") {
            if d.audio_exclusive_active {
                if en { "WASAPI Exclusive" } else { "WASAPI 排他" }
            } else if en {
                "WASAPI Shared"
            } else {
                "WASAPI 共有"
            }
        } else if !d.current_ao.is_empty() {
            d.current_ao.as_str()
        } else if plan.audio_exclusive {
            if en { "WASAPI Exclusive" } else { "WASAPI 排他" }
        } else if en {
            "WASAPI Shared"
        } else {
            "WASAPI 共有"
        };

        let is_wasapi = d.current_ao.eq_ignore_ascii_case("wasapi");
        let is_out_dop = is_wasapi
            && (d.out_audio_format.to_ascii_lowercase().contains("spdif")
                || d.out_audio_format.to_ascii_lowercase().contains("dop"));
        let rates_match = match (in_sr, out_sr) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
        let no_af = d.active_af.trim().is_empty();
        let vol_100 = (self.state.volume - 100.0).abs() < 0.05 && !self.state.muted;
        let spd_1x = (self.state.speed - 1.0).abs() < 0.005;

        let (badge, badge_text) = if self.dop_fallback_for_file || self.upsample_fallback_for_file {
            (
                SignalPathBadge::Fallback,
                if self.dop_fallback_for_file {
                    if en { "PCM Fallback (DoP Unsupported)" } else { "PCM フォールバック (DoP 非対応)" }
                } else if en {
                    "Native Fallback (Rate Unsupported)"
                } else {
                    "ネイティブ復帰 (レート非対応)"
                },
            )
        } else if is_out_dop {
            (
                SignalPathBadge::DsdDop,
                if en { "DSD DoP Passthrough ✓" } else { "DSD DoP パススルー ✓" },
            )
        } else if plan.active_mode == ActiveAudioMode::BitPerfectStrict
            && is_wasapi
            && d.audio_exclusive_active
            && rates_match
            && no_af
            && vol_100
            && spd_1x
        {
            (
                SignalPathBadge::BitPerfectStrict,
                if en { "Bit-Perfect (Strict) ✓" } else { "ビットパーフェクト (厳密) ✓" },
            )
        } else if plan.active_mode == ActiveAudioMode::BitPerfectDspBypass
            && is_wasapi
            && d.audio_exclusive_active
            && rates_match
            && no_af
        {
            (
                SignalPathBadge::BitPerfectBypass,
                if en { "Bit-Perfect (DSP Bypass) ✓" } else { "ビットパーフェクト (DSP バイパス) ✓" },
            )
        } else if let (Some(i), Some(o)) = (in_sr, out_sr) {
            if o > i {
                (
                    SignalPathBadge::Upsampled,
                    if en { "SoX Upsampling Active" } else { "SoX アップスケーリング動作中" },
                )
            } else {
                (
                    SignalPathBadge::Standard,
                    if d.audio_exclusive_active {
                        if en { "WASAPI Exclusive" } else { "WASAPI 排他出力" }
                    } else if en {
                        "Standard Output"
                    } else {
                        "通常出力"
                    },
                )
            }
        } else {
            (
                SignalPathBadge::Standard,
                if en { "Active Output" } else { "出力中" },
            )
        };

        let fmt_khz = |hz: i64| -> String {
            let k = hz as f64 / 1000.0;
            if (k - k.round()).abs() < 0.05 {
                format!("{:.0} kHz", k)
            } else {
                format!("{:.1} kHz", k)
            }
        };
        let in_part = match (in_sr, in_fmt.is_empty()) {
            (Some(s), false) => format!("{} / {}", fmt_khz(s), in_fmt),
            (Some(s), true) => fmt_khz(s),
            (None, false) => in_fmt,
            (None, true) => "-".into(),
        };
        let out_part = match (out_sr, out_fmt.is_empty()) {
            (Some(s), false) => format!("{} / {}", fmt_khz(s), out_fmt),
            (Some(s), true) => fmt_khz(s),
            (None, false) => out_fmt,
            (None, true) => "-".into(),
        };
        let detail_line = format!("{}  →  {}", in_part, out_part);

        let mut tags: Vec<String> = vec![ao_label.to_string()];
        if let (Some(i), Some(o)) = (in_sr, out_sr) {
            if o > i && i > 0 {
                if o % i == 0 {
                    tags.push(format!("{}× {}", o / i, cfg.sox_filter_mode.label(lang)));
                } else {
                    tags.push(cfg.sox_filter_mode.label(lang).to_string());
                }
            }
        }
        if !plan.allow_dsp_filters {
            tags.push(if en { "DSP Bypassed" } else { "DSP バイパス" }.into());
        } else {
            match cfg.effective_loudness_norm_mode() {
                LoudnessNormMode::TrackLufs => {
                    if let Some(g) = self.track_lufs_gain_db {
                        tags.push(format!("LUFS {:+.1} dB", g));
                    } else {
                        tags.push(format!("LUFS {} dB", cfg.loudness_target_lufs));
                    }
                }
                LoudnessNormMode::Dynamic => {
                    tags.push(if en { "Dynamic Norm" } else { "動的正規化" }.into());
                }
                LoudnessNormMode::Off => {
                    if plan.replaygain != "no" {
                        match cfg.replaygain {
                            ReplayGainMode::Track => {
                                tags.push(if en { "ReplayGain (Track)" } else { "ReplayGain (トラック)" }.into());
                            }
                            ReplayGainMode::Album => {
                                tags.push(if en { "ReplayGain (Album)" } else { "ReplayGain (アルバム)" }.into());
                            }
                            ReplayGainMode::Off => {}
                        }
                    }
                }
            }
            if cfg.audio_limiter_enabled {
                tags.push(format!("Limiter {:.1} dB", cfg.audio_limiter_ceiling_db));
            }
        }
        if plan.lock_volume_100 {
            tags.push(if en { "Vol 100% Locked" } else { "音量 100% 固定" }.into());
        }
        AudioSignalPathSnapshot {
            badge,
            badge_text: badge_text.into(),
            detail_line,
            sub_line: tags.join(" · "),
            dsp_bypassed: !plan.allow_dsp_filters,
            volume_locked_100: plan.lock_volume_100,
        }
    }

    pub fn set_audio_device(&mut self, dev_name: &str) {
        let name = if dev_name.trim().is_empty() {
            "auto"
        } else {
            dev_name.trim()
        };
        // Re-arm 150ms wakeup pad when switching physical audio devices
        self.set_audio_wait_open(Self::AUDIO_WAIT_OPEN_COLD);
        unsafe {
            self.api.set_prop_str(self.handle, "audio-device", name);
        }
    }

    pub fn query_audio_devices(&self) -> Vec<AudioDeviceInfo> {
        let mut out = Vec::new();
        let raw = unsafe { self.api.get_prop_str(self.handle, "audio-device-list") };
        if let Some(json) = raw {
            if let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(&json) {
                for item in arr {
                    let Some(name) = item.get("name").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    // Skip legacy OpenAL fallback entry when native WASAPI devices are present
                    if name.eq_ignore_ascii_case("openal") {
                        continue;
                    }
                    let desc = item
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or(name)
                        .to_string();
                    out.push(AudioDeviceInfo {
                        name: name.to_string(),
                        description: desc,
                    });
                }
            }
        }
        if !out.iter().any(|d| d.name == "auto") {
            out.insert(
                0,
                AudioDeviceInfo {
                    name: "auto".into(),
                    description: "Autoselect device".into(),
                },
            );
        }
        out
    }

    pub fn set_video_color(&self, param: VideoColorParam, val: i32) {
        let clamped = val.clamp(-100, 100);
        unsafe {
            self.api.set_prop_i64(self.handle, param.mpv_prop(), clamped as i64);
        }
    }

    pub fn apply_video_color_all(&self, cfg: &AppConfig) {
        self.set_video_color(VideoColorParam::Brightness, cfg.video_brightness);
        self.set_video_color(VideoColorParam::Contrast, cfg.video_contrast);
        self.set_video_color(VideoColorParam::Saturation, cfg.video_saturation);
        self.set_video_color(VideoColorParam::Gamma, cfg.video_gamma);
    }

    pub fn adjust_speed(&mut self, delta: f64) -> f64 {
        let next = (self.state.speed + delta).clamp(0.25, 4.0);
        self.set_speed(next);
        self.state.speed
    }

    pub fn frame_step(&self) {
        if self.state.loaded && !self.state.is_still_image {
            unsafe {
                self.api.cmd_async(self.handle, &["frame-step"]);
            }
        }
    }

    pub fn frame_back_step(&self) {
        if self.state.loaded && !self.state.is_still_image {
            unsafe {
                self.api.cmd_async(self.handle, &["frame-back-step"]);
            }
        }
    }

    pub fn take_screenshot(&self, dir: &Path, fmt: ScreenshotFormat, lang: UiLanguage) -> Result<String, String> {
        let en = lang == UiLanguage::English;
        if !self.state.loaded || self.state.media_kind == MediaKind::Audio {
            return Err(if en { "No video available" } else { "映像がありません" }.into());
        }
        let _ = std::fs::create_dir_all(dir);
        unsafe {
            self.api
                .set_prop_str(self.handle, "screenshot-format", fmt.mpv_name());
            self.api
                .set_prop_str(self.handle, "screenshot-directory", &dir.to_string_lossy());
            let rc = self.api.cmd_async(self.handle, &["screenshot", "video"]);
            if rc >= 0 {
                Ok(dir.to_string_lossy().into_owned())
            } else {
                Err(if en { "Failed to save screenshot" } else { "スクリーンショットの保存に失敗しました" }.into())
            }
        }
    }

    pub fn cycle_subtitle(&self, lang: UiLanguage) -> String {
        unsafe {
            self.api.cmd(self.handle, &["cycle", "sub"]);
        }
        self.current_track_description("sub", lang)
    }

    pub fn cycle_audio(&self, lang: UiLanguage) -> String {
        unsafe {
            self.api.cmd(self.handle, &["cycle", "audio"]);
        }
        self.current_track_description("audio", lang)
    }

    pub fn select_subtitle(&self, id: Option<i64>) {
        unsafe {
            match id {
                Some(tid) => {
                    self.api.set_prop_str(self.handle, "sid", &tid.to_string());
                }
                None => {
                    self.api.set_prop_str(self.handle, "sid", "no");
                }
            }
        }
    }

    pub fn select_audio(&self, id: i64) {
        unsafe {
            self.api.set_prop_str(self.handle, "aid", &id.to_string());
        }
    }

    pub fn current_track_description(&self, kind: &str, lang: UiLanguage) -> String {
        let en = lang == UiLanguage::English;
        let prop = if kind == "sub" { "sid" } else { "aid" };
        let val = unsafe { self.api.get_prop_str(self.handle, prop) }.unwrap_or_default();
        if val == "no" || val.is_empty() {
            return if kind == "sub" {
                if en { "Subtitles: Off" } else { "字幕: オフ" }.into()
            } else {
                if en { "Audio: None" } else { "音声: なし" }.into()
            };
        }
        let prefix = if kind == "sub" {
            if en { "Subtitle" } else { "字幕" }
        } else {
            if en { "Audio" } else { "音声" }
        };
        if let Ok(id) = val.parse::<i64>() {
            if let Some(t) = self.state.tracks.iter().find(|t| t.kind == kind && t.id == id) {
                return format!("{}: {}", prefix, t.display_label(lang));
            }
        }
        format!("{}: {}", prefix, val)
    }

    pub fn set_zoom(&mut self, zoom: f64) {
        let z = zoom.clamp(-2.0, 4.0);
        self.state.zoom = z;
        unsafe {
            self.api.set_prop_f64(self.handle, "video-zoom", z);
        }
        if z <= 0.001 {
            self.set_pan(0.0, 0.0);
        }
        self.schedule_vsr_sync();
    }

    pub fn adjust_zoom(&mut self, delta: f64) -> i32 {
        self.set_zoom(self.state.zoom + delta);
        self.state.zoom_percent()
    }

    pub fn set_pan(&mut self, x: f64, y: f64) {
        let cx = x.clamp(-2.0, 2.0);
        let cy = y.clamp(-2.0, 2.0);
        self.state.pan_x = cx;
        self.state.pan_y = cy;
        unsafe {
            self.api.set_prop_f64(self.handle, "video-pan-x", cx);
            self.api.set_prop_f64(self.handle, "video-pan-y", cy);
        }
    }

    pub fn add_pan(&mut self, dx: f64, dy: f64) {
        // Scale pan delta by zoom factor so panning feels 1:1 with cursor movement
        let factor = 1.0 / 2.0_f64.powf(self.state.zoom).max(1.0);
        self.set_pan(self.state.pan_x + dx * factor, self.state.pan_y + dy * factor);
    }

    /// Directly applies smooth spring-interpolated zoom and pan in one call without forcing pan reset mid-flight.
    pub fn set_zoom_pan_direct(&mut self, zoom: f64, pan_x: f64, pan_y: f64, schedule_vsr: bool) {
        let z = zoom.clamp(-2.0, 4.0);
        let px = pan_x.clamp(-2.0, 2.0);
        let py = pan_y.clamp(-2.0, 2.0);
        self.state.zoom = z;
        self.state.pan_x = px;
        self.state.pan_y = py;
        if !self.state.is_still_image {
            unsafe {
                self.api.set_prop_f64(self.handle, "video-zoom", z);
                self.api.set_prop_f64(self.handle, "video-pan-x", px);
                self.api.set_prop_f64(self.handle, "video-pan-y", py);
            }
            if schedule_vsr {
                self.schedule_vsr_sync();
            }
        }
    }

    pub fn reset_zoom_pan(&mut self) {
        self.state.zoom = 0.0;
        self.state.pan_x = 0.0;
        self.state.pan_y = 0.0;
        unsafe {
            self.api.set_prop_f64(self.handle, "video-zoom", 0.0);
            self.api.set_prop_f64(self.handle, "video-pan-x", 0.0);
            self.api.set_prop_f64(self.handle, "video-pan-y", 0.0);
        }
        self.schedule_vsr_sync();
    }

    pub fn set_viewport_size(&mut self, w: i32, h: i32) {
        if self.viewport_w == w && self.viewport_h == h {
            return;
        }
        self.viewport_w = w;
        self.viewport_h = h;
        self.schedule_vsr_sync();
    }

    pub fn schedule_vsr_sync(&mut self) {
        self.vsr_pending_sync_at = Some(Instant::now() + std::time::Duration::from_millis(160));
    }

    pub fn poll_debounced_vsr(&mut self) {
        if let Some(at) = self.vsr_pending_sync_at {
            if Instant::now() >= at {
                self.vsr_pending_sync_at = None;
                self.sync_vsr();
            }
        }
    }

    /// Automatically engages NVIDIA RTX Video Super Resolution (`d3d11vpp`) when upscaling
    /// hardware-decoded SDR video on an NVIDIA GPU, using effective rotated dimensions,
    /// true aspect-preserving display scale, and hysteresis to prevent filter churn.
    pub fn sync_vsr(&mut self) {
        let (eff_w, eff_h) = self.state.effective_video_size();
        let eligible = self.vsr_enabled
            && self.has_nvidia_gpu
            && !self.vsr_failed_for_file
            && self.vsr_consecutive_failures < 3
            && self.state.loaded
            && self.state.media_kind == MediaKind::Video
            && !self.state.is_still_image
            && !self.state.is_hdr_or_high_bitdepth()
            && self.state.hwdec_current == "d3d11va"
            && eff_w > 0
            && eff_h > 0
            && eff_w.max(eff_h) <= 2560
            && eff_w.min(eff_h) <= 1440
            && self.viewport_w > 0
            && self.viewport_h > 0;

        let should_enable = if eligible {
            let fit_scale = (self.viewport_w as f64 / eff_w as f64)
                .min(self.viewport_h as f64 / eff_h as f64);
            let display_scale = fit_scale * 2.0_f64.powf(self.state.zoom);
            if self.vsr_active {
                display_scale >= 1.02
            } else {
                display_scale > 1.06
            }
        } else {
            false
        };

        if should_enable && !self.vsr_active {
            let rc = unsafe {
                self.api
                    .cmd_str(self.handle, "vf add @vsr:d3d11vpp=scaling-mode=nvidia:scale=2")
            };
            if rc >= 0 {
                self.vsr_active = true;
                self.vsr_consecutive_failures = 0;
            } else {
                self.vsr_failed_for_file = true;
                self.vsr_consecutive_failures += 1;
            }
        } else if !should_enable && self.vsr_active {
            self.clear_vsr();
        }
    }

    fn clear_vsr(&mut self) {
        if self.vsr_active {
            unsafe {
                self.api.cmd_str(self.handle, "vf remove @vsr");
            }
            self.vsr_active = false;
        }
    }

    pub fn refresh_tracks(&mut self) {
        let Ok(cn) = CString::new("track-list") else { return };
        let mut node = MpvNode {
            u: MpvNodeUnion { int64: 0 },
            format: MPV_FORMAT_NONE,
        };
        let rc = unsafe {
            (self.api.get_property)(
                self.handle,
                cn.as_ptr(),
                MPV_FORMAT_NODE,
                &mut node as *mut MpvNode as *mut c_void,
            )
        };
        if rc < 0 {
            return;
        }

        let mut tracks = Vec::new();
        if node.format == MPV_FORMAT_NODE_ARRAY {
            let list = unsafe { node.u.list };
            if !list.is_null() {
                let count = unsafe { (*list).num.max(0) as usize };
                let values = unsafe { (*list).values };
                if !values.is_null() {
                    for i in 0..count {
                        let item = unsafe { *values.add(i) };
                        if item.format == MPV_FORMAT_NODE_MAP {
                            if let Some(t) = parse_track_map(unsafe { item.u.list }) {
                                tracks.push(t);
                            }
                        }
                    }
                }
            }
        }
        unsafe {
            (self.api.free_node_contents)(&mut node);
        }
        self.state.tracks = tracks;
    }

    pub fn drain_events(&mut self) -> Vec<PlayerNotification> {
        let mut out = Vec::new();
        let mut need_vsr_sync = false;

        loop {
            let ev_ptr = unsafe { (self.api.wait_event)(self.handle, 0.0) };
            if ev_ptr.is_null() {
                break;
            }
            let ev = unsafe { &*ev_ptr };
            if ev.event_id == MPV_EVENT_NONE {
                break;
            }

            match ev.event_id {
                MPV_EVENT_LOG_MESSAGE => {
                    if !ev.data.is_null() {
                        let log = unsafe { &*(ev.data as *const MpvEventLogMessage) };
                        let prefix = if log.prefix.is_null() {
                            ""
                        } else {
                            unsafe { CStr::from_ptr(log.prefix).to_str().unwrap_or("") }
                        };
                        let text = if log.text.is_null() {
                            ""
                        } else {
                            unsafe { CStr::from_ptr(log.text).to_str().unwrap_or("") }
                        };
                        // Scoped strictly to d3d11vpp errors; falls back per-file first
                        if self.vsr_active
                            && log.log_level <= 30
                            && (prefix.contains("d3d11vpp")
                                || (text.contains("d3d11vpp")
                                    && (text.contains("fail")
                                        || text.contains("error")
                                        || text.contains("unsupported"))))
                        {
                            self.clear_vsr();
                            self.vsr_failed_for_file = true;
                            self.vsr_consecutive_failures += 1;
                        }

                        // Detect DoP passthrough rejection or upsampling rate rejection and safely fall back
                        if log.log_level <= 30 {
                            let low_pre = prefix.to_ascii_lowercase();
                            let low_txt = text.to_ascii_lowercase();
                            let active_mode = self.active_audio_mode();
                            let is_cplayer_ao_fail = low_pre == "cplayer"
                                && low_txt.contains("could not open/initialize audio");
                            let is_ao_prefix = low_pre.contains("wasapi")
                                || low_pre.starts_with("ao")
                                || low_pre.contains("spdif");
                            let is_dop_specific = low_txt.contains("unsuitable for dop")
                                || low_txt.contains("spdif initialization failed")
                                || is_cplayer_ao_fail;
                            let is_severe_ao_err = is_ao_prefix
                                && log.log_level <= 20
                                && (low_txt.contains("fail")
                                    || low_txt.contains("error")
                                    || low_txt.contains("unsupported")
                                    || low_txt.contains("format not supported"));
                            if active_mode == ActiveAudioMode::DsdDop
                                && !self.dop_fallback_for_file
                                && (is_dop_specific || is_severe_ao_err)
                            {
                                self.dop_fallback_for_file = true;
                                out.push(PlayerNotification::DopFallback);
                            } else if active_mode == ActiveAudioMode::Upsampling
                                && !self.upsample_fallback_for_file
                                && (is_cplayer_ao_fail
                                    || ((is_ao_prefix || low_pre.contains("swresample"))
                                        && log.log_level <= 20
                                        && (low_txt.contains("fail")
                                            || low_txt.contains("error")
                                            || low_txt.contains("unsupported")
                                            || low_txt.contains("format not supported"))))
                            {
                                self.upsample_fallback_for_file = true;
                                out.push(PlayerNotification::UpsampleFallback);
                            }
                        }
                    }
                }
                MPV_EVENT_FILE_LOADED => {
                    self.file_loaded_ready = true;
                    self.refresh_tracks();
                    let loaded_dur = unsafe { self.api.get_prop_f64(self.handle, "duration") }
                        .filter(|d| d.is_finite() && *d > 0.0);
                    if let Some(dur) = loaded_dur {
                        self.state.duration = dur;
                    }
                    unsafe {
                        if let Some(sr) = self.api.get_prop_i64(self.handle, "audio-params/samplerate").filter(|&v| v > 0) {
                            self.src_audio_samplerate = Some(sr);
                        }
                        if let Some(cn) = self.api.get_prop_str(self.handle, "audio-codec-name") {
                            if is_dsd_codec_name(&cn) {
                                self.current_is_dsd = true;
                            }
                        }
                    }
                    let has_real_video = self
                        .state
                        .tracks
                        .iter()
                        .any(|t| t.kind == "video" && !t.albumart);
                    let has_audio = self.state.tracks.iter().any(|t| t.kind == "audio");
                    if !has_real_video && has_audio {
                        self.state.media_kind = MediaKind::Audio;
                        self.state.is_still_image = false;
                        self.state.is_animated_image = false;
                    } else if self.state.media_kind == MediaKind::Image {
                        let dur = loaded_dur.unwrap_or(0.0);
                        let frames = unsafe { self.api.get_prop_i64(self.handle, "estimated-frame-count") };
                        let is_anim = match frames {
                            Some(f) => f > 1 && dur > 0.05,
                            None => dur > 0.1,
                        };
                        self.state.is_animated_image = is_anim;
                        self.state.is_still_image = !is_anim;
                    }
                    unsafe {
                        if let Some(w) = self.api.get_prop_i64(self.handle, "video-params/dw") {
                            self.state.video_w = w as i32;
                        }
                        if let Some(h) = self.api.get_prop_i64(self.handle, "video-params/dh") {
                            self.state.video_h = h as i32;
                        }
                        if let Some(rot) = self.api.get_prop_i64(self.handle, "video-params/rotate") {
                            self.state.rotate = rot as i32;
                        }
                        if let Some(g) = self.api.get_prop_str(self.handle, "video-params/gamma") {
                            self.state.video_gamma = g;
                        }
                        if let Some(pr) = self.api.get_prop_str(self.handle, "video-params/primaries") {
                            self.state.video_primaries = pr;
                        }
                        if let Some(pf) = self.api.get_prop_str(self.handle, "video-params/pixelformat") {
                            self.state.video_pixfmt = pf;
                        }
                        if let Some(hpf) = self.api.get_prop_str(self.handle, "video-params/hw-pixelformat") {
                            self.state.video_hw_pixfmt = hpf;
                        }
                        if let Some(hw) = self.api.get_prop_str(self.handle, "hwdec-current") {
                            self.state.hwdec_current = hw;
                        }
                    }
                    need_vsr_sync = true;
                    out.push(PlayerNotification::FileLoaded);
                }
                MPV_EVENT_VIDEO_RECONFIG => {
                    unsafe {
                        if let Some(w) = self.api.get_prop_i64(self.handle, "video-params/dw") {
                            self.state.video_w = w as i32;
                        }
                        if let Some(h) = self.api.get_prop_i64(self.handle, "video-params/dh") {
                            self.state.video_h = h as i32;
                        }
                        if let Some(rot) = self.api.get_prop_i64(self.handle, "video-params/rotate") {
                            self.state.rotate = rot as i32;
                        }
                        if let Some(g) = self.api.get_prop_str(self.handle, "video-params/gamma") {
                            self.state.video_gamma = g;
                        }
                        if let Some(pr) = self.api.get_prop_str(self.handle, "video-params/primaries") {
                            self.state.video_primaries = pr;
                        }
                        if let Some(pf) = self.api.get_prop_str(self.handle, "video-params/pixelformat") {
                            self.state.video_pixfmt = pf;
                        }
                        if let Some(hpf) = self.api.get_prop_str(self.handle, "video-params/hw-pixelformat") {
                            self.state.video_hw_pixfmt = hpf;
                        }
                        if let Some(hw) = self.api.get_prop_str(self.handle, "hwdec-current") {
                            self.state.hwdec_current = hw;
                        }
                    }
                    need_vsr_sync = true;
                    out.push(PlayerNotification::VideoReconfig);
                }
                MPV_EVENT_AUDIO_RECONFIG => {
                    unsafe {
                        if let Some(sr) = self
                            .api
                            .get_prop_i64(self.handle, "audio-params/samplerate")
                            .filter(|&v| v > 0)
                        {
                            self.src_audio_samplerate = Some(sr);
                        }
                        if let Some(cn) = self.api.get_prop_str(self.handle, "audio-codec-name") {
                            if is_dsd_codec_name(&cn) {
                                self.current_is_dsd = true;
                            }
                        }
                    }
                    out.push(PlayerNotification::AudioReconfig);
                }
                MPV_EVENT_END_FILE => {
                    self.file_loaded_ready = false;
                    if !ev.data.is_null() {
                        let ef = unsafe { &*(ev.data as *const MpvEventEndFile) };
                        if ef.reason == MPV_END_FILE_REASON_ERROR {
                            out.push(PlayerNotification::PlaybackFailed);
                        } else if ef.reason == MPV_END_FILE_REASON_EOF {
                            out.push(PlayerNotification::EndOfFile);
                        }
                    }
                }
                MPV_EVENT_PROPERTY_CHANGE => {
                    if !ev.data.is_null() {
                        let prop = unsafe { &*(ev.data as *const MpvEventProperty) };
                        match ev.reply_userdata {
                            OBS_TIME_POS if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                                self.state.time_pos = unsafe { *(prop.data as *const f64) }.max(0.0);
                                out.push(PlayerNotification::TimeChanged);
                            }
                            OBS_DURATION if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                                self.state.duration = unsafe { *(prop.data as *const f64) }.max(0.0);
                                out.push(PlayerNotification::StateChanged);
                            }
                            OBS_PAUSE if prop.format == MPV_FORMAT_FLAG && !prop.data.is_null() => {
                                self.state.paused = unsafe { *(prop.data as *const i32) } != 0;
                                if self.state.paused {
                                    self.set_audio_wait_open(Self::AUDIO_WAIT_OPEN_COLD);
                                }
                                out.push(PlayerNotification::PauseChanged);
                            }
                            OBS_VOLUME if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                                let guarded = self.micro_fade_active
                                    || self
                                        .micro_fade_guard_until
                                        .map(|until| Instant::now() < until)
                                        .unwrap_or(false);
                                if !guarded {
                                    self.micro_fade_guard_until = None;
                                    let raw = unsafe { *(prop.data as *const f64) };
                                    self.state.volume = self.volume_curve.from_mpv_volume(raw);
                                    out.push(PlayerNotification::StateChanged);
                                }
                            }
                            OBS_MUTE if prop.format == MPV_FORMAT_FLAG && !prop.data.is_null() => {
                                self.state.muted = unsafe { *(prop.data as *const i32) } != 0;
                                out.push(PlayerNotification::StateChanged);
                            }
                            OBS_SPEED if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                                self.state.speed = unsafe { *(prop.data as *const f64) };
                                out.push(PlayerNotification::StateChanged);
                            }
                            OBS_EOF_REACHED if prop.format == MPV_FORMAT_FLAG && !prop.data.is_null() => {
                                let was_eof = self.state.eof_reached;
                                self.state.eof_reached = unsafe { *(prop.data as *const i32) } != 0;
                                if self.state.eof_reached && !was_eof {
                                    out.push(PlayerNotification::EndOfFile);
                                } else {
                                    out.push(PlayerNotification::StateChanged);
                                }
                            }
                            OBS_HWDEC_CURRENT => {
                                if prop.format == MPV_FORMAT_STRING && !prop.data.is_null() {
                                    let p = unsafe { *(prop.data as *const *const i8) };
                                    if !p.is_null() {
                                        self.state.hwdec_current =
                                            unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() };
                                    }
                                } else {
                                    self.state.hwdec_current.clear();
                                }
                                need_vsr_sync = true;
                            }
                            OBS_VIDEO_W if prop.format == MPV_FORMAT_INT64 && !prop.data.is_null() => {
                                self.state.video_w = unsafe { *(prop.data as *const i64) } as i32;
                                need_vsr_sync = true;
                            }
                            OBS_VIDEO_H if prop.format == MPV_FORMAT_INT64 && !prop.data.is_null() => {
                                self.state.video_h = unsafe { *(prop.data as *const i64) } as i32;
                                need_vsr_sync = true;
                            }
                            OBS_ROTATE if prop.format == MPV_FORMAT_INT64 && !prop.data.is_null() => {
                                let r = unsafe { *(prop.data as *const i64) } as i32;
                                self.state.rotate = r;
                                if self.state.user_rotate == 0 {
                                    self.stream_base_rotate = r.rem_euclid(360);
                                }
                                need_vsr_sync = true;
                            }
                            OBS_GAMMA => {
                                if prop.format == MPV_FORMAT_STRING && !prop.data.is_null() {
                                    let p = unsafe { *(prop.data as *const *const i8) };
                                    if !p.is_null() {
                                        self.state.video_gamma =
                                            unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() };
                                    }
                                }
                                need_vsr_sync = true;
                            }
                            OBS_PRIMARIES => {
                                if prop.format == MPV_FORMAT_STRING && !prop.data.is_null() {
                                    let p = unsafe { *(prop.data as *const *const i8) };
                                    if !p.is_null() {
                                        self.state.video_primaries =
                                            unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() };
                                    }
                                }
                                need_vsr_sync = true;
                            }
                            OBS_PIXELFORMAT => {
                                if prop.format == MPV_FORMAT_STRING && !prop.data.is_null() {
                                    let p = unsafe { *(prop.data as *const *const i8) };
                                    if !p.is_null() {
                                        self.state.video_pixfmt =
                                            unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() };
                                    }
                                }
                                need_vsr_sync = true;
                            }
                            OBS_HW_PIXELFORMAT => {
                                if prop.format == MPV_FORMAT_STRING && !prop.data.is_null() {
                                    let p = unsafe { *(prop.data as *const *const i8) };
                                    if !p.is_null() {
                                        self.state.video_hw_pixfmt =
                                            unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() };
                                    }
                                }
                                need_vsr_sync = true;
                            }
                            OBS_MEDIA_TITLE if prop.format == MPV_FORMAT_STRING && !prop.data.is_null() => {
                                let p = unsafe { *(prop.data as *const *const i8) };
                                if !p.is_null() {
                                    self.state.media_title =
                                        unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() };
                                    out.push(PlayerNotification::StateChanged);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }

        if need_vsr_sync {
            self.sync_vsr();
        }
        out
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.detach_d3d11_render_context();
        if !self.handle.is_null() {
            unsafe {
                (self.api.set_wakeup_callback)(self.handle, wakeup_trampoline, std::ptr::null_mut());
                (self.api.terminate_destroy)(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

fn persistent_shader_cache_dir() -> std::path::PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if !local.trim().is_empty() {
            return std::path::PathBuf::from(local)
                .join("SimplePlayer")
                .join("scache");
        }
    }
    std::env::temp_dir().join("SimplePlayer_scache")
}

fn compose_initial_af(
    norm_mode: LoudnessNormMode,
    track_lufs_gain_db: Option<f64>,
    limiter_limit: Option<f64>,
    eq_graph: Option<&str>,
    af_format: Option<&'static str>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(graph) = eq_graph {
        if !graph.trim().is_empty() {
            parts.push(format!("@eq:lavfi=[{}]", graph));
        }
    }
    match norm_mode {
        LoudnessNormMode::TrackLufs => {
            if limiter_limit.is_some() {
                // Keep `@norm` permanently present before `@lim` when Track-LUFS + Limiter are active
                // so late-arriving LUFS gains update in-place via `af-command norm volume <dB> volume@spnorm`
                // without rebuilding `af` or touching `@eq`'s preamp filter.
                let gain = track_lufs_gain_db
                    .filter(|g| g.is_finite())
                    .map(|g| g.clamp(-18.0, 12.0))
                    .unwrap_or(0.0);
                parts.push(format!(
                    "@norm:lavfi=[volume@spnorm=volume={:.2}dB:precision=float]",
                    gain
                ));
            } else if let Some(gain) = track_lufs_gain_db.filter(|g| g.is_finite() && g.abs() >= 0.05) {
                parts.push(format!(
                    "@norm:lavfi=[volume@spnorm=volume={:.2}dB:precision=float]",
                    gain.clamp(-18.0, 12.0)
                ));
            }
        }
        LoudnessNormMode::Dynamic => {
            // b=1 (alternative boundary mode) applies full target gain from the very first frame,
            // eliminating the initial ~100ms loud transient drop at playback start.
            parts.push("@norm:lavfi=[dynaudnorm=f=100:g=7:p=0.90:m=10:b=1]".to_string());
        }
        LoudnessNormMode::Off => {}
    }
    if let Some(lim) = limiter_limit.filter(|v| v.is_finite()) {
        let clamped = lim.clamp(0.0625, 0.999);
        parts.push(format!(
            "@lim:lavfi=[alimiter=limit={:.5}:attack=2:release=50:level=disabled:asc=true]",
            clamped
        ));
    }
    if let Some(fmt) = af_format {
        parts.push(format!("@fmt:format={}", fmt));
    }
    parts.join(",")
}

/// Canonical `af` topology signature where the numeric `@norm` volume gain is normalized to a
/// placeholder. Used to detect when only the Track-LUFS gain changed (allowing click-free in-place
/// `af-command` updates instead of rebuilding the entire filter graph).
fn compose_af_shell(
    norm_mode: LoudnessNormMode,
    limiter_limit: Option<f64>,
    eq_graph: Option<&str>,
    af_format: Option<&'static str>,
) -> String {
    compose_initial_af(norm_mode, Some(0.0), limiter_limit, eq_graph, af_format)
}

unsafe fn apply_quality_profile_opts(api: &MpvApi, h: *mut MpvHandle, p: QualityProfile) {
    match p {
        QualityProfile::Lightweight => {
            api.set_opt_str(h, "scale", "bilinear");
            api.set_opt_str(h, "dscale", "bilinear");
            api.set_opt_str(h, "cscale", "bilinear");
            api.set_opt_str(h, "correct-downscaling", "no");
        }
        QualityProfile::Balanced => {
            api.set_opt_str(h, "scale", "spline36");
            api.set_opt_str(h, "dscale", "hermite");
            api.set_opt_str(h, "cscale", "spline36");
            api.set_opt_str(h, "correct-downscaling", "yes");
            api.set_opt_str(h, "linear-downscaling", "yes");
        }
        QualityProfile::HighSharp => {
            api.set_opt_str(h, "scale", "ewa_lanczossharp");
            api.set_opt_str(h, "dscale", "catmull_rom");
            api.set_opt_str(h, "cscale", "spline36");
            api.set_opt_str(h, "correct-downscaling", "yes");
            api.set_opt_str(h, "linear-downscaling", "yes");
        }
    }
}

fn parse_track_map(map: *mut MpvNodeList) -> Option<TrackInfo> {
    if map.is_null() {
        return None;
    }
    let count = unsafe { (*map).num.max(0) as usize };
    let keys = unsafe { (*map).keys };
    let values = unsafe { (*map).values };
    if keys.is_null() || values.is_null() {
        return None;
    }

    let mut id: Option<i64> = None;
    let mut kind = String::new();
    let mut title = String::new();
    let mut lang = String::new();
    let mut selected = false;
    let mut albumart = false;

    for i in 0..count {
        let kp = unsafe { *keys.add(i) };
        if kp.is_null() {
            continue;
        }
        let k = unsafe { CStr::from_ptr(kp).to_str().unwrap_or("") };
        let v = unsafe { *values.add(i) };
        match k {
            "id" if v.format == MPV_FORMAT_INT64 => id = Some(unsafe { v.u.int64 }),
            "type" if v.format == MPV_FORMAT_STRING => {
                let sp = unsafe { v.u.string };
                if !sp.is_null() {
                    kind = unsafe { CStr::from_ptr(sp).to_string_lossy().into_owned() };
                }
            }
            "title" if v.format == MPV_FORMAT_STRING => {
                let sp = unsafe { v.u.string };
                if !sp.is_null() {
                    title = unsafe { CStr::from_ptr(sp).to_string_lossy().into_owned() };
                }
            }
            "lang" if v.format == MPV_FORMAT_STRING => {
                let sp = unsafe { v.u.string };
                if !sp.is_null() {
                    lang = unsafe { CStr::from_ptr(sp).to_string_lossy().into_owned() };
                }
            }
            "selected" if v.format == MPV_FORMAT_FLAG => {
                selected = unsafe { v.u.flag } != 0;
            }
            "albumart" if v.format == MPV_FORMAT_FLAG => {
                albumart = unsafe { v.u.flag } != 0;
            }
            _ => {}
        }
    }

    Some(TrackInfo {
        id: id?,
        kind,
        title,
        lang,
        selected,
        albumart,
    })
}

#[derive(Debug, Clone, Default)]
pub struct MpvMediaDetails {
    pub file_format: String,
    pub file_size: Option<u64>,
    pub duration: Option<f64>,
    pub media_title: String,
    pub video_codec: String,
    pub video_format: String,
    pub video_w: Option<i64>,
    pub video_h: Option<i64>,
    pub video_dw: Option<i64>,
    pub video_dh: Option<i64>,
    pub video_aspect: Option<f64>,
    pub pixelformat: String,
    pub hw_pixelformat: String,
    pub colormatrix: String,
    pub primaries: String,
    pub gamma: String,
    pub colorlevels: String,
    pub rotate: i64,
    pub container_fps: Option<f64>,
    pub estimated_vf_fps: Option<f64>,
    pub video_bitrate: Option<f64>,
    pub hwdec_current: String,
    pub estimated_frame_count: Option<i64>,
    pub audio_codec: String,
    pub audio_codec_name: String,
    pub audio_samplerate: Option<i64>,
    pub audio_channels: Option<i64>,
    pub audio_hr_channels: String,
    pub audio_format: String,
    pub audio_bitrate: Option<f64>,
    pub out_audio_samplerate: Option<i64>,
    pub out_audio_channels: Option<i64>,
    pub out_audio_hr_channels: String,
    pub out_audio_format: String,
    pub current_ao: String,
    pub audio_exclusive_active: bool,
    pub audio_spdif_active: String,
    pub active_af: String,
    pub tag_title: String,
    pub tag_artist: String,
    pub tag_album: String,
    pub tag_date: String,
    pub tag_genre: String,
    pub tag_track: String,
}

impl Player {
    pub fn query_media_details(&self) -> MpvMediaDetails {
        let mut d = MpvMediaDetails::default();
        if !self.state.loaded {
            return d;
        }
        unsafe {
            let gs = |p: &str| self.api.get_prop_str(self.handle, p).unwrap_or_default();
            let gi = |p: &str| self.api.get_prop_i64(self.handle, p);
            let gf = |p: &str| self.api.get_prop_f64(self.handle, p);

            d.file_format = gs("file-format");
            d.file_size = gi("file-size").filter(|&v| v > 0).map(|v| v as u64);
            d.duration = gf("duration").filter(|&v| v.is_finite() && v > 0.0);
            d.media_title = gs("media-title");

            d.video_codec = gs("video-codec");
            d.video_format = gs("video-format");
            d.video_w = gi("video-params/w").filter(|&v| v > 0);
            d.video_h = gi("video-params/h").filter(|&v| v > 0);
            d.video_dw = gi("video-params/dw").filter(|&v| v > 0);
            d.video_dh = gi("video-params/dh").filter(|&v| v > 0);
            d.video_aspect = gf("video-params/aspect").filter(|&v| v.is_finite() && v > 0.0);
            d.pixelformat = gs("video-params/pixelformat");
            d.hw_pixelformat = gs("video-params/hw-pixelformat");
            d.colormatrix = gs("video-params/colormatrix");
            d.primaries = gs("video-params/primaries");
            d.gamma = gs("video-params/gamma");
            d.colorlevels = gs("video-params/colorlevels");
            d.rotate = gi("video-params/rotate").unwrap_or(0);
            d.container_fps = gf("container-fps").filter(|&v| v.is_finite() && v > 0.0);
            d.estimated_vf_fps = gf("estimated-vf-fps").filter(|&v| v.is_finite() && v > 0.0);
            d.video_bitrate = gf("video-bitrate").filter(|&v| v.is_finite() && v > 0.0);
            d.hwdec_current = gs("hwdec-current");
            d.estimated_frame_count = gi("estimated-frame-count").filter(|&v| v > 0);

            d.audio_codec = gs("audio-codec");
            d.audio_codec_name = gs("audio-codec-name");
            d.audio_samplerate = gi("audio-params/samplerate").filter(|&v| v > 0);
            d.audio_channels = gi("audio-params/channel-count").filter(|&v| v > 0);
            d.audio_hr_channels = gs("audio-params/hr-channels");
            d.audio_format = gs("audio-params/format");
            d.audio_bitrate = gf("audio-bitrate").filter(|&v| v.is_finite() && v > 0.0);
            d.out_audio_samplerate = gi("audio-out-params/samplerate").filter(|&v| v > 0);
            d.out_audio_channels = gi("audio-out-params/channel-count").filter(|&v| v > 0);
            d.out_audio_hr_channels = gs("audio-out-params/hr-channels");
            d.out_audio_format = gs("audio-out-params/format");
            d.current_ao = gs("current-ao");
            d.audio_exclusive_active = gs("audio-exclusive").eq_ignore_ascii_case("yes");
            d.audio_spdif_active = gs("audio-spdif");
            d.active_af = gs("af");

            d.tag_title = gs("metadata/by-key/title");
            d.tag_artist = gs("metadata/by-key/artist");
            d.tag_album = gs("metadata/by-key/album");
            d.tag_date = gs("metadata/by-key/date");
            d.tag_genre = gs("metadata/by-key/genre");
            d.tag_track = gs("metadata/by-key/track");
        }
        d
    }
}

pub fn format_with_commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GB ({} B)", bytes as f64 / GB, format_with_commas(bytes))
    } else if bytes >= 1024 * 1024 {
        format!("{:.2} MB ({} B)", bytes as f64 / MB, format_with_commas(bytes))
    } else if bytes >= 1024 {
        format!("{:.1} KB ({} B)", bytes as f64 / KB, format_with_commas(bytes))
    } else {
        format!("{} B", bytes)
    }
}

pub fn format_bitrate_bps(bps: f64) -> String {
    if !bps.is_finite() || bps <= 0.0 {
        return String::new();
    }
    if bps >= 1_000_000.0 {
        format!("{:.2} Mbps", bps / 1_000_000.0)
    } else if bps >= 1_000.0 {
        format!("{} kbps", (bps / 1_000.0).round() as u64)
    } else {
        format!("{} bps", bps.round() as u64)
    }
}

fn gcd_u32(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.max(1)
}

pub fn format_aspect_ratio(w: i32, h: i32) -> String {
    if w <= 0 || h <= 0 {
        return String::new();
    }
    let uw = w as u32;
    let uh = h as u32;
    let g = gcd_u32(uw, uh);
    let rw = uw / g;
    let rh = uh / g;
    let ratio = w as f64 / h as f64;
    if rw <= 32 && rh <= 32 {
        format!("{}:{} ({:.2}:1)", rw, rh, ratio)
    } else {
        format!("{:.2}:1", ratio)
    }
}

pub fn format_duration_detail(sec: f64) -> String {
    if !sec.is_finite() || sec <= 0.0 {
        return String::new();
    }
    let total_tenths = (sec * 10.0).round() as u64;
    let tenths = total_tenths % 10;
    let total_sec = total_tenths / 10;
    let h = total_sec / 3600;
    let m = (total_sec % 3600) / 60;
    let s = total_sec % 60;
    if h > 0 {
        format!("{}:{:02}:{:02}.{}", h, m, s, tenths)
    } else {
        format!("{:02}:{:02}.{}", m, s, tenths)
    }
}

pub fn describe_pixel_format_bits(pixfmt: &str) -> Option<&'static str> {
    let p = pixfmt.to_ascii_lowercase();
    match p.as_str() {
        "yuv420p" | "nv12" | "nv21" | "yuvj420p" => Some("8-bit 4:2:0"),
        "p010" | "p010le" | "yuv420p10" | "yuv420p10le" | "yuv420p10be" => Some("10-bit 4:2:0"),
        "p016" | "p016le" | "yuv420p12le" | "yuv420p12be" => Some("12-bit 4:2:0"),
        "yuv422p" | "yuvj422p" => Some("8-bit 4:2:2"),
        "yuv422p10" | "yuv422p10le" | "yuv422p10be" => Some("10-bit 4:2:2"),
        "yuv444p" | "yuvj444p" => Some("8-bit 4:4:4"),
        "yuv444p10" | "yuv444p10le" | "yuv444p10be" => Some("10-bit 4:4:4"),
        "rgb24" | "bgr24" | "rgb0" | "bgr0" | "rgba" | "bgra" | "argb" | "abgr" => Some("8-bit RGB"),
        _ => None,
    }
}

pub fn describe_hdr_transfer(gamma: &str, primaries: &str) -> String {
    let g = gamma.to_ascii_lowercase();
    let pr = primaries.to_ascii_lowercase();
    if g == "pq" || g == "smpte2084" {
        "HDR10 (PQ)".into()
    } else if g == "hlg" || g == "arib-std-b67" {
        "HLG HDR".into()
    } else if pr == "bt.2020" {
        "SDR (BT.2020)".into()
    } else {
        "SDR".into()
    }
}

pub fn describe_audio_sample_fmt(fmt: &str, lang: UiLanguage) -> String {
    let en = lang == UiLanguage::English;
    let low = fmt.to_ascii_lowercase();
    if low.contains("dop") || low == "spdif-dsd" {
        return if en { "DSD (DoP Passthrough)" } else { "DSD (DoP パススルー)" }.into();
    }
    if low.starts_with("spdif-") {
        return if en {
            format!("Bitstream ({})", low.trim_start_matches("spdif-").to_ascii_uppercase())
        } else {
            format!("ビットストリーム ({})", low.trim_start_matches("spdif-").to_ascii_uppercase())
        };
    }
    match low.as_str() {
        "u8" | "u8p" => if en { "8-bit Integer" } else { "8-bit 整数" }.into(),
        "s16" | "s16p" => if en { "16-bit Integer" } else { "16-bit 整数" }.into(),
        "s24" | "s24p" => if en { "24-bit Integer" } else { "24-bit 整数" }.into(),
        "s32" | "s32p" => if en { "32-bit Integer" } else { "32-bit 整数" }.into(),
        "float" | "floatp" => if en { "32-bit Float" } else { "32-bit 浮動小数点" }.into(),
        "double" | "doublep" => if en { "64-bit Float" } else { "64-bit 浮動小数点" }.into(),
        other if !other.is_empty() => other.to_string(),
        _ => String::new(),
    }
}

pub fn describe_channels(ch: u32, hr: &str, lang: UiLanguage) -> String {
    let en = lang == UiLanguage::English;
    let base = match ch {
        1 => if en { "1ch (Mono)" } else { "1ch (モノラル)" },
        2 => if en { "2ch (Stereo)" } else { "2ch (ステレオ)" },
        3 => "3ch (2.1)",
        6 => "6ch (5.1)",
        8 => "8ch (7.1)",
        0 => "",
        _ => "",
    };
    if !base.is_empty() {
        base.to_string()
    } else if ch > 0 {
        let hr_t = hr.trim();
        if !hr_t.is_empty() {
            format!("{}ch ({})", ch, hr_t)
        } else {
            format!("{}ch", ch)
        }
    } else {
        hr.trim().to_string()
    }
}

#[cfg(test)]
mod e2e_tests {
    use super::*;
    use crate::metadata::read_audio_metadata;
    use crate::thumbnail::ThumbnailService;
    use std::path::PathBuf;
    use windows::core::w;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassExW, WINDOW_EX_STYLE,
        WNDCLASSEXW, WS_POPUP,
    };

    #[test]
    fn real_media_engine_and_vsr_check() {
        let Ok(media_dir) = std::env::var("SIMPLEPLAYER_TEST_MEDIA") else {
            return;
        };
        let dir = PathBuf::from(media_dir);
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }

        // 1. Audio metadata + WIC aspect-preserving square cover crop test
        let mp3 = dir.join("sample_audio.mp3");
        let meta = read_audio_metadata(&mp3);
        assert_eq!(meta.title, "Test Track");
        assert_eq!(meta.artist, "SimplePlayer Test");
        assert_eq!(meta.album, "Verification");
        let cover = meta.cover.expect("embedded cover art should decode via WIC");
        assert_eq!(cover.width, 480);
        assert_eq!(cover.height, 480);
        assert!(cover.pbgra.iter().any(|&b| b != 0));
        println!("Audio meta OK: {}x{} square center-cropped cover", cover.width, cover.height);

        // 2. Load libmpv-2.dll
        let api = MpvApi::load().expect("libmpv-2.dll should load");

        // 3. ThumbnailService SW render test + fast drop
        let mp4 = dir.join("sample_360p.mp4");
        let thumbs = ThumbnailService::new(Arc::clone(&api), HWND::default());
        let mut got_thumb = None;
        for _ in 0..80 {
            if let Some(img) = thumbs.get_or_request(&mp4, 2.0, 4.0, 640, 360) {
                got_thumb = Some(img);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let thumb = got_thumb.expect("thumbnail should render from mp4");
        assert!(thumb.width >= 100 && thumb.height >= 50);
        let t_drop = Instant::now();
        drop(thumbs);
        assert!(t_drop.elapsed().as_millis() < 600, "thumb shutdown must be fast");
        println!("Thumbnail SW render OK: {}x{} (drop {}ms)", thumb.width, thumb.height, t_drop.elapsed().as_millis());

        // 4. Create D3D11 device (BGRA | VIDEO + MultithreadProtected) & test native vo=libmpv D3D11 + VSR
        use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE};
        use windows::Win32::Graphics::Direct3D11::{
            D3D11CreateDevice, ID3D11Multithread, D3D11_BIND_RENDER_TARGET,
            D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
            D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
        };
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
        use windows::Win32::Foundation::HMODULE;

        let mut d3d_dev: Option<ID3D11Device> = None;
        let mut d3d_ctx: Option<ID3D11DeviceContext> = None;
        unsafe {
            let _ = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d_dev),
                None,
                Some(&mut d3d_ctx),
            );
        }
        let d3d_dev = d3d_dev.expect("D3D11 hardware device with VIDEO_SUPPORT");
        let d3d_ctx = d3d_ctx.expect("D3D11 context");
        if let Ok(mt) = d3d_dev.cast::<ID3D11Multithread>() {
            unsafe { let _ = mt.SetMultithreadProtected(true); }
        }

        let make_rt_tex = |w: u32, h: u32| -> ID3D11Texture2D {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                ..Default::default()
            };
            let mut tex = None;
            unsafe { d3d_dev.CreateTexture2D(&desc, None, Some(&mut tex)).expect("CreateTexture2D") };
            tex.unwrap()
        };

        unsafe extern "system" fn test_wnd_proc(
            hwnd: HWND,
            msg: u32,
            wp: WPARAM,
            lp: LPARAM,
        ) -> windows::Win32::Foundation::LRESULT {
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        let hinst = unsafe { GetModuleHandleW(None).unwrap() };
        let cls = w!("SimplePlayerTestHost2");
        unsafe {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(test_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: cls,
                ..Default::default()
            };
            RegisterClassExW(&wc);
        }
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                cls,
                w!("Test"),
                WS_POPUP,
                0,
                0,
                1280,
                720,
                None,
                None,
                hinst,
                None,
            )
            .expect("test window")
        };

        let mut cfg = AppConfig::default();
        cfg.window_w = 1280;
        cfg.window_h = 720;
        let mut player = Player::new(Arc::clone(&api), hwnd, hwnd, &cfg, Some(&d3d_dev)).expect("Player::new");
        assert!(player.is_d3d11_render(), "Player must attach native MPV_RENDER_API_TYPE_D3D11 context");
        player.load_file(&mp4);

        let tex_720 = make_rt_tex(1280, 720);
        let mut rendered_mp4 = 0u32;
        for _ in 0..80 {
            let _ = player.drain_events();
            if player.poll_render_update() {
                assert!(player.render_d3d11_frame(&tex_720, &d3d_ctx));
                player.report_d3d11_swap();
                rendered_mp4 += 1;
            }
            if player.state.video_w > 0 && !player.state.hwdec_current.is_empty() && rendered_mp4 >= 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        for _ in 0..20 {
            let _ = player.drain_events();
            if player.poll_render_update() {
                assert!(player.render_d3d11_frame(&tex_720, &d3d_ctx));
                player.report_d3d11_swap();
                rendered_mp4 += 1;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let vf_upscale = unsafe { api.get_prop_str(player.handle, "vf") }.unwrap_or_default();
        println!(
            "D3D11 render MP4 360p@720p: {}x{}, hwdec='{}', nvidia={}, vsr_active={}, vf='{}', frames={}",
            player.state.video_w,
            player.state.video_h,
            player.state.hwdec_current,
            player.has_nvidia_gpu,
            player.vsr_active,
            vf_upscale,
            rendered_mp4
        );
        assert!(player.vsr_active, "NVIDIA VSR must activate under native vo=libmpv D3D11");
        assert!(rendered_mp4 >= 1, "Must render at least one D3D11 MP4 frame");

        // Verify non-black rendered BGRA pixels directly from GPU texture
        let st_desc = D3D11_TEXTURE2D_DESC {
            Width: 1280,
            Height: 720,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut staging = None;
        unsafe { d3d_dev.CreateTexture2D(&st_desc, None, Some(&mut staging)).expect("staging") };
        let staging = staging.unwrap();
        let non_black = unsafe {
            d3d_ctx.CopyResource(&staging, &tex_720);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            d3d_ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).expect("map");
            let ptr = mapped.pData as *const u8;
            let off = 360 * mapped.RowPitch as usize + 640 * 4;
            let b = *ptr.add(off);
            let g = *ptr.add(off + 1);
            let r = *ptr.add(off + 2);
            let a = *ptr.add(off + 3);
            d3d_ctx.Unmap(&staging, 0);
            (b, g, r, a)
        };
        println!("Rendered center pixel BGRA={:?}", non_black);
        assert!(non_black.0 > 5 || non_black.1 > 5 || non_black.2 > 5, "Rendered video pixel must be non-black");

        // Mid-playback texture resize (500x900) actually DOWNSCALES 640x360 -> VSR must stay OFF!
        let tex_tall = make_rt_tex(500, 900);
        player.set_viewport_size(500, 900);
        player.sync_vsr();
        assert!(!player.vsr_active, "downscaled tall viewport must not trigger VSR");
        assert!(player.render_d3d11_frame(&tex_tall, &d3d_ctx));
        player.report_d3d11_swap();

        // Still image test
        let png = dir.join("sample_image.png");
        player.load_file(&png);
        for _ in 0..60 {
            let _ = player.drain_events();
            if player.poll_render_update() {
                assert!(player.render_d3d11_frame(&tex_tall, &d3d_ctx));
                player.report_d3d11_swap();
            }
            if player.state.video_w == 1280 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        assert!(player.state.is_still_image);
        assert!(!player.vsr_active);

        // Animated GIF must NOT pollute user loop_file setting!
        assert!(!player.state.loop_file);
        let gif = dir.join("sample_anim.gif");
        player.load_file(&gif);
        for _ in 0..60 {
            let _ = player.drain_events();
            if player.poll_render_update() {
                assert!(player.render_d3d11_frame(&tex_tall, &d3d_ctx));
                player.report_d3d11_swap();
            }
            if player.state.video_w == 320 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        assert!(!player.state.is_still_image);
        assert!(!player.state.loop_file, "GIF auto-loop must not pollute user loop_file");

        // Drop player BEFORE destroying D3D11 textures/device and HWND (critical lifecycle order!)
        drop(player);
        drop(staging);
        drop(tex_tall);
        drop(tex_720);
        drop(d3d_ctx);
        drop(d3d_dev);
        unsafe {
            let _ = DestroyWindow(hwnd);
            CoUninitialize();
        }
    }

    #[test]
    fn hdr_and_high_bitdepth_detection() {
        let mut s = PlaybackState::default();
        s.video_gamma = "bt.1886".into();
        s.video_primaries = "bt.709".into();
        s.video_pixfmt = "d3d11".into();
        s.video_hw_pixfmt = "nv12".into();
        assert!(!s.is_hdr_or_high_bitdepth(), "8-bit d3d11/nv12 SDR must allow VSR");

        s.video_hw_pixfmt = "p010".into();
        assert!(s.is_hdr_or_high_bitdepth(), "10-bit d3d11/p010 must bypass VSR");

        s.video_hw_pixfmt = "nv12".into();
        s.video_pixfmt = "yuv420p".into();
        assert!(!s.is_hdr_or_high_bitdepth());

        s.video_pixfmt = "yuv420p10le".into();
        assert!(s.is_hdr_or_high_bitdepth());

        s.video_pixfmt = "yuv420p".into();
        s.video_primaries = "bt.2020".into();
        assert!(s.is_hdr_or_high_bitdepth());

        s.video_primaries = "bt.709".into();
        s.video_gamma = "pq".into();
        assert!(s.is_hdr_or_high_bitdepth());
    }

    #[test]
    fn metadata_format_helpers() {
        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(2048), "2.0 KB (2,048 B)");
        assert_eq!(format_file_size(5 * 1024 * 1024), "5.00 MB (5,242,880 B)");
        assert_eq!(format_bitrate_bps(320_000.0), "320 kbps");
        assert_eq!(format_bitrate_bps(14_250_000.0), "14.25 Mbps");
        assert_eq!(format_bitrate_bps(0.0), "");
        assert_eq!(format_aspect_ratio(1920, 1080), "16:9 (1.78:1)");
        assert_eq!(format_aspect_ratio(1280, 960), "4:3 (1.33:1)");
        assert_eq!(format_aspect_ratio(1920, 804), "2.39:1");
        assert_eq!(format_duration_detail(3661.4), "1:01:01.4");
        assert_eq!(format_duration_detail(95.2), "01:35.2");
        assert_eq!(describe_pixel_format_bits("p010"), Some("10-bit 4:2:0"));
        assert_eq!(describe_pixel_format_bits("nv12"), Some("8-bit 4:2:0"));
        assert_eq!(describe_hdr_transfer("pq", "bt.2020"), "HDR10 (PQ)");
        assert_eq!(describe_hdr_transfer("hlg", "bt.2020"), "HLG HDR");
        assert_eq!(describe_hdr_transfer("bt.1886", "bt.709"), "SDR");
        assert_eq!(describe_audio_sample_fmt("floatp", UiLanguage::Japanese), "32-bit 浮動小数点");
        assert_eq!(describe_audio_sample_fmt("floatp", UiLanguage::English), "32-bit Float");
        assert_eq!(describe_audio_sample_fmt("s24", UiLanguage::Japanese), "24-bit 整数");
        assert_eq!(describe_audio_sample_fmt("s24", UiLanguage::English), "24-bit Integer");
        assert_eq!(describe_channels(2, "stereo", UiLanguage::Japanese), "2ch (ステレオ)");
        assert_eq!(describe_channels(2, "stereo", UiLanguage::English), "2ch (Stereo)");
        assert_eq!(describe_channels(1, "mono", UiLanguage::English), "1ch (Mono)");
        assert_eq!(describe_channels(6, "5.1", UiLanguage::Japanese), "6ch (5.1)");
        assert_eq!(describe_channels(6, "5.1", UiLanguage::English), "6ch (5.1)");
        assert_eq!(describe_audio_sample_fmt("spdif-dsd", UiLanguage::English), "DSD (DoP Passthrough)");
        assert_eq!(describe_audio_sample_fmt("spdif-dsd", UiLanguage::Japanese), "DSD (DoP パススルー)");
    }

    #[test]
    fn effective_audio_plan_precedence_matrix() {
        use crate::config::{
            AudioOutputFormat, AudioUpsampleMaxRate, EqPreset, ReplayGainMode, SoxFilterMode,
            WasapiBufferMode,
        };

        let mut cfg = AppConfig::default();
        cfg.eq_preset = EqPreset::Rock;
        cfg.loudness_norm = true;
        cfg.replaygain = ReplayGainMode::Track;
        cfg.audio_upsample_mode = AudioUpsampleMode::IntegerMultiple;
        cfg.audio_upsample_max_rate = AudioUpsampleMaxRate::K384;
        cfg.sox_filter_mode = SoxFilterMode::Ultra33;
        cfg.audio_output_format = AudioOutputFormat::Int32;
        cfg.wasapi_buffer_mode = WasapiBufferMode::Safe50ms;
        cfg.dsd_output_mode = DsdOutputMode::Dop;

        // 1. DSD + DoP takes top priority over everything
        let dop = compute_effective_audio_plan(&cfg, true, false, false, Some(2_822_400));
        assert_eq!(dop.active_mode, ActiveAudioMode::DsdDop);
        assert!(dop.audio_exclusive);
        assert_eq!(dop.audio_spdif, "dsd");
        assert_eq!(dop.audio_samplerate, 0);
        assert_eq!(dop.af_format, None);
        assert!(!dop.allow_dsp_filters);
        assert!(dop.lock_volume_100);
        assert!(dop.lock_speed_1x);
        assert!(!dop.audio_normalize_downmix);
        assert_eq!(dop.replaygain, "no");
        assert_eq!(dop.wasapi_buffer, "50000");

        // 2. DoP fallback drops back to PCM/Upsampling cleanly
        let dop_fb = compute_effective_audio_plan(&cfg, true, true, false, Some(88_200));
        assert_eq!(dop_fb.active_mode, ActiveAudioMode::Upsampling);
        assert_eq!(dop_fb.audio_spdif, "");
        assert_eq!(dop_fb.audio_samplerate, 352_800);
        assert!(dop_fb.allow_dsp_filters);

        // 3. Strict Bit-Perfect bypasses upsampling, EQ, ReplayGain, format, downmix and locks volume/speed
        cfg.bit_perfect_mode = BitPerfectMode::Strict;
        let strict = compute_effective_audio_plan(&cfg, false, false, false, Some(44_100));
        assert_eq!(strict.active_mode, ActiveAudioMode::BitPerfectStrict);
        assert!(strict.audio_exclusive);
        assert_eq!(strict.audio_samplerate, 0);
        assert_eq!(strict.af_format, None);
        assert!(!strict.allow_dsp_filters);
        assert!(strict.lock_volume_100);
        assert!(strict.lock_speed_1x);
        assert!(!strict.audio_normalize_downmix);
        assert_eq!(strict.replaygain, "no");

        // 4. DSP Bypass Bit-Perfect bypasses DSP & upsampling while allowing app volume/speed
        cfg.bit_perfect_mode = BitPerfectMode::DspBypass;
        let bp = compute_effective_audio_plan(&cfg, false, false, false, Some(44_100));
        assert_eq!(bp.active_mode, ActiveAudioMode::BitPerfectDspBypass);
        assert!(bp.audio_exclusive);
        assert_eq!(bp.audio_samplerate, 0);
        assert_eq!(bp.af_format, None);
        assert!(!bp.allow_dsp_filters);
        assert!(!bp.lock_volume_100);
        assert!(!bp.lock_speed_1x);

        // 5. Normal + Upsampling enables SoX Ultra33, integer multiple, format filter, and DSP
        // While Loudness Norm is active, ReplayGain MUST be suppressed ("no") to prevent double normalization.
        cfg.bit_perfect_mode = BitPerfectMode::Off;
        cfg.set_loudness_norm_mode(LoudnessNormMode::TrackLufs);
        let up = compute_effective_audio_plan(&cfg, false, false, false, Some(44_100));
        assert_eq!(up.active_mode, ActiveAudioMode::Upsampling);
        assert_eq!(up.audio_samplerate, 352_800);
        assert_eq!(up.af_format, Some("s32"));
        assert_eq!(up.swresample_o, "resampler=soxr,precision=33,cheby=1");
        assert!(up.allow_dsp_filters);
        assert_eq!(up.replaygain, "no", "TrackLufs must suppress native ReplayGain");

        // Dynamic loudness norm must also suppress native ReplayGain
        cfg.set_loudness_norm_mode(LoudnessNormMode::Dynamic);
        let dyn_plan = compute_effective_audio_plan(&cfg, false, false, false, Some(44_100));
        assert_eq!(dyn_plan.replaygain, "no", "Dynamic Loudness Norm must suppress native ReplayGain");

        // When Loudness Norm is Off, configured ReplayGain (Track / Album) resumes
        cfg.set_loudness_norm_mode(LoudnessNormMode::Off);
        cfg.replaygain = ReplayGainMode::Track;
        let rg_track = compute_effective_audio_plan(&cfg, false, false, false, Some(44_100));
        assert_eq!(rg_track.replaygain, "track");
        cfg.replaygain = ReplayGainMode::Album;
        let rg_album = compute_effective_audio_plan(&cfg, false, false, false, Some(44_100));
        assert_eq!(rg_album.replaygain, "album");

        // 6. Upsample fallback returns to native rate
        let up_fb = compute_effective_audio_plan(&cfg, false, false, true, Some(44_100));
        assert_eq!(up_fb.active_mode, ActiveAudioMode::Normal);
        assert_eq!(up_fb.audio_samplerate, 0);

        // 7. Rewind & seek clamping & warm/cold audio-wait-open helpers
        assert!(should_rewind_after_initial_ao_reload(0.08, 0.0));
        assert!(!should_rewind_after_initial_ao_reload(0.005, 0.0));
        assert!(!should_rewind_after_initial_ao_reload(0.40, 0.0));
        // When leading silence skip moved start to 0.25s, never rewind at 0.20s or 0.25s, only in (0.26, 0.60)
        assert!(!should_rewind_after_initial_ao_reload(0.20, 0.25));
        assert!(!should_rewind_after_initial_ao_reload(0.25, 0.25));
        assert!(should_rewind_after_initial_ao_reload(0.30, 0.25));
        assert!(!should_rewind_after_initial_ao_reload(0.65, 0.25));

        assert_eq!(clamp_seek_target(2.5, 0.0), 2.5, "unknown duration must not clamp seek to 0.0");
        assert_eq!(clamp_seek_target(-1.0, 0.0), 0.0);
        assert_eq!(clamp_seek_target(f64::NAN, 10.0), 0.0);
        assert_eq!(clamp_seek_target(2.5, 10.0), 2.5);
        assert_eq!(clamp_seek_target(15.0, 10.0), 10.0);

        assert_eq!(
            Player::compute_audio_wait_open_for_load(false, false, false, false, false),
            Player::AUDIO_WAIT_OPEN_COLD
        );
        assert_eq!(
            Player::compute_audio_wait_open_for_load(true, false, true, false, false),
            Player::AUDIO_WAIT_OPEN_COLD
        );
        assert_eq!(
            Player::compute_audio_wait_open_for_load(true, false, false, true, false),
            Player::AUDIO_WAIT_OPEN_COLD
        );
        assert_eq!(
            Player::compute_audio_wait_open_for_load(true, true, false, false, false),
            Player::AUDIO_WAIT_OPEN_COLD
        );
        assert_eq!(
            Player::compute_audio_wait_open_for_load(true, false, false, false, false),
            Player::AUDIO_WAIT_OPEN_WARM
        );
        assert_eq!(
            Player::compute_audio_wait_open_for_load(true, false, true, true, true),
            Player::AUDIO_WAIT_OPEN_WARM,
            "continuous auto-advance at EOF must use warm 0.0 audio-wait-open"
        );

        // DSD path & codec helpers
        assert!(is_dsd_path(Path::new("track.dsf")));
        assert!(is_dsd_path(Path::new("track.DFF")));
        assert!(!is_dsd_path(Path::new("track.flac")));
        assert!(is_dsd_codec_name("dsd_lsbf_planar"));
        assert!(is_dsd_codec_name("dsd_msbf"));
        assert!(!is_dsd_codec_name("flac"));
    }

    #[test]
    fn live_libmpv_file_loaded_duration_and_inplace_norm_af_command() {
        let Ok(api) = MpvApi::load() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("sp_v045_fixes_e2e_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let wav = dir.join("tone_2s.wav");
        let sr: u32 = 48_000;
        let frames: u32 = sr * 2;
        let data_bytes: u32 = frames * 4;
        let mut buf = Vec::with_capacity(44 + data_bytes as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        buf.extend_from_slice(b"WAVEfmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&2u16.to_le_bytes());
        buf.extend_from_slice(&sr.to_le_bytes());
        buf.extend_from_slice(&(sr * 4).to_le_bytes());
        buf.extend_from_slice(&4u16.to_le_bytes());
        buf.extend_from_slice(&16u16.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..frames {
            let s = ((i as f32 * 440.0 * std::f32::consts::TAU / sr as f32).sin() * 12_000.0) as i16;
            buf.extend_from_slice(&s.to_le_bytes());
            buf.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(&wav, &buf).unwrap();

        // 1. Verify Player populates `state.duration` synchronously on `MPV_EVENT_FILE_LOADED`,
        // supports warm/cold `audio-wait-open`, and supports TrackLufs+Limiter initial `@norm` + `af-command`.
        let mut cfg = AppConfig::default();
        cfg.set_loudness_norm_mode(LoudnessNormMode::TrackLufs);
        cfg.audio_limiter_enabled = true;
        cfg.replaygain = ReplayGainMode::Track;

        let init_af = compose_initial_af(LoudnessNormMode::TrackLufs, None, Some(0.89125), None, None);
        assert!(
            init_af.contains("@norm:lavfi=[volume@spnorm=volume=0.00dB:precision=float]"),
            "TrackLufs + Limiter initial af must pre-populate @norm=0.00dB, got {}",
            init_af
        );
        assert!(
            init_af.contains("@lim:lavfi=[alimiter="),
            "TrackLufs + Limiter initial af must contain @lim, got {}",
            init_af
        );

        unsafe {
            let h = (api.create)();
            assert!(!h.is_null());
            assert_eq!(api.set_opt_str(h, "ao", "null"), 0);
            assert_eq!(api.set_opt_str(h, "vo", "null"), 0);
            assert_eq!(api.set_opt_str(h, "keep-open", "yes"), 0);
            assert_eq!(api.set_opt_str(h, "audio-wait-open", Player::AUDIO_WAIT_OPEN_COLD), 0);
            assert_eq!(api.set_opt_str(h, "af", &init_af), 0);
            assert_eq!((api.initialize)(h), 0);

            // Dynamic audio-wait-open switching between 0.15 and 0.0
            assert_eq!(api.set_prop_str(h, "audio-wait-open", Player::AUDIO_WAIT_OPEN_WARM), 0);
            let warm_v = api.get_prop_f64(h, "audio-wait-open").unwrap_or(-1.0);
            assert!(warm_v.abs() < 0.001, "expected 0.0, got {}", warm_v);
            assert_eq!(api.set_prop_str(h, "audio-wait-open", Player::AUDIO_WAIT_OPEN_COLD), 0);
            let cold_v = api.get_prop_f64(h, "audio-wait-open").unwrap_or(-1.0);
            assert!((cold_v - 0.15).abs() < 0.001, "expected 0.15, got {}", cold_v);

            let p = wav.to_string_lossy().replace('\\', "/");
            assert!(api.cmd(h, &["loadfile", &p, "replace"]) >= 0);

            let mut file_loaded_dur: Option<f64> = None;
            let mut playback_restarted = false;
            for _ in 0..150 {
                let ev = (api.wait_event)(h, 0.02);
                if ev.is_null() {
                    continue;
                }
                match (*ev).event_id {
                    MPV_EVENT_FILE_LOADED => {
                        file_loaded_dur = api.get_prop_f64(h, "duration");
                    }
                    MPV_EVENT_PLAYBACK_RESTART => {
                        playback_restarted = true;
                        break;
                    }
                    _ => {}
                }
            }
            assert!(playback_restarted, "playback should start");
            let dur = file_loaded_dur.expect("duration must be synchronously readable on MPV_EVENT_FILE_LOADED");
            assert!((dur - 2.0).abs() < 0.05, "expected ~2.0s duration on FILE_LOADED, got {}", dur);

            // 2. Verify in-place `af-command norm volume -12.00dB volume@spnorm` attenuates ONLY `@norm`
            // while leaving `@eq`'s preamp (`-2.00dB`) completely untouched -> expected total -14.0 dB (~2394 peak).
            let pcm_out = dir.join("af_cmd_check.raw");
            let af_pcm = compose_initial_af(
                LoudnessNormMode::TrackLufs,
                None,
                Some(0.89125),
                Some("volume=volume=-2.00dB:precision=float"),
                None,
            );
            let h2 = (api.create)();
            assert!(!h2.is_null());
            let pcm_str = pcm_out.to_string_lossy().into_owned();
            api.set_opt_str(h2, "ao", "pcm");
            api.set_opt_str(h2, "ao-pcm-waveheader", "no");
            api.set_opt_str(h2, "ao-pcm-file", &pcm_str);
            api.set_opt_str(h2, "vo", "null");
            api.set_opt_str(h2, "vid", "no");
            api.set_opt_str(h2, "pause", "yes");
            api.set_opt_str(h2, "audio-samplerate", "48000");
            api.set_opt_str(h2, "audio-channels", "stereo");
            api.set_opt_str(h2, "audio-format", "s16");
            api.set_opt_str(h2, "af", &af_pcm);
            assert_eq!((api.initialize)(h2), 0);

            let p2 = wav.to_string_lossy().replace('\\', "/");
            assert!(api.cmd(h2, &["loadfile", &p2, "replace"]) >= 0);
            let mut sent_cmd = false;
            for _ in 0..300 {
                let ev = (api.wait_event)(h2, 0.01);
                if ev.is_null() {
                    continue;
                }
                if !sent_cmd && (*ev).event_id == MPV_EVENT_PLAYBACK_RESTART {
                    let rc = api.cmd(h2, &["af-command", "norm", "volume", "-12.00dB", "volume@spnorm"]);
                    assert!(rc >= 0, "af-command norm volume -12.00dB volume@spnorm failed: rc={}", rc);
                    api.set_prop_flag(h2, "pause", false);
                    sent_cmd = true;
                }
                if (*ev).event_id == MPV_EVENT_END_FILE {
                    break;
                }
            }
            assert!(sent_cmd, "should have applied in-place af-command");
            (api.terminate_destroy)(h2);
            (api.terminate_destroy)(h);
        }

        let raw = std::fs::read(&dir.join("af_cmd_check.raw")).expect("ao=pcm output");
        assert!(raw.len() > 48_000 * 4, "expected decoded PCM output");
        let tail_start = raw.len().saturating_sub(24_000 * 4);
        let tail_peak = raw[tail_start..]
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs())
            .max()
            .unwrap_or(0);
        // 12000 * 10^((-2 - 12)/20) ~= 2394 (proves @norm became -12dB and @eq stayed at -2dB, NOT -12dB!)
        assert!(
            tail_peak > 2000 && tail_peak < 2800,
            "af-command norm volume must apply -12dB ONLY to @norm while keeping @eq=-2dB (expected ~2394, got {})",
            tail_peak
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_libmpv_sox_upsampling_and_format_reset_e2e() {
        let Ok(api) = MpvApi::load() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("sp_phase1_e2e_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let wav = dir.join("tone_44k.wav");
        // Write 1.5s stereo 16-bit 44.1kHz PCM WAV
        let sr: u32 = 44_100;
        let frames: u32 = 66_150;
        let data_bytes: u32 = frames * 4;
        let mut buf = Vec::with_capacity(44 + data_bytes as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        buf.extend_from_slice(b"WAVEfmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&2u16.to_le_bytes()); // stereo
        buf.extend_from_slice(&sr.to_le_bytes());
        buf.extend_from_slice(&(sr * 4).to_le_bytes());
        buf.extend_from_slice(&4u16.to_le_bytes());
        buf.extend_from_slice(&16u16.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..frames {
            let s = ((i as f32 * 0.05).sin() * 4000.0) as i16;
            buf.extend_from_slice(&s.to_le_bytes());
            buf.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(&wav, &buf).unwrap();

        unsafe {
            let h = (api.create)();
            assert!(!h.is_null());
            assert_eq!(api.set_opt_str(h, "ao", "null"), 0);
            assert_eq!(api.set_opt_str(h, "vo", "null"), 0);
            assert_eq!(api.set_opt_str(h, "keep-open", "yes"), 0);
            assert_eq!(api.set_opt_str(h, "audio-swresample-o", "resampler=soxr,precision=33,cheby=1"), 0);
            assert_eq!(api.set_opt_i64(h, "audio-samplerate", 176_400), 0);
            assert_eq!(api.set_opt_str(h, "af", "@fmt:format=s32"), 0);
            assert_eq!(api.set_opt_str(h, "wasapi-exclusive-buffer", "50000"), 0);
            assert_eq!((api.initialize)(h), 0);

            let p = wav.to_string_lossy().replace('\\', "/");
            assert!(api.cmd(h, &["loadfile", &p, "replace"]) >= 0);
            let mut got_reconfig = false;
            for _ in 0..120 {
                let ev = (api.wait_event)(h, 0.02);
                if !ev.is_null() && (*ev).event_id == MPV_EVENT_PLAYBACK_RESTART {
                    got_reconfig = true;
                    break;
                }
            }
            assert!(got_reconfig, "mpv should start playback with SoX Ultra33 + 176.4kHz + s32");
            assert_eq!(api.get_prop_i64(h, "audio-params/samplerate"), Some(44_100));
            assert_eq!(api.get_prop_i64(h, "audio-out-params/samplerate"), Some(176_400));
            assert_eq!(api.get_prop_str(h, "audio-out-params/format").as_deref(), Some("s32"));

            // Reset to Bit-Perfect native path
            assert_eq!(api.set_prop_i64(h, "audio-samplerate", 0), 0);
            assert_eq!(api.set_prop_str(h, "af", ""), 0);
            assert_eq!(api.set_prop_str(h, "audio-normalize-downmix", "no"), 0);
            assert!(api.cmd(h, &["ao-reload"]) >= 0);
            for _ in 0..40 {
                let _ = (api.wait_event)(h, 0.01);
            }
            assert_eq!(api.get_prop_i64(h, "audio-out-params/samplerate"), Some(44_100));
            assert_eq!(api.get_prop_str(h, "audio-out-params/format").as_deref(), Some("s16"));

            // Confirm DoP option is accepted by bundled libmpv
            assert_eq!(api.set_prop_str(h, "audio-spdif", "dsd"), 0);
            assert_eq!(api.set_prop_str(h, "audio-spdif", ""), 0);

            // Confirm custom PEQ (with shelves + HPF) & GraphicEQ (firequalizer) play cleanly
            let peq = crate::eq::parse_eq_profile_text(
                "Preamp: -4.0 dB\nFilter 1: ON LSC Fc 105 Hz Gain 4.0 dB Q 0.70\nFilter 2: ON PK Fc 1000 Hz Gain -2.0 dB Q 1.40\nFilter 3: ON HSC Fc 8000 Hz Gain 2.5 dB Q 0.70\n",
                "TestPEQ",
            )
            .unwrap()
            .remove(0);
            let peq_af = compose_initial_af(
                LoudnessNormMode::TrackLufs,
                Some(3.5),
                Some(0.89125),
                peq.to_lavfi_graph().as_deref(),
                None,
            );
            assert!(peq_af.contains("@eq:lavfi=["), "peq_af={}", peq_af);
            assert!(peq_af.contains("@norm:lavfi=[volume@spnorm=volume=3.50dB:precision=float]"), "peq_af={}", peq_af);
            assert!(peq_af.contains("@lim:lavfi=[alimiter=limit=0.89125"), "peq_af={}", peq_af);
            assert_eq!(api.set_prop_str(h, "af", &peq_af), 0);
            for _ in 0..20 {
                let _ = (api.wait_event)(h, 0.01);
            }
            assert!(api.get_prop_i64(h, "audio-out-params/samplerate").is_some());

            let geq = crate::eq::parse_eq_profile_text(
                "GraphicEQ: 20 -0.5; 63 2.0; 250 -1.0; 1000 0.5; 8000 2.5; 16000 1.0",
                "TestGEQ",
            )
            .unwrap()
            .remove(0);
            let geq_af = compose_initial_af(
                LoudnessNormMode::Off,
                None,
                None,
                geq.to_lavfi_graph().as_deref(),
                None,
            );
            assert_eq!(api.set_prop_str(h, "af", &geq_af), 0);
            for _ in 0..20 {
                let _ = (api.wait_event)(h, 0.01);
            }
            assert!(api.get_prop_i64(h, "audio-out-params/samplerate").is_some());

            // Confirm Dynamic dynaudnorm uses boundary mode b=1 (immediate first-frame leveling, no 100ms loud transient)
            let dyn_af = compose_initial_af(LoudnessNormMode::Dynamic, None, None, None, None);
            assert!(dyn_af.contains("dynaudnorm=") && dyn_af.contains(":b=1]"), "dyn_af={}", dyn_af);
            assert_eq!(api.set_prop_str(h, "af", &dyn_af), 0);
            for _ in 0..20 {
                let _ = (api.wait_event)(h, 0.01);
            }
            assert!(api.get_prop_i64(h, "audio-out-params/samplerate").is_some());

            // Confirm audio-wait-open & native `volume-gain` dB property (zero-click Track-LUFS without af rebuild)
            assert_eq!(api.set_prop_str(h, "audio-wait-open", "0.15"), 0);
            assert_eq!(api.set_prop_f64(h, "volume-gain", -6.5), 0);
            let vg = api.get_prop_f64(h, "volume-gain").expect("volume-gain readable");
            assert!((vg - (-6.5)).abs() < 0.01, "expected volume-gain=-6.5, got {}", vg);
            assert_eq!(api.set_prop_f64(h, "volume-gain", 10.0), 0);
            let vg_pos = api.get_prop_f64(h, "volume-gain").expect("positive volume-gain readable");
            assert!((vg_pos - 10.0).abs() < 0.01, "expected volume-gain=+10.0, got {}", vg_pos);
            assert_eq!(api.set_prop_f64(h, "volume-gain", 0.0), 0);

            // Confirm pre-load sample-rate probe detects WAV sample rate in <1ms so IntegerMultiple needs zero ao-reload
            let preload = crate::metadata::read_audio_preload_info_quick(&wav);
            assert_eq!(preload.sample_rate, Some(44_100));

            // Simulate exact startup sequence with IntegerMultiple + TrackLufs:
            // pre-load plan and post-FileLoaded plan must match identically (zero `ao-reload`!)
            let mut ucfg = AppConfig::default();
            ucfg.audio_upsample_mode = AudioUpsampleMode::IntegerMultiple;
            ucfg.audio_upsample_max_rate = crate::config::AudioUpsampleMaxRate::K192;
            ucfg.set_loudness_norm_mode(LoudnessNormMode::TrackLufs);
            let plan_pre = compute_effective_audio_plan(&ucfg, false, false, false, preload.sample_rate);
            let plan_post = compute_effective_audio_plan(&ucfg, false, false, false, Some(44_100));
            assert_eq!(plan_pre.audio_samplerate, 176_400);
            assert_eq!(plan_pre, plan_post, "IntegerMultiple plan must be identical before & after FileLoaded");

            (api.terminate_destroy)(h);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
