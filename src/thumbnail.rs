use crate::metadata::{next_image_id, DecodedImage};
use crate::mpv_ffi::*;
use std::collections::{HashMap, VecDeque};
use std::ffi::{c_int, c_void, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const WM_APP_THUMB_READY: u32 = 0x8000 + 102;
const MAX_CACHE_ENTRIES: usize = 64;
const THUMB_MAX_W: i32 = 224;
const THUMB_MAX_H: i32 = 128;

#[derive(Clone)]
enum WorkerTask {
    Render {
        file: PathBuf,
        bucket_sec: i64,
        aspect: f64,
    },
    StopFile,
}

struct SharedState {
    pending: Option<WorkerTask>,
    cache_file: Option<PathBuf>,
    // None sentinel prevents repeated retries on failed buckets
    cache: HashMap<i64, Option<Arc<DecodedImage>>>,
    cache_order: VecDeque<i64>,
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

pub struct ThumbnailService {
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    shutdown: Arc<AtomicBool>,
    done: Arc<(Mutex<bool>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl ThumbnailService {
    pub fn new(api: Arc<MpvApi>, notify_hwnd: HWND) -> Self {
        let shared = Arc::new((
            Mutex::new(SharedState {
                pending: None,
                cache_file: None,
                cache: HashMap::new(),
                cache_order: VecDeque::new(),
            }),
            Condvar::new(),
        ));
        let shutdown = Arc::new(AtomicBool::new(false));
        let done = Arc::new((Mutex::new(false), Condvar::new()));

        let shared_worker = Arc::clone(&shared);
        let shutdown_worker = Arc::clone(&shutdown);
        let done_worker = Arc::clone(&done);
        let raw_hwnd = notify_hwnd.0 as isize;
        let worker = thread::Builder::new()
            .name("sp-thumb".into())
            .spawn(move || {
                let _done_guard = DoneGuard(done_worker);
                worker_loop(api, raw_hwnd, shared_worker, shutdown_worker);
            })
            .ok();

        Self {
            shared,
            shutdown,
            done,
            worker,
        }
    }

    pub fn clear_for_file(&self, file: Option<&Path>) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.cache.clear();
            st.cache_order.clear();
            st.cache_file = file.map(Path::to_path_buf);
            st.pending = Some(WorkerTask::StopFile);
            cv.notify_one();
        }
    }

    pub fn get_or_request(
        &self,
        file: &Path,
        sec: f64,
        duration: f64,
        video_w: i32,
        video_h: i32,
    ) -> Option<Arc<DecodedImage>> {
        if !(duration > 0.5 && duration.is_finite()) || !sec.is_finite() || video_w <= 0 || video_h <= 0 {
            return None;
        }
        let step = (duration / 180.0).ceil().max(1.0);
        let bucket = ((sec / step).round() * step) as i64;
        let bucket = bucket.clamp(0, duration.floor() as i64);
        let aspect = (video_w as f64) / (video_h as f64);

        let (lock, cv) = &*self.shared;
        let mut st = lock.lock().ok()?;
        if st.cache_file.as_deref() != Some(file) {
            st.cache.clear();
            st.cache_order.clear();
            st.cache_file = Some(file.to_path_buf());
        }

        if let Some(entry) = st.cache.get(&bucket) {
            return entry.as_ref().map(Arc::clone);
        }

        let nearest = st
            .cache
            .iter()
            .filter_map(|(&k, v)| v.as_ref().map(|img| (k, img)))
            .min_by_key(|&(k, _)| (k - bucket).abs())
            .filter(|&(k, _)| (k - bucket).abs() <= (step as i64 * 4).max(4))
            .map(|(_, img)| Arc::clone(img));

        st.pending = Some(WorkerTask::Render {
            file: file.to_path_buf(),
            bucket_sec: bucket,
            aspect,
        });
        cv.notify_one();
        nearest
    }
    pub fn begin_shutdown(&self) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.pending = None;
            self.shutdown.store(true, Ordering::Release);
            cv.notify_all();
        } else {
            self.shutdown.store(true, Ordering::Release);
            cv.notify_all();
        }
    }

    pub fn shutdown_bounded(&mut self, timeout_ms: u64) {
        self.begin_shutdown();
        if self.worker.is_none() {
            return;
        }
        let finished = 'wait: {
            let (lk, cv) = &*self.done;
            let deadline =
                std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
            match lk.lock() {
                Ok(mut g) => {
                    while !*g {
                        let rem = deadline.saturating_duration_since(std::time::Instant::now());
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
        if let Some(h) = self.worker.take() {
            if finished {
                let _ = h.join();
            }
        }
    }
}

impl Drop for ThumbnailService {
    fn drop(&mut self) {
        self.shutdown_bounded(2000);
    }
}

struct ThumbMpv {
    api: Arc<MpvApi>,
    handle: *mut MpvHandle,
    render_ctx: *mut MpvRenderContext,
    loaded_file: Option<PathBuf>,
}

impl ThumbMpv {
    fn create(api: Arc<MpvApi>) -> Option<Self> {
        let handle = unsafe { (api.create)() };
        if handle.is_null() {
            return None;
        }

        unsafe {
            api.set_opt_str(handle, "config", "no");
            api.set_opt_str(handle, "load-scripts", "no");
            api.set_opt_str(handle, "ytdl", "no");
            api.set_opt_str(handle, "load-unsafe-playlists", "no");
            api.set_opt_str(handle, "demuxer-lavf-o", "protocol_whitelist=file,pipe,memory");
            api.set_opt_str(handle, "vo", "libmpv");
            api.set_opt_str(handle, "aid", "no");
            api.set_opt_str(handle, "sid", "no");
            api.set_opt_str(handle, "hwdec", "no");
            api.set_opt_str(handle, "pause", "yes");
            api.set_opt_str(handle, "keep-open", "yes");
            api.set_opt_str(handle, "idle", "yes");
            api.set_opt_str(handle, "osc", "no");
            api.set_opt_str(handle, "osd-level", "0");
            api.set_opt_str(handle, "hr-seek", "no");
            api.set_opt_str(handle, "demuxer-max-bytes", "8MiB");
            api.set_opt_str(handle, "demuxer-max-back-bytes", "2MiB");
            api.set_opt_str(handle, "sws-scaler", "fast-bilinear");
            api.set_opt_str(handle, "vd-lavc-fast", "yes");
            api.set_opt_str(handle, "vd-lavc-skiploopfilter", "nonref");

            if (api.initialize)(handle) < 0 {
                (api.terminate_destroy)(handle);
                return None;
            }
        }

        let api_type = CString::new("sw").ok()?;
        let mut params = [
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_API_TYPE,
                data: api_type.as_ptr() as *mut c_void,
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_INVALID,
                data: std::ptr::null_mut(),
            },
        ];
        let mut render_ctx: *mut MpvRenderContext = std::ptr::null_mut();
        let rc = unsafe { (api.render_context_create)(&mut render_ctx, handle, params.as_mut_ptr()) };
        if rc < 0 || render_ctx.is_null() {
            unsafe { (api.terminate_destroy)(handle) };
            return None;
        }

        Some(Self {
            api,
            handle,
            render_ctx,
            loaded_file: None,
        })
    }

    fn stop_file(&mut self) {
        if self.loaded_file.is_some() {
            unsafe {
                self.api.cmd(self.handle, &["stop"]);
            }
            self.loaded_file = None;
        }
    }

    fn wait_for_event(&self, target_id: c_int, timeout_ms: u64, shutdown: &AtomicBool) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        while std::time::Instant::now() < deadline {
            if shutdown.load(Ordering::Relaxed) {
                return false;
            }
            let rem = deadline
                .saturating_duration_since(std::time::Instant::now())
                .as_secs_f64()
                .min(0.025);
            let ev_ptr = unsafe { (self.api.wait_event)(self.handle, rem) };
            if ev_ptr.is_null() {
                continue;
            }
            let ev = unsafe { &*ev_ptr };
            if ev.event_id == target_id {
                return true;
            }
            if ev.event_id == MPV_EVENT_END_FILE || ev.event_id == MPV_EVENT_SHUTDOWN {
                return false;
            }
        }
        false
    }

    fn render_at(
        &mut self,
        file: &Path,
        bucket_sec: i64,
        aspect: f64,
        shutdown: &AtomicBool,
    ) -> Option<DecodedImage> {
        if shutdown.load(Ordering::Relaxed) {
            return None;
        }
        if self.loaded_file.as_deref() != Some(file) {
            let p_str = file.to_string_lossy();
            unsafe {
                self.api.cmd(self.handle, &["loadfile", &p_str, "replace"]);
            }
            if !self.wait_for_event(MPV_EVENT_FILE_LOADED, 1500, shutdown) {
                self.loaded_file = None;
                return None;
            }
            self.loaded_file = Some(file.to_path_buf());
        }

        let sec_str = format!("{}", bucket_sec);
        unsafe {
            self.api
                .cmd(self.handle, &["seek", &sec_str, "absolute", "keyframes"]);
        }
        let _ = self.wait_for_event(MPV_EVENT_PLAYBACK_RESTART, 450, shutdown);

        let mut frame_ready = false;
        for _ in 0..25 {
            if shutdown.load(Ordering::Relaxed) {
                return None;
            }
            let flags = unsafe { (self.api.render_context_update)(self.render_ctx) };
            if (flags & MPV_RENDER_UPDATE_FRAME) != 0 {
                frame_ready = true;
                break;
            }
            thread::sleep(std::time::Duration::from_millis(8));
        }
        if !frame_ready {
            return None;
        }

        let aspect = aspect.clamp(0.4, 3.5);
        let (mut w, mut h) = if aspect >= (THUMB_MAX_W as f64 / THUMB_MAX_H as f64) {
            (THUMB_MAX_W, ((THUMB_MAX_W as f64) / aspect).round() as i32)
        } else {
            (((THUMB_MAX_H as f64) * aspect).round() as i32, THUMB_MAX_H)
        };
        w = (w.max(32) + 1) & !1;
        h = (h.max(24) + 1) & !1;

        let stride = ((w as usize * 4) + 63) & !63;
        let mut raw = vec![0u8; stride * h as usize];
        let mut size = [w as c_int, h as c_int];
        let fmt = CString::new("bgr0").ok()?;
        let mut stride_param = stride;

        let mut params = [
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_SW_SIZE,
                data: size.as_mut_ptr() as *mut c_void,
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_SW_FORMAT,
                data: fmt.as_ptr() as *mut c_void,
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_SW_STRIDE,
                data: &mut stride_param as *mut usize as *mut c_void,
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_SW_POINTER,
                data: raw.as_mut_ptr() as *mut c_void,
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_INVALID,
                data: std::ptr::null_mut(),
            },
        ];

        let rc = unsafe { (self.api.render_context_render)(self.render_ctx, params.as_mut_ptr()) };
        if rc < 0 {
            return None;
        }

        let packed_stride = w as usize * 4;
        let mut pbgra = vec![0u8; packed_stride * h as usize];
        for y in 0..h as usize {
            let src_row = &raw[y * stride..y * stride + packed_stride];
            let dst_row = &mut pbgra[y * packed_stride..(y + 1) * packed_stride];
            dst_row.copy_from_slice(src_row);
            for px in dst_row.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }

        Some(DecodedImage {
            id: next_image_id(),
            width: w as u32,
            height: h as u32,
            pbgra,
        })
    }
}

