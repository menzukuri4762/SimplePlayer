use crate::config::AudioVisStyle;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::core::{implement, Interface, GUID, HRESULT, PROPVARIANT};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    eMultimedia, eRender, ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IAgileObject,
    IAgileObject_Impl, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcessId, SetEvent, WaitForSingleObject,
};
use windows::Win32::System::Variant::VT_BLOB;

pub const VIS_BAR_COUNT: usize = 36;
pub const VIS_WAVE_SAMPLES: usize = 128;
const FFT_SIZE: usize = 2048;
const RING_CAP: usize = 4096;
const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const AUDCLNT_BUFFERFLAGS_SILENT: u32 = 0x2;
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
const KSDATAFORMAT_SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);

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

struct LoopbackBuffer {
    samples: VecDeque<f32>,
    sample_rate: u32,
    is_process_scoped: bool,
    last_write: Instant,
}

struct LoopbackCapture {
    pid: u32,
    buf: Arc<Mutex<LoopbackBuffer>>,
    active: Arc<(Mutex<bool>, Condvar)>,
    process_scoped: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    done: Arc<(Mutex<bool>, Condvar)>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl LoopbackCapture {
    fn new(pid: u32, process_scoped_init: bool) -> Self {
        let buf = Arc::new(Mutex::new(LoopbackBuffer {
            samples: VecDeque::with_capacity(RING_CAP),
            sample_rate: 48_000,
            is_process_scoped: false,
            last_write: Instant::now() - Duration::from_secs(5),
        }));
        let active = Arc::new((Mutex::new(false), Condvar::new()));
        let process_scoped = Arc::new(AtomicBool::new(process_scoped_init));
        let shutdown = Arc::new(AtomicBool::new(false));
        let done = Arc::new((Mutex::new(true), Condvar::new()));

        Self {
            pid,
            buf,
            active,
            process_scoped,
            shutdown,
            done,
            thread: Mutex::new(None),
        }
    }

    fn ensure_thread_started(&self) {
        if self.shutdown.load(Ordering::Acquire) {
            return;
        }
        let Ok(mut slot) = self.thread.lock() else {
            return;
        };
        if slot.is_some() {
            return;
        }
        if let Ok(mut d) = self.done.0.lock() {
            *d = false;
        }
        let buf_w = Arc::clone(&self.buf);
        let active_w = Arc::clone(&self.active);
        let proc_w = Arc::clone(&self.process_scoped);
        let shut_w = Arc::clone(&self.shutdown);
        let done_w = Arc::clone(&self.done);
        let pid = self.pid;

        *slot = std::thread::Builder::new()
            .name("sp-loopback".into())
            .spawn(move || {
                let _done = DoneGuard(done_w);
                // MTA is required by ActivateAudioInterfaceAsync (Win10 2004+ Process Loopback)
                // and also works cleanly with standard IMMDeviceEnumerator / IAudioClient.
                let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
                loop {
                    // Sleep cleanly at 0% CPU when visualizer doesn't need real PCM samples
                    {
                        let (lk, cv) = &*active_w;
                        let mut on = match lk.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                        while !*on && !shut_w.load(Ordering::Acquire) {
                            on = match cv.wait(on) {
                                Ok(g) => g,
                                Err(_) => {
                                    if com_ok {
                                        unsafe { CoUninitialize(); }
                                    }
                                    return;
                                }
                            };
                        }
                        if shut_w.load(Ordering::Acquire) {
                            break;
                        }
                    }

                    // Run WASAPI loopback (process-scoped when enabled & supported, with system fallback)
                    run_loopback_session(&buf_w, &active_w.0, &proc_w, pid, &shut_w);
                    if !shut_w.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(80));
                    }
                }
                if com_ok {
                    unsafe { CoUninitialize(); }
                }
            })
            .ok();
        if slot.is_none() {
            if let Ok(mut d) = self.done.0.lock() {
                *d = true;
            }
        }
    }

    fn set_process_scoped(&self, enable: bool) {
        self.process_scoped.store(enable, Ordering::Release);
    }

    fn set_active(&self, enable: bool) {
        if enable {
            self.ensure_thread_started();
        }
        let (lk, cv) = &*self.active;
        if let Ok(mut on) = lk.lock() {
            if *on != enable {
                *on = enable;
                cv.notify_all();
            }
        }
    }

    fn copy_recent(&self, out: &mut [f32; FFT_SIZE]) -> Option<(u32, bool)> {
        let g = self.buf.lock().ok()?;
        let len = g.samples.len();
        if len < FFT_SIZE || g.last_write.elapsed().as_millis() > 250 {
            return None;
        }
        let start = len - FFT_SIZE;
        let (s1, s2) = g.samples.as_slices();
        if start < s1.len() {
            let from_s1 = (s1.len() - start).min(FFT_SIZE);
            out[..from_s1].copy_from_slice(&s1[start..start + from_s1]);
            let rem = FFT_SIZE - from_s1;
            if rem > 0 {
                out[from_s1..].copy_from_slice(&s2[..rem]);
            }
        } else {
            let off2 = start - s1.len();
            out.copy_from_slice(&s2[off2..off2 + FFT_SIZE]);
        }
        Some((g.sample_rate, g.is_process_scoped))
    }

    fn shutdown_bounded(&mut self, timeout_ms: u64) {
        self.shutdown.store(true, Ordering::Release);
        {
            let (lk, cv) = &*self.active;
            if let Ok(mut on) = lk.lock() {
                *on = false;
                cv.notify_all();
            } else {
                cv.notify_all();
            }
        }
        let handle = self.thread.lock().ok().and_then(|mut s| s.take());
        let Some(t) = handle else {
            return;
        };
        let finished = 'wait: {
            let (lk, cv) = &*self.done;
            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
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
        if finished {
            let _ = t.join();
        }
    }
}

