//! Self-updater for SimplePlayer using Windows native WinHTTP + CNG BCrypt SHA-256
//! and pure-Rust allowlisted ZIP extraction.
//!
//! Security & privacy invariants:
//! - Zero network activity unless the user explicitly clicks "Check Now" or enables `auto_check_updates`.
//! - Strict HTTPS (TLS 1.2/1.3) and explicit GitHub host allowlist enforced on every request AND redirect hop.
//! - Mandatory SHA-256 verification against `SHA256SUMS.txt` before replacing any file or launching any installer.
//! - Portable mode defaults to downloading only `simpleplayer.exe` (~2.3 MB), automatically switching to
//!   `SimplePlayer-Portable-x64.zip` when `update-manifest.json` indicates `libmpv-2.dll` or license files changed
//!   (or when required companion files are missing locally), while never modifying `config.json`.

use crate::config::UiLanguage;
use crate::i18n::is_en;
use flate2::read::DeflateDecoder;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
    WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_FLAG_NUMBER64, WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::Security::Cryptography::{
    BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash,
    BCryptGetProperty, BCryptHashData, BCryptOpenAlgorithmProvider,
    BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_HASH_LENGTH, BCRYPT_OBJECT_LENGTH,
    BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS, BCRYPT_SHA256_ALGORITHM,
};
use windows::Win32::Storage::FileSystem::{
    GetFileAttributesW, MoveFileExW, FILE_ATTRIBUTE_REPARSE_POINT, INVALID_FILE_ATTRIBUTES,
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};
use windows::Win32::System::Threading::{
    CreateProcessW, GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW,
    WaitForSingleObject, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, PROCESS_NAME_FORMAT,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, STARTUPINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const RELEASES_LATEST_URL: &str =
    "https://api.github.com/repos/menzukuri4762/SimplePlayer/releases/latest";
pub const RELEASES_PAGE_PREFIX: &str =
    "https://github.com/menzukuri4762/SimplePlayer/releases/";

pub const WM_APP_UPDATE_EVENT: u32 = 0x8000 + 109;

const ALLOWED_GITHUB_HOSTS: &[&str] = &[
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

const CORE_COMPANION_FILES: &[&str] = &[
    "libmpv-2.dll",
    "LICENSE",
    "THIRD_PARTY_LICENSES.txt",
];

const MAX_REDIRECTS: usize = 6;
const MAX_API_JSON_BYTES: u64 = 2 * 1024 * 1024;
const MAX_TEXT_META_BYTES: u64 = 256 * 1024;
const MAX_ASSET_DOWNLOAD_BYTES: u64 = 160 * 1024 * 1024;
const MAX_ZIP_ENTRY_UNCOMPRESSED_BYTES: u64 = 160 * 1024 * 1024;
const MAX_ZIP_TOTAL_UNCOMPRESSED_BYTES: u64 = 260 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim().strip_prefix('v').or_else(|| raw.trim().strip_prefix('V')).unwrap_or(raw.trim());
        let s = s.split('+').next()?;
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some(_) => return None,
            None => (s, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self { major, minor, patch, pre })
    }

    pub fn normalized(&self) -> String {
        match &self.pre {
            Some(p) => format!("{}.{}.{}-{}", self.major, self.minor, self.patch, p),
            None => format!("{}.{}.{}", self.major, self.minor, self.patch),
        }
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Greater, // stable > prerelease
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

pub fn is_newer_version(latest: &str, current: &str) -> bool {
    match (SemVer::parse(latest), SemVer::parse(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateKind {
    PortableExeOnly,
    PortableFullZip { changed_files: Vec<String> },
    Installer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub tag: String,
    pub release_url: String,
    pub download_url: String,
    pub asset_name: String,
    pub expected_sha256: String,
    pub asset_size: u64,
    pub kind: UpdateKind,
    pub manifest: Option<UpdateManifest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking { manual: bool },
    UpToDate,
    Available { info: UpdateInfo, manual: bool },
    Downloading { info: UpdateInfo, received: u64, total: u64 },
    Applying { info: UpdateInfo },
    ReadyToRestart { version: String },
    Error { code: UpdateErrorKind, detail: String, manual: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateErrorKind {
    NetworkOrPrivate,
    VerificationFailed,
    ApplyFailed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub schema: u32,
    pub version: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub assets: BTreeMap<String, String>,
    #[serde(default)]
    pub companion_files: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUrl {
    https: bool,
    host: String,
    port: u16,
    path_and_query: String,
}

fn parse_url_strict(url: &str, allow_test_loopback_http: bool) -> Result<ParsedUrl, String> {
    if url.is_empty()
        || url.len() > 4096
        || url.bytes().any(|b| b <= 0x20 || b == 0x7F)
        || url.contains('#')
    {
        return Err("invalid URL syntax".into());
    }
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if allow_test_loopback_http {
        if let Some(r) = url.strip_prefix("http://") {
            (false, r)
        } else {
            return Err("unsupported URL scheme".into());
        }
    } else {
        return Err("only HTTPS URLs are permitted".into());
    };
    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return Err("invalid URL authority".into());
    }
    let (host_raw, port) = match authority.rsplit_once(':') {
        Some((h, p_str)) if !h.contains(']') => {
            let p = p_str.parse::<u16>().map_err(|_| "invalid port".to_string())?;
            (h, p)
        }
        _ => (authority, if https { 443 } else { 80 }),
    };
    let host = host_raw.to_ascii_lowercase();
    if https {
        if port != 443 {
            return Err(format!("non-standard HTTPS port {} rejected", port));
        }
        if !ALLOWED_GITHUB_HOSTS.contains(&host.as_str()) {
            return Err(format!("host '{}' is not in GitHub allowlist", host));
        }
    } else if !allow_test_loopback_http || host != "127.0.0.1" {
        return Err("plain HTTP is disallowed".into());
    }
    Ok(ParsedUrl {
        https,
        host,
        port,
        path_and_query: path_and_query.to_string(),
    })
}

fn resolve_redirect_url(current: &ParsedUrl, location: &str, allow_test_loopback_http: bool) -> Result<String, String> {
    let loc = location.trim();
    if loc.starts_with("https://") || (allow_test_loopback_http && loc.starts_with("http://")) {
        let _ = parse_url_strict(loc, allow_test_loopback_http)?;
        Ok(loc.to_string())
    } else if loc.starts_with('/') && !loc.starts_with("//") {
        let scheme = if current.https { "https" } else { "http" };
        let candidate = if (current.https && current.port == 443) || (!current.https && current.port == 80) {
            format!("{}://{}{}", scheme, current.host, loc)
        } else {
            format!("{}://{}:{}{}", scheme, current.host, current.port, loc)
        };
        let _ = parse_url_strict(&candidate, allow_test_loopback_http)?;
        Ok(candidate)
    } else {
        Err("disallowed redirect target".into())
    }
}

pub fn is_valid_github_release_page(url: &str) -> bool {
    let Some(rest) = url.strip_prefix(RELEASES_PAGE_PREFIX) else {
        return false;
    };
    if url.len() > 512 || rest.is_empty() || rest.contains("..") {
        return false;
    }
    rest.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'/'))
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn is_reparse_point(path: &Path) -> bool {
    let w = to_wide(&path.to_string_lossy());
    let attrs = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
    attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
}

fn reject_if_reparse_point(path: &Path) -> Result<(), String> {
    if is_reparse_point(path) {
        return Err(format!("symlink/junction rejected: {:?}", path));
    }
    Ok(())
}

static NONCE_COUNTER: AtomicU64 = AtomicU64::new(1);

fn unique_update_nonce() -> String {
    let pid = unsafe { GetCurrentProcessId() };
    let seq = NONCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("{}_{}_{:08x}", pid, seq, nanos)
}

fn installer_updates_root_dir() -> PathBuf {
    if let Some(local_app) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(local_app).join("SimplePlayer").join("Updates")
    } else {
        std::env::temp_dir().join("SimplePlayer-Updates")
    }
}

struct WinHttpHandle(*mut core::ffi::c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// Coordinates aborting a blocking WinHTTP request immediately during app shutdown.
#[derive(Default)]
struct ActiveHttpCancel {
    cancelled: AtomicBool,
    session_raw: Mutex<isize>,
}

impl ActiveHttpCancel {
    fn reset(&self) {
        self.cancelled.store(false, Ordering::Release);
        if let Ok(mut g) = self.session_raw.lock() {
            *g = 0;
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn register_session(&self, raw: *mut core::ffi::c_void) -> bool {
        if let Ok(mut g) = self.session_raw.lock() {
            if self.cancelled.load(Ordering::Acquire) {
                return false;
            }
            *g = raw as isize;
            true
        } else {
            false
        }
    }

    /// Unregisters and returns `true` if caller still owns the handle and must close it.
    fn release_session(&self, raw: *mut core::ffi::c_void) -> bool {
        if let Ok(mut g) = self.session_raw.lock() {
            if *g == raw as isize {
                *g = 0;
                return true;
            }
        }
        false
    }

    /// Marks cancelled and closes any active WinHTTP session handle to unblock synchronous I/O.
    fn abort_now(&self) {
        self.cancelled.store(true, Ordering::Release);
        let to_close = if let Ok(mut g) = self.session_raw.lock() {
            let v = *g;
            *g = 0;
            v
        } else {
            0
        };
        if to_close != 0 {
            unsafe {
                let _ = WinHttpCloseHandle(to_close as *mut core::ffi::c_void);
            }
        }
    }
}

struct RegisteredSessionGuard<'a> {
    raw: *mut core::ffi::c_void,
    cancel: &'a ActiveHttpCancel,
}

impl Drop for RegisteredSessionGuard<'_> {
    fn drop(&mut self) {
        if !self.raw.is_null() && self.cancel.release_session(self.raw) {
            unsafe {
                let _ = WinHttpCloseHandle(self.raw);
            }
        }
    }
}

#[derive(Debug)]
enum HttpError {
    Status(u32),
    Transport(String),
    TooLarge,
}

fn http_get_stream<F>(
    initial_url: &str,
    accept_header: Option<&str>,
    max_bytes: u64,
    allow_test_loopback_http: bool,
    cancel: &ActiveHttpCancel,
    mut on_chunk: F,
) -> Result<u64, HttpError>
where
    F: FnMut(&[u8], u64, u64) -> Result<(), String>,
{
    if cancel.is_cancelled() {
        return Err(HttpError::Transport("cancelled".into()));
    }
    let ua = to_wide(&format!("SimplePlayer/{}", CURRENT_VERSION));
    let raw_session = unsafe {
        WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    };
    if raw_session.is_null() {
        return Err(HttpError::Transport("WinHttpOpen failed".into()));
    }
    if !cancel.register_session(raw_session) {
        unsafe {
            let _ = WinHttpCloseHandle(raw_session);
        }
        return Err(HttpError::Transport("cancelled".into()));
    }
    let session = RegisteredSessionGuard {
        raw: raw_session,
        cancel,
    };

    unsafe {
        let _ = WinHttpSetTimeouts(session.raw, 10_000, 10_000, 15_000, 30_000);
        // Enforce TLS 1.2+ strictly: try TLS 1.2 | 1.3 first, fall back to TLS 1.2 on older Win10 builds.
        let tls12_13 = (WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3).to_ne_bytes();
        let tls_ok = WinHttpSetOption(Some(session.raw), WINHTTP_OPTION_SECURE_PROTOCOLS, Some(&tls12_13)).is_ok()
            || WinHttpSetOption(
                Some(session.raw),
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                Some(&WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2.to_ne_bytes()),
            )
            .is_ok();
        if !tls_ok {
            return Err(HttpError::Transport("failed to enforce TLS 1.2+ in WinHTTP".into()));
        }
        let no_redir = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes();
        WinHttpSetOption(Some(session.raw), WINHTTP_OPTION_REDIRECT_POLICY, Some(&no_redir))
            .map_err(|e| HttpError::Transport(format!("disable session redirect failed: {}", e)))?;
    }

    let mut current_url = initial_url.to_string();
    let mut redirects = 0usize;

    loop {
        if cancel.is_cancelled() {
            return Err(HttpError::Transport("cancelled".into()));
        }
        let parsed = parse_url_strict(&current_url, allow_test_loopback_http)
            .map_err(HttpError::Transport)?;
        let host_w = to_wide(&parsed.host);
        let conn = WinHttpHandle(unsafe {
            WinHttpConnect(session.raw, PCWSTR(host_w.as_ptr()), parsed.port, 0)
        });
        if conn.0.is_null() {
            return Err(HttpError::Transport("WinHttpConnect failed".into()));
        }

        let verb_w = to_wide("GET");
        let path_w = to_wide(&parsed.path_and_query);
        let req_flags = if parsed.https {
            WINHTTP_FLAG_SECURE
        } else {
            windows::Win32::Networking::WinHttp::WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let req = WinHttpHandle(unsafe {
            WinHttpOpenRequest(
                conn.0,
                PCWSTR(verb_w.as_ptr()),
                PCWSTR(path_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                req_flags,
            )
        });
        if req.0.is_null() {
            return Err(HttpError::Transport("WinHttpOpenRequest failed".into()));
        }
        unsafe {
            let no_redir = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes();
            WinHttpSetOption(Some(req.0), WINHTTP_OPTION_REDIRECT_POLICY, Some(&no_redir))
                .map_err(|e| HttpError::Transport(format!("disable request redirect failed: {}", e)))?;
        }

        let headers_w: Option<Vec<u16>> = accept_header.map(|a| {
            format!("Accept: {}\r\n", a).encode_utf16().collect()
        });
        let send_res = unsafe {
            WinHttpSendRequest(
                req.0,
                headers_w.as_deref(),
                None,
                0,
                0,
                0,
            )
        };
        if let Err(e) = send_res {
            return Err(HttpError::Transport(format!("WinHttpSendRequest: {}", e)));
        }
        if let Err(e) = unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) } {
            return Err(HttpError::Transport(format!("WinHttpReceiveResponse: {}", e)));
        }

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let mut idx = 0u32;
        unsafe {
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut _),
                &mut status_len,
                &mut idx,
            )
            .map_err(|e| HttpError::Transport(format!("query status: {}", e)))?;
        }

        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if redirects >= MAX_REDIRECTS {
                return Err(HttpError::Transport("too many redirects".into()));
            }
            let mut loc_bytes = 0u32;
            let mut lidx = 0u32;
            unsafe {
                let _ = WinHttpQueryHeaders(
                    req.0,
                    WINHTTP_QUERY_LOCATION,
                    PCWSTR::null(),
                    None,
                    &mut loc_bytes,
                    &mut lidx,
                );
            }
            if loc_bytes == 0 || loc_bytes > 8192 {
                return Err(HttpError::Transport("missing or oversized Location header".into()));
            }
            let mut buf = vec![0u16; (loc_bytes as usize + 1) / 2];
            let mut lidx2 = 0u32;
            unsafe {
                WinHttpQueryHeaders(
                    req.0,
                    WINHTTP_QUERY_LOCATION,
                    PCWSTR::null(),
                    Some(buf.as_mut_ptr() as *mut _),
                    &mut loc_bytes,
                    &mut lidx2,
                )
                .map_err(|e| HttpError::Transport(format!("read Location header: {}", e)))?;
            }
            let nul_pos = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let loc_str = String::from_utf16_lossy(&buf[..nul_pos]);
            current_url = resolve_redirect_url(&parsed, &loc_str, allow_test_loopback_http)
                .map_err(HttpError::Transport)?;
            redirects += 1;
            continue;
        }

        if status != 200 {
            return Err(HttpError::Status(status));
        }

        let mut content_len: u64 = 0;
        let mut cl_size = std::mem::size_of::<u64>() as u32;
        let mut cl_idx = 0u32;
        let has_cl = unsafe {
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER64,
                PCWSTR::null(),
                Some(&mut content_len as *mut u64 as *mut _),
                &mut cl_size,
                &mut cl_idx,
            )
            .is_ok()
        };
        if has_cl && content_len > max_bytes {
            return Err(HttpError::TooLarge);
        }

        let mut received: u64 = 0;
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            if cancel.is_cancelled() {
                return Err(HttpError::Transport("cancelled".into()));
            }
            let mut avail: u32 = 0;
            unsafe {
                WinHttpQueryDataAvailable(req.0, &mut avail)
                    .map_err(|e| HttpError::Transport(format!("QueryDataAvailable: {}", e)))?;
            }
            if avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(buf.len()) as u32;
            let mut read_n: u32 = 0;
            unsafe {
                WinHttpReadData(req.0, buf.as_mut_ptr() as *mut _, to_read, &mut read_n)
                    .map_err(|e| HttpError::Transport(format!("ReadData: {}", e)))?;
            }
            if read_n == 0 {
                break;
            }
            received = received.saturating_add(read_n as u64);
            if received > max_bytes {
                return Err(HttpError::TooLarge);
            }
            let total_hint = if has_cl { content_len } else { 0 };
            on_chunk(&buf[..read_n as usize], received, total_hint)
                .map_err(HttpError::Transport)?;
        }
        return Ok(received);
    }
}

fn http_get_bytes(
    url: &str,
    accept: Option<&str>,
    max_bytes: u64,
    allow_test_loopback_http: bool,
    cancel: &ActiveHttpCancel,
) -> Result<Vec<u8>, HttpError> {
    let mut out = Vec::new();
    http_get_stream(url, accept, max_bytes, allow_test_loopback_http, cancel, |chunk, _, _| {
        out.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(out)
}

/// Streaming Windows CNG BCrypt SHA-256 hasher with RAII handle cleanup.
pub struct Sha256Hasher {
    alg: BCRYPT_ALG_HANDLE,
    hash: BCRYPT_HASH_HANDLE,
    _obj_buf: Vec<u8>,
    hash_len: usize,
}

impl Sha256Hasher {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let mut alg = BCRYPT_ALG_HANDLE::default();
            let st = BCryptOpenAlgorithmProvider(
                &mut alg,
                BCRYPT_SHA256_ALGORITHM,
                PCWSTR::null(),
                BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
            );
            if st.is_err() {
                return Err(format!("BCryptOpenAlgorithmProvider failed: {:?}", st));
            }
            let mut obj_len: u32 = 0;
            let mut res_len: u32 = 0;
            let st1 = BCryptGetProperty(
                alg,
                BCRYPT_OBJECT_LENGTH,
                Some(std::slice::from_raw_parts_mut(
                    &mut obj_len as *mut u32 as *mut u8,
                    4,
                )),
                &mut res_len,
                0,
            );
            let mut hash_len: u32 = 0;
            let st2 = BCryptGetProperty(
                alg,
                BCRYPT_HASH_LENGTH,
                Some(std::slice::from_raw_parts_mut(
                    &mut hash_len as *mut u32 as *mut u8,
                    4,
                )),
                &mut res_len,
                0,
            );
            if st1.is_err() || st2.is_err() || hash_len != 32 || obj_len == 0 {
                let _ = BCryptCloseAlgorithmProvider(alg, 0);
                return Err("BCryptGetProperty failed".into());
            }
            let mut obj_buf = vec![0u8; obj_len as usize];
            let mut hash = BCRYPT_HASH_HANDLE::default();
            let st3 = BCryptCreateHash(alg, &mut hash, Some(&mut obj_buf), None, 0);
            if st3.is_err() {
                let _ = BCryptCloseAlgorithmProvider(alg, 0);
                return Err(format!("BCryptCreateHash failed: {:?}", st3));
            }
            Ok(Self {
                alg,
                hash,
                _obj_buf: obj_buf,
                hash_len: hash_len as usize,
            })
        }
    }

    pub fn update(&mut self, data: &[u8]) -> Result<(), String> {
        if data.is_empty() {
            return Ok(());
        }
        let st = unsafe { BCryptHashData(self.hash, data, 0) };
        if st.is_err() {
            return Err(format!("BCryptHashData failed: {:?}", st));
        }
        Ok(())
    }

    pub fn finish_hex(self) -> Result<String, String> {
        let mut digest = vec![0u8; self.hash_len];
        let st = unsafe { BCryptFinishHash(self.hash, &mut digest, 0) };
        if st.is_err() {
            return Err(format!("BCryptFinishHash failed: {:?}", st));
        }
        let mut hex = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{:02x}", b);
        }
        Ok(hex)
    }
}

