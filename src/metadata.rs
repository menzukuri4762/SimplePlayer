use lofty::config::ParseOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use windows::core::{w, Interface, PCWSTR, PROPVARIANT};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapSource, IWICColorContext,
    IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapInterpolationModeHighQualityCubic,
    WICBitmapPaletteTypeCustom, WICBitmapTransformFlipHorizontal, WICBitmapTransformFlipVertical,
    WICBitmapTransformOptions, WICBitmapTransformRotate180, WICBitmapTransformRotate270,
    WICBitmapTransformRotate90, WICDecodeMetadataCacheOnLoad, WICRect,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_THUMBNAILONLY,
};

static NEXT_IMAGE_ID: AtomicU64 = AtomicU64::new(1);
const COVER_TARGET_SIZE: u32 = 480;

pub fn next_image_id() -> u64 {
    NEXT_IMAGE_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct AudioPreloadInfo {
    pub sample_rate: Option<i64>,
    pub replaygain_lufs: Option<(f64, Option<f64>)>,
}

/// Fast (<1ms) synchronous header & ReplayGain/R128 probe called BEFORE `mpv loadfile`.
/// Skips embedded picture buffers so files with large cover art still parse instantaneously.
/// Returns both the native sample rate (preventing mid-playback `ao-reload` in IntegerMultiple
/// upsampling mode) and embedded ReplayGain/R128 track tags (for 0ms Track-LUFS loudness gain).
pub fn read_audio_preload_info_quick(path: &Path) -> AudioPreloadInfo {
    let opts = ParseOptions::new().read_cover_art(false);
    let tagged_opt = Probe::open(path)
        .ok()
        .and_then(|p| p.options(opts).guess_file_type().ok())
        .and_then(|p| p.read().ok())
        .or_else(|| Probe::open(path).ok().and_then(|p| p.options(opts).read().ok()));

    let mut sample_rate = tagged_opt
        .as_ref()
        .and_then(|t| t.properties().sample_rate())
        .filter(|&sr| sr > 0)
        .map(|sr| sr as i64);
    if sample_rate.is_none()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("opus"))
            .unwrap_or(false)
    {
        sample_rate = Some(48_000);
    }

    let Some(tagged) = tagged_opt else {
        return AudioPreloadInfo {
            sample_rate,
            replaygain_lufs: None,
        };
    };

    let mut gain_lufs: Option<f64> = None;
    let mut peak_dbfs: Option<f64> = None;

    let parse_db = |raw: &str| -> Option<f64> {
        let s = raw.trim();
        let num = s
            .split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '+' || c == '-'))
            .find(|tok| !tok.is_empty())?;
        num.parse::<f64>().ok().filter(|v| v.is_finite())
    };

    let check_tag = |t: &lofty::tag::Tag, gain_lufs: &mut Option<f64>, peak_dbfs: &mut Option<f64>| {
        for item in t.items() {
            let Some(val) = item.value().text() else { continue };
            match item.key() {
                ItemKey::ReplayGainTrackGain => {
                    if gain_lufs.is_none() {
                        if let Some(rg_db) = parse_db(val) {
                            // Standard ReplayGain 2.0 reference is -18.0 LUFS
                            *gain_lufs = Some(-18.0 - rg_db);
                        }
                    }
                }
                ItemKey::ReplayGainTrackPeak => {
                    if peak_dbfs.is_none() {
                        if let Some(lin) = parse_db(val).filter(|&v| v > 1e-6 && v <= 4.0) {
                            *peak_dbfs = Some(20.0 * lin.log10());
                        }
                    }
                }
                ItemKey::Unknown(k) => {
                    let ku = k.trim().to_ascii_uppercase();
                    if gain_lufs.is_none() && (ku == "REPLAYGAIN_TRACK_GAIN" || ku == "TXXX:REPLAYGAIN_TRACK_GAIN") {
                        if let Some(rg_db) = parse_db(val) {
                            *gain_lufs = Some(-18.0 - rg_db);
                        }
                    } else if gain_lufs.is_none() && ku == "R128_TRACK_GAIN" {
                        // Opus R128_TRACK_GAIN is Q7.8 fixed-point dB relative to -23.0 LUFS
                        if let Ok(q78) = val.trim().parse::<i32>() {
                            let rg_db = (q78 as f64) / 256.0;
                            *gain_lufs = Some(-23.0 - rg_db);
                        }
                    } else if peak_dbfs.is_none() && (ku == "REPLAYGAIN_TRACK_PEAK" || ku == "TXXX:REPLAYGAIN_TRACK_PEAK") {
                        if let Some(lin) = parse_db(val).filter(|&v| v > 1e-6 && v <= 4.0) {
                            *peak_dbfs = Some(20.0 * lin.log10());
                        }
                    }
                }
                _ => {}
            }
        }
    };

    if let Some(pt) = tagged.primary_tag() {
        check_tag(pt, &mut gain_lufs, &mut peak_dbfs);
    }
    for t in tagged.tags() {
        if gain_lufs.is_some() && peak_dbfs.is_some() {
            break;
        }
        check_tag(t, &mut gain_lufs, &mut peak_dbfs);
    }

    AudioPreloadInfo {
        sample_rate,
        replaygain_lufs: gain_lufs.map(|lufs| (lufs, peak_dbfs)),
    }
}