impl Drop for LoopbackCapture {
    fn drop(&mut self) {
        self.shutdown_bounded(120);
    }
}

/// ABI-exact stack-backed `VT_BLOB` PROPVARIANT that intentionally skips `PropVariantClear`
/// so stack memory (`AUDIOCLIENT_ACTIVATION_PARAMS`) is never passed to `CoTaskMemFree`.
#[repr(C)]
struct RawPropVariantBlob {
    vt: u16,
    reserved1: u16,
    reserved2: u16,
    reserved3: u16,
    cb_size: u32,
    _pad: u32,
    p_blob_data: *mut u8,
}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct ProcessLoopbackActivationHandler {
    done_event: HANDLE,
}

impl IAgileObject_Impl for ProcessLoopbackActivationHandler_Impl {}

impl IActivateAudioInterfaceCompletionHandler_Impl for ProcessLoopbackActivationHandler_Impl {
    fn ActivateCompleted(
        &self,
        _activateoperation: Option<&IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        unsafe {
            let _ = SetEvent(self.done_event);
        }
        Ok(())
    }
}

/// Attempts Windows 10 2004+ / Windows 11 Process-Scoped WASAPI Loopback capturing only
/// audio produced by `target_pid` (and its child tree). Returns `None` on unsupported OS builds.
unsafe fn activate_process_loopback_client(target_pid: u32) -> Option<IAudioClient> {
    let ev = CreateEventW(None, false, false, None).ok()?;
    let handler: IActivateAudioInterfaceCompletionHandler =
        ProcessLoopbackActivationHandler { done_event: ev }.into();
    let mut act_params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: target_pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    let raw_pv = RawPropVariantBlob {
        vt: VT_BLOB.0,
        reserved1: 0,
        reserved2: 0,
        reserved3: 0,
        cb_size: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
        _pad: 0,
        p_blob_data: &mut act_params as *mut AUDIOCLIENT_ACTIVATION_PARAMS as *mut u8,
    };
    let op = ActivateAudioInterfaceAsync(
        VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        &IAudioClient::IID,
        Some(&raw_pv as *const RawPropVariantBlob as *const PROPVARIANT),
        &handler,
    )
    .ok();
    let client = if let Some(op) = op {
        let wait_rc = WaitForSingleObject(ev, 2000);
        if wait_rc.0 == 0 {
            let mut hr = HRESULT(0);
            let mut unk = None;
            if op.GetActivateResult(&mut hr, &mut unk).is_ok() && hr.is_ok() {
                unk.and_then(|u| u.cast::<IAudioClient>().ok())
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    let _ = CloseHandle(ev);
    client
}

/// Activates and initializes a Windows 10 2004+ / Windows 11 Process-Scoped WASAPI Loopback
/// client using `AUDCLNT_STREAMFLAGS_LOOPBACK` (without `AUTOCONVERTPCM`, which process loopback
/// rejects with `E_INVALIDARG`). Returns `None` if activation or initialization fails so the caller
/// falls back seamlessly to default-endpoint loopback.
unsafe fn try_init_process_loopback(
    target_pid: u32,
) -> Option<(IAudioClient, bool, u16, usize, u32, Option<HANDLE>)> {
    let sr = 48_000u32;
    let channels = 2u16;
    let configs: &[(bool, u16, bool)] = &[
        (true, 32, true),   // 48 kHz stereo float32 + EVENTCALLBACK
        (false, 16, true),  // 48 kHz stereo PCM16 + EVENTCALLBACK (MS ApplicationLoopback sample format)
        (true, 32, false),  // 48 kHz stereo float32 polling
        (false, 16, false), // 48 kHz stereo PCM16 polling
    ];
    for &(is_float, bits, use_event) in configs {
        let client = activate_process_loopback_client(target_pid)?;
        let bytes_per_sample = (bits / 8) as u16;
        let block_align = channels * bytes_per_sample;
        let wfx = WAVEFORMATEX {
            wFormatTag: if is_float { WAVE_FORMAT_IEEE_FLOAT } else { WAVE_FORMAT_PCM },
            nChannels: channels,
            nSamplesPerSec: sr,
            nAvgBytesPerSec: sr * block_align as u32,
            nBlockAlign: block_align,
            wBitsPerSample: bits,
            cbSize: 0,
        };
        let flags = if use_event {
            AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
        } else {
            AUDCLNT_STREAMFLAGS_LOOPBACK
        };
        // Process loopback uses hnsBufferDuration = 0 in Microsoft's ApplicationLoopback reference.
        if client
            .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, &wfx, None)
            .is_ok()
        {
            if use_event {
                if let Ok(ev) = CreateEventW(None, false, false, None) {
                    if client.SetEventHandle(ev).is_ok() {
                        return Some((client, is_float, bits, channels as usize, sr, Some(ev)));
                    }
                    let _ = CloseHandle(ev);
                }
            } else {
                return Some((client, is_float, bits, channels as usize, sr, None));
            }
        }
    }
    None
}

fn run_loopback_session(
    buf: &Mutex<LoopbackBuffer>,
    active_flag: &Mutex<bool>,
    process_scoped: &AtomicBool,
    pid: u32,
    shutdown: &AtomicBool,
) {
    unsafe {
        let want_process = process_scoped.load(Ordering::Acquire);
        let proc_init = if want_process {
            try_init_process_loopback(pid)
        } else {
            None
        };

        let (client, is_float, bits, ch, sample_rate, event_handle, is_proc_active) =
            if let Some((c, flt, b, chn, sr, ev)) = proc_init {
                (c, flt, b, chn, sr, ev, true)
            } else {
            // Standard default-endpoint loopback (used when process loopback is disabled or OS unsupported)
            let Ok(enumerator): Result<IMMDeviceEnumerator, _> =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            else {
                return;
            };
            let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) else {
                return;
            };
            let Ok(client): Result<IAudioClient, _> = device.Activate(CLSCTX_ALL, None) else {
                return;
            };
            let Ok(fmt_ptr) = client.GetMixFormat() else {
                return;
            };
            let fmt = *fmt_ptr;
            let is_float;
            let bits = fmt.wBitsPerSample;
            let ch = fmt.nChannels.max(1) as usize;
            let sample_rate = fmt.nSamplesPerSec.max(8_000);
            if fmt.wFormatTag == WAVE_FORMAT_IEEE_FLOAT {
                is_float = true;
            } else if fmt.wFormatTag == WAVE_FORMAT_PCM {
                is_float = false;
            } else if fmt.wFormatTag == WAVE_FORMAT_EXTENSIBLE && fmt.cbSize >= 22 {
                let ext = *(fmt_ptr as *const WAVEFORMATEXTENSIBLE);
                let sub = ext.SubFormat;
                if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                    is_float = true;
                } else if sub == KSDATAFORMAT_SUBTYPE_PCM {
                    is_float = false;
                } else {
                    CoTaskMemFree(Some(fmt_ptr as *const _));
                    return;
                }
            } else {
                CoTaskMemFree(Some(fmt_ptr as *const _));
                return;
            }
            let supported_fmt = (is_float && bits == 32)
                || (!is_float && (bits == 16 || bits == 24 || bits == 32));
            if !supported_fmt {
                CoTaskMemFree(Some(fmt_ptr as *const _));
                return;
            }

            let mut ev_opt: Option<HANDLE> = None;
            let ev_init_ok = if let Ok(ev) = CreateEventW(None, false, false, None) {
                if client
                    .Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                        400_000,
                        0,
                        fmt_ptr as *const WAVEFORMATEX,
                        None,
                    )
                    .is_ok()
                {
                    if client.SetEventHandle(ev).is_ok() {
                        ev_opt = Some(ev);
                        true
                    } else {
                        let _ = CloseHandle(ev);
                        false
                    }
                } else {
                    let _ = CloseHandle(ev);
                    false
                }
            } else {
                false
            };

            let init_ok = ev_init_ok
                || client
                    .Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        AUDCLNT_STREAMFLAGS_LOOPBACK,
                        400_000,
                        0,
                        fmt_ptr as *const WAVEFORMATEX,
                        None,
                    )
                    .is_ok();
            CoTaskMemFree(Some(fmt_ptr as *const _));
            if !init_ok {
                if let Some(ev) = ev_opt {
                    let _ = CloseHandle(ev);
                }
                return;
            }
            (client, is_float, bits, ch, sample_rate, ev_opt, false)
        };

        let Ok(cap): Result<IAudioCaptureClient, _> = client.GetService() else {
            if let Some(ev) = event_handle {
                let _ = CloseHandle(ev);
            }
            return;
        };
        if client.Start().is_err() {
            if let Some(ev) = event_handle {
                let _ = CloseHandle(ev);
            }
            return;
        }

        let mut tmp_mono = Vec::with_capacity(512);
        while !shutdown.load(Ordering::Acquire) {
            if !active_flag.lock().map(|g| *g).unwrap_or(false)
                || process_scoped.load(Ordering::Acquire) != want_process
            {
                break;
            }
            tmp_mono.clear();
            let mut dev_err = false;
            let mut pkt_frames = match cap.GetNextPacketSize() {
                Ok(n) => n,
                Err(_) => {
                    dev_err = true;
                    0
                }
            };
            while pkt_frames > 0 {
                let mut data_ptr = std::ptr::null_mut();
                let mut frames_read = 0u32;
                let mut flags = 0u32;
                if cap
                    .GetBuffer(&mut data_ptr, &mut frames_read, &mut flags, None, None)
                    .is_err()
                {
                    dev_err = true;
                    break;
                }
                if frames_read > 0 {
                    let bytes_per_sample = (bits / 8) as usize;
                    let total_bytes = (frames_read as usize)
                        .checked_mul(ch)
                        .and_then(|v| v.checked_mul(bytes_per_sample));
                    if (flags & AUDCLNT_BUFFERFLAGS_SILENT) != 0 || data_ptr.is_null() {
                        tmp_mono.extend(std::iter::repeat(0.0_f32).take(frames_read as usize));
                    } else if let Some(total_bytes) = total_bytes {
                        // Read raw bytes and decode via `from_ne_bytes` to avoid unaligned pointer cast UB.
                        let bytes = std::slice::from_raw_parts(data_ptr as *const u8, total_bytes);
                        if is_float && bits == 32 {
                            for frame in bytes.chunks_exact(ch * 4) {
                                let mut sum = 0.0_f32;
                                for c in frame.chunks_exact(4) {
                                    let s = f32::from_ne_bytes([c[0], c[1], c[2], c[3]]);
                                    if s.is_finite() {
                                        sum += s;
                                    }
                                }
                                tmp_mono.push((sum / ch as f32).clamp(-1.0, 1.0));
                            }
                        } else if !is_float && bits == 16 {
                            for frame in bytes.chunks_exact(ch * 2) {
                                let mut sum = 0.0_f32;
                                for c in frame.chunks_exact(2) {
                                    let s = i16::from_ne_bytes([c[0], c[1]]);
                                    sum += s as f32 / 32768.0;
                                }
                                tmp_mono.push((sum / ch as f32).clamp(-1.0, 1.0));
                            }
                        } else if !is_float && bits == 24 {
                            for frame in bytes.chunks_exact(ch * 3) {
                                let mut sum = 0.0_f32;
                                for c in frame.chunks_exact(3) {
                                    let v = (c[0] as i32) | ((c[1] as i32) << 8) | ((c[2] as i8 as i32) << 16);
                                    sum += v as f32 / 8_388_608.0;
                                }
                                tmp_mono.push((sum / ch as f32).clamp(-1.0, 1.0));
                            }
                        } else if !is_float && bits == 32 {
                            for frame in bytes.chunks_exact(ch * 4) {
                                let mut sum = 0.0_f32;
                                for c in frame.chunks_exact(4) {
                                    let s = i32::from_ne_bytes([c[0], c[1], c[2], c[3]]);
                                    sum += s as f32 / 2_147_483_648.0;
                                }
                                tmp_mono.push((sum / ch as f32).clamp(-1.0, 1.0));
                            }
                        }
                    }
                }
                let _ = cap.ReleaseBuffer(frames_read);
                pkt_frames = match cap.GetNextPacketSize() {
                    Ok(n) => n,
                    Err(_) => {
                        dev_err = true;
                        0
                    }
                };
            }
            if !tmp_mono.is_empty() {
                if let Ok(mut g) = buf.lock() {
                    g.sample_rate = sample_rate;
                    g.is_process_scoped = is_proc_active;
                    g.last_write = Instant::now();
                    for &s in &tmp_mono {
                        if g.samples.len() >= RING_CAP {
                            g.samples.pop_front();
                        }
                        g.samples.push_back(s);
                    }
                }
            }
            if dev_err {
                break;
            }
            if let Some(ev) = event_handle {
                let _ = WaitForSingleObject(ev, 30);
            } else {
                std::thread::sleep(Duration::from_millis(16));
            }
        }
        let _ = client.Stop();
        if let Some(ev) = event_handle {
            let _ = CloseHandle(ev);
        }
    }
}