impl Drop for Sha256Hasher {
    fn drop(&mut self) {
        unsafe {
            if !self.hash.0.is_null() {
                let _ = BCryptDestroyHash(self.hash);
            }
            if !self.alg.0.is_null() {
                let _ = BCryptCloseAlgorithmProvider(self.alg, 0);
            }
        }
    }
}

pub fn sha256_bytes(data: &[u8]) -> Result<String, String> {
    let mut h = Sha256Hasher::new()?;
    h.update(data)?;
    h.finish_hex()
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| format!("open {:?}: {}", path, e))?;
    let mut h = Sha256Hasher::new()?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("read {:?}: {}", path, e))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n])?;
    }
    h.finish_hex()
}

pub fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn sha256_eq(a: &str, b: &str) -> bool {
    if !is_valid_sha256_hex(a) || !is_valid_sha256_hex(b) {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) {
        diff |= x.to_ascii_lowercase() ^ y.to_ascii_lowercase();
    }
    diff == 0
}

pub fn parse_sha256sums(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim().trim_start_matches('\u{FEFF}');
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(2, |c: char| c.is_ascii_whitespace());
        let Some(hash) = parts.next() else { continue };
        let Some(rest) = parts.next() else { continue };
        if !is_valid_sha256_hex(hash) {
            continue;
        }
        let fname = rest.trim().trim_start_matches('*');
        if !fname.is_empty() && !fname.contains('/') && !fname.contains('\\') {
            map.insert(fname.to_string(), hash.to_ascii_lowercase());
        }
    }
    map
}

