use lofty::config::ParseOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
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

const MAX_LOFTY_VIDEO_PROBE_BYTES: u64 = 64 * 1024 * 1024;
const MKV_HEADER_PROBE_BYTES: usize = 64 * 1024;
const MIN_AUDIO_SR_HZ: i64 = 8_000;
const MAX_AUDIO_SR_HZ: i64 = 768_000;

fn is_valid_audio_sr(sr: i64) -> bool {
    (MIN_AUDIO_SR_HZ..=MAX_AUDIO_SR_HZ).contains(&sr)
}

fn read_mp4_box_header(file: &mut File, pos: u64, limit: u64) -> Option<(u64, u64, [u8; 4])> {
    if pos.checked_add(8)? > limit {
        return None;
    }
    file.seek(SeekFrom::Start(pos)).ok()?;
    let mut h = [0u8; 8];
    file.read_exact(&mut h).ok()?;
    let size32 = u32::from_be_bytes([h[0], h[1], h[2], h[3]]);
    let fourcc = [h[4], h[5], h[6], h[7]];
    let (box_size, header_len) = if size32 == 1 {
        if pos.checked_add(16)? > limit {
            return None;
        }
        let mut ext = [0u8; 8];
        file.read_exact(&mut ext).ok()?;
        (u64::from_be_bytes(ext), 16u64)
    } else if size32 == 0 {
        (limit - pos, 8u64)
    } else {
        (size32 as u64, 8u64)
    };
    if box_size < header_len || pos.checked_add(box_size)? > limit {
        return None;
    }
    Some((pos + header_len, pos + box_size, fourcc))
}

fn parse_mp4_stsd_audio_sr(
    file: &mut File,
    payload_start: u64,
    payload_end: u64,
    mdhd_timescale: Option<i64>,
) -> Option<i64> {
    if payload_end.saturating_sub(payload_start) < 16 {
        return None;
    }
    file.seek(SeekFrom::Start(payload_start)).ok()?;
    let mut hdr = [0u8; 8];
    file.read_exact(&mut hdr).ok()?;
    let entry_count = u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    if entry_count == 0 {
        return None;
    }

    let (entry_payload_start, entry_end, entry_fourcc) =
        read_mp4_box_header(file, payload_start + 8, payload_end)?;
    if entry_fourcc == *b"Opus" {
        return Some(48_000);
    }

    let entry_payload_len = entry_end.saturating_sub(entry_payload_start);
    let head_len = (entry_payload_len as usize).min(64);
    let mut head = [0u8; 64];
    file.seek(SeekFrom::Start(entry_payload_start)).ok()?;
    file.read_exact(&mut head[..head_len]).ok()?;

    let qt_ver = if head_len >= 10 {
        u16::from_be_bytes([head[8], head[9]])
    } else {
        0
    };

    // QuickTime Sound Sample Description v2 stores an IEEE-754 f64 sample rate at payload offset 32..40
    if qt_ver == 2 && head_len >= 40 {
        let sr_f64 = f64::from_be_bytes([
            head[32], head[33], head[34], head[35], head[36], head[37], head[38], head[39],
        ]);
        if sr_f64.is_finite() {
            let sr = sr_f64.round() as i64;
            if is_valid_audio_sr(sr) {
                return Some(sr);
            }
        }
    }

    let stsd_sr = if head_len >= 28 {
        (u32::from_be_bytes([head[24], head[25], head[26], head[27]]) >> 16) as i64
    } else {
        0
    };

    // Inspect codec-specific child atoms inside AudioSampleEntry for high-rate codecs (FLAC `dfLa` / ALAC `alac`)
    if entry_fourcc == *b"fLaC" || entry_fourcc == *b"alac" {
        let child_off: u64 = match qt_ver {
            1 => 44,
            2 => {
                if head_len >= 32 {
                    u32::from_be_bytes([head[28], head[29], head[30], head[31]])
                        .saturating_sub(8)
                        .max(64) as u64
                } else {
                    64
                }
            }
            _ => 28,
        };
        let mut cpos = entry_payload_start.saturating_add(child_off);
        for _ in 0..16 {
            let Some((cp_start, c_end, c_fourcc)) = read_mp4_box_header(file, cpos, entry_end) else {
                break;
            };
            if c_fourcc == *b"dfLa" && c_end.saturating_sub(cp_start) >= 24 {
                // FullBox (4B) + METADATA_BLOCK_HEADER (4B) + STREAMINFO bytes 10..13 (20-bit sample rate)
                let mut dfla = [0u8; 24];
                if file.seek(SeekFrom::Start(cp_start)).is_ok() && file.read_exact(&mut dfla).is_ok() {
                    if (dfla[4] & 0x7F) == 0 {
                        let sr = (((dfla[18] as u32) << 12)
                            | ((dfla[19] as u32) << 4)
                            | ((dfla[20] as u32) >> 4)) as i64;
                        if is_valid_audio_sr(sr) {
                            return Some(sr);
                        }
                    }
                }
            } else if c_fourcc == *b"alac" && c_end.saturating_sub(cp_start) >= 28 {
                // FullBox (4B) + 24B ALACSpecificConfig (sampleRate u32 BE at offset 24..28)
                let mut alac = [0u8; 28];
                if file.seek(SeekFrom::Start(cp_start)).is_ok() && file.read_exact(&mut alac).is_ok() {
                    let sr = u32::from_be_bytes([alac[24], alac[25], alac[26], alac[27]]) as i64;
                    if is_valid_audio_sr(sr) {
                        return Some(sr);
                    }
                }
            }
            if c_end <= cpos {
                break;
            }
            cpos = c_end;
        }
    }

    // 16.16 fixed-point wraps for sample rates > 65535 Hz (e.g. 88.2k / 96k / 192k); recover from mdhd.timescale
    if let Some(ts) = mdhd_timescale.filter(|&v| v > 65_535 && v <= MAX_AUDIO_SR_HZ) {
        if stsd_sr == 0 || (ts & 0xFFFF) == stsd_sr {
            return Some(ts);
        }
    }
    if is_valid_audio_sr(stsd_sr) {
        return Some(stsd_sr);
    }
    mdhd_timescale.filter(|&ts| is_valid_audio_sr(ts) && ts != 90_000)
}