#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub pbgra: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct AudioMeta {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub year: Option<u32>,
    pub track: Option<u32>,
    pub track_total: Option<u32>,
    pub genre: String,
    pub encoder: String,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u8>,
    pub channels: Option<u8>,
    pub audio_bitrate_kbps: Option<u32>,
    pub overall_bitrate_kbps: Option<u32>,
    pub duration_sec: Option<f64>,
    pub file_type_label: String,
    pub cover: Option<DecodedImage>,
    pub accent_rgb: Option<(f32, f32, f32)>,
}

fn format_lofty_file_type(ft: lofty::file::FileType) -> String {
    match format!("{:?}", ft).as_str() {
        "Flac" => "FLAC".into(),
        "Mpeg" => "MP3 (MPEG Audio)".into(),
        "Mp4" => "M4A / AAC (MP4)".into(),
        "Opus" => "Opus".into(),
        "Vorbis" => "Ogg Vorbis".into(),
        "Wav" => "WAV (PCM)".into(),
        "Aiff" => "AIFF".into(),
        "WavPack" => "WavPack".into(),
        "Ape" => "Monkey's Audio (APE)".into(),
        "Mpc" => "Musepack (MPC)".into(),
        "Speex" => "Speex".into(),
        "Aac" => "AAC".into(),
        other => other.to_string(),
    }
}