/// Strict allowlist for portable archive entries and companion file tracking.
/// Rejects path traversal, absolute paths, drive letters, and `config.json`.
pub fn normalize_and_validate_portable_rel_path(raw: &str) -> Option<String> {
    let norm = raw.replace('\\', "/");
    if norm.is_empty()
        || norm.starts_with('/')
        || norm.contains("..")
        || norm.contains(':')
        || norm.bytes().any(|b| b < 0x20 || b == 0x7F)
    {
        return None;
    }
    let norm = norm.trim_start_matches("./");
    if matches!(
        norm,
        "simpleplayer.exe"
            | "libmpv-2.dll"
            | "LICENSE"
            | "THIRD_PARTY_LICENSES.txt"
            | "portable"
    ) {
        return Some(norm.to_string());
    }
    if let Some(sub) = norm.strip_prefix("licenses/") {
        if !sub.is_empty()
            && sub.len() <= 64
            && !sub.contains('/')
            && sub.ends_with(".txt")
            && sub
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Some(norm.to_string());
        }
    }
    None
}

pub fn decide_portable_update_mode(
    exe_dir: &Path,
    manifest: Option<&UpdateManifest>,
) -> UpdateKind {
    let mut changed = Vec::new();
    // Always verify core companion files exist locally even if a manifest omits them
    for &core_rel in CORE_COMPANION_FILES {
        if !exe_dir.join(core_rel).is_file() {
            changed.push(core_rel.to_string());
        }
    }
    if let Some(m) = manifest {
        for (raw_rel, expected_hash) in &m.companion_files {
            let Some(rel) = normalize_and_validate_portable_rel_path(raw_rel) else {
                continue;
            };
            if rel == "simpleplayer.exe" || rel == "portable" {
                continue;
            }
            if !is_valid_sha256_hex(expected_hash) {
                continue;
            }
            let local_path = exe_dir.join(&rel);
            let matches_local = local_path.is_file()
                && sha256_file(&local_path)
                    .map(|h| sha256_eq(&h, expected_hash))
                    .unwrap_or(false);
            if !matches_local && !changed.contains(&rel) {
                changed.push(rel);
            }
        }
    }
    changed.sort();
    if changed.is_empty() {
        UpdateKind::PortableExeOnly
    } else {
        UpdateKind::PortableFullZip { changed_files: changed }
    }
}

fn check_for_updates_from_url(
    latest_api_url: &str,
    current_version: &str,
    portable_mode: bool,
    exe_dir: &Path,
    allow_test_loopback_http: bool,
    cancel: &ActiveHttpCancel,
) -> Result<Option<UpdateInfo>, (UpdateErrorKind, String)> {
    let api_bytes = http_get_bytes(
        latest_api_url,
        Some("application/vnd.github+json"),
        MAX_API_JSON_BYTES,
        allow_test_loopback_http,
        cancel,
    )
    .map_err(|e| match e {
        HttpError::Status(404) | HttpError::Status(403) => (
            UpdateErrorKind::NetworkOrPrivate,
            "GitHub release unavailable (HTTP 403/404)".into(),
        ),
        HttpError::Status(code) => (
            UpdateErrorKind::NetworkOrPrivate,
            format!("HTTP {}", code),
        ),
        HttpError::TooLarge => (
            UpdateErrorKind::VerificationFailed,
            "Release API payload exceeded size limit".into(),
        ),
        HttpError::Transport(m) => (UpdateErrorKind::NetworkOrPrivate, m),
    })?;

    let rel: GitHubRelease = serde_json::from_slice(&api_bytes).map_err(|e| {
        (
            UpdateErrorKind::VerificationFailed,
            format!("invalid release JSON: {}", e),
        )
    })?;

    if rel.draft || rel.prerelease {
        return Ok(None);
    }

    let Some(parsed_latest) = SemVer::parse(&rel.tag_name) else {
        return Err((
            UpdateErrorKind::VerificationFailed,
            format!("unrecognized tag '{}'", rel.tag_name),
        ));
    };
    let latest_norm = parsed_latest.normalized();
    if !is_newer_version(&latest_norm, current_version) {
        return Ok(None);
    }

    // Fetch mandatory SHA256SUMS.txt
    let sums_asset = rel
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS.txt")
        .ok_or_else(|| {
            (
                UpdateErrorKind::VerificationFailed,
                "SHA256SUMS.txt missing from release".into(),
            )
        })?;
    let sums_bytes = http_get_bytes(
        &sums_asset.browser_download_url,
        Some("application/octet-stream"),
        MAX_TEXT_META_BYTES,
        allow_test_loopback_http,
        cancel,
    )
    .map_err(|e| (UpdateErrorKind::NetworkOrPrivate, format!("SHA256SUMS fetch: {:?}", e)))?;
    let sums_text = String::from_utf8(sums_bytes).map_err(|_| {
        (
            UpdateErrorKind::VerificationFailed,
            "SHA256SUMS.txt is not valid UTF-8".into(),
        )
    })?;
    let sums = parse_sha256sums(&sums_text);

    // Fetch and strictly verify update-manifest.json whenever present in the release.
    // Never silently fall back to EXE-only on fetch/parse/checksum error (prevents DLL mismatch).
    let manifest: Option<UpdateManifest> = if let Some(m_asset) =
        rel.assets.iter().find(|a| a.name == "update-manifest.json")
    {
        let exp_manifest_sha = sums.get("update-manifest.json").ok_or_else(|| {
            (
                UpdateErrorKind::VerificationFailed,
                "update-manifest.json SHA-256 missing in SHA256SUMS.txt".into(),
            )
        })?;
        let mb = http_get_bytes(
            &m_asset.browser_download_url,
            Some("application/octet-stream"),
            MAX_TEXT_META_BYTES,
            allow_test_loopback_http,
            cancel,
        )
        .map_err(|e| (UpdateErrorKind::NetworkOrPrivate, format!("update-manifest fetch: {:?}", e)))?;
        let actual = sha256_bytes(&mb).map_err(|e| (UpdateErrorKind::VerificationFailed, e))?;
        if !sha256_eq(&actual, exp_manifest_sha) {
            return Err((
                UpdateErrorKind::VerificationFailed,
                "update-manifest.json SHA-256 mismatch".into(),
            ));
        }
        let m: UpdateManifest = serde_json::from_slice(&mb).map_err(|e| {
            (
                UpdateErrorKind::VerificationFailed,
                format!("invalid update-manifest.json: {}", e),
            )
        })?;
        if m.schema != 1
            || SemVer::parse(&m.version).map(|v| v.normalized()).as_deref()
                != Some(latest_norm.as_str())
        {
            return Err((
                UpdateErrorKind::VerificationFailed,
                "update-manifest.json schema or version mismatch".into(),
            ));
        }
        Some(m)
    } else {
        None
    };

    let (kind, target_asset_name) = if portable_mode {
        let mode = decide_portable_update_mode(exe_dir, manifest.as_ref());
        let name = match &mode {
            UpdateKind::PortableExeOnly => "simpleplayer.exe".to_string(),
            UpdateKind::PortableFullZip { .. } => "SimplePlayer-Portable-x64.zip".to_string(),
            UpdateKind::Installer => unreachable!(),
        };
        (mode, name)
    } else {
        (
            UpdateKind::Installer,
            format!("SimplePlayer-Setup-{}.exe", latest_norm),
        )
    };

    let target_asset = rel
        .assets
        .iter()
        .find(|a| a.name == target_asset_name)
        .ok_or_else(|| {
            (
                UpdateErrorKind::VerificationFailed,
                format!("asset '{}' missing from release", target_asset_name),
            )
        })?;
    let expected_sha256 = sums.get(&target_asset_name).cloned().ok_or_else(|| {
        (
            UpdateErrorKind::VerificationFailed,
            format!("SHA-256 for '{}' missing in SHA256SUMS.txt", target_asset_name),
        )
    })?;

    // Validate download URL right away
    let _ = parse_url_strict(&target_asset.browser_download_url, allow_test_loopback_http)
        .map_err(|e| (UpdateErrorKind::VerificationFailed, e))?;

    let release_url = if is_valid_github_release_page(&rel.html_url) {
        rel.html_url
    } else {
        format!("{}tag/{}", RELEASES_PAGE_PREFIX, rel.tag_name)
    };

    Ok(Some(UpdateInfo {
        version: latest_norm,
        tag: rel.tag_name,
        release_url,
        download_url: target_asset.browser_download_url.clone(),
        asset_name: target_asset.name.clone(),
        expected_sha256,
        asset_size: target_asset.size,
        kind,
        manifest,
    }))
}