fn parse_mp4_trak_audio_sr(
    file: &mut File,
    trak_start: u64,
    trak_end: u64,
    budget: &mut usize,
) -> Option<i64> {
    let mut pos = trak_start;
    while pos < trak_end && *budget > 0 {
        *budget -= 1;
        let (p_start, b_end, fourcc) = read_mp4_box_header(file, pos, trak_end)?;
        if fourcc == *b"mdia" {
            let mut is_sound = false;
            let mut mdhd_ts: Option<i64> = None;
            let mut stsd_span: Option<(u64, u64)> = None;
            let mut mpos = p_start;
            while mpos < b_end && *budget > 0 {
                *budget -= 1;
                let Some((mp_start, mb_end, m_fourcc)) = read_mp4_box_header(file, mpos, b_end) else {
                    break;
                };
                match &m_fourcc {
                    b"hdlr" => {
                        if mb_end.saturating_sub(mp_start) >= 12 {
                            let mut hdlr = [0u8; 12];
                            if file.seek(SeekFrom::Start(mp_start)).is_ok()
                                && file.read_exact(&mut hdlr).is_ok()
                            {
                                is_sound = &hdlr[8..12] == b"soun";
                            }
                        }
                    }
                    b"mdhd" => {
                        let len = mb_end.saturating_sub(mp_start);
                        if len >= 16 {
                            let mut mdhd = [0u8; 24];
                            let n = (len as usize).min(24);
                            if file.seek(SeekFrom::Start(mp_start)).is_ok()
                                && file.read_exact(&mut mdhd[..n]).is_ok()
                            {
                                let ver = mdhd[0];
                                let ts = if ver == 1 && n >= 24 {
                                    u32::from_be_bytes([mdhd[20], mdhd[21], mdhd[22], mdhd[23]]) as i64
                                } else {
                                    u32::from_be_bytes([mdhd[12], mdhd[13], mdhd[14], mdhd[15]]) as i64
                                };
                                if ts > 0 {
                                    mdhd_ts = Some(ts);
                                }
                            }
                        }
                    }
                    b"minf" => {
                        let mut ipos = mp_start;
                        while ipos < mb_end && *budget > 0 && stsd_span.is_none() {
                            *budget -= 1;
                            let Some((ip_start, ib_end, i_fourcc)) =
                                read_mp4_box_header(file, ipos, mb_end)
                            else {
                                break;
                            };
                            if &i_fourcc == b"stbl" {
                                let mut spos = ip_start;
                                while spos < ib_end && *budget > 0 {
                                    *budget -= 1;
                                    let Some((sp_start, sb_end, s_fourcc)) =
                                        read_mp4_box_header(file, spos, ib_end)
                                    else {
                                        break;
                                    };
                                    if &s_fourcc == b"stsd" {
                                        stsd_span = Some((sp_start, sb_end));
                                        break;
                                    }
                                    if sb_end <= spos {
                                        break;
                                    }
                                    spos = sb_end;
                                }
                            }
                            if ib_end <= ipos {
                                break;
                            }
                            ipos = ib_end;
                        }
                    }
                    _ => {}
                }
                if mb_end <= mpos {
                    break;
                }
                mpos = mb_end;
            }
            if is_sound {
                if let Some((ss, se)) = stsd_span {
                    if let Some(sr) = parse_mp4_stsd_audio_sr(file, ss, se, mdhd_ts) {
                        return Some(sr);
                    }
                }
                if let Some(ts) = mdhd_ts.filter(|&v| is_valid_audio_sr(v) && v != 90_000) {
                    return Some(ts);
                }
            }
            return None;
        }
        if b_end <= pos {
            break;
        }
        pos = b_end;
    }
    None
}