/// Precomputed Hann window, bit-reversal permutation, and exact butterfly twiddle tables
/// for the 2048-point radix-2 FFT (eliminates ~120,000 trig calls/sec during playback).
struct FftPlan {
    hann: [f32; FFT_SIZE],
    bitrev: [u16; FFT_SIZE],
    /// Flat per-stage twiddle arrays; for stage with `half`, offset is `half - 1` and length is `half`.
    twiddle_re: Vec<f32>,
    twiddle_im: Vec<f32>,
}

fn fft_plan() -> &'static FftPlan {
    static PLAN: OnceLock<FftPlan> = OnceLock::new();
    PLAN.get_or_init(|| {
        let mut hann = [0.0_f32; FFT_SIZE];
        let denom = (FFT_SIZE - 1) as f32;
        for (i, slot) in hann.iter_mut().enumerate() {
            *slot = 0.5 * (1.0 - (std::f32::consts::TAU * i as f32 / denom).cos());
        }

        let mut bitrev = [0u16; FFT_SIZE];
        let mut j = 0usize;
        for i in 0..FFT_SIZE {
            bitrev[i] = j as u16;
            let mut bit = FFT_SIZE >> 1;
            while (j & bit) != 0 {
                j ^= bit;
                bit >>= 1;
            }
            j ^= bit;
        }

        let mut twiddle_re = Vec::with_capacity(FFT_SIZE);
        let mut twiddle_im = Vec::with_capacity(FFT_SIZE);
        let mut len = 2usize;
        while len <= FFT_SIZE {
            let half = len >> 1;
            let step = -std::f32::consts::TAU / len as f32;
            for k in 0..half {
                let ang = step * k as f32;
                twiddle_re.push(ang.cos());
                twiddle_im.push(ang.sin());
            }
            len <<= 1;
        }

        FftPlan {
            hann,
            bitrev,
            twiddle_re,
            twiddle_im,
        }
    })
}