fn download_verified_file<F>(
    url: &str,
    dest_path: &Path,
    expected_sha256: &str,
    allow_test_loopback_http: bool,
    cancel: &ActiveHttpCancel,
    mut on_progress: F,
) -> Result<(), (UpdateErrorKind, String)>
where
    F: FnMut(u64, u64),
{
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| (UpdateErrorKind::ApplyFailed, format!("create dir: {}", e)))?;
        reject_if_reparse_point(parent).map_err(|e| (UpdateErrorKind::VerificationFailed, e))?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest_path)
        .map_err(|e| (UpdateErrorKind::ApplyFailed, format!("create unique temp file: {}", e)))?;
    let mut hasher = Sha256Hasher::new()
        .map_err(|e| (UpdateErrorKind::VerificationFailed, e))?;

    let dl_res = http_get_stream(
        url,
        Some("application/octet-stream"),
        MAX_ASSET_DOWNLOAD_BYTES,
        allow_test_loopback_http,
        cancel,
        |chunk, received, total| {
            file.write_all(chunk).map_err(|e| e.to_string())?;
            hasher.update(chunk)?;
            on_progress(received, total);
            Ok(())
        },
    );
    if let Err(e) = dl_res {
        drop(file);
        let _ = fs::remove_file(dest_path);
        return Err(match e {
            HttpError::TooLarge => (
                UpdateErrorKind::VerificationFailed,
                "Download exceeded maximum size".into(),
            ),
            HttpError::Status(code) => (UpdateErrorKind::NetworkOrPrivate, format!("HTTP {}", code)),
            HttpError::Transport(m) => (UpdateErrorKind::NetworkOrPrivate, m),
        });
    }
    if let Err(e) = file.flush().and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(dest_path);
        return Err((UpdateErrorKind::ApplyFailed, format!("sync download: {}", e)));
    }
    drop(file);

    let actual_sha256 = hasher
        .finish_hex()
        .map_err(|e| (UpdateErrorKind::VerificationFailed, e))?;
    if !sha256_eq(&actual_sha256, expected_sha256) {
        let _ = fs::remove_file(dest_path);
        return Err((
            UpdateErrorKind::VerificationFailed,
            "SHA-256 checksum mismatch".into(),
        ));
    }
    Ok(())
}

fn verify_pe_header(path: &Path) -> Result<(), String> {
    let mut f = File::open(path).map_err(|e| format!("open exe: {}", e))?;
    let mut magic = [0u8; 2];
    f.read_exact(&mut magic)
        .map_err(|_| "file too short to be a Windows executable".to_string())?;
    if &magic != b"MZ" {
        return Err("downloaded executable does not start with MZ PE header".into());
    }
    Ok(())
}

