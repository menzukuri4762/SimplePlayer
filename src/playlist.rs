use crate::config::PlaylistSortBy;
use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use windows::core::PCWSTR;
use windows::Win32::UI::Shell::StrCmpLogicalW;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    Audio,
    Image,
}

pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "webm", "avi", "mov", "wmv", "flv", "m4v", "m2ts", "mts", "mpg", "mpeg",
    "vob", "ogv", "3gp", "3g2", "asf", "rmvb", "f4v", "divx", "mxf", "y4m", "h264", "h265", "hevc",
];

pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "wav", "ogg", "opus", "m4a", "aac", "wma", "aiff", "aif", "alac", "ape", "wv",
    "mka", "ac3", "dts", "eac3", "tta", "mp2", "caf", "dsf", "dff",
];

pub const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "bmp", "gif", "avif", "heic", "heif", "tif", "tiff", "jxl",
    "apng", "tga", "qoi", "ico",
];

pub const SUBTITLE_EXTENSIONS: &[&str] = &[
    "srt", "ass", "ssa", "vtt", "sub", "idx", "sup", "lrc", "smi",
];

pub fn extension_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
}

pub fn classify_path(path: &Path) -> Option<MediaKind> {
    let ext = extension_lower(path)?;
    let ext = ext.as_str();
    if VIDEO_EXTENSIONS.contains(&ext) {
        Some(MediaKind::Video)
    } else if AUDIO_EXTENSIONS.contains(&ext) {
        Some(MediaKind::Audio)
    } else if IMAGE_EXTENSIONS.contains(&ext) {
        Some(MediaKind::Image)
    } else {
        None
    }
}

pub fn is_subtitle_path(path: &Path) -> bool {
    extension_lower(path)
        .map(|e| SUBTITLE_EXTENSIONS.contains(&e.as_str()))
        .unwrap_or(false)
}

pub fn is_animated_image_ext(path: &Path) -> bool {
    matches!(
        extension_lower(path).as_deref(),
        Some("gif" | "webp" | "apng")
    )
}

pub fn compare_natural(a: &Path, b: &Path) -> Ordering {
    let a_name = a
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let b_name = b
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let aw: Vec<u16> = a_name.encode_utf16().chain(std::iter::once(0)).collect();
    let bw: Vec<u16> = b_name.encode_utf16().chain(std::iter::once(0)).collect();
    let cmp = unsafe { StrCmpLogicalW(PCWSTR(aw.as_ptr()), PCWSTR(bw.as_ptr())) };
    cmp.cmp(&0)
}

#[derive(Debug, Clone)]
pub struct PlaylistEntryMeta {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub modified_unix: u64,
    pub ext_lower: String,
}

impl PlaylistEntryMeta {
    fn from_path(path: PathBuf) -> Self {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .map(str::to_string)
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let ext_lower = extension_lower(&path).unwrap_or_default();
        let (size, modified_unix) = Self::extract_size_and_mtime(fs::metadata(&path).ok());
        Self {
            path,
            name,
            size,
            modified_unix,
            ext_lower,
        }
    }

    fn from_dir_entry(entry: &fs::DirEntry, path: PathBuf) -> Self {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .map(str::to_string)
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let ext_lower = extension_lower(&path).unwrap_or_default();
        let (size, modified_unix) = Self::extract_size_and_mtime(entry.metadata().ok());
        Self {
            path,
            name,
            size,
            modified_unix,
            ext_lower,
        }
    }

    fn extract_size_and_mtime(meta: Option<fs::Metadata>) -> (u64, u64) {
        if let Some(md) = meta {
            let m = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            (md.len(), m)
        } else {
            (0, 0)
        }
    }
}

#[derive(Debug, Clone)]
pub struct Playlist {
    pub items: Vec<PathBuf>,
    pub meta: Vec<PlaylistEntryMeta>,
    pub index: usize,
    pub sort_by: PlaylistSortBy,
    pub sort_asc: bool,
    pub shuffle: bool,
    shuffle_order: Vec<usize>,
    shuffle_pos: usize,
    rng_state: u64,
}

impl Default for Playlist {
    fn default() -> Self {
        let seed = UNIX_EPOCH
            .elapsed()
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15)
            ^ 0xD1B5_4A32_D192_ED03;
        Self {
            items: Vec::new(),
            meta: Vec::new(),
            index: 0,
            sort_by: PlaylistSortBy::Name,
            sort_asc: true,
            shuffle: false,
            shuffle_order: Vec::new(),
            shuffle_pos: 0,
            rng_state: seed.max(1),
        }
    }
}

