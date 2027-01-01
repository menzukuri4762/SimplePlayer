use crate::config::WindowCornerStyle;
use std::ffi::c_void;
use windows::core::s;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMNCRP_DISABLED,
    DWMNCRP_USEWINDOWSTYLE, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_NCRENDERING_POLICY,
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMSBT_NONE, DWMWCP_DONOTROUND, DWMWCP_ROUND,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows::Win32::UI::Controls::MARGINS;

#[repr(C)]
struct AccentPolicy {
    accent_state: u32,
    accent_flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: u32,
    pv_data: *mut c_void,
    cb_data: usize,
}

const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_DISABLED: u32 = 0;

type SetWindowCompositionAttributeFn =
    unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> i32;

fn get_swca() -> Option<SetWindowCompositionAttributeFn> {
    unsafe {
        let user32 = GetModuleHandleA(s!("user32.dll")).ok()?;
        let proc = GetProcAddress(user32, s!("SetWindowCompositionAttribute"))?;
        Some(std::mem::transmute(proc))
    }
}

fn clear_swca(hwnd: HWND) {
    if let Some(swca) = get_swca() {
        unsafe {
            let mut policy = AccentPolicy {
                accent_state: ACCENT_DISABLED,
                accent_flags: 0,
                gradient_color: 0,
                animation_id: 0,
            };
            let mut data = WindowCompositionAttribData {
                attrib: WCA_ACCENT_POLICY,
                pv_data: &mut policy as *mut _ as *mut c_void,
                cb_data: std::mem::size_of::<AccentPolicy>(),
            };
            swca(hwnd, &mut data);
        }
    }
}

/// Configures Windows 11 DWM chrome for pure per-pixel-alpha DirectComposition / Layered windows
/// and for the borderless video host window.
/// - Always disables legacy SWCA and `DWMSBT_TRANSIENTWINDOW` so windows NEVER turn into opaque
///   gray/white slabs (whether Windows Transparency Effects is ON or OFF, and whether a floating
///   `WS_EX_NOACTIVATE` overlay is inactive or active).
/// - Suppresses the 1px opaque DWM frame border (`DWMWA_COLOR_NONE`).
/// - Applies `DWMWCP_ROUND` ONLY when `round_corners` is true (windowed non-maximized video host),
///   leaving DirectComposition & Layered glass surfaces on `DWMWCP_DONOTROUND` so their own
///   premultiplied-alpha anti-aliased rounded geometry renders without 8px DWM corner artifacts.
pub fn apply_acrylic_glass(hwnd: HWND, round_corners: bool) {
    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const c_void,
            std::mem::size_of_val(&dark) as u32,
        );

        clear_swca(hwnd);

        let border_none: u32 = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border_none as *const _ as *const c_void,
            std::mem::size_of_val(&border_none) as u32,
        );

        let corner = if round_corners {
            DWMWCP_ROUND
        } else {
            DWMWCP_DONOTROUND
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const c_void,
            std::mem::size_of_val(&corner) as u32,
        );

        let margins = MARGINS {
            cxLeftWidth: 0,
            cxRightWidth: 0,
            cyTopHeight: 0,
            cyBottomHeight: 0,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

        let backdrop = DWMSBT_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop as *const _ as *const c_void,
            std::mem::size_of_val(&backdrop) as u32,
        );
    }
}

/// Applies Windows 11 DWM chrome for the main player window supporting Standard (8px),
/// MatchUi (20px custom DirectComposition anti-aliased rounding), and Square (0px) corners.
pub fn apply_main_window_chrome(
    hwnd: HWND,
    style: WindowCornerStyle,
    fullscreen: bool,
    maximized: bool,
) {
    let windowed = !fullscreen && !maximized;
    let use_dwm_round = windowed && style == WindowCornerStyle::Standard;
    apply_acrylic_glass(hwnd, use_dwm_round);
    unsafe {
        // When MatchUi (20px custom DComp clip) is active in windowed mode, disable rectangular
        // DWM non-client frame/shadow rendering so no square shadow leaks outside the 20px corners.
        let policy = if windowed && style == WindowCornerStyle::MatchUi {
            DWMNCRP_DISABLED.0 as u32
        } else {
            DWMNCRP_USEWINDOWSTYLE.0 as u32
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY,
            &policy as *const _ as *const c_void,
            std::mem::size_of_val(&policy) as u32,
        );
    }
}