/// Dependency-free 2048-point radix-2 Cooley-Tukey FFT magnitude spectrum (`bins 0..1024`)
/// using precomputed Hann window, bit-reversal LUT, and exact twiddle factors.
fn compute_fft_mag(samples: &[f32; FFT_SIZE], out_mag: &mut [f32; FFT_SIZE / 2]) {
    let plan = fft_plan();
    let mut re = [0.0_f32; FFT_SIZE];
    let mut im = [0.0_f32; FFT_SIZE];
    for i in 0..FFT_SIZE {
        let rev = plan.bitrev[i] as usize;
        re[rev] = samples[i] * plan.hann[i];
    }

    let mut len = 2usize;
    while len <= FFT_SIZE {
        let half = len >> 1;
        let tw_off = half - 1;
        let tw_r = &plan.twiddle_re[tw_off..tw_off + half];
        let tw_i = &plan.twiddle_im[tw_off..tw_off + half];
        let mut i = 0usize;
        while i < FFT_SIZE {
            for k in 0..half {
                let wr = tw_r[k];
                let wi = tw_i[k];
                let idx0 = i + k;
                let idx1 = idx0 + half;
                let u_r = re[idx0];
                let u_i = im[idx0];
                let v_r = re[idx1] * wr - im[idx1] * wi;
                let v_i = re[idx1] * wi + im[idx1] * wr;
                re[idx0] = u_r + v_r;
                im[idx0] = u_i + v_i;
                re[idx1] = u_r - v_r;
                im[idx1] = u_i - v_i;
            }
            i += len;
        }
        len <<= 1;
    }

    let scale = 2.0 / FFT_SIZE as f32;
    for i in 0..(FFT_SIZE / 2) {
        out_mag[i] = (re[i] * re[i] + im[i] * im[i]).sqrt() * scale;
    }
}