/// Bounded O(1)-seek ISO BMFF (MP4 / MOV / M4V / M4A) header parser that skips `mdat` and
/// large sample tables to extract the first audio track's sample rate in <1ms even on multi-GB videos.
pub(crate) fn probe_mp4_audio_sample_rate_quick(path: &Path) -> Option<i64> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len < 16 {
        return None;
    }
    let mut pos = 0u64;
    let mut budget = 256usize;
    for _ in 0..64 {
        if pos >= file_len || budget == 0 {
            break;
        }
        let (p_start, b_end, fourcc) = read_mp4_box_header(&mut file, pos, file_len)?;
        if fourcc == *b"moov" {
            let mut mpos = p_start;
            while mpos < b_end && budget > 0 {
                budget -= 1;
                let Some((tp_start, tb_end, t_fourcc)) = read_mp4_box_header(&mut file, mpos, b_end)
                else {
                    break;
                };
                if t_fourcc == *b"trak" {
                    if let Some(sr) = parse_mp4_trak_audio_sr(&mut file, tp_start, tb_end, &mut budget)
                    {
                        return Some(sr);
                    }
                }
                if tb_end <= mpos {
                    break;
                }
                mpos = tb_end;
            }
            return None;
        }
        if b_end <= pos {
            break;
        }
        pos = b_end;
    }
    None
}

fn read_ebml_id(buf: &[u8], pos: usize) -> Option<(u32, usize)> {
    let first = *buf.get(pos)?;
    if first == 0 {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    if len > 4 || pos + len > buf.len() {
        return None;
    }
    let mut id = 0u32;
    for i in 0..len {
        id = (id << 8) | (buf[pos + i] as u32);
    }
    Some((id, pos + len))
}

fn read_ebml_size(buf: &[u8], pos: usize) -> Option<(Option<u64>, usize)> {
    let first = *buf.get(pos)?;
    if first == 0 {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    if len > 8 || pos + len > buf.len() {
        return None;
    }
    let mask = if len == 8 { 0u8 } else { 0xFFu8 >> len };
    let mut val = (first & mask) as u64;
    for i in 1..len {
        val = (val << 8) | (buf[pos + i] as u64);
    }
    let unknown_sentinel = (1u64 << (7 * len)) - 1;
    if val == unknown_sentinel {
        Some((None, pos + len))
    } else {
        Some((Some(val), pos + len))
    }
}

fn read_ebml_uint(slice: &[u8]) -> Option<u64> {
    if slice.is_empty() || slice.len() > 8 {
        return None;
    }
    let mut v = 0u64;
    for &b in slice {
        v = (v << 8) | (b as u64);
    }
    Some(v)
}

fn read_ebml_float(slice: &[u8]) -> Option<f64> {
    match slice.len() {
        4 => Some(f32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]) as f64),
        8 => Some(f64::from_be_bytes([
            slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
        ])),
        _ => None,
    }
}