impl Drop for ThumbMpv {
    fn drop(&mut self) {
        if !self.render_ctx.is_null() {
            unsafe { (self.api.render_context_free)(self.render_ctx) };
            self.render_ctx = std::ptr::null_mut();
        }
        if !self.handle.is_null() {
            unsafe { (self.api.terminate_destroy)(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

fn worker_loop(
    api: Arc<MpvApi>,
    raw_hwnd: isize,
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    shutdown: Arc<AtomicBool>,
) {
    let mut mpv: Option<ThumbMpv> = None;

    loop {
        let task = {
            let (lock, cv) = &*shared;
            let mut st = match lock.lock() {
                Ok(g) => g,
                Err(_) => break,
            };
            while st.pending.is_none() && !shutdown.load(Ordering::Acquire) {
                st = match cv.wait(st) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            if shutdown.load(Ordering::Acquire) {
                break;
            }
            st.pending.take()
        };

        let Some(task) = task else {
            continue;
        };

        match task {
            WorkerTask::StopFile => {
                if let Some(m) = mpv.as_mut() {
                    m.stop_file();
                }
            }
            WorkerTask::Render {
                file,
                bucket_sec,
                aspect,
            } => {
                if mpv.is_none() {
                    mpv = ThumbMpv::create(Arc::clone(&api));
                    if mpv.is_none() {
                        continue;
                    }
                }
                let rendered = mpv
                    .as_mut()
                    .and_then(|m| m.render_at(&file, bucket_sec, aspect, &shutdown));
                if shutdown.load(Ordering::Acquire) {
                    break;
                }
                let had_image = rendered.is_some();
                let (lock, _) = &*shared;
                if let Ok(mut st) = lock.lock() {
                    if st.cache_file.as_ref() == Some(&file) {
                        if !st.cache.contains_key(&bucket_sec) {
                            if st.cache_order.len() >= MAX_CACHE_ENTRIES {
                                if let Some(old) = st.cache_order.pop_front() {
                                    st.cache.remove(&old);
                                }
                            }
                            st.cache_order.push_back(bucket_sec);
                        }
                        st.cache.insert(bucket_sec, rendered.map(Arc::new));
                    }
                }
                if had_image && raw_hwnd != 0 && !shutdown.load(Ordering::Acquire) {
                    unsafe {
                        let _ = PostMessageW(
                            HWND(raw_hwnd as *mut c_void),
                            WM_APP_THUMB_READY,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
        }
    }
}