#[derive(Clone, Copy, Default)]
struct BandSpec {
    sub_bin: bool,
    idx0: u16,
    idx1: u16,
    frac: f32,
    tilt: f32,
}

fn build_band_specs(sample_rate: u32) -> [BandSpec; VIS_BAR_COUNT] {
    let mut specs = [BandSpec::default(); VIS_BAR_COUNT];
    let nyq = (sample_rate as f32 * 0.5).max(8_000.0);
    let max_freq = nyq.min(15_500.0);
    let min_freq = 45.0_f32;
    let bin_hz = sample_rate as f32 / FFT_SIZE as f32;
    let max_bin = (FFT_SIZE / 2 - 1) as f32;
    let ratio = max_freq / min_freq;

    for (i, slot) in specs.iter_mut().enumerate() {
        let f0 = min_freq * ratio.powf(i as f32 / VIS_BAR_COUNT as f32);
        let f1 = min_freq * ratio.powf((i + 1) as f32 / VIS_BAR_COUNT as f32);
        let fc_hz = (f0 * f1).sqrt();
        let tilt = (fc_hz / 250.0).max(0.5).powf(0.32).clamp(0.75, 2.6);
        if f1 - f0 < bin_hz {
            let fc = (fc_hz / bin_hz).clamp(1.0, max_bin);
            let idx0 = fc.floor() as usize;
            let idx1 = (idx0 + 1).min(FFT_SIZE / 2 - 1);
            *slot = BandSpec {
                sub_bin: true,
                idx0: idx0 as u16,
                idx1: idx1 as u16,
                frac: fc - idx0 as f32,
                tilt,
            };
        } else {
            let b0 = ((f0 / bin_hz).floor() as usize).clamp(1, FFT_SIZE / 2 - 1);
            let b1 = ((f1 / bin_hz).ceil() as usize).clamp(b0 + 1, FFT_SIZE / 2);
            *slot = BandSpec {
                sub_bin: false,
                idx0: b0 as u16,
                idx1: b1 as u16,
                frac: 0.0,
                tilt,
            };
        }
    }
    specs
}

pub struct AudioVisualizer {
    meter: Option<IAudioMeterInformation>,
    loopback: LoopbackCapture,
    last_probe: Instant,
    silent_since: Option<Instant>,
    pid: u32,
    history: [f32; VIS_BAR_COUNT],
    pub bars: [f32; VIS_BAR_COUNT],
    pub spectrum: [f32; VIS_BAR_COUNT],
    pub waveform: [f32; VIS_WAVE_SAMPLES],
    pub dummy_fallback_active: bool,
    no_signal_since: Option<Instant>,
    band_sr: u32,
    band_specs: [BandSpec; VIS_BAR_COUNT],
    agc_peak: f32,
    spec_agc: f32,
    phase: f32,
}

impl AudioVisualizer {
    pub fn new(process_loopback: bool) -> Self {
        let pid = unsafe { GetCurrentProcessId() };
        Self {
            meter: None,
            loopback: LoopbackCapture::new(pid, process_loopback),
            last_probe: Instant::now() - Duration::from_secs(5),
            silent_since: None,
            pid,
            history: [0.0; VIS_BAR_COUNT],
            bars: [0.0; VIS_BAR_COUNT],
            spectrum: [0.0; VIS_BAR_COUNT],
            waveform: [0.0; VIS_WAVE_SAMPLES],
            dummy_fallback_active: false,
            no_signal_since: None,
            band_sr: 48_000,
            band_specs: build_band_specs(48_000),
            agc_peak: 0.18,
            spec_agc: 0.08,
            phase: 0.0,
        }
    }

    pub fn set_process_loopback(&self, enabled: bool) {
        self.loopback.set_process_scoped(enabled);
    }

    fn ensure_meter(&mut self) {
        if self.meter.is_some() {
            return;
        }
        if self.last_probe.elapsed().as_millis() < 600 {
            return;
        }
        self.last_probe = Instant::now();
        self.meter = find_self_session_meter(self.pid);
    }

    pub fn set_loopback_needed(&self, needed: bool) {
        self.loopback.set_active(needed);
    }

    pub fn has_visual_energy(&self) -> bool {
        self.bars.iter().any(|&v| v > 0.004)
            || self.spectrum.iter().any(|&v| v > 0.004)
            || self.waveform.iter().any(|&v| v.abs() > 0.004)
    }

    pub fn reset_visual_energy(&mut self) {
        self.loopback.set_active(false);
        self.silent_since = None;
        self.no_signal_since = None;
        self.dummy_fallback_active = false;
        self.history = [0.0; VIS_BAR_COUNT];
        self.bars = [0.0; VIS_BAR_COUNT];
        self.spectrum = [0.0; VIS_BAR_COUNT];
        self.waveform = [0.0; VIS_WAVE_SAMPLES];
    }

