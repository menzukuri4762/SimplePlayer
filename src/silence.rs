use crate::mpv_ffi::*;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const WM_APP_SILENCE_READY: u32 = 0x8000 + 110;

const SCAN_SAMPLE_RATE: usize = 8_000;
const LUFS_SAMPLE_RATE: usize = 48_000;
const LUFS_MAX_DURATION_SEC: f64 = 300.0; // Cap full-track LUFS scan at 5 min (covers standard songs completely, prevents huge temp files on movies)
const MAX_CACHE_ENTRIES: usize = 64;
const HEAD_TAIL_WINDOW_SEC: f64 = 35.0;
const TWO_PASS_MIN_DURATION_SEC: f64 = 80.0;
const SAFETY_PAD_SEC: f64 = 0.05;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SilenceBounds {
    pub trim_start: Option<f64>,
    pub trim_end: Option<f64>,
    pub duration: f64,
    pub integrated_lufs: Option<f64>,
    pub sample_peak_dbfs: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SilenceCacheKey {
    pub path: PathBuf,
    pub threshold_db: i32,
    pub min_ms: u32,
    pub want_silence: bool,
    pub want_loudness: bool,
}

#[derive(Debug, Clone)]
pub struct SilenceResult {
    pub generation: u64,
    pub bounds: SilenceBounds,
}

#[derive(Debug, Clone)]
struct SilenceJob {
    generation: u64,
    key: SilenceCacheKey,
    notify_ui: bool,
}

/// Computes safe fixed track gain (dB) to normalize `measured_lufs` to `target_lufs`.
/// When `limiter_enabled` is false, protects against clipping using `sample_peak_dbfs`.
pub fn compute_track_lufs_gain_db(
    measured_lufs: f64,
    sample_peak_dbfs: Option<f64>,
    target_lufs: f64,
    limiter_enabled: bool,
) -> f64 {
    if !measured_lufs.is_finite() || !target_lufs.is_finite() || measured_lufs < -65.0 {
        return 0.0;
    }
    let mut gain = target_lufs.clamp(-30.0, -6.0) - measured_lufs;
    if !limiter_enabled {
        if let Some(peak) = sample_peak_dbfs.filter(|p| p.is_finite()) {
            let max_safe = -0.5 - peak;
            if gain > max_safe {
                gain = max_safe;
            }
        }
    }
    gain.clamp(-18.0, 12.0)
}

/// Resolves initial Track-LUFS gain from fast embedded ReplayGain/R128 tags before playback.
/// Returns `(initial_gain_db, needs_background_peak_scan)`.
/// When `rg_peak` is missing, limiter is OFF, and the requested boost is positive (`> 0.0 dB`),
/// clamps initial gain to `0.0 dB` to prevent unverified clipping and requests background
/// `SilenceWorker` peak measurement so the peak-safe gain (`<= -0.5 - sample_peak_dbfs`) can be
/// applied once ready.
pub fn resolve_quick_rg_track_lufs(
    rg_lufs: f64,
    rg_peak: Option<f64>,
    target_lufs: f64,
    limiter_enabled: bool,
) -> (f64, bool) {
    let raw_gain = compute_track_lufs_gain_db(rg_lufs, rg_peak, target_lufs, limiter_enabled);
    if !limiter_enabled && rg_peak.is_none() && raw_gain > 0.0 {
        (0.0, true)
    } else {
        (raw_gain, false)
    }
}

/// Streaming O(1)-memory silence scanner operating on 10 ms RMS windows.
/// Tracks only the first and last audible window indices so mid-track rests are never cut
/// and no large sample Vec needs to be allocated.
struct StreamingSilenceScanner {
    sample_rate: usize,
    channels: usize,
    window_frames: usize,
    threshold_db: f64,
    min_silence_sec: f64,
    cur_frames: usize,
    cur_sum_sq: f64,
    total_windows: usize,
    first_audible: Option<usize>,
    last_audible: Option<usize>,
}

impl StreamingSilenceScanner {
    fn new(sample_rate: usize, channels: usize, threshold_db: f64, min_silence_sec: f64) -> Self {
        let sr = sample_rate.max(1_000);
        let window_frames = (sr / 100).max(1); // 10 ms
        Self {
            sample_rate: sr,
            channels: channels.max(1),
            window_frames,
            threshold_db,
            min_silence_sec,
            cur_frames: 0,
            cur_sum_sq: 0.0,
            total_windows: 0,
            first_audible: None,
            last_audible: None,
        }
    }

    #[inline]
    fn push_frame_energy(&mut self, mean_sq: f64) {
        self.cur_sum_sq += mean_sq;
        self.cur_frames += 1;
        if self.cur_frames >= self.window_frames {
            let rms = (self.cur_sum_sq / self.cur_frames as f64).sqrt();
            let db = if rms <= 1e-6 { -120.0 } else { 20.0 * rms.log10() };
            if db > self.threshold_db {
                if self.first_audible.is_none() {
                    self.first_audible = Some(self.total_windows);
                }
                self.last_audible = Some(self.total_windows);
            }
            self.total_windows += 1;
            self.cur_frames = 0;
            self.cur_sum_sq = 0.0;
        }
    }

    #[inline]
    fn push_mono(&mut self, s: i16) {
        let f = s as f64 / 32768.0;
        self.push_frame_energy(f * f);
    }

    #[inline]
    fn push_stereo(&mut self, l: i16, r: i16) {
        let fl = l as f64 / 32768.0;
        let fr = r as f64 / 32768.0;
        self.push_frame_energy(0.5 * (fl * fl + fr * fr));
    }

    fn decoded_sec(&self) -> f64 {
        let total_frames = self.total_windows * self.window_frames + self.cur_frames;
        total_frames as f64 / self.sample_rate as f64
    }

    fn finish_leading(&self) -> Option<f64> {
        let first = self.first_audible?;
        let lead_sec = (first * self.window_frames) as f64 / self.sample_rate as f64;
        if lead_sec >= self.min_silence_sec {
            let target = (lead_sec - SAFETY_PAD_SEC).max(0.0);
            if target >= 0.08 {
                return Some(target);
            }
        }
        None
    }

    fn finish_trailing_offset(&self) -> Option<f64> {
        let last = self.last_audible?;
        let total_dur = self.decoded_sec();
        let audible_end = ((last + 1) * self.window_frames) as f64 / self.sample_rate as f64;
        let trailing_sec = (total_dur - audible_end).max(0.0);
        if trailing_sec >= self.min_silence_sec {
            let target = (audible_end + SAFETY_PAD_SEC).min(total_dur - 0.05);
            if total_dur - target >= 0.10 {
                return Some(target);
            }
        }
        None
    }

    #[allow(dead_code)]
    fn channels(&self) -> usize {
        self.channels
    }
}

/// Scans decoded mono s16 PCM samples for leading silence only (strictly preserves mid-track rests).
#[cfg(test)]
pub fn detect_leading_silence_sec(
    samples: &[i16],
    sample_rate: usize,
    threshold_db: f64,
    min_silence_sec: f64,
) -> Option<f64> {
    let mut sc = StreamingSilenceScanner::new(sample_rate, 1, threshold_db, min_silence_sec);
    for &s in samples {
        sc.push_mono(s);
    }
    sc.finish_leading()
}

/// Scans decoded mono s16 PCM samples for trailing silence only (returns audible end offset in seconds).
#[cfg(test)]
pub fn detect_trailing_silence_offset_sec(
    samples: &[i16],
    sample_rate: usize,
    threshold_db: f64,
    min_silence_sec: f64,
) -> Option<f64> {
    let mut sc = StreamingSilenceScanner::new(sample_rate, 1, threshold_db, min_silence_sec);
    for &s in samples {
        sc.push_mono(s);
    }
    sc.finish_trailing_offset()
}

/// ITU-R BS.1770-4 / EBU R128 compliant 48 kHz stereo K-weighted Integrated Loudness (LUFS)
/// and sample-peak analyzer using streaming 100 ms sub-blocks (400 ms sliding window, 75% overlap).
struct BiquadState {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl BiquadState {
    fn new(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        Self { b0, b1, b2, a1, a2, z1: 0.0, z2: 0.0 }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

pub struct LufsAnalyzer48k {
    // Stage 1: ITU-R BS.1770-4 Pre-filter (high shelf @ 48 kHz)
    s1_l: BiquadState,
    s1_r: BiquadState,
    // Stage 2: ITU-R BS.1770-4 RLB high-pass (@ 48 kHz)
    s2_l: BiquadState,
    s2_r: BiquadState,
    // 100 ms step accumulation (4,800 frames @ 48 kHz); 4 consecutive steps = 400 ms gating block
    step_frames: usize,
    cur_frames: usize,
    cur_sum_sq: f64,
    ring: [f64; 4],
    ring_filled: usize,
    ring_idx: usize,
    block_powers: Vec<f64>,
    max_abs_sample: f64,
}

impl LufsAnalyzer48k {
    pub fn new() -> Self {
        let mk_s1 = || {
            BiquadState::new(
                1.53512485958697,
                -2.69169618940638,
                1.19839281085285,
                -1.69065929318241,
                0.73248077421585,
            )
        };
        let mk_s2 = || {
            BiquadState::new(
                1.0,
                -2.0,
                1.0,
                -1.99004745483398,
                0.99007225036621,
            )
        };
        Self {
            s1_l: mk_s1(),
            s1_r: mk_s1(),
            s2_l: mk_s2(),
            s2_r: mk_s2(),
            step_frames: LUFS_SAMPLE_RATE / 10, // 4,800 frames = 100 ms
            cur_frames: 0,
            cur_sum_sq: 0.0,
            ring: [0.0; 4],
            ring_filled: 0,
            ring_idx: 0,
            block_powers: Vec::with_capacity(2048),
            max_abs_sample: 0.0,
        }
    }

    #[inline]
    pub fn push_stereo(&mut self, l: i16, r: i16) {
        let xl = l as f64 / 32768.0;
        let xr = r as f64 / 32768.0;
        let al = xl.abs();
        let ar = xr.abs();
        if al > self.max_abs_sample {
            self.max_abs_sample = al;
        }
        if ar > self.max_abs_sample {
            self.max_abs_sample = ar;
        }
        let yl = self.s2_l.process(self.s1_l.process(xl));
        let yr = self.s2_r.process(self.s1_r.process(xr));
        // Stereo channel weights: G_L = 1.0, G_R = 1.0
        self.cur_sum_sq += yl * yl + yr * yr;
        self.cur_frames += 1;
        if self.cur_frames >= self.step_frames {
            let step_mean = self.cur_sum_sq / self.step_frames as f64;
            self.ring[self.ring_idx] = step_mean;
            self.ring_idx = (self.ring_idx + 1) & 3;
            if self.ring_filled < 4 {
                self.ring_filled += 1;
            }
            if self.ring_filled == 4 {
                let block_z = 0.25 * (self.ring[0] + self.ring[1] + self.ring[2] + self.ring[3]);
                self.block_powers.push(block_z);
            }
            self.cur_frames = 0;
            self.cur_sum_sq = 0.0;
        }
    }

    pub fn finish(&self) -> (Option<f64>, Option<f64>) {
        let peak_db = if self.max_abs_sample > 1e-6 {
            Some(20.0 * self.max_abs_sample.log10())
        } else {
            None
        };
        if self.block_powers.is_empty() {
            return (None, peak_db);
        }
        // Absolute gate: > -70 LUFS => z > 10^((-70 + 0.691)/10)
        let abs_thresh = 10.0_f64.powf((-70.0 + 0.691) / 10.0);
        let mut abs_sum = 0.0_f64;
        let mut abs_cnt = 0usize;
        for &z in &self.block_powers {
            if z > abs_thresh {
                abs_sum += z;
                abs_cnt += 1;
            }
        }
        if abs_cnt == 0 {
            return (None, peak_db);
        }
        let ungated_mean = abs_sum / abs_cnt as f64;
        let gamma_r_lufs = -0.691 + 10.0 * ungated_mean.log10() - 10.0;
        let rel_thresh = 10.0_f64.powf((gamma_r_lufs + 0.691) / 10.0);

        let mut rel_sum = 0.0_f64;
        let mut rel_cnt = 0usize;
        for &z in &self.block_powers {
            if z > abs_thresh && z > rel_thresh {
                rel_sum += z;
                rel_cnt += 1;
            }
        }
        if rel_cnt == 0 {
            return (Some(-0.691 + 10.0 * ungated_mean.log10()), peak_db);
        }
        let gated_mean = rel_sum / rel_cnt as f64;
        let integrated = -0.691 + 10.0 * gated_mean.log10();
        if integrated.is_finite() {
            (Some(integrated), peak_db)
        } else {
            (None, peak_db)
        }
    }
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct SharedState {
    queue: VecDeque<SilenceJob>,
    /// Currently executing background job: `(key, Option<ui_generation_to_notify>)`.
    /// Prevents duplicate decoding when `request` or `request_and_wait_bounded` arrives while a job is in flight.
    in_flight: Option<(SilenceCacheKey, Option<u64>)>,
    cache: HashMap<SilenceCacheKey, SilenceBounds>,
    cache_order: VecDeque<SilenceCacheKey>,
    latest_ready: Option<SilenceResult>,
    failed_gen: Option<u64>,
    shutdown: bool,
    worker_done: bool,
}

pub struct SilenceWorker {
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl SilenceWorker {
    pub fn new(api: Arc<MpvApi>, notify_hwnd: HWND) -> Self {
        let shared = Arc::new((
            Mutex::new(SharedState {
                queue: VecDeque::new(),
                in_flight: None,
                cache: HashMap::new(),
                cache_order: VecDeque::new(),
                latest_ready: None,
                failed_gen: None,
                shutdown: false,
                worker_done: false,
            }),
            Condvar::new(),
        ));
        let shared_bg = Arc::clone(&shared);
        let raw_hwnd = notify_hwnd.0 as isize;
        let handle = thread::spawn(move || {
            worker_loop(api, shared_bg, raw_hwnd);
        });
        Self {
            shared,
            thread: Some(handle),
        }
    }

    /// Pure read-only 0ms cache lookup (never enqueues background decode work).
    pub fn lookup_cache(&self, key: &SilenceCacheKey) -> Option<SilenceBounds> {
        let (lock, _) = &*self.shared;
        let g = lock.lock().ok()?;
        if g.shutdown {
            return None;
        }
        g.cache.get(key).copied()
    }

    /// Requests background silence and/or loudness analysis. Returns `Some(bounds)` immediately on cache hit
    /// (avoiding TOCTOU misses against concurrent prefetch), or queues background work and returns `None`.
    pub fn request(&self, generation: u64, key: SilenceCacheKey, notify_ui: bool) -> Option<SilenceBounds> {
        let (lock, cv) = &*self.shared;
        if let Ok(mut g) = lock.lock() {
            if g.shutdown {
                return None;
            }
            if let Some(&bounds) = g.cache.get(&key) {
                return Some(bounds);
            }
            if let Some((ref cur_key, ref mut cur_notify)) = g.in_flight {
                if cur_key == &key {
                    if notify_ui {
                        *cur_notify = Some(generation);
                        g.queue.retain(|j| !j.notify_ui && j.key != key);
                    }
                    return None;
                }
            }
            if notify_ui {
                g.queue.retain(|j| !j.notify_ui && j.key != key);
                g.queue.push_front(SilenceJob {
                    generation,
                    key,
                    notify_ui: true,
                });
            } else if !g.queue.iter().any(|j| j.key == key) && g.queue.len() < 4 {
                g.queue.push_back(SilenceJob {
                    generation,
                    key,
                    notify_ui: false,
                });
            }
            cv.notify_one();
        }
        None
    }

    /// Requests background silence and/or loudness analysis and optionally waits up to `max_wait_ms`
    /// for completion so pre-load Track-LUFS gain can be applied at 0 ms playback start.
    pub fn request_and_wait_bounded(
        &self,
        generation: u64,
        key: SilenceCacheKey,
        max_wait_ms: u64,
    ) -> Option<SilenceBounds> {
        let (lock, cv) = &*self.shared;
        let Ok(mut g) = lock.lock() else { return None };
        if g.shutdown {
            return None;
        }
        if let Some(&bounds) = g.cache.get(&key) {
            return Some(bounds);
        }
        g.failed_gen = None;
        let already_in_flight = if let Some((ref cur_key, ref mut cur_notify)) = g.in_flight {
            if cur_key == &key {
                *cur_notify = Some(generation);
                true
            } else {
                false
            }
        } else {
            false
        };
        g.queue.retain(|j| !j.notify_ui && j.key != key);
        if !already_in_flight {
            g.queue.push_front(SilenceJob {
                generation,
                key: key.clone(),
                notify_ui: true,
            });
            cv.notify_all();
        }
        if max_wait_ms == 0 {
            return None;
        }
        let deadline = Instant::now() + Duration::from_millis(max_wait_ms);
        loop {
            if let Some(&bounds) = g.cache.get(&key) {
                if g.latest_ready.as_ref().map(|r| r.generation == generation).unwrap_or(false) {
                    g.latest_ready = None;
                }
                return Some(bounds);
            }
            if g.shutdown || g.failed_gen == Some(generation) {
                return None;
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return None;
            }
            match cv.wait_timeout(g, rem) {
                Ok((ng, _)) => g = ng,
                Err(_) => return None,
            }
        }
    }

    pub fn take_result(&self) -> Option<SilenceResult> {
        let (lock, _) = &*self.shared;
        lock.lock().ok()?.latest_ready.take()
    }

    pub fn begin_shutdown(&self) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut g) = lock.lock() {
            g.shutdown = true;
            g.queue.clear();
            cv.notify_all();
        }
    }

    pub fn shutdown_bounded(&mut self, timeout_ms: u64) {
        self.begin_shutdown();
        let (lock, cv) = &*self.shared;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        if let Ok(mut g) = lock.lock() {
            while !g.worker_done {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let wait = deadline.saturating_duration_since(now);
                match cv.wait_timeout(g, wait) {
                    Ok((ng, _)) => g = ng,
                    Err(_) => return,
                }
            }
            if g.worker_done {
                drop(g);
                if let Some(h) = self.thread.take() {
                    let _ = h.join();
                }
            }
        }
    }
}

impl Drop for SilenceWorker {
    fn drop(&mut self) {
        self.shutdown_bounded(500);
    }
}

struct DoneGuard {
    shared: Arc<(Mutex<SharedState>, Condvar)>,
}

impl Drop for DoneGuard {
    fn drop(&mut self) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut g) = lock.lock() {
            g.in_flight = None;
            g.worker_done = true;
            cv.notify_all();
        }
    }
}

fn worker_loop(api: Arc<MpvApi>, shared: Arc<(Mutex<SharedState>, Condvar)>, raw_hwnd: isize) {
    let _done_guard = DoneGuard {
        shared: Arc::clone(&shared),
    };

    'worker: loop {
        let popped = {
            let (lock, cv) = &*shared;
            let Ok(mut g) = lock.lock() else { break 'worker };
            while g.queue.is_empty() && !g.shutdown {
                match cv.wait(g) {
                    Ok(ng) => g = ng,
                    Err(_) => break 'worker,
                }
            }
            if g.shutdown {
                break 'worker;
            }
            if let Some(job) = g.queue.pop_front() {
                if let Some(&b) = g.cache.get(&job.key) {
                    let should_notify = if job.notify_ui {
                        g.latest_ready = Some(SilenceResult {
                            generation: job.generation,
                            bounds: b,
                        });
                        true
                    } else {
                        false
                    };
                    cv.notify_all();
                    Some(Err(should_notify))
                } else {
                    g.in_flight = Some((
                        job.key.clone(),
                        if job.notify_ui { Some(job.generation) } else { None },
                    ));
                    Some(Ok(job))
                }
            } else {
                None
            }
        };
        let job = match popped {
            Some(Ok(j)) => j,
            Some(Err(should_notify)) => {
                if should_notify && raw_hwnd != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            HWND(raw_hwnd as *mut c_void),
                            WM_APP_SILENCE_READY,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
                continue;
            }
            None => continue,
        };

        let bounds = analyze_file_audio(&api, &job.key, &shared);

        let notify_now = {
            let (lock, cv) = &*shared;
            if let Ok(mut g) = lock.lock() {
                let cur_flight = g.in_flight.take();
                let eff_notify_gen = cur_flight
                    .and_then(|(_, ng)| ng)
                    .or(if job.notify_ui { Some(job.generation) } else { None });
                if g.shutdown {
                    break 'worker;
                }
                let res = if let Some(b) = bounds {
                    if !g.cache.contains_key(&job.key) {
                        while g.cache_order.len() >= MAX_CACHE_ENTRIES {
                            if let Some(old) = g.cache_order.pop_front() {
                                g.cache.remove(&old);
                            }
                        }
                        g.cache_order.push_back(job.key.clone());
                    }
                    g.cache.insert(job.key.clone(), b);
                    if let Some(ngen) = eff_notify_gen {
                        g.latest_ready = Some(SilenceResult {
                            generation: ngen,
                            bounds: b,
                        });
                        true
                    } else {
                        false
                    }
                } else {
                    if let Some(ngen) = eff_notify_gen {
                        g.failed_gen = Some(ngen);
                    }
                    false
                };
                cv.notify_all();
                res
            } else {
                false
            }
        };

        if notify_now && raw_hwnd != 0 {
            unsafe {
                let _ = PostMessageW(
                    HWND(raw_hwnd as *mut c_void),
                    WM_APP_SILENCE_READY,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
}

fn is_shutdown(shared: &Arc<(Mutex<SharedState>, Condvar)>) -> bool {
    let (lock, _) = &**shared;
    lock.lock().map(|g| g.shutdown).unwrap_or(true)
}

/// Decodes `[start_sec, end_sec]` via an isolated race-free `ao=pcm` libmpv instance to a temporary
/// raw PCM file and invokes `on_file` while the temp file guard keeps cleanup deterministic.
fn decode_to_temp_pcm<T, F>(
    api: &MpvApi,
    path: &Path,
    sample_rate: usize,
    channels: &str,
    start_sec: Option<f64>,
    end_sec: Option<f64>,
    timeout_secs: u64,
    shared: &Arc<(Mutex<SharedState>, Condvar)>,
    on_file: F,
) -> Option<(Option<f64>, T)>
where
    F: FnOnce(&Path) -> Option<T>,
{
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = std::env::temp_dir().join(format!(
        "sp_aud_{}_{}.raw",
        std::process::id(),
        seq
    ));
    let _guard = TempFileGuard(tmp_path.clone());

    let handle = unsafe { (api.create)() };
    if handle.is_null() {
        return None;
    }

    let tmp_str = tmp_path.to_string_lossy().into_owned();
    let path_str = path.to_string_lossy().into_owned();
    let mut file_duration: Option<f64> = None;
    let mut ok_eof = false;

    unsafe {
        api.set_opt_str(handle, "config", "no");
        api.set_opt_str(handle, "load-scripts", "no");
        api.set_opt_str(handle, "ytdl", "no");
        api.set_opt_str(handle, "load-unsafe-playlists", "no");
        api.set_opt_str(handle, "demuxer-lavf-o", "protocol_whitelist=file,pipe,memory");
        api.set_opt_str(handle, "ao", "pcm");
        api.set_opt_str(handle, "ao-pcm-waveheader", "no");
        api.set_opt_str(handle, "ao-pcm-file", &tmp_str);
        api.set_opt_str(handle, "vo", "null");
        api.set_opt_str(handle, "vid", "no");
        api.set_opt_str(handle, "hr-seek", "yes");
        api.set_opt_str(handle, "audio-samplerate", &sample_rate.to_string());
        api.set_opt_str(handle, "audio-channels", channels);
        api.set_opt_str(handle, "audio-format", "s16");
        api.set_opt_str(handle, "idle", "yes");
        api.set_opt_str(handle, "keep-open", "no");
        if let Some(st) = start_sec {
            api.set_opt_str(handle, "start", &format!("{:.3}", st.max(0.0)));
        }
        if let Some(en) = end_sec {
            api.set_opt_str(handle, "end", &format!("{:.3}", en.max(0.1)));
        }
        if (api.initialize)(handle) < 0 {
            (api.terminate_destroy)(handle);
            return None;
        }
        if api.cmd(handle, &["loadfile", &path_str, "replace"]) < 0 {
            (api.terminate_destroy)(handle);
            return None;
        }

        let deadline = Instant::now() + Duration::from_secs(timeout_secs);
        loop {
            if Instant::now() >= deadline || is_shutdown(shared) {
                break;
            }
            let ev_ptr = (api.wait_event)(handle, 0.03);
            if ev_ptr.is_null() {
                break;
            }
            let ev = &*ev_ptr;
            match ev.event_id {
                MPV_EVENT_NONE => continue,
                MPV_EVENT_FILE_LOADED => {
                    if let Some(d) = api.get_prop_f64(handle, "duration") {
                        if d.is_finite() && d > 0.0 {
                            file_duration = Some(d);
                        }
                    }
                }
                MPV_EVENT_END_FILE => {
                    if !ev.data.is_null() {
                        let ef = &*(ev.data as *const MpvEventEndFile);
                        ok_eof = ef.reason != MPV_END_FILE_REASON_ERROR;
                    } else {
                        ok_eof = true;
                    }
                    break;
                }
                _ => {}
            }
        }
        // Destroy instance before reading temp PCM file so ao_pcm flushes & closes the OS file handle cleanly.
        (api.terminate_destroy)(handle);
    }

    if !ok_eof {
        return None;
    }
    let res = on_file(&tmp_path)?;
    Some((file_duration, res))
}

fn stream_mono_s16_for_silence(
    pcm_path: &Path,
    sample_rate: usize,
    threshold_db: f64,
    min_sec: f64,
) -> Option<(f64, Option<f64>, Option<f64>)> {
    let f = File::open(pcm_path).ok()?;
    let mut reader = BufReader::with_capacity(64 * 1024, f);
    let mut sc = StreamingSilenceScanner::new(sample_rate, 1, threshold_db, min_sec);
    let mut buf = [0u8; 64 * 1024];
    let mut carry: Option<u8> = None;
    loop {
        let n = reader.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        let mut idx = 0usize;
        if let Some(prev) = carry.take() {
            let s = i16::from_le_bytes([prev, buf[0]]);
            sc.push_mono(s);
            idx = 1;
        }
        while idx + 1 < n {
            let s = i16::from_le_bytes([buf[idx], buf[idx + 1]]);
            sc.push_mono(s);
            idx += 2;
        }
        if idx < n {
            carry = Some(buf[idx]);
        }
    }
    Some((sc.decoded_sec(), sc.finish_leading(), sc.finish_trailing_offset()))
}

fn stream_stereo_48k_lufs_and_silence(
    pcm_path: &Path,
    want_silence: bool,
    threshold_db: f64,
    min_sec: f64,
) -> Option<(f64, Option<f64>, Option<f64>, Option<f64>, Option<f64>)> {
    let f = File::open(pcm_path).ok()?;
    let mut reader = BufReader::with_capacity(64 * 1024, f);
    let mut lufs = LufsAnalyzer48k::new();
    let mut sc = want_silence.then(|| StreamingSilenceScanner::new(LUFS_SAMPLE_RATE, 2, threshold_db, min_sec));
    let mut buf = [0u8; 64 * 1024];
    let mut rem = [0u8; 4];
    let mut rem_len = 0usize;
    let mut total_frames = 0usize;

    loop {
        let n = reader.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        let mut idx = 0usize;
        if rem_len > 0 {
            let need = 4 - rem_len;
            if n < need {
                rem[rem_len..rem_len + n].copy_from_slice(&buf[..n]);
                rem_len += n;
                continue;
            }
            rem[rem_len..4].copy_from_slice(&buf[..need]);
            let l = i16::from_le_bytes([rem[0], rem[1]]);
            let r = i16::from_le_bytes([rem[2], rem[3]]);
            lufs.push_stereo(l, r);
            if let Some(s) = sc.as_mut() {
                s.push_stereo(l, r);
            }
            total_frames += 1;
            rem_len = 0;
            idx = need;
        }
        while idx + 3 < n {
            let l = i16::from_le_bytes([buf[idx], buf[idx + 1]]);
            let r = i16::from_le_bytes([buf[idx + 2], buf[idx + 3]]);
            lufs.push_stereo(l, r);
            if let Some(s) = sc.as_mut() {
                s.push_stereo(l, r);
            }
            total_frames += 1;
            idx += 4;
        }
        if idx < n {
            rem_len = n - idx;
            rem[..rem_len].copy_from_slice(&buf[idx..n]);
        }
    }

    let decoded_sec = total_frames as f64 / LUFS_SAMPLE_RATE as f64;
    let (integrated, peak) = lufs.finish();
    let (lead, trail) = if let Some(s) = sc {
        (s.finish_leading(), s.finish_trailing_offset())
    } else {
        (None, None)
    };
    Some((decoded_sec, lead, trail, integrated, peak))
}

fn scan_tail_silence_pass2(
    api: &MpvApi,
    path: &Path,
    exact_dur: f64,
    trim_start: Option<f64>,
    thresh: f64,
    min_sec: f64,
    shared: &Arc<(Mutex<SharedState>, Condvar)>,
) -> Option<f64> {
    let tail_start = (exact_dur - HEAD_TAIL_WINDOW_SEC).max(0.0);
    let expected_tail = exact_dur - tail_start;
    let (_d2, (tail_dur, _lead, tail_rel)) = decode_to_temp_pcm(
        api,
        path,
        SCAN_SAMPLE_RATE,
        "mono",
        Some(tail_start),
        None,
        5,
        shared,
        |p| stream_mono_s16_for_silence(p, SCAN_SAMPLE_RATE, thresh, min_sec),
    )?;
    // Guard against VBR/container duration mismatch: skip tail trim if seeked tail diverges > 0.6s
    if (tail_dur - expected_tail).abs() > 0.60 {
        return None;
    }
    tail_rel
        .map(|rel| (tail_start + rel).clamp(0.0, exact_dur - 0.05))
        .filter(|&te| te > trim_start.unwrap_or(0.0) + 0.50 && exact_dur - te >= 0.12)
}

fn analyze_file_audio(
    api: &MpvApi,
    key: &SilenceCacheKey,
    shared: &Arc<(Mutex<SharedState>, Condvar)>,
) -> Option<SilenceBounds> {
    if !key.path.is_file() || (!key.want_silence && !key.want_loudness) {
        return None;
    }
    let thresh = key.threshold_db.clamp(-80, -20) as f64;
    let min_sec = (key.min_ms.clamp(100, 3000) as f64) / 1000.0;

    if key.want_loudness {
        // Unified single-pass 48 kHz stereo streaming scan: computes ITU-R BS.1770-4 Integrated LUFS,
        // Sample Peak dBFS, and (when requested) leading/trailing silence in one pass with O(1) memory.
        let (file_dur_opt, (decoded_sec, lead_raw, trail_raw, integrated_lufs, sample_peak_dbfs)) =
            decode_to_temp_pcm(
                api,
                &key.path,
                LUFS_SAMPLE_RATE,
                "stereo",
                None,
                Some(LUFS_MAX_DURATION_SEC),
                12,
                shared,
                |p| stream_stereo_48k_lufs_and_silence(p, key.want_silence, thresh, min_sec),
            )?;
        let duration = file_dur_opt.unwrap_or(decoded_sec).max(0.0);
        if !duration.is_finite() || duration <= 0.5 {
            return Some(SilenceBounds {
                trim_start: None,
                trim_end: None,
                duration,
                integrated_lufs,
                sample_peak_dbfs,
            });
        }

        let (trim_start, trim_end) = if key.want_silence && duration > 1.0 {
            let ts = lead_raw.filter(|&t| t < duration - 0.60);
            let te = if let Some(exact_dur) = file_dur_opt {
                if exact_dur <= LUFS_MAX_DURATION_SEC - 0.25 {
                    trail_raw.filter(|&t| t > ts.unwrap_or(0.0) + 0.50 && t < exact_dur - 0.10)
                } else {
                    scan_tail_silence_pass2(api, &key.path, exact_dur, ts, thresh, min_sec, shared)
                }
            } else {
                None
            };
            (ts, te)
        } else {
            (None, None)
        };

        return Some(SilenceBounds {
            trim_start,
            trim_end,
            duration,
            integrated_lufs,
            sample_peak_dbfs,
        });
    }

    // Silence-only fast path: 8 kHz mono s16, 2-pass for tracks > 80s
    let (file_dur_opt, (head_decoded_sec, lead_raw, trail_raw)) = decode_to_temp_pcm(
        api,
        &key.path,
        SCAN_SAMPLE_RATE,
        "mono",
        None,
        Some(TWO_PASS_MIN_DURATION_SEC),
        5,
        shared,
        |p| stream_mono_s16_for_silence(p, SCAN_SAMPLE_RATE, thresh, min_sec),
    )?;
    let duration = file_dur_opt.unwrap_or(head_decoded_sec);
    if !duration.is_finite() || duration <= 1.0 {
        return Some(SilenceBounds {
            trim_start: None,
            trim_end: None,
            duration: duration.max(0.0),
            integrated_lufs: None,
            sample_peak_dbfs: None,
        });
    }

    let trim_start = lead_raw.filter(|&ts| ts < duration - 0.60);
    let trim_end = if let Some(exact_dur) = file_dur_opt {
        if exact_dur <= TWO_PASS_MIN_DURATION_SEC - 0.25 {
            trail_raw.filter(|&te| te > trim_start.unwrap_or(0.0) + 0.50 && te < exact_dur - 0.10)
        } else {
            scan_tail_silence_pass2(api, &key.path, exact_dur, trim_start, thresh, min_sec, shared)
        }
    } else {
        None
    };

    Some(SilenceBounds {
        trim_start,
        trim_end,
        duration,
        integrated_lufs: None,
        sample_peak_dbfs: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rms_scanner_skips_head_and_tail_but_preserves_mid_track_silence() {
        let sr = SCAN_SAMPLE_RATE;
        let mut pcm: Vec<i16> = Vec::new();
        pcm.resize((sr as f64 * 1.2) as usize, 0);
        for i in 0..(sr * 2) {
            pcm.push(((i as f64 * 440.0 * std::f64::consts::TAU / sr as f64).sin() * 14000.0) as i16);
        }
        pcm.resize(pcm.len() + (sr as f64 * 2.5) as usize, 0);
        for i in 0..(sr * 2) {
            pcm.push(((i as f64 * 440.0 * std::f64::consts::TAU / sr as f64).sin() * 14000.0) as i16);
        }
        pcm.resize(pcm.len() + (sr as f64 * 1.8) as usize, 0);

        let ts = detect_leading_silence_sec(&pcm, sr, -50.0, 0.25).expect("leading silence");
        let te = detect_trailing_silence_offset_sec(&pcm, sr, -50.0, 0.25).expect("trailing silence");
        assert!((ts - 1.15).abs() < 0.05, "ts={}", ts);
        assert!((te - 7.75).abs() < 0.05, "te={} (must NOT cut at mid-track pause 3.2s!)", te);

        let all_zero = vec![0i16; sr * 5];
        assert!(detect_leading_silence_sec(&all_zero, sr, -50.0, 0.25).is_none());
        assert!(detect_trailing_silence_offset_sec(&all_zero, sr, -50.0, 0.25).is_none());
    }

    #[test]
    fn lufs_analyzer_matches_bs1770_reference_and_clip_guard() {
        // Stereo 997 Hz sine wave with peak amplitude 0.1259 (-18 dBFS peak -> RMS -21 dBFS per ch -> stereo sum ~ -18.0 LUFS)
        let mut lufs = LufsAnalyzer48k::new();
        let peak_amp = 10.0_f64.powf(-18.0 / 20.0);
        for i in 0..(LUFS_SAMPLE_RATE * 3) {
            let v = (peak_amp * (i as f64 * 997.0 * std::f64::consts::TAU / LUFS_SAMPLE_RATE as f64).sin() * 32767.0).round() as i16;
            lufs.push_stereo(v, v);
        }
        let (integrated, peak) = lufs.finish();
        let int_val = integrated.expect("integrated LUFS");
        let peak_val = peak.expect("sample peak");
        // ITU-R BS.1770-4 standard: K-weighting gain at 997 Hz is +0.691 dB, so dual-channel -18 dBFS peak sine = -18.00 LUFS
        assert!((int_val - (-18.00)).abs() < 0.15, "integrated={:.2}", int_val);
        assert!((peak_val - (-18.0)).abs() < 0.15, "peak={:.2}", peak_val);

        // Clip guard without limiter caps gain so peak does not exceed -0.5 dBFS
        let g_no_lim = compute_track_lufs_gain_db(-24.0, Some(-2.0), -14.0, false);
        assert!((g_no_lim - 1.5).abs() < 0.05, "g_no_lim={:.2}", g_no_lim);
        // With limiter enabled, full +10 dB target boost is allowed (clamped to +12 dB)
        let g_lim = compute_track_lufs_gain_db(-24.0, Some(-2.0), -14.0, true);
        assert!((g_lim - 10.0).abs() < 0.05, "g_lim={:.2}", g_lim);

        // Quick ReplayGain without REPLAYGAIN_TRACK_PEAK:
        // 1. Limiter OFF + positive gain -> clamp initial gain to 0.0 dB & request background peak scan
        let (init_pos, need_scan_pos) = resolve_quick_rg_track_lufs(-22.0, None, -14.0, false);
        assert_eq!(init_pos, 0.0);
        assert!(need_scan_pos, "positive boost without peak tag & limiter must request background peak scan");

        // 2. Limiter OFF + negative gain (attenuation) -> safe immediately, no extra scan needed
        let (init_neg, need_scan_neg) = resolve_quick_rg_track_lufs(-10.0, None, -14.0, false);
        assert!((init_neg - (-4.0)).abs() < 0.05);
        assert!(!need_scan_neg);

        // 3. Limiter ON + positive gain without peak tag -> limiter protects peaks, no scan needed
        let (init_lim, need_scan_lim) = resolve_quick_rg_track_lufs(-22.0, None, -14.0, true);
        assert!((init_lim - 8.0).abs() < 0.05);
        assert!(!need_scan_lim);

        // 4. Limiter OFF + positive gain WITH peak tag -> peak-capped immediately, no scan needed
        let (init_pk, need_scan_pk) = resolve_quick_rg_track_lufs(-22.0, Some(-2.0), -14.0, false);
        assert!((init_pk - 1.5).abs() < 0.05);
        assert!(!need_scan_pk);
    }

    #[test]
    fn live_libmpv_silence_scan_detects_exact_head_and_tail() {
        let Ok(api) = MpvApi::load() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("sp_silence_e2e_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let wav = dir.join("head_tail_silence.wav");

        let sr: u32 = 44_100;
        let head_f = sr;
        let tone_f = sr * 2;
        let tail_f = (sr * 3) / 2;
        let total_f = head_f + tone_f + tail_f;
        let data_bytes = total_f * 4;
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
        buf.resize(44 + (head_f * 4) as usize, 0);
        for i in 0..tone_f {
            let v = ((i as f32 * 440.0 * std::f32::consts::TAU / sr as f32).sin() * 14_000.0) as i16;
            buf.extend_from_slice(&v.to_le_bytes());
            buf.extend_from_slice(&v.to_le_bytes());
        }
        buf.resize(44 + data_bytes as usize, 0);
        fs::write(&wav, &buf).unwrap();

        let dummy_shared = Arc::new((
            Mutex::new(SharedState {
                queue: VecDeque::new(),
                in_flight: None,
                cache: HashMap::new(),
                cache_order: VecDeque::new(),
                latest_ready: None,
                failed_gen: None,
                shutdown: false,
                worker_done: false,
            }),
            Condvar::new(),
        ));
        let key = SilenceCacheKey {
            path: wav.clone(),
            threshold_db: -50,
            min_ms: 250,
            want_silence: true,
            want_loudness: true,
        };
        let bounds = analyze_file_audio(&api, &key, &dummy_shared)
            .expect("unified streaming ao=pcm analyzer should return bounds + LUFS");
        let ts = bounds.trim_start.expect("should detect 1.0s leading silence");
        let te = bounds.trim_end.expect("should detect 1.5s trailing silence");
        let lufs = bounds.integrated_lufs.expect("should compute integrated LUFS");
        let peak = bounds.sample_peak_dbfs.expect("should compute sample peak");
        assert!((ts - 0.95).abs() < 0.08, "trim_start expected ~0.95s, got {}", ts);
        assert!((te - 3.05).abs() < 0.08, "trim_end expected ~3.05s, got {}", te);
        assert!(lufs > -14.0 && lufs < -5.0, "unexpected lufs={:.2}", lufs);
        assert!((peak - (-7.39)).abs() < 0.35, "unexpected peak={:.2}", peak);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn silence_worker_lookup_cache_is_readonly_and_in_flight_deduplicates() {
        let key = SilenceCacheKey {
            path: PathBuf::from("dummy_in_flight.flac"),
            threshold_db: -50,
            min_ms: 250,
            want_silence: true,
            want_loudness: true,
        };
        let shared = Arc::new((
            Mutex::new(SharedState {
                queue: VecDeque::new(),
                in_flight: Some((key.clone(), None)),
                cache: HashMap::new(),
                cache_order: VecDeque::new(),
                latest_ready: None,
                failed_gen: None,
                shutdown: false,
                worker_done: true,
            }),
            Condvar::new(),
        ));
        let worker = SilenceWorker {
            shared: Arc::clone(&shared),
            thread: None,
        };
        // 1. lookup_cache is pure read-only and never enqueues jobs
        assert!(worker.lookup_cache(&key).is_none());
        assert!(shared.0.lock().unwrap().queue.is_empty());

        // 2. request() for an already in-flight key upgrades notify_ui without pushing duplicate job
        assert!(worker.request(42, key.clone(), true).is_none());
        {
            let g = shared.0.lock().unwrap();
            assert!(g.queue.is_empty(), "in-flight key must not be duplicated into queue");
            assert_eq!(g.in_flight.as_ref().and_then(|(_, ng)| *ng), Some(42));
        }

        // 3. request_and_wait_bounded(0) upgrades generation and still does not push duplicate job
        assert!(worker.request_and_wait_bounded(77, key.clone(), 0).is_none());
        {
            let g = shared.0.lock().unwrap();
            assert!(g.queue.is_empty(), "request_and_wait_bounded must not duplicate in-flight key");
            assert_eq!(g.in_flight.as_ref().and_then(|(_, ng)| *ng), Some(77));
        }

        // 4. Once cached, lookup_cache returns bounds in 0ms
        let expected = SilenceBounds {
            trim_start: Some(0.5),
            trim_end: Some(120.0),
            duration: 121.0,
            integrated_lufs: Some(-14.2),
            sample_peak_dbfs: Some(-1.0),
        };
        shared.0.lock().unwrap().cache.insert(key.clone(), expected);
        assert_eq!(worker.lookup_cache(&key), Some(expected));
    }
}