fn parse_matroska_audio_sr_from_slice(buf: &[u8]) -> Option<i64> {
    if buf.len() < 8 || buf[0..4] != [0x1A, 0x45, 0xDF, 0xA3] {
        return None;
    }
    let mut pos = 0usize;
    let mut elems = 0usize;

    // Walk top-level EBML elements to locate `Segment` (0x18538067)
    let mut seg_range: Option<(usize, usize)> = None;
    while pos < buf.len() && elems < 32 {
        elems += 1;
        let (id, after_id) = read_ebml_id(buf, pos)?;
        let (size_opt, data_start) = read_ebml_size(buf, after_id)?;
        let data_end = match size_opt {
            Some(sz) => data_start.saturating_add(sz.min(buf.len() as u64) as usize).min(buf.len()),
            None => buf.len(),
        };
        if id == 0x1853_8067 {
            seg_range = Some((data_start, data_end));
            break;
        }
        if data_end <= pos {
            break;
        }
        pos = data_end;
    }
    let (seg_start, seg_end) = seg_range?;

    // Walk `Segment` children to locate `Tracks` (0x1654AE6B)
    let mut spos = seg_start;
    let mut tracks_range: Option<(usize, usize)> = None;
    while spos < seg_end && elems < 256 {
        elems += 1;
        let Some((id, after_id)) = read_ebml_id(buf, spos) else {
            break;
        };
        let Some((size_opt, data_start)) = read_ebml_size(buf, after_id) else {
            break;
        };
        let data_end = match size_opt {
            Some(sz) => {
                if sz > (seg_end - data_start) as u64 {
                    if id == 0x1654_AE6B {
                        seg_end
                    } else {
                        break;
                    }
                } else {
                    data_start + sz as usize
                }
            }
            None => seg_end,
        };
        if id == 0x1654_AE6B {
            tracks_range = Some((data_start, data_end));
            break;
        }
        // Stop once we reach media clusters
        if id == 0x1F43_B675 || data_end <= spos {
            break;
        }
        spos = data_end;
    }
    let (tracks_start, tracks_end) = tracks_range?;

    // Walk `Tracks` -> `TrackEntry` (0xAE)
    let mut tpos = tracks_start;
    while tpos < tracks_end && elems < 512 {
        elems += 1;
        let Some((id, after_id)) = read_ebml_id(buf, tpos) else {
            break;
        };
        let Some((size_opt, data_start)) = read_ebml_size(buf, after_id) else {
            break;
        };
        let data_end = match size_opt {
            Some(sz) => data_start.saturating_add(sz.min(tracks_end as u64) as usize).min(tracks_end),
            None => tracks_end,
        };
        if id == 0xAE {
            let mut track_type: Option<u64> = None;
            let mut is_opus = false;
            let mut sr: Option<i64> = None;
            let mut out_sr: Option<i64> = None;

            let mut epos = data_start;
            while epos < data_end && elems < 512 {
                elems += 1;
                let Some((eid, ea)) = read_ebml_id(buf, epos) else {
                    break;
                };
                let Some((esz_opt, edata)) = read_ebml_size(buf, ea) else {
                    break;
                };
                let eend = match esz_opt {
                    Some(sz) => edata.saturating_add(sz.min(data_end as u64) as usize).min(data_end),
                    None => data_end,
                };
                match eid {
                    0x83 => {
                        track_type = read_ebml_uint(&buf[edata..eend]);
                    }
                    0x86 => {
                        is_opus = &buf[edata..eend] == b"A_OPUS";
                    }
                    0xE1 => {
                        let mut apos = edata;
                        while apos < eend && elems < 512 {
                            elems += 1;
                            let Some((aid, aa)) = read_ebml_id(buf, apos) else {
                                break;
                            };
                            let Some((asz_opt, adata)) = read_ebml_size(buf, aa) else {
                                break;
                            };
                            let aend = match asz_opt {
                                Some(sz) => adata.saturating_add(sz.min(eend as u64) as usize).min(eend),
                                None => eend,
                            };
                            if aid == 0xB5 {
                                if let Some(v) = read_ebml_float(&buf[adata..aend]).filter(|f| f.is_finite()) {
                                    let hz = v.round() as i64;
                                    if is_valid_audio_sr(hz) {
                                        sr = Some(hz);
                                    }
                                }
                            } else if aid == 0x78B5 {
                                if let Some(v) = read_ebml_float(&buf[adata..aend]).filter(|f| f.is_finite()) {
                                    let hz = v.round() as i64;
                                    if is_valid_audio_sr(hz) {
                                        out_sr = Some(hz);
                                    }
                                }
                            }
                            if aend <= apos {
                                break;
                            }
                            apos = aend;
                        }
                    }
                    _ => {}
                }
                if eend <= epos {
                    break;
                }
                epos = eend;
            }

            if track_type == Some(2) {
                if let Some(hz) = out_sr.or(sr).or(if is_opus { Some(48_000) } else { None }) {
                    return Some(hz);
                }
            }
        }
        if data_end <= tpos {
            break;
        }
        tpos = data_end;
    }
    None
}