    pub fn tick(&mut self, active_playing: bool, style: AudioVisStyle, force_dummy: bool) {
        if !active_playing {
            self.loopback.set_active(false);
            self.silent_since = None;
            self.no_signal_since = None;
            self.shape_peak(0.0, false);
            for i in 0..VIS_BAR_COUNT {
                self.spectrum[i] *= 0.80;
                if self.spectrum[i] < 0.004 {
                    self.spectrum[i] = 0.0;
                }
            }
            for v in &mut self.waveform {
                *v *= 0.76;
                if v.abs() < 0.004 {
                    *v = 0.0;
                }
            }
            if !self.has_visual_energy() {
                self.dummy_fallback_active = false;
            }
            return;
        }

        if force_dummy {
            self.loopback.set_active(false);
            self.dummy_fallback_active = true;
            self.animate_dummy();
            return;
        }

        let need_pcm = matches!(
            style,
            AudioVisStyle::Spectrum | AudioVisStyle::Waveform | AudioVisStyle::MirrorSpectrum
        );
        self.loopback.set_active(need_pcm);

        let mut peak = 0.0_f32;
        self.ensure_meter();
        if let Some(m) = &self.meter {
            match unsafe { m.GetPeakValue() } {
                Ok(v) => {
                    peak = v.clamp(0.0, 1.0);
                    if peak < 0.0005 {
                        let start = *self.silent_since.get_or_insert_with(Instant::now);
                        if start.elapsed().as_secs() >= 2 {
                            self.meter = None;
                            self.silent_since = None;
                        }
                    } else {
                        self.silent_since = None;
                    }
                }
                Err(_) => {
                    self.meter = None;
                    self.silent_since = None;
                }
            }
        }

        // Real 2048-pt FFT spectrum & steepest zero-crossing oscilloscope.
        let mut pcm = [0.0_f32; FFT_SIZE];
        let pcm_res = if need_pcm {
            self.loopback.copy_recent(&mut pcm)
        } else {
            None
        };
        let mut pcm_peak = 0.0_f32;
        if let Some((_, true)) = pcm_res {
            for &s in &pcm[FFT_SIZE - 512..] {
                let a = s.abs();
                if a > pcm_peak {
                    pcm_peak = a;
                }
            }
            if pcm_peak > peak {
                peak = pcm_peak;
            }
        }

        let self_audible = peak >= 0.0008;
        let use_pcm_sr = match pcm_res {
            Some((sr, true)) if pcm_peak >= 0.0004 || self_audible => Some(sr),
            Some((sr, false)) if self_audible => Some(sr),
            _ => None,
        };

        if let Some(sr) = use_pcm_sr {
            self.no_signal_since = None;
            self.dummy_fallback_active = false;
            self.shape_peak(peak, true);
            self.update_from_pcm(&pcm, sr);
        } else if self_audible {
            self.no_signal_since = None;
            // Real session peak meter works, but loopback PCM is unavailable (e.g., Waveform style cannot render real PCM)
            self.dummy_fallback_active = style == AudioVisStyle::Waveform;
            self.shape_peak(peak, true);
            if matches!(
                style,
                AudioVisStyle::Spectrum | AudioVisStyle::Waveform | AudioVisStyle::MirrorSpectrum
            ) {
                for i in 0..VIS_BAR_COUNT {
                    let target = self.bars[i] * (0.72 + 0.28 * (self.phase * 1.4 + i as f32 * 0.5).sin().abs());
                    self.spectrum[i] += (target - self.spectrum[i]) * 0.35;
                }
            }
        } else {
            // Active playback with no detectable loopback/session signal (WASAPI Exclusive / external routing / capture unavailable)
            let since = *self.no_signal_since.get_or_insert_with(Instant::now);
            if since.elapsed().as_millis() >= 650 {
                self.dummy_fallback_active = true;
                self.animate_dummy();
            } else {
                self.shape_peak(0.0, true);
                for i in 0..VIS_BAR_COUNT {
                    self.spectrum[i] *= 0.85;
                    if self.spectrum[i] < 0.004 {
                        self.spectrum[i] = 0.0;
                    }
                }
                for v in &mut self.waveform {
                    *v *= 0.82;
                    if v.abs() < 0.004 {
                        *v = 0.0;
                    }
                }
            }
        }
    }

    fn animate_dummy(&mut self) {
        self.phase = (self.phase + 0.11) % (std::f32::consts::TAU * 16.0);
        let p = self.phase;
        let pulse = 0.52 + 0.26 * (p * 0.85).sin() + 0.14 * (p * 1.95 + 0.7).sin();
        let mid = (VIS_BAR_COUNT as f32 - 1.0) * 0.5;
        for i in 0..VIS_BAR_COUNT {
            let fi = i as f32;
            let dist = ((fi - mid).abs() / mid).clamp(0.0, 1.0);
            let center_env = (1.0 - dist * 0.52).max(0.22);
            let w1 = (p * 1.35 + fi * 0.42).sin() * 0.5 + 0.5;
            let w2 = (p * 2.40 - fi * 0.68).cos() * 0.5 + 0.5;
            let w3 = (p * 0.65 + dist * 3.8).sin() * 0.5 + 0.5;
            let target = (pulse * center_env * (0.34 + 0.42 * w1 + 0.16 * w2 + 0.08 * w3)).clamp(0.08, 0.92);
            let alpha = if target > self.bars[i] { 0.34 } else { 0.18 };
            self.bars[i] += (target - self.bars[i]) * alpha;

            let spec_target = (target * (0.85 + 0.20 * w2)).clamp(0.08, 0.94);
            let s_alpha = if spec_target > self.spectrum[i] { 0.36 } else { 0.20 };
            self.spectrum[i] += (spec_target - self.spectrum[i]) * s_alpha;
        }
        for v in &mut self.waveform {
            *v *= 0.75;
            if v.abs() < 0.004 {
                *v = 0.0;
            }
        }
    }