pub fn read_audio_metadata(path: &Path) -> AudioMeta {
    let fallback_title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown")
        .to_string();

    let mut meta = AudioMeta {
        title: fallback_title,
        ..Default::default()
    };

    // 1. Sniff file type from bytes first so mislabeled extensions still parse, fallback to extension probe
    let tagged_opt = Probe::open(path)
        .ok()
        .and_then(|p| p.guess_file_type().ok())
        .and_then(|p| p.read().ok())
        .or_else(|| Probe::open(path).ok().and_then(|p| p.read().ok()));

    if let Some(tagged) = tagged_opt {
        meta.file_type_label = format_lofty_file_type(tagged.file_type());
        let props = tagged.properties();
        meta.sample_rate = props.sample_rate();
        meta.bit_depth = props.bit_depth();
        meta.channels = props.channels();
        meta.audio_bitrate_kbps = props.audio_bitrate();
        meta.overall_bitrate_kbps = props.overall_bitrate();
        let dur_s = props.duration().as_secs_f64();
        if dur_s > 0.0 {
            meta.duration_sec = Some(dur_s);
        }

        let mut all_tags = Vec::new();
        if let Some(pt) = tagged.primary_tag() {
            all_tags.push(pt);
        }
        for t in tagged.tags() {
            if !all_tags.iter().any(|existing| std::ptr::eq(*existing, t)) {
                all_tags.push(t);
            }
        }

        let mut title_found = false;
        let mut front_pics: Vec<&[u8]> = Vec::new();
        let mut other_pics: Vec<&[u8]> = Vec::new();

        for t in all_tags {
            if !title_found {
                if let Some(title) = t.title() {
                    if !title.trim().is_empty() {
                        meta.title = title.into_owned();
                        title_found = true;
                    }
                }
            }
            if meta.artist.is_empty() {
                if let Some(artist) = t.artist() {
                    if !artist.trim().is_empty() {
                        meta.artist = artist.into_owned();
                    }
                }
            }
            if meta.album.is_empty() {
                if let Some(album) = t.album() {
                    if !album.trim().is_empty() {
                        meta.album = album.into_owned();
                    }
                }
            }
            if meta.year.is_none() {
                meta.year = t.year();
            }
            if meta.track.is_none() {
                meta.track = t.track();
            }
            if meta.track_total.is_none() {
                meta.track_total = t.track_total();
            }
            if meta.genre.is_empty() {
                if let Some(genre) = t.genre() {
                    if !genre.trim().is_empty() {
                        meta.genre = genre.into_owned();
                    }
                }
            }
            if meta.encoder.is_empty() {
                if let Some(enc) = t
                    .get_string(&ItemKey::EncoderSoftware)
                    .or_else(|| t.get_string(&ItemKey::EncoderSettings))
                {
                    if !enc.trim().is_empty() {
                        meta.encoder = enc.to_string();
                    }
                }
            }
            for pic in t.pictures() {
                if pic.pic_type() == PictureType::CoverFront {
                    front_pics.push(pic.data());
                } else {
                    other_pics.push(pic.data());
                }
            }
        }

        for bytes in front_pics.into_iter().chain(other_pics.into_iter()) {
            if let Some(img) = decode_cover_square_wic(bytes, COVER_TARGET_SIZE) {
                meta.cover = Some(img);
                break;
            }
        }
    }

    // 2. Folder artwork fallback (cover/folder/front/album/albumart/<track_stem>.{jpg,jpeg,png,webp,bmp})
    if meta.cover.is_none() {
        meta.cover = load_folder_cover(path, COVER_TARGET_SIZE);
    }

    // 3. Windows Shell thumbnail fallback (covers WMA/ASF/MKV/WebM/DSF/WAV where Explorer & VLC show art)
    if meta.cover.is_none() {
        meta.cover = load_shell_thumbnail_square(path, COVER_TARGET_SIZE);
    }

    meta.accent_rgb = meta.cover.as_ref().and_then(extract_cover_accent_rgb);
    meta
}