/// Bounded 64 KB header parser for Matroska / WebM containers (`.mkv`, `.webm`, `.mka`).
pub(crate) fn probe_matroska_audio_sample_rate_quick(path: &Path) -> Option<i64> {
    let mut file = File::open(path).ok()?;
    let mut buf = vec![0u8; MKV_HEADER_PROBE_BYTES];
    let n = file.read(&mut buf).ok()?;
    buf.truncate(n);
    parse_matroska_audio_sr_from_slice(&buf)
}

/// Fast (<1ms) synchronous header & ReplayGain/R128 probe called BEFORE `mpv loadfile`.
/// Skips embedded picture buffers so files with large cover art still parse instantaneously.
/// Also handles video/MP4/MKV/WebM containers via bounded header parsers (never scanning full files).
/// Returns both the native sample rate (preventing mid-playback `ao-reload` in IntegerMultiple
/// upsampling mode) and embedded ReplayGain/R128 track tags (for 0ms Track-LUFS loudness gain).
pub fn read_audio_preload_info_quick(path: &Path) -> AudioPreloadInfo {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    // Non-lofty video containers: handle MKV/WebM via bounded 64KB EBML probe and skip lofty on huge video streams
    if matches!(ext.as_str(), "mkv" | "webm" | "mka") {
        return AudioPreloadInfo {
            sample_rate: probe_matroska_audio_sample_rate_quick(path),
            replaygain_lufs: None,
        };
    }
    if matches!(
        ext.as_str(),
        "avi" | "wmv" | "asf" | "ts" | "m2ts" | "mts" | "flv" | "vob" | "mpg" | "mpeg" | "rm" | "rmvb" | "divx"
    ) {
        return AudioPreloadInfo::default();
    }

    let is_mp4_family = matches!(ext.as_str(), "mp4" | "m4v" | "mov" | "m4a" | "3gp" | "f4v");
    let skip_lofty_large_mp4 = is_mp4_family
        && ext != "m4a"
        && std::fs::metadata(path)
            .map(|m| m.len() > MAX_LOFTY_VIDEO_PROBE_BYTES)
            .unwrap_or(false);

    let tagged_opt = if skip_lofty_large_mp4 {
        None
    } else {
        let opts = ParseOptions::new().read_cover_art(false);
        Probe::open(path)
            .ok()
            .and_then(|p| p.options(opts).guess_file_type().ok())
            .and_then(|p| p.read().ok())
            .or_else(|| Probe::open(path).ok().and_then(|p| p.options(opts).read().ok()))
    };

    let mut sample_rate = tagged_opt
        .as_ref()
        .and_then(|t| t.properties().sample_rate())
        .filter(|&sr| sr > 0)
        .map(|sr| sr as i64);
    if sample_rate.is_none() && ext == "opus" {
        sample_rate = Some(48_000);
    }
    if is_mp4_family {
        // Prefer our bounded MP4 header probe over lofty's sample_rate (handles video MP4/MOV,
        // Opus, QT v2 f64, and 16.16 fixed-point overflow on >= 88.2kHz tracks).
        if let Some(mp4_sr) = probe_mp4_audio_sample_rate_quick(path) {
            sample_rate = Some(mp4_sr);
        }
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

    fn mp4_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let sz = (8 + payload.len()) as u32;
        let mut v = Vec::with_capacity(sz as usize);
        v.extend_from_slice(&sz.to_be_bytes());
        v.extend_from_slice(fourcc);
        v.extend_from_slice(payload);
        v
    }

    fn build_synthetic_mp4(
        sample_entry_fourcc: &[u8; 4],
        mdhd_timescale: u32,
        stsd_sr_16_16: u32,
        qt_ver: u16,
        qt_v2_sr_f64: Option<f64>,
        mdat_padding_bytes: usize,
    ) -> Vec<u8> {
        // Video track (must be ignored by audio probe)
        let mut v_hdlr = vec![0u8; 12];
        v_hdlr[8..12].copy_from_slice(b"vide");
        let mut v_mdhd = vec![0u8; 24];
        v_mdhd[12..16].copy_from_slice(&90_000u32.to_be_bytes());
        let v_mdia = mp4_box(b"mdia", &[mp4_box(b"hdlr", &v_hdlr), mp4_box(b"mdhd", &v_mdhd)].concat());
        let v_trak = mp4_box(b"trak", &v_mdia);

        // Audio track
        let mut a_hdlr = vec![0u8; 12];
        a_hdlr[8..12].copy_from_slice(b"soun");
        let mut a_mdhd = vec![0u8; 24];
        a_mdhd[12..16].copy_from_slice(&mdhd_timescale.to_be_bytes());

        let mut entry_payload = vec![0u8; 48];
        entry_payload[8..10].copy_from_slice(&qt_ver.to_be_bytes());
        entry_payload[24..28].copy_from_slice(&stsd_sr_16_16.to_be_bytes());
        if let Some(f64_sr) = qt_v2_sr_f64 {
            entry_payload[32..40].copy_from_slice(&f64_sr.to_be_bytes());
        }
        let sample_entry = mp4_box(sample_entry_fourcc, &entry_payload);
        let mut stsd_payload = Vec::new();
        stsd_payload.extend_from_slice(&0u32.to_be_bytes()); // version + flags
        stsd_payload.extend_from_slice(&1u32.to_be_bytes()); // entry_count = 1
        stsd_payload.extend_from_slice(&sample_entry);
        let stsd = mp4_box(b"stsd", &stsd_payload);
        let stbl = mp4_box(b"stbl", &stsd);
        let minf = mp4_box(b"minf", &stbl);
        let a_mdia = mp4_box(
            b"mdia",
            &[mp4_box(b"hdlr", &a_hdlr), mp4_box(b"mdhd", &a_mdhd), minf].concat(),
        );
        let a_trak = mp4_box(b"trak", &a_mdia);

        let moov = mp4_box(b"moov", &[v_trak, a_trak].concat());
        let ftyp = mp4_box(b"ftyp", b"isom\x00\x00\x02\x00isommp41");
        let mdat = mp4_box(b"mdat", &vec![0u8; mdat_padding_bytes]);
        // Place `moov` AFTER `mdat` (non-faststart video file) to verify O(1) seek over `mdat`
        [ftyp, mdat, moov].concat()
    }

    fn ebml_elem(id_bytes: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(id_bytes);
        let len = payload.len();
        if len < 127 {
            out.push(0x80 | (len as u8));
        } else {
            assert!(len < 16_383);
            out.push(0x40 | ((len >> 8) as u8));
            out.push((len & 0xFF) as u8);
        }
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn quick_preload_probes_mp4_mov_and_mkv_webm_video_audio_rates() {
        let dir = std::env::temp_dir().join(format!("sp_meta_probe_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);

        // 1. Video + 48 kHz AAC MP4 with moov after 2 MB mdat
        let mp4_48 = dir.join("video_48k.mp4");
        std::fs::write(&mp4_48, build_synthetic_mp4(b"mp4a", 48_000, 48_000 << 16, 0, None, 2 * 1024 * 1024)).unwrap();
        let t0 = std::time::Instant::now();
        let info_48 = read_audio_preload_info_quick(&mp4_48);
        assert_eq!(info_48.sample_rate, Some(48_000));
        assert!(t0.elapsed().as_millis() < 50, "MP4 probe should be fast, took {:?}", t0.elapsed());

        // 2. High-rate 96 kHz MP4 (16.16 fixed-point wraps to 96000 & 0xFFFF = 30464 -> recovers from mdhd.timescale)
        let mp4_96 = dir.join("audio_96k.mp4");
        std::fs::write(&mp4_96, build_synthetic_mp4(b"mp4a", 96_000, (96_000 & 0xFFFF) << 16, 0, None, 1024)).unwrap();
        assert_eq!(read_audio_preload_info_quick(&mp4_96).sample_rate, Some(96_000));

        // 3. QuickTime MOV Sound Sample Description v2 (192 kHz IEEE-754 f64)
        let mov_192 = dir.join("pcm_192k.mov");
        std::fs::write(&mov_192, build_synthetic_mp4(b"lpcm", 192_000, 0x0001_0000, 2, Some(192_000.0), 512)).unwrap();
        assert_eq!(read_audio_preload_info_quick(&mov_192).sample_rate, Some(192_000));

        // 4. Opus in MP4 always decodes at 48 kHz
        let mp4_opus = dir.join("opus.mp4");
        std::fs::write(&mp4_opus, build_synthetic_mp4(b"Opus", 48_000, 0, 0, None, 256)).unwrap();
        assert_eq!(read_audio_preload_info_quick(&mp4_opus).sample_rate, Some(48_000));

        // 5. MKV with video track + 44.1 kHz audio track (OutputSamplingFrequency = 88.2 kHz takes precedence)
        let mkv = dir.join("video_88k.mkv");
        let vid_track = ebml_elem(&[0xAE], &ebml_elem(&[0x83], &[1])); // TrackType = 1 (video)
        let aud_elem = ebml_elem(
            &[0xE1],
            &[
                ebml_elem(&[0xB5], &44_100.0_f32.to_be_bytes()),
                ebml_elem(&[0x78, 0xB5], &88_200.0_f64.to_be_bytes()),
            ]
            .concat(),
        );
        let aud_track = ebml_elem(&[0xAE], &[ebml_elem(&[0x83], &[2]), aud_elem].concat());
        let tracks = ebml_elem(&[0x16, 0x54, 0xAE, 0x6B], &[vid_track, aud_track].concat());
        let info = ebml_elem(&[0x15, 0x49, 0xA9, 0x66], &[0x00; 16]);
        let seg = ebml_elem(&[0x18, 0x53, 0x80, 0x67], &[info, tracks].concat());
        let ebml_hdr = ebml_elem(&[0x1A, 0x45, 0xDF, 0xA3], &[0x42, 0x86, 0x81, 0x01]);
        std::fs::write(&mkv, [ebml_hdr.clone(), seg].concat()).unwrap();
        assert_eq!(read_audio_preload_info_quick(&mkv).sample_rate, Some(88_200));

        // 6. WebM with A_OPUS audio track and omitted SamplingFrequency -> 48 kHz
        let webm = dir.join("clip_opus.webm");
        let opus_track = ebml_elem(
            &[0xAE],
            &[ebml_elem(&[0x83], &[2]), ebml_elem(&[0x86], b"A_OPUS")].concat(),
        );
        let tracks2 = ebml_elem(&[0x16, 0x54, 0xAE, 0x6B], &opus_track);
        let seg2 = ebml_elem(&[0x18, 0x53, 0x80, 0x67], &tracks2);
        std::fs::write(&webm, [ebml_hdr, seg2].concat()).unwrap();
        assert_eq!(read_audio_preload_info_quick(&webm).sample_rate, Some(48_000));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