/// Standard IEEE 802.3 CRC-32 for verifying extracted ZIP entries without extra dependencies.
fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    crc = !crc;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn read_u16_le(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32_le(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Pure-Rust ZIP extractor for `SimplePlayer-Portable-x64.zip`.
/// Enforces:
/// - Strict entry allowlist (rejects path traversal / unknown executables / `config.json`)
/// - Uncompressed per-entry and total zip-bomb caps
/// - IEEE CRC-32 and uncompressed length verification per entry
pub fn extract_safe_portable_zip(zip_path: &Path, stage_dir: &Path) -> Result<Vec<String>, String> {
    let mut f = File::open(zip_path).map_err(|e| format!("open zip: {}", e))?;
    let file_len = f.metadata().map_err(|e| e.to_string())?.len();
    if file_len < 22 || file_len > MAX_ASSET_DOWNLOAD_BYTES {
        return Err("invalid ZIP file size".into());
    }

    // Locate End of Central Directory (EOCD) signature 0x06054b50 in the last 64 KiB + 22 bytes
    let tail_len = file_len.min(65535 + 22) as usize;
    let tail_start = file_len - tail_len as u64;
    f.seek(SeekFrom::Start(tail_start)).map_err(|e| e.to_string())?;
    let mut tail = vec![0u8; tail_len];
    f.read_exact(&mut tail).map_err(|e| e.to_string())?;

    let mut eocd_off = None;
    for i in (0..=tail_len.saturating_sub(22)).rev() {
        if read_u32_le(&tail, i) == Some(0x0605_4B50) {
            let comment_len = read_u16_le(&tail, i + 20).unwrap_or(0) as usize;
            if i + 22 + comment_len == tail_len {
                eocd_off = Some(i);
                break;
            }
        }
    }
    let eocd_off = eocd_off.ok_or_else(|| "ZIP EOCD not found".to_string())?;
    let entry_count_raw = read_u16_le(&tail, eocd_off + 10).ok_or("bad EOCD count")?;
    let cd_size_raw = read_u32_le(&tail, eocd_off + 12).ok_or("bad CD size")?;
    let cd_offset_raw = read_u32_le(&tail, eocd_off + 16).ok_or("bad CD offset")?;
    if entry_count_raw == 0xFFFF || cd_size_raw == 0xFFFF_FFFF || cd_offset_raw == 0xFFFF_FFFF {
        return Err("ZIP64 archives are unsupported".into());
    }
    let entry_count = entry_count_raw as usize;
    let cd_size = cd_size_raw as u64;
    let cd_offset = cd_offset_raw as u64;
    if entry_count == 0
        || entry_count > MAX_ZIP_ENTRIES
        || cd_size > 2 * 1024 * 1024
        || cd_offset.checked_add(cd_size).map(|end| end > file_len).unwrap_or(true)
    {
        return Err("ZIP central directory out of bounds".into());
    }

    f.seek(SeekFrom::Start(cd_offset)).map_err(|e| e.to_string())?;
    let mut cd = vec![0u8; cd_size as usize];
    f.read_exact(&mut cd).map_err(|e| e.to_string())?;

    fs::create_dir_all(stage_dir).map_err(|e| format!("create stage dir: {}", e))?;
    reject_if_reparse_point(stage_dir)?;

    let mut pos = 0usize;
    let mut total_uncompressed: u64 = 0;
    let mut seen_lower: HashSet<String> = HashSet::new();
    let mut extracted = Vec::new();

    for _ in 0..entry_count {
        if pos + 46 > cd.len() || read_u32_le(&cd, pos) != Some(0x0201_4B50) {
            return Err("corrupt ZIP central directory entry".into());
        }
        let flags = read_u16_le(&cd, pos + 8).ok_or("flags")?;
        if (flags & 0x0001) != 0 {
            return Err("encrypted ZIP entries are unsupported".into());
        }
        let method = read_u16_le(&cd, pos + 10).ok_or("method")?;
        let expected_crc = read_u32_le(&cd, pos + 16).ok_or("crc")?;
        let comp_size_raw = read_u32_le(&cd, pos + 20).ok_or("comp_size")?;
        let uncomp_size_raw = read_u32_le(&cd, pos + 24).ok_or("uncomp_size")?;
        let name_len = read_u16_le(&cd, pos + 28).ok_or("name_len")? as usize;
        let extra_len = read_u16_le(&cd, pos + 30).ok_or("extra_len")? as usize;
        let comment_len = read_u16_le(&cd, pos + 32).ok_or("comment_len")? as usize;
        let local_off_raw = read_u32_le(&cd, pos + 42).ok_or("local_off")?;
        if comp_size_raw == 0xFFFF_FFFF || uncomp_size_raw == 0xFFFF_FFFF || local_off_raw == 0xFFFF_FFFF {
            return Err("ZIP64 entry fields are unsupported".into());
        }
        let comp_size = comp_size_raw as u64;
        let uncomp_size = uncomp_size_raw as u64;
        let local_off = local_off_raw as u64;

        let name_end = pos + 46 + name_len;
        let next_pos = name_end + extra_len + comment_len;
        if next_pos > cd.len() {
            return Err("ZIP entry header truncated".into());
        }
        let raw_name_bytes = &cd[pos + 46..name_end];
        let raw_name = std::str::from_utf8(raw_name_bytes)
            .map_err(|_| "ZIP entry filename is not UTF-8".to_string())?;
        pos = next_pos;

        // Skip directory markers (e.g., "licenses/")
        if raw_name.ends_with('/') || raw_name.ends_with('\\') {
            continue;
        }
        // Never overwrite user's config.json even if a custom archive included it
        if raw_name.eq_ignore_ascii_case("config.json") {
            continue;
        }
        let rel = normalize_and_validate_portable_rel_path(raw_name)
            .ok_or_else(|| format!("disallowed ZIP entry path '{}'", raw_name))?;
        if !seen_lower.insert(rel.to_ascii_lowercase()) {
            return Err(format!("duplicate ZIP entry '{}'", rel));
        }

        if uncomp_size > MAX_ZIP_ENTRY_UNCOMPRESSED_BYTES {
            return Err(format!("ZIP entry '{}' exceeds size limit", rel));
        }
        total_uncompressed = total_uncompressed
            .checked_add(uncomp_size)
            .ok_or_else(|| "ZIP uncompressed size overflow".to_string())?;
        if total_uncompressed > MAX_ZIP_TOTAL_UNCOMPRESSED_BYTES {
            return Err("ZIP total uncompressed size exceeds limit".into());
        }

        // Read & cross-check local file header against central directory
        if local_off.checked_add(30).map(|end| end > file_len).unwrap_or(true) {
            return Err("ZIP local header out of bounds".into());
        }
        f.seek(SeekFrom::Start(local_off)).map_err(|e| e.to_string())?;
        let mut lfh = [0u8; 30];
        f.read_exact(&mut lfh).map_err(|e| e.to_string())?;
        if read_u32_le(&lfh, 0) != Some(0x0403_4B50) {
            return Err("invalid ZIP local file header".into());
        }
        let l_method = read_u16_le(&lfh, 8).ok_or("l_method")?;
        if l_method != method {
            return Err(format!("ZIP local/central method mismatch for '{}'", rel));
        }
        let l_name_len = read_u16_le(&lfh, 26).ok_or("l_name_len")? as usize;
        let l_extra_len = read_u16_le(&lfh, 28).ok_or("l_extra_len")? as u64;
        if l_name_len != name_len {
            return Err(format!("ZIP local/central name length mismatch for '{}'", rel));
        }
        let mut l_name_buf = vec![0u8; l_name_len];
        f.read_exact(&mut l_name_buf).map_err(|e| e.to_string())?;
        if l_name_buf.as_slice() != raw_name_bytes {
            return Err(format!("ZIP local/central filename mismatch for '{}'", rel));
        }
        let data_off = local_off
            .checked_add(30 + l_name_len as u64 + l_extra_len)
            .ok_or("data_off overflow")?;
        if data_off.checked_add(comp_size).map(|end| end > file_len).unwrap_or(true) {
            return Err("ZIP compressed data out of bounds".into());
        }
        f.seek(SeekFrom::Start(data_off)).map_err(|e| e.to_string())?;

        let out_path = stage_dir.join(&rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            reject_if_reparse_point(parent)?;
        }
        let mut out_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&out_path)
            .map_err(|e| e.to_string())?;

        let mut crc = 0u32;
        let mut written: u64 = 0;
        let mut io_buf = [0u8; 32 * 1024];

        match method {
            0 => {
                if comp_size != uncomp_size {
                    return Err(format!("ZIP store size mismatch for '{}'", rel));
                }
                let mut reader = (&mut f).take(comp_size);
                loop {
                    let n = reader.read(&mut io_buf).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    written += n as u64;
                    if written > MAX_ZIP_ENTRY_UNCOMPRESSED_BYTES {
                        return Err("ZIP entry exceeded limit during read".into());
                    }
                    crc = crc32_update(crc, &io_buf[..n]);
                    out_file.write_all(&io_buf[..n]).map_err(|e| e.to_string())?;
                }
            }
            8 => {
                let comp_reader = (&mut f).take(comp_size);
                let mut dec = DeflateDecoder::new(comp_reader).take(uncomp_size.saturating_add(1));
                loop {
                    let n = dec.read(&mut io_buf).map_err(|e| format!("deflate '{}': {}", rel, e))?;
                    if n == 0 {
                        break;
                    }
                    written += n as u64;
                    if written > uncomp_size || written > MAX_ZIP_ENTRY_UNCOMPRESSED_BYTES {
                        return Err(format!("ZIP entry '{}' exceeded declared uncompressed size", rel));
                    }
                    crc = crc32_update(crc, &io_buf[..n]);
                    out_file.write_all(&io_buf[..n]).map_err(|e| e.to_string())?;
                }
            }
            other => {
                return Err(format!("unsupported ZIP compression method {}", other));
            }
        }
        out_file.flush().map_err(|e| e.to_string())?;
        if written != uncomp_size || crc != expected_crc {
            return Err(format!(
                "ZIP integrity check failed for '{}' (size {}/{}, crc {:08x}/{:08x})",
                rel, written, uncomp_size, crc, expected_crc
            ));
        }
        extracted.push(rel);
    }

    if !extracted.iter().any(|p| p == "simpleplayer.exe") {
        return Err("ZIP archive does not contain simpleplayer.exe".into());
    }
    Ok(extracted)
}

fn move_replace(src: &Path, dst: &Path, write_through: bool) -> Result<(), String> {
    let sw = to_wide(&src.to_string_lossy());
    let dw = to_wide(&dst.to_string_lossy());
    let mut flags = MOVEFILE_REPLACE_EXISTING;
    if write_through {
        flags |= MOVEFILE_WRITE_THROUGH;
    }
    unsafe {
        MoveFileExW(PCWSTR(sw.as_ptr()), PCWSTR(dw.as_ptr()), flags)
            .map_err(|e| format!("MoveFileExW({:?} -> {:?}): {}", src, dst, e))
    }
}

/// Replaces `exe_dir/simpleplayer.exe` transactionally with a verified staged binary,
/// renaming the currently running executable to a PID-unique `.sp_old_<pid>` backup (with rollback on error).
pub fn apply_portable_exe_staged(
    exe_dir: &Path,
    staged_exe: &Path,
    expected_sha256: &str,
) -> Result<(), String> {
    reject_if_reparse_point(exe_dir)?;
    verify_pe_header(staged_exe)?;
    let actual = sha256_file(staged_exe)?;
    if !sha256_eq(&actual, expected_sha256) {
        return Err("staged executable SHA-256 mismatch".into());
    }
    let live_exe = exe_dir.join("simpleplayer.exe");
    reject_if_reparse_point(&live_exe)?;
    let backup_exe = exe_dir.join(format!("simpleplayer.exe.sp_old_{}", unique_update_nonce()));
    let had_live = live_exe.exists();
    if had_live {
        move_replace(&live_exe, &backup_exe, false)?;
    }
    if let Err(e) = move_replace(staged_exe, &live_exe, true) {
        if had_live {
            let _ = move_replace(&backup_exe, &live_exe, true);
        }
        return Err(e);
    }
    Ok(())
}

/// Extracts and applies a verified portable ZIP into `exe_dir` with full rollback on error.
/// Preserves `config.json` and replaces `simpleplayer.exe` + all companion DLL/license files.
pub fn apply_portable_zip_staged(
    exe_dir: &Path,
    zip_path: &Path,
    expected_zip_sha256: &str,
    manifest: Option<&UpdateManifest>,
) -> Result<(), String> {
    reject_if_reparse_point(exe_dir)?;
    let zip_sha = sha256_file(zip_path)?;
    if !sha256_eq(&zip_sha, expected_zip_sha256) {
        return Err("portable ZIP SHA-256 mismatch".into());
    }
    let nonce = unique_update_nonce();
    let stage_dir = exe_dir.join(format!("_sp_update_stage_{}", nonce));
    let _ = fs::remove_dir_all(&stage_dir);

    let extracted = match extract_safe_portable_zip(zip_path, &stage_dir) {
        Ok(list) => list,
        Err(e) => {
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(e);
        }
    };

    // Verify extracted simpleplayer.exe PE header + manifest checksums when available
    let staged_exe = stage_dir.join("simpleplayer.exe");
    if let Err(e) = verify_pe_header(&staged_exe) {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(e);
    }
    if let Some(m) = manifest {
        if let Some(exp_exe) = m.assets.get("simpleplayer.exe") {
            let actual = sha256_file(&staged_exe).unwrap_or_default();
            if !sha256_eq(&actual, exp_exe) {
                let _ = fs::remove_dir_all(&stage_dir);
                return Err("extracted simpleplayer.exe SHA-256 mismatch against manifest".into());
            }
        }
        for (raw_rel, exp_hash) in &m.companion_files {
            if let Some(rel) = normalize_and_validate_portable_rel_path(raw_rel) {
                let sp = stage_dir.join(&rel);
                if sp.is_file() {
                    let actual = sha256_file(&sp).unwrap_or_default();
                    if !sha256_eq(&actual, exp_hash) {
                        let _ = fs::remove_dir_all(&stage_dir);
                        return Err(format!("extracted '{}' SHA-256 mismatch against manifest", rel));
                    }
                }
            }
        }
    }

    // Apply companion files first, then simpleplayer.exe last, maintaining a full rollback journal.
    let mut ordered = extracted;
    ordered.sort_by_key(|p| if p == "simpleplayer.exe" { 1u8 } else { 0u8 });

    // (dest_path, Option<backup_path>)
    let mut applied: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    let mut apply_err: Option<String> = None;

    for rel in &ordered {
        let src = stage_dir.join(rel);
        let dst = exe_dir.join(rel);
        if let Some(parent) = dst.parent() {
            if let Err(e) = fs::create_dir_all(parent).and_then(|_| {
                reject_if_reparse_point(parent).map_err(|m| std::io::Error::new(std::io::ErrorKind::Other, m))
            }) {
                apply_err = Some(format!("prepare parent {:?}: {}", parent, e));
                break;
            }
        }
        if let Err(e) = reject_if_reparse_point(&dst) {
            apply_err = Some(e);
            break;
        }
        // Skip unchanged companion files to avoid unnecessary DLL/file swaps
        if rel != "simpleplayer.exe" && dst.is_file() {
            if let (Ok(h_src), Ok(h_dst)) = (sha256_file(&src), sha256_file(&dst)) {
                if sha256_eq(&h_src, &h_dst) {
                    continue;
                }
            }
        }
        let backup = if dst.exists() {
            let mut b = dst.as_os_str().to_os_string();
            b.push(format!(".sp_old_{}", nonce));
            let bp = PathBuf::from(b);
            if let Err(e) = move_replace(&dst, &bp, false) {
                apply_err = Some(e);
                break;
            }
            Some(bp)
        } else {
            None
        };
        if let Err(e) = move_replace(&src, &dst, true) {
            if let Some(bp) = backup {
                let _ = move_replace(&bp, &dst, true);
            }
            apply_err = Some(e);
            break;
        }
        applied.push((dst, backup));
    }

    let _ = fs::remove_dir_all(&stage_dir);

    if let Some(err) = apply_err {
        // Roll back every replaced file in reverse order
        for (dst, backup) in applied.into_iter().rev() {
            if let Some(bp) = backup {
                let _ = move_replace(&bp, &dst, true);
            } else {
                let _ = fs::remove_file(&dst);
            }
        }
        return Err(err);
    }

    Ok(())
}

fn spawn_process_direct(exe: &Path, args: &str, work_dir: &Path) -> Result<(), String> {
    let exe_w = to_wide(&exe.to_string_lossy());
    let mut cmd_w = to_wide(&format!("\"{}\" {}", exe.to_string_lossy(), args));
    let work_w = to_wide(&work_dir.to_string_lossy());
    let si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(
            PCWSTR(exe_w.as_ptr()),
            PWSTR(cmd_w.as_mut_ptr()),
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(0),
            None,
            PCWSTR(work_w.as_ptr()),
            &si,
            &mut pi,
        )
        .map_err(|e| format!("CreateProcessW({:?}): {}", exe, e))?;
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
    }
    Ok(())
}