impl Playlist {
    fn next_rand(&mut self) -> u64 {
        let mut x = self.rng_state.max(1);
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        x
    }

    fn rebuild_shuffle_preserving_current(&mut self) {
        let n = self.items.len();
        self.shuffle_order.clear();
        self.shuffle_pos = 0;
        if n == 0 {
            return;
        }
        let cur = self.index.min(n - 1);
        let mut rest: Vec<usize> = (0..n).filter(|&i| i != cur).collect();
        for i in (1..rest.len()).rev() {
            let j = (self.next_rand() as usize) % (i + 1);
            rest.swap(i, j);
        }
        self.shuffle_order.push(cur);
        self.shuffle_order.extend(rest);
        self.shuffle_pos = 0;
    }

    pub fn set_shuffle(&mut self, enabled: bool) {
        self.shuffle = enabled;
        if enabled {
            self.rebuild_shuffle_preserving_current();
        } else {
            self.shuffle_order.clear();
            self.shuffle_pos = 0;
        }
    }

    fn compare_meta(a: &PlaylistEntryMeta, b: &PlaylistEntryMeta, by: PlaylistSortBy, asc: bool) -> Ordering {
        let natural = || compare_natural(&a.path, &b.path);
        let ord = match by {
            PlaylistSortBy::Name => natural(),
            PlaylistSortBy::Modified => a.modified_unix.cmp(&b.modified_unix).then_with(natural),
            PlaylistSortBy::Size => a.size.cmp(&b.size).then_with(natural),
            PlaylistSortBy::Kind => a.ext_lower.cmp(&b.ext_lower).then_with(natural),
        };
        if asc { ord } else { ord.reverse() }
    }

    fn apply_sort_preserving(&mut self, keep_path: Option<&Path>) {
        let keep = keep_path.map(Path::to_path_buf);
        let by = self.sort_by;
        let asc = self.sort_asc;
        self.meta.sort_by(|a, b| Self::compare_meta(a, b, by, asc));
        self.items = self.meta.iter().map(|m| m.path.clone()).collect();
        if let Some(target) = keep {
            let target_name = target.file_name().and_then(|s| s.to_str());
            let found = self
                .items
                .iter()
                .position(|p| p == &target)
                .or_else(|| {
                    let tn = target_name?;
                    self.items.iter().position(|p| {
                        p.file_name()
                            .and_then(|s| s.to_str())
                            .map(|s| s.eq_ignore_ascii_case(tn))
                            .unwrap_or(false)
                    })
                });
            self.index = found.unwrap_or(0);
        } else if self.index >= self.items.len() {
            self.index = 0;
        }
        if self.shuffle {
            self.rebuild_shuffle_preserving_current();
        }
    }

    pub fn open_single_with_folder(&mut self, file: PathBuf) {
        let target_kind = classify_path(&file);
        let mut entries: Vec<PlaylistEntryMeta> = Vec::new();

        if let Some(parent) = file.parent() {
            if let Ok(read_dir) = fs::read_dir(parent) {
                for entry in read_dir.flatten() {
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    if !ft.is_file() {
                        continue;
                    }
                    let p = entry.path();
                    let kind = classify_path(&p);
                    let include = match (target_kind, kind) {
                        (Some(tk), Some(k)) => tk == k,
                        (None, Some(_)) => true,
                        _ => false,
                    };
                    if include {
                        entries.push(PlaylistEntryMeta::from_dir_entry(&entry, p));
                    }
                }
            }
        }

        if entries.is_empty() {
            self.meta = vec![PlaylistEntryMeta::from_path(file.clone())];
            self.items = vec![file];
            self.index = 0;
            return;
        }

        let has_target = entries.iter().any(|m| {
            m.path == file
                || (m.path.file_name().and_then(|s| s.to_str()).map(|s| {
                    file.file_name()
                        .and_then(|f| f.to_str())
                        .map(|f| s.eq_ignore_ascii_case(f))
                        .unwrap_or(false)
                }).unwrap_or(false))
        });
        if !has_target {
            self.meta = vec![PlaylistEntryMeta::from_path(file.clone())];
            self.items = vec![file];
            self.index = 0;
            return;
        }

        self.meta = entries;
        self.apply_sort_preserving(Some(&file));
    }

    pub fn open_multiple(&mut self, files: Vec<PathBuf>) {
        self.meta = files
            .into_iter()
            .filter(|p| p.is_file())
            .map(PlaylistEntryMeta::from_path)
            .collect();
        self.index = 0;
        self.apply_sort_preserving(None);
    }