    pub fn update_from_pcm(&mut self, samples: &[f32; FFT_SIZE], sample_rate: u32) {
        let mut mag = [0.0_f32; FFT_SIZE / 2];
        compute_fft_mag(samples, &mut mag);

        let sr = sample_rate.max(8_000);
        if self.band_sr != sr {
            self.band_sr = sr;
            self.band_specs = build_band_specs(sr);
        }

        let mut frame_max = 0.0_f32;
        let mut raw_bins = [0.0_f32; VIS_BAR_COUNT];
        for i in 0..VIS_BAR_COUNT {
            let sp = self.band_specs[i];
            let val = if sp.sub_bin {
                let idx0 = sp.idx0 as usize;
                let idx1 = sp.idx1 as usize;
                mag[idx0] * (1.0 - sp.frac) + mag[idx1] * sp.frac
            } else {
                let b0 = sp.idx0 as usize;
                let b1 = sp.idx1 as usize;
                let mut sum_sq = 0.0_f32;
                let mut peak_b = 0.0_f32;
                let mut cnt = 0usize;
                for &m in &mag[b0..b1] {
                    sum_sq += m * m;
                    if m > peak_b {
                        peak_b = m;
                    }
                    cnt += 1;
                }
                let rms = if cnt > 0 { (sum_sq / cnt as f32).sqrt() } else { 0.0 };
                rms * 0.65 + peak_b * 0.35
            };
            let tilted = val * sp.tilt;
            raw_bins[i] = tilted;
            if tilted > frame_max {
                frame_max = tilted;
            }
        }

        if frame_max > self.spec_agc {
            self.spec_agc += (frame_max - self.spec_agc) * 0.25;
        } else {
            self.spec_agc = (self.spec_agc * 0.992).max(0.035);
        }
        for i in 0..VIS_BAR_COUNT {
            let norm = (raw_bins[i] / self.spec_agc).clamp(0.0, 1.3);
            let target = ((1.0 + norm * 4.4).ln() / 5.4_f32.ln()).powf(0.85).clamp(0.0, 1.0);
            let alpha = if target > self.spectrum[i] { 0.58 } else { 0.20 };
            self.spectrum[i] += (target - self.spectrum[i]) * alpha;
            if self.spectrum[i] < 0.004 {
                self.spectrum[i] = 0.0;
            }
        }

        // Stabilize ~14ms oscilloscope window at steepest rising zero-crossing
        let stride = ((sample_rate as f32 * 0.014) / VIS_WAVE_SAMPLES as f32)
            .round()
            .clamp(2.0, 8.0) as usize;
        let span = VIS_WAVE_SAMPLES * stride;
        let search_end = FFT_SIZE.saturating_sub(span).max(2);
        let mut trig = 0usize;
        let mut best_slope = 0.0_f32;
        for i in 1..search_end {
            if samples[i - 1] <= 0.0 && samples[i] > 0.0 {
                let slope = samples[i] - samples[i - 1];
                if slope > best_slope {
                    best_slope = slope;
                    trig = i;
                }
            }
        }
        let pcm_peak = samples[trig..(trig + span).min(FFT_SIZE)]
            .iter()
            .map(|v| v.abs())
            .fold(0.0_f32, f32::max);
        let wave_norm = pcm_peak.max(self.agc_peak * 0.45).max(0.04);
        for i in 0..VIS_WAVE_SAMPLES {
            let idx = (trig + i * stride).min(FFT_SIZE - 1);
            let norm = (samples[idx] / wave_norm).clamp(-1.0, 1.0);
            self.waveform[i] += (norm - self.waveform[i]) * 0.48;
        }
    }

    /// Adaptive AGC + perceptual log shaping so quiet tracks stay lively and silence settles to 0.
    pub fn shape_peak(&mut self, mut peak: f32, active_playing: bool) {
        if !active_playing || peak < 0.0006 {
            peak = 0.0;
        }
        if peak > self.agc_peak {
            self.agc_peak += (peak - self.agc_peak) * 0.22;
        } else {
            self.agc_peak = (self.agc_peak * 0.992).max(0.065);
        }
        let norm = (peak / self.agc_peak.max(0.065)).clamp(0.0, 1.3);
        let energy = if norm > 0.0 {
            ((1.0 + norm * 5.0).ln() / 6.0_f32.ln()).powf(0.75).clamp(0.0, 1.0)
        } else {
            0.0
        };

        for i in (1..VIS_BAR_COUNT).rev() {
            self.history[i] = self.history[i - 1] * 0.94;
        }
        self.history[0] = energy;
        self.phase = (self.phase + 0.14) % std::f32::consts::TAU;

        let mid = (VIS_BAR_COUNT as f32 - 1.0) * 0.5;
        for i in 0..VIS_BAR_COUNT {
            let dist = ((i as f32 - mid).abs() / mid).clamp(0.0, 1.0);
            let hist_idx = ((dist * (VIS_BAR_COUNT as f32 - 1.0)) as usize).min(VIS_BAR_COUNT - 1);
            let env = (1.0 - dist * 0.34).max(0.36);
            let ripple = 0.80 + 0.20 * (self.phase + i as f32 * 0.62).sin();
            let shaped = (self.history[hist_idx] * env * ripple).clamp(0.0, 1.0);
            let target = if active_playing { shaped } else { 0.0 };
            let alpha = if target > self.bars[i] { 0.58 } else { 0.18 };
            self.bars[i] += (target - self.bars[i]) * alpha;
            if self.bars[i] < 0.004 {
                self.bars[i] = 0.0;
            }
        }
    }
}