pub fn relaunch_updated_exe(exe_path: &Path) -> Result<(), String> {
    let pid = unsafe { GetCurrentProcessId() };
    let work_dir = exe_path.parent().unwrap_or_else(|| Path::new("."));
    spawn_process_direct(exe_path, &format!("--updated-from {}", pid), work_dir)
}

pub fn launch_verified_installer(setup_exe: &Path, expected_sha256: &str) -> Result<(), String> {
    verify_pe_header(setup_exe)?;
    let actual = sha256_file(setup_exe)?;
    if !sha256_eq(&actual, expected_sha256) {
        return Err("installer SHA-256 mismatch".into());
    }
    let work_dir = setup_exe.parent().unwrap_or_else(|| Path::new("."));
    spawn_process_direct(setup_exe, "/SP- /CLOSEAPPLICATIONS /RESTARTAPPLICATIONS", work_dir)
}

/// Waits briefly for the previous SimplePlayer process PID to exit (verifying image path first
/// to avoid waiting on an OS-recycled unrelated PID), then cleans up `.sp_old*` backups.
pub fn wait_for_old_process_and_cleanup(old_pid: u32, exe_dir: &Path) {
    if old_pid != 0 {
        unsafe {
            if let Ok(h) = OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                false,
                old_pid,
            ) {
                if !h.0.is_null() {
                    let mut buf = vec![0u16; 1024];
                    let mut len = buf.len() as u32;
                    let is_same_app = QueryFullProcessImageNameW(
                        h,
                        PROCESS_NAME_FORMAT(0),
                        PWSTR(buf.as_mut_ptr()),
                        &mut len,
                    )
                    .is_ok()
                        && {
                            let img_path = PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]));
                            let same_dir = img_path
                                .parent()
                                .and_then(|p| Some(p.to_string_lossy().eq_ignore_ascii_case(&exe_dir.to_string_lossy())))
                                .unwrap_or(false);
                            let name_ok = img_path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .map(|n| n.to_ascii_lowercase().starts_with("simpleplayer.exe"))
                                .unwrap_or(false);
                            same_dir && name_ok
                        };
                    if is_same_app {
                        let _ = WaitForSingleObject(h, 4000);
                    }
                    let _ = CloseHandle(h);
                }
            }
        }
    }
    cleanup_old_update_files(exe_dir);
}

/// Removes leftover `.sp_old*` backups, partial `.sp_new_*` / `_sp_update_*` files,
/// stale `_sp_update_stage_*` directories, and old installer temp directories.
pub fn cleanup_old_update_files(exe_dir: &Path) {
    fn clean_dir(dir: &Path, depth: u8) {
        if is_reparse_point(dir) {
            return;
        }
        let Ok(rd) = fs::read_dir(dir) else { return };
        for entry in rd.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                if name.starts_with("_sp_update_stage_") {
                    let _ = fs::remove_dir_all(&path);
                } else if depth == 0 && name.eq_ignore_ascii_case("licenses") {
                    clean_dir(&path, depth + 1);
                }
            } else if name.ends_with(".sp_old")
                || name.contains(".sp_old_")
                || name.contains(".sp_new_")
                || name.starts_with("_sp_update_")
            {
                let _ = fs::remove_file(&path);
            }
        }
    }
    clean_dir(exe_dir, 0);

    // Clean up stale installer staging folders under %LOCALAPPDATA%\SimplePlayer\Updates
    let upd_root = installer_updates_root_dir();
    if upd_root.is_dir() && !is_reparse_point(&upd_root) {
        if let Ok(rd) = fs::read_dir(&upd_root) {
            for entry in rd.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if path.is_dir() && name.starts_with("upd_") {
                    let _ = fs::remove_dir_all(&path);
                }
            }
        }
    }
}

pub fn format_update_error(lang: UiLanguage, code: UpdateErrorKind, detail: &str) -> String {
    match code {
        UpdateErrorKind::NetworkOrPrivate => {
            if detail.contains("403/404") {
                if is_en(lang) {
                    "Could not reach GitHub Releases (repo may be private or unavailable)".into()
                } else {
                    "更新情報を取得できませんでした（リポジトリ非公開またはオフラインの可能性があります）".into()
                }
            } else if is_en(lang) {
                "Could not connect to GitHub to check for updates".into()
            } else {
                "GitHub へ接続できませんでした（オフラインまたは通信エラー）".into()
            }
        }
        UpdateErrorKind::VerificationFailed => {
            if is_en(lang) {
                "Update integrity verification (SHA-256) failed".into()
            } else {
                "更新ファイルの署名・SHA-256 検証に失敗しました".into()
            }
        }
        UpdateErrorKind::ApplyFailed => {
            if is_en(lang) {
                "Failed to apply update (check folder write permissions)".into()
            } else {
                "更新の適用に失敗しました（書き込み権限を確認してください）".into()
            }
        }
    }
}

pub fn format_update_summary(lang: UiLanguage, info: &UpdateInfo) -> String {
    let mb = (info.asset_size as f64) / (1024.0 * 1024.0);
    let size_part = if info.asset_size > 0 {
        format!("{:.1} MB", mb.max(0.1))
    } else {
        String::new()
    };
    match &info.kind {
        UpdateKind::PortableExeOnly => {
            if is_en(lang) {
                if size_part.is_empty() {
                    format!("v{} available (EXE only)", info.version)
                } else {
                    format!("v{} available (EXE only · {})", info.version, size_part)
                }
            } else if size_part.is_empty() {
                format!("v{} が利用可能（本体のみ更新）", info.version)
            } else {
                format!("v{} が利用可能（本体のみ・{}）", info.version, size_part)
            }
        }
        UpdateKind::PortableFullZip { changed_files } => {
            let has_dll = changed_files.iter().any(|f| f.eq_ignore_ascii_case("libmpv-2.dll"));
            if is_en(lang) {
                let what = if has_dll { "includes DLL/licenses" } else { "includes license updates" };
                if size_part.is_empty() {
                    format!("v{} available ({})", info.version, what)
                } else {
                    format!("v{} available ({} · {})", info.version, what, size_part)
                }
            } else {
                let what = if has_dll { "DLL・ライセンス更新あり" } else { "ライセンス更新あり" };
                if size_part.is_empty() {
                    format!("v{} が利用可能（{}）", info.version, what)
                } else {
                    format!("v{} が利用可能（{}・{}）", info.version, what, size_part)
                }
            }
        }
        UpdateKind::Installer => {
            if is_en(lang) {
                if size_part.is_empty() {
                    format!("v{} available (installer)", info.version)
                } else {
                    format!("v{} available (installer · {})", info.version, size_part)
                }
            } else if size_part.is_empty() {
                format!("v{} が利用可能（インストーラー）", info.version)
            } else {
                format!("v{} が利用可能（インストーラー・{}）", info.version, size_part)
            }
        }
    }
}

struct ApplyingGuard(Arc<AtomicBool>);

impl Drop for ApplyingGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Non-blocking update controller owned by `App`.
pub struct UpdateController {
    state: Arc<Mutex<UpdateStatus>>,
    busy: Arc<AtomicBool>,
    applying: Arc<AtomicBool>,
    cancel: Arc<ActiveHttpCancel>,
    notify_hwnd: isize,
}