fn rgb_to_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let s = if max > 1e-5 { d / max } else { 0.0 };
    let h = if d <= 1e-5 {
        0.0
    } else if (max - r).abs() < 1e-5 {
        ((g - b) / d).rem_euclid(6.0) / 6.0
    } else if (max - g).abs() < 1e-5 {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    (h, s, max)
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let h6 = h.rem_euclid(1.0) * 6.0;
    let c = v * s;
    let x = c * (1.0 - (h6 % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match h6 as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    ((r + m).clamp(0.0, 1.0), (g + m).clamp(0.0, 1.0), (b + m).clamp(0.0, 1.0))
}

/// Extracts a pleasant, legible dominant hue from album cover art (returns `None` for gray/mono art).
pub fn extract_cover_accent_rgb(img: &DecodedImage) -> Option<(f32, f32, f32)> {
    const BINS: usize = 24;
    let mut weight = [0.0f32; BINS];
    let mut cos_sum = [0.0f32; BINS];
    let mut sin_sum = [0.0f32; BINS];
    let mut sat_sum = [0.0f32; BINS];
    let mut val_sum = [0.0f32; BINS];

    let w = img.width as usize;
    let h = img.height as usize;
    if w == 0 || h == 0 || img.pbgra.len() < w * h * 4 {
        return None;
    }
    let step = (w.min(h) / 48).max(1);
    let mut y = 0usize;
    while y < h {
        let mut x = 0usize;
        while x < w {
            let off = (y * w + x) * 4;
            let a = img.pbgra[off + 3];
            if a > 32 {
                let af = a as f32 / 255.0;
                let b = (img.pbgra[off] as f32 / 255.0 / af).clamp(0.0, 1.0);
                let g = (img.pbgra[off + 1] as f32 / 255.0 / af).clamp(0.0, 1.0);
                let r = (img.pbgra[off + 2] as f32 / 255.0 / af).clamp(0.0, 1.0);
                let (hue, sat, val) = rgb_to_hsv(r, g, b);
                if sat >= 0.16 && val >= 0.18 {
                    let wt = sat * sat * val * (1.0 - (val - 0.60).abs()).max(0.15);
                    let bin = ((hue * BINS as f32).floor() as usize) % BINS;
                    let ang = hue * std::f32::consts::TAU;
                    weight[bin] += wt;
                    cos_sum[bin] += ang.cos() * wt;
                    sin_sum[bin] += ang.sin() * wt;
                    sat_sum[bin] += sat * wt;
                    val_sum[bin] += val * wt;
                }
            }
            x += step;
        }
        y += step;
    }

    let mut best_bin = 0usize;
    let mut best_score = 0.0f32;
    for i in 0..BINS {
        let prev = (i + BINS - 1) % BINS;
        let next = (i + 1) % BINS;
        let score = weight[prev] * 0.45 + weight[i] + weight[next] * 0.45;
        if score > best_score {
            best_score = score;
            best_bin = i;
        }
    }
    if best_score < 0.5 {
        return None;
    }
    let prev = (best_bin + BINS - 1) % BINS;
    let next = (best_bin + 1) % BINS;
    let mut wt_tot = 0.0f32;
    let mut c_tot = 0.0f32;
    let mut s_tot = 0.0f32;
    let mut sat_tot = 0.0f32;
    let mut val_tot = 0.0f32;
    for (idx, factor) in [(prev, 0.5_f32), (best_bin, 1.0), (next, 0.5)] {
        wt_tot += weight[idx] * factor;
        c_tot += cos_sum[idx] * factor;
        s_tot += sin_sum[idx] * factor;
        sat_tot += sat_sum[idx] * factor;
        val_tot += val_sum[idx] * factor;
    }
    if wt_tot <= 1e-4 {
        return None;
    }
    let hue = (s_tot.atan2(c_tot) / std::f32::consts::TAU).rem_euclid(1.0);
    let sat = (sat_tot / wt_tot).clamp(0.46, 0.80);
    let val = (val_tot / wt_tot).clamp(0.76, 0.96);
    Some(hsv_to_rgb(hue, sat, val))
}

fn load_folder_cover(audio_path: &Path, target_size: u32) -> Option<DecodedImage> {
    let parent = audio_path.parent()?;
    let stem = audio_path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.to_string());
    let mut names: Vec<String> = vec![
        "cover".into(),
        "folder".into(),
        "front".into(),
        "album".into(),
        "albumart".into(),
    ];
    if let Some(st) = stem {
        if !st.is_empty() {
            names.push(st);
        }
    }
    for base in names {
        for ext in ["jpg", "jpeg", "png", "webp", "bmp"] {
            let cand = parent.join(format!("{}.{}", base, ext));
            if cand.is_file() {
                let len = std::fs::metadata(&cand).map(|m| m.len()).unwrap_or(0);
                if len == 0 || len > MAX_COVER_BYTES {
                    continue;
                }
                if let Ok(bytes) = std::fs::read(&cand) {
                    if let Some(img) = decode_cover_square_wic(&bytes, target_size) {
                        return Some(img);
                    }
                }
            }
        }
    }
    None
}

const MAX_COVER_BYTES: u64 = 32 * 1024 * 1024;
const MAX_COVER_DECODE_DIM: u32 = 16384;
const MAX_COVER_DECODE_PIXELS: u64 = 64_000_000;
const MAX_THUMB_DIM: u32 = 4096;

fn load_shell_thumbnail_square(path: &Path, target_size: u32) -> Option<DecodedImage> {
    let wide: Vec<u16> = path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let sz = SIZE {
            cx: target_size as i32,
            cy: target_size as i32,
        };
        let hbmp = factory.GetImage(sz, SIIGBF_THUMBNAILONLY).ok()?;
        let mut bm = BITMAP::default();
        let obj_bytes = GetObjectW(
            hbmp,
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut _ as *mut _),
        );
        if obj_bytes == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
            let _ = DeleteObject(hbmp);
            return None;
        }
        let w = bm.bmWidth as u32;
        let h = bm.bmHeight as u32;
        let Some(buf_bytes) = w
            .checked_mul(h)
            .and_then(|px| px.checked_mul(4))
            .filter(|_| w <= MAX_THUMB_DIM && h <= MAX_THUMB_DIM)
        else {
            let _ = DeleteObject(hbmp);
            return None;
        };
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: bm.bmWidth,
                biHeight: -bm.bmHeight, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut raw = vec![0u8; buf_bytes as usize];
        let hdc = GetDC(None);
        let lines = GetDIBits(
            hdc,
            hbmp,
            0,
            h,
            Some(raw.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        let _ = ReleaseDC(None, hdc);
        let _ = DeleteObject(hbmp);
        if lines == 0 {
            return None;
        }
        // Premultiply straight alpha only; keep PARGB untouched and force opaque when alpha is all zero
        let any_alpha = raw.chunks_exact(4).any(|px| px[3] != 0);
        let already_premul = any_alpha
            && raw
                .chunks_exact(4)
                .all(|px| px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]);
        if !any_alpha {
            for px in raw.chunks_exact_mut(4) {
                px[3] = 255;
            }
        } else if !already_premul {
            for px in raw.chunks_exact_mut(4) {
                let a = px[3] as f32 / 255.0;
                px[0] = (px[0] as f32 * a).round() as u8;
                px[1] = (px[1] as f32 * a).round() as u8;
                px[2] = (px[2] as f32 * a).round() as u8;
            }
        }
        crop_scale_pbgra_square(&raw, w, h, target_size)
    }
}

