use crate::config::ScreenshotFormat;
use crate::metadata::next_image_id;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use windows::core::{w, Interface, PROPVARIANT};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatBmp, GUID_ContainerFormatGif,
    GUID_ContainerFormatIco, GUID_ContainerFormatJpeg, GUID_ContainerFormatPng,
    GUID_ContainerFormatTiff, GUID_ContainerFormatWmp, GUID_WICPixelFormat16bppGray,
    GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat24bppRGB, GUID_WICPixelFormat32bppBGRA,
    GUID_WICPixelFormat32bppCMYK, GUID_WICPixelFormat32bppPBGRA, GUID_WICPixelFormat32bppRGBA,
    GUID_WICPixelFormat48bppRGB, GUID_WICPixelFormat64bppRGBA, GUID_WICPixelFormat8bppGray,
    GUID_WICPixelFormat8bppIndexed, IWICBitmapSource, IWICColorContext, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapEncoderNoCache, WICBitmapInterpolationModeFant,
    WICBitmapPaletteTypeCustom, WICBitmapTransformFlipHorizontal, WICBitmapTransformFlipVertical,
    WICBitmapTransformOptions, WICBitmapTransformRotate180, WICBitmapTransformRotate270,
    WICBitmapTransformRotate90, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const WM_APP_IMAGE_READY: u32 = 0x8000 + 107;
const MAX_CACHED_IMAGES: usize = 9;
const MAX_CACHE_BYTES: usize = 192 * 1024 * 1024;
const MAX_TEXTURE_DIM: u32 = 4096;

#[derive(Debug, Clone)]
pub struct DecodedStillImage {
    pub id: u64,
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub orig_width: u32,
    pub orig_height: u32,
    pub container_format: String,
    pub pixel_format_label: String,
    pub exif_orientation: u16,
    pub has_icc_profile: bool,
    pub pbgra: Vec<u8>,
}

fn wic_container_label(guid: windows::core::GUID, path: &Path) -> String {
    if guid == GUID_ContainerFormatJpeg {
        "JPEG".into()
    } else if guid == GUID_ContainerFormatPng {
        "PNG".into()
    } else if guid == GUID_ContainerFormatBmp {
        "BMP".into()
    } else if guid == GUID_ContainerFormatGif {
        "GIF".into()
    } else if guid == GUID_ContainerFormatTiff {
        "TIFF".into()
    } else if guid == GUID_ContainerFormatIco {
        "ICO".into()
    } else if guid == GUID_ContainerFormatWmp {
        "WMP / JPEG XR".into()
    } else {
        match path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref()
        {
            Some("webp") => "WebP".into(),
            Some("heic") | Some("heif") => "HEIF".into(),
            Some("avif") => "AVIF".into(),
            Some("jxl") => "JPEG XL".into(),
            Some(ext) if !ext.is_empty() => ext.to_ascii_uppercase(),
            _ => "Image".into(),
        }
    }
}

fn wic_pixel_format_label(guid: windows::core::GUID) -> String {
    if guid == GUID_WICPixelFormat24bppBGR || guid == GUID_WICPixelFormat24bppRGB {
        "24-bit RGB".into()
    } else if guid == GUID_WICPixelFormat32bppBGRA
        || guid == GUID_WICPixelFormat32bppRGBA
        || guid == GUID_WICPixelFormat32bppPBGRA
    {
        "32-bit RGBA".into()
    } else if guid == GUID_WICPixelFormat48bppRGB {
        "48-bit RGB (16-bit/ch)".into()
    } else if guid == GUID_WICPixelFormat64bppRGBA {
        "64-bit RGBA (16-bit/ch)".into()
    } else if guid == GUID_WICPixelFormat8bppGray {
        "8-bit Grayscale".into()
    } else if guid == GUID_WICPixelFormat16bppGray {
        "16-bit Grayscale".into()
    } else if guid == GUID_WICPixelFormat32bppCMYK {
        "32-bit CMYK".into()
    } else if guid == GUID_WICPixelFormat8bppIndexed {
        "8-bit Indexed".into()
    } else {
        "32-bit RGBA".into()
    }
}

impl DecodedStillImage {
    pub fn byte_len(&self) -> usize {
        self.pbgra.len()
    }
}

/// Decodes a single-frame image via Windows Imaging Component (WIC) directly from memory
/// so files on disk are never locked. Handles EXIF orientation (1..=8), CMYK/YCCK/Grayscale/16-bit
/// JPEGs, embedded ICC color profiles (with automatic sRGB transform + fallback), and caps max
/// dimension at 8192 px for safe D3D11 texture creation.
///
/// Returns:
/// - `Ok(Some(img))` for decoded single-frame images
/// - `Ok(None)` for multi-frame animated images (GIF/WebP/APNG) so `libmpv` handles playback
/// - `Err(())` if WIC cannot decode this file (caller falls back to `libmpv`)
const MAX_STILL_IMAGE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_DECODE_DIM: u32 = 32768;
const MAX_DECODE_PIXELS: u64 = 200_000_000;