impl UpdateController {
    pub fn new(main_hwnd: HWND) -> Self {
        Self {
            state: Arc::new(Mutex::new(UpdateStatus::Idle)),
            busy: Arc::new(AtomicBool::new(false)),
            applying: Arc::new(AtomicBool::new(false)),
            cancel: Arc::new(ActiveHttpCancel::default()),
            notify_hwnd: main_hwnd.0 as isize,
        }
    }

    pub fn snapshot(&self) -> UpdateStatus {
        self.state.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn is_applying(&self) -> bool {
        self.applying.load(Ordering::Acquire)
    }

    /// Cancels any in-flight network request immediately (closing WinHTTP session handle),
    /// and if file replacement is actively mid-transaction, waits briefly so rollback/swap finishes cleanly.
    pub fn cancel_and_shutdown(&self) {
        self.cancel.abort_now();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(3500);
        while self.applying.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    pub fn check_now(&self, manual: bool, portable_mode: bool, exe_dir: PathBuf) {
        if self.busy.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return;
        }
        self.cancel.reset();
        if let Ok(mut g) = self.state.lock() {
            *g = UpdateStatus::Checking { manual };
        }
        let hwnd_raw = self.notify_hwnd;
        post_update_event(hwnd_raw);

        let state_w = Arc::clone(&self.state);
        let busy_w = Arc::clone(&self.busy);
        let cancel_w = Arc::clone(&self.cancel);

        let spawned = std::thread::Builder::new()
            .name("sp-update-check".into())
            .spawn(move || {
                let res = check_for_updates_from_url(
                    RELEASES_LATEST_URL,
                    CURRENT_VERSION,
                    portable_mode,
                    &exe_dir,
                    false,
                    &cancel_w,
                );
                if !cancel_w.is_cancelled() {
                    if let Ok(mut g) = state_w.lock() {
                        *g = match res {
                            Ok(Some(info)) => UpdateStatus::Available { info, manual },
                            Ok(None) => UpdateStatus::UpToDate,
                            Err((code, detail)) => UpdateStatus::Error { code, detail, manual },
                        };
                    }
                    post_update_event(hwnd_raw);
                }
                busy_w.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            self.busy.store(false, Ordering::Release);
        }
    }

    pub fn start_apply(&self, info: UpdateInfo, exe_dir: PathBuf) {
        if self.busy.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return;
        }
        self.cancel.reset();
        if let Ok(mut g) = self.state.lock() {
            *g = UpdateStatus::Downloading {
                info: info.clone(),
                received: 0,
                total: info.asset_size,
            };
        }
        let hwnd_raw = self.notify_hwnd;
        post_update_event(hwnd_raw);

        let state_w = Arc::clone(&self.state);
        let busy_w = Arc::clone(&self.busy);
        let applying_w = Arc::clone(&self.applying);
        let cancel_w = Arc::clone(&self.cancel);

        let spawned = std::thread::Builder::new()
            .name("sp-update-apply".into())
            .spawn(move || {
                let nonce = unique_update_nonce();
                let dl_path = match &info.kind {
                    UpdateKind::PortableExeOnly => exe_dir.join(format!("simpleplayer.exe.sp_new_{}", nonce)),
                    UpdateKind::PortableFullZip { .. } => exe_dir.join(format!("_sp_update_{}.zip", nonce)),
                    UpdateKind::Installer => installer_updates_root_dir()
                        .join(format!("upd_{}", nonce))
                        .join(&info.asset_name),
                };

                let mut last_pct: u64 = 999;
                let mut last_notify = std::time::Instant::now();
                let dl_res = download_verified_file(
                    &info.download_url,
                    &dl_path,
                    &info.expected_sha256,
                    false,
                    &cancel_w,
                    |received, total_hdr| {
                        let total = if total_hdr > 0 { total_hdr } else { info.asset_size };
                        let pct = if total > 0 { (received * 100 / total).min(100) } else { 0 };
                        if pct != last_pct || last_notify.elapsed().as_millis() >= 180 {
                            last_pct = pct;
                            last_notify = std::time::Instant::now();
                            if let Ok(mut g) = state_w.lock() {
                                *g = UpdateStatus::Downloading {
                                    info: info.clone(),
                                    received,
                                    total,
                                };
                            }
                            post_update_event(hwnd_raw);
                        }
                    },
                );

                if let Err((code, detail)) = dl_res {
                    let _ = fs::remove_file(&dl_path);
                    if !cancel_w.is_cancelled() {
                        if let Ok(mut g) = state_w.lock() {
                            *g = UpdateStatus::Error { code, detail, manual: true };
                        }
                        post_update_event(hwnd_raw);
                    }
                    busy_w.store(false, Ordering::Release);
                    return;
                }

                // Abort cleanly if shutdown/cancel raced right as download finished
                if cancel_w.is_cancelled() {
                    let _ = fs::remove_file(&dl_path);
                    busy_w.store(false, Ordering::Release);
                    return;
                }

                applying_w.store(true, Ordering::Release);
                let _applying_guard = ApplyingGuard(Arc::clone(&applying_w));

                if let Ok(mut g) = state_w.lock() {
                    *g = UpdateStatus::Applying { info: info.clone() };
                }
                post_update_event(hwnd_raw);

                let apply_res: Result<(), String> = match &info.kind {
                    UpdateKind::PortableExeOnly => {
                        apply_portable_exe_staged(&exe_dir, &dl_path, &info.expected_sha256)
                            .and_then(|_| relaunch_updated_exe(&exe_dir.join("simpleplayer.exe")))
                    }
                    UpdateKind::PortableFullZip { .. } => {
                        let r = apply_portable_zip_staged(
                            &exe_dir,
                            &dl_path,
                            &info.expected_sha256,
                            info.manifest.as_ref(),
                        );
                        let _ = fs::remove_file(&dl_path);
                        r.and_then(|_| relaunch_updated_exe(&exe_dir.join("simpleplayer.exe")))
                    }
                    UpdateKind::Installer => {
                        launch_verified_installer(&dl_path, &info.expected_sha256)
                    }
                };

                match apply_res {
                    Ok(()) => {
                        if let Ok(mut g) = state_w.lock() {
                            *g = UpdateStatus::ReadyToRestart { version: info.version.clone() };
                        }
                        post_update_event(hwnd_raw);
                    }
                    Err(detail) => {
                        let _ = fs::remove_file(&dl_path);
                        if let Ok(mut g) = state_w.lock() {
                            *g = UpdateStatus::Error {
                                code: UpdateErrorKind::ApplyFailed,
                                detail,
                                manual: true,
                            };
                        }
                        post_update_event(hwnd_raw);
                    }
                }
                busy_w.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            self.busy.store(false, Ordering::Release);
        }
    }
}

fn post_update_event(hwnd_raw: isize) {
    if hwnd_raw != 0 {
        unsafe {
            let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_APP_UPDATE_EVENT, WPARAM(0), LPARAM(0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::DeflateEncoder;
    use flate2::Compression;
    use std::net::TcpListener;

    fn build_test_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, data, deflate) in entries {
            let local_off = out.len() as u32;
            let crc = crc32_update(0, data);
            let (method, comp): (u16, Vec<u8>) = if deflate {
                let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
                enc.write_all(data).unwrap();
                (8, enc.finish().unwrap())
            } else {
                (0, data.to_vec())
            };
            let name_b = name.as_bytes();
            // Local file header
            out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_b);
            out.extend_from_slice(&comp);

            // Central directory header
            cd.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_off.to_le_bytes());
            cd.extend_from_slice(name_b);
        }
        let cd_off = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);
        // EOCD
        out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn semver_parsing_and_comparison() {
        assert!(is_newer_version("v0.2.1", "0.2.0"));
        assert!(is_newer_version("0.3.0", "0.2.9"));
        assert!(is_newer_version("1.0.0", "0.99.99"));
        assert!(is_newer_version("0.2.1", "0.2.1-rc.1"));
        assert!(!is_newer_version("0.2.1", "0.2.1"));
        assert!(!is_newer_version("0.2.0", "0.2.1"));
        assert!(!is_newer_version("0.2.1-rc.1", "0.2.1"));
        assert!(SemVer::parse("bad-tag").is_none());
    }

    #[test]
    fn url_allowlist_and_redirect_validation() {
        assert!(parse_url_strict(RELEASES_LATEST_URL, false).is_ok());
        assert!(parse_url_strict("https://release-assets.githubusercontent.com/a/b", false).is_ok());
        assert!(parse_url_strict("https://objects.githubusercontent.com/x", false).is_ok());
        assert!(parse_url_strict("http://api.github.com/repos/a/b", false).is_err());
        assert!(parse_url_strict("https://evil.example.com/simpleplayer.exe", false).is_err());
        assert!(parse_url_strict("https://github.com@evil.com/x", false).is_err());
        assert!(parse_url_strict("https://github.com:8443/x", false).is_err());
        assert!(is_valid_github_release_page("https://github.com/menzukuri4762/SimplePlayer/releases/tag/v0.2.1"));
        assert!(!is_valid_github_release_page("https://github.com/menzukuri4762/SimplePlayer/releases/../../other/repo"));
        assert!(!is_valid_github_release_page("https://github.com/menzukuri4762/SimplePlayer/releases/tag/v0.2.1?x=1"));
        assert!(!is_valid_github_release_page("https://evil.com/releases/tag/v0.2.1"));
    }

    #[test]
    fn bcrypt_sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_bytes(b"").unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_bytes(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(sha256_eq(
            "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        ));
    }

    #[test]
    fn smart_portable_update_switches_only_when_dll_or_license_changes() {
        let dir = std::env::temp_dir().join(format!("sp_upd_plan_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("licenses")).unwrap();
        fs::write(dir.join("libmpv-2.dll"), b"dll-v1").unwrap();
        fs::write(dir.join("LICENSE"), b"gpl3-v1").unwrap();
        fs::write(dir.join("THIRD_PARTY_LICENSES.txt"), b"tp-v1").unwrap();
        fs::write(dir.join("licenses/GPL-3.0.txt"), b"gpl3-copy").unwrap();

        let mut companions = BTreeMap::new();
        companions.insert("libmpv-2.dll".into(), sha256_bytes(b"dll-v1").unwrap());
        companions.insert("LICENSE".into(), sha256_bytes(b"gpl3-v1").unwrap());
        companions.insert("THIRD_PARTY_LICENSES.txt".into(), sha256_bytes(b"tp-v1").unwrap());
        companions.insert("licenses/GPL-3.0.txt".into(), sha256_bytes(b"gpl3-copy").unwrap());

        let mut manifest = UpdateManifest {
            schema: 1,
            version: "0.2.2".into(),
            tag: "v0.2.2".into(),
            assets: BTreeMap::new(),
            companion_files: companions.clone(),
        };

        // 1. All companions match -> EXE only
        assert_eq!(
            decide_portable_update_mode(&dir, Some(&manifest)),
            UpdateKind::PortableExeOnly
        );

        // 2. DLL hash changes -> FullZip listing libmpv-2.dll
        manifest.companion_files.insert("libmpv-2.dll".into(), sha256_bytes(b"dll-v2").unwrap());
        assert_eq!(
            decide_portable_update_mode(&dir, Some(&manifest)),
            UpdateKind::PortableFullZip { changed_files: vec!["libmpv-2.dll".into()] }
        );

        // 3. Restore DLL, change LICENSE -> FullZip listing LICENSE
        manifest.companion_files.insert("libmpv-2.dll".into(), sha256_bytes(b"dll-v1").unwrap());
        manifest.companion_files.insert("LICENSE".into(), sha256_bytes(b"gpl3-v2").unwrap());
        assert_eq!(
            decide_portable_update_mode(&dir, Some(&manifest)),
            UpdateKind::PortableFullZip { changed_files: vec!["LICENSE".into()] }
        );

        // 4. Missing local core companion triggers FullZip even if manifest companion_files is empty
        fs::remove_file(dir.join("LICENSE")).unwrap();
        let empty_m = UpdateManifest {
            schema: 1,
            version: "0.2.2".into(),
            tag: "v0.2.2".into(),
            assets: BTreeMap::new(),
            companion_files: BTreeMap::new(),
        };
        assert_eq!(
            decide_portable_update_mode(&dir, Some(&empty_m)),
            UpdateKind::PortableFullZip { changed_files: vec!["LICENSE".into()] }
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn safe_zip_blocks_traversal_duplicates_preserves_config_and_applies() {
        let dir = std::env::temp_dir().join(format!("sp_upd_zip_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // 1. Zip-Slip attack MUST be rejected
        let evil_zip = build_test_zip(&[
            ("simpleplayer.exe", b"MZ-new", false),
            ("../evil.dll", b"pwn", false),
        ]);
        let evil_path = dir.join("evil.zip");
        fs::write(&evil_path, &evil_zip).unwrap();
        assert!(extract_safe_portable_zip(&evil_path, &dir.join("stage_evil")).is_err());

        // 2. Duplicate entries (case-insensitive) MUST be rejected
        let dup_zip = build_test_zip(&[
            ("simpleplayer.exe", b"MZ-1", false),
            ("SimplePlayer.exe", b"MZ-2", false),
        ]);
        let dup_path = dir.join("dup.zip");
        fs::write(&dup_path, &dup_zip).unwrap();
        assert!(extract_safe_portable_zip(&dup_path, &dir.join("stage_dup")).is_err());

        // 3. Valid portable ZIP updates exe + dll + license while preserving user's config.json
        let app_dir = dir.join("app");
        fs::create_dir_all(app_dir.join("licenses")).unwrap();
        fs::write(app_dir.join("simpleplayer.exe"), b"MZ-old-exe").unwrap();
        fs::write(app_dir.join("libmpv-2.dll"), b"dll-old").unwrap();
        fs::write(app_dir.join("config.json"), b"{\"volume\":42}").unwrap();

        let good_zip = build_test_zip(&[
            ("simpleplayer.exe", b"MZ-new-exe-v2", true),
            ("libmpv-2.dll", b"dll-new-v2", true),
            ("LICENSE", b"GPLv3-new", false),
            ("licenses\\GPL-3.0.txt", b"GPLv3-copy", true),
            ("config.json", b"{\"volume\":999}", false), // MUST be ignored!
        ]);
        let good_zip_path = dir.join("good.zip");
        fs::write(&good_zip_path, &good_zip).unwrap();
        let good_zip_sha = sha256_bytes(&good_zip).unwrap();

        apply_portable_zip_staged(&app_dir, &good_zip_path, &good_zip_sha, None).expect("zip apply");
        assert_eq!(fs::read(app_dir.join("simpleplayer.exe")).unwrap(), b"MZ-new-exe-v2");
        assert_eq!(fs::read(app_dir.join("libmpv-2.dll")).unwrap(), b"dll-new-v2");
        assert_eq!(fs::read(app_dir.join("LICENSE")).unwrap(), b"GPLv3-new");
        assert_eq!(fs::read(app_dir.join("licenses/GPL-3.0.txt")).unwrap(), b"GPLv3-copy");
        assert_eq!(fs::read(app_dir.join("config.json")).unwrap(), b"{\"volume\":42}");

        cleanup_old_update_files(&app_dir);
        let remaining_olds: Vec<_> = fs::read_dir(&app_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".sp_old"))
            .collect();
        assert!(remaining_olds.is_empty(), "all .sp_old* backups should be cleaned up");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn winhttp_mock_server_e2e_check_and_download() {
        let dir = std::env::temp_dir().join(format!("sp_upd_http_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("licenses")).unwrap();
        fs::write(dir.join("libmpv-2.dll"), b"dll-same").unwrap();
        fs::write(dir.join("LICENSE"), b"lic-same").unwrap();
        fs::write(dir.join("THIRD_PARTY_LICENSES.txt"), b"tp-same").unwrap();

        let new_exe_bytes = b"MZ\x90\x00SimplePlayer-v9.9.9-test-binary";
        let exe_sha = sha256_bytes(new_exe_bytes).unwrap();
        let mut manifest_obj = UpdateManifest {
            schema: 1,
            version: "9.9.9".into(),
            tag: "v9.9.9".into(),
            assets: BTreeMap::new(),
            companion_files: BTreeMap::new(),
        };
        manifest_obj.assets.insert("simpleplayer.exe".into(), exe_sha.clone());
        manifest_obj.companion_files.insert("libmpv-2.dll".into(), sha256_bytes(b"dll-same").unwrap());
        manifest_obj.companion_files.insert("LICENSE".into(), sha256_bytes(b"lic-same").unwrap());
        manifest_obj.companion_files.insert("THIRD_PARTY_LICENSES.txt".into(), sha256_bytes(b"tp-same").unwrap());
        let manifest_bytes = serde_json::to_vec(&manifest_obj).unwrap();
        let manifest_sha = sha256_bytes(&manifest_bytes).unwrap();

        let sums_body = format!(
            "{}  simpleplayer.exe\n{}  update-manifest.json\n",
            exe_sha, manifest_sha
        );

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().unwrap().port();
        let base = format!("http://127.0.0.1:{}", port);

        let release_json = serde_json::json!({
            "tag_name": "v9.9.9",
            "html_url": "https://github.com/menzukuri4762/SimplePlayer/releases/tag/v9.9.9",
            "draft": false,
            "prerelease": false,
            "assets": [
                { "name": "SHA256SUMS.txt", "browser_download_url": format!("{}/sums", base), "size": sums_body.len() },
                { "name": "update-manifest.json", "browser_download_url": format!("{}/manifest", base), "size": manifest_bytes.len() },
                { "name": "simpleplayer.exe", "browser_download_url": format!("{}/redir-exe", base), "size": new_exe_bytes.len() }
            ]
        }).to_string();

        let server = std::thread::spawn(move || {
            for _ in 0..5 {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let mut req_buf = [0u8; 2048];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let req_str = String::from_utf8_lossy(&req_buf[..n]);
                let path = req_str
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                match path {
                    "/latest" => {
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            release_json.len(),
                            release_json
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    }
                    "/sums" => {
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            sums_body.len(),
                            sums_body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    }
                    "/manifest" => {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            manifest_bytes.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&manifest_bytes);
                    }
                    "/redir-exe" => {
                        let resp = "HTTP/1.1 302 Found\r\nLocation: /exe-payload\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(resp.as_bytes());
                    }
                    "/exe-payload" => {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            new_exe_bytes.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(new_exe_bytes);
                    }
                    _ => {
                        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                }
            }
        });

        let cancel = ActiveHttpCancel::default();
        let info = check_for_updates_from_url(
            &format!("{}/latest", base),
            "0.2.0",
            true,
            &dir,
            true,
            &cancel,
        )
        .expect("check succeeded")
        .expect("newer version found");
        assert_eq!(info.version, "9.9.9");
        assert_eq!(info.kind, UpdateKind::PortableExeOnly);

        let dl_exe = dir.join("downloaded.exe");
        let mut saw_progress = false;
        download_verified_file(&info.download_url, &dl_exe, &info.expected_sha256, true, &cancel, |r, t| {
            if r > 0 && t > 0 {
                saw_progress = true;
            }
        })
        .expect("download & verify ok");
        assert!(saw_progress);
        assert_eq!(fs::read(&dl_exe).unwrap(), new_exe_bytes);

        let _ = server.join();
        let _ = fs::remove_dir_all(&dir);
    }
}