fn crop_scale_pbgra_square(raw: &[u8], src_w: u32, src_h: u32, dst: u32) -> Option<DecodedImage> {
    if src_w == 0
        || src_h == 0
        || dst == 0
        || src_w > MAX_THUMB_DIM
        || src_h > MAX_THUMB_DIM
        || dst > MAX_THUMB_DIM
    {
        return None;
    }
    let src_stride = src_w.checked_mul(4)?;
    let expected_src = (src_stride as usize).checked_mul(src_h as usize)?;
    if raw.len() < expected_src {
        return None;
    }
    let dst_stride = dst.checked_mul(4)?;
    let dst_total = (dst_stride as usize).checked_mul(dst as usize)?;
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let bmp = factory
            .CreateBitmapFromMemory(
                src_w,
                src_h,
                &GUID_WICPixelFormat32bppPBGRA,
                src_stride,
                &raw[..expected_src],
            )
            .ok()?;
        let crop_side = src_w.min(src_h);
        let crop_x = ((src_w - crop_side) / 2) as i32;
        let crop_y = ((src_h - crop_side) / 2) as i32;
        let clipper = factory.CreateBitmapClipper().ok()?;
        clipper
            .Initialize(
                &bmp,
                &WICRect {
                    X: crop_x,
                    Y: crop_y,
                    Width: crop_side as i32,
                    Height: crop_side as i32,
                },
            )
            .ok()?;
        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&clipper, dst, dst, WICBitmapInterpolationModeHighQualityCubic)
            .ok()?;
        let mut pbgra = vec![0u8; dst_total];
        scaler.CopyPixels(std::ptr::null(), dst_stride, &mut pbgra).ok()?;
        Some(DecodedImage {
            id: next_image_id(),
            width: dst,
            height: dst,
            pbgra,
        })
    }
}