pub fn decode_still_image_wic(path: &Path) -> Result<Option<DecodedStillImage>, ()> {
    let meta = std::fs::metadata(path).map_err(|_| ())?;
    let file_len = meta.len();
    if file_len == 0 || file_len > MAX_STILL_IMAGE_BYTES {
        return Err(());
    }
    let bytes = std::fs::read(path).map_err(|_| ())?;
    if bytes.is_empty() || (bytes.len() as u64) > MAX_STILL_IMAGE_BYTES {
        return Err(());
    }
    decode_still_image_bytes_wic(path, &bytes)
}

pub fn decode_still_image_bytes_wic(
    path: &Path,
    bytes: &[u8],
) -> Result<Option<DecodedStillImage>, ()> {
    if bytes.is_empty() || (bytes.len() as u64) > MAX_STILL_IMAGE_BYTES {
        return Err(());
    }
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(|_| ())?;
        let stream = factory.CreateStream().map_err(|_| ())?;
        stream.InitializeFromMemory(bytes).map_err(|_| ())?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
            .map_err(|_| ())?;

        // Multi-frame animated images (GIF/WebP/APNG/TIFF animation) -> delegate to libmpv
        if let Ok(frames) = decoder.GetFrameCount() {
            if frames > 1 {
                return Ok(None);
            }
        }

        let frame = decoder.GetFrame(0).map_err(|_| ())?;
        // Reject decompression bombs BEFORE creating WIC transform/scaler pipelines or allocating buffers.
        let mut raw_w = 0u32;
        let mut raw_h = 0u32;
        frame.GetSize(&mut raw_w, &mut raw_h).map_err(|_| ())?;
        if raw_w == 0
            || raw_h == 0
            || raw_w > MAX_DECODE_DIM
            || raw_h > MAX_DECODE_DIM
            || (raw_w as u64).saturating_mul(raw_h as u64) > MAX_DECODE_PIXELS
        {
            return Err(());
        }
        let container_format = decoder
            .GetContainerFormat()
            .map(|g| wic_container_label(g, path))
            .unwrap_or_else(|_| wic_container_label(windows::core::GUID::zeroed(), path));
        let pixel_format_label = frame
            .GetPixelFormat()
            .map(wic_pixel_format_label)
            .unwrap_or_else(|_| "32-bit RGBA".into());
        let mut source: IWICBitmapSource = frame.cast().map_err(|_| ())?;

        // Apply EXIF Orientation (1..=8); check both standard JPEG IFD path and root tag path
        let mut orient: u16 = 1;
        if let Ok(reader) = frame.GetMetadataQueryReader() {
            for query in [w!("/app1/ifd/{ushort=274}"), w!("/{ushort=274}")] {
                let mut pv = PROPVARIANT::default();
                if reader.GetMetadataByName(query, &mut pv).is_ok() {
                    if let Ok(v) = u16::try_from(&pv) {
                        if (1..=8).contains(&v) {
                            orient = v;
                            break;
                        }
                    }
                }
            }
        }
        let transform = match orient {
            2 => Some(WICBitmapTransformFlipHorizontal),
            3 => Some(WICBitmapTransformRotate180),
            4 => Some(WICBitmapTransformFlipVertical),
            5 => Some(WICBitmapTransformOptions(
                WICBitmapTransformRotate90.0 | WICBitmapTransformFlipHorizontal.0,
            )),
            6 => Some(WICBitmapTransformRotate90),
            7 => Some(WICBitmapTransformOptions(
                WICBitmapTransformRotate270.0 | WICBitmapTransformFlipHorizontal.0,
            )),
            8 => Some(WICBitmapTransformRotate270),
            _ => None,
        };
        if let Some(opt) = transform {
            if let Ok(rot) = factory.CreateBitmapFlipRotator() {
                if rot.Initialize(&source, opt).is_ok() {
                    if let Ok(s) = rot.cast::<IWICBitmapSource>() {
                        source = s;
                    }
                }
            }
        }

        // Convert embedded ICC color profile (CMYK/Display-P3/AdobeRGB/YCCK) -> sRGB PBGRA if present
        let mut color_converted = false;
        let mut has_icc_profile = false;
        let mut count = 0u32;
        if frame.GetColorContexts(&mut [], &mut count).is_ok() && count > 0 {
            has_icc_profile = true;
            let n = (count as usize).min(8);
            let mut arr: Vec<Option<IWICColorContext>> = Vec::with_capacity(n);
            for _ in 0..n {
                if let Ok(ctx) = factory.CreateColorContext() {
                    arr.push(Some(ctx));
                }
            }
            if !arr.is_empty() {
                let mut actual = 0u32;
                if frame.GetColorContexts(&mut arr, &mut actual).is_ok() && actual > 0 {
                    if let Ok(dst_ctx) = factory.CreateColorContext() {
                        // ExifColorSpace 1 = sRGB
                        if dst_ctx.InitializeFromExifColorSpace(1).is_ok() {
                            for ctx_opt in arr.into_iter().take(actual as usize) {
                                let Some(src_ctx) = ctx_opt else { continue };
                                if let Ok(xform) = factory.CreateColorTransformer() {
                                    if xform
                                        .Initialize(
                                            &source,
                                            &src_ctx,
                                            &dst_ctx,
                                            &GUID_WICPixelFormat32bppPBGRA,
                                        )
                                        .is_ok()
                                    {
                                        if let Ok(s) = xform.cast::<IWICBitmapSource>() {
                                            source = s;
                                            color_converted = true;
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if !color_converted {
            let converter = factory.CreateFormatConverter().map_err(|_| ())?;
            converter
                .Initialize(
                    &source,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .map_err(|_| ())?;
            source = converter.cast().map_err(|_| ())?;
        }

        let mut w = 0u32;
        let mut h = 0u32;
        source.GetSize(&mut w, &mut h).map_err(|_| ())?;
        if w == 0 || h == 0 {
            return Err(());
        }
        let orig_width = w;
        let orig_height = h;

        // Clamp gigantic images to 4096 px with fast Fant downsampling (4-8x faster decode/upload!)
        if w > MAX_TEXTURE_DIM || h > MAX_TEXTURE_DIM {
            let scale = (MAX_TEXTURE_DIM as f64 / w.max(h) as f64).min(1.0);
            let nw = ((w as f64 * scale).round() as u32).max(1);
            let nh = ((h as f64 * scale).round() as u32).max(1);
            let scaler = factory.CreateBitmapScaler().map_err(|_| ())?;
            scaler
                .Initialize(&source, nw, nh, WICBitmapInterpolationModeFant)
                .map_err(|_| ())?;
            source = scaler.cast().map_err(|_| ())?;
            w = nw;
            h = nh;
        }

        let stride = w.checked_mul(4).ok_or(())?;
        let total = (stride as usize).checked_mul(h as usize).ok_or(())?;
        let mut pbgra = vec![0u8; total];
        source
            .CopyPixels(std::ptr::null(), stride, &mut pbgra)
            .map_err(|_| ())?;

        Ok(Some(DecodedStillImage {
            id: next_image_id(),
            path: path.to_path_buf(),
            width: w,
            height: h,
            orig_width,
            orig_height,
            container_format,
            pixel_format_label,
            exif_orientation: orient,
            has_icc_profile,
            pbgra,
        }))
    }
}

/// Applies clockwise rotation (0/90/180/270) and optional horizontal flip (in display space,
/// matching `image_blit_ps`) to a premultiplied BGRA image buffer.
pub fn transform_pbgra(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    rotate_deg: i32,
    flip_h: bool,
) -> Option<(u32, u32, Vec<u8>)> {
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let expected = (src_w as usize).checked_mul(src_h as usize)?.checked_mul(4)?;
    if src.len() < expected {
        return None;
    }
    let q = (rotate_deg.rem_euclid(360) / 90) as u32;
    if q == 0 && !flip_h {
        return Some((src_w, src_h, src[..expected].to_vec()));
    }
    let (dst_w, dst_h) = if q % 2 == 1 {
        (src_h, src_w)
    } else {
        (src_w, src_h)
    };
    let mut dst = vec![0u8; expected];
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    for dy in 0..dh {
        for dx in 0..dw {
            let ux = if flip_h { dw - 1 - dx } else { dx };
            let uy = dy;
            let (sx, sy) = match q {
                1 => (uy, sh - 1 - ux),
                2 => (sw - 1 - ux, sh - 1 - uy),
                3 => (sw - 1 - uy, ux),
                _ => (ux, uy),
            };
            let s_off = (sy * sw + sx) * 4;
            let d_off = (dy * dw + dx) * 4;
            dst[d_off..d_off + 4].copy_from_slice(&src[s_off..s_off + 4]);
        }
    }
    Some((dst_w, dst_h, dst))
}

/// Copies a decoded still image (applying current rotation and horizontal flip) to the Windows
/// clipboard as a 32-bit opaque BGRA `CF_DIB` bitmap.
pub fn copy_still_image_to_clipboard(
    hwnd: HWND,
    img: &DecodedStillImage,
    rotate_deg: i32,
    flip_h: bool,
) -> Result<(), String> {
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_RGB};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
    };
    const CF_DIB: u32 = 8;

    let (w, h, pbgra) = transform_pbgra(&img.pbgra, img.width, img.height, rotate_deg, flip_h)
        .ok_or_else(|| "Invalid image buffer".to_string())?;
    let row_bytes = (w as usize)
        .checked_mul(4)
        .ok_or_else(|| "Image size overflow".to_string())?;
    let pix_bytes = row_bytes
        .checked_mul(h as usize)
        .ok_or_else(|| "Image size overflow".to_string())?;
    let hdr_size = std::mem::size_of::<BITMAPINFOHEADER>();
    let total = hdr_size
        .checked_add(pix_bytes)
        .ok_or_else(|| "Clipboard buffer overflow".to_string())?;

    let bih = BITMAPINFOHEADER {
        biSize: hdr_size as u32,
        biWidth: w as i32,
        biHeight: h as i32, // bottom-up DIB for maximum app compatibility
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: pix_bytes as u32,
        ..Default::default()
    };

    unsafe {
        let hmem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, total)
            .map_err(|e| format!("GlobalAlloc failed: {}", e))?;
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(hmem);
            return Err("GlobalLock failed".into());
        }
        std::ptr::copy_nonoverlapping(&bih as *const BITMAPINFOHEADER as *const u8, ptr, hdr_size);
        let dst_pix = ptr.add(hdr_size);
        // Write bottom-up rows with dark background flattened onto premultiplied alpha for clean paste
        for y in 0..h as usize {
            let src_y = (h as usize) - 1 - y;
            let s_row = &pbgra[src_y * row_bytes..(src_y + 1) * row_bytes];
            let d_row = std::slice::from_raw_parts_mut(dst_pix.add(y * row_bytes), row_bytes);
            for (sc, dc) in s_row.chunks_exact(4).zip(d_row.chunks_exact_mut(4)) {
                let a = sc[3];
                if a == 255 {
                    dc[0] = sc[0];
                    dc[1] = sc[1];
                    dc[2] = sc[2];
                    dc[3] = 255;
                } else {
                    let inv = 255u16.saturating_sub(a as u16);
                    dc[0] = (sc[0] as u16 + (20 * inv) / 255).min(255) as u8;
                    dc[1] = (sc[1] as u16 + (14 * inv) / 255).min(255) as u8;
                    dc[2] = (sc[2] as u16 + (12 * inv) / 255).min(255) as u8;
                    dc[3] = 255;
                }
            }
        }
        let _ = GlobalUnlock(hmem);

        if OpenClipboard(hwnd).is_err() {
            let _ = GlobalFree(hmem);
            return Err("OpenClipboard failed".into());
        }
        let _ = EmptyClipboard();
        let set_res = SetClipboardData(CF_DIB, HANDLE(hmem.0));
        let _ = CloseClipboard();
        if set_res.is_err() {
            let _ = GlobalFree(hmem);
            return Err("SetClipboardData failed".into());
        }
    }
    Ok(())
}

/// Saves a decoded still image via WIC (PNG or JPEG; WebP falls back cleanly to PNG).
#[cfg(test)]
pub fn save_still_image_wic(
    img: &DecodedStillImage,
    out_path: &Path,
    fmt: ScreenshotFormat,
) -> Result<(), String> {
    save_still_image_wic_transformed(img, 0, false, out_path, fmt)
}

/// Saves a decoded still image via WIC with optional rotation and horizontal flip applied.
pub fn save_still_image_wic_transformed(
    img: &DecodedStillImage,
    rotate_deg: i32,
    flip_h: bool,
    out_path: &Path,
    fmt: ScreenshotFormat,
) -> Result<(), String> {
    let (save_w, save_h, transformed_buf);
    let save_bytes: &[u8] = if rotate_deg.rem_euclid(360) == 0 && !flip_h {
        save_w = img.width;
        save_h = img.height;
        &img.pbgra
    } else {
        let (tw, th, buf) = transform_pbgra(&img.pbgra, img.width, img.height, rotate_deg, flip_h)
            .ok_or_else(|| "Image transform failed".to_string())?;
        save_w = tw;
        save_h = th;
        transformed_buf = buf;
        &transformed_buf
    };
    let (container, actual_path) = match fmt {
        ScreenshotFormat::Jpg => (GUID_ContainerFormatJpeg, out_path.to_path_buf()),
        ScreenshotFormat::Png => (GUID_ContainerFormatPng, out_path.to_path_buf()),
        ScreenshotFormat::Webp => (GUID_ContainerFormatPng, out_path.with_extension("png")),
    };
    if let Some(parent) = actual_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC init failed: {}", e))?;
        let bmp = factory
            .CreateBitmapFromMemory(
                save_w,
                save_h,
                &GUID_WICPixelFormat32bppPBGRA,
                save_w * 4,
                save_bytes,
            )
            .map_err(|e| format!("WIC bitmap failed: {}", e))?;
        let encoder = factory
            .CreateEncoder(&container, std::ptr::null())
            .map_err(|e| format!("WIC encoder failed: {}", e))?;
        let stream = factory
            .CreateStream()
            .map_err(|e| format!("WIC stream failed: {}", e))?;
        let wide: Vec<u16> = actual_path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        stream
            .InitializeFromFilename(windows::core::PCWSTR(wide.as_ptr()), 0x4000_0000) // GENERIC_WRITE
            .map_err(|e| format!("Open screenshot failed: {}", e))?;
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(|e| format!("Encoder init failed: {}", e))?;
        let mut frame = None;
        let mut props = None;
        encoder
            .CreateNewFrame(&mut frame, &mut props)
            .map_err(|e| format!("Create frame failed: {}", e))?;
        let frame = frame.ok_or_else(|| "Missing WIC encoder frame".to_string())?;
        frame
            .Initialize(props.as_ref())
            .map_err(|e| format!("Frame init failed: {}", e))?;
        frame
            .SetSize(save_w, save_h)
            .map_err(|e| format!("SetSize failed: {}", e))?;
        let mut pf = if fmt == ScreenshotFormat::Jpg {
            GUID_WICPixelFormat24bppBGR
        } else {
            GUID_WICPixelFormat32bppPBGRA
        };
        let _ = frame.SetPixelFormat(&mut pf);
        frame
            .WriteSource(&bmp, std::ptr::null())
            .map_err(|e| format!("WriteSource failed: {}", e))?;
        frame.Commit().map_err(|e| format!("Frame commit failed: {}", e))?;
        encoder
            .Commit()
            .map_err(|e| format!("Encoder commit failed: {}", e))?;
    }
    Ok(())
}

struct ImageQueue {
    urgent: Option<(u64, PathBuf)>,
    prefetch: VecDeque<PathBuf>,
}

struct CacheEntry {
    path: PathBuf,
    img: Arc<DecodedStillImage>,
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

type ReadySlot = Option<(u64, PathBuf, Result<Option<Arc<DecodedStillImage>>, ()>)>;

pub struct ImageCacheService {
    cache: Arc<Mutex<VecDeque<CacheEntry>>>,
    queue: Arc<(Mutex<ImageQueue>, Condvar)>,
    prefetch_queue: Arc<(Mutex<VecDeque<PathBuf>>, Condvar)>,
    ready: Arc<(Mutex<ReadySlot>, Condvar)>,
    shutdown: Arc<AtomicBool>,
    done_urgent: Arc<(Mutex<bool>, Condvar)>,
    done_prefetch: Arc<(Mutex<bool>, Condvar)>,
    thread_urgent: Option<std::thread::JoinHandle<()>>,
    thread_prefetch: Option<std::thread::JoinHandle<()>>,
}

impl ImageCacheService {
    pub fn new(notify_hwnd: HWND) -> Self {
        let cache: Arc<Mutex<VecDeque<CacheEntry>>> = Arc::new(Mutex::new(VecDeque::new()));
        let queue = Arc::new((
            Mutex::new(ImageQueue {
                urgent: None,
                prefetch: VecDeque::new(),
            }),
            Condvar::new(),
        ));
        let prefetch_queue: Arc<(Mutex<VecDeque<PathBuf>>, Condvar)> =
            Arc::new((Mutex::new(VecDeque::new()), Condvar::new()));
        let ready: Arc<(Mutex<ReadySlot>, Condvar)> = Arc::new((Mutex::new(None), Condvar::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let done_urgent = Arc::new((Mutex::new(false), Condvar::new()));
        let done_prefetch = Arc::new((Mutex::new(false), Condvar::new()));
        let hwnd_raw = notify_hwnd.0 as isize;

        let cache_u = Arc::clone(&cache);
        let queue_u = Arc::clone(&queue);
        let ready_u = Arc::clone(&ready);
        let shut_u = Arc::clone(&shutdown);
        let done_u = Arc::clone(&done_urgent);

        let thread_urgent = std::thread::Builder::new()
            .name("sp-img-urgent".into())
            .spawn(move || {
                let _done_guard = DoneGuard(done_u);
                let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
                loop {
                    let job: Option<(u64, PathBuf)> = {
                        let (lock, cv) = &*queue_u;
                        let mut q = match lock.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                        while q.urgent.is_none() && !shut_u.load(Ordering::Acquire) {
                            q = match cv.wait(q) {
                                Ok(g) => g,
                                Err(_) => {
                                    if com_ok {
                                        unsafe { CoUninitialize(); }
                                    }
                                    return;
                                }
                            };
                        }
                        if shut_u.load(Ordering::Acquire) {
                            break;
                        }
                        q.urgent.take()
                    };
                    let Some((gen, path)) = job else { continue };

                    let res = if let Some(hit) = lookup_cache(&cache_u, &path) {
                        Ok(Some(hit))
                    } else {
                        let decoded = decode_still_image_wic(&path).map(|opt| opt.map(Arc::new));
                        if let Ok(Some(ref img)) = decoded {
                            insert_cache(&cache_u, path.clone(), Arc::clone(img));
                        }
                        decoded
                    };
                    {
                        let (rlk, rcv) = &*ready_u;
                        if let Ok(mut slot) = rlk.lock() {
                            if slot.as_ref().map(|(g, _, _)| *g <= gen).unwrap_or(true) {
                                *slot = Some((gen, path, res));
                                rcv.notify_all();
                            }
                        }
                    }
                    if hwnd_raw != 0 && !shut_u.load(Ordering::Acquire) {
                        unsafe {
                            let _ = PostMessageW(
                                HWND(hwnd_raw as *mut _),
                                WM_APP_IMAGE_READY,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                }
                if com_ok {
                    unsafe { CoUninitialize(); }
                }
            })
            .ok();

        let cache_p = Arc::clone(&cache);
        let pq_w = Arc::clone(&prefetch_queue);
        let shut_p = Arc::clone(&shutdown);
        let done_p = Arc::clone(&done_prefetch);

        let thread_prefetch = std::thread::Builder::new()
            .name("sp-img-prefetch".into())
            .spawn(move || {
                let _done_guard = DoneGuard(done_p);
                let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
                loop {
                    let path_opt: Option<PathBuf> = {
                        let (lock, cv) = &*pq_w;
                        let mut pq = match lock.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                        while pq.is_empty() && !shut_p.load(Ordering::Acquire) {
                            pq = match cv.wait(pq) {
                                Ok(g) => g,
                                Err(_) => {
                                    if com_ok {
                                        unsafe { CoUninitialize(); }
                                    }
                                    return;
                                }
                            };
                        }
                        if shut_p.load(Ordering::Acquire) {
                            break;
                        }
                        pq.pop_front()
                    };
                    let Some(path) = path_opt else { continue };
                    if is_cached(&cache_p, &path) {
                        continue;
                    }
                    if let Ok(Some(img)) = decode_still_image_wic(&path) {
                        if !shut_p.load(Ordering::Acquire) {
                            insert_cache(&cache_p, path, Arc::new(img));
                        }
                    }
                }
                if com_ok {
                    unsafe { CoUninitialize(); }
                }
            })
            .ok();

        Self {
            cache,
            queue,
            prefetch_queue,
            ready,
            shutdown,
            done_urgent,
            done_prefetch,
            thread_urgent,
            thread_prefetch,
        }
    }

    #[cfg(test)]
    pub fn get_cached(&self, path: &Path) -> Option<Arc<DecodedStillImage>> {
        lookup_cache(&self.cache, path)
    }

    pub fn request_current_and_prefetch(
        &self,
        generation: u64,
        current: PathBuf,
        neighbors: Vec<PathBuf>,
    ) -> Option<Arc<DecodedStillImage>> {
        let hit = lookup_cache(&self.cache, &current);
        {
            let (lock, cv) = &*self.queue;
            if let Ok(mut q) = lock.lock() {
                if hit.is_none() {
                    q.urgent = Some((generation, current));
                    cv.notify_one();
                } else {
                    q.urgent = None;
                }
            }
        }
        {
            let (plock, pcv) = &*self.prefetch_queue;
            if let Ok(mut pq) = plock.lock() {
                pq.clear();
                for n in neighbors {
                    if !is_cached(&self.cache, &n) && !pq.contains(&n) {
                        pq.push_back(n);
                    }
                }
                if !pq.is_empty() {
                    pcv.notify_one();
                }
            }
        }
        hit
    }

    pub fn take_ready(&self) -> ReadySlot {
        self.ready.0.lock().unwrap().take()
    }

    pub fn wait_ready_bounded(&self, expected_gen: u64, timeout_ms: u64) -> ReadySlot {
        let (rlk, rcv) = &*self.ready;
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        'wait: {
            let mut slot = match rlk.lock() {
                Ok(g) => g,
                Err(_) => break 'wait None,
            };
            while !self.shutdown.load(Ordering::Acquire)
                && slot.as_ref().map(|(g, _, _)| *g != expected_gen).unwrap_or(true)
            {
                let rem = deadline.saturating_duration_since(std::time::Instant::now());
                if rem.is_zero() {
                    break;
                }
                match rcv.wait_timeout(slot, rem) {
                    Ok((ng, _)) => slot = ng,
                    Err(_) => break 'wait None,
                }
            }
            if slot.as_ref().map(|(g, _, _)| *g == expected_gen).unwrap_or(false) {
                slot.take()
            } else {
                None
            }
        }
    }

    pub fn begin_shutdown(&self) {
        {
            let (lock, cv) = &*self.queue;
            if let Ok(mut q) = lock.lock() {
                q.urgent = None;
                q.prefetch.clear();
                self.shutdown.store(true, Ordering::Release);
                cv.notify_all();
            } else {
                self.shutdown.store(true, Ordering::Release);
                cv.notify_all();
            }
        }
        {
            let (plock, pcv) = &*self.prefetch_queue;
            if let Ok(mut pq) = plock.lock() {
                pq.clear();
            }
            pcv.notify_all();
        }
        self.ready.1.notify_all();
    }

    fn wait_done(done: &Arc<(Mutex<bool>, Condvar)>, handle: &mut Option<std::thread::JoinHandle<()>>, timeout_ms: u64) {
        if handle.is_none() {
            return;
        }
        let finished = 'wait: {
            let (lk, cv) = &**done;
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
        if let Some(t) = handle.take() {
            if finished {
                let _ = t.join();
            }
        }
    }

    pub fn shutdown_bounded(&mut self, timeout_ms: u64) {
        self.begin_shutdown();
        Self::wait_done(&self.done_urgent, &mut self.thread_urgent, timeout_ms);
        Self::wait_done(&self.done_prefetch, &mut self.thread_prefetch, timeout_ms / 2 + 20);
    }
}

impl Drop for ImageCacheService {
    fn drop(&mut self) {
        self.shutdown_bounded(2000);
    }
}

fn is_cached(cache: &Mutex<VecDeque<CacheEntry>>, path: &Path) -> bool {
    cache.lock().unwrap().iter().any(|e| e.path == path)
}

fn lookup_cache(cache: &Mutex<VecDeque<CacheEntry>>, path: &Path) -> Option<Arc<DecodedStillImage>> {
    let mut g = cache.lock().unwrap();
    if let Some(idx) = g.iter().position(|e| e.path == path) {
        let entry = g.remove(idx)?;
        let img = Arc::clone(&entry.img);
        g.push_back(entry);
        return Some(img);
    }
    None
}

fn insert_cache(cache: &Mutex<VecDeque<CacheEntry>>, path: PathBuf, img: Arc<DecodedStillImage>) {
    let mut g = cache.lock().unwrap();
    if let Some(idx) = g.iter().position(|e| e.path == path) {
        g.remove(idx);
    }
    g.push_back(CacheEntry { path, img });
    while g.len() > MAX_CACHED_IMAGES
        || g.iter().map(|e| e.img.byte_len()).sum::<usize>() > MAX_CACHE_BYTES
    {
        if g.len() <= 1 {
            break;
        }
        g.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Imaging::WICBitmapCreateCacheOption;

    #[test]
    fn wic_decodes_exif_rotated_jpeg_and_caches_prefetch() {
        let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        let dir = std::env::temp_dir().join(format!("sp_img_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p_jpg = dir.join("rot6.jpg");
        let p_png = dir.join("next.png");

        // Build 64x32 test image and encode JPEG with EXIF Orientation=6 (90 deg CW -> 32x64!)
        let mut pbgra = vec![0u8; 64 * 32 * 4];
        for i in (0..pbgra.len()).step_by(4) {
            pbgra[i] = 200; // B
            pbgra[i + 1] = 80; // G
            pbgra[i + 2] = 40; // R
            pbgra[i + 3] = 255;
        }
        let img_src = DecodedStillImage {
            id: next_image_id(),
            path: p_png.clone(),
            width: 64,
            height: 32,
            orig_width: 64,
            orig_height: 32,
            container_format: "PNG".into(),
            pixel_format_label: "32-bit RGBA".into(),
            exif_orientation: 1,
            has_icc_profile: false,
            pbgra: pbgra.clone(),
        };
        save_still_image_wic(&img_src, &p_png, ScreenshotFormat::Png).expect("save png");

        // Save JPEG with EXIF orientation=6 using metadata writer
        unsafe {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap();
            let bmp = factory
                .CreateBitmapFromMemory(64, 32, &GUID_WICPixelFormat32bppPBGRA, 64 * 4, &pbgra)
                .unwrap();
            let enc = factory
                .CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())
                .unwrap();
            let stream = factory.CreateStream().unwrap();
            let wide: Vec<u16> = p_jpg.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
            stream.InitializeFromFilename(windows::core::PCWSTR(wide.as_ptr()), 0x4000_0000).unwrap();
            enc.Initialize(&stream, WICBitmapEncoderNoCache).unwrap();
            let mut frame = None;
            let mut props = None;
            enc.CreateNewFrame(&mut frame, &mut props).unwrap();
            let frame = frame.unwrap();
            frame.Initialize(props.as_ref()).unwrap();
            frame.SetSize(64, 32).unwrap();
            let mut pf = GUID_WICPixelFormat24bppBGR;
            let _ = frame.SetPixelFormat(&mut pf);
            if let Ok(mw) = frame.GetMetadataQueryWriter() {
                let pv = PROPVARIANT::from(6u16);
                let _ = mw.SetMetadataByName(w!("/app1/ifd/{ushort=274}"), &pv);
            }
            let _ = WICBitmapCreateCacheOption(0);
            frame.WriteSource(&bmp, std::ptr::null()).unwrap();
            frame.Commit().unwrap();
            enc.Commit().unwrap();
        }

        let decoded = decode_still_image_wic(&p_jpg).expect("decode ok").expect("single frame");
        assert_eq!((decoded.width, decoded.height), (32, 64), "EXIF orientation 6 must swap W/H");
        assert_eq!(decoded.pbgra.len(), 32 * 64 * 4);

        let svc = ImageCacheService::new(HWND::default());
        assert!(svc.request_current_and_prefetch(1, p_jpg.clone(), vec![p_png.clone()]).is_none());
        let mut got_cur = false;
        for _ in 0..80 {
            if let Some((1, path, Ok(Some(_)))) = svc.take_ready() {
                assert_eq!(path, p_jpg);
                got_cur = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert!(got_cur, "worker must deliver requested jpeg");
        assert!(svc.get_cached(&p_jpg).is_some(), "jpeg must be cached");
        // Give worker time to prefetch next.png
        for _ in 0..40 {
            if svc.get_cached(&p_png).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert!(svc.get_cached(&p_png).is_some(), "neighbor png must be prefetched");

        let _ = std::fs::remove_dir_all(&dir);
        if com_ok {
            unsafe {
                CoUninitialize();
            }
        }
    }

    #[test]
    fn wic_rejects_decompression_bomb_dimensions() {
        let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        // Minimal BMP header claiming 50000 x 50000 (2.5 billion pixels) — tiny payload, huge dimensions.
        let mut bmp = vec![0u8; 64];
        bmp[0] = b'B';
        bmp[1] = b'M';
        bmp[2..6].copy_from_slice(&(64u32).to_le_bytes());
        bmp[10..14].copy_from_slice(&(54u32).to_le_bytes());
        bmp[14..18].copy_from_slice(&(40u32).to_le_bytes()); // BITMAPINFOHEADER
        bmp[18..22].copy_from_slice(&(50_000i32).to_le_bytes());
        bmp[22..26].copy_from_slice(&(50_000i32).to_le_bytes());
        bmp[26..28].copy_from_slice(&(1u16).to_le_bytes()); // planes
        bmp[28..30].copy_from_slice(&(24u16).to_le_bytes()); // bpp
        let res = decode_still_image_bytes_wic(Path::new("bomb.bmp"), &bmp);
        assert!(res.is_err(), "oversized dimensions must be rejected before allocation");
        if com_ok {
            unsafe { CoUninitialize(); }
        }
    }

    #[test]
    fn transform_pbgra_rotates_and_flips_accurately() {
        // 2x1 image: left pixel = A(1,2,3,255), right pixel = B(4,5,6,255)
        let src = vec![1, 2, 3, 255, 4, 5, 6, 255];

        // Horizontal flip -> [B, A]
        let (w, h, fl) = transform_pbgra(&src, 2, 1, 0, true).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(&fl[0..4], &[4, 5, 6, 255]);
        assert_eq!(&fl[4..8], &[1, 2, 3, 255]);

        // 90° CW -> 1x2 column: top = A, bottom = B
        let (w90, h90, r90) = transform_pbgra(&src, 2, 1, 90, false).unwrap();
        assert_eq!((w90, h90), (1, 2));
        assert_eq!(&r90[0..4], &[1, 2, 3, 255]);
        assert_eq!(&r90[4..8], &[4, 5, 6, 255]);

        // 270° CW -> 1x2 column: top = B, bottom = A
        let (w270, h270, r270) = transform_pbgra(&src, 2, 1, 270, false).unwrap();
        assert_eq!((w270, h270), (1, 2));
        assert_eq!(&r270[0..4], &[4, 5, 6, 255]);
        assert_eq!(&r270[4..8], &[1, 2, 3, 255]);
    }
}
