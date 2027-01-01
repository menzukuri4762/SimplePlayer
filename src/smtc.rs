use crate::metadata::DecodedImage;
use std::ffi::c_void;
use std::time::Instant;
use windows::core::HSTRING;
use windows::Foundation::{EventRegistrationToken, TimeSpan, TypedEventHandler};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
    SystemMediaTransportControlsButton, SystemMediaTransportControlsTimelineProperties,
};
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference};
use windows::Win32::Foundation::{HGLOBAL, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppPBGRA,
    IWICImagingFactory, WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{
    CoCreateInstance, CLSCTX_INPROC_SERVER, STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET,
};
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_APP_SMTC_CMD: u32 = WM_APP + 15;
pub const SMTC_CMD_PLAY: usize = 0;
pub const SMTC_CMD_PAUSE: usize = 1;
pub const SMTC_CMD_STOP: usize = 2;
pub const SMTC_CMD_NEXT: usize = 3;
pub const SMTC_CMD_PREV: usize = 4;

pub struct SmtcController {
    smtc: SystemMediaTransportControls,
    token: EventRegistrationToken,
    enabled: bool,
    last_meta_key: (bool, String, String, String, u64),
    last_status: Option<MediaPlaybackStatus>,
    last_nav: (bool, bool),
    last_timeline_at: Instant,
    last_timeline_sec: i64,
}

impl SmtcController {
    pub fn new(main_hwnd: HWND, enabled: bool) -> Option<Self> {
        let interop: ISystemMediaTransportControlsInterop =
            windows::core::factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()
                .ok()?;
        let smtc: SystemMediaTransportControls = unsafe { interop.GetForWindow(main_hwnd).ok()? };
        let raw_hwnd = main_hwnd.0 as isize;
        let handler = TypedEventHandler::new(
            move |_: &Option<SystemMediaTransportControls>,
                  args: &Option<windows::Media::SystemMediaTransportControlsButtonPressedEventArgs>| {
                if let Some(a) = args {
                    if let Ok(btn) = a.Button() {
                        let cmd = if btn == SystemMediaTransportControlsButton::Play {
                            Some(SMTC_CMD_PLAY)
                        } else if btn == SystemMediaTransportControlsButton::Pause {
                            Some(SMTC_CMD_PAUSE)
                        } else if btn == SystemMediaTransportControlsButton::Stop {
                            Some(SMTC_CMD_STOP)
                        } else if btn == SystemMediaTransportControlsButton::Next {
                            Some(SMTC_CMD_NEXT)
                        } else if btn == SystemMediaTransportControlsButton::Previous {
                            Some(SMTC_CMD_PREV)
                        } else {
                            None
                        };
                        if let Some(c) = cmd {
                            unsafe {
                                let _ = PostMessageW(
                                    HWND(raw_hwnd as *mut c_void),
                                    WM_APP_SMTC_CMD,
                                    WPARAM(c),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                }
                Ok(())
            },
        );
        let token = smtc.ButtonPressed(&handler).ok()?;
        let _ = smtc.SetIsPlayEnabled(true);
        let _ = smtc.SetIsPauseEnabled(true);
        let _ = smtc.SetIsStopEnabled(true);
        let _ = smtc.SetIsNextEnabled(false);
        let _ = smtc.SetIsPreviousEnabled(false);
        let _ = smtc.SetIsEnabled(enabled);
        if !enabled {
            let _ = smtc.SetPlaybackStatus(MediaPlaybackStatus::Closed);
        }

        Some(Self {
            smtc,
            token,
            enabled,
            last_meta_key: (false, String::new(), String::new(), String::new(), 0),
            last_status: None,
            last_nav: (false, false),
            last_timeline_at: Instant::now() - std::time::Duration::from_secs(5),
            last_timeline_sec: -1,
        })
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        let _ = self.smtc.SetIsEnabled(enabled);
        if !enabled {
            let _ = self.smtc.SetPlaybackStatus(MediaPlaybackStatus::Closed);
            self.last_status = Some(MediaPlaybackStatus::Closed);
            self.last_meta_key = (false, String::new(), String::new(), String::new(), 0);
        } else {
            self.last_status = None;
            self.last_timeline_sec = -1;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_playback(
        &mut self,
        loaded: bool,
        is_image: bool,
        paused: bool,
        eof: bool,
        has_prev: bool,
        has_next: bool,
        time_pos: f64,
        duration: f64,
    ) {
        if !self.enabled {
            return;
        }
        let active = loaded && !is_image;
        let status = if !active {
            MediaPlaybackStatus::Closed
        } else if eof {
            MediaPlaybackStatus::Stopped
        } else if paused {
            MediaPlaybackStatus::Paused
        } else {
            MediaPlaybackStatus::Playing
        };

        if self.last_status != Some(status) {
            let _ = self.smtc.SetIsEnabled(active);
            let _ = self.smtc.SetPlaybackStatus(status);
            self.last_status = Some(status);
        }
        if self.last_nav != (has_prev, has_next) {
            let _ = self.smtc.SetIsPreviousEnabled(has_prev);
            let _ = self.smtc.SetIsNextEnabled(has_next);
            self.last_nav = (has_prev, has_next);
        }

        if active && duration.is_finite() && duration > 0.1 && time_pos.is_finite() {
            let pos_sec = time_pos.max(0.0).floor() as i64;
            if pos_sec != self.last_timeline_sec
                && self.last_timeline_at.elapsed().as_millis() >= 900
            {
                self.last_timeline_sec = pos_sec;
                self.last_timeline_at = Instant::now();
                if let Ok(tl) = SystemMediaTransportControlsTimelineProperties::new() {
                    let to_ts = |s: f64| TimeSpan {
                        Duration: (s.clamp(0.0, 3_599_999.0) * 10_000_000.0) as i64,
                    };
                    let _ = tl.SetStartTime(to_ts(0.0));
                    let _ = tl.SetMinSeekTime(to_ts(0.0));
                    let _ = tl.SetEndTime(to_ts(duration));
                    let _ = tl.SetMaxSeekTime(to_ts(duration));
                    let _ = tl.SetPosition(to_ts(time_pos));
                    let _ = self.smtc.UpdateTimelineProperties(&tl);
                }
            }
        }
    }

    pub fn update_metadata(
        &mut self,
        is_audio: bool,
        title: &str,
        artist: &str,
        album: &str,
        cover: Option<&DecodedImage>,
    ) {
        if !self.enabled {
            return;
        }
        let cover_id = cover.map(|c| c.id).unwrap_or(0);
        let key = (
            is_audio,
            title.to_string(),
            artist.to_string(),
            album.to_string(),
            cover_id,
        );
        if self.last_meta_key == key {
            return;
        }
        self.last_meta_key = key;

        let Ok(updater) = self.smtc.DisplayUpdater() else {
            return;
        };
        let _ = updater.ClearAll();
        if is_audio {
            let _ = updater.SetType(MediaPlaybackType::Music);
            if let Ok(mp) = updater.MusicProperties() {
                let _ = mp.SetTitle(&HSTRING::from(title));
                if !artist.is_empty() {
                    let _ = mp.SetArtist(&HSTRING::from(artist));
                }
                if !album.is_empty() {
                    let _ = mp.SetAlbumTitle(&HSTRING::from(album));
                }
            }
        } else {
            let _ = updater.SetType(MediaPlaybackType::Video);
            if let Ok(vp) = updater.VideoProperties() {
                let _ = vp.SetTitle(&HSTRING::from(title));
            }
        }

        if let Some(img) = cover {
            if let Some(png_bytes) = encode_decoded_image_to_png(img) {
                if let Some(thumb) = make_stream_ref_from_bytes(&png_bytes) {
                    let _ = updater.SetThumbnail(&thumb);
                }
            }
        }
        let _ = updater.Update();
    }

    pub fn clear(&mut self) {
        self.last_meta_key = (false, String::new(), String::new(), String::new(), 0);
        self.last_status = Some(MediaPlaybackStatus::Closed);
        self.last_timeline_sec = -1;
        let _ = self.smtc.SetPlaybackStatus(MediaPlaybackStatus::Closed);
        if let Ok(updater) = self.smtc.DisplayUpdater() {
            let _ = updater.ClearAll();
            let _ = updater.Update();
        }
    }
}

impl Drop for SmtcController {
    fn drop(&mut self) {
        let _ = self.smtc.RemoveButtonPressed(self.token);
        let _ = self.smtc.SetPlaybackStatus(MediaPlaybackStatus::Closed);
        let _ = self.smtc.SetIsEnabled(false);
    }
}

fn make_stream_ref_from_bytes(bytes: &[u8]) -> Option<RandomAccessStreamReference> {
    let stream = InMemoryRandomAccessStream::new().ok()?;
    let writer = DataWriter::CreateDataWriter(&stream).ok()?;
    writer.WriteBytes(bytes).ok()?;
    let store_op = writer.StoreAsync().ok()?;
    let _ = store_op.get();
    let flush_op = writer.FlushAsync().ok()?;
    let _ = flush_op.get();
    let _ = writer.DetachStream();
    let _ = stream.Seek(0);
    RandomAccessStreamReference::CreateFromStream(&stream).ok()
}

fn encode_decoded_image_to_png(img: &DecodedImage) -> Option<Vec<u8>> {
    if img.width == 0 || img.height == 0 || img.pbgra.is_empty() {
        return None;
    }
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let bmp = factory
            .CreateBitmapFromMemory(
                img.width,
                img.height,
                &GUID_WICPixelFormat32bppPBGRA,
                img.width.checked_mul(4)?,
                &img.pbgra,
            )
            .ok()?;
        let com_stream = CreateStreamOnHGlobal(HGLOBAL::default(), true).ok()?;
        let encoder = factory
            .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
            .ok()?;
        encoder
            .Initialize(&com_stream, WICBitmapEncoderNoCache)
            .ok()?;
        let mut frame = None;
        let mut props = None;
        encoder.CreateNewFrame(&mut frame, &mut props).ok()?;
        let frame = frame?;
        frame.Initialize(props.as_ref()).ok()?;
        frame.SetSize(img.width, img.height).ok()?;
        let mut pf = GUID_WICPixelFormat32bppPBGRA;
        let _ = frame.SetPixelFormat(&mut pf);
        frame.WriteSource(&bmp, std::ptr::null()).ok()?;
        frame.Commit().ok()?;
        encoder.Commit().ok()?;

        let mut stat = STATSTG::default();
        com_stream.Stat(&mut stat, STATFLAG_NONAME).ok()?;
        let len = usize::try_from(stat.cbSize).ok()?;
        if len == 0 || len > 8 * 1024 * 1024 {
            return None;
        }
        com_stream.Seek(0, STREAM_SEEK_SET, None).ok()?;
        let mut out = vec![0u8; len];
        let mut read = 0u32;
        let hr = com_stream.Read(out.as_mut_ptr() as *mut c_void, len as u32, Some(&mut read));
        if hr.is_err() || read == 0 {
            return None;
        }
        out.truncate(read as usize);
        Some(out)
    }
}