/// Decodes arbitrary cover art bytes via WIC with EXIF rotation, multi-context ICC color
/// profile conversion (CMYK/YCCK/Display-P3/AdobeRGB -> sRGB), aspect-preserving Center-Crop
/// into a square of `target_size x target_size`, and HighQualityCubic resampling.
pub fn decode_cover_square_wic(bytes: &[u8], target_size: u32) -> Option<DecodedImage> {
    if bytes.is_empty()
        || (bytes.len() as u64) > MAX_COVER_BYTES
        || target_size == 0
        || target_size > MAX_THUMB_DIM
    {
        return None;
    }
    let dst_stride = target_size.checked_mul(4)?;
    let dst_total = (dst_stride as usize).checked_mul(target_size as usize)?;
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = factory.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let mut raw_w = 0u32;
        let mut raw_h = 0u32;
        frame.GetSize(&mut raw_w, &mut raw_h).ok()?;
        if raw_w == 0
            || raw_h == 0
            || raw_w > MAX_COVER_DECODE_DIM
            || raw_h > MAX_COVER_DECODE_DIM
            || (raw_w as u64).saturating_mul(raw_h as u64) > MAX_COVER_DECODE_PIXELS
        {
            return None;
        }

        // Check EXIF orientation metadata on both JPEG IFD and root tag paths
        let mut source: IWICBitmapSource = frame.cast().ok()?;
        if let Ok(reader) = frame.GetMetadataQueryReader() {
            for query in [w!("/app1/ifd/{ushort=274}"), w!("/{ushort=274}")] {
                let mut pv = PROPVARIANT::default();
                if reader.GetMetadataByName(query, &mut pv).is_ok() {
                    if let Ok(orient) = u16::try_from(&pv) {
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
                        break;
                    }
                }
            }
        }

        // Convert embedded ICC color profile (CMYK/YCCK/AdobeRGB/Display-P3) -> sRGB PBGRA
        let mut color_converted = false;
        let mut count = 0u32;
        if frame.GetColorContexts(&mut [], &mut count).is_ok() && count > 0 {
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
            let converter = factory.CreateFormatConverter().ok()?;
            converter
                .Initialize(
                    &source,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .ok()?;
            source = converter.cast().ok()?;
        }

        let mut src_w = 0u32;
        let mut src_h = 0u32;
        source.GetSize(&mut src_w, &mut src_h).ok()?;
        if src_w == 0 || src_h == 0 {
            return None;
        }

        let crop_side = src_w.min(src_h);
        let crop_x = ((src_w - crop_side) / 2) as i32;
        let crop_y = ((src_h - crop_side) / 2) as i32;
        let clipper = factory.CreateBitmapClipper().ok()?;
        let crop_rect = WICRect {
            X: crop_x,
            Y: crop_y,
            Width: crop_side as i32,
            Height: crop_side as i32,
        };
        clipper.Initialize(&source, &crop_rect).ok()?;

        let dst = target_size;
        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&clipper, dst, dst, WICBitmapInterpolationModeHighQualityCubic)
            .ok()?;

        let mut pbgra = vec![0u8; dst_total];
        scaler
            .CopyPixels(std::ptr::null(), dst_stride, &mut pbgra)
            .ok()?;

        Some(DecodedImage {
            id: next_image_id(),
            width: dst,
            height: dst,
            pbgra,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_cover_accent_rgb_detects_hue_and_ignores_gray() {
        let make = |b: u8, g: u8, r: u8| DecodedImage {
            id: 1,
            width: 32,
            height: 32,
            pbgra: [b, g, r, 255].repeat(32 * 32),
        };
        let orange = make(20, 120, 240);
        let (or, og, ob) = extract_cover_accent_rgb(&orange).expect("orange accent");
        assert!(or > og && og > ob, "expected warm orange, got ({}, {}, {})", or, og, ob);

        let purple = make(235, 80, 150);
        let (pr, pg, pb) = extract_cover_accent_rgb(&purple).expect("purple accent");
        assert!(pb > pg && pr > pg, "expected purple/magenta, got ({}, {}, {})", pr, pg, pb);

        let gray = make(120, 120, 120);
        assert!(extract_cover_accent_rgb(&gray).is_none(), "gray image must return None");
    }
}