fn find_self_session_meter(target_pid: u32) -> Option<IAudioMeterInformation> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .ok()?;
        let mgr: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None).ok()?;
        let session_enum = mgr.GetSessionEnumerator().ok()?;
        let count = session_enum.GetCount().ok()?;
        for i in 0..count {
            let Ok(ctrl) = session_enum.GetSession(i) else { continue };
            let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else { continue };
            let Ok(pid) = ctrl2.GetProcessId() else { continue };
            if pid == target_pid {
                if let Ok(meter) = ctrl.cast::<IAudioMeterInformation>() {
                    return Some(meter);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agc_boosts_quiet_signal_and_settles_on_silence() {
        let mut vis = AudioVisualizer::new(false);
        for _ in 0..24 {
            vis.shape_peak(0.04, true);
        }
        let max_bar = vis.bars.iter().copied().fold(0.0_f32, f32::max);
        assert!(max_bar > 0.35, "quiet signal (0.04) should drive energetic waveform, got {}", max_bar);

        for _ in 0..120 {
            vis.shape_peak(0.0, false);
        }
        let settled = vis.bars.iter().copied().fold(0.0_f32, f32::max);
        assert!(settled < 0.01, "silence should settle cleanly, got {}", settled);
    }

    #[test]
    fn fft_detects_sine_peak() {
        let mut vis = AudioVisualizer::new(false);
        let sr = 48_000_u32;
        let freq = 1000.0_f32;
        let mut pcm = [0.0_f32; FFT_SIZE];
        for (i, s) in pcm.iter_mut().enumerate() {
            *s = (std::f32::consts::TAU * freq * i as f32 / sr as f32).sin() * 0.6;
        }
        vis.update_from_pcm(&pcm, sr);
        let peak_idx = vis
            .spectrum
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .map(|(i, _)| i)
            .unwrap();
        assert!(
            vis.spectrum[peak_idx] > 0.45 && (14..=24).contains(&peak_idx),
            "expected 1kHz peak in mid spectrum band, got idx={} val={}",
            peak_idx,
            vis.spectrum[peak_idx]
        );
    }

    #[test]
    fn low_frequency_bands_separate_cleanly() {
        let sr = 48_000_u32;
        let peak_band = |freq: f32| -> usize {
            let mut vis = AudioVisualizer::new(false);
            let mut pcm = [0.0_f32; FFT_SIZE];
            for (i, s) in pcm.iter_mut().enumerate() {
                *s = (std::f32::consts::TAU * freq * i as f32 / sr as f32).sin() * 0.6;
            }
            vis.update_from_pcm(&pcm, sr);
            vis.spectrum
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
                .map(|(i, _)| i)
                .unwrap()
        };
        let b70 = peak_band(70.0);
        let b160 = peak_band(160.0);
        let b320 = peak_band(320.0);
        assert!(
            b70 < b160 && b160 < b320 && b320 < VIS_BAR_COUNT / 2,
            "expected distinct low-half bands: b70={} b160={} b320={}",
            b70,
            b160,
            b320
        );
    }

    #[test]
    fn dummy_fallback_activates_when_exclusive_and_settles_on_pause() {
        let mut vis = AudioVisualizer::new(false);
        for _ in 0..20 {
            vis.tick(true, AudioVisStyle::Waveform, true);
        }
        assert!(vis.dummy_fallback_active);
        assert!(vis.has_visual_energy());
        let peak_bar = vis.bars.iter().copied().fold(0.0_f32, f32::max);
        let peak_spec = vis.spectrum.iter().copied().fold(0.0_f32, f32::max);
        assert!(peak_bar > 0.15 && peak_spec > 0.15, "dummy bars/spec should animate: bar={} spec={}", peak_bar, peak_spec);

        // Single pause tick should smoothly decay without abruptly snapping dummy style off
        vis.tick(false, AudioVisStyle::Waveform, true);
        assert!(vis.has_visual_energy());
        assert!(vis.dummy_fallback_active, "dummy style should remain active while decaying smoothly");

        for _ in 0..120 {
            vis.tick(false, AudioVisStyle::Waveform, true);
        }
        assert!(!vis.has_visual_energy(), "paused dummy visualizer should fully settle to zero energy");
        assert!(!vis.dummy_fallback_active);
        let settled = vis.spectrum.iter().copied().fold(0.0_f32, f32::max);
        assert!(settled < 0.01, "paused dummy visualizer should settle cleanly, got {}", settled);
    }

    #[test]
    fn process_loopback_initializes_on_supported_windows() {
        unsafe {
            let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            // Headless Windows Server CI runners may not have Windows Audio service / endpoints.
            let has_render_endpoint = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .and_then(|e| e.GetDefaultAudioEndpoint(eRender, eMultimedia))
                .is_ok();
            if !has_render_endpoint {
                eprintln!("[ProcessLoopbackTest] Skipping on headless environment without default audio render endpoint");
                if com_ok {
                    CoUninitialize();
                }
                return;
            }
            let pid = GetCurrentProcessId();
            let res = try_init_process_loopback(pid);
            assert!(
                res.is_some(),
                "try_init_process_loopback should succeed on Windows 10 2004+ / Windows 11"
            );
            if let Some((client, is_float, bits, ch, sr, ev)) = res {
                eprintln!(
                    "[ProcessLoopbackTest] OK: is_float={} bits={} ch={} sr={} has_ev={}",
                    is_float,
                    bits,
                    ch,
                    sr,
                    ev.is_some()
                );
                let _cap: IAudioCaptureClient = client.GetService().expect("GetService(IAudioCaptureClient)");
                client.Start().expect("IAudioClient::Start");
                let _ = client.Stop();
                if let Some(h) = ev {
                    let _ = CloseHandle(h);
                }
            }
            if com_ok {
                CoUninitialize();
            }
        }
    }
}