    pub fn set_sort(&mut self, by: PlaylistSortBy, asc: bool) {
        let cur = self.current().cloned();
        self.sort_by = by;
        self.sort_asc = asc;
        self.apply_sort_preserving(cur.as_deref());
    }

    pub fn reload_current_folder(&mut self) -> bool {
        let Some(cur) = self.current().cloned() else {
            return false;
        };
        let Some(parent) = cur.parent() else {
            return false;
        };
        let target_kind = classify_path(&cur);
        let mut entries: Vec<PlaylistEntryMeta> = Vec::new();
        if let Ok(read_dir) = fs::read_dir(parent) {
            for entry in read_dir.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if !ft.is_file() {
                    continue;
                }
                let p = entry.path();
                let kind = classify_path(&p);
                let include = match (target_kind, kind) {
                    (Some(tk), Some(k)) => tk == k,
                    (None, Some(_)) => true,
                    _ => false,
                };
                if include {
                    entries.push(PlaylistEntryMeta::from_dir_entry(&entry, p));
                }
            }
        }
        if entries.is_empty() {
            return false;
        }
        self.meta = entries;
        self.apply_sort_preserving(Some(&cur));
        true
    }

    pub fn jump_to(&mut self, idx: usize) -> Option<&PathBuf> {
        if idx < self.items.len() {
            self.index = idx;
            if self.shuffle {
                if let Some(sp) = self.shuffle_order.iter().position(|&i| i == idx) {
                    self.shuffle_pos = sp;
                } else {
                    self.rebuild_shuffle_preserving_current();
                }
            }
            self.current()
        } else {
            None
        }
    }

    pub fn current(&self) -> Option<&PathBuf> {
        self.items.get(self.index)
    }

    pub fn has_prev(&self) -> bool {
        if self.items.is_empty() {
            return false;
        }
        if self.shuffle && self.shuffle_order.len() == self.items.len() {
            self.shuffle_pos > 0
        } else {
            self.index > 0
        }
    }

    pub fn has_next(&self) -> bool {
        if self.items.is_empty() {
            return false;
        }
        if self.shuffle && self.shuffle_order.len() == self.items.len() {
            self.shuffle_pos + 1 < self.shuffle_order.len()
        } else {
            self.index + 1 < self.items.len()
        }
    }

    pub fn move_prev_wrap(&mut self, wrap: bool) -> Option<&PathBuf> {
        if self.items.is_empty() {
            return None;
        }
        if self.shuffle && self.items.len() > 1 {
            if self.shuffle_order.len() != self.items.len() {
                self.rebuild_shuffle_preserving_current();
            }
            if self.shuffle_pos > 0 {
                self.shuffle_pos -= 1;
                self.index = self.shuffle_order[self.shuffle_pos];
                return self.current();
            } else if wrap {
                self.shuffle_pos = self.shuffle_order.len() - 1;
                self.index = self.shuffle_order[self.shuffle_pos];
                return self.current();
            } else {
                return None;
            }
        }
        if self.index > 0 {
            self.index -= 1;
            self.current()
        } else if wrap && self.items.len() > 1 {
            self.index = self.items.len() - 1;
            self.current()
        } else {
            None
        }
    }

    pub fn move_next_wrap(&mut self, wrap: bool) -> Option<&PathBuf> {
        if self.items.is_empty() {
            return None;
        }
        if self.shuffle && self.items.len() > 1 {
            if self.shuffle_order.len() != self.items.len() {
                self.rebuild_shuffle_preserving_current();
            }
            if self.shuffle_pos + 1 < self.shuffle_order.len() {
                self.shuffle_pos += 1;
                self.index = self.shuffle_order[self.shuffle_pos];
                return self.current();
            } else if wrap {
                let prev_idx = self.index;
                self.rebuild_shuffle_preserving_current();
                if self.shuffle_order.len() > 1 && self.shuffle_order[0] == prev_idx {
                    self.shuffle_pos = 1;
                } else {
                    self.shuffle_pos = 0;
                }
                self.index = self.shuffle_order[self.shuffle_pos];
                return self.current();
            } else {
                return None;
            }
        }
        if self.index + 1 < self.items.len() {
            self.index += 1;
            self.current()
        } else if wrap && self.items.len() > 1 {
            self.index = 0;
            self.current()
        } else {
            None
        }
    }

    pub fn position_text(&self) -> String {
        if self.items.is_empty() {
            String::new()
        } else {
            format!("{} / {}", self.index + 1, self.items.len())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_sort_order() {
        let mut paths = vec![
            PathBuf::from("ep10.mp4"),
            PathBuf::from("ep2.mp4"),
            PathBuf::from("ep1.mp4"),
        ];
        paths.sort_by(|a, b| compare_natural(a, b));
        assert_eq!(paths[0], PathBuf::from("ep1.mp4"));
        assert_eq!(paths[1], PathBuf::from("ep2.mp4"));
        assert_eq!(paths[2], PathBuf::from("ep10.mp4"));
    }

    #[test]
    fn classify_all_media_kinds() {
        assert_eq!(classify_path(Path::new("a.mkv")), Some(MediaKind::Video));
        assert_eq!(classify_path(Path::new("b.FLAC")), Some(MediaKind::Audio));
        assert_eq!(classify_path(Path::new("c.webp")), Some(MediaKind::Image));
        assert_eq!(classify_path(Path::new("d.txt")), None);
        assert!(is_subtitle_path(Path::new("sub.ass")));
    }

    #[test]
    fn sort_preserves_current_item_across_all_keys() {
        let mut pl = Playlist::default();
        pl.meta = vec![
            PlaylistEntryMeta {
                path: PathBuf::from("c.png"),
                name: "c.png".into(),
                size: 300,
                modified_unix: 10,
                ext_lower: "png".into(),
            },
            PlaylistEntryMeta {
                path: PathBuf::from("a.jpg"),
                name: "a.jpg".into(),
                size: 100,
                modified_unix: 30,
                ext_lower: "jpg".into(),
            },
            PlaylistEntryMeta {
                path: PathBuf::from("b.bmp"),
                name: "b.bmp".into(),
                size: 200,
                modified_unix: 20,
                ext_lower: "bmp".into(),
            },
        ];
        pl.items = pl.meta.iter().map(|m| m.path.clone()).collect();
        pl.index = 1; // a.jpg

        pl.set_sort(PlaylistSortBy::Size, false);
        assert_eq!(pl.items[0], PathBuf::from("c.png"));
        assert_eq!(pl.current().unwrap(), &PathBuf::from("a.jpg"));
        assert_eq!(pl.index, 2);

        pl.set_sort(PlaylistSortBy::Modified, true);
        assert_eq!(pl.items[0], PathBuf::from("c.png"));
        assert_eq!(pl.items[2], PathBuf::from("a.jpg"));
        assert_eq!(pl.current().unwrap(), &PathBuf::from("a.jpg"));

        pl.set_sort(PlaylistSortBy::Kind, true);
        assert_eq!(pl.items[0], PathBuf::from("b.bmp"));
        assert_eq!(pl.items[1], PathBuf::from("a.jpg"));
        assert_eq!(pl.index, 1);

        pl.set_sort(PlaylistSortBy::Name, true);
        assert_eq!(pl.items[0], PathBuf::from("a.jpg"));
        assert_eq!(pl.index, 0);
        assert_eq!(pl.position_text(), "1 / 3");
    }

    #[test]
    fn shuffle_visits_all_items_and_reload_preserves_current() {
        let dir = std::env::temp_dir().join(format!("sp_pl_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let paths: Vec<PathBuf> = (0..5)
            .map(|i| {
                let p = dir.join(format!("img_{}.png", i));
                let _ = fs::write(&p, b"x");
                p
            })
            .collect();

        let mut pl = Playlist::default();
        pl.open_single_with_folder(paths[2].clone());
        pl.set_shuffle(true);
        let mut seen = vec![pl.index];
        while let Some(_) = pl.move_next_wrap(false) {
            seen.push(pl.index);
        }
        assert_eq!(seen.len(), 5);
        seen.sort();
        assert_eq!(seen, vec![0, 1, 2, 3, 4]);
        assert!(pl.move_next_wrap(true).is_some());

        let extra = dir.join("img_9.png");
        let _ = fs::write(&extra, b"y");
        let cur_before = pl.current().cloned().unwrap();
        assert!(pl.reload_current_folder());
        assert_eq!(pl.items.len(), 6);
        assert_eq!(pl.current().unwrap(), &cur_before);

        // open_multiple while shuffle is enabled must seed shuffle_order[0] == 0
        pl.index = 3;
        pl.open_multiple(paths.clone());
        assert_eq!(pl.index, 0);
        let mut seen2 = vec![pl.index];
        while pl.move_next_wrap(false).is_some() {
            seen2.push(pl.index);
        }
        assert_eq!(seen2.len(), 5);
        seen2.sort();
        assert_eq!(seen2, vec![0, 1, 2, 3, 4]);
        let _ = fs::remove_dir_all(&dir);
    }
}
