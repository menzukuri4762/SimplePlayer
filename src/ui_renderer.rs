use crate::anim::UiAnimState;
use crate::audio_meter::{VIS_BAR_COUNT, VIS_WAVE_SAMPLES};
use crate::config::*;
use crate::eq::{
    format_freq_hz, freq_to_norm, q_to_norm, EqFilterType, EqProfile, EQ_GEQ_FREQS, EQ_MAX_BANDS,
};
use crate::glass_shader::{GlassPassParams, GlassShaderEngine};
use crate::i18n::{action_group_label, is_en, tr};
use crate::metadata::{AudioMeta, DecodedImage};
use crate::player::PlaybackState;
use crate::playlist::{Playlist, AUDIO_EXTENSIONS, IMAGE_EXTENSIONS, VIDEO_EXTENSIONS};
use crate::ui_state::*;
use crate::updater::{
    format_update_error, format_update_summary, UpdateStatus, CURRENT_VERSION,
};
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use windows::core::{Interface, PCWSTR};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{FALSE, HMODULE, HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
    D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory,
    ID2D1Factory1, ID2D1LinearGradientBrush, ID2D1RenderTarget, ID2D1SolidColorBrush,
    ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES, D2D1_BITMAP_PROPERTIES1,
    D2D1_CAP_STYLE_ROUND, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_2_2,
    D2D1_LAYER_OPTIONS_NONE, D2D1_LAYER_PARAMETERS, D2D1_LINE_JOIN_ROUND,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_QUADRATIC_BEZIER_SEGMENT, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11RenderTargetView, ID3D11Texture2D, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionRectangleClip, IDCompositionTarget,
    IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTypography,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn to_wide_slice(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

pub fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

fn pt(x: f32, y: f32) -> D2D_POINT_2F {
    D2D_POINT_2F { x, y }
}

fn r2d(r: RectF) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.x,
        top: r.y,
        right: r.right(),
        bottom: r.bottom(),
    }
}

fn rr(r: RectF, rad: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: r2d(r),
        radiusX: rad,
        radiusY: rad,
    }
}

pub struct CachedBitmap {
    image_id: u64,
    bitmap: ID2D1Bitmap,
    prev: Option<(u64, ID2D1Bitmap)>,
}

/// Descriptor for a floating Liquid Glass card/pill drawn inside opaque `canvas_hwnd` (Layer 1 over Layer 0).
#[derive(Clone)]
pub struct InWindowGlassCard {
    pub rect_dip: (f32, f32, f32, f32),
    pub params: GlassPassParams,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SurfaceMode {
    /// GPU DirectComposition + DXGI_ALPHA_MODE_PREMULTIPLIED swapchain (`WS_EX_NOREDIRECTIONBITMAP`).
    /// Used exclusively for floating popups (`top_title`, `top_chrome`, `bottom`, `thumb`, `toast`, `menu`, `submenu`, `settings`).
    DirectComp,
    /// Opaque `CreateSwapChainForHwnd` (`DXGI_SWAP_EFFECT_FLIP_DISCARD`, `DXGI_ALPHA_MODE_IGNORE`).
    /// Used for child `canvas_hwnd` (Empty & Audio Layer 0 + in-window Liquid Glass cards).
    OpaqueHwnd,
}

struct CompState {
    // Declared strictly child -> parent so even implicit Drop releases COM refs safely.
    brush: ID2D1SolidColorBrush,
    target_bmp: Option<ID2D1Bitmap1>,
    rtv: Option<ID3D11RenderTargetView>,
    d2d_ctx: ID2D1DeviceContext,
    swapchain: IDXGISwapChain1,
    dc_visual: IDCompositionVisual,
    dc_target: IDCompositionTarget,
    dcomp: IDCompositionDevice,
}

struct OpaqueSwapState {
    // Strictly child -> parent drop order
    brush: ID2D1SolidColorBrush,
    target_bmp: Option<ID2D1Bitmap1>,
    rtv: Option<ID3D11RenderTargetView>,
    d2d_ctx: ID2D1DeviceContext,
    swapchain: IDXGISwapChain1,
    dc_clip: Option<IDCompositionRectangleClip>,
    clip_key: (u32, u32, u32),
    dc_visual: IDCompositionVisual,
    dc_target: IDCompositionTarget,
    dcomp: IDCompositionDevice,
}

#[cfg(test)]
struct TestGpuTarget {
    // Strictly child -> parent drop order
    brush: ID2D1SolidColorBrush,
    target_bmp: Option<ID2D1Bitmap1>,
    d2d_ctx: ID2D1DeviceContext,
    rtv: ID3D11RenderTargetView,
    staging: ID3D11Texture2D,
    tex: ID3D11Texture2D,
    #[allow(dead_code)]
    w: u32,
    #[allow(dead_code)]
    h: u32,
}

#[cfg(test)]
impl TestGpuTarget {
    fn create(
        d3d: &ID3D11Device,
        d2d_device: &ID2D1Device,
        w: u32,
        h: u32,
    ) -> Option<Self> {
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
            D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
        };
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w.max(1),
                Height: h.max(1),
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                ..Default::default()
            };
            let mut tex = None;
            d3d.CreateTexture2D(&desc, None, Some(&mut tex)).ok()?;
            let tex = tex?;

            let st_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..desc
            };
            let mut staging = None;
            d3d.CreateTexture2D(&st_desc, None, Some(&mut staging)).ok()?;
            let staging = staging?;

            let mut rtv = None;
            d3d.CreateRenderTargetView(&tex, None, Some(&mut rtv)).ok()?;
            let rtv = rtv?;

            let d2d_ctx = d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .ok()?;
            d2d_ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            let surf: IDXGISurface = tex.cast().ok()?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let target_bmp = d2d_ctx.CreateBitmapFromDxgiSurface(&surf, Some(&props)).ok()?;
            d2d_ctx.SetTarget(&target_bmp);
            let brush = d2d_ctx
                .CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 1.0), None)
                .ok()?;

            Some(Self {
                brush,
                target_bmp: Some(target_bmp),
                d2d_ctx,
                rtv,
                staging,
                tex,
                w: w.max(1),
                h: h.max(1),
            })
        }
    }
}

#[cfg(test)]
impl Drop for TestGpuTarget {
    fn drop(&mut self) {
        unsafe {
            self.d2d_ctx.SetTarget(None);
        }
        self.target_bmp = None;
    }
}

/// Direct2D surface bound to a single HWND (either DirectComposition popup or opaque child canvas).
pub struct HwndSurface {
    hwnd: HWND,
    mode: SurfaceMode,
    comp: Option<CompState>,
    opaque: Option<OpaqueSwapState>,
    bmp_cache: Option<CachedBitmap>,
    px_w: u32,
    px_h: u32,
}

impl HwndSurface {
    pub fn new_composition(hwnd: HWND) -> Self {
        Self {
            hwnd,
            mode: SurfaceMode::DirectComp,
            comp: None,
            opaque: None,
            bmp_cache: None,
            px_w: 0,
            px_h: 0,
        }
    }

    pub fn new_opaque_hwnd(hwnd: HWND) -> Self {
        Self {
            hwnd,
            mode: SurfaceMode::OpaqueHwnd,
            comp: None,
            opaque: None,
            bmp_cache: None,
            px_w: 0,
            px_h: 0,
        }
    }

    pub fn invalidate(&mut self) {
        self.bmp_cache = None;
        if let Some(mut c) = self.comp.take() {
            // Release D2D resources -> detach DirectComposition visual/target + Commit -> release DXGI/DComp.
            // Detaching and committing prevents DCOMPOSITION_ERROR_WINDOW_ALREADY_COMPOSED on recreate.
            unsafe {
                c.d2d_ctx.SetTarget(None);
            }
            c.target_bmp = None;
            c.rtv = None;
            drop(c.brush);
            drop(c.d2d_ctx);
            unsafe {
                let _ = c.dc_visual.SetContent(None);
                let _ = c.dc_target.SetRoot(None);
                let _ = c.dcomp.Commit();
            }
            drop(c.swapchain);
            drop(c.dc_visual);
            drop(c.dc_target);
            drop(c.dcomp);
        }
        if let Some(mut o) = self.opaque.take() {
            unsafe {
                o.d2d_ctx.SetTarget(None);
            }
            o.target_bmp = None;
            o.rtv = None;
            drop(o.brush);
            drop(o.d2d_ctx);
            unsafe {
                let _ = o.dc_visual.SetContent(None);
                let _ = o.dc_target.SetRoot(None);
                let _ = o.dcomp.Commit();
            }
            drop(o.swapchain);
            drop(o.dc_visual);
            drop(o.dc_target);
            drop(o.dcomp);
        }
        self.px_w = 0;
        self.px_h = 0;
    }

    /// Renders a floating DirectComposition Liquid Glass frame (Pass 1: HLSL refraction/blur shader,
    /// Pass 2: crisp Direct2D controls with smooth opacity/scale animation).
    pub fn draw<F>(
        &mut self,
        res: &UiResources,
        dpi_scale: f32,
        glass: &GlassPassParams,
        anim: Option<&UiAnimState>,
        f: F,
    ) -> bool
    where
        F: FnMut(&DrawCtx, f32, f32, &mut Option<CachedBitmap>),
    {
        if self.mode != SurfaceMode::DirectComp {
            return false;
        }
        let mut crc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut crc);
        }
        let cli_pw = (crc.right - crc.left).max(1) as u32;
        let cli_ph = (crc.bottom - crc.top).max(1) as u32;
        let scale = dpi_scale.max(0.5);
        let w = cli_pw as f32 / scale;
        let h = cli_ph as f32 / scale;
        self.draw_direct_comp(res, cli_pw, cli_ph, scale, w, h, glass, anim, f)
    }

    fn bind_swapchain_target(
        d3d: &ID3D11Device,
        ctx: &ID2D1DeviceContext,
        swapchain: &IDXGISwapChain1,
    ) -> Option<(ID2D1Bitmap1, ID3D11RenderTargetView)> {
        Self::bind_swapchain_target_mode(d3d, ctx, swapchain, D2D1_ALPHA_MODE_PREMULTIPLIED)
    }

    fn bind_swapchain_target_mode(
        d3d: &ID3D11Device,
        ctx: &ID2D1DeviceContext,
        swapchain: &IDXGISwapChain1,
        alpha_mode: windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE,
    ) -> Option<(ID2D1Bitmap1, ID3D11RenderTargetView)> {
        unsafe {
            let tex: ID3D11Texture2D = swapchain.GetBuffer(0).ok()?;
            let mut rtv = None;
            d3d.CreateRenderTargetView(&tex, None, Some(&mut rtv)).ok()?;
            let rtv = rtv?;
            let surf: IDXGISurface = tex.cast().ok()?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: alpha_mode,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let bmp = ctx.CreateBitmapFromDxgiSurface(&surf, Some(&props)).ok()?;
            ctx.SetTarget(&bmp);
            Some((bmp, rtv))
        }
    }

    /// Renders opaque Layer 0 + in-window floating Liquid Glass cards onto `canvas_hwnd`'s
    /// `CreateSwapChainForHwnd` (`FLIP_DISCARD`, `ALPHA_MODE_IGNORE`), optionally copying the
    /// finished VRAM backbuffer into `popup_tex` BEFORE `Present` (zero `BitBlt`, zero feedback!).
    pub fn draw_opaque_canvas<F>(
        &mut self,
        res: &mut UiResources,
        dpi_scale: f32,
        window_corner_radius_dip: f32,
        glass_cards: &[InWindowGlassCard],
        capture_screen_rect: Option<RECT>,
        anim: Option<&UiAnimState>,
        mut f: F,
    ) -> bool
    where
        F: FnMut(&DrawCtx, f32, f32, &mut Option<CachedBitmap>),
    {
        if self.mode != SurfaceMode::OpaqueHwnd {
            return false;
        }
        let (Some(d3d), Some(dxgi_factory), Some(d2d_device), Some(dcomp)) = (
            res.d3d.as_ref(),
            res.dxgi_factory.as_ref(),
            res.d2d_device.as_ref(),
            res.dcomp.as_ref(),
        ) else {
            return false;
        };

        let mut crc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut crc);
        }
        let pw = (crc.right - crc.left).max(1) as u32;
        let ph = (crc.bottom - crc.top).max(1) as u32;
        let scale = dpi_scale.max(0.5);
        let w = pw as f32 / scale;
        let h = ph as f32 / scale;

        if self.opaque.is_some() && (self.px_w != pw || self.px_h != ph) {
            let mut resized_ok = false;
            if let Some(o) = self.opaque.as_mut() {
                unsafe {
                    o.d2d_ctx.SetTarget(None);
                }
                o.target_bmp = None;
                o.rtv = None;
                let r = unsafe {
                    o.swapchain.ResizeBuffers(
                        0,
                        pw,
                        ph,
                        DXGI_FORMAT_B8G8R8A8_UNORM,
                        DXGI_SWAP_CHAIN_FLAG(0),
                    )
                };
                if r.is_ok() {
                    if let Some((bmp, rtv)) = Self::bind_swapchain_target_mode(
                        d3d,
                        &o.d2d_ctx,
                        &o.swapchain,
                        D2D1_ALPHA_MODE_PREMULTIPLIED,
                    ) {
                        o.target_bmp = Some(bmp);
                        o.rtv = Some(rtv);
                        self.px_w = pw;
                        self.px_h = ph;
                        resized_ok = true;
                    }
                }
            }
            if !resized_ok {
                self.invalidate();
            }
        }

        if self.opaque.is_none() {
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: pw,
                Height: ph,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: FALSE,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };
            let created = unsafe {
                (|| -> Option<OpaqueSwapState> {
                    let swapchain = dxgi_factory
                        .CreateSwapChainForComposition(d3d, &desc, None)
                        .ok()?;
                    // Use topmost=false so child video_hwnd stays visible if legacy `wid` fallback activates.
                    let dc_target = dcomp.CreateTargetForHwnd(self.hwnd, false).ok()?;
                    let dc_visual = dcomp.CreateVisual().ok()?;
                    dc_visual.SetContent(&swapchain).ok()?;
                    dc_target.SetRoot(&dc_visual).ok()?;
                    let d2d_ctx = d2d_device
                        .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                        .ok()?;
                    d2d_ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    let (target_bmp, rtv) = Self::bind_swapchain_target_mode(
                        d3d,
                        &d2d_ctx,
                        &swapchain,
                        D2D1_ALPHA_MODE_PREMULTIPLIED,
                    )?;
                    let brush = d2d_ctx
                        .CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 1.0), None)
                        .ok()?;
                    Some(OpaqueSwapState {
                        brush,
                        target_bmp: Some(target_bmp),
                        rtv: Some(rtv),
                        d2d_ctx,
                        swapchain,
                        dc_clip: None,
                        clip_key: (0, 0, 0),
                        dc_visual,
                        dc_target,
                        dcomp: dcomp.clone(),
                    })
                })()
            };
            let Some(o) = created else { return false };
            self.opaque = Some(o);
            self.px_w = pw;
            self.px_h = ph;
        }

        // Update optional GPU-antialiased DirectComposition rounded-corner clip for MatchUi window corners
        let rad_dip = if window_corner_radius_dip > 0.5 {
            window_corner_radius_dip.min((w.min(h) * 0.45).max(0.0))
        } else {
            0.0
        };
        let want_clip_key = if rad_dip > 0.5 {
            (pw, ph, (rad_dip * scale * 10.0).round() as u32)
        } else {
            (0, 0, 0)
        };
        if let Some(o_mut) = self.opaque.as_mut() {
            if o_mut.clip_key != want_clip_key {
                unsafe {
                    if want_clip_key.2 > 0 {
                        let r_px = (rad_dip * scale).min((pw.min(ph) as f32) * 0.45);
                        let clip_opt = if let Some(c) = o_mut.dc_clip.as_ref() {
                            Some(c.clone())
                        } else {
                            let created = dcomp.CreateRectangleClip().ok();
                            o_mut.dc_clip = created.clone();
                            created
                        };
                        if let Some(clip) = clip_opt {
                            let _ = clip.SetLeft2(0.0);
                            let _ = clip.SetTop2(0.0);
                            let _ = clip.SetRight2(pw as f32);
                            let _ = clip.SetBottom2(ph as f32);
                            let _ = clip.SetTopLeftRadiusX2(r_px);
                            let _ = clip.SetTopLeftRadiusY2(r_px);
                            let _ = clip.SetTopRightRadiusX2(r_px);
                            let _ = clip.SetTopRightRadiusY2(r_px);
                            let _ = clip.SetBottomLeftRadiusX2(r_px);
                            let _ = clip.SetBottomLeftRadiusY2(r_px);
                            let _ = clip.SetBottomRightRadiusX2(r_px);
                            let _ = clip.SetBottomRightRadiusY2(r_px);
                            let _ = o_mut.dc_visual.SetClip(&clip);
                        }
                    } else {
                        let _ = o_mut.dc_visual.SetClip(None);
                    }
                }
                o_mut.clip_key = want_clip_key;
            }
        }

        let Some(o) = self.opaque.as_ref() else { return false };
        let Ok(rt_base): Result<ID2D1RenderTarget, _> = o.d2d_ctx.cast() else {
            return false;
        };

        // Pass A: Blit opaque Layer 0 canvas (`alpha = 1.0`)
        let theme = glass_cards
            .first()
            .map(|c| c.params.theme)
            .unwrap_or(UiTheme::LiquidGlass);
        let light_t = glass_cards
            .first()
            .map(|c| if c.params.theme == UiTheme::LiquidGlass { c.params.light_backdrop.clamp(0.0, 1.0) } else { 0.0 })
            .unwrap_or(0.0);

        // Pass B: Render in-window floating Liquid Glass cards sampling immutable `canvas_tex`
        // (Skip HLSL glass refraction passes entirely when `UiTheme::Solid` is selected!)
        let mut blitted = false;
        let mut shader_drawn = false;
        if let (Some(shader), Some(d3d_ctx), Some(rtv)) =
            (res.glass_shader.as_ref(), res.d3d_ctx.as_ref(), o.rtv.as_ref())
        {
            if shader.blit_canvas_layer0_to_rtv(d3d_ctx, rtv, pw, ph) {
                blitted = true;
                if theme != UiTheme::Solid {
                    shader_drawn = true;
                    for card in glass_cards {
                        if !shader.render_in_window_glass_to_rtv(
                            d3d_ctx,
                            rtv,
                            pw,
                            ph,
                            scale,
                            card.rect_dip,
                            &card.params,
                        ) {
                            shader_drawn = false;
                        }
                    }
                }
            }
        }

        // Pass C: Direct2D crisp controls, typography, album art, seek bar & visualizer
        unsafe {
            rt_base.BeginDraw();
            if !blitted || (!shader_drawn && theme != UiTheme::Solid) {
                rt_base.SetTransform(&Matrix3x2::identity());
                let base_c = if theme == UiTheme::Solid {
                    rgba(0.055, 0.063, 0.086, 1.0)
                } else if theme == UiTheme::LiquidGlass {
                    rgba(0.035, 0.047, 0.078, 1.0)
                } else {
                    rgba(0.043, 0.051, 0.071, 1.0)
                };
                rt_base.Clear(Some(&base_c));
            }
            rt_base.SetTransform(&Matrix3x2 {
                M11: scale,
                M12: 0.0,
                M21: 0.0,
                M22: scale,
                M31: 0.0,
                M32: 0.0,
            });
        }

        let ctx = DrawCtx {
            res,
            rt: &rt_base,
            brush: &o.brush,
            theme,
            light_t,
            shader_glass_rendered: shader_drawn,
            layer0_blitted: blitted,
            anim,
        };
        f(&ctx, w, h, &mut self.bmp_cache);

        if rad_dip > 0.5 {
            unsafe {
                let rim_rect = RectF::new(0.5, 0.5, (w - 1.0).max(1.0), (h - 1.0).max(1.0));
                let rim_rad = (rad_dip - 0.5).max(1.0);
                let rim_col = if theme == UiTheme::LiquidGlass {
                    rgba(1.0, 1.0, 1.0, 0.22)
                } else {
                    rgba(1.0, 1.0, 1.0, 0.14)
                };
                o.brush.SetColor(&rim_col);
                rt_base.DrawRoundedRectangle(&rr(rim_rect, rim_rad), &o.brush, 1.0, None);
            }
        }

        let end_res = unsafe { rt_base.EndDraw(None, None) };
        if end_res.is_err() {
            self.invalidate();
            return false;
        }

        // Pass D (BEFORE Present): VRAM CopyResource finished opaque backbuffer -> popup_tex
        if let Some(rc) = capture_screen_rect {
            if let Ok(tex) = unsafe { o.swapchain.GetBuffer::<ID3D11Texture2D>(0) } {
                if let (Some(sh), Some(d3d_ctx)) =
                    (res.glass_shader.as_mut(), res.d3d_ctx.as_ref())
                {
                    let _ = sh.capture_texture_as_popup_backdrop(d3d, d3d_ctx, &tex, pw, ph, rc);
                }
            }
        }

        // Pass E: Atomic DirectComposition commit (zero MPO/VRR plane-switching flicker)
        let pres_res = unsafe {
            o.swapchain
                .Present(0, DXGI_PRESENT(0))
                .ok()
                .and_then(|()| o.dcomp.Commit())
        };
        if pres_res.is_err() {
            self.invalidate();
            return false;
        }
        true
    }

    fn draw_direct_comp<F>(
        &mut self,
        res: &UiResources,
        pw: u32,
        ph: u32,
        scale: f32,
        w: f32,
        h: f32,
        glass: &GlassPassParams,
        anim: Option<&UiAnimState>,
        mut f: F,
    ) -> bool
    where
        F: FnMut(&DrawCtx, f32, f32, &mut Option<CachedBitmap>),
    {
        let (Some(d3d), Some(dxgi_factory), Some(d2d_device), Some(dcomp)) = (
            res.d3d.as_ref(),
            res.dxgi_factory.as_ref(),
            res.d2d_device.as_ref(),
            res.dcomp.as_ref(),
        ) else {
            return false;
        };

        if self.comp.is_some() && (self.px_w != pw || self.px_h != ph) {
            let mut resized_ok = false;
            if let Some(c) = self.comp.as_mut() {
                unsafe {
                    c.d2d_ctx.SetTarget(None);
                }
                c.target_bmp = None;
                c.rtv = None;
                let r = unsafe {
                    c.swapchain.ResizeBuffers(
                        0,
                        pw,
                        ph,
                        DXGI_FORMAT_B8G8R8A8_UNORM,
                        DXGI_SWAP_CHAIN_FLAG(0),
                    )
                };
                if r.is_ok() {
                    if let Some((bmp, rtv)) = Self::bind_swapchain_target(d3d, &c.d2d_ctx, &c.swapchain) {
                        c.target_bmp = Some(bmp);
                        c.rtv = Some(rtv);
                        self.px_w = pw;
                        self.px_h = ph;
                        resized_ok = true;
                    }
                }
            }
            if !resized_ok {
                self.invalidate();
            }
        }

        if self.comp.is_none() {
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: pw,
                Height: ph,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: FALSE,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };
            let created = unsafe {
                (|| -> Option<CompState> {
                    let swapchain = dxgi_factory.CreateSwapChainForComposition(d3d, &desc, None).ok()?;
                    let dc_target = dcomp.CreateTargetForHwnd(self.hwnd, true).ok()?;
                    let dc_visual = dcomp.CreateVisual().ok()?;
                    dc_visual.SetContent(&swapchain).ok()?;
                    dc_target.SetRoot(&dc_visual).ok()?;
                    let d2d_ctx = d2d_device
                        .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                        .ok()?;
                    d2d_ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    let (target_bmp, rtv) = Self::bind_swapchain_target(d3d, &d2d_ctx, &swapchain)?;
                    let brush = d2d_ctx
                        .CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 1.0), None)
                        .ok()?;
                    Some(CompState {
                        brush,
                        target_bmp: Some(target_bmp),
                        rtv: Some(rtv),
                        d2d_ctx,
                        swapchain,
                        dc_visual,
                        dc_target,
                        dcomp: dcomp.clone(),
                    })
                })()
            };
            let Some(c) = created else { return false };
            self.comp = Some(c);
            self.px_w = pw;
            self.px_h = ph;
        }

        let Some(c) = self.comp.as_ref() else { return false };
        let Ok(rt_base): Result<ID2D1RenderTarget, _> = c.d2d_ctx.cast() else {
            return false;
        };

        // Pass 1: Physical Optical Liquid Glass HLSL Shader (skipped completely in Solid mode)
        let mut shader_drawn = false;
        if glass.theme != UiTheme::Solid {
            if let (Some(shader), Some(d3d_ctx), Some(rtv)) =
                (res.glass_shader.as_ref(), res.d3d_ctx.as_ref(), c.rtv.as_ref())
            {
                shader_drawn = shader.render_glass_to_rtv(
                    d3d_ctx, rtv, pw, ph, w, h, 0.0, 0.0, scale, glass,
                );
            }
        }

        let cs = glass.content_scale.clamp(0.85, 1.08);
        let eff_scale = scale * cs;
        let tx = (pw as f32) * (1.0 - cs) * 0.5;
        let ty = (ph as f32) * (1.0 - cs) * 0.5;
        let use_opacity_layer = glass.opacity < 0.995;

        // Pass 2: Direct2D crisp typography, vector icons & spring-animated controls on top
        unsafe {
            rt_base.BeginDraw();
            if !shader_drawn {
                rt_base.SetTransform(&Matrix3x2::identity());
                rt_base.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));
            }
            rt_base.SetTransform(&Matrix3x2 {
                M11: eff_scale,
                M12: 0.0,
                M21: 0.0,
                M22: eff_scale,
                M31: tx,
                M32: ty,
            });
            if use_opacity_layer {
                let lp = D2D1_LAYER_PARAMETERS {
                    contentBounds: D2D_RECT_F { left: 0.0, top: 0.0, right: w, bottom: h },
                    geometricMask: ManuallyDrop::new(None),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: Matrix3x2::identity(),
                    opacity: glass.opacity.clamp(0.0, 1.0),
                    opacityBrush: ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS_NONE,
                };
                rt_base.PushLayer(&lp, None);
            }
        }

        let ctx = DrawCtx {
            res,
            rt: &rt_base,
            brush: &c.brush,
            theme: glass.theme,
            light_t: if glass.theme == UiTheme::LiquidGlass { glass.light_backdrop.clamp(0.0, 1.0) } else { 0.0 },
            shader_glass_rendered: shader_drawn,
            layer0_blitted: false,
            anim,
        };
        f(&ctx, w, h, &mut self.bmp_cache);

        let end_res = unsafe {
            if use_opacity_layer {
                rt_base.PopLayer();
            }
            rt_base.EndDraw(None, None)
        };
        let pres_res = if end_res.is_ok() {
            unsafe {
                c.swapchain
                    .Present(0, DXGI_PRESENT(0))
                    .ok()
                    .and_then(|()| dcomp.Commit())
            }
        } else {
            end_res
        };
        if pres_res.is_err() {
            self.invalidate();
            return false;
        }
        true
    }
}

impl Drop for HwndSurface {
    fn drop(&mut self) {
        self.invalidate();
    }
}

/// Shared factories, GPU DirectComposition engine, HLSL Liquid Glass shader, and typography formats.
pub struct UiResources {
    // Strictly child -> parent drop order for all GPU / D2D / DWrite COM objects
    pub glass_shader: Option<GlassShaderEngine>,
    pub dcomp: Option<IDCompositionDevice>,
    pub d2d_device: Option<ID2D1Device>,
    pub dxgi_factory: Option<IDXGIFactory2>,
    pub d3d_ctx: Option<ID3D11DeviceContext>,
    pub d3d: Option<ID3D11Device>,
    pub stroke_round: ID2D1StrokeStyle,
    pub tabular_typo: Option<IDWriteTypography>,
    pub fmt_heading: IDWriteTextFormat,
    pub fmt_title: IDWriteTextFormat,
    pub fmt_title_center: IDWriteTextFormat,
    pub fmt_body: IDWriteTextFormat,
    pub fmt_body_med: IDWriteTextFormat,
    pub fmt_small: IDWriteTextFormat,
    pub fmt_small_center: IDWriteTextFormat,
    pub fmt_small_right: IDWriteTextFormat,
    pub fmt_section: IDWriteTextFormat,
    pub fmt_wrap: IDWriteTextFormat,
    pub d2d: ID2D1Factory1,
    pub dwrite: IDWriteFactory,
    pub accent_rgb: (f32, f32, f32),
    pub album_accent_rgb: Option<(f32, f32, f32)>,
}

impl UiResources {
    unsafe fn init_gpu_devices(
        d2d: &ID2D1Factory1,
    ) -> (
        Option<ID3D11Device>,
        Option<ID3D11DeviceContext>,
        Option<IDXGIFactory2>,
        Option<ID2D1Device>,
        Option<IDCompositionDevice>,
        Option<GlassShaderEngine>,
    ) {
        let mut d3d_dev: Option<ID3D11Device> = None;
        let mut d3d_ctx: Option<ID3D11DeviceContext> = None;
        // Prefer BGRA | VIDEO_SUPPORT on hardware so native libmpv D3D11VA + RTX VSR share this device.
        let _ = D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut d3d_dev),
            None,
            Some(&mut d3d_ctx),
        );
        if d3d_dev.is_none() {
            d3d_ctx = None;
            let _ = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d_dev),
                None,
                Some(&mut d3d_ctx),
            );
        }
        if d3d_dev.is_none() {
            d3d_ctx = None;
            let _ = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d_dev),
                None,
                Some(&mut d3d_ctx),
            );
        }
        let (dxgi_factory, d2d_device, dcomp, glass_shader) = if let Some(dev) = d3d_dev.as_ref() {
            // Enable thread safety for concurrent WinRT WGC FreeThreaded frame pool + D3D11 context use.
            if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }
            let dxgi_dev: Option<IDXGIDevice> = dev.cast().ok();
            let fac = dxgi_dev
                .as_ref()
                .and_then(|d| d.GetAdapter().ok())
                .and_then(|a| a.GetParent::<IDXGIFactory2>().ok());
            let d2dd = dxgi_dev.as_ref().and_then(|d| d2d.CreateDevice(d).ok());
            let dc = dxgi_dev
                .as_ref()
                .and_then(|d| DCompositionCreateDevice::<_, IDCompositionDevice>(d).ok());
            let sh = GlassShaderEngine::new(dev);
            (fac, d2dd, dc, sh)
        } else {
            (None, None, None, None)
        };
        (d3d_dev, d3d_ctx, dxgi_factory, d2d_device, dcomp, glass_shader)
    }

    /// Rebuilds shared D3D11 / DXGI / Direct2D / DirectComposition / HLSL devices after GPU TDR / device loss.
    /// Caller MUST call `HwndSurface::invalidate()` on all surfaces first.
    pub fn recreate_gpu_devices(&mut self) -> bool {
        // Drop strictly child -> parent before recreating
        self.glass_shader = None;
        self.dcomp = None;
        self.d2d_device = None;
        self.dxgi_factory = None;
        self.d3d_ctx = None;
        self.d3d = None;
        let (d3d, ctx, fac, d2dd, dc, sh) = unsafe { Self::init_gpu_devices(&self.d2d) };
        self.d3d = d3d;
        self.d3d_ctx = ctx;
        self.dxgi_factory = fac;
        self.d2d_device = d2dd;
        self.dcomp = dc;
        self.glass_shader = sh;
        self.dcomp.is_some()
    }

    pub fn capture_video_backdrop(&mut self, video_hwnd: HWND) -> bool {
        if let (Some(sh), Some(d3d), Some(ctx)) =
            (self.glass_shader.as_mut(), self.d3d.as_ref(), self.d3d_ctx.as_ref())
        {
            sh.capture_video_backdrop(video_hwnd, d3d, ctx)
        } else {
            false
        }
    }

    pub fn ensure_canvas_video_target(&mut self, w: u32, h: u32) -> Option<(ID3D11Texture2D, bool)> {
        let d3d = self.d3d.as_ref()?;
        self.glass_shader.as_mut()?.ensure_canvas_video_target(d3d, w, h)
    }

    pub fn finalize_canvas_video_frame(&mut self, need_blur: bool, update_luma: bool) -> bool {
        if let (Some(sh), Some(ctx)) = (self.glass_shader.as_mut(), self.d3d_ctx.as_ref()) {
            sh.finalize_canvas_video_frame(ctx, need_blur, update_luma)
        } else {
            false
        }
    }

    pub fn ensure_canvas_blur(&mut self, update_luma: bool) -> bool {
        if let (Some(sh), Some(ctx)) = (self.glass_shader.as_mut(), self.d3d_ctx.as_ref()) {
            sh.ensure_canvas_blur(ctx, update_luma)
        } else {
            false
        }
    }

    pub fn has_canvas_blur(&self) -> bool {
        self.glass_shader
            .as_ref()
            .map(|sh| sh.has_canvas_blur())
            .unwrap_or(false)
    }

    pub fn has_canvas_luma_in_flight(&self) -> bool {
        self.glass_shader
            .as_ref()
            .map(|sh| sh.has_canvas_luma_in_flight())
            .unwrap_or(false)
    }

    pub fn poll_canvas_luma_only(&mut self) -> bool {
        if let (Some(sh), Some(ctx)) = (self.glass_shader.as_mut(), self.d3d_ctx.as_ref()) {
            sh.poll_canvas_luma_only(ctx)
        } else {
            false
        }
    }

    pub fn invalidate_canvas(&mut self) {
        if let Some(sh) = self.glass_shader.as_mut() {
            sh.invalidate_canvas();
        }
    }

    pub fn sample_canvas_luma(
        &self,
        x_dip: f32,
        y_dip: f32,
        w_dip: f32,
        h_dip: f32,
        win_dip_w: f32,
        win_dip_h: f32,
    ) -> Option<f32> {
        self.glass_shader
            .as_ref()?
            .sample_canvas_luma(x_dip, y_dip, w_dip, h_dip, win_dip_w, win_dip_h)
    }

    pub fn upload_canvas_layer0(&mut self, bgra: &[u8], w: u32, h: u32) -> bool {
        if let (Some(sh), Some(d3d), Some(ctx)) =
            (self.glass_shader.as_mut(), self.d3d.as_ref(), self.d3d_ctx.as_ref())
        {
            sh.upload_canvas_layer0(d3d, ctx, bgra, w, h)
        } else {
            false
        }
    }

    pub fn render_empty_bg_to_canvas(
        &mut self,
        w: u32,
        h: u32,
        time_sec: f32,
        style: EmptyBgStyle,
        theme: UiTheme,
    ) -> bool {
        if let (Some(sh), Some(d3d), Some(ctx)) =
            (self.glass_shader.as_mut(), self.d3d.as_ref(), self.d3d_ctx.as_ref())
        {
            sh.render_empty_bg_to_canvas(d3d, ctx, w, h, time_sec, style, theme)
        } else {
            false
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_still_image_to_canvas(
        &mut self,
        out_w: u32,
        out_h: u32,
        img_id: u64,
        img_w: u32,
        img_h: u32,
        pbgra: &[u8],
        zoom: f64,
        pan_x: f64,
        pan_y: f64,
        rotate_deg: i32,
        flip_h: bool,
        need_blur: bool,
        update_luma: bool,
        dynamic_opt: bool,
    ) -> bool {
        if let (Some(sh), Some(d3d), Some(ctx)) =
            (self.glass_shader.as_mut(), self.d3d.as_ref(), self.d3d_ctx.as_ref())
        {
            sh.render_still_image_to_canvas(
                d3d, ctx, out_w, out_h, img_id, img_w, img_h, pbgra, zoom, pan_x, pan_y,
                rotate_deg, flip_h, need_blur, update_luma, dynamic_opt,
            )
        } else {
            false
        }
    }

    pub fn has_valid_canvas(&self) -> bool {
        self.glass_shader
            .as_ref()
            .map(|sh| sh.has_valid_canvas())
            .unwrap_or(false)
    }

    pub fn has_valid_backdrop(&self) -> bool {
        self.glass_shader
            .as_ref()
            .map(|sh| sh.has_valid_backdrop())
            .unwrap_or(false)
    }

    pub fn invalidate_backdrop(&mut self) {
        if let Some(sh) = self.glass_shader.as_mut() {
            sh.invalidate_backdrop();
        }
    }

    pub fn shift_backdrop_rect(&mut self, dx: i32, dy: i32) {
        if let Some(sh) = self.glass_shader.as_mut() {
            sh.shift_backdrop_rect(dx, dy);
        }
    }

    pub fn sample_backdrop_luma(&self, screen_rect: RECT) -> Option<f32> {
        self.glass_shader.as_ref()?.sample_region_luma(screen_rect)
    }

    pub fn new() -> Result<Self, String> {
        unsafe {
            let d2d: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .map_err(|e| format!("D2D1CreateFactory: {:?}", e))?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory: {:?}", e))?;

            // Initialize shared D3D11 + Direct2D Device + DirectComposition + HLSL Glass Shader
            let (d3d_dev, d3d_ctx, dxgi_factory, d2d_device, dcomp, glass_shader) =
                Self::init_gpu_devices(&d2d);

            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 4.0,
                ..Default::default()
            };
            let stroke_round = ID2D1Factory::CreateStrokeStyle(&d2d, &stroke_props, None)
                .map_err(|e| format!("CreateStrokeStyle: {:?}", e))?;

            let tabular_typo = dwrite.CreateTypography().ok().and_then(|t| {
                let feat = DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                    parameter: 1,
                };
                t.AddFontFeature(feat).ok()?;
                Some(t)
            });

            Ok(Self {
                fmt_heading: make_format(&dwrite, 16.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, false)?,
                fmt_title: make_format(&dwrite, 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, false)?,
                fmt_title_center: make_format(&dwrite, 14.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER, false)?,
                fmt_body: make_format(&dwrite, 13.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, false)?,
                fmt_body_med: make_format(&dwrite, 13.0, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_LEADING, false)?,
                fmt_small: make_format(&dwrite, 11.5, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_LEADING, false)?,
                fmt_small_center: make_format(&dwrite, 11.5, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_CENTER, false)?,
                fmt_small_right: make_format(&dwrite, 11.5, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING, false)?,
                fmt_section: make_format(&dwrite, 12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, false)?,
                fmt_wrap: make_format(&dwrite, 12.5, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, true)?,
                glass_shader,
                dcomp,
                d2d_device,
                dxgi_factory,
                d3d_ctx,
                d3d: d3d_dev,
                d2d,
                dwrite,
                stroke_round,
                tabular_typo,
                accent_rgb: AccentColor::Blue.base_rgb(),
                album_accent_rgb: None,
            })
        }
    }

    pub fn measure_text_width(&self, text: &str, fmt: &IDWriteTextFormat) -> f32 {
        self.measure_text_width_impl(text, fmt, false)
    }

    pub fn measure_text_width_tabular(&self, text: &str, fmt: &IDWriteTextFormat) -> f32 {
        self.measure_text_width_impl(text, fmt, true)
    }

    fn measure_text_width_impl(&self, text: &str, fmt: &IDWriteTextFormat, tabular: bool) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let w = to_wide_slice(text);
        unsafe {
            let Ok(layout) = self.dwrite.CreateTextLayout(&w, fmt, 2000.0, 64.0) else {
                return text.chars().count() as f32 * 8.0;
            };
            if tabular {
                if let Some(typo) = self.tabular_typo.as_ref() {
                    let _ = layout.SetTypography(
                        typo,
                        DWRITE_TEXT_RANGE {
                            startPosition: 0,
                            length: w.len() as u32,
                        },
                    );
                }
            }
            let mut m = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut m).is_ok() {
                m.widthIncludingTrailingWhitespace.ceil()
            } else {
                text.chars().count() as f32 * 8.0
            }
        }
    }

    /// Truncates long filesystem paths in the middle using Unicode character boundaries
    /// so the trailing filename stays legible and fills the available box width cleanly.
    pub fn middle_ellipsis(&self, path: &str, max_w: f32, fmt: &IDWriteTextFormat) -> String {
        if self.measure_text_width(path, fmt) <= max_w {
            return path.to_string();
        }
        let chars: Vec<char> = path.chars().collect();
        if chars.len() <= 8 {
            return path.to_string();
        }
        // Keep trailing filename (including its separator) safely on char boundaries
        let last_sep = chars.iter().rposition(|&c| c == '\\' || c == '/');
        let mut tail_len = match last_sep {
            Some(idx) => (chars.len() - idx).min(chars.len() / 2 + 4).max(6),
            None => (chars.len() / 2).min(18).max(4),
        }
        .min(chars.len().saturating_sub(4));

        while tail_len > 4 {
            let tail_only: String = "...".chars().chain(chars[chars.len() - tail_len..].iter().copied()).collect();
            if self.measure_text_width(&tail_only, fmt) <= max_w {
                break;
            }
            tail_len -= 1;
        }

        let max_head = chars.len().saturating_sub(tail_len + 1);
        let mut lo = 0usize;
        let mut hi = max_head;
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            let candidate: String = chars[..mid]
                .iter()
                .copied()
                .chain("...".chars())
                .chain(chars[chars.len() - tail_len..].iter().copied())
                .collect();
            if self.measure_text_width(&candidate, fmt) <= max_w {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        if lo >= 3 {
            chars[..lo]
                .iter()
                .copied()
                .chain("...".chars())
                .chain(chars[chars.len() - tail_len..].iter().copied())
                .collect()
        } else {
            "...".chars().chain(chars[chars.len() - tail_len..].iter().copied()).collect()
        }
    }

    /// Computes dynamic menu width from actual text metrics so labels never truncate or collide.
    pub fn measure_menu_size(&self, items: &[MenuEntry]) -> (f32, f32) {
        let pad_x = 6.0;
        let pad_y = 9.0;
        let item_h = 30.0;
        let sep_h = 9.0;
        let mut max_label = 88.0_f32;
        let mut max_shortcut = 0.0_f32;
        let mut has_any_sub = false;

        for it in items {
            if matches!(it.command, MenuCommand::Separator) {
                continue;
            }
            max_label = max_label.max(self.measure_text_width(&it.label, &self.fmt_body));
            if it.has_submenu {
                has_any_sub = true;
            } else if !it.shortcut.is_empty() {
                max_shortcut =
                    max_shortcut.max(self.measure_text_width(&it.shortcut, &self.fmt_small));
            }
        }

        let right_col = if max_shortcut > 0.0 {
            max_shortcut + 28.0
        } else if has_any_sub {
            24.0
        } else {
            16.0
        };
        let w = (pad_x * 2.0 + 30.0 + max_label + right_col).clamp(136.0, 320.0);
        let h: f32 = pad_y * 2.0
            + items
                .iter()
                .map(|it| if matches!(it.command, MenuCommand::Separator) { sep_h } else { item_h })
                .sum::<f32>();
        (w.ceil(), h.ceil())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GlassSurface {
    Floating,
    Window,
    Menu,
    Settings,
}

pub struct DrawCtx<'a> {
    pub res: &'a UiResources,
    pub rt: &'a ID2D1RenderTarget,
    pub brush: &'a ID2D1SolidColorBrush,
    pub theme: UiTheme,
    pub light_t: f32,
    pub shader_glass_rendered: bool,
    pub layer0_blitted: bool,
    pub anim: Option<&'a UiAnimState>,
}

fn lerp_f(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

fn lerp_col(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    let t = t.clamp(0.0, 1.0);
    rgba(
        lerp_f(a.r, b.r, t),
        lerp_f(a.g, b.g, t),
        lerp_f(a.b, b.b, t),
        lerp_f(a.a, b.a, t),
    )
}

// =============================================================================
// APPLE TWO-LAYER OPAQUE CANVAS GENERATORS & FLOATING CARD LAYOUTS
// =============================================================================

#[derive(Debug, Clone, Copy)]
pub struct EmptyLayout {
    pub chrome_pill: RectF,
    pub drop_card: RectF,
    pub drop_radius: f32,
    pub compact: bool,
}

pub fn top_chrome_pill_width(show_pip: bool) -> f32 {
    if show_pip { 224.0 } else { 188.0 }
}

pub fn compute_empty_layout(w: f32, h: f32) -> EmptyLayout {
    let chrome_pill = RectF::new((w - 188.0 - 14.0).max(14.0), 12.0, 188.0, 36.0);
    let compact = h < 270.0;
    let cw = if compact { 312.0_f32 } else { 352.0_f32 }.min((w - 32.0).max(200.0));
    let ch = if compact { 136.0_f32 } else { 224.0_f32 }.min((h - 68.0).max(104.0));
    let drop_radius = if compact { 20.0 } else { 24.0 };
    let cx = (w - cw) * 0.5;
    let safe_top = 56.0_f32;
    let cy = (safe_top + ((h - safe_top - ch) * 0.5).max(8.0))
        .min((h - ch - 10.0).max(safe_top))
        .max(safe_top);
    EmptyLayout {
        chrome_pill,
        drop_card: RectF::new(cx, cy, cw, ch),
        drop_radius,
        compact,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AudioLayout {
    pub expanded: bool,
    pub stacked_header: bool,
    pub art_rect: RectF,
    pub chrome_pill: RectF,
    pub dock_rect: RectF,
    pub dock_radius: f32,
    pub vis_rect: RectF,
    pub title_y: f32,
    pub sub_y: f32,
    pub col_x: f32,
    pub col_w: f32,
}

pub fn compute_audio_layout(w: f32, h: f32) -> AudioLayout {
    if h >= 330.0 {
        let narrow = w < 580.0;
        let outer_pad = if narrow { 12.0_f32 } else { 16.0_f32 };
        let chrome_w = if narrow { 152.0_f32 } else { 188.0_f32 };
        let chrome_h = if narrow { 30.0_f32 } else { 36.0_f32 };
        let chrome_y = if narrow { 12.0_f32 } else { 14.0_f32 };
        let chrome_pill = RectF::new((w - chrome_w - outer_pad).max(outer_pad), chrome_y, chrome_w, chrome_h);

        let dock_w = (w - outer_pad * 2.0).max(200.0).min(820.0);
        let dock_h = 74.0_f32;
        let dock_bot = if h < 420.0 { 14.0_f32 } else { 18.0_f32 };
        let dock_rect = RectF::new((w - dock_w) * 0.5, h - dock_h - dock_bot, dock_w, dock_h);

        // Align visualizer and centered title column strictly to the dock's inner seekbar edges (dock_pad_x = 16.0).
        let dock_inner_pad = 16.0_f32;
        let col_x = dock_rect.x + dock_inner_pad;
        let col_w = (dock_rect.w - dock_inner_pad * 2.0).max(160.0);
        let vis_gap = if h < 420.0 { 10.0_f32 } else { 16.0_f32 };
        let vis_h = (h * 0.115).clamp(28.0, 80.0);
        let vis_rect = RectF::new(col_x, dock_rect.y - vis_h - vis_gap, col_w, vis_h);

        let avail_top = chrome_pill.bottom() + 8.0;
        let avail_bot = vis_rect.y - 8.0;
        let avail_span = (avail_bot - avail_top).max(60.0);
        let meta_gap = if h < 420.0 { 8.0_f32 } else { 12.0_f32 };
        let title_h = 24.0_f32;
        let sub_h = 18.0_f32;
        let meta_h = meta_gap + title_h + 2.0 + sub_h;
        let max_art_h = (avail_span - meta_h).max(52.0);
        let art_size = (w * 0.36).min(max_art_h).clamp(52.0, 420.0);
        let block_h = art_size + meta_h;
        let art_y = (avail_top + ((avail_span - block_h) * 0.5).max(0.0))
            .min((avail_bot - block_h).max(avail_top));
        let art_rect = RectF::new((w - art_size) * 0.5, art_y, art_size, art_size);
        let title_y = art_rect.bottom() + meta_gap;
        let sub_y = title_y + title_h + 2.0;
        AudioLayout {
            expanded: true,
            stacked_header: false,
            art_rect,
            chrome_pill,
            dock_rect,
            dock_radius: 22.0,
            vis_rect,
            title_y,
            sub_y,
            col_x,
            col_w,
        }
    } else {
        let compact_h = h < 215.0;
        let outer_pad = if compact_h { 12.0_f32 } else { 14.0_f32 };
        let max_art_w = (w * 0.34).clamp(124.0, 236.0);
        let art_size = (h - outer_pad * 2.0).clamp(92.0, max_art_w);
        let art_y = ((h - art_size) * 0.5).max(outer_pad);
        let art_rect = RectF::new(outer_pad, art_y, art_size, art_size);

        let chrome_h = if compact_h { 26.0_f32 } else { 30.0_f32 };
        let chrome_w = if compact_h { 146.0_f32 } else { 152.0_f32 };
        let chrome_y = outer_pad;
        let chrome_pill = RectF::new((w - chrome_w - outer_pad).max(outer_pad), chrome_y, chrome_w, chrome_h);

        let col_x = art_rect.right() + outer_pad;
        let col_w = (w - col_x - outer_pad).max(140.0);
        let dock_h = if compact_h { 64.0_f32 } else { 68.0_f32 };
        // Dock aligns strictly with right-column left/right edges (`col_x .. w - outer_pad`) and `art_rect` bottom margin.
        let dock_rect = RectF::new(col_x, h - dock_h - outer_pad, col_w, dock_h);

        // When window width is narrow, place title & artist cleanly BELOW the top-right pills
        // so the track title gets the FULL right-column width without colliding with `(i)` / playlist pills.
        let stacked_header = w < 740.0;
        let title_y = if stacked_header {
            chrome_pill.bottom() + 3.0
        } else {
            chrome_y + ((chrome_h - 21.0) * 0.5).max(0.0)
        };
        let sub_y = title_y + if compact_h && stacked_header { 20.0 } else { 22.0 };
        let vis_top_min = sub_y + if compact_h { 18.0 } else { 20.0 };
        let vis_avail = (dock_rect.y - vis_top_min - 8.0).max(16.0);
        let vis_h = vis_avail.clamp(16.0, 76.0);
        let vis_y = vis_top_min + ((dock_rect.y - vis_top_min - vis_h) * 0.5).max(4.0);
        let vis_rect = RectF::new(col_x, vis_y, col_w, vis_h);
        AudioLayout {
            expanded: false,
            stacked_header,
            art_rect,
            chrome_pill,
            dock_rect,
            dock_radius: 18.0,
            vis_rect,
            title_y,
            sub_y,
            col_x,
            col_w,
        }
    }
}

/// Computes unified top-right pill rects (`playlist_rect`, `info_rect`, `top_right_edge`)
/// for Audio mode so both HLSL `InWindowGlassCard` rendering and D2D foreground/hit-testing match pixel-for-pixel.
pub fn compute_audio_top_buttons(
    lay: &AudioLayout,
    playlist_pos: &str,
    res: &UiResources,
) -> (Option<RectF>, Option<RectF>, f32) {
    let mut top_right_edge = lay.chrome_pill.x - if lay.expanded { 8.0 } else { 6.0 };
    let ph = lay.chrome_pill.h;
    let pl_rect = if !playlist_pos.is_empty() {
        let (pad_w, min_w, max_w, gap_after) = if lay.expanded {
            (28.0, 58.0, 118.0, 8.0)
        } else {
            (20.0, 48.0, 96.0, 6.0)
        };
        let pw = (res.measure_text_width_tabular(playlist_pos, &res.fmt_small) + pad_w).clamp(min_w, max_w);
        let r = RectF::new((top_right_edge - pw).max(12.0), lay.chrome_pill.y, pw, ph);
        top_right_edge = r.x - gap_after;
        Some(r)
    } else {
        None
    };
    let info_gap = if lay.expanded { 8.0 } else { 6.0 };
    let r_info = RectF::new((top_right_edge - ph).max(12.0), lay.chrome_pill.y, ph, ph);
    let info_rect = if r_info.x > 16.0 {
        top_right_edge = r_info.x - info_gap;
        Some(r_info)
    } else {
        None
    };
    (pl_rect, info_rect, top_right_edge)
}

/// Computes the in-window OSD toast pill rect in Audio mode so it NEVER overlaps
/// the transport dock (`00:00` time readout), top buttons, or overflows window bounds.
/// - Short toasts fit cleanly near the bottom of album art.
/// - Long toasts in compact mode sit centered over the right column directly above the dock.
pub fn compute_audio_toast_rect(lw: f32, lh: f32, tw_dip: f32, ta_toast: f32) -> RectF {
    let lay = compute_audio_layout(lw, lh);
    let th_dip = 28.0_f32;
    let margin = 12.0_f32;
    let slide_y = (1.0 - ta_toast.clamp(0.0, 1.0)) * 4.0;
    if !lay.expanded && tw_dip > lay.art_rect.w - 4.0 {
        let clamped_w = tw_dip.min((lay.col_w - 4.0).max(120.0));
        let tx = (lay.col_x + (lay.col_w - clamped_w) * 0.5)
            .clamp(margin, (lw - clamped_w - margin).max(margin));
        let base_y = (lay.dock_rect.y - th_dip - 6.0)
            .max(lay.chrome_pill.bottom() + 4.0);
        return RectF::new(tx, base_y + slide_y, clamped_w, th_dip);
    }
    let clamped_w = tw_dip.min((lw - margin * 2.0).max(88.0));
    let tx = (lay.art_rect.x + (lay.art_rect.w - clamped_w) * 0.5)
        .clamp(margin, (lw - clamped_w - margin).max(margin));
    let base_y = (lay.art_rect.bottom() - th_dip - 10.0).max(lay.art_rect.y + 8.0);
    RectF::new(tx, base_y + slide_y, clamped_w, th_dip)
}

/// Generates an opaque (`alpha = 255`) Apple Pro Studio ambient Layer 0 BGRA canvas for Empty mode.
/// Restrained architectural sapphire/indigo-teal light ribbons and a subtle silver rim streak pass
/// behind the drop card and top-right chrome pill so HLSL convex squircle refraction reads cleanly.
#[cfg(test)]
pub fn generate_empty_canvas_bgra(w: u32, h: u32, theme: UiTheme) -> Vec<u8> {
    let wi = w.max(1) as usize;
    let hi = h.max(1) as usize;
    let mut bgra = vec![255u8; wi * hi * 4];
    let inv_w = 1.0 / (wi.max(1) as f32);
    let inv_h = 1.0 / (hi.max(1) as f32);
    let is_dark = theme == UiTheme::DarkSmoke;

    for y in 0..hi {
        let fy = (y as f32 + 0.5) * inv_h;
        for x in 0..wi {
            let fx = (x as f32 + 0.5) * inv_w;
            // Subtle deterministic triangular dither (strictly u32 so hval >> 24 is in 0..=255!)
            let hval = (((x as u32).wrapping_mul(374_761_393).wrapping_add((y as u32).wrapping_mul(668_265_263))) ^ 0x5bf0_3635)
                .wrapping_mul(1_274_126_177);
            let dither = ((((hval >> 24) & 0xFF) as f32) / 255.0 - 0.5) * 1.1;

            let (r, g, b) = if is_dark {
                // Quiet charcoal #0B0D12 -> #13161E with whisper-soft slate falloff
                let grad = fy * 0.65 + fx * 0.35;
                let glow = (-((fx - 0.52).powi(2) * 3.8 + (fy - 0.48).powi(2) * 4.5)).exp();
                (
                    11.0 + grad * 8.0 + glow * 10.0,
                    13.0 + grad * 9.0 + glow * 12.0,
                    18.0 + grad * 12.0 + glow * 18.0,
                )
            } else {
                // Obsidian #090C14 -> #101726 with restrained Pro Studio optical light arcs
                let base_r = 9.0 + fy * 5.0 + fx * 2.0;
                let base_g = 12.0 + fy * 8.0 + fx * 3.0;
                let base_b = 20.0 + fy * 14.0 + (1.0 - fx) * 4.0;

                // Soft sapphire arc crossing the left/upper bevel of the center drop card
                let arc1_y = 0.44 + (fx - 0.32) * 0.52 + ((fx - 0.5) * 3.2).sin() * 0.08;
                let band1 = (-((fy - arc1_y) * 5.8).powi(2)).exp()
                    * (-((fx - 0.36) * 2.1).powi(2)).exp();

                // Muted indigo-teal ribbon passing beneath the right/lower edge of the drop card
                let arc2_y = 0.62 - (fx - 0.64) * 0.40 - ((fx * 3.0).cos()) * 0.07;
                let band2 = (-((fy - arc2_y) * 6.5).powi(2)).exp()
                    * (-((fx - 0.66) * 2.0).powi(2)).exp();

                // Cool subtle silver-cobalt specular field behind the top-right chrome pill
                let top_right_arc = (-((fy - (0.048 + (fx - 0.86) * 0.28)) * 18.0).powi(2)).exp()
                    * (-((fx - 0.88) * 5.2).powi(2)).exp();

                // Architectural hairline light sheen across the mid-canvas behind drop card bevels
                let diag = (fx * 2.6 - fy * 1.9 + 0.35).sin();
                let silk = diag.max(0.0).powi(6) * 0.42
                    * (-((fx - 0.50).powi(2) * 1.8 + (fy - 0.54).powi(2) * 2.0)).exp();

                // Soft radial vignette to anchor edges
                let vx = fx - 0.5;
                let vy = fy - 0.5;
                let vig = (1.0 - (vx * vx + vy * vy) * 0.52).clamp(0.76, 1.0);

                (
                    (base_r + band1 * 34.0 + band2 * 18.0 + top_right_arc * 68.0 + silk * 44.0) * vig,
                    (base_g + band1 * 62.0 + band2 * 64.0 + top_right_arc * 88.0 + silk * 58.0) * vig,
                    (base_b + band1 * 124.0 + band2 * 102.0 + top_right_arc * 128.0 + silk * 92.0) * vig,
                )
            };

            let off = (y * wi + x) * 4;
            bgra[off] = (b + dither).clamp(0.0, 255.0) as u8;
            bgra[off + 1] = (g + dither).clamp(0.0, 255.0) as u8;
            bgra[off + 2] = (r + dither).clamp(0.0, 255.0) as u8;
            bgra[off + 3] = 255;
        }
    }
    bgra
}

/// Generates an opaque (`alpha = 255`) Apple Music-style ambient Layer 0 BGRA canvas for Audio mode.
/// When `cover` is present, downsamples to 96x40, runs 2 separable box-blur passes (r=6), applies
/// vibrancy & dark studio grading, and bilinear-upsamples to `(w, h)`. Otherwise generates a
/// midnight-sapphire studio ambient field.
pub fn generate_audio_canvas_bgra(
    w: u32,
    h: u32,
    cover: Option<&DecodedImage>,
    theme: UiTheme,
) -> Vec<u8> {
    let wi = w.max(1) as usize;
    let hi = h.max(1) as usize;
    let mut bgra = vec![255u8; wi * hi * 4];
    let is_dark = theme == UiTheme::DarkSmoke;

    let valid_cover = cover.filter(|c| {
        c.width > 0 && c.height > 0 && c.pbgra.len() >= (c.width as usize) * (c.height as usize) * 4
    });

    let tri_dither = |x: usize, y: usize| -> f32 {
        let h1 = (((x as u32).wrapping_mul(374_761_393).wrapping_add((y as u32).wrapping_mul(668_265_263))) ^ 0x5bf0_3635)
            .wrapping_mul(1_274_126_177);
        let h2 = (((x as u32).wrapping_mul(2_246_822_519).wrapping_add((y as u32).wrapping_mul(3_266_489_917))) ^ 0x1656_67b1)
            .wrapping_mul(668_265_263);
        let u1 = ((h1 >> 24) & 0xFF) as f32 / 255.0;
        let u2 = ((h2 >> 24) & 0xFF) as f32 / 255.0;
        (u1 + u2 - 1.0) * 1.15
    };

    if let Some(img) = valid_cover {
        const GW: usize = 160;
        const GH: usize = 90;
        let sw = img.width as f32;
        let sh = img.height as f32;
        let target_aspect = (wi as f32) / (hi as f32);
        let src_aspect = sw / sh;
        let (crop_x, crop_y, crop_w, crop_h) = if src_aspect > target_aspect {
            let cw = sh * target_aspect;
            ((sw - cw) * 0.5, 0.0, cw, sh)
        } else {
            let ch = sw / target_aspect;
            (0.0, (sh - ch) * 0.5, sw, ch)
        };

        let sample_src = |u: f32, v: f32| -> [f32; 3] {
            let sx = (crop_x + u * crop_w).clamp(0.0, (sw - 1.001).max(0.0));
            let sy = (crop_y + v * crop_h).clamp(0.0, (sh - 1.001).max(0.0));
            let x0 = sx.floor() as usize;
            let y0 = sy.floor() as usize;
            let x1 = (x0 + 1).min(img.width as usize - 1);
            let y1 = (y0 + 1).min(img.height as usize - 1);
            let fx = sx - x0 as f32;
            let fy = sy - y0 as f32;
            let p = |px: usize, py: usize| -> [f32; 3] {
                let off = (py * img.width as usize + px) * 4;
                let a = img.pbgra[off + 3] as f32 / 255.0;
                let inv_a = if a > 0.05 { 1.0 / a } else { 1.0 };
                [
                    (img.pbgra[off + 2] as f32 * inv_a).clamp(0.0, 255.0),
                    (img.pbgra[off + 1] as f32 * inv_a).clamp(0.0, 255.0),
                    (img.pbgra[off] as f32 * inv_a).clamp(0.0, 255.0),
                ]
            };
            let p00 = p(x0, y0);
            let p10 = p(x1, y0);
            let p01 = p(x0, y1);
            let p11 = p(x1, y1);
            let mut out = [0.0f32; 3];
            for c in 0..3 {
                let top = p00[c] + (p10[c] - p00[c]) * fx;
                let bot = p01[c] + (p11[c] - p01[c]) * fx;
                out[c] = top + (bot - top) * fy;
            }
            out
        };

        let mut grid = vec![[0.0f32; 3]; GW * GH];
        for gy in 0..GH {
            let v = (gy as f32 + 0.5) / GH as f32;
            for gx in 0..GW {
                let u = (gx as f32 + 0.5) / GW as f32;
                grid[gy * GW + gx] = sample_src(u, v);
            }
        }

        // 3 separable box-blur passes (radius 9) -> smooth Gaussian-like Apple Music ambient canvas
        const RAD: i32 = 9;
        let mut tmp = vec![[0.0f32; 3]; GW * GH];
        for _ in 0..3 {
            for gy in 0..GH {
                for gx in 0..GW {
                    let mut acc = [0.0f32; 3];
                    let mut cnt = 0.0f32;
                    for dx in -RAD..=RAD {
                        let nx = (gx as i32 + dx).clamp(0, GW as i32 - 1) as usize;
                        let px = grid[gy * GW + nx];
                        acc[0] += px[0];
                        acc[1] += px[1];
                        acc[2] += px[2];
                        cnt += 1.0;
                    }
                    tmp[gy * GW + gx] = [acc[0] / cnt, acc[1] / cnt, acc[2] / cnt];
                }
            }
            for gy in 0..GH {
                for gx in 0..GW {
                    let mut acc = [0.0f32; 3];
                    let mut cnt = 0.0f32;
                    for dy in -RAD..=RAD {
                        let ny = (gy as i32 + dy).clamp(0, GH as i32 - 1) as usize;
                        let px = tmp[ny * GW + gx];
                        acc[0] += px[0];
                        acc[1] += px[1];
                        acc[2] += px[2];
                        cnt += 1.0;
                    }
                    grid[gy * GW + gx] = [acc[0] / cnt, acc[1] / cnt, acc[2] / cnt];
                }
            }
        }

        let sat = if is_dark { 0.95_f32 } else { 1.24_f32 };
        let grade = if is_dark { 0.28_f32 } else { 0.40_f32 };
        let base_floor = if is_dark { 10.0_f32 } else { 12.0_f32 };
        for p in grid.iter_mut() {
            let luma = 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2];
            for c in 0..3 {
                let boosted = (luma + (p[c] - luma) * sat).clamp(0.0, 255.0);
                p[c] = (base_floor + boosted * grade).clamp(0.0, 220.0);
            }
        }

        // Hermite-smoothed bilinear upsample + triangular dithering (zero banding/grid ridges!)
        let inv_w = 1.0 / wi.max(1) as f32;
        let inv_h = 1.0 / hi.max(1) as f32;
        for y in 0..hi {
            let fy = (y as f32 + 0.5) * inv_h;
            let sy = (fy * GH as f32 - 0.5).clamp(0.0, (GH - 1) as f32);
            let y0 = sy.floor() as usize;
            let y1 = (y0 + 1).min(GH - 1);
            let ty_lin = sy - y0 as f32;
            let ty = ty_lin * ty_lin * (3.0 - 2.0 * ty_lin);
            for x in 0..wi {
                let fx = (x as f32 + 0.5) * inv_w;
                let sx = (fx * GW as f32 - 0.5).clamp(0.0, (GW - 1) as f32);
                let x0 = sx.floor() as usize;
                let x1 = (x0 + 1).min(GW - 1);
                let tx_lin = sx - x0 as f32;
                let tx = tx_lin * tx_lin * (3.0 - 2.0 * tx_lin);

                let p00 = grid[y0 * GW + x0];
                let p10 = grid[y0 * GW + x1];
                let p01 = grid[y1 * GW + x0];
                let p11 = grid[y1 * GW + x1];
                let vx = fx - 0.5;
                let vy = fy - 0.5;
                let vig = (1.0 - (vx * vx + vy * vy) * 0.44).clamp(0.80, 1.0);
                let d = tri_dither(x, y);

                let r = (p00[0] + (p10[0] - p00[0]) * tx) * (1.0 - ty)
                    + (p01[0] + (p11[0] - p01[0]) * tx) * ty;
                let g = (p00[1] + (p10[1] - p00[1]) * tx) * (1.0 - ty)
                    + (p01[1] + (p11[1] - p01[1]) * tx) * ty;
                let b = (p00[2] + (p10[2] - p00[2]) * tx) * (1.0 - ty)
                    + (p01[2] + (p11[2] - p01[2]) * tx) * ty;

                let off = (y * wi + x) * 4;
                bgra[off] = (b * vig + d).round().clamp(0.0, 255.0) as u8;
                bgra[off + 1] = (g * vig + d).round().clamp(0.0, 255.0) as u8;
                bgra[off + 2] = (r * vig + d).round().clamp(0.0, 255.0) as u8;
                bgra[off + 3] = 255;
            }
        }
        return bgra;
    }

    // No cover artwork: refined midnight-sapphire studio ambient field with triangular dithering
    let inv_w = 1.0 / wi.max(1) as f32;
    let inv_h = 1.0 / hi.max(1) as f32;
    for y in 0..hi {
        let fy = (y as f32 + 0.5) * inv_h;
        for x in 0..wi {
            let fx = (x as f32 + 0.5) * inv_w;
            let (r, g, b) = if is_dark {
                let glow = (-((fx - 0.55).powi(2) * 3.5 + (fy - 0.65).powi(2) * 4.0)).exp();
                (11.0 + fy * 6.0 + glow * 12.0, 14.0 + fy * 7.0 + glow * 15.0, 22.0 + fy * 10.0 + glow * 24.0)
            } else {
                let arc = (-((fy - (0.64 + (fx - 0.52) * 0.45)) * 4.8).powi(2)).exp()
                    * (-((fx - 0.56) * 1.9).powi(2)).exp();
                let orb_tr = (-((fx - 0.86).powi(2) * 10.0 + (fy - 0.14).powi(2) * 14.0)).exp();
                let orb_bl = (-((fx - 0.20).powi(2) * 6.0 + (fy - 0.52).powi(2) * 6.0)).exp();
                (
                    8.0 + fy * 8.0 + arc * 36.0 + orb_tr * 48.0 + orb_bl * 16.0,
                    13.0 + fy * 14.0 + arc * 68.0 + orb_tr * 72.0 + orb_bl * 34.0,
                    27.0 + fy * 24.0 + arc * 126.0 + orb_tr * 116.0 + orb_bl * 76.0,
                )
            };
            let d = tri_dither(x, y);
            let off = (y * wi + x) * 4;
            bgra[off] = (b + d).round().clamp(0.0, 255.0) as u8;
            bgra[off + 1] = (g + d).round().clamp(0.0, 255.0) as u8;
            bgra[off + 2] = (r + d).round().clamp(0.0, 255.0) as u8;
            bgra[off + 3] = 255;
        }
    }
    bgra
}

impl<'a> DrawCtx<'a> {
    #[inline]
    fn is_liquid(&self) -> bool {
        self.theme == UiTheme::LiquidGlass
    }

    #[inline]
    fn light_factor(&self) -> f32 {
        if self.theme == UiTheme::LiquidGlass {
            self.light_t.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    #[inline]
    fn is_light_glass(&self) -> bool {
        self.light_factor() > 0.5
    }

    #[inline]
    fn ink_primary(&self) -> D2D1_COLOR_F {
        lerp_col(
            rgba(0.97, 0.98, 1.0, 0.96),
            rgba(0.06, 0.08, 0.13, 0.92),
            self.light_factor(),
        )
    }

    #[inline]
    fn ink_secondary(&self) -> D2D1_COLOR_F {
        lerp_col(
            rgba(0.92, 0.95, 1.0, 0.90),
            rgba(0.09, 0.12, 0.18, 0.74),
            self.light_factor(),
        )
    }

    #[inline]
    fn ink_disabled(&self) -> D2D1_COLOR_F {
        lerp_col(
            rgba(0.94, 0.97, 1.0, 0.36),
            rgba(0.09, 0.12, 0.18, 0.34),
            self.light_factor(),
        )
    }

    #[inline]
    fn primary_btn_text_color(&self) -> D2D1_COLOR_F {
        if self.is_liquid() {
            rgba(0.06, 0.08, 0.12, 0.94)
        } else {
            rgba(0.97, 0.99, 1.0, 0.98)
        }
    }

    #[inline]
    fn accent_base(&self, a: f32) -> D2D1_COLOR_F {
        let (r, g, b) = self.res.accent_rgb;
        rgba(r, g, b, a)
    }

    #[inline]
    fn accent_hi(&self, a: f32) -> D2D1_COLOR_F {
        let (r, g, b) = self.res.accent_rgb;
        rgba(r + (1.0 - r) * 0.38, g + (1.0 - g) * 0.38, b + (1.0 - b) * 0.38, a)
    }

    #[inline]
    fn accent_deep(&self, a: f32) -> D2D1_COLOR_F {
        let (r, g, b) = self.res.accent_rgb;
        rgba(r * 0.58, g * 0.58, b * 0.58, a)
    }

    #[inline]
    fn active_tint_color(&self) -> D2D1_COLOR_F {
        if self.is_liquid() {
            lerp_col(
                self.accent_hi(0.98),
                self.accent_deep(0.96),
                self.light_factor(),
            )
        } else {
            self.accent_hi(0.98)
        }
    }

    /// Renders an in-window floating pill/card in local `(0, 0, rect.w, rect.h)` DIP coordinates
    /// with per-pill adaptive `light_t`, opacity fade layer, and centered spring scale.
    pub fn with_pill_transform(
        &self,
        rect: RectF,
        light_t: f32,
        opacity: f32,
        content_scale: f32,
        f: impl FnOnce(&DrawCtx),
    ) {
        let cs = content_scale.clamp(0.85, 1.08);
        let op = opacity.clamp(0.0, 1.0);
        if op <= 0.005 {
            return;
        }
        let mut prev_tf = Matrix3x2::identity();
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        let use_layer = op < 0.995;
        unsafe {
            self.rt.GetTransform(&mut prev_tf);
            // Local pill point (px, py) -> scaled around pill center -> window DIP -> prev_tf (DPI)
            let local = Matrix3x2 {
                M11: cs,
                M12: 0.0,
                M21: 0.0,
                M22: cs,
                M31: cx - rect.w * 0.5 * cs,
                M32: cy - rect.h * 0.5 * cs,
            };
            let combined = Matrix3x2 {
                M11: local.M11 * prev_tf.M11 + local.M12 * prev_tf.M21,
                M12: local.M11 * prev_tf.M12 + local.M12 * prev_tf.M22,
                M21: local.M21 * prev_tf.M11 + local.M22 * prev_tf.M21,
                M22: local.M21 * prev_tf.M12 + local.M22 * prev_tf.M22,
                M31: local.M31 * prev_tf.M11 + local.M32 * prev_tf.M21 + prev_tf.M31,
                M32: local.M31 * prev_tf.M12 + local.M32 * prev_tf.M22 + prev_tf.M32,
            };
            self.rt.SetTransform(&combined);
            if use_layer {
                let lp = D2D1_LAYER_PARAMETERS {
                    contentBounds: D2D_RECT_F {
                        left: -8.0,
                        top: -8.0,
                        right: rect.w + 8.0,
                        bottom: rect.h + 8.0,
                    },
                    geometricMask: ManuallyDrop::new(None),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: Matrix3x2::identity(),
                    opacity: op,
                    opacityBrush: ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS_NONE,
                };
                self.rt.PushLayer(&lp, None);
            }
        }
        let child = DrawCtx {
            res: self.res,
            rt: self.rt,
            brush: self.brush,
            theme: self.theme,
            light_t: if self.theme == UiTheme::LiquidGlass { light_t.clamp(0.0, 1.0) } else { 0.0 },
            shader_glass_rendered: self.shader_glass_rendered,
            layer0_blitted: self.layer0_blitted,
            anim: self.anim,
        };
        f(&child);
        unsafe {
            if use_layer {
                self.rt.PopLayer();
            }
            self.rt.SetTransform(&prev_tf);
        }
    }

    pub fn solid(&self, c: D2D1_COLOR_F) -> &'a ID2D1SolidColorBrush {
        unsafe {
            self.brush.SetColor(&c);
        }
        self.brush
    }

    fn linear_grad(
        &self,
        start: D2D_POINT_2F,
        end: D2D_POINT_2F,
        stops: &[D2D1_GRADIENT_STOP],
    ) -> Option<ID2D1LinearGradientBrush> {
        unsafe {
            let col = self
                .rt
                .CreateGradientStopCollection(stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                .ok()?;
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: start,
                endPoint: end,
            };
            self.rt.CreateLinearGradientBrush(&props, None, &col).ok()
        }
    }

    fn draw_recessed_well(&self, rect: RectF, radius: f32) {
        unsafe {
            let (fill, border) = if self.is_liquid() {
                (rgba(0.02, 0.04, 0.08, 0.30), rgba(1.0, 1.0, 1.0, 0.24))
            } else {
                (rgba(0.0, 0.0, 0.0, 0.24), rgba(1.0, 1.0, 1.0, 0.10))
            };
            self.rt.FillRoundedRectangle(&rr(rect, radius), self.solid(fill));
            let inset = RectF::new(rect.x + 0.5, rect.y + 0.5, rect.w - 1.0, rect.h - 1.0);
            self.rt.DrawRoundedRectangle(&rr(inset, radius), self.solid(border), 1.0, None);
        }
    }

    pub fn draw_liquid_glass_chrome(&self, rect: RectF, radius: f32, style: GlassStyle) {
        self.draw_glass_surface(rect, radius, style, GlassSurface::Floating);
    }

    /// Dual-theme optical glass renderer:
    /// - `UiTheme::LiquidGlass`: Apple iOS 26 / macOS Tahoe inspired crystal-clear optical glass
    ///   with adaptive Light/Dark ink over bright video scenes, anisotropic Fresnel rim refraction
    ///   (concentrated at optical corners/lips instead of uniform boxy side lines), and dual caustics.
    /// - `UiTheme::DarkSmoke`: Preserved classic dark smoked glass for users preferring lower translucency.
    fn draw_glass_surface(
        &self,
        rect: RectF,
        radius: f32,
        style: GlassStyle,
        surface: GlassSurface,
    ) {
        // When the GPU HLSL optical Liquid Glass shader already rendered refracted/blurred
        // glass with meniscus Fresnel & chromatic dispersion into the backbuffer, do not
        // paint a flat D2D layer on top!
        if self.shader_glass_rendered {
            return;
        }
        if self.theme == UiTheme::Solid {
            let fill = match surface {
                GlassSurface::Settings | GlassSurface::Menu => rgba(0.082, 0.094, 0.129, 1.0),
                _ => rgba(0.090, 0.106, 0.149, 1.0),
            };
            unsafe {
                self.rt.FillRoundedRectangle(&rr(rect, radius), self.solid(fill));
                let inset = RectF::new(rect.x + 0.5, rect.y + 0.5, (rect.w - 1.0).max(1.0), (rect.h - 1.0).max(1.0));
                self.rt.DrawRoundedRectangle(
                    &rr(inset, radius),
                    self.solid(rgba(0.24, 0.28, 0.37, 0.90)),
                    1.0,
                    None,
                );
            }
            return;
        }
        if self.is_light_glass() && surface == GlassSurface::Floating {
            // Apple iOS 26 Light-Backdrop Liquid Glass: pure luminous crystal + obsidian dark ink
            let frost_a: f32 = match style {
                GlassStyle::UltraClear => 0.16,
                GlassStyle::Clear => 0.34,
                GlassStyle::Standard => 0.46,
                GlassStyle::Subtle => 0.58,
            };
            unsafe {
                let body_stops = [
                    D2D1_GRADIENT_STOP { position: 0.0, color: rgba(1.0, 1.0, 1.0, (frost_a + 0.14).min(0.76)) },
                    D2D1_GRADIENT_STOP { position: 0.38, color: rgba(0.97, 0.98, 1.0, frost_a) },
                    D2D1_GRADIENT_STOP { position: 0.78, color: rgba(0.95, 0.97, 1.0, (frost_a - 0.04).max(0.24)) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: rgba(1.0, 1.0, 1.0, (frost_a + 0.08).min(0.70)) },
                ];
                if let Some(bg) =
                    self.linear_grad(pt(rect.x, rect.y), pt(rect.right(), rect.bottom()), &body_stops)
                {
                    self.rt.FillRoundedRectangle(&rr(rect, radius), &bg);
                }

                // Subtle Fresnel inner highlight
                let wall_stops = [
                    D2D1_GRADIENT_STOP { position: 0.0, color: rgba(1.0, 1.0, 1.0, 0.62) },
                    D2D1_GRADIENT_STOP { position: 0.45, color: rgba(1.0, 1.0, 1.0, 0.14) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: rgba(1.0, 1.0, 1.0, 0.42) },
                ];
                if let Some(wall) =
                    self.linear_grad(pt(rect.x, rect.y), pt(rect.right(), rect.bottom()), &wall_stops)
                {
                    let inner = RectF::new(rect.x + 1.6, rect.y + 1.6, (rect.w - 3.2).max(2.0), (rect.h - 3.2).max(2.0));
                    self.rt.DrawRoundedRectangle(&rr(inner, (radius - 1.4).max(2.0)), &wall, 2.2, None);
                }

                // Crisp dark optical silhouette separating clear crystal from white sky/snow
                let contour = RectF::new(rect.x + 0.5, rect.y + 0.5, rect.w - 1.0, rect.h - 1.0);
                self.rt.DrawRoundedRectangle(
                    &rr(contour, radius),
                    self.solid(rgba(0.05, 0.07, 0.12, 0.18)),
                    1.0,
                    None,
                );

                // Bright white inner lip highlight
                let sx0 = rect.x + radius.max(10.0);
                let sx1 = rect.right() - radius.max(10.0);
                if sx1 > sx0 + 12.0 {
                    let top_stops = [
                        D2D1_GRADIENT_STOP { position: 0.0, color: rgba(1.0, 1.0, 1.0, 0.0) },
                        D2D1_GRADIENT_STOP { position: 0.30, color: rgba(1.0, 1.0, 1.0, 0.92) },
                        D2D1_GRADIENT_STOP { position: 0.70, color: rgba(1.0, 1.0, 1.0, 0.80) },
                        D2D1_GRADIENT_STOP { position: 1.0, color: rgba(1.0, 1.0, 1.0, 0.0) },
                    ];
                    if let Some(sp) = self.linear_grad(pt(sx0, rect.y + 1.3), pt(sx1, rect.y + 1.3), &top_stops) {
                        self.rt.DrawLine(pt(sx0, rect.y + 1.3), pt(sx1, rect.y + 1.3), &sp, 1.0, None);
                    }
                }
            }
            return;
        }

        if self.is_liquid() {
            let (veil_a, hi_a, mid_a, low_a, bot_a) = match (surface, style) {
                (GlassSurface::Floating, GlassStyle::UltraClear) => (0.02, 0.12, 0.05, 0.03, 0.08),
                (GlassSurface::Floating, GlassStyle::Clear) => (0.10, 0.22, 0.07, 0.04, 0.14),
                (GlassSurface::Floating, GlassStyle::Standard) => (0.16, 0.20, 0.09, 0.06, 0.13),
                (GlassSurface::Floating, GlassStyle::Subtle) => (0.26, 0.17, 0.10, 0.07, 0.11),
                (GlassSurface::Window, GlassStyle::UltraClear) => (0.02, 0.11, 0.04, 0.02, 0.07),
                (GlassSurface::Window, GlassStyle::Clear) => (0.08, 0.20, 0.06, 0.03, 0.12),
                (GlassSurface::Window, GlassStyle::Standard) => (0.14, 0.18, 0.08, 0.05, 0.11),
                (GlassSurface::Window, GlassStyle::Subtle) => (0.24, 0.16, 0.09, 0.07, 0.10),
                (GlassSurface::Menu, GlassStyle::UltraClear) => (0.14, 0.16, 0.06, 0.04, 0.10),
                (GlassSurface::Menu, GlassStyle::Clear) => (0.24, 0.21, 0.08, 0.05, 0.14),
                (GlassSurface::Menu, GlassStyle::Standard) => (0.32, 0.19, 0.09, 0.06, 0.13),
                (GlassSurface::Menu, GlassStyle::Subtle) => (0.44, 0.16, 0.10, 0.08, 0.11),
                // Settings sheet spans both dark & bright video areas: balanced adaptive glass floor
                (GlassSurface::Settings, GlassStyle::UltraClear) => (0.30, 0.16, 0.06, 0.04, 0.10),
                (GlassSurface::Settings, GlassStyle::Clear) => (0.44, 0.20, 0.08, 0.05, 0.13),
                (GlassSurface::Settings, GlassStyle::Standard) => (0.52, 0.18, 0.08, 0.06, 0.12),
                (GlassSurface::Settings, GlassStyle::Subtle) => (0.62, 0.15, 0.09, 0.07, 0.10),
            };
            let rim_scale = if surface == GlassSurface::Window { 0.50 } else { 1.0 };
            unsafe {
                // 1. Neutral luminance floor
                self.rt.FillRoundedRectangle(
                    &rr(rect, radius),
                    self.solid(rgba(0.04, 0.06, 0.10, veil_a)),
                );

                // 2. Luminous crystal transmission body (clear optical center, light-catching curved corners)
                let body_stops = [
                    D2D1_GRADIENT_STOP { position: 0.0, color: rgba(1.0, 1.0, 1.0, hi_a) },
                    D2D1_GRADIENT_STOP { position: 0.30, color: rgba(0.93, 0.97, 1.0, mid_a) },
                    D2D1_GRADIENT_STOP { position: 0.72, color: rgba(0.91, 0.95, 1.0, low_a) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: rgba(1.0, 0.97, 1.0, bot_a) },
                ];
                if let Some(bg) =
                    self.linear_grad(pt(rect.x, rect.y), pt(rect.right(), rect.bottom()), &body_stops)
                {
                    self.rt.FillRoundedRectangle(&rr(rect, radius), &bg);
                }

                // 3. Anisotropic curved Fresnel inner refraction wall (fades cleanly along vertical sides)
                let wall_stops = [
                    D2D1_GRADIENT_STOP { position: 0.0, color: rgba(1.0, 1.0, 1.0, 0.28 * rim_scale) },
                    D2D1_GRADIENT_STOP { position: 0.20, color: rgba(0.84, 0.95, 1.0, 0.08 * rim_scale) },
                    D2D1_GRADIENT_STOP { position: 0.50, color: rgba(0.90, 0.94, 1.0, 0.03 * rim_scale) },
                    D2D1_GRADIENT_STOP { position: 0.80, color: rgba(0.97, 0.91, 1.0, 0.06 * rim_scale) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: rgba(1.0, 1.0, 1.0, 0.19 * rim_scale) },
                ];
                if let Some(wall) =
                    self.linear_grad(pt(rect.x, rect.y), pt(rect.right(), rect.bottom()), &wall_stops)
                {
                    let inner = RectF::new(rect.x + 1.8, rect.y + 1.8, (rect.w - 3.6).max(2.0), (rect.h - 3.6).max(2.0));
                    self.rt.DrawRoundedRectangle(&rr(inner, (radius - 1.5).max(2.0)), &wall, 2.2, None);
                }

                // 4. Delicate dark optical contour
                let contour = RectF::new(rect.x + 0.5, rect.y + 0.5, rect.w - 1.0, rect.h - 1.0);
                self.rt.DrawRoundedRectangle(
                    &rr(contour, radius),
                    self.solid(rgba(0.0, 0.0, 0.0, 0.16)),
                    1.0,
                    None,
                );

                // 5. Anisotropic directional specular outer rim (bright at diagonal optical corners, soft along sides)
                let rim_stops = [
                    D2D1_GRADIENT_STOP { position: 0.0, color: rgba(1.0, 1.0, 1.0, 0.72 * rim_scale) },
                    D2D1_GRADIENT_STOP { position: 0.16, color: rgba(0.92, 0.97, 1.0, 0.25 * rim_scale) },
                    D2D1_GRADIENT_STOP { position: 0.44, color: rgba(0.86, 0.93, 1.0, 0.10 * rim_scale) },
                    D2D1_GRADIENT_STOP { position: 0.58, color: rgba(0.88, 0.93, 1.0, 0.10 * rim_scale) },
                    D2D1_GRADIENT_STOP { position: 0.84, color: rgba(0.97, 0.93, 1.0, 0.22 * rim_scale) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: rgba(1.0, 1.0, 1.0, 0.48 * rim_scale) },
                ];
                if let Some(rim) =
                    self.linear_grad(pt(rect.x, rect.y), pt(rect.right(), rect.bottom()), &rim_stops)
                {
                    let rim_r = RectF::new(rect.x + 0.75, rect.y + 0.75, rect.w - 1.5, rect.h - 1.5);
                    self.rt.DrawRoundedRectangle(&rr(rim_r, (radius - 0.3).max(2.0)), &rim, 1.05, None);
                }

                // 6. Dual optical caustic filaments: top overhead gleam + soft bottom internal bounce
                let sx0 = rect.x + radius.max(10.0);
                let sx1 = rect.right() - radius.max(10.0);
                if sx1 > sx0 + 12.0 {
                    let top_stops = [
                        D2D1_GRADIENT_STOP { position: 0.0, color: rgba(1.0, 1.0, 1.0, 0.0) },
                        D2D1_GRADIENT_STOP { position: 0.28, color: rgba(1.0, 1.0, 1.0, 0.80 * rim_scale) },
                        D2D1_GRADIENT_STOP { position: 0.72, color: rgba(0.94, 0.98, 1.0, 0.62 * rim_scale) },
                        D2D1_GRADIENT_STOP { position: 1.0, color: rgba(1.0, 1.0, 1.0, 0.0) },
                    ];
                    if let Some(sp) = self.linear_grad(pt(sx0, rect.y + 1.2), pt(sx1, rect.y + 1.2), &top_stops) {
                        self.rt.DrawLine(pt(sx0, rect.y + 1.2), pt(sx1, rect.y + 1.2), &sp, 1.0, None);
                    }
                    let bot_stops = [
                        D2D1_GRADIENT_STOP { position: 0.0, color: rgba(1.0, 1.0, 1.0, 0.0) },
                        D2D1_GRADIENT_STOP { position: 0.35, color: rgba(1.0, 1.0, 1.0, 0.30 * rim_scale) },
                        D2D1_GRADIENT_STOP { position: 0.65, color: rgba(0.96, 0.94, 1.0, 0.22 * rim_scale) },
                        D2D1_GRADIENT_STOP { position: 1.0, color: rgba(1.0, 1.0, 1.0, 0.0) },
                    ];
                    let by = rect.bottom() - 1.4;
                    if let Some(bp) = self.linear_grad(pt(sx0, by), pt(sx1, by), &bot_stops) {
                        self.rt.DrawLine(pt(sx0, by), pt(sx1, by), &bp, 1.0, None);
                    }
                }
            }
            return;
        }

        // Preserved Classic Dark Smoke Glass (`UiTheme::DarkSmoke`)
        let min_tint = if surface == GlassSurface::Settings { 0.80 } else { 0.0 };
        let tint_a = style.d2d_tint_alpha().max(min_tint);
        unsafe {
            let body_stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: rgba(0.08, 0.10, 0.14, tint_a),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: rgba(0.045, 0.058, 0.085, (tint_a + 0.09).min(0.90)),
                },
            ];
            if let Some(bg) =
                self.linear_grad(pt(rect.x, rect.y), pt(rect.x, rect.bottom()), &body_stops)
            {
                self.rt.FillRoundedRectangle(&rr(rect, radius), &bg);
            }

            let rim_stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: rgba(1.0, 1.0, 1.0, 0.28),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.38,
                    color: rgba(0.80, 0.89, 1.0, 0.10),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.72,
                    color: rgba(0.76, 0.86, 1.0, 0.07),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: rgba(0.90, 0.95, 1.0, 0.17),
                },
            ];
            if let Some(rim) =
                self.linear_grad(pt(rect.x, rect.y), pt(rect.right(), rect.bottom()), &rim_stops)
            {
                let inset = RectF::new(rect.x + 0.5, rect.y + 0.5, rect.w - 1.0, rect.h - 1.0);
                self.rt
                    .DrawRoundedRectangle(&rr(inset, radius), &rim, 1.0, None);
            }

            let spec_x0 = rect.x + radius.max(10.0);
            let spec_x1 = rect.right() - radius.max(10.0);
            if spec_x1 > spec_x0 + 12.0 {
                let spec_stops = [
                    D2D1_GRADIENT_STOP { position: 0.0, color: rgba(1.0, 1.0, 1.0, 0.0) },
                    D2D1_GRADIENT_STOP { position: 0.30, color: rgba(1.0, 1.0, 1.0, 0.26) },
                    D2D1_GRADIENT_STOP { position: 0.70, color: rgba(0.90, 0.96, 1.0, 0.22) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: rgba(1.0, 1.0, 1.0, 0.0) },
                ];
                if let Some(sp) =
                    self.linear_grad(pt(spec_x0, rect.y + 1.0), pt(spec_x1, rect.y + 1.0), &spec_stops)
                {
                    self.rt.DrawLine(
                        pt(spec_x0, rect.y + 1.0),
                        pt(spec_x1, rect.y + 1.0),
                        &sp,
                        1.0,
                        None,
                    );
                }
            }
        }
    }

    /// Interactive button styling adapting cleanly to Light/Dark `LiquidGlass` and `DarkSmoke`.
    fn draw_button_bg(
        &self,
        rect: RectF,
        radius: f32,
        hovered: bool,
        active: bool,
        primary: bool,
        danger: bool,
        outlined: bool,
    ) {
        if self.is_liquid() {
            let lt = self.light_factor();
            unsafe {
                if active && !primary && !danger && lt < 0.99 {
                    self.rt.FillRoundedRectangle(
                        &rr(rect, radius),
                        self.solid(rgba(0.03, 0.05, 0.09, 0.18 * (1.0 - lt))),
                    );
                }
                let fill = if primary {
                    Some(rgba(1.0, 1.0, 1.0, if hovered { 0.96 } else { 0.88 }))
                } else if danger {
                    if hovered {
                        Some(lerp_col(rgba(0.92, 0.18, 0.24, 0.88), rgba(0.90, 0.20, 0.22, 0.88), lt))
                    } else if outlined {
                        Some(rgba(0.84, 0.15, 0.21, 0.72))
                    } else {
                        None
                    }
                } else if active {
                    Some(lerp_col(
                        rgba(1.0, 1.0, 1.0, if hovered { 0.22 } else { 0.15 }),
                        rgba(0.05, 0.07, 0.12, if hovered { 0.17 } else { 0.11 }),
                        lt,
                    ))
                } else if hovered {
                    Some(lerp_col(rgba(1.0, 1.0, 1.0, 0.12), rgba(0.05, 0.07, 0.12, 0.09), lt))
                } else if outlined {
                    Some(lerp_col(rgba(1.0, 1.0, 1.0, 0.08), rgba(0.05, 0.07, 0.12, 0.06), lt))
                } else {
                    None
                };

                if let Some(c) = fill {
                    self.rt.FillRoundedRectangle(&rr(rect, radius), self.solid(c));
                }

                let inset = RectF::new(rect.x + 0.5, rect.y + 0.5, rect.w - 1.0, rect.h - 1.0);
                if active && !primary && !danger {
                    let stops = [
                        D2D1_GRADIENT_STOP { position: 0.0, color: lerp_col(rgba(1.0, 1.0, 1.0, 0.34), rgba(0.05, 0.07, 0.12, 0.20), lt) },
                        D2D1_GRADIENT_STOP { position: 0.50, color: lerp_col(rgba(1.0, 1.0, 1.0, 0.12), rgba(0.05, 0.07, 0.12, 0.14), lt) },
                        D2D1_GRADIENT_STOP { position: 1.0, color: lerp_col(rgba(1.0, 1.0, 1.0, 0.20), rgba(0.05, 0.07, 0.12, 0.20), lt) },
                    ];
                    if let Some(gb) = self.linear_grad(pt(rect.x, rect.y), pt(rect.right(), rect.bottom()), &stops) {
                        self.rt.DrawRoundedRectangle(&rr(inset, radius), &gb, 1.0, None);
                    }
                } else {
                    let border = if primary {
                        Some(rgba(1.0, 1.0, 1.0, 0.96))
                    } else if danger && (hovered || outlined) {
                        Some(rgba(1.0, 0.58, 0.60, if hovered { 0.84 } else { 0.60 }))
                    } else if hovered {
                        Some(lerp_col(rgba(1.0, 1.0, 1.0, 0.22), rgba(0.05, 0.07, 0.12, 0.18), lt))
                    } else if outlined {
                        Some(lerp_col(rgba(1.0, 1.0, 1.0, 0.18), rgba(0.05, 0.07, 0.12, 0.16), lt))
                    } else {
                        None
                    };
                    if let Some(bc) = border {
                        self.rt.DrawRoundedRectangle(&rr(inset, radius), self.solid(bc), 1.0, None);
                    }
                }
            }
            return;
        }

        unsafe {
            let fill = if primary {
                if hovered {
                    Some(self.accent_base(0.56))
                } else {
                    Some(self.accent_base(0.42))
                }
            } else if danger {
                if hovered {
                    Some(rgba(0.86, 0.24, 0.28, 0.72))
                } else if outlined {
                    Some(rgba(0.92, 0.26, 0.30, 0.18))
                } else {
                    None
                }
            } else if active {
                Some(self.accent_hi(if hovered { 0.28 } else { 0.20 }))
            } else if hovered {
                Some(rgba(1.0, 1.0, 1.0, 0.14))
            } else if outlined {
                Some(rgba(1.0, 1.0, 1.0, 0.07))
            } else {
                None
            };

            if let Some(c) = fill {
                self.rt.FillRoundedRectangle(&rr(rect, radius), self.solid(c));
            }

            let border = if primary {
                Some(rgba(0.62, 0.82, 1.0, if hovered { 0.74 } else { 0.54 }))
            } else if danger && (hovered || outlined) {
                Some(rgba(0.97, 0.45, 0.48, if hovered { 0.68 } else { 0.42 }))
            } else if active {
                Some(rgba(0.78, 0.90, 1.0, 0.34))
            } else if hovered || outlined {
                Some(rgba(1.0, 1.0, 1.0, if hovered { 0.22 } else { 0.16 }))
            } else {
                None
            };

            if let Some(bc) = border {
                let inset = RectF::new(rect.x + 0.5, rect.y + 0.5, rect.w - 1.0, rect.h - 1.0);
                self.rt
                    .DrawRoundedRectangle(&rr(inset, radius), self.solid(bc), 1.0, None);
            }
        }
    }

    fn draw_text(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        rect: RectF,
        color: D2D1_COLOR_F,
    ) {
        if text.is_empty() || color.a <= 0.01 {
            return;
        }
        let w = to_wide_slice(text);
        unsafe {
            // Subtle optical legibility drop-shadow on luminous Liquid Glass (matches Apple TV / iOS 26)
            if self.is_liquid() && color.a >= 0.45 && (color.r + color.g + color.b) > 1.65 {
                let sh_r = RectF::new(rect.x, rect.y + 0.9, rect.w, rect.h);
                self.rt.DrawText(
                    &w,
                    fmt,
                    &r2d(sh_r),
                    self.solid(rgba(0.0, 0.0, 0.0, 0.45 * color.a)),
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    Default::default(),
                );
            }
            self.rt.DrawText(
                &w,
                fmt,
                &r2d(rect),
                self.solid(color),
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                Default::default(),
            );
        }
    }

    /// Draws numeric readouts (timecodes, percentages, speed, resolution) with OpenType `tnum`
    /// tabular figures so digits never jitter horizontally during playback.
    fn draw_text_tabular(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        rect: RectF,
        color: D2D1_COLOR_F,
    ) {
        if text.is_empty() || color.a <= 0.01 {
            return;
        }
        let w = to_wide_slice(text);
        unsafe {
            if let Ok(layout) = self.res.dwrite.CreateTextLayout(&w, fmt, rect.w.max(1.0), rect.h.max(1.0)) {
                if let Some(typo) = self.res.tabular_typo.as_ref() {
                    let _ = layout.SetTypography(
                        typo,
                        DWRITE_TEXT_RANGE {
                            startPosition: 0,
                            length: w.len() as u32,
                        },
                    );
                }
                if self.is_liquid() && color.a >= 0.45 && (color.r + color.g + color.b) > 1.65 {
                    self.rt.DrawTextLayout(
                        pt(rect.x, rect.y + 0.9),
                        &layout,
                        self.solid(rgba(0.0, 0.0, 0.0, 0.45 * color.a)),
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    );
                }
                self.rt.DrawTextLayout(
                    pt(rect.x, rect.y),
                    &layout,
                    self.solid(color),
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
                return;
            }
        }
        self.draw_text(text, fmt, rect, color);
    }

    /// Draws an icon with a razor-subtle optical drop shadow in `LiquidGlass` mode so white glyphs
    /// stay crisp even over pure-white video frames without darkening the glass panel.
    fn shadowed<F>(&self, color: D2D1_COLOR_F, f: F)
    where
        F: Fn(f32, D2D1_COLOR_F),
    {
        if self.is_liquid() && color.a >= 0.40 && (color.r + color.g + color.b) > 1.50 {
            f(0.85, rgba(0.0, 0.0, 0.0, 0.36 * color.a));
        }
        f(0.0, color);
    }

    /// Draws an image clipped cleanly to a rounded rect, properly dropping the COM
    /// geometry mask via `ManuallyDrop::drop` immediately after `PopLayer` (zero leaks!).
    fn draw_rounded_image(
        &self,
        cache: &mut Option<CachedBitmap>,
        img: &DecodedImage,
        rect: RectF,
        radius: f32,
    ) {
        self.draw_rounded_image_crossfade(cache, Some(img), None, rect, radius, 1.0);
    }

    fn draw_rounded_image_crossfade(
        &self,
        cache: &mut Option<CachedBitmap>,
        current: Option<&DecodedImage>,
        prev: Option<&DecodedImage>,
        rect: RectF,
        radius: f32,
        xfade_t: f32,
    ) {
        let t = xfade_t.clamp(0.0, 1.0);
        let cur_bmp = current.and_then(|im| self.get_or_upload_bitmap(cache, im));
        let prev_bmp = if t < 0.995 {
            prev.and_then(|im| self.get_or_upload_prev_bitmap(cache, im))
        } else {
            if let Some(c) = cache.as_mut() {
                c.prev = None;
            }
            None
        };
        if cur_bmp.is_none() && prev_bmp.is_none() {
            return;
        }
        unsafe {
            if let Ok(geo) = self.res.d2d.CreateRoundedRectangleGeometry(&rr(rect, radius)) {
                let mut lp = D2D1_LAYER_PARAMETERS {
                    contentBounds: r2d(rect),
                    geometricMask: ManuallyDrop::new(Some(geo.into())),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: Matrix3x2::identity(),
                    opacity: 1.0,
                    opacityBrush: ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS_NONE,
                };
                self.rt.PushLayer(&lp, None);
                if let Some(pbmp) = prev_bmp.as_ref() {
                    let prev_alpha = if cur_bmp.is_some() { 1.0 } else { (1.0 - t).clamp(0.0, 1.0) };
                    if prev_alpha > 0.005 {
                        self.rt.DrawBitmap(
                            pbmp,
                            Some(&r2d(rect)),
                            prev_alpha,
                            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                            None,
                        );
                    }
                }
                if let Some(cbmp) = cur_bmp.as_ref() {
                    let cur_alpha = if prev_bmp.is_some() || t < 0.995 { t } else { 1.0 };
                    if cur_alpha > 0.005 {
                        self.rt.DrawBitmap(
                            cbmp,
                            Some(&r2d(rect)),
                            cur_alpha,
                            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                            None,
                        );
                    }
                }
                self.rt.PopLayer();
                // Explicitly release COM mask reference!
                ManuallyDrop::drop(&mut lp.geometricMask);
                ManuallyDrop::drop(&mut lp.opacityBrush);
            }
        }
    }

    fn upload_d2d_bitmap(&self, img: &DecodedImage) -> Option<ID2D1Bitmap> {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        unsafe {
            self.rt
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: img.width,
                        height: img.height,
                    },
                    Some(img.pbgra.as_ptr() as *const c_void),
                    img.width * 4,
                    &props,
                )
                .ok()
        }
    }

    fn get_or_upload_bitmap(
        &self,
        cache: &mut Option<CachedBitmap>,
        img: &DecodedImage,
    ) -> Option<ID2D1Bitmap> {
        if let Some(c) = cache.as_ref() {
            if c.image_id == img.id {
                return Some(c.bitmap.clone());
            }
        }
        let bmp = self.upload_d2d_bitmap(img)?;
        let prev = cache.take().map(|old| (old.image_id, old.bitmap));
        *cache = Some(CachedBitmap {
            image_id: img.id,
            bitmap: bmp.clone(),
            prev,
        });
        Some(bmp)
    }

    fn get_or_upload_prev_bitmap(
        &self,
        cache: &mut Option<CachedBitmap>,
        img: &DecodedImage,
    ) -> Option<ID2D1Bitmap> {
        if let Some(c) = cache.as_ref() {
            if let Some((pid, pbmp)) = c.prev.as_ref() {
                if *pid == img.id {
                    return Some(pbmp.clone());
                }
            }
            if c.image_id == img.id {
                return Some(c.bitmap.clone());
            }
        }
        let bmp = self.upload_d2d_bitmap(img)?;
        if let Some(c) = cache.as_mut() {
            c.prev = Some((img.id, bmp.clone()));
        }
        Some(bmp)
    }

    // =========================================================================
    // 1. EMPTY / DROP LANDING SCREEN (Apple Two-Layer opaque canvas + floating glass cards)
    // =========================================================================
    pub fn draw_empty_window(
        &self,
        w: f32,
        h: f32,
        _maximized: bool,
        cfg: &AppConfig,
        hovered: Option<&HitId>,
        hits: &mut Vec<HitBox>,
    ) {
        hits.clear();
        let lay = compute_empty_layout(w, h);
        let chrome_rad = lay.chrome_pill.h * 0.5;

        // Software fallback only when GPU Layer 0 was not blitted (preserves animated gradient even in Solid theme!)
        if !self.layer0_blitted {
            unsafe {
                let bg_c = if cfg.empty_bg == EmptyBgStyle::SolidDark {
                    if self.is_liquid() {
                        rgba(0.047, 0.059, 0.086, 1.0)
                    } else {
                        rgba(0.055, 0.063, 0.082, 1.0)
                    }
                } else if self.is_liquid() {
                    rgba(0.035, 0.047, 0.078, 1.0)
                } else {
                    rgba(0.043, 0.051, 0.071, 1.0)
                };
                self.rt.FillRectangle(&r2d(RectF::new(0.0, 0.0, w, h)), self.solid(bg_c));
            }
        }
        if !self.shader_glass_rendered {
            self.draw_liquid_glass_chrome(lay.chrome_pill, chrome_rad, cfg.glass_style);
            self.draw_glass_surface(lay.drop_card, lay.drop_radius, cfg.glass_style, GlassSurface::Window);
        }

        // Top-right floating glass chrome pill (exact Apple concentric capsule)
        let btn_w = 32.0;
        let btn_h = lay.chrome_pill.h - 8.0;
        let btn_rad = btn_h * 0.5;
        let gap = 4.0;
        let btns = [
            (HitId::BtnPin, cfg.always_on_top, false),
            (HitId::BtnSettings, false, false),
            (HitId::BtnMinimize, false, false),
            (HitId::BtnMaximize, _maximized, false),
            (HitId::BtnClose, false, true),
        ];
        let total_w = btns.len() as f32 * btn_w + (btns.len() - 1) as f32 * gap;
        let x0 = lay.chrome_pill.x + (lay.chrome_pill.w - total_w) * 0.5;
        let btn_y = lay.chrome_pill.y + 4.0;
        for (i, (id, active, danger)) in btns.into_iter().enumerate() {
            let r = RectF::new(x0 + i as f32 * (btn_w + gap), btn_y, btn_w, btn_h);
            let is_hov = hovered == Some(&id);
            self.draw_button_bg(r, btn_rad, is_hov, active, false, danger, false);
            let ic = if danger && is_hov {
                rgba(1.0, 1.0, 1.0, 0.98)
            } else if active {
                self.active_tint_color()
            } else {
                rgba(0.95, 0.97, 1.0, 0.90)
            };
            self.draw_chrome_icon(&id, r.x + r.w * 0.5, r.y + r.h * 0.5, _maximized, ic);
            hits.push(HitBox { id, rect: r });
        }

        // Quiet wordmark + version top-left directly over opaque studio Layer 0 (aligned with 14 DIP chrome margin)
        let wm_txt = format!("SimplePlayer  v{}", CURRENT_VERSION);
        self.draw_text(
            &wm_txt,
            &self.res.fmt_body_med,
            RectF::new(16.0, 12.0, (lay.chrome_pill.x - 28.0).clamp(90.0, 220.0), 36.0),
            rgba(0.92, 0.95, 1.0, 0.78),
        );

        // Floating center drop card contents
        let card = lay.drop_card;
        let cx = card.x + card.w * 0.5;
        let mut y = card.y + if lay.compact { 18.0 } else { 24.0 };

        if !lay.compact {
            let emblem = RectF::new(cx - 26.0, y, 52.0, 52.0);
            self.draw_button_bg(emblem, 15.0, false, true, false, false, false);
            if self.is_liquid() {
                unsafe {
                    let stops = [
                        D2D1_GRADIENT_STOP { position: 0.0, color: rgba(1.0, 1.0, 1.0, 0.0) },
                        D2D1_GRADIENT_STOP { position: 0.5, color: rgba(1.0, 1.0, 1.0, 0.72) },
                        D2D1_GRADIENT_STOP { position: 1.0, color: rgba(1.0, 1.0, 1.0, 0.0) },
                    ];
                    if let Some(sp) = self.linear_grad(pt(emblem.x + 10.0, emblem.y + 1.2), pt(emblem.right() - 10.0, emblem.y + 1.2), &stops) {
                        self.rt.DrawLine(pt(emblem.x + 10.0, emblem.y + 1.2), pt(emblem.right() - 10.0, emblem.y + 1.2), &sp, 1.0, None);
                    }
                }
            }
            self.draw_icon_play(cx + 2.0, emblem.y + 26.0, 9.5, rgba(0.98, 0.99, 1.0, 0.96));
            y += 66.0;
        }

        let lang = cfg.ui_language;
        self.draw_text(
            tr(lang, "ここにファイルをドロップ", "Drop files here"),
            &self.res.fmt_title_center,
            RectF::new(card.x + 16.0, y, (card.w - 32.0).max(120.0), 24.0),
            rgba(0.98, 0.99, 1.0, 0.96),
        );
        y += 26.0;
        self.draw_text(
            tr(lang, "動画・音声・画像に対応", "Video, audio, and images"),
            &self.res.fmt_small_center,
            RectF::new(card.x + 16.0, y, (card.w - 32.0).max(120.0), 20.0),
            rgba(0.84, 0.88, 0.94, 0.80),
        );
        y += if lay.compact { 28.0 } else { 30.0 };

        let btn = RectF::new(cx - 76.0, y, 152.0, 34.0);
        self.draw_button_bg(btn, 17.0, hovered == Some(&HitId::BtnOpenFile), false, true, false, false);
        self.draw_text(tr(lang, "ファイルを開く", "Open File"), &self.res.fmt_small_center, btn, self.primary_btn_text_color());
        hits.push(HitBox { id: HitId::BtnOpenFile, rect: btn });

        let open_hint = cfg
            .keys
            .get(&Action::OpenFile)
            .map(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("");
        if !open_hint.is_empty() && btn.bottom() + 24.0 <= card.bottom() {
            self.draw_text(
                open_hint,
                &self.res.fmt_small_center,
                RectF::new(cx - 64.0, btn.bottom() + 8.0, 128.0, 16.0),
                rgba(0.82, 0.86, 0.94, 0.64),
            );
        }
    }

    // =========================================================================
    // 2. FLOATING TOP PILLS (Title pill + Chrome pill — separate glass capsules)
    // =========================================================================
    pub fn draw_top_title_pill(
        &self,
        w: f32,
        h: f32,
        title: &str,
        _playlist_pos: &str,
        style: GlassStyle,
    ) {
        let r = RectF::new(0.0, 0.0, w, h);
        self.draw_liquid_glass_chrome(r, h * 0.5, style);
        self.draw_text(
            title,
            &self.res.fmt_body_med,
            RectF::new(16.0, 0.0, (w - 32.0).max(20.0), h),
            self.ink_primary(),
        );
    }

    pub fn draw_top_playlist_pill(
        &self,
        w: f32,
        h: f32,
        pos_str: &str,
        open: bool,
        hovered: bool,
        style: GlassStyle,
        hits: &mut Vec<HitBox>,
    ) {
        hits.clear();
        let r = RectF::new(0.0, 0.0, w, h);
        self.draw_liquid_glass_chrome(r, h * 0.5, style);
        let pad = 4.0;
        let inner = RectF::new(pad, pad, (w - pad * 2.0).max(16.0), (h - pad * 2.0).max(16.0));
        if open || hovered {
            self.draw_button_bg(inner, inner.h * 0.5, hovered, open, false, false, false);
        }
        let col = if open { self.active_tint_color() } else { self.ink_primary() };
        self.draw_text_tabular(
            pos_str,
            &self.res.fmt_small_center,
            RectF::new(inner.x + 4.0, inner.y, (inner.w - 20.0).max(24.0), inner.h),
            col,
        );
        self.draw_icon_chevron_down(w - 15.0, h * 0.5 + 0.5, col);
        hits.push(HitBox { id: HitId::BtnPlaylist, rect: r });
    }

    pub fn draw_top_info_pill(
        &self,
        w: f32,
        h: f32,
        open: bool,
        hovered: bool,
        style: GlassStyle,
        hits: &mut Vec<HitBox>,
    ) {
        hits.clear();
        let r = RectF::new(0.0, 0.0, w, h);
        self.draw_liquid_glass_chrome(r, h * 0.5, style);
        let pad = 4.0;
        let inner = RectF::new(pad, pad, (w - pad * 2.0).max(16.0), (h - pad * 2.0).max(16.0));
        if open || hovered {
            self.draw_button_bg(inner, inner.h * 0.5, hovered, open, false, false, false);
        }
        let col = if open { self.active_tint_color() } else { self.ink_primary() };
        self.draw_icon_info(w * 0.5, h * 0.5, col);
        hits.push(HitBox { id: HitId::BtnMediaInfo, rect: r });
    }

    pub fn draw_top_chrome_pill(
        &self,
        w: f32,
        h: f32,
        always_on_top: bool,
        settings_open: bool,
        maximized: bool,
        style: GlassStyle,
        hovered: Option<&HitId>,
        hits: &mut Vec<HitBox>,
    ) {
        self.draw_top_chrome_pill_ex(w, h, None, always_on_top, settings_open, maximized, style, hovered, hits);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_top_chrome_pill_ex(
        &self,
        w: f32,
        h: f32,
        pip_state: Option<bool>,
        always_on_top: bool,
        settings_open: bool,
        maximized: bool,
        style: GlassStyle,
        hovered: Option<&HitId>,
        hits: &mut Vec<HitBox>,
    ) {
        hits.clear();
        let r = RectF::new(0.0, 0.0, w, h);
        self.draw_liquid_glass_chrome(r, h * 0.5, style);

        let pad_y = 4.0;
        let btn_h = h - pad_y * 2.0;
        let btn_rad = btn_h * 0.5; // Exact Apple concentric capsule (outer 18 - pad 4 = 14)
        let btn_w = 32.0;
        let gap = 4.0;
        let mut btns: Vec<(HitId, bool, bool)> = Vec::with_capacity(6);
        if let Some(pip_active) = pip_state {
            btns.push((HitId::BtnPip, pip_active, false));
        }
        btns.push((HitId::BtnPin, always_on_top, false));
        btns.push((HitId::BtnSettings, settings_open, false));
        btns.push((HitId::BtnMinimize, false, false));
        btns.push((HitId::BtnMaximize, maximized, false));
        btns.push((HitId::BtnClose, false, true));
        let total_w = btns.len() as f32 * btn_w + (btns.len() - 1) as f32 * gap;
        let pad_x = ((w - total_w) * 0.5).max(4.0);
        for (i, (id, active, danger)) in btns.into_iter().enumerate() {
            let br = RectF::new(pad_x + i as f32 * (btn_w + gap), pad_y, btn_w, btn_h);
            let is_hov = hovered == Some(&id);
            self.draw_button_bg(br, btn_rad, is_hov, active, false, danger, false);
            let ic = if danger && is_hov {
                rgba(1.0, 1.0, 1.0, 0.98)
            } else if active {
                self.active_tint_color()
            } else {
                self.ink_primary()
            };
            self.draw_chrome_icon(&id, br.x + br.w * 0.5, br.y + br.h * 0.5, maximized, ic);
            hits.push(HitBox { id, rect: br });
        }
    }

    /// Translucent edge-ripple + animated triple-chevron seek accumulation overlay.
    pub fn draw_seek_ripple_overlay(&self, w: f32, h: f32, ripple: &SeekRippleState, t: f32) {
        if t >= 0.999 || w < 120.0 || h < 80.0 {
            return;
        }
        let forward = ripple.side >= 0;
        let t = t.clamp(0.0, 1.0);
        let env = if t < 0.14 {
            (t / 0.14).clamp(0.0, 1.0)
        } else {
            ((1.0 - t) / 0.86).clamp(0.0, 1.0).powf(1.25)
        };
        if env <= 0.01 {
            return;
        }

        // Translucent side crescent wash clipped to player bounds
        let wash_r = (w.min(h) * (0.34 + t * 0.24)).clamp(90.0, 320.0);
        let edge_x = if forward { w + wash_r * 0.34 } else { -wash_r * 0.34 };
        let cy = h * 0.5;
        unsafe {
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: pt(edge_x, cy),
                    radiusX: wash_r,
                    radiusY: wash_r * 1.15,
                },
                self.solid(rgba(1.0, 1.0, 1.0, 0.13 * env)),
            );
        }

        // Frosted glass indicator capsule with animated chevrons + accumulated seconds
        let pill_w = 104.0_f32;
        let pill_h = 56.0_f32;
        let px = if forward {
            let hi = (w - pill_w - 18.0).max(16.0);
            let lo = (w * 0.54).min(hi);
            (w * 0.80 - pill_w * 0.5).clamp(lo, hi)
        } else {
            let hi = (w * 0.46 - pill_w).max(18.0);
            let lo = 18.0_f32.min(hi);
            (w * 0.20 - pill_w * 0.5).clamp(lo, hi)
        };
        let py = (cy - pill_h * 0.5).clamp(16.0, (h - pill_h - 16.0).max(16.0));
        let pill = RectF::new(px, py, pill_w, pill_h);
        unsafe {
            self.rt.FillRoundedRectangle(
                &rr(pill, 18.0),
                self.solid(rgba(0.06, 0.08, 0.13, 0.68 * env)),
            );
            self.rt.DrawRoundedRectangle(
                &rr(pill, 18.0),
                self.solid(rgba(1.0, 1.0, 1.0, 0.26 * env)),
                1.0,
                None,
            );
        }

        // Sequential 3-chevron animation
        let dir = if forward { 1.0_f32 } else { -1.0_f32 };
        let chev_y = pill.y + 20.0;
        let chev_cx = pill.x + pill.w * 0.5;
        let wave_phase = (t * 2.4).fract();
        for idx in 0..3 {
            let order = if forward { idx } else { 2 - idx };
            let dist = ((wave_phase - order as f32 * 0.26).rem_euclid(1.0) * 2.0 - 0.5).abs();
            let pulse = (1.0 - dist * 1.4).clamp(0.32, 1.0);
            let cx = chev_cx + (idx as f32 - 1.0) * 11.0;
            let col = rgba(0.98, 0.99, 1.0, pulse * env);
            unsafe {
                let b = self.solid(col);
                let s = &self.res.stroke_round;
                self.rt.DrawLine(pt(cx - 3.5 * dir, chev_y - 5.2), pt(cx + 2.5 * dir, chev_y), b, 2.0, s);
                self.rt.DrawLine(pt(cx + 2.5 * dir, chev_y), pt(cx - 3.5 * dir, chev_y + 5.2), b, 2.0, s);
            }
        }

        let secs = ripple.acc_sec;
        let lbl = if secs >= 0 { format!("+{}s", secs) } else { format!("{}s", secs) };
        self.draw_text_tabular(
            &lbl,
            &self.res.fmt_small_center,
            RectF::new(pill.x + 8.0, pill.y + 30.0, pill.w - 16.0, 20.0),
            rgba(0.98, 0.99, 1.0, 0.96 * env),
        );
    }

    /// Top glass pill indicator while Hold-to-Speedup (e.g. 2.0x) is actively engaged.
    pub fn draw_hold_speed_badge(&self, w: f32, top_y: f32, rate: f64, alpha: f32) {
        let a = alpha.clamp(0.0, 1.0);
        if a <= 0.01 || w < 140.0 {
            return;
        }
        let txt = format!("» {:.1}x", rate);
        let pill_w = (self.res.measure_text_width_tabular(&txt, &self.res.fmt_small_center) + 28.0).clamp(80.0, 132.0);
        let pill_h = 28.0_f32;
        let scale = lerp_f(0.92, 1.0, a);
        let sw = pill_w * scale;
        let sh = pill_h * scale;
        let r = RectF::new((w - sw) * 0.5, top_y + (pill_h - sh) * 0.5, sw, sh);
        unsafe {
            self.rt.FillRoundedRectangle(
                &rr(r, sh * 0.5),
                self.solid(rgba(0.05, 0.08, 0.14, 0.78 * a)),
            );
            self.rt.DrawRoundedRectangle(
                &rr(r, sh * 0.5),
                self.solid(self.accent_hi(0.68 * a)),
                1.1,
                None,
            );
        }
        self.draw_text_tabular(
            &txt,
            &self.res.fmt_small_center,
            r,
            rgba(0.98, 0.99, 1.0, 0.98 * a),
        );
    }

    /// Floating fine-scrub precision pill (`1/2x` / `1/4x`) positioned cleanly outside the control bar
    /// so it never overlaps the seekbar track or knob in horizontal, vertical, or audio layouts.
    pub fn draw_fine_scrub_badge(
        &self,
        bar_rect: RectF,
        seek_bar_rect: RectF,
        frac: f32,
        scale: f32,
        bar_pos: ControlBarPosition,
        canvas_w: f32,
        canvas_h: f32,
    ) {
        if scale >= 0.99 || canvas_w < 120.0 || canvas_h < 80.0 {
            return;
        }
        let badge = if scale <= 0.30 { "1/4x" } else { "1/2x" };
        let bw = 44.0_f32;
        let bh = 20.0_f32;
        let f = frac.clamp(0.0, 1.0);
        let br = match bar_pos {
            ControlBarPosition::Bottom => {
                let kx = seek_bar_rect.x + seek_bar_rect.w * f;
                let max_x = (seek_bar_rect.right() - bw).max(seek_bar_rect.x);
                let bx = (kx - bw * 0.5).clamp(seek_bar_rect.x, max_x);
                let by = (bar_rect.y - bh - 8.0).max(6.0);
                RectF::new(bx, by, bw, bh)
            }
            ControlBarPosition::Top => {
                let kx = seek_bar_rect.x + seek_bar_rect.w * f;
                let max_x = (seek_bar_rect.right() - bw).max(seek_bar_rect.x);
                let bx = (kx - bw * 0.5).clamp(seek_bar_rect.x, max_x);
                let by = (bar_rect.bottom() + 8.0).min((canvas_h - bh - 6.0).max(6.0));
                RectF::new(bx, by, bw, bh)
            }
            ControlBarPosition::Left => {
                let ky = seek_bar_rect.y + seek_bar_rect.h * f;
                let max_y = (seek_bar_rect.bottom() - bh).max(seek_bar_rect.y);
                let by = (ky - bh * 0.5).clamp(seek_bar_rect.y, max_y);
                let bx = (bar_rect.right() + 8.0).min((canvas_w - bw - 6.0).max(6.0));
                RectF::new(bx, by, bw, bh)
            }
            ControlBarPosition::Right => {
                let ky = seek_bar_rect.y + seek_bar_rect.h * f;
                let max_y = (seek_bar_rect.bottom() - bh).max(seek_bar_rect.y);
                let by = (ky - bh * 0.5).clamp(seek_bar_rect.y, max_y);
                let bx = (bar_rect.x - bw - 8.0).max(6.0);
                RectF::new(bx, by, bw, bh)
            }
        };
        unsafe {
            self.rt.FillRoundedRectangle(
                &rr(br, bh * 0.5),
                self.solid(rgba(0.05, 0.08, 0.14, 0.84)),
            );
            self.rt.DrawRoundedRectangle(
                &rr(br, bh * 0.5),
                self.solid(self.accent_hi(0.76)),
                1.0,
                None,
            );
        }
        self.draw_text_tabular(badge, &self.res.fmt_small_center, br, rgba(0.98, 0.99, 1.0, 0.98));
    }

    // =========================================================================
    // 3. FLOATING BOTTOM VIDEO CAPSULE (Responsive down to 320 DIP, zero overlap)
    fn draw_wavy_progress(&self, tr: RectF, fw: f32, wave_amp: f32, phase: f32, color: D2D1_COLOR_F) {
        if fw <= 1.0 {
            return;
        }
        if wave_amp <= 0.02 || fw < 10.0 {
            unsafe {
                self.rt.FillRoundedRectangle(&rr(RectF::new(tr.x, tr.y, fw, tr.h), tr.h * 0.5), self.solid(color));
            }
            return;
        }
        let cy = tr.y + tr.h * 0.5;
        let max_amp = (2.6 * wave_amp).clamp(0.0, 3.0);
        let wavelength = 18.0_f32;
        let step = 3.0_f32;
        let Ok(geo) = (unsafe { self.res.d2d.CreatePathGeometry() }) else { return };
        let Ok(sink) = (unsafe { geo.Open() }) else { return };
        unsafe {
            sink.BeginFigure(pt(tr.x, cy), D2D1_FIGURE_BEGIN_HOLLOW);
            let mut dx = step;
            while dx < fw {
                let edge_fade = (dx / 8.0).min(1.0).min(((fw - dx) / 8.0).max(0.0));
                let y = cy + (dx * std::f32::consts::TAU / wavelength - phase).sin() * max_amp * edge_fade;
                sink.AddLine(pt(tr.x + dx, y));
                dx += step;
            }
            sink.AddLine(pt(tr.x + fw, cy));
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            self.rt.DrawGeometry(&geo, self.solid(color), tr.h.max(2.6), &self.res.stroke_round);
        }
    }

    fn draw_wavy_progress_vertical(&self, tr: RectF, fh: f32, wave_amp: f32, phase: f32, color: D2D1_COLOR_F) {
        if fh <= 1.0 {
            return;
        }
        if wave_amp <= 0.02 || fh < 10.0 {
            unsafe {
                self.rt.FillRoundedRectangle(&rr(RectF::new(tr.x, tr.y, tr.w, fh), tr.w * 0.5), self.solid(color));
            }
            return;
        }
        let cx = tr.x + tr.w * 0.5;
        let max_amp = (2.6 * wave_amp).clamp(0.0, 3.0);
        let wavelength = 18.0_f32;
        let step = 3.0_f32;
        let Ok(geo) = (unsafe { self.res.d2d.CreatePathGeometry() }) else { return };
        let Ok(sink) = (unsafe { geo.Open() }) else { return };
        unsafe {
            sink.BeginFigure(pt(cx, tr.y), D2D1_FIGURE_BEGIN_HOLLOW);
            let mut dy = step;
            while dy < fh {
                let edge_fade = (dy / 8.0).min(1.0).min(((fh - dy) / 8.0).max(0.0));
                let x = cx + (dy * std::f32::consts::TAU / wavelength - phase).sin() * max_amp * edge_fade;
                sink.AddLine(pt(x, tr.y + dy));
                dy += step;
            }
            sink.AddLine(pt(cx, tr.y + fh));
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            self.rt.DrawGeometry(&geo, self.solid(color), tr.w.max(2.6), &self.res.stroke_round);
        }
    }

    // =========================================================================
    // 3. FLOATING VIDEO BOTTOM CAPSULE (Adaptive Customizable Element Order)
    // =========================================================================
    pub fn draw_video_bottom_capsule(
        &self,
        w: f32,
        h: f32,
        playback: &PlaybackState,
        cfg: &AppConfig,
        fullscreen: bool,
        has_prev: bool,
        has_next: bool,
        ui: &mut UiState,
    ) {
        ui.hits_bottom.clear();
        ui.volume_bar_rect = RectF::default();
        let bar = RectF::new(0.0, 0.0, w, h);
        self.draw_liquid_glass_chrome(bar, 22.0, cfg.glass_style);

        let pad_x = 18.0;
        let seek_hit = RectF::new(pad_x, 8.0, (w - pad_x * 2.0).max(40.0), 16.0);
        ui.seek_bar_rect = seek_hit;
        ui.hits_bottom.push(HitBox { id: HitId::SeekBar, rect: seek_hit });

        let seek_hov = ui.hovered_bottom == Some(HitId::SeekBar) || ui.dragging_seek;
        let seek_t = self
            .anim
            .map(|a| a.seek_hover_t.value)
            .unwrap_or(if seek_hov { 1.0 } else { 0.0 });
        let track_h = lerp_f(4.0, 6.4, seek_t);
        let track_y = seek_hit.y + (seek_hit.h - track_h) * 0.5;
        let tr = RectF::new(seek_hit.x, track_y, seek_hit.w, track_h);
        unsafe {
            let track_col = if self.is_liquid() {
                lerp_col(rgba(1.0, 1.0, 1.0, 0.28), rgba(0.06, 0.08, 0.14, 0.22), self.light_factor())
            } else {
                rgba(1.0, 1.0, 1.0, 0.18)
            };
            if self.is_liquid() && self.light_factor() < 0.5 {
                self.rt.FillRoundedRectangle(
                    &rr(RectF::new(tr.x, tr.y + 0.8, tr.w, tr.h), track_h * 0.5),
                    self.solid(rgba(0.0, 0.0, 0.0, 0.20 * (1.0 - self.light_factor()))),
                );
            }
            self.rt.FillRoundedRectangle(&rr(tr, track_h * 0.5), self.solid(track_col));
        }

        let frac = if playback.duration > 0.01 {
            (playback.time_pos / playback.duration).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let kr_base = 3.6_f32.min(tr.w * 0.5);
        let knob_x = tr.x + kr_base + (tr.w - kr_base * 2.0).max(0.0) * frac;
        let fw = if frac >= 0.999 {
            tr.w
        } else if frac <= 0.001 {
            0.0
        } else {
            (knob_x - tr.x).clamp(0.0, tr.w)
        };
        if fw > 0.5 {
            let fill_col = if self.is_liquid() {
                lerp_col(rgba(1.0, 1.0, 1.0, 0.96), rgba(0.06, 0.08, 0.14, 0.88), self.light_factor())
            } else {
                self.accent_hi(0.96)
            };
            let (wave_amp, wave_phase) = if cfg.wavy_seekbar {
                self.anim.map(|a| (a.seek_wave_amp.value, a.seek_wave_phase)).unwrap_or((0.0, 0.0))
            } else {
                (0.0, 0.0)
            };
            if wave_amp > 0.02 || self.is_liquid() {
                self.draw_wavy_progress(tr, fw, wave_amp, wave_phase, fill_col);
            } else {
                let fill_r = RectF::new(tr.x, tr.y, fw, track_h);
                let stops = [
                    D2D1_GRADIENT_STOP { position: 0.0, color: self.accent_base(0.94) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: self.accent_hi(0.98) },
                ];
                unsafe {
                    if let Some(gb) = self.linear_grad(pt(fill_r.x, fill_r.y), pt(fill_r.right(), fill_r.y), &stops) {
                        self.rt.FillRoundedRectangle(&rr(fill_r, track_h * 0.5), &gb);
                    }
                }
            }
        }

        if ui.seek_hover.active {
            let hx = (seek_hit.x + seek_hit.w * ui.seek_hover.frac).clamp(seek_hit.x, seek_hit.right());
            let marker_col = lerp_col(rgba(1.0, 1.0, 1.0, 0.90), rgba(0.06, 0.08, 0.14, 0.78), self.light_factor());
            unsafe {
                self.rt.DrawLine(
                    pt(hx, track_y - 3.5),
                    pt(hx, track_y + track_h + 3.5),
                    self.solid(marker_col),
                    1.5,
                    &self.res.stroke_round,
                );
            }
        }

        let knob_r = lerp_f(3.8, 6.4, seek_t);
        unsafe {
            let knob_col = lerp_col(
                rgba(1.0, 1.0, 1.0, lerp_f(0.92, 1.0, seek_t)),
                rgba(0.06, 0.08, 0.14, 0.94),
                self.light_factor(),
            );
            if self.is_liquid() && self.light_factor() < 0.5 {
                self.rt.FillEllipse(
                    &D2D1_ELLIPSE { point: pt(knob_x, tr.y + track_h * 0.5 + 1.0), radiusX: knob_r + 0.6, radiusY: knob_r + 0.6 },
                    self.solid(rgba(0.0, 0.0, 0.0, 0.30 * (1.0 - self.light_factor()))),
                );
            }
            self.rt.FillEllipse(
                &D2D1_ELLIPSE { point: pt(knob_x, tr.y + track_h * 0.5), radiusX: knob_r, radiusY: knob_r },
                self.solid(knob_col),
            );
        }

        let row_y = 32.0;
        let bs = 32.0;
        let gap = 6.0;
        // Identical left & right inset (`pad_x`) so control row edges align pixel-for-pixel with the seekbar above.
        let inner_x = pad_x;
        let inner_w = (w - pad_x * 2.0).max(40.0);
        let vol_slider_w = if w >= 600.0 { 78.0 } else { 54.0 };
        let show_pct = w >= 540.0;
        let pct_gap = 4.0_f32;
        let pct_w = 34.0_f32;
        let skip_sec = cfg.edge_seek_sec.round() as i32;
        let full_time = format!("{} / {}", format_time(playback.time_pos), format_time(playback.duration));
        let full_time_w = self.res.measure_text_width_tabular(&full_time, &self.res.fmt_small) + 4.0;

        let placed = Self::layout_3zone_horizontal(
            &cfg.control_bar_items,
            inner_x,
            inner_w,
            gap,
            |item| match item {
                ControlBarItem::Prev
                | ControlBarItem::SeekBack
                | ControlBarItem::SeekForward
                | ControlBarItem::Next
                | ControlBarItem::Shuffle
                | ControlBarItem::Loop
                | ControlBarItem::Mute
                | ControlBarItem::Fullscreen => bs,
                ControlBarItem::PlayPause => 36.0,
                ControlBarItem::Speed => 46.0,
                ControlBarItem::Volume => vol_slider_w + if show_pct { pct_gap + pct_w } else { 0.0 },
                ControlBarItem::Time => full_time_w.clamp(60.0, 148.0),
            },
            &[
                ControlBarItem::Volume,
                ControlBarItem::Speed,
                ControlBarItem::Shuffle,
                ControlBarItem::Loop,
                ControlBarItem::SeekBack,
                ControlBarItem::SeekForward,
                ControlBarItem::Time,
            ],
            false,
        );

        for (_slot_idx, item, zone, x, iw) in placed {
            match item {
                ControlBarItem::Prev => {
                    let r = RectF::new(x, row_y, bs, bs);
                    self.draw_button_bg(r, 9.0, ui.hovered_bottom == Some(HitId::BtnPrev), false, false, false, false);
                    self.draw_icon_prev(r.x + 16.0, r.y + 16.0, if has_prev { self.ink_primary() } else { self.ink_disabled() });
                    ui.hits_bottom.push(HitBox { id: HitId::BtnPrev, rect: r });
                }
                ControlBarItem::SeekBack => {
                    let r = RectF::new(x, row_y, bs, bs);
                    self.draw_button_bg(r, 9.0, ui.hovered_bottom == Some(HitId::BtnSeekBack), false, false, false, false);
                    self.draw_icon_seek_back(r.x + 16.0, r.y + 16.0, skip_sec, self.ink_primary());
                    ui.hits_bottom.push(HitBox { id: HitId::BtnSeekBack, rect: r });
                }
                ControlBarItem::PlayPause => {
                    let pulse = self.anim.map(|a| a.play_pulse.value).unwrap_or(0.0);
                    let p_grow = (pulse * 2.4).clamp(-2.0, 3.0);
                    let r_play = RectF::new(x, row_y - 2.0, 36.0, 36.0);
                    let r_vis = RectF::new(r_play.x - p_grow * 0.5, r_play.y - p_grow * 0.5, r_play.w + p_grow, r_play.h + p_grow);
                    self.draw_button_bg(r_vis, r_vis.h * 0.5, ui.hovered_bottom == Some(HitId::BtnPlayPause), true, false, false, false);
                    if playback.paused || playback.eof_reached {
                        self.draw_icon_play(r_play.x + 19.0, r_play.y + 18.0, 7.5 + p_grow * 0.25, self.ink_primary());
                    } else {
                        self.draw_icon_pause(r_play.x + 18.0, r_play.y + 18.0, self.ink_primary());
                    }
                    ui.hits_bottom.push(HitBox { id: HitId::BtnPlayPause, rect: r_play });
                }
                ControlBarItem::SeekForward => {
                    let r = RectF::new(x, row_y, bs, bs);
                    self.draw_button_bg(r, 9.0, ui.hovered_bottom == Some(HitId::BtnSeekForward), false, false, false, false);
                    self.draw_icon_seek_forward(r.x + 16.0, r.y + 16.0, skip_sec, self.ink_primary());
                    ui.hits_bottom.push(HitBox { id: HitId::BtnSeekForward, rect: r });
                }
                ControlBarItem::Next => {
                    let r = RectF::new(x, row_y, bs, bs);
                    self.draw_button_bg(r, 9.0, ui.hovered_bottom == Some(HitId::BtnNext), false, false, false, false);
                    self.draw_icon_next(r.x + 16.0, r.y + 16.0, if has_next { self.ink_primary() } else { self.ink_disabled() });
                    ui.hits_bottom.push(HitBox { id: HitId::BtnNext, rect: r });
                }
                ControlBarItem::Time => {
                    let txt = if full_time_w <= iw + 4.0 {
                        full_time.clone()
                    } else {
                        format_time(playback.time_pos)
                    };
                    let fmt = match zone {
                        ControlBarZone::Left => &self.res.fmt_small,
                        ControlBarZone::Center => &self.res.fmt_small_center,
                        ControlBarZone::Right => &self.res.fmt_small_right,
                    };
                    self.draw_text_tabular(&txt, fmt, RectF::new(x, row_y, iw, bs), self.ink_secondary());
                }
                ControlBarItem::Shuffle => {
                    let r = RectF::new(x, row_y, bs, bs);
                    self.draw_button_bg(r, 9.0, ui.hovered_bottom == Some(HitId::BtnShuffle), cfg.shuffle, false, false, false);
                    let sc = if cfg.shuffle { self.active_tint_color() } else { self.ink_secondary() };
                    self.draw_icon_shuffle(r.x + 16.0, r.y + 16.0, sc);
                    ui.hits_bottom.push(HitBox { id: HitId::BtnShuffle, rect: r });
                }
                ControlBarItem::Loop => {
                    let r = RectF::new(x, row_y, bs, bs);
                    let loop_on = cfg.loop_mode != LoopMode::Off;
                    self.draw_button_bg(r, 9.0, ui.hovered_bottom == Some(HitId::BtnLoop), loop_on, false, false, false);
                    let lc = if loop_on { self.active_tint_color() } else { self.ink_secondary() };
                    self.draw_icon_loop(r.x + 16.0, r.y + 16.0, cfg.loop_mode, lc);
                    ui.hits_bottom.push(HitBox { id: HitId::BtnLoop, rect: r });
                }
                ControlBarItem::Speed => {
                    let r = RectF::new(x, row_y + 2.0, iw, 28.0);
                    let spd_active = (playback.speed - 1.0).abs() > 0.01;
                    self.draw_button_bg(r, 8.0, ui.hovered_bottom == Some(HitId::BtnSpeed), spd_active, false, false, false);
                    let spd_txt = format!("{:.2}x", playback.speed).replace(".00x", "x").replace("0x", "x");
                    self.draw_text_tabular(&spd_txt, &self.res.fmt_small_center, r, if spd_active { self.active_tint_color() } else { self.ink_secondary() });
                    ui.hits_bottom.push(HitBox { id: HitId::BtnSpeed, rect: r });
                }
                ControlBarItem::Mute => {
                    let r = RectF::new(x, row_y, bs, bs);
                    self.draw_button_bg(r, 9.0, ui.hovered_bottom == Some(HitId::BtnMute), playback.muted, false, false, false);
                    self.draw_icon_volume(r.x + 16.0, r.y + 16.0, playback.volume, playback.muted, self.ink_primary());
                    ui.hits_bottom.push(HitBox { id: HitId::BtnMute, rect: r });
                }
                ControlBarItem::Volume => {
                    let slider_w = if show_pct {
                        (iw - pct_gap - pct_w).max(24.0)
                    } else {
                        iw
                    };
                    let r_vol = RectF::new(x, row_y + 6.0, slider_w, 20.0);
                    ui.volume_bar_rect = r_vol;
                    ui.hits_bottom.push(HitBox { id: HitId::VolumeBar, rect: r_vol });
                    let vh = ui.hovered_bottom == Some(HitId::VolumeBar) || ui.dragging_volume;
                    self.draw_volume_slider(r_vol, playback.volume, cfg.volume_max, playback.muted, vh);
                    if show_pct {
                        let col = if playback.muted {
                            self.ink_disabled()
                        } else if playback.volume > 100.5 {
                            if self.is_light_glass() { rgba(0.72, 0.42, 0.02, 0.96) } else { rgba(0.98, 0.82, 0.50, 0.96) }
                        } else {
                            self.ink_secondary()
                        };
                        self.draw_text_tabular(
                            &format!("{}%", playback.volume.round() as i32),
                            &self.res.fmt_small_right,
                            RectF::new(r_vol.right() + pct_gap, row_y, (x + iw - (r_vol.right() + pct_gap)).max(20.0), bs),
                            col,
                        );
                    }
                }
                ControlBarItem::Fullscreen => {
                    let r = RectF::new(x, row_y, bs, bs);
                    self.draw_button_bg(r, 9.0, ui.hovered_bottom == Some(HitId::BtnFullscreen), fullscreen, false, false, false);
                    self.draw_icon_fullscreen(r.x + 16.0, r.y + 16.0, fullscreen, self.ink_primary());
                    ui.hits_bottom.push(HitBox { id: HitId::BtnFullscreen, rect: r });
                }
            }
        }
    }

    fn layout_3zone_horizontal<F>(
        slots: &[ControlBarSlot],
        inner_x: f32,
        inner_w: f32,
        gap: f32,
        item_w: F,
        drop_order: &[ControlBarItem],
        include_hidden: bool,
    ) -> Vec<(usize, ControlBarItem, ControlBarZone, f32, f32)>
    where
        F: Fn(ControlBarItem) -> f32,
    {
        let mut active: Vec<(usize, ControlBarItem, ControlBarZone)> = slots
            .iter()
            .enumerate()
            .filter(|(_, s)| include_hidden || s.visible)
            .map(|(i, s)| (i, s.item, s.zone))
            .collect();

        let group_w = |list: &[(usize, ControlBarItem, ControlBarZone)], z: ControlBarZone| -> f32 {
            let mut sum = 0.0_f32;
            let mut cnt = 0usize;
            for &(_, it, iz) in list {
                if iz == z {
                    sum += item_w(it);
                    cnt += 1;
                }
            }
            if cnt == 0 { 0.0 } else { sum + gap * (cnt - 1) as f32 }
        };
        let total_needed = |list: &[(usize, ControlBarItem, ControlBarZone)]| -> f32 {
            let lw = group_w(list, ControlBarZone::Left);
            let cw = group_w(list, ControlBarZone::Center);
            let rw = group_w(list, ControlBarZone::Right);
            let mut parts = 0usize;
            if lw > 0.0 { parts += 1; }
            if cw > 0.0 { parts += 1; }
            if rw > 0.0 { parts += 1; }
            lw + cw + rw + if parts > 1 { (parts - 1) as f32 * gap } else { 0.0 }
        };

        for &drop_cand in drop_order {
            if total_needed(&active) <= inner_w {
                break;
            }
            active.retain(|&(_, it, _)| it != drop_cand);
        }

        // If items still exceed `inner_w` (e.g. WYSIWYG preview with `drop_order = &[]` or narrow
        // custom layouts), compress gaps first and then proportionally scale item widths so zones
        // never overlap each other.
        let count_zone = |z: ControlBarZone| -> usize {
            active.iter().filter(|&&(_, _, iz)| iz == z).count()
        };
        let lc = count_zone(ControlBarZone::Left);
        let cc = count_zone(ControlBarZone::Center);
        let rc = count_zone(ControlBarZone::Right);
        let parts = (lc > 0) as usize + (cc > 0) as usize + (rc > 0) as usize;
        let total_gaps = lc.saturating_sub(1)
            + cc.saturating_sub(1)
            + rc.saturating_sub(1)
            + parts.saturating_sub(1);
        let raw_widths_sum: f32 = active.iter().map(|&(_, it, _)| item_w(it)).sum();

        let mut eff_gap = gap;
        let mut width_scale = 1.0_f32;
        if total_gaps > 0 && raw_widths_sum + total_gaps as f32 * eff_gap > inner_w {
            let avail_for_gaps = (inner_w - raw_widths_sum).max(0.0);
            eff_gap = (avail_for_gaps / total_gaps as f32).clamp(1.5, gap);
        }
        let needed_after_gap = raw_widths_sum + total_gaps as f32 * eff_gap;
        if needed_after_gap > inner_w && raw_widths_sum > 1.0 {
            let avail_for_items = (inner_w - total_gaps as f32 * eff_gap).max(1.0);
            width_scale = (avail_for_items / raw_widths_sum).min(1.0);
        }

        let scaled_w = |it: ControlBarItem| -> f32 { item_w(it) * width_scale };
        let scaled_group_w = |z: ControlBarZone| -> f32 {
            let mut sum = 0.0_f32;
            let mut cnt = 0usize;
            for &(_, it, iz) in &active {
                if iz == z {
                    sum += scaled_w(it);
                    cnt += 1;
                }
            }
            if cnt == 0 { 0.0 } else { sum + eff_gap * (cnt - 1) as f32 }
        };

        let lw = scaled_group_w(ControlBarZone::Left);
        let cw = scaled_group_w(ControlBarZone::Center);
        let rw = scaled_group_w(ControlBarZone::Right);

        let left_end = if lw > 0.0 { inner_x + lw + eff_gap } else { inner_x };
        let right_start = if rw > 0.0 {
            let min_rx = left_end + if cw > 0.0 { cw + eff_gap } else { 0.0 };
            (inner_x + inner_w - rw).max(min_rx)
        } else {
            inner_x + inner_w
        };
        let max_cx = if rw > 0.0 {
            (right_start - eff_gap - cw).max(left_end)
        } else {
            (right_start - cw).max(left_end)
        };
        let mut cx = (inner_x + (inner_w - cw) * 0.5).clamp(left_end, max_cx);
        let mut lx = inner_x;
        let mut rx = right_start;

        let mut out = Vec::with_capacity(active.len());
        for &(idx, it, z) in &active {
            let iw = scaled_w(it);
            let x = match z {
                ControlBarZone::Left => { let px = lx; lx += iw + eff_gap; px }
                ControlBarZone::Center => { let px = cx; cx += iw + eff_gap; px }
                ControlBarZone::Right => { let px = rx; rx += iw + eff_gap; px }
            };
            out.push((idx, it, z, x, iw));
        }
        out
    }

    // =========================================================================
    // 3b. FLOATING VERTICAL VIDEO CAPSULE (Left / Right docked glass rail)
    // =========================================================================
    pub fn draw_video_vertical_capsule(
        &self,
        w: f32,
        h: f32,
        playback: &PlaybackState,
        cfg: &AppConfig,
        fullscreen: bool,
        has_prev: bool,
        has_next: bool,
        ui: &mut UiState,
    ) {
        ui.hits_bottom.clear();
        ui.volume_bar_rect = RectF::default();
        let bar = RectF::new(0.0, 0.0, w, h);
        self.draw_liquid_glass_chrome(bar, 22.0, cfg.glass_style);

        let cx = w * 0.5;
        let pad_edge = 16.0;
        let gap = 5.0;
        let seek_pad = 8.0;
        let min_seek_h = if h >= 260.0 { 44.0 } else { 24.0 };
        let bs = 28.0;

        let item_height = |item: ControlBarItem| -> f32 {
            match item {
                ControlBarItem::PlayPause => 34.0,
                ControlBarItem::Prev
                | ControlBarItem::SeekBack
                | ControlBarItem::SeekForward
                | ControlBarItem::Next
                | ControlBarItem::Shuffle
                | ControlBarItem::Loop
                | ControlBarItem::Mute
                | ControlBarItem::Fullscreen => bs,
                ControlBarItem::Time => 18.0,
                ControlBarItem::Speed => 24.0,
                ControlBarItem::Volume => 74.0, // 52 slider + 2 gap + 16 pct + 4 bottom clearance
            }
        };
        let skip_sec = cfg.edge_seek_sec.round() as i32;

        let mut visible: Vec<(ControlBarItem, ControlBarZone)> = cfg
            .control_bar_items
            .iter()
            .filter(|s| s.visible)
            .map(|s| (s.item, s.zone))
            .collect();

        let total_items_h = |list: &[(ControlBarItem, ControlBarZone)]| -> f32 {
            let sum: f32 = list.iter().map(|&(it, _)| item_height(it)).sum();
            sum + gap * list.len().saturating_sub(1) as f32
        };
        let avail_items_h = (h - pad_edge * 2.0 - seek_pad * 2.0 - min_seek_h).max(0.0);
        for drop_cand in [
            ControlBarItem::Volume,
            ControlBarItem::Speed,
            ControlBarItem::Shuffle,
            ControlBarItem::Loop,
            ControlBarItem::SeekBack,
            ControlBarItem::SeekForward,
            ControlBarItem::Time,
            ControlBarItem::Fullscreen,
            ControlBarItem::Prev,
            ControlBarItem::Next,
        ] {
            if total_items_h(&visible) <= avail_items_h {
                break;
            }
            visible.retain(|&(it, _)| it != drop_cand);
        }

        let top_items: Vec<ControlBarItem> = visible
            .iter()
            .filter(|&&(_, z)| z != ControlBarZone::Right)
            .map(|&(it, _)| it)
            .collect();
        let bot_items: Vec<ControlBarItem> = visible
            .iter()
            .filter(|&&(_, z)| z == ControlBarZone::Right)
            .map(|&(it, _)| it)
            .collect();

        let draw_vert_item = |item: ControlBarItem, y: f32, ui: &mut UiState| {
            match item {
                ControlBarItem::PlayPause => {
                    let pulse = self.anim.map(|a| a.play_pulse.value).unwrap_or(0.0);
                    let p_grow = (pulse * 2.2).clamp(-1.8, 2.8);
                    let r_play = RectF::new(cx - 17.0, y, 34.0, 34.0);
                    let r_play_vis = RectF::new(
                        r_play.x - p_grow * 0.5,
                        r_play.y - p_grow * 0.5,
                        r_play.w + p_grow,
                        r_play.h + p_grow,
                    );
                    self.draw_button_bg(r_play_vis, r_play_vis.h * 0.5, ui.hovered_bottom == Some(HitId::BtnPlayPause), true, false, false, false);
                    if playback.paused || playback.eof_reached {
                        self.draw_icon_play(cx + 1.5, r_play.y + 17.0, 7.0 + p_grow * 0.22, self.ink_primary());
                    } else {
                        self.draw_icon_pause(cx, r_play.y + 17.0, self.ink_primary());
                    }
                    ui.hits_bottom.push(HitBox { id: HitId::BtnPlayPause, rect: r_play });
                }
                ControlBarItem::Prev => {
                    let r = RectF::new(cx - bs * 0.5, y, bs, bs);
                    self.draw_button_bg(r, 8.0, ui.hovered_bottom == Some(HitId::BtnPrev), false, false, false, false);
                    self.draw_icon_prev(cx, r.y + bs * 0.5, if has_prev { self.ink_primary() } else { self.ink_disabled() });
                    ui.hits_bottom.push(HitBox { id: HitId::BtnPrev, rect: r });
                }
                ControlBarItem::SeekBack => {
                    let r = RectF::new(cx - bs * 0.5, y, bs, bs);
                    self.draw_button_bg(r, 8.0, ui.hovered_bottom == Some(HitId::BtnSeekBack), false, false, false, false);
                    self.draw_icon_seek_back(cx, r.y + bs * 0.5, skip_sec, self.ink_primary());
                    ui.hits_bottom.push(HitBox { id: HitId::BtnSeekBack, rect: r });
                }
                ControlBarItem::SeekForward => {
                    let r = RectF::new(cx - bs * 0.5, y, bs, bs);
                    self.draw_button_bg(r, 8.0, ui.hovered_bottom == Some(HitId::BtnSeekForward), false, false, false, false);
                    self.draw_icon_seek_forward(cx, r.y + bs * 0.5, skip_sec, self.ink_primary());
                    ui.hits_bottom.push(HitBox { id: HitId::BtnSeekForward, rect: r });
                }
                ControlBarItem::Next => {
                    let r = RectF::new(cx - bs * 0.5, y, bs, bs);
                    self.draw_button_bg(r, 8.0, ui.hovered_bottom == Some(HitId::BtnNext), false, false, false, false);
                    self.draw_icon_next(cx, r.y + bs * 0.5, if has_next { self.ink_primary() } else { self.ink_disabled() });
                    ui.hits_bottom.push(HitBox { id: HitId::BtnNext, rect: r });
                }
                ControlBarItem::Time => {
                    self.draw_text_tabular(
                        &format_time(playback.time_pos),
                        &self.res.fmt_small_center,
                        RectF::new(4.0, y, w - 8.0, 18.0),
                        self.ink_secondary(),
                    );
                }
                ControlBarItem::Loop => {
                    let r = RectF::new(cx - bs * 0.5, y, bs, bs);
                    let loop_on = cfg.loop_mode != LoopMode::Off;
                    self.draw_button_bg(r, 9.0, ui.hovered_bottom == Some(HitId::BtnLoop), loop_on, false, false, false);
                    let lc = if loop_on { self.active_tint_color() } else { self.ink_secondary() };
                    self.draw_icon_loop(cx, r.y + bs * 0.5, cfg.loop_mode, lc);
                    ui.hits_bottom.push(HitBox { id: HitId::BtnLoop, rect: r });
                }
                ControlBarItem::Shuffle => {
                    let r = RectF::new(cx - bs * 0.5, y, bs, bs);
                    self.draw_button_bg(r, 9.0, ui.hovered_bottom == Some(HitId::BtnShuffle), cfg.shuffle, false, false, false);
                    let sc = if cfg.shuffle { self.active_tint_color() } else { self.ink_secondary() };
                    self.draw_icon_shuffle(cx, r.y + bs * 0.5, sc);
                    ui.hits_bottom.push(HitBox { id: HitId::BtnShuffle, rect: r });
                }
                ControlBarItem::Speed => {
                    let r_spd = RectF::new(cx - 26.0, y, 52.0, 24.0);
                    let spd_active = (playback.speed - 1.0).abs() > 0.01;
                    self.draw_button_bg(r_spd, 8.0, ui.hovered_bottom == Some(HitId::BtnSpeed), spd_active, false, false, false);
                    let spd_txt = format!("{:.2}x", playback.speed)
                        .replace(".00x", "x")
                        .replace("0x", "x");
                    self.draw_text_tabular(
                        &spd_txt,
                        &self.res.fmt_small_center,
                        r_spd,
                        if spd_active { self.active_tint_color() } else { self.ink_secondary() },
                    );
                    ui.hits_bottom.push(HitBox { id: HitId::BtnSpeed, rect: r_spd });
                }
                ControlBarItem::Mute => {
                    let r_mute = RectF::new(cx - bs * 0.5, y, bs, bs);
                    self.draw_button_bg(r_mute, 9.0, ui.hovered_bottom == Some(HitId::BtnMute), playback.muted, false, false, false);
                    self.draw_icon_volume(cx, r_mute.y + bs * 0.5, playback.volume, playback.muted, self.ink_primary());
                    ui.hits_bottom.push(HitBox { id: HitId::BtnMute, rect: r_mute });
                }
                ControlBarItem::Volume => {
                    let vol_h = 52.0;
                    let r_vol = RectF::new(cx - 11.0, y, 22.0, vol_h);
                    ui.volume_bar_rect = r_vol;
                    ui.hits_bottom.push(HitBox { id: HitId::VolumeBar, rect: r_vol });
                    let vh = ui.hovered_bottom == Some(HitId::VolumeBar) || ui.dragging_volume;
                    self.draw_volume_slider_vertical(r_vol, playback.volume, cfg.volume_max, playback.muted, vh);
                    let col = if playback.muted {
                        self.ink_disabled()
                    } else if playback.volume > 100.5 {
                        if self.is_light_glass() { rgba(0.72, 0.42, 0.02, 0.96) } else { rgba(0.98, 0.82, 0.50, 0.96) }
                    } else {
                        self.ink_secondary()
                    };
                    self.draw_text_tabular(
                        &format!("{}%", playback.volume.round() as i32),
                        &self.res.fmt_small_center,
                        RectF::new(4.0, r_vol.bottom() + 2.0, w - 8.0, 16.0),
                        col,
                    );
                }
                ControlBarItem::Fullscreen => {
                    let r_fs = RectF::new(cx - bs * 0.5, y, bs, bs);
                    self.draw_button_bg(r_fs, 9.0, ui.hovered_bottom == Some(HitId::BtnFullscreen), fullscreen, false, false, false);
                    self.draw_icon_fullscreen(cx, r_fs.y + bs * 0.5, fullscreen, self.ink_primary());
                    ui.hits_bottom.push(HitBox { id: HitId::BtnFullscreen, rect: r_fs });
                }
            }
        };

        let total_slice_h = |list: &[ControlBarItem]| -> f32 {
            let sum: f32 = list.iter().map(|&it| item_height(it)).sum();
            sum + gap * list.len().saturating_sub(1) as f32
        };
        let mut ty = pad_edge;
        for (idx, &item) in top_items.iter().enumerate() {
            draw_vert_item(item, ty, ui);
            ty += item_height(item);
            if idx + 1 < top_items.len() {
                ty += gap;
            }
        }

        let bot_total_h = total_slice_h(&bot_items);
        let by_start = (h - pad_edge - bot_total_h).max(ty + seek_pad);
        let mut by = by_start;
        for (idx, &item) in bot_items.iter().enumerate() {
            draw_vert_item(item, by, ui);
            by += item_height(item);
            if idx + 1 < bot_items.len() {
                by += gap;
            }
        }

        let seek_top = if top_items.is_empty() { pad_edge } else { ty + seek_pad };
        let seek_bot = if bot_items.is_empty() { h - pad_edge } else { by_start - seek_pad };
        let seek_h = (seek_bot - seek_top).max(24.0);
        let seek_hit = RectF::new(cx - 11.0, seek_top, 22.0, seek_h);
        ui.seek_bar_rect = seek_hit;
        ui.hits_bottom.push(HitBox { id: HitId::SeekBar, rect: seek_hit });

        let seek_hov = ui.hovered_bottom == Some(HitId::SeekBar) || ui.dragging_seek;
        let seek_t = self
            .anim
            .map(|a| a.seek_hover_t.value)
            .unwrap_or(if seek_hov { 1.0 } else { 0.0 });
        let track_w = lerp_f(4.0, 6.2, seek_t);
        let track_x = cx - track_w * 0.5;
        let tr = RectF::new(track_x, seek_hit.y, track_w, seek_hit.h);
        unsafe {
            let track_col = if self.is_liquid() {
                lerp_col(rgba(1.0, 1.0, 1.0, 0.28), rgba(0.06, 0.08, 0.14, 0.22), self.light_factor())
            } else {
                rgba(1.0, 1.0, 1.0, 0.18)
            };
            self.rt.FillRoundedRectangle(&rr(tr, track_w * 0.5), self.solid(track_col));
        }

        let frac = if playback.duration > 0.01 {
            (playback.time_pos / playback.duration).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let kr_base = 3.6_f32.min(tr.h * 0.5);
        let knob_y = tr.y + kr_base + (tr.h - kr_base * 2.0).max(0.0) * frac;
        let fh = if frac >= 0.999 {
            tr.h
        } else if frac <= 0.001 {
            0.0
        } else {
            (knob_y - tr.y).clamp(0.0, tr.h)
        };
        if fh > 0.5 {
            let (wave_amp, wave_phase) = if cfg.wavy_seekbar {
                self.anim.map(|a| (a.seek_wave_amp.value, a.seek_wave_phase)).unwrap_or((0.0, 0.0))
            } else {
                (0.0, 0.0)
            };
            let fill_col = if self.is_liquid() {
                lerp_col(rgba(1.0, 1.0, 1.0, 0.96), rgba(0.06, 0.08, 0.14, 0.88), self.light_factor())
            } else {
                self.accent_hi(0.96)
            };
            self.draw_wavy_progress_vertical(tr, fh, wave_amp, wave_phase, fill_col);
        }

        if ui.seek_hover.active {
            let hy = (seek_hit.y + seek_hit.h * ui.seek_hover.frac).clamp(seek_hit.y, seek_hit.bottom());
            let marker_col = lerp_col(rgba(1.0, 1.0, 1.0, 0.90), rgba(0.06, 0.08, 0.14, 0.78), self.light_factor());
            unsafe {
                self.rt.DrawLine(
                    pt(track_x - 3.5, hy),
                    pt(track_x + track_w + 3.5, hy),
                    self.solid(marker_col),
                    1.5,
                    &self.res.stroke_round,
                );
            }
        }

        let knob_r = lerp_f(3.8, 6.0, seek_t);
        unsafe {
            let knob_col = lerp_col(
                rgba(1.0, 1.0, 1.0, lerp_f(0.92, 1.0, seek_t)),
                rgba(0.06, 0.08, 0.14, 0.94),
                self.light_factor(),
            );
            self.rt.FillEllipse(
                &D2D1_ELLIPSE { point: pt(cx, knob_y), radiusX: knob_r, radiusY: knob_r },
                self.solid(knob_col),
            );
        }
    }

    // =========================================================================
    // 4. FLOATING BOTTOM IMAGE CAPSULE (Clean separation of readout vs buttons)
    // =========================================================================
    #[allow(clippy::too_many_arguments)]
    pub fn draw_image_bottom_capsule(
        &self,
        w: f32,
        h: f32,
        playback: &PlaybackState,
        style: GlassStyle,
        fullscreen: bool,
        has_prev: bool,
        has_next: bool,
        slideshow_active: bool,
        ui: &mut UiState,
    ) {
        ui.hits_bottom.clear();
        self.draw_liquid_glass_chrome(RectF::new(0.0, 0.0, w, h), h * 0.5, style);

        let bs = 32.0;
        let y = (h - bs) * 0.5;
        let mut x = 10.0;

        let r_prev = RectF::new(x, y, bs, bs);
        self.draw_button_bg(r_prev, 16.0, ui.hovered_bottom == Some(HitId::BtnPrev), false, false, false, false);
        self.draw_icon_prev(r_prev.x + 16.0, r_prev.y + 16.0, if has_prev { self.ink_primary() } else { self.ink_disabled() });
        ui.hits_bottom.push(HitBox { id: HitId::BtnPrev, rect: r_prev });
        x += bs + 4.0;

        let r_next = RectF::new(x, y, bs, bs);
        self.draw_button_bg(r_next, 8.0, ui.hovered_bottom == Some(HitId::BtnNext), false, false, false, false);
        self.draw_icon_next(r_next.x + 16.0, r_next.y + 16.0, if has_next { self.ink_primary() } else { self.ink_disabled() });
        ui.hits_bottom.push(HitBox { id: HitId::BtnNext, rect: r_next });
        x += bs + 10.0;

        let mut rx = w - 10.0;

        rx -= bs;
        let r_fs = RectF::new(rx, y, bs, bs);
        self.draw_button_bg(r_fs, 16.0, ui.hovered_bottom == Some(HitId::BtnFullscreen), fullscreen, false, false, false);
        self.draw_icon_fullscreen(r_fs.x + 16.0, r_fs.y + 16.0, fullscreen, self.ink_primary());
        ui.hits_bottom.push(HitBox { id: HitId::BtnFullscreen, rect: r_fs });
        rx -= 6.0;

        rx -= 38.0;
        let r_orig = RectF::new(rx, y + 2.0, 38.0, 28.0);
        self.draw_button_bg(r_orig, 8.0, ui.hovered_bottom == Some(HitId::BtnOriginalSize), false, false, false, true);
        self.draw_text("1:1", &self.res.fmt_small_center, r_orig, self.ink_primary());
        ui.hits_bottom.push(HitBox { id: HitId::BtnOriginalSize, rect: r_orig });
        rx -= 8.0;

        rx -= 28.0;
        let r_zi = RectF::new(rx, y + 2.0, 28.0, 28.0);
        self.draw_button_bg(r_zi, 8.0, ui.hovered_bottom == Some(HitId::BtnZoomIn), false, false, false, false);
        self.draw_icon_plus(r_zi.x + 14.0, r_zi.y + 14.0, self.ink_primary());
        ui.hits_bottom.push(HitBox { id: HitId::BtnZoomIn, rect: r_zi });
        rx -= 2.0;

        rx -= 46.0;
        let r_zr = RectF::new(rx, y + 2.0, 46.0, 28.0);
        if ui.hovered_bottom == Some(HitId::BtnZoomReset) {
            self.draw_button_bg(r_zr, 8.0, true, false, false, false, false);
        }
        let zcol = if playback.zoom.abs() > 0.01 {
            self.active_tint_color()
        } else {
            self.ink_secondary()
        };
        self.draw_text_tabular(&format!("{}%", playback.zoom_percent()), &self.res.fmt_small_center, r_zr, zcol);
        ui.hits_bottom.push(HitBox { id: HitId::BtnZoomReset, rect: r_zr });
        rx -= 2.0;

        rx -= 28.0;
        let r_zo = RectF::new(rx, y + 2.0, 28.0, 28.0);
        self.draw_button_bg(r_zo, 8.0, ui.hovered_bottom == Some(HitId::BtnZoomOut), false, false, false, false);
        self.draw_icon_minus(r_zo.x + 14.0, r_zo.y + 14.0, self.ink_primary());
        ui.hits_bottom.push(HitBox { id: HitId::BtnZoomOut, rect: r_zo });

        // Auxiliary image viewer tools (placed cleanly if space permits)
        if rx - x >= 36.0 {
            rx -= 8.0;
            // Slideshow toggle
            if rx - x >= 32.0 && w >= 420.0 {
                rx -= 28.0;
                let r_ss = RectF::new(rx, y + 2.0, 28.0, 28.0);
                self.draw_button_bg(r_ss, 8.0, ui.hovered_bottom == Some(HitId::BtnSlideshow), slideshow_active, false, false, false);
                let sc = if slideshow_active { self.active_tint_color() } else { self.ink_primary() };
                self.draw_icon_slideshow(r_ss.x + 14.0, r_ss.y + 14.0, slideshow_active, sc);
                ui.hits_bottom.push(HitBox { id: HitId::BtnSlideshow, rect: r_ss });
                rx -= 4.0;
            }
            // Copy image to clipboard
            if rx - x >= 32.0 && w >= 460.0 {
                rx -= 28.0;
                let r_cp = RectF::new(rx, y + 2.0, 28.0, 28.0);
                self.draw_button_bg(r_cp, 8.0, ui.hovered_bottom == Some(HitId::BtnCopyImage), false, false, false, false);
                self.draw_icon_copy(r_cp.x + 14.0, r_cp.y + 14.0, self.ink_primary());
                ui.hits_bottom.push(HitBox { id: HitId::BtnCopyImage, rect: r_cp });
                rx -= 4.0;
            }
            // Horizontal flip
            if rx - x >= 32.0 && w >= 496.0 {
                rx -= 28.0;
                let r_fl = RectF::new(rx, y + 2.0, 28.0, 28.0);
                self.draw_button_bg(r_fl, 8.0, ui.hovered_bottom == Some(HitId::BtnFlipH), playback.flip_h, false, false, false);
                let fc = if playback.flip_h { self.active_tint_color() } else { self.ink_primary() };
                self.draw_icon_flip_h(r_fl.x + 14.0, r_fl.y + 14.0, fc);
                ui.hits_bottom.push(HitBox { id: HitId::BtnFlipH, rect: r_fl });
                rx -= 4.0;
            }
            // 90° CW rotate
            if rx - x >= 32.0 && w >= 380.0 {
                rx -= 28.0;
                let r_rt = RectF::new(rx, y + 2.0, 28.0, 28.0);
                let rot_on = playback.user_rotate != 0;
                self.draw_button_bg(r_rt, 8.0, ui.hovered_bottom == Some(HitId::BtnRotateCw), rot_on, false, false, false);
                let rc = if rot_on { self.active_tint_color() } else { self.ink_primary() };
                self.draw_icon_rotate_cw(r_rt.x + 14.0, r_rt.y + 14.0, rc);
                ui.hits_bottom.push(HitBox { id: HitId::BtnRotateCw, rect: r_rt });
            }
        }

        let (ew, eh) = playback.effective_video_size();
        let avail_meta_w = rx - x - 8.0;
        if ew > 0 && eh > 0 && avail_meta_w >= 66.0 {
            self.draw_text_tabular(
                &format!("{}×{}", ew, eh),
                &self.res.fmt_small,
                RectF::new(x, y, avail_meta_w.min(92.0), bs),
                self.ink_secondary(),
            );
        }
    }

    // =========================================================================
    // 5. AUDIO MINI-PLAYER (Apple Music opaque blurred artwork + floating glass dock/pill)
    // =========================================================================
    fn draw_audio_visualizer(
        &self,
        rect: RectF,
        vis_bars: &[f32; VIS_BAR_COUNT],
        vis_spectrum: &[f32; VIS_BAR_COUNT],
        vis_waveform: &[f32; VIS_WAVE_SAMPLES],
        style: AudioVisStyle,
    ) {
        let baseline = rect.y + rect.h * 0.5;
        let col_hi = self.accent_hi(0.96);
        let col_dim = rgba(1.0, 1.0, 1.0, if self.is_liquid() { 0.34 } else { 0.24 });

        match style {
            AudioVisStyle::Bars | AudioVisStyle::MirrorBars => {
                let data = vis_bars;
                let has_energy = data.iter().any(|&v| v > 0.015);
                let gap = if rect.w > 360.0 { 4.2 } else { 2.8 };
                let bar_w = ((rect.w - gap * (VIS_BAR_COUNT as f32 - 1.0)) / VIS_BAR_COUNT as f32).max(2.0);
                for (i, &lvl) in data.iter().enumerate() {
                    let bx = rect.x + i as f32 * (bar_w + gap);
                    if has_energy {
                        let bh = (2.6 + lvl * (rect.h - 3.0)).min(rect.h);
                        let r = if style == AudioVisStyle::MirrorBars {
                            RectF::new(bx, baseline - bh * 0.5, bar_w, bh)
                        } else {
                            RectF::new(bx, rect.bottom() - bh, bar_w, bh)
                        };
                        let alpha = 0.36 + lvl * 0.60;
                        let bc = lerp_col(self.accent_base(alpha), self.accent_hi(alpha), lvl);
                        unsafe {
                            self.rt.FillRoundedRectangle(&rr(r, bar_w * 0.5), self.solid(bc));
                        }
                    } else {
                        let rr_dot = 1.4_f32;
                        let dot_y = if style == AudioVisStyle::MirrorBars {
                            baseline
                        } else {
                            rect.bottom() - 2.0
                        };
                        unsafe {
                            self.rt.FillEllipse(
                                &D2D1_ELLIPSE { point: pt(bx + bar_w * 0.5, dot_y), radiusX: rr_dot, radiusY: rr_dot },
                                self.solid(col_dim),
                            );
                        }
                    }
                }
            }
            AudioVisStyle::MirrorSpectrum => {
                let has_energy = vis_spectrum.iter().any(|&v| v > 0.015);
                let gap = if rect.w > 360.0 { 4.0 } else { 2.6 };
                let bar_w = ((rect.w - gap * (VIS_BAR_COUNT as f32 - 1.0)) / VIS_BAR_COUNT as f32).max(2.0);
                unsafe {
                    self.rt.DrawLine(
                        pt(rect.x, baseline),
                        pt(rect.right(), baseline),
                        self.solid(rgba(1.0, 1.0, 1.0, 0.14)),
                        1.0,
                        None,
                    );
                }
                for (i, &lvl) in vis_spectrum.iter().enumerate() {
                    let bx = rect.x + i as f32 * (bar_w + gap);
                    if has_energy {
                        let bh = (2.4 + lvl * (rect.h - 2.0)).min(rect.h);
                        let r = RectF::new(bx, baseline - bh * 0.5, bar_w, bh);
                        let c_mid = self.accent_hi(0.64 + lvl * 0.34);
                        let c_tip = self.accent_base(0.32 + lvl * 0.42);
                        let stops = [
                            D2D1_GRADIENT_STOP { position: 0.0, color: c_tip },
                            D2D1_GRADIENT_STOP { position: 0.5, color: c_mid },
                            D2D1_GRADIENT_STOP { position: 1.0, color: c_tip },
                        ];
                        unsafe {
                            if let Some(gb) = self.linear_grad(pt(bx, r.y), pt(bx, r.bottom()), &stops) {
                                self.rt.FillRoundedRectangle(&rr(r, bar_w * 0.5), &gb);
                            } else {
                                self.rt.FillRoundedRectangle(&rr(r, bar_w * 0.5), self.solid(c_mid));
                            }
                        }
                    } else {
                        unsafe {
                            self.rt.FillEllipse(
                                &D2D1_ELLIPSE { point: pt(bx + bar_w * 0.5, baseline), radiusX: 1.2, radiusY: 1.2 },
                                self.solid(col_dim),
                            );
                        }
                    }
                }
            }
            AudioVisStyle::Spectrum => {
                let gap = if rect.w > 360.0 { 3.8 } else { 2.4 };
                let bar_w = ((rect.w - gap * (VIS_BAR_COUNT as f32 - 1.0)) / VIS_BAR_COUNT as f32).max(1.8);
                for (i, &lvl) in vis_spectrum.iter().enumerate() {
                    let bx = rect.x + i as f32 * (bar_w + gap);
                    let bh = (2.0 + lvl * (rect.h - 2.0)).min(rect.h);
                    let r = RectF::new(bx, rect.bottom() - bh, bar_w, bh);
                    let c_top = self.accent_hi(0.72 + lvl * 0.26);
                    let c_bot = self.accent_deep(0.18 + lvl * 0.28);
                    let stops = [
                        D2D1_GRADIENT_STOP { position: 0.0, color: c_top },
                        D2D1_GRADIENT_STOP { position: 1.0, color: c_bot },
                    ];
                    unsafe {
                        if let Some(gb) = self.linear_grad(pt(bx, r.y), pt(bx, r.bottom()), &stops) {
                            self.rt.FillRoundedRectangle(&rr(r, bar_w * 0.45), &gb);
                        } else {
                            self.rt.FillRoundedRectangle(&rr(r, bar_w * 0.45), self.solid(c_top));
                        }
                    }
                }
            }
            AudioVisStyle::Waveform => {
                let n = VIS_WAVE_SAMPLES;
                if n < 3 {
                    return;
                }
                let dx = rect.w / (n - 1) as f32;
                let max_amp = (rect.h * 0.46).max(6.0);
                let mut pts = [D2D_POINT_2F { x: 0.0, y: 0.0 }; VIS_WAVE_SAMPLES];
                for i in 0..n {
                    let t = i as f32 / (n - 1) as f32;
                    let env = (std::f32::consts::PI * t).sin().max(0.0).powf(0.45);
                    let sample = if vis_waveform[i].is_finite() {
                        vis_waveform[i].clamp(-1.0, 1.0)
                    } else {
                        0.0
                    };
                    let y = baseline - sample * max_amp * env;
                    pts[i] = pt(rect.x + i as f32 * dx, y);
                }
                let Ok(line_geo) = (unsafe { self.res.d2d.CreatePathGeometry() }) else { return };
                let Ok(fill_geo) = (unsafe { self.res.d2d.CreatePathGeometry() }) else { return };
                unsafe {
                    if let Ok(sink) = line_geo.Open() {
                        sink.BeginFigure(pts[0], D2D1_FIGURE_BEGIN_HOLLOW);
                        for i in 1..(n - 1) {
                            let mid = pt((pts[i].x + pts[i + 1].x) * 0.5, (pts[i].y + pts[i + 1].y) * 0.5);
                            sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: pts[i], point2: mid });
                        }
                        sink.AddLine(pts[n - 1]);
                        sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        let _ = sink.Close();
                    }
                    if let Ok(sink) = fill_geo.Open() {
                        sink.BeginFigure(pt(rect.x, baseline), D2D1_FIGURE_BEGIN_FILLED);
                        sink.AddLine(pts[0]);
                        for i in 1..(n - 1) {
                            let mid = pt((pts[i].x + pts[i + 1].x) * 0.5, (pts[i].y + pts[i + 1].y) * 0.5);
                            sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: pts[i], point2: mid });
                        }
                        sink.AddLine(pts[n - 1]);
                        sink.AddLine(pt(rect.right(), baseline));
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        let _ = sink.Close();
                    }
                    self.rt.DrawLine(
                        pt(rect.x, baseline),
                        pt(rect.right(), baseline),
                        self.solid(rgba(1.0, 1.0, 1.0, 0.14)),
                        1.0,
                        None,
                    );
                    let fill_c = self.accent_base(0.18);
                    self.rt.FillGeometry(&fill_geo, self.solid(fill_c), None);
                    self.rt.DrawGeometry(&line_geo, self.solid(self.accent_base(0.26)), 4.6, &self.res.stroke_round);
                    self.rt.DrawGeometry(&line_geo, self.solid(col_hi), 2.0, &self.res.stroke_round);
                }
            }
        }
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn draw_audio_mini_player(
        &self,
        w: f32,
        h: f32,
        file_label: &str,
        playlist_pos: &str,
        has_prev: bool,
        has_next: bool,
        playback: &PlaybackState,
        meta: &AudioMeta,
        vis_bars: &[f32; VIS_BAR_COUNT],
        vis_spectrum: &[f32; VIS_BAR_COUNT],
        vis_waveform: &[f32; VIS_WAVE_SAMPLES],
        cfg: &AppConfig,
        maximized: bool,
        fullscreen: bool,
        ui: &mut UiState,
        cover_cache: &mut Option<CachedBitmap>,
    ) {
        self.draw_audio_mini_player_ex(
            w, h, file_label, playlist_pos, has_prev, has_next, playback, meta, None,
            vis_bars, vis_spectrum, vis_waveform, cfg, maximized, fullscreen, ui, cover_cache,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_audio_mini_player_ex(
        &self,
        w: f32,
        h: f32,
        file_label: &str,
        playlist_pos: &str,
        has_prev: bool,
        has_next: bool,
        playback: &PlaybackState,
        meta: &AudioMeta,
        prev_cover: Option<&DecodedImage>,
        vis_bars: &[f32; VIS_BAR_COUNT],
        vis_spectrum: &[f32; VIS_BAR_COUNT],
        vis_waveform: &[f32; VIS_WAVE_SAMPLES],
        cfg: &AppConfig,
        maximized: bool,
        fullscreen: bool,
        ui: &mut UiState,
        cover_cache: &mut Option<CachedBitmap>,
    ) {
        ui.hits_main.clear();
        ui.volume_bar_rect = RectF::default();
        let lay = compute_audio_layout(w, h);
        let (pl_rect, info_rect, top_right_edge) = compute_audio_top_buttons(&lay, playlist_pos, self.res);
        let art_rect = lay.art_rect;
        let art_radius = if lay.expanded { 20.0 } else { 12.0 };
        let swipe_x = self.anim.map(|a| a.art_swipe_x.value).unwrap_or(0.0);
        let art_draw = RectF::new(art_rect.x + swipe_x, art_rect.y, art_rect.w, art_rect.h);
        ui.hits_main.push(HitBox { id: HitId::AudioArt, rect: art_rect });

        if !self.layer0_blitted {
            unsafe {
                let bg_c = if self.theme == UiTheme::Solid {
                    rgba(0.055, 0.063, 0.086, 1.0)
                } else if self.is_liquid() {
                    rgba(0.035, 0.051, 0.098, 1.0)
                } else {
                    rgba(0.043, 0.055, 0.082, 1.0)
                };
                self.rt.FillRectangle(&r2d(RectF::new(0.0, 0.0, w, h)), self.solid(bg_c));
            }
        }
        if !self.shader_glass_rendered {
            self.draw_liquid_glass_chrome(lay.chrome_pill, lay.chrome_pill.h * 0.5, cfg.glass_style);
            if let Some(r_pl) = pl_rect {
                self.draw_liquid_glass_chrome(r_pl, r_pl.h * 0.5, cfg.glass_style);
            }
            if let Some(r_info) = info_rect {
                self.draw_liquid_glass_chrome(r_info, r_info.h * 0.5, cfg.glass_style);
            }
            self.draw_liquid_glass_chrome(lay.dock_rect, lay.dock_radius, cfg.glass_style);
        }

        let clip_swipe = swipe_x.abs() > 0.5;
        if clip_swipe {
            let stage = RectF::new(art_rect.x - 18.0, art_rect.y - 6.0, art_rect.w + 36.0, art_rect.h + 16.0);
            unsafe {
                self.rt.PushAxisAlignedClip(&r2d(stage), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            }
        }
        unsafe {
            let sh = RectF::new(art_draw.x - 2.0, art_draw.y + 4.0, art_draw.w + 4.0, art_draw.h + 2.0);
            self.rt.FillRoundedRectangle(&rr(sh, art_radius + 2.0), self.solid(rgba(0.0, 0.0, 0.0, 0.34)));
        }

        let xfade_t = self.anim.map(|a| a.art_xfade_t.value).unwrap_or(1.0).clamp(0.0, 1.0);
        if meta.cover.is_none() || (xfade_t < 0.995 && prev_cover.is_none()) {
            self.draw_recessed_well(art_draw, art_radius);
            let note_col = if self.is_liquid() {
                rgba(1.0, 1.0, 1.0, 0.80)
            } else {
                rgba(0.76, 0.88, 1.0, 0.72)
            };
            self.draw_icon_note(art_draw.x + art_draw.w * 0.5, art_draw.y + art_draw.h * 0.5, note_col);
        }
        if meta.cover.is_some() || (xfade_t < 0.995 && prev_cover.is_some()) {
            self.draw_rounded_image_crossfade(
                cover_cache,
                meta.cover.as_ref(),
                prev_cover,
                art_draw,
                art_radius,
                xfade_t,
            );
        }
        unsafe {
            self.rt.DrawRoundedRectangle(
                &rr(RectF::new(art_draw.x + 0.5, art_draw.y + 0.5, art_draw.w - 1.0, art_draw.h - 1.0), art_radius),
                self.solid(rgba(1.0, 1.0, 1.0, if self.is_liquid() { 0.32 } else { 0.18 })),
                1.0,
                None,
            );
        }
        if clip_swipe {
            unsafe {
                self.rt.PopAxisAlignedClip();
            }
            if swipe_x.abs() > 14.0 {
                let badge_a = ((swipe_x.abs() - 14.0) / 36.0).clamp(0.0, 1.0);
                let cy = art_rect.y + art_rect.h * 0.5;
                let (bx, is_next_hint) = if swipe_x < 0.0 {
                    (art_rect.right() - 14.0, true)
                } else {
                    (art_rect.x + 14.0, false)
                };
                let pill = RectF::new(bx - 11.0, cy - 11.0, 22.0, 22.0);
                unsafe {
                    self.rt.FillRoundedRectangle(&rr(pill, 11.0), self.solid(rgba(0.05, 0.07, 0.11, 0.62 * badge_a)));
                }
                let ic = rgba(1.0, 1.0, 1.0, 0.94 * badge_a);
                if is_next_hint {
                    self.draw_icon_next(bx, cy, ic);
                } else {
                    self.draw_icon_prev(bx, cy, ic);
                }
            }
        }

        let (btn_w, gap) = if lay.chrome_pill.h >= 34.0 {
            (32.0, 4.0)
        } else if lay.chrome_pill.h <= 27.0 {
            (25.0, 3.0)
        } else {
            (26.0, 3.0)
        };
        let pad_v = if lay.chrome_pill.h <= 27.0 { 3.0 } else { 4.0 };
        let btn_h = lay.chrome_pill.h - pad_v * 2.0;
        let btn_rad = btn_h * 0.5;
        let cbtns = [
            (HitId::BtnPin, cfg.always_on_top, false),
            (HitId::BtnSettings, ui.settings.open, false),
            (HitId::BtnMinimize, false, false),
            (HitId::BtnMaximize, maximized, false),
            (HitId::BtnClose, false, true),
        ];
        let chrome_total = cbtns.len() as f32 * (btn_w + gap) - gap;
        let chrome_x0 = lay.chrome_pill.x + (lay.chrome_pill.w - chrome_total) * 0.5;
        let chrome_y = lay.chrome_pill.y + pad_v;
        for (i, (id, active, danger)) in cbtns.into_iter().enumerate() {
            let r = RectF::new(chrome_x0 + i as f32 * (btn_w + gap), chrome_y, btn_w, btn_h);
            let is_hov = ui.hovered_main.as_ref() == Some(&id);
            self.draw_button_bg(r, btn_rad, is_hov, active, false, danger, false);
            let ic = if danger && is_hov {
                rgba(1.0, 1.0, 1.0, 0.98)
            } else if active {
                self.active_tint_color()
            } else {
                rgba(0.95, 0.97, 1.0, 0.90)
            };
            self.draw_chrome_icon(&id, r.x + r.w * 0.5, r.y + r.h * 0.5, maximized, ic);
            ui.hits_main.push(HitBox { id, rect: r });
        }

        if let Some(r_pl) = pl_rect {
            let (txt_inset, chev_inset) = if lay.expanded { (14.0, 10.0) } else { (11.0, 8.0) };
            let pl_hov = ui.hovered_main.as_ref() == Some(&HitId::BtnPlaylist);
            if pl_hov || ui.playlist_panel.open {
                let pad = 3.5;
                let inner = RectF::new(r_pl.x + pad, r_pl.y + pad, (r_pl.w - pad * 2.0).max(14.0), (r_pl.h - pad * 2.0).max(14.0));
                self.draw_button_bg(inner, inner.h * 0.5, pl_hov, ui.playlist_panel.open, false, false, false);
            }
            let plc = if ui.playlist_panel.open { self.active_tint_color() } else { rgba(0.94, 0.97, 1.0, 0.94) };
            self.draw_text_tabular(
                playlist_pos,
                &self.res.fmt_small_center,
                RectF::new(r_pl.x + 1.0, r_pl.y, r_pl.w - txt_inset, r_pl.h),
                plc,
            );
            self.draw_icon_chevron_down(r_pl.right() - chev_inset, r_pl.y + r_pl.h * 0.5 + 0.5, plc);
            ui.hits_main.push(HitBox { id: HitId::BtnPlaylist, rect: r_pl });
        }
        if let Some(r_info) = info_rect {
            let info_hov = ui.hovered_main.as_ref() == Some(&HitId::BtnMediaInfo);
            if info_hov || ui.info_panel.open {
                let pad = 3.5;
                let inner = RectF::new(r_info.x + pad, r_info.y + pad, (r_info.w - pad * 2.0).max(14.0), (r_info.h - pad * 2.0).max(14.0));
                self.draw_button_bg(inner, inner.h * 0.5, info_hov, ui.info_panel.open, false, false, false);
            }
            let ic = if ui.info_panel.open { self.active_tint_color() } else { rgba(0.94, 0.97, 1.0, 0.94) };
            self.draw_icon_info(r_info.x + r_info.w * 0.5, r_info.y + r_info.h * 0.5, ic);
            ui.hits_main.push(HitBox { id: HitId::BtnMediaInfo, rect: r_info });
        }

        let title = if !meta.title.is_empty() { meta.title.as_str() } else { file_label };
        let sub = if !meta.artist.is_empty() && !meta.album.is_empty() {
            format!("{} — {}", meta.artist, meta.album)
        } else if !meta.artist.is_empty() {
            meta.artist.clone()
        } else {
            std::path::Path::new(file_label)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_uppercase())
                .unwrap_or_default()
        };

        if lay.expanded {
            self.draw_text(
                title,
                &self.res.fmt_title_center,
                RectF::new(lay.col_x, lay.title_y, lay.col_w, 24.0),
                rgba(0.98, 0.99, 1.0, 0.97),
            );
            if !sub.is_empty() {
                self.draw_text(
                    &sub,
                    &self.res.fmt_small_center,
                    RectF::new(lay.col_x, lay.sub_y, lay.col_w, 18.0),
                    rgba(0.86, 0.90, 0.96, 0.84),
                );
            }
        } else {
            let col_x = lay.col_x;
            let title_w = if lay.stacked_header {
                lay.col_w
            } else {
                (top_right_edge - col_x).max(40.0).min(lay.col_w)
            };
            self.draw_text(
                title,
                &self.res.fmt_title,
                RectF::new(col_x, lay.title_y, title_w, 21.0),
                rgba(0.98, 0.99, 1.0, 0.96),
            );
            if !sub.is_empty() {
                self.draw_text(
                    &sub,
                    &self.res.fmt_small,
                    RectF::new(col_x, lay.sub_y, lay.col_w, 18.0),
                    rgba(0.86, 0.90, 0.96, 0.84),
                );
            }
        }

        if cfg.audio_visualizer {
            let eff_vis_style = if ui.vis_dummy_fallback {
                match cfg.audio_vis_style {
                    AudioVisStyle::Waveform
                    | AudioVisStyle::MirrorSpectrum
                    | AudioVisStyle::MirrorBars => AudioVisStyle::MirrorSpectrum,
                    AudioVisStyle::Spectrum | AudioVisStyle::Bars => AudioVisStyle::Bars,
                }
            } else {
                cfg.audio_vis_style
            };
            self.draw_audio_visualizer(lay.vis_rect, vis_bars, vis_spectrum, vis_waveform, eff_vis_style);
            ui.hits_main.push(HitBox { id: HitId::AudioVisArea, rect: lay.vis_rect });
        }

        let dock = lay.dock_rect;
        // Identical left & right inset (`dock_pad_x`) so seekbar, visualizer (expanded), and control row/volume slider edges align pixel-for-pixel.
        let dock_pad_x = if lay.expanded { 16.0_f32 } else { 12.0_f32 };
        let seek_x = dock.x + dock_pad_x;
        let seek_w = (dock.w - dock_pad_x * 2.0).max(80.0);
        let seek_top = if dock.h <= 65.0 { 6.0 } else { 8.0 };
        let seek_hit = RectF::new(seek_x, dock.y + seek_top, seek_w, 16.0);
        ui.seek_bar_rect = seek_hit;
        ui.hits_main.push(HitBox { id: HitId::SeekBar, rect: seek_hit });
        let seek_hov = ui.hovered_main == Some(HitId::SeekBar) || ui.dragging_seek;
        let seek_t = self
            .anim
            .map(|a| a.seek_hover_t.value)
            .unwrap_or(if seek_hov { 1.0 } else { 0.0 })
            .clamp(0.0, 1.0);
        let th = lerp_f(3.5, 5.2, seek_t);
        let tr = RectF::new(seek_hit.x, seek_hit.y + (seek_hit.h - th) * 0.5, seek_hit.w, th);
        unsafe {
            self.rt.FillRoundedRectangle(&rr(tr, th * 0.5), self.solid(rgba(1.0, 1.0, 1.0, if self.is_liquid() { 0.28 } else { 0.18 })));
        }
        let frac = if playback.duration > 0.01 {
            (playback.time_pos / playback.duration).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let kr_base = 3.6_f32.min(tr.w * 0.5);
        let knob_x = tr.x + kr_base + (tr.w - kr_base * 2.0).max(0.0) * frac;
        let fw = if frac >= 0.999 {
            tr.w
        } else if frac <= 0.001 {
            0.0
        } else {
            (knob_x - tr.x).clamp(0.0, tr.w)
        };
        if fw > 0.5 {
            let fill_c = if self.is_liquid() { rgba(1.0, 1.0, 1.0, 0.95) } else { self.accent_hi(0.94) };
            let (wave_amp, wave_phase) = if cfg.wavy_seekbar {
                self.anim.map(|a| (a.seek_wave_amp.value, a.seek_wave_phase)).unwrap_or((0.0, 0.0))
            } else {
                (0.0, 0.0)
            };
            self.draw_wavy_progress(tr, fw, wave_amp, wave_phase, fill_c);
        }
        let kr = lerp_f(3.6, 5.6, seek_t);
        unsafe {
            self.rt.FillEllipse(
                &D2D1_ELLIPSE { point: pt(knob_x, tr.y + th * 0.5), radiusX: kr, radiusY: kr },
                self.solid(rgba(1.0, 1.0, 1.0, lerp_f(0.92, 0.99, seek_t))),
            );
        }
        if ui.dragging_seek && ui.fine_scrub_scale < 0.99 {
            self.draw_fine_scrub_badge(
                dock,
                seek_hit,
                frac,
                ui.fine_scrub_scale,
                ControlBarPosition::Bottom,
                w,
                h,
            );
        }

        let ctrl_h = 30.0;
        let ctrl_y = dock.bottom() - 8.0 - ctrl_h;
        let bs = 28.0;
        let inner_x = dock.x + dock_pad_x;
        let inner_w = (dock.w - dock_pad_x * 2.0).max(120.0);
        let gap = if lay.expanded { 4.0 } else { 3.0 };
        let vol_w = if lay.expanded { 78.0 } else { 52.0 };
        let show_pct = lay.expanded && inner_w >= 540.0;
        let pct_gap = 4.0_f32;
        let pct_w = 34.0_f32;
        let skip_sec = cfg.edge_seek_sec.round() as i32;
        let full_time = format!("{} / {}", format_time(playback.time_pos), format_time(playback.duration));
        let full_time_w = self.res.measure_text_width_tabular(&full_time, &self.res.fmt_small) + 4.0;

        let compact_time = inner_w < 540.0;
        let placed = Self::layout_3zone_horizontal(
            &cfg.audio_control_bar_items,
            inner_x,
            inner_w,
            gap,
            |item| match item {
                ControlBarItem::Prev
                | ControlBarItem::SeekBack
                | ControlBarItem::SeekForward
                | ControlBarItem::Next
                | ControlBarItem::Shuffle
                | ControlBarItem::Loop
                | ControlBarItem::Mute
                | ControlBarItem::Fullscreen => bs,
                ControlBarItem::PlayPause => ctrl_h,
                ControlBarItem::Speed => 42.0,
                ControlBarItem::Volume => vol_w + if show_pct { pct_gap + pct_w } else { 0.0 },
                ControlBarItem::Time => {
                    if compact_time {
                        42.0
                    } else if lay.expanded {
                        full_time_w.clamp(58.0, 136.0)
                    } else {
                        full_time_w.clamp(46.0, 96.0)
                    }
                }
            },
            &[
                ControlBarItem::Fullscreen,
                ControlBarItem::Speed,
                ControlBarItem::Shuffle,
                ControlBarItem::Loop,
                ControlBarItem::SeekBack,
                ControlBarItem::SeekForward,
                ControlBarItem::Volume,
                ControlBarItem::Time,
            ],
            false,
        );

        for (_slot_idx, item, zone, x, iw) in placed {
            match item {
                ControlBarItem::Prev => {
                    let r = RectF::new(x, ctrl_y + 1.0, bs, bs);
                    self.draw_button_bg(r, 8.0, ui.hovered_main == Some(HitId::BtnPrev), false, false, false, false);
                    self.draw_icon_prev(r.x + 14.0, r.y + 14.0, rgba(0.94, 0.97, 1.0, if has_prev { 0.92 } else { 0.36 }));
                    ui.hits_main.push(HitBox { id: HitId::BtnPrev, rect: r });
                }
                ControlBarItem::SeekBack => {
                    let r = RectF::new(x, ctrl_y + 1.0, bs, bs);
                    self.draw_button_bg(r, 8.0, ui.hovered_main == Some(HitId::BtnSeekBack), false, false, false, false);
                    self.draw_icon_seek_back(r.x + 14.0, r.y + 14.0, skip_sec, rgba(0.94, 0.97, 1.0, 0.92));
                    ui.hits_main.push(HitBox { id: HitId::BtnSeekBack, rect: r });
                }
                ControlBarItem::PlayPause => {
                    let pulse = self.anim.map(|a| a.play_pulse.value).unwrap_or(0.0);
                    let p_grow = (pulse * 2.0).clamp(-1.8, 2.6);
                    let r_play = RectF::new(x, ctrl_y, ctrl_h, ctrl_h);
                    let r_play_vis = RectF::new(
                        r_play.x - p_grow * 0.5,
                        r_play.y - p_grow * 0.5,
                        r_play.w + p_grow,
                        r_play.h + p_grow,
                    );
                    self.draw_button_bg(r_play_vis, r_play_vis.h * 0.5, ui.hovered_main == Some(HitId::BtnPlayPause), true, false, false, false);
                    if playback.paused || playback.eof_reached {
                        self.draw_icon_play(r_play.x + 16.0, r_play.y + 15.0, 6.5 + p_grow * 0.22, rgba(0.97, 0.99, 1.0, 0.98));
                    } else {
                        self.draw_icon_pause(r_play.x + 15.0, r_play.y + 15.0, rgba(0.97, 0.99, 1.0, 0.98));
                    }
                    ui.hits_main.push(HitBox { id: HitId::BtnPlayPause, rect: r_play });
                }
                ControlBarItem::SeekForward => {
                    let r = RectF::new(x, ctrl_y + 1.0, bs, bs);
                    self.draw_button_bg(r, 8.0, ui.hovered_main == Some(HitId::BtnSeekForward), false, false, false, false);
                    self.draw_icon_seek_forward(r.x + 14.0, r.y + 14.0, skip_sec, rgba(0.94, 0.97, 1.0, 0.92));
                    ui.hits_main.push(HitBox { id: HitId::BtnSeekForward, rect: r });
                }
                ControlBarItem::Next => {
                    let r = RectF::new(x, ctrl_y + 1.0, bs, bs);
                    self.draw_button_bg(r, 8.0, ui.hovered_main == Some(HitId::BtnNext), false, false, false, false);
                    self.draw_icon_next(r.x + 14.0, r.y + 14.0, rgba(0.94, 0.97, 1.0, if has_next { 0.92 } else { 0.36 }));
                    ui.hits_main.push(HitBox { id: HitId::BtnNext, rect: r });
                }
                ControlBarItem::Time => {
                    let txt = if !compact_time && full_time_w <= iw + 2.0 {
                        full_time.clone()
                    } else {
                        format_time(playback.time_pos)
                    };
                    let fmt = match zone {
                        ControlBarZone::Left => &self.res.fmt_small,
                        ControlBarZone::Center => &self.res.fmt_small_center,
                        ControlBarZone::Right => &self.res.fmt_small_right,
                    };
                    self.draw_text_tabular(&txt, fmt, RectF::new(x, ctrl_y, iw, ctrl_h), rgba(0.94, 0.97, 1.0, 0.92));
                }
                ControlBarItem::Loop => {
                    let r_loop = RectF::new(x, ctrl_y + 1.0, bs, bs);
                    let loop_on = cfg.loop_mode != LoopMode::Off;
                    self.draw_button_bg(r_loop, 8.0, ui.hovered_main == Some(HitId::BtnLoop), loop_on, false, false, false);
                    let lc = if loop_on { self.active_tint_color() } else { rgba(0.92, 0.95, 1.0, 0.84) };
                    self.draw_icon_loop(r_loop.x + 14.0, r_loop.y + 14.0, cfg.loop_mode, lc);
                    ui.hits_main.push(HitBox { id: HitId::BtnLoop, rect: r_loop });
                }
                ControlBarItem::Shuffle => {
                    let r_shuf = RectF::new(x, ctrl_y + 1.0, bs, bs);
                    self.draw_button_bg(r_shuf, 8.0, ui.hovered_main == Some(HitId::BtnShuffle), cfg.shuffle, false, false, false);
                    let sc = if cfg.shuffle { self.active_tint_color() } else { rgba(0.92, 0.95, 1.0, 0.84) };
                    self.draw_icon_shuffle(r_shuf.x + 14.0, r_shuf.y + 14.0, sc);
                    ui.hits_main.push(HitBox { id: HitId::BtnShuffle, rect: r_shuf });
                }
                ControlBarItem::Speed => {
                    let r_spd = RectF::new(x, ctrl_y + 2.0, iw, 26.0);
                    let spd_active = (playback.speed - 1.0).abs() > 0.01;
                    self.draw_button_bg(r_spd, 8.0, ui.hovered_main == Some(HitId::BtnSpeed), spd_active, false, false, false);
                    let spd_txt = format!("{:.2}x", playback.speed).replace(".00x", "x").replace("0x", "x");
                    self.draw_text_tabular(&spd_txt, &self.res.fmt_small_center, r_spd, if spd_active { self.active_tint_color() } else { rgba(0.92, 0.95, 1.0, 0.86) });
                    ui.hits_main.push(HitBox { id: HitId::BtnSpeed, rect: r_spd });
                }
                ControlBarItem::Mute => {
                    let r_mute = RectF::new(x, ctrl_y + 1.0, bs, bs);
                    self.draw_button_bg(r_mute, 8.0, ui.hovered_main == Some(HitId::BtnMute), playback.muted, false, false, false);
                    self.draw_icon_volume(r_mute.x + 14.0, r_mute.y + 14.0, playback.volume, playback.muted, rgba(0.94, 0.97, 1.0, 0.92));
                    ui.hits_main.push(HitBox { id: HitId::BtnMute, rect: r_mute });
                }
                ControlBarItem::Volume => {
                    let slider_w = if show_pct {
                        (iw - pct_gap - pct_w).max(24.0)
                    } else {
                        iw
                    };
                    let r_vol = RectF::new(x, ctrl_y + 5.0, slider_w, 20.0);
                    ui.volume_bar_rect = r_vol;
                    ui.hits_main.push(HitBox { id: HitId::VolumeBar, rect: r_vol });
                    let vh = ui.hovered_main == Some(HitId::VolumeBar) || ui.dragging_volume;
                    self.draw_volume_slider(r_vol, playback.volume, cfg.volume_max, playback.muted, vh);
                    if show_pct {
                        let col = if playback.muted {
                            self.ink_disabled()
                        } else if playback.volume > 100.5 {
                            if self.is_light_glass() { rgba(0.72, 0.42, 0.02, 0.96) } else { rgba(0.98, 0.82, 0.50, 0.96) }
                        } else {
                            rgba(0.92, 0.95, 1.0, 0.84)
                        };
                        self.draw_text_tabular(
                            &format!("{}%", playback.volume.round() as i32),
                            &self.res.fmt_small_right,
                            RectF::new(r_vol.right() + pct_gap, ctrl_y, (x + iw - (r_vol.right() + pct_gap)).max(20.0), ctrl_h),
                            col,
                        );
                    }
                }
                ControlBarItem::Fullscreen => {
                    let r_fs = RectF::new(x, ctrl_y + 1.0, bs, bs);
                    self.draw_button_bg(r_fs, 8.0, ui.hovered_main == Some(HitId::BtnFullscreen), fullscreen, false, false, false);
                    self.draw_icon_fullscreen(r_fs.x + 14.0, r_fs.y + 14.0, fullscreen, rgba(0.94, 0.97, 1.0, 0.92));
                    ui.hits_main.push(HitBox { id: HitId::BtnFullscreen, rect: r_fs });
                }
            }
        }
    }

    // =========================================================================
    // 6. FLOATING THUMBNAIL PREVIEW & OSD TOAST PILL
    // =========================================================================
    pub fn draw_thumb_preview_window(
        &self,
        w: f32,
        h: f32,
        time_sec: f64,
        img: Option<&DecodedImage>,
        style: GlassStyle,
        thumb_cache: &mut Option<CachedBitmap>,
    ) {
        self.draw_thumb_preview_window_ex(w, h, time_sec, 1.0, img, style, thumb_cache);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_thumb_preview_window_ex(
        &self,
        w: f32,
        h: f32,
        time_sec: f64,
        fine_scrub_scale: f32,
        img: Option<&DecodedImage>,
        style: GlassStyle,
        thumb_cache: &mut Option<CachedBitmap>,
    ) {
        self.draw_liquid_glass_chrome(RectF::new(0.0, 0.0, w, h), 14.0, style);
        let time_txt = if fine_scrub_scale < 0.99 {
            let tag = if fine_scrub_scale <= 0.30 { "1/4x" } else { "1/2x" };
            format!("{} · {}", format_time(time_sec), tag)
        } else {
            format_time(time_sec)
        };
        if let Some(im) = img {
            // Concentric 6 DIP uniform margin on all 4 sides (outer r=14, inner r=8 -> 14 - 6 = 8)
            let pad = 6.0;
            let pill_h = 18.0;
            let gap = 4.0;
            let img_h = (h - pad * 2.0 - gap - pill_h).max(16.0);
            let img_r = RectF::new(pad, pad, (w - pad * 2.0).max(16.0), img_h);
            self.draw_rounded_image(thumb_cache, im, img_r, 8.0);
            // Crisp dark/light glass scrim pill behind timestamp so digits stay >= 7:1 over any refracted edge
            let tw = (self.res.measure_text_width_tabular(&time_txt, &self.res.fmt_small) + 14.0)
                .clamp(46.0, (w - pad * 2.0).max(46.0));
            let pill_r = RectF::new((w - tw) * 0.5, img_r.bottom() + gap, tw, pill_h);
            let scrim_col = if self.is_light_glass() {
                rgba(1.0, 1.0, 1.0, 0.62)
            } else {
                rgba(0.05, 0.07, 0.12, 0.56)
            };
            unsafe {
                self.rt.FillRoundedRectangle(&rr(pill_r, pill_h * 0.5), self.solid(scrim_col));
            }
            self.draw_text_tabular(&time_txt, &self.res.fmt_small_center, pill_r, self.ink_primary());
        } else {
            self.draw_text_tabular(&time_txt, &self.res.fmt_small_center, RectF::new(0.0, 0.0, w, h), self.ink_primary());
        }
    }

    pub fn draw_toast_window(&self, w: f32, h: f32, text: &str, style: GlassStyle) {
        self.draw_liquid_glass_chrome(RectF::new(0.0, 0.0, w, h), h * 0.5, style);
        self.draw_text(text, &self.res.fmt_small_center, RectF::new(12.0, 0.0, (w - 24.0).max(20.0), h), self.ink_primary());
    }

    pub fn draw_audio_toast_pill(&self, w: f32, h: f32, text: &str, style: GlassStyle) {
        let r = RectF::new(0.0, 0.0, w, h);
        unsafe {
            self.rt.FillRoundedRectangle(&rr(r, h * 0.5), self.solid(rgba(0.06, 0.08, 0.13, 0.90)));
        }
        self.draw_liquid_glass_chrome(r, h * 0.5, style);
        let text_w = (w - 24.0).max(20.0);
        let disp = self.res.middle_ellipsis(text, text_w, &self.res.fmt_small);
        self.draw_text(&disp, &self.res.fmt_small_center, RectF::new(12.0, 0.0, text_w, h), rgba(1.0, 1.0, 1.0, 0.99));
    }

    /// Computes a subtle, unobtrusive placement for the floating update notification capsule
    /// that avoids overlapping top chrome pills, bottom control bars, and album artwork.
    pub fn compute_update_banner_rect(
        lw: f32,
        lh: f32,
        is_audio_compact: bool,
        bar_pos: ControlBarPosition,
        bars_visible: bool,
    ) -> RectF {
        let h = if is_audio_compact { 34.0 } else { 38.0 };
        let max_w = if is_audio_compact { 460.0 } else { 420.0 };
        let w = (lw - 28.0).min(max_w).max(280.0).min((lw - 12.0).max(200.0));
        let x = (lw - w) * 0.5;
        let y = if is_audio_compact {
            (lh - h - 8.0).max(10.0)
        } else if bars_visible && bar_pos == ControlBarPosition::Top {
            142.0
        } else {
            56.0
        };
        RectF::new(x, y, w, h)
    }

    /// Draws the subtle Liquid Glass update notification pill (`Update` / `Skip` / `×`).
    pub fn draw_update_banner_pill(
        &self,
        w: f32,
        h: f32,
        status: &UpdateStatus,
        lang: UiLanguage,
        style: GlassStyle,
        hovered: Option<&HitId>,
        out_hits: &mut Vec<HitBox>,
    ) {
        out_hits.clear();
        let r = RectF::new(0.0, 0.0, w, h);
        let rad = h * 0.5;
        // Subtle frosted scrim keeps labels readable over bright scenes while preserving glass feel
        let scrim_a = match style {
            GlassStyle::UltraClear => 0.44,
            GlassStyle::Clear => 0.54,
            GlassStyle::Standard => 0.64,
            GlassStyle::Subtle => 0.74,
        };
        unsafe {
            self.rt.FillRoundedRectangle(&rr(r, rad), self.solid(rgba(0.05, 0.07, 0.12, scrim_a)));
        }
        self.draw_liquid_glass_chrome(r, rad, style);

        let cy = h * 0.5;
        let btn_h = (h - 10.0).clamp(22.0, 26.0);
        let btn_y = (h - btn_h) * 0.5;
        let mut rx = w - 8.0;

        // Subtle close ("×") button on far right (dismiss for this session)
        let close_w = btn_h;
        rx -= close_w;
        let r_close = RectF::new(rx, btn_y, close_w, btn_h);
        if !matches!(status, UpdateStatus::Applying { .. }) {
            let hov = hovered == Some(&HitId::UpdateBannerDismiss);
            self.draw_button_bg(r_close, btn_h * 0.5, hov, false, false, false, false);
            self.draw_icon_close(r_close.x + close_w * 0.5, cy, rgba(0.92, 0.96, 1.0, if hov { 0.98 } else { 0.76 }));
            out_hits.push(HitBox { id: HitId::UpdateBannerDismiss, rect: r_close });
            rx -= 5.0;
        }

        if let UpdateStatus::Available { .. } = status {
            // "Skip" button
            let skip_w = if is_en(lang) { 54.0 } else { 66.0 };
            rx -= skip_w;
            let r_skip = RectF::new(rx, btn_y, skip_w, btn_h);
            let hov_skip = hovered == Some(&HitId::UpdateBannerSkip);
            self.draw_button_bg(r_skip, btn_h * 0.5, hov_skip, false, false, false, true);
            self.draw_text(
                tr(lang, "スキップ", "Skip"),
                &self.res.fmt_small_center,
                r_skip,
                rgba(0.94, 0.97, 1.0, 0.92),
            );
            out_hits.push(HitBox { id: HitId::UpdateBannerSkip, rect: r_skip });
            rx -= 5.0;

            // Primary accent "Update" button
            let upd_w = if is_en(lang) { 64.0 } else { 58.0 };
            rx -= upd_w;
            let r_upd = RectF::new(rx, btn_y, upd_w, btn_h);
            let hov_upd = hovered == Some(&HitId::UpdateBannerApply);
            self.draw_button_bg(r_upd, btn_h * 0.5, hov_upd, false, true, false, false);
            self.draw_text(
                tr(lang, "更新", "Update"),
                &self.res.fmt_small_center,
                r_upd,
                self.primary_btn_text_color(),
            );
            out_hits.push(HitBox { id: HitId::UpdateBannerApply, rect: r_upd });
            rx -= 8.0;
        } else {
            rx -= 4.0;
        }

        // Accent status dot + concise message on left
        let dot_col = self.active_tint_color();
        unsafe {
            self.rt.FillEllipse(
                &D2D1_ELLIPSE { point: pt(15.0, cy), radiusX: 3.4, radiusY: 3.4 },
                self.solid(dot_col),
            );
        }
        let msg = match status {
            UpdateStatus::Available { info, .. } => {
                if is_en(lang) {
                    format!("Update v{} available", info.version)
                } else {
                    format!("v{} が利用可能", info.version)
                }
            }
            UpdateStatus::Downloading { info, received, total } => {
                let pct = if *total > 0 { (*received * 100 / *total).min(100) } else { 0 };
                if is_en(lang) {
                    format!("Downloading v{} · {}%", info.version, pct)
                } else {
                    format!("v{} を取得中 · {}%", info.version, pct)
                }
            }
            UpdateStatus::Applying { info } => {
                if is_en(lang) {
                    format!("Applying v{}...", info.version)
                } else {
                    format!("v{} を適用中...", info.version)
                }
            }
            _ => String::new(),
        };
        let text_x = 25.0;
        let text_w = (rx - text_x).max(0.0);
        if text_w >= 16.0 {
            let disp = self.res.middle_ellipsis(&msg, text_w, &self.res.fmt_small);
            self.draw_text(
                &disp,
                &self.res.fmt_small,
                RectF::new(text_x, 0.0, text_w, h),
                rgba(0.98, 0.99, 1.0, 0.96),
            );
        }

        // Slim bottom progress line during download
        if let UpdateStatus::Downloading { received, total, .. } = status {
            let frac = if *total > 0 {
                (*received as f32 / *total as f32).clamp(0.03, 1.0)
            } else {
                0.25
            };
            let track_x = 18.0;
            let track_w = (w - 36.0).max(24.0);
            let bar_r = RectF::new(track_x, h - 3.5, track_w * frac, 2.2);
            unsafe {
                self.rt.FillRoundedRectangle(&rr(bar_r, 1.1), self.solid(self.active_tint_color()));
            }
        }
    }

    // =========================================================================
    // 7. INDEPENDENT GLASS CONTEXT MENU & SUBMENU
    // =========================================================================
    pub fn draw_menu_window(
        &self,
        w: f32,
        h: f32,
        items: &[MenuEntry],
        hovered_idx: Option<usize>,
        hover_slide: Option<(f32, f32)>,
        style: GlassStyle,
        out_rects: &mut Vec<RectF>,
    ) {
        out_rects.clear();
        self.draw_glass_surface(RectF::new(0.0, 0.0, w, h), 14.0, style, GlassSurface::Menu);

        let pad_x = 6.0;
        let pad_y = 9.0;
        let item_h = 30.0;
        let sep_h = 9.0;

        // Gliding Liquid Glass hover highlight pill behind items
        if let Some((hy, ha)) = hover_slide {
            if ha > 0.01 {
                let hr = RectF::new(pad_x, hy, w - pad_x * 2.0, item_h);
                unsafe {
                    let fill_a = if self.is_liquid() { 0.16 * ha } else { 0.14 * ha };
                    let rim_a = if self.is_liquid() { 0.28 * ha } else { 0.18 * ha };
                    self.rt.FillRoundedRectangle(&rr(hr, 8.0), self.solid(rgba(1.0, 1.0, 1.0, fill_a)));
                    let inset = RectF::new(hr.x + 0.5, hr.y + 0.5, hr.w - 1.0, hr.h - 1.0);
                    self.rt.DrawRoundedRectangle(&rr(inset, 8.0), self.solid(rgba(1.0, 1.0, 1.0, rim_a)), 0.9, None);
                }
            }
        }

        let mut cy = pad_y;
        for (idx, item) in items.iter().enumerate() {
            if matches!(item.command, MenuCommand::Separator) {
                out_rects.push(RectF::default());
                unsafe {
                    self.rt.DrawLine(
                        pt(12.0, cy + sep_h * 0.5),
                        pt(w - 12.0, cy + sep_h * 0.5),
                        self.solid(rgba(1.0, 1.0, 1.0, if self.is_liquid() { 0.18 } else { 0.11 })),
                        1.0,
                        None,
                    );
                }
                cy += sep_h;
                continue;
            }

            let r = RectF::new(pad_x, cy, w - pad_x * 2.0, item_h);
            out_rects.push(r);
            let hov = hover_slide.is_none() && hovered_idx == Some(idx) && item.enabled;
            if hov {
                self.draw_button_bg(r, 8.0, true, false, false, false, false);
            }

            let txt_col = if item.enabled {
                rgba(0.97, 0.98, 1.0, 0.96)
            } else {
                rgba(0.80, 0.84, 0.90, 0.48)
            };

            if item.checked {
                self.draw_icon_check(r.x + 15.0, r.y + r.h * 0.5, self.active_tint_color());
            }

            let right_reserve = if item.has_submenu {
                24.0
            } else if !item.shortcut.is_empty() {
                self.res.measure_text_width(&item.shortcut, &self.res.fmt_small) + 22.0
            } else {
                10.0
            };

            self.draw_text(
                &item.label,
                &self.res.fmt_body,
                RectF::new(r.x + 29.0, r.y, (r.w - 29.0 - right_reserve).max(20.0), r.h),
                txt_col,
            );

            if item.has_submenu {
                self.draw_icon_chevron_right(r.right() - 12.0, r.y + r.h * 0.5, rgba(0.92, 0.95, 1.0, 0.84));
            } else if !item.shortcut.is_empty() {
                self.draw_text(
                    &item.shortcut,
                    &self.res.fmt_small_right,
                    RectF::new(r.right() - right_reserve, r.y, right_reserve - 10.0, r.h),
                    rgba(0.84, 0.88, 0.95, 0.78),
                );
            }
            cy += item_h;
        }
    }

    // =========================================================================
    // 8. INDEPENDENT GLASS SETTINGS WINDOW (4 CLEAN TABS)
    // =========================================================================
    // =========================================================================
    // 7b. FLOATING GLASS FOLDER PLAYLIST PANEL (Sortable)
    // =========================================================================
    pub fn draw_playlist_window(
        &self,
        w: f32,
        h: f32,
        playlist: &Playlist,
        cfg: &AppConfig,
        st: &mut PlaylistPanelState,
    ) {
        st.hits.clear();
        st.scroll_track = RectF::default();
        self.draw_glass_surface(RectF::new(0.0, 0.0, w, h), 16.0, cfg.glass_style, GlassSurface::Menu);

        let lang = cfg.ui_language;
        let query_norm = st.search_query.trim().to_lowercase();
        let filtered_indices: Vec<usize> = if query_norm.is_empty() {
            (0..playlist.items.len()).collect()
        } else {
            playlist
                .items
                .iter()
                .enumerate()
                .filter_map(|(i, path)| {
                    let name = playlist
                        .meta
                        .get(i)
                        .map(|m| m.name.as_str())
                        .or_else(|| path.file_name().and_then(|s| s.to_str()))
                        .unwrap_or("");
                    if name.to_lowercase().contains(&query_norm) {
                        Some(i)
                    } else {
                        None
                    }
                })
                .collect()
        };

        // Header
        let header_txt = if query_norm.is_empty() {
            format!("{} ({})", tr(lang, "フォルダ一覧", "Playlist"), playlist.items.len())
        } else {
            format!(
                "{} ({}/{})",
                tr(lang, "フォルダ一覧", "Playlist"),
                filtered_indices.len(),
                playlist.items.len()
            )
        };
        self.draw_text(
            &header_txt,
            &self.res.fmt_section,
            RectF::new(16.0, 12.0, w - 88.0, 22.0),
            rgba(0.98, 0.99, 1.0, 0.96),
        );
        let r_reload = RectF::new(w - 64.0, 10.0, 24.0, 24.0);
        self.draw_button_bg(r_reload, 12.0, st.hovered == Some(HitId::PlaylistReload), false, false, false, false);
        self.draw_icon_reload(r_reload.x + 12.0, r_reload.y + 12.0, rgba(0.95, 0.97, 1.0, 0.90));
        st.hits.push(HitBox { id: HitId::PlaylistReload, rect: r_reload });

        let r_close = RectF::new(w - 36.0, 10.0, 24.0, 24.0);
        self.draw_button_bg(r_close, 12.0, st.hovered == Some(HitId::PlaylistClose), false, false, true, false);
        self.draw_icon_clear_x(r_close.x + 12.0, r_close.y + 12.0, rgba(0.96, 0.98, 1.0, 0.90));
        st.hits.push(HitBox { id: HitId::PlaylistClose, rect: r_close });

        // Incremental search input bar
        let search_r = RectF::new(12.0, 38.0, w - 24.0, 26.0);
        st.search_rect = search_r;
        self.draw_recessed_well(search_r, 13.0);
        if st.search_focused {
            unsafe {
                self.rt.DrawRoundedRectangle(
                    &rr(search_r, 13.0),
                    self.solid(self.accent_hi(0.74)),
                    1.2,
                    None,
                );
            }
        }
        self.draw_icon_search(
            search_r.x + 13.0,
            search_r.y + search_r.h * 0.5,
            if st.search_focused { self.accent_hi(0.96) } else { rgba(0.82, 0.88, 0.96, 0.68) },
        );
        let has_query = !st.search_query.is_empty();
        let text_r = RectF::new(
            search_r.x + 26.0,
            search_r.y,
            (search_r.w - if has_query { 50.0 } else { 34.0 }).max(40.0),
            search_r.h,
        );
        if has_query {
            let shown = if st.search_focused {
                format!("{}|", st.search_query)
            } else {
                st.search_query.clone()
            };
            let disp = self.res.middle_ellipsis(&shown, text_r.w, &self.res.fmt_small);
            self.draw_text(&disp, &self.res.fmt_small, text_r, rgba(0.98, 0.99, 1.0, 0.96));
        } else {
            let ph = if st.search_focused {
                tr(lang, "キーワードを入力...|", "Type to filter...|")
            } else {
                tr(lang, "ファイル検索... (Ctrl+F)", "Search files... (Ctrl+F)")
            };
            self.draw_text(
                ph,
                &self.res.fmt_small,
                text_r,
                rgba(0.80, 0.86, 0.95, if st.search_focused { 0.62 } else { 0.46 }),
            );
        }
        st.hits.push(HitBox { id: HitId::PlaylistSearchBox, rect: search_r });
        if has_query {
            let r_clr = RectF::new(search_r.right() - 23.0, search_r.y + 3.0, 20.0, 20.0);
            self.draw_button_bg(r_clr, 10.0, st.hovered == Some(HitId::PlaylistSearchClear), false, false, false, false);
            self.draw_icon_clear_x(r_clr.x + 10.0, r_clr.y + 10.0, rgba(0.92, 0.96, 1.0, 0.86));
            st.hits.push(HitBox { id: HitId::PlaylistSearchClear, rect: r_clr });
        }

        // Sort bar: 4 compact pills + Asc/Desc button
        let sort_y = 70.0;
        let sort_h = 26.0;
        let dir_w = 28.0;
        let seg_box = RectF::new(12.0, sort_y, w - 24.0 - dir_w - 6.0, sort_h);
        self.draw_recessed_well(seg_box, 13.0);
        let opts = [
            (PlaylistSortBy::Name, PlaylistSortBy::Name.label(lang)),
            (PlaylistSortBy::Modified, PlaylistSortBy::Modified.label(lang)),
            (PlaylistSortBy::Size, PlaylistSortBy::Size.label(lang)),
            (PlaylistSortBy::Kind, PlaylistSortBy::Kind.label(lang)),
        ];
        let iw = (seg_box.w - 4.0) / opts.len() as f32;
        for (i, (by, lbl)) in opts.into_iter().enumerate() {
            let ir = RectF::new(seg_box.x + 2.0 + i as f32 * iw, seg_box.y + 2.0, iw, seg_box.h - 4.0);
            let active = playlist.sort_by == by;
            let hov = st.hovered == Some(HitId::PlaylistSort(by));
            if active || hov {
                self.draw_button_bg(ir, 11.0, hov, active, false, false, false);
            }
            self.draw_text(
                lbl,
                &self.res.fmt_small_center,
                ir,
                if active { rgba(1.0, 1.0, 1.0, 0.99) } else { rgba(0.84, 0.88, 0.95, 0.78) },
            );
            st.hits.push(HitBox { id: HitId::PlaylistSort(by), rect: ir });
        }

        let r_dir = RectF::new(seg_box.right() + 6.0, sort_y, dir_w, sort_h);
        self.draw_button_bg(r_dir, 13.0, st.hovered == Some(HitId::PlaylistSortDir), false, false, false, true);
        self.draw_icon_sort_dir(r_dir.x + dir_w * 0.5, r_dir.y + sort_h * 0.5, playlist.sort_asc, rgba(0.95, 0.97, 1.0, 0.94));
        st.hits.push(HitBox { id: HitId::PlaylistSortDir, rect: r_dir });

        // Thin divider
        let div_y = 102.0;
        unsafe {
            self.rt.DrawLine(
                pt(12.0, div_y),
                pt(w - 12.0, div_y),
                self.solid(rgba(1.0, 1.0, 1.0, if self.is_liquid() { 0.16 } else { 0.10 })),
                1.0,
                None,
            );
        }

        // Scrollable file list
        let list_area = RectF::new(10.0, 108.0, w - 20.0, (h - 118.0).max(32.0));
        let row_h = 30.0;
        let content_h = filtered_indices.len() as f32 * row_h + 4.0;
        st.max_scroll_y = (content_h - list_area.h).max(0.0);
        st.scroll_target = st.scroll_target.clamp(0.0, st.max_scroll_y);
        if let Some(a) = self.anim.filter(|_| !st.dragging_scroll) {
            st.scroll_y = a.playlist_scroll_y.value.clamp(0.0, st.max_scroll_y);
        } else {
            st.scroll_y = st.scroll_y.clamp(0.0, st.max_scroll_y);
        }

        let track_w = if st.max_scroll_y > 1.0 { 11.0 } else { 0.0 };
        let row_w = list_area.w - track_w;

        unsafe {
            self.rt.PushAxisAlignedClip(&r2d(list_area), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        if filtered_indices.is_empty() && !query_norm.is_empty() {
            self.draw_text(
                tr(lang, "一致するファイルがありません", "No matching files"),
                &self.res.fmt_small_center,
                list_area,
                rgba(0.84, 0.88, 0.96, 0.64),
            );
        } else {
            let mut y = list_area.y - st.scroll_y;
            for orig_idx in filtered_indices {
                let path = &playlist.items[orig_idx];
                let row = RectF::new(list_area.x, y + 1.0, row_w, row_h - 2.0);
                if let Some(vis) = row.intersect(list_area) {
                    let active = orig_idx == playlist.index;
                    let hov = st.hovered == Some(HitId::PlaylistItem(orig_idx));
                    if active || hov {
                        self.draw_button_bg(row, 8.0, hov, active, false, false, false);
                    }
                    if active {
                        unsafe {
                            self.rt.FillEllipse(
                                &D2D1_ELLIPSE { point: pt(row.x + 10.0, row.y + row.h * 0.5), radiusX: 3.0, radiusY: 3.0 },
                                self.solid(self.active_tint_color()),
                            );
                        }
                    }
                    self.draw_text_tabular(
                        &format!("{}", orig_idx + 1),
                        &self.res.fmt_small_right,
                        RectF::new(row.x + 14.0, row.y, 26.0, row.h),
                        if active { self.active_tint_color() } else { rgba(0.80, 0.84, 0.92, 0.60) },
                    );
                    let name = playlist
                        .meta
                        .get(orig_idx)
                        .map(|m| m.name.as_str())
                        .or_else(|| path.file_name().and_then(|s| s.to_str()))
                        .unwrap_or("");
                    let name_w = (row.w - 54.0).max(40.0);
                    let disp = self.res.middle_ellipsis(name, name_w, &self.res.fmt_small);
                    self.draw_text(
                        &disp,
                        &self.res.fmt_small,
                        RectF::new(row.x + 46.0, row.y, name_w, row.h),
                        if active { rgba(1.0, 1.0, 1.0, 0.99) } else { rgba(0.92, 0.95, 1.0, 0.88) },
                    );
                    st.hits.push(HitBox { id: HitId::PlaylistItem(orig_idx), rect: vis });
                }
                y += row_h;
            }
        }
        unsafe {
            self.rt.PopAxisAlignedClip();
        }

        if st.max_scroll_y > 1.0 {
            let track = RectF::new(list_area.right() - 5.0, list_area.y + 2.0, 5.0, list_area.h - 4.0);
            st.scroll_track = track;
            st.hits.push(HitBox {
                id: HitId::PlaylistScrollTrack,
                rect: RectF::new(track.x - 4.0, track.y, track.w + 8.0, track.h),
            });
            unsafe {
                self.rt.FillRoundedRectangle(&rr(track, 2.5), self.solid(rgba(0.0, 0.0, 0.0, 0.20)));
                let ratio = (list_area.h / content_h).clamp(0.14, 1.0);
                let th = (track.h * ratio).max(24.0);
                let ty = track.y + (track.h - th) * (st.scroll_y / st.max_scroll_y);
                let col = if st.dragging_scroll || st.hovered == Some(HitId::PlaylistScrollTrack) {
                    rgba(1.0, 1.0, 1.0, 0.66)
                } else {
                    rgba(1.0, 1.0, 1.0, 0.42)
                };
                self.rt.FillRoundedRectangle(&rr(RectF::new(track.x, ty, track.w, th), 2.5), self.solid(col));
            }
        }
    }

    // =========================================================================
    // 7c. FLOATING GLASS MEDIA INFO INSPECTOR
    // =========================================================================
    pub fn draw_info_window(
        &self,
        w: f32,
        h: f32,
        cfg: &AppConfig,
        st: &mut MediaInfoPanelState,
    ) {
        st.hits.clear();
        st.scroll_track = RectF::default();
        self.draw_glass_surface(RectF::new(0.0, 0.0, w, h), 16.0, cfg.glass_style, GlassSurface::Menu);

        let lang = cfg.ui_language;
        let copied = st.is_copied_flash();
        let copy_w = if copied { 78.0 } else { 68.0 };
        let r_close = RectF::new(w - 36.0, 11.0, 24.0, 24.0);
        let r_copy = RectF::new(r_close.x - 6.0 - copy_w, 11.0, copy_w, 24.0);

        let header_w = (r_copy.x - 24.0).max(120.0);
        self.draw_text(
            tr(lang, "メディア情報", "Media Info"),
            &self.res.fmt_section,
            RectF::new(16.0, 10.0, header_w, 22.0),
            rgba(0.98, 0.99, 1.0, 0.97),
        );
        if !st.snapshot.subtitle.is_empty() {
            let sub_disp = self.res.middle_ellipsis(&st.snapshot.subtitle, w - 32.0, &self.res.fmt_small);
            self.draw_text_tabular(
                &sub_disp,
                &self.res.fmt_small,
                RectF::new(16.0, 32.0, w - 32.0, 18.0),
                rgba(0.78, 0.86, 0.98, 0.78),
            );
        } else {
            self.draw_text(
                tr(lang, "再生中のファイル詳細", "Current file details"),
                &self.res.fmt_small,
                RectF::new(16.0, 32.0, w - 32.0, 18.0),
                rgba(0.78, 0.86, 0.98, 0.62),
            );
        }

        let copy_hov = st.hovered == Some(HitId::InfoCopy);
        self.draw_button_bg(r_copy, 12.0, copy_hov, copied, false, false, !copied);
        let cc = if copied { self.active_tint_color() } else { rgba(0.95, 0.97, 1.0, 0.92) };
        if copied {
            self.draw_icon_check(r_copy.x + 12.0, r_copy.y + 12.0, cc);
        } else {
            self.draw_icon_copy(r_copy.x + 12.0, r_copy.y + 12.0, cc);
        }
        self.draw_text(
            if copied { tr(lang, "コピー済", "Copied") } else { tr(lang, "コピー", "Copy") },
            &self.res.fmt_small,
            RectF::new(r_copy.x + 22.0, r_copy.y, r_copy.w - 26.0, r_copy.h),
            cc,
        );
        if !st.snapshot.sections.is_empty() {
            st.hits.push(HitBox { id: HitId::InfoCopy, rect: r_copy });
        }

        self.draw_button_bg(r_close, 12.0, st.hovered == Some(HitId::InfoClose), false, false, true, false);
        self.draw_icon_clear_x(r_close.x + 12.0, r_close.y + 12.0, rgba(0.96, 0.98, 1.0, 0.90));
        st.hits.push(HitBox { id: HitId::InfoClose, rect: r_close });

        let div_y = 56.0;
        unsafe {
            self.rt.DrawLine(
                pt(12.0, div_y),
                pt(w - 12.0, div_y),
                self.solid(rgba(1.0, 1.0, 1.0, if self.is_liquid() { 0.16 } else { 0.10 })),
                1.0,
                None,
            );
        }

        let list_area = RectF::new(12.0, 64.0, w - 24.0, (h - 76.0).max(40.0));
        if st.snapshot.sections.is_empty() {
            st.max_scroll_y = 0.0;
            st.scroll_y = 0.0;
            st.scroll_target = 0.0;
            self.draw_text(
                tr(lang, "再生中のメディアがありません", "No media loaded"),
                &self.res.fmt_small_center,
                list_area,
                rgba(0.84, 0.88, 0.95, 0.72),
            );
            return;
        }

        let row_h = 22.0_f32;
        let sec_header_h = 24.0_f32;
        let card_pad_b = 8.0_f32;
        let sec_gap = 10.0_f32;
        let mut content_h = 2.0_f32;
        for sec in &st.snapshot.sections {
            if sec.rows.is_empty() {
                continue;
            }
            content_h += sec_header_h + 4.0 + sec.rows.len() as f32 * row_h + card_pad_b + sec_gap;
        }

        st.max_scroll_y = (content_h - list_area.h).max(0.0);
        st.scroll_target = st.scroll_target.clamp(0.0, st.max_scroll_y);
        if let Some(a) = self.anim.filter(|_| !st.dragging_scroll) {
            st.scroll_y = a.info_scroll_y.value.clamp(0.0, st.max_scroll_y);
        } else {
            st.scroll_y = st.scroll_y.clamp(0.0, st.max_scroll_y);
        }

        let track_w = if st.max_scroll_y > 1.0 { 11.0 } else { 0.0 };
        let card_w = list_area.w - track_w;
        let label_w = 118.0_f32;
        let val_w = (card_w - label_w - 28.0).max(80.0);

        unsafe {
            self.rt.PushAxisAlignedClip(&r2d(list_area), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        let mut y = list_area.y - st.scroll_y;
        for sec in &st.snapshot.sections {
            if sec.rows.is_empty() {
                continue;
            }
            let card_h = sec_header_h + 4.0 + sec.rows.len() as f32 * row_h + card_pad_b;
            let card = RectF::new(list_area.x, y, card_w, card_h);
            if card.bottom() >= list_area.y - 4.0 && card.y <= list_area.bottom() + 4.0 {
                self.draw_recessed_well(card, 11.0);
                self.draw_text(
                    &sec.title,
                    &self.res.fmt_small,
                    RectF::new(card.x + 12.0, card.y + 4.0, card.w - 24.0, sec_header_h - 4.0),
                    self.active_tint_color(),
                );
                unsafe {
                    self.rt.DrawLine(
                        pt(card.x + 10.0, card.y + sec_header_h),
                        pt(card.right() - 10.0, card.y + sec_header_h),
                        self.solid(rgba(1.0, 1.0, 1.0, 0.09)),
                        1.0,
                        None,
                    );
                }
                let mut ry = card.y + sec_header_h + 4.0;
                for row in &sec.rows {
                    if ry + row_h >= list_area.y - 2.0 && ry <= list_area.bottom() + 2.0 {
                        self.draw_text(
                            &row.label,
                            &self.res.fmt_small,
                            RectF::new(card.x + 12.0, ry, label_w, row_h),
                            rgba(0.78, 0.84, 0.94, 0.72),
                        );
                        let disp_val = self.res.middle_ellipsis(&row.value, val_w, &self.res.fmt_small);
                        self.draw_text_tabular(
                            &disp_val,
                            &self.res.fmt_small,
                            RectF::new(card.x + 16.0 + label_w, ry, val_w, row_h),
                            rgba(0.96, 0.98, 1.0, 0.94),
                        );
                    }
                    ry += row_h;
                }
            }
            y += card_h + sec_gap;
        }
        unsafe {
            self.rt.PopAxisAlignedClip();
        }

        if st.max_scroll_y > 1.0 {
            let track = RectF::new(list_area.right() - 5.0, list_area.y + 2.0, 5.0, list_area.h - 4.0);
            st.scroll_track = track;
            st.hits.push(HitBox {
                id: HitId::InfoScrollTrack,
                rect: RectF::new(track.x - 4.0, track.y, track.w + 8.0, track.h),
            });
            unsafe {
                self.rt.FillRoundedRectangle(&rr(track, 2.5), self.solid(rgba(0.0, 0.0, 0.0, 0.20)));
                let ratio = (list_area.h / content_h).clamp(0.14, 1.0);
                let th = (track.h * ratio).max(24.0);
                let ty = track.y + (track.h - th) * (st.scroll_y / st.max_scroll_y);
                let col = if st.dragging_scroll || st.hovered == Some(HitId::InfoScrollTrack) {
                    rgba(1.0, 1.0, 1.0, 0.66)
                } else {
                    rgba(1.0, 1.0, 1.0, 0.42)
                };
                self.rt.FillRoundedRectangle(&rr(RectF::new(track.x, ty, track.w, th), 2.5), self.solid(col));
            }
        }
    }

    pub fn draw_settings_window(
        &self,
        w: f32,
        h: f32,
        cfg: &AppConfig,
        cfg_path_str: &str,
        st: &mut SettingsState,
    ) {
        st.hits.clear();
        st.seg_tracks.clear();
        st.toggle_tracks.clear();
        st.color_tracks.clear();
        st.eq_sliders.clear();
        st.cbar_preview_items.clear();
        st.cbar_tray_items.clear();
        st.hover_hints.clear();
        st.audio_device_dropdown_rect = RectF::default();
        st.accent_sv_rect = RectF::default();
        st.accent_hue_rect = RectF::default();
        st.scroll_track = RectF::default();
        st.max_scroll_y = 0.0;
        self.draw_glass_surface(RectF::new(0.0, 0.0, w, h), 18.0, cfg.glass_style, GlassSurface::Settings);

        let lang = cfg.ui_language;
        // Header with current version badge
        let title_txt = tr(lang, "設定", "Settings");
        let title_w = self.res.measure_text_width(title_txt, &self.res.fmt_heading).ceil() + 6.0;
        self.draw_text(
            title_txt,
            &self.res.fmt_heading,
            RectF::new(22.0, 14.0, title_w.min(180.0), 28.0),
            rgba(0.98, 0.99, 1.0, 0.98),
        );
        let ver_txt = format!("v{}", CURRENT_VERSION);
        let ver_w = (self.res.measure_text_width(&ver_txt, &self.res.fmt_small) + 16.0).clamp(48.0, 88.0);
        let ver_pill = RectF::new(22.0 + title_w.min(180.0) + 6.0, 18.0, ver_w, 20.0);
        self.draw_recessed_well(ver_pill, 10.0);
        self.draw_text_tabular(
            &ver_txt,
            &self.res.fmt_small_center,
            ver_pill,
            rgba(0.84, 0.90, 0.98, 0.84),
        );

        let r_close = RectF::new(w - 44.0, 14.0, 28.0, 28.0);
        self.draw_button_bg(r_close, 14.0, st.hovered == Some(HitId::SettingsClose), false, false, true, false);
        self.draw_icon_close(r_close.x + 14.0, r_close.y + 14.0, rgba(0.96, 0.98, 1.0, 0.94));
        st.hits.push(HitBox { id: HitId::SettingsClose, rect: r_close });

        // Clean symmetrical 5-tab pill bar with draggable, velocity-stretched Liquid Glass lens pill
        let tab_bar = RectF::new(20.0, 52.0, w - 40.0, 34.0);
        st.tab_bar_rect = tab_bar;
        self.draw_recessed_well(tab_bar, 17.0);
        let tabs = [
            (SettingsTab::Playback, tr(lang, "再生", "Playback")),
            (SettingsTab::Audio, tr(lang, "音声", "Audio")),
            (SettingsTab::Appearance, tr(lang, "外観", "Appearance")),
            (SettingsTab::Keybinds, tr(lang, "操作", "Controls")),
            (SettingsTab::AppsAndFiles, tr(lang, "一般", "General")),
        ];
        let seg_pad = 3.0;
        let seg_w = (tab_bar.w - seg_pad * 2.0) / tabs.len() as f32;
        let target_idx = match st.tab {
            SettingsTab::Playback => 0.0,
            SettingsTab::Audio => 1.0,
            SettingsTab::Appearance => 2.0,
            SettingsTab::Keybinds => 3.0,
            SettingsTab::AppsAndFiles => 4.0,
        };
        let active_tab_drag = st.dragging_tab && (st.tab_drag_on_active || st.tab_drag_moved);
        let slide_pos = if active_tab_drag {
            st.tab_drag_pos
        } else {
            self.anim.map(|a| a.settings_tab_pos.value).unwrap_or(target_idx)
        }
        .clamp(-0.18, (tabs.len() as f32 - 1.0) + 0.18);
        let press_t = self
            .anim
            .map(|a| a.settings_tab_press.value)
            .unwrap_or(if active_tab_drag { 1.0 } else { 0.0 })
            .clamp(0.0, 1.0);
        let stretch = self
            .anim
            .map(|a| a.settings_tab_stretch.value)
            .unwrap_or(0.0)
            .clamp(0.0, 1.0);

        let extra_w = press_t * 3.0 + stretch * 10.0;
        let extra_h = press_t * 2.0;
        let pill_base_x = tab_bar.x + seg_pad + slide_pos * seg_w;
        let pill_r = RectF::new(
            pill_base_x - extra_w * 0.5,
            tab_bar.y + seg_pad - extra_h * 0.5,
            seg_w + extra_w,
            tab_bar.h - seg_pad * 2.0 + extra_h,
        );
        let pill_rad = pill_r.h * 0.5;
        if press_t > 0.02 || stretch > 0.02 {
            let lift = press_t.max(stretch * 0.6);
            unsafe {
                let amb_r = RectF::new(pill_r.x - 1.0, pill_r.y + 3.5, pill_r.w + 2.0, pill_r.h + 2.0);
                self.rt.FillRoundedRectangle(
                    &rr(amb_r, pill_rad + 1.0),
                    self.solid(rgba(0.0, 0.0, 0.0, 0.18 * lift)),
                );
                let contact_r = RectF::new(pill_r.x, pill_r.y + 1.8, pill_r.w, pill_r.h + 0.5);
                self.rt.FillRoundedRectangle(
                    &rr(contact_r, pill_rad),
                    self.solid(rgba(0.0, 0.0, 0.0, 0.36 * lift)),
                );
            }
        }
        self.draw_button_bg(pill_r, pill_rad, press_t > 0.2, true, false, false, false);
        if self.is_liquid() && press_t > 0.04 {
            unsafe {
                let lens_r = RectF::new(pill_r.x + 1.0, pill_r.y + 1.0, pill_r.w - 2.0, pill_r.h - 2.0);
                self.rt.DrawRoundedRectangle(
                    &rr(lens_r, (pill_rad - 1.0).max(2.0)),
                    self.solid(rgba(1.0, 1.0, 1.0, 0.26 * press_t)),
                    1.0,
                    None,
                );
                let gx0 = pill_r.x + pill_rad * 0.55;
                let gx1 = pill_r.right() - pill_rad * 0.55;
                if gx1 > gx0 + 6.0 {
                    let gleam_y = pill_r.y + 1.2;
                    let stops = [
                        D2D1_GRADIENT_STOP { position: 0.0, color: rgba(1.0, 1.0, 1.0, 0.0) },
                        D2D1_GRADIENT_STOP { position: 0.5, color: rgba(1.0, 1.0, 1.0, 0.58 * press_t) },
                        D2D1_GRADIENT_STOP { position: 1.0, color: rgba(1.0, 1.0, 1.0, 0.0) },
                    ];
                    if let Some(gb) = self.linear_grad(pt(gx0, gleam_y), pt(gx1, gleam_y), &stops) {
                        self.rt.DrawLine(pt(gx0, gleam_y), pt(gx1, gleam_y), &gb, 1.15, None);
                    }
                }
            }
        }
        for (i, (tab, label)) in tabs.into_iter().enumerate() {
            let tr = RectF::new(tab_bar.x + seg_pad + i as f32 * seg_w, tab_bar.y + seg_pad, seg_w, tab_bar.h - seg_pad * 2.0);
            let active = st.tab == tab;
            let hov = !active_tab_drag && st.hovered == Some(HitId::SettingsTab(tab));
            if hov && !active {
                self.draw_button_bg(tr, 14.0, true, false, false, false, false);
            }
            let prox = (1.0 - (i as f32 - slide_pos).abs()).clamp(0.0, 1.0);
            let lbl_col = lerp_col(rgba(0.84, 0.88, 0.95, 0.72), rgba(1.0, 1.0, 1.0, 0.99), prox);
            self.draw_text(label, &self.res.fmt_small_center, tr, lbl_col);
            st.hits.push(HitBox { id: HitId::SettingsTab(tab), rect: tr });
        }

        // Reserve bottom 38px for the subtle hover-hint footer bar (except Keybinds which has its own footer)
        let has_hint_footer = st.tab != SettingsTab::Keybinds;
        let body_bottom_pad = if has_hint_footer { 142.0 } else { 118.0 };
        let body = RectF::new(22.0, 96.0, w - 44.0, (h - body_bottom_pad).max(120.0));
        let ct = self.anim.map(|a| a.settings_content_t.value).unwrap_or(1.0).clamp(0.0, 1.0);
        let dir = self.anim.map(|a| a.settings_content_dir).unwrap_or(1.0);
        let use_anim = ct < 0.995;
        let mut prev_tf = Matrix3x2::identity();
        if use_anim {
            unsafe {
                self.rt.GetTransform(&mut prev_tf);
                self.rt.PushAxisAlignedClip(&r2d(body), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                let mut tf = prev_tf;
                tf.M31 += (1.0 - ct) * 14.0 * dir * prev_tf.M11;
                self.rt.SetTransform(&tf);
                let lp = D2D1_LAYER_PARAMETERS {
                    contentBounds: r2d(body),
                    geometricMask: ManuallyDrop::new(None),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: Matrix3x2::identity(),
                    opacity: 0.30 + 0.70 * ct,
                    opacityBrush: ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS_NONE,
                };
                self.rt.PushLayer(&lp, None);
            }
        }
        match st.tab {
            SettingsTab::Playback => self.draw_tab_playback(body, cfg, st),
            SettingsTab::Audio => self.draw_tab_audio(body, cfg, st),
            SettingsTab::Appearance => self.draw_tab_appearance(body, cfg, st),
            SettingsTab::Keybinds => self.draw_tab_keybinds(body, cfg, st),
            SettingsTab::AppsAndFiles => self.draw_tab_apps_and_files(body, cfg, cfg_path_str, st),
        }
        if use_anim {
            unsafe {
                self.rt.PopLayer();
                self.rt.SetTransform(&prev_tf);
                self.rt.PopAxisAlignedClip();
            }
        }

        if has_hint_footer {
            st.active_hint = st
                .hover_cursor
                .and_then(|(cx, cy)| st.resolve_hint(cx, cy));
            let footer = RectF::new(20.0, h - 38.0, w - 40.0, 26.0);
            self.draw_recessed_well(footer, 11.0);
            let (hint_text, is_warn) = match &st.active_hint {
                Some((txt, disabled)) => (txt.as_str(), *disabled),
                None => {
                    let def = match st.tab {
                        SettingsTab::Audio => tr(
                            lang,
                            "項目にカーソルを合わせると説明を表示 · EQ スライダーはダブルクリックで 0 dB にリセット",
                            "Hover over any setting for details · Double-click EQ sliders to reset to 0 dB",
                        ),
                        SettingsTab::Playback => tr(
                            lang,
                            "項目にカーソルを合わせると説明を表示 · カラー調整はダブルクリックで 0 にリセット",
                            "Hover over any setting for details · Double-click color sliders to reset to 0",
                        ),
                        _ => tr(
                            lang,
                            "項目にカーソルを合わせると説明やヒントを表示します",
                            "Hover over any setting to see its description and tips",
                        ),
                    };
                    (def, false)
                }
            };
            let dot_col = if is_warn {
                rgba(1.0, 0.76, 0.34, 0.96)
            } else if st.active_hint.is_some() {
                self.accent_hi(0.92)
            } else {
                rgba(0.70, 0.78, 0.90, 0.50)
            };
            let txt_col = if is_warn {
                rgba(1.0, 0.88, 0.64, 0.96)
            } else if st.active_hint.is_some() {
                rgba(0.94, 0.97, 1.0, 0.94)
            } else {
                rgba(0.76, 0.82, 0.92, 0.68)
            };
            unsafe {
                self.rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: pt(footer.x + 12.0, footer.y + footer.h * 0.5),
                        radiusX: 3.0,
                        radiusY: 3.0,
                    },
                    self.solid(dot_col),
                );
            }
            let disp = self.res.middle_ellipsis(hint_text, footer.w - 30.0, &self.res.fmt_small);
            self.draw_text(
                &disp,
                &self.res.fmt_small,
                RectF::new(footer.x + 21.0, footer.y, footer.w - 28.0, footer.h),
                txt_col,
            );
        }
    }

    fn prepare_settings_scroll(&self, list_area: RectF, content_h: f32, st: &mut SettingsState) {
        st.max_scroll_y = (content_h - list_area.h).max(0.0);
        st.scroll_target = st.scroll_target.clamp(0.0, st.max_scroll_y);
        if let Some(a) = self.anim.filter(|_| !st.dragging_scroll) {
            st.scroll_y = a.settings_scroll_y.value.clamp(0.0, st.max_scroll_y);
        } else {
            st.scroll_y = st.scroll_y.clamp(0.0, st.max_scroll_y);
        }
    }

    fn draw_settings_scrollbar(&self, list_area: RectF, content_h: f32, st: &mut SettingsState) {
        if st.max_scroll_y <= 1.0 {
            return;
        }
        let track = RectF::new(list_area.right() - 6.0, list_area.y + 2.0, 5.0, list_area.h - 4.0);
        st.scroll_track = track;
        st.hits.push(HitBox {
            id: HitId::SettingsScrollTrack,
            rect: RectF::new(track.x - 5.0, track.y, track.w + 10.0, track.h),
        });
        unsafe {
            self.rt.FillRoundedRectangle(
                &rr(track, 2.5),
                self.solid(rgba(0.0, 0.0, 0.0, if self.is_liquid() { 0.20 } else { 0.14 })),
            );
            let ratio = (list_area.h / content_h).clamp(0.14, 1.0);
            let thumb_h = (track.h * ratio).max(26.0);
            let thumb_y = track.y + (track.h - thumb_h) * (st.scroll_y / st.max_scroll_y);
            let th_col = if st.dragging_scroll || st.hovered == Some(HitId::SettingsScrollTrack) {
                rgba(1.0, 1.0, 1.0, 0.66)
            } else {
                rgba(1.0, 1.0, 1.0, if self.is_liquid() { 0.44 } else { 0.28 })
            };
            let tr_thumb = RectF::new(track.x, thumb_y, track.w, thumb_h);
            self.rt.FillRoundedRectangle(&rr(tr_thumb, 2.5), self.solid(th_col));
            if self.is_liquid() {
                self.rt.DrawRoundedRectangle(&rr(tr_thumb, 2.5), self.solid(rgba(0.0, 0.0, 0.0, 0.16)), 0.75, None);
            }
        }
    }

    fn draw_settings_section_header(&self, x: f32, y: f32, w: f32, label: &str, draw_sep: bool, clip: RectF) -> f32 {
        let h = if draw_sep { 28.0 } else { 22.0 };
        let r = RectF::new(x, y, w, h);
        if r.intersect(clip).is_some() {
            let text_y = if draw_sep {
                unsafe {
                    self.rt.DrawLine(
                        pt(x, y + 6.0),
                        pt(x + w, y + 6.0),
                        self.solid(rgba(1.0, 1.0, 1.0, if self.is_liquid() { 0.18 } else { 0.12 })),
                        1.0,
                        None,
                    );
                }
                y + 10.0
            } else {
                y + 2.0
            };
            self.draw_text(
                label,
                &self.res.fmt_section,
                RectF::new(x + 2.0, text_y, w - 4.0, 18.0),
                rgba(0.86, 0.90, 0.98, 0.86),
            );
        }
        y + h + 4.0
    }

    fn draw_segmented_row_ex<T: Copy + PartialEq>(
        &self,
        row_idx: usize,
        x: f32,
        w: f32,
        y: f32,
        label: &str,
        hint: &str,
        disabled_reason: Option<&str>,
        current: T,
        options: &[(T, &str, HitId)],
        clip: RectF,
        st: &mut SettingsState,
    ) -> f32 {
        let row_h = 34.0;
        let row = RectF::new(x, y, w, row_h);
        let Some(vis_row) = row.intersect(clip) else {
            return y + row_h + 8.0;
        };
        let disabled = disabled_reason.is_some();
        if let Some(reason) = disabled_reason {
            st.hover_hints.push((vis_row, reason.to_string(), true));
        } else if !hint.is_empty() {
            st.hover_hints.push((vis_row, hint.to_string(), false));
        }

        let ctrl_w = (w * 0.55).clamp(210.0, 326.0);
        let lbl_col = if disabled {
            rgba(0.70, 0.75, 0.84, 0.44)
        } else {
            rgba(0.96, 0.98, 1.0, 0.95)
        };
        self.draw_text(
            label,
            &self.res.fmt_body_med,
            RectF::new(x, y, w - ctrl_w - 12.0, row_h),
            lbl_col,
        );

        let seg_box = RectF::new(x + w - ctrl_w, y + 2.0, ctrl_w, row_h - 4.0);
        self.draw_recessed_well(seg_box, 15.0);
        let pad = 2.0;
        let n = options.len().max(1);
        let iw = (seg_box.w - pad * 2.0) / n as f32;
        let cur_idx = options.iter().position(|(v, _, _)| *v == current).unwrap_or(0) as f32;

        if disabled {
            let thumb_r = RectF::new(
                seg_box.x + pad + cur_idx * iw,
                seg_box.y + pad,
                iw,
                seg_box.h - pad * 2.0,
            );
            unsafe {
                self.rt.FillRoundedRectangle(
                    &rr(thumb_r, thumb_r.h * 0.5),
                    self.solid(rgba(1.0, 1.0, 1.0, 0.08)),
                );
            }
            for (i, (val, txt, _)) in options.iter().enumerate() {
                let ir = RectF::new(seg_box.x + pad + i as f32 * iw, seg_box.y + pad, iw, seg_box.h - pad * 2.0);
                let active = *val == current;
                let tc = if active {
                    rgba(0.84, 0.88, 0.95, 0.48)
                } else {
                    rgba(0.72, 0.78, 0.88, 0.30)
                };
                self.draw_text(txt, &self.res.fmt_small_center, ir, tc);
            }
            return y + row_h + 8.0;
        }

        let ids: Vec<HitId> = options.iter().map(|(_, _, id)| id.clone()).collect();
        if seg_box.y >= clip.y - 2.0 && seg_box.bottom() <= clip.bottom() + 2.0 {
            st.seg_tracks.push((row_idx, seg_box, ids));
        }

        let dragging_this = st
            .dragging_seg
            .as_ref()
            .filter(|d| d.row_idx == row_idx && (d.on_active || d.moved))
            .map(|d| d.drag_pos);
        let slide_pos = dragging_this
            .unwrap_or_else(|| {
                self.anim
                    .and_then(|a| a.seg_pos.get(row_idx).map(|s| s.value))
                    .unwrap_or(cur_idx)
            })
            .clamp(-0.12, (n - 1) as f32 + 0.12);
        let press_t = self
            .anim
            .and_then(|a| a.seg_press.get(row_idx).map(|p| p.value))
            .unwrap_or(if dragging_this.is_some() { 1.0 } else { 0.0 })
            .clamp(0.0, 1.0);
        let extra = press_t * 2.0;
        let thumb_r = RectF::new(
            seg_box.x + pad + slide_pos * iw - extra * 0.5,
            seg_box.y + pad - extra * 0.5,
            iw + extra,
            seg_box.h - pad * 2.0 + extra,
        );
        self.draw_button_bg(thumb_r, thumb_r.h * 0.5, press_t > 0.2, true, false, false, false);

        for (i, (val, txt, id)) in options.iter().enumerate() {
            let ir = RectF::new(seg_box.x + pad + i as f32 * iw, seg_box.y + pad, iw, seg_box.h - pad * 2.0);
            let active = *val == current;
            let hov = dragging_this.is_none() && st.hovered.as_ref() == Some(id);
            if hov && !active {
                self.draw_button_bg(ir, 13.0, true, false, false, false, false);
            }
            let prox = (1.0 - (i as f32 - slide_pos).abs()).clamp(0.0, 1.0);
            let tc = lerp_col(rgba(0.84, 0.88, 0.95, 0.74), rgba(1.0, 1.0, 1.0, 0.99), prox);
            self.draw_text(txt, &self.res.fmt_small_center, ir, tc);
            if let Some(vis) = ir.intersect(clip) {
                st.hits.push(HitBox { id: id.clone(), rect: vis });
            }
        }
        y + row_h + 8.0
    }

    fn toggle_anim_idx(id: &HitId) -> usize {
        match id {
            HitId::ToggleThumbPreview => 0,
            HitId::ToggleAudioVis => 1,
            HitId::ToggleOsdToast => 2,
            HitId::ToggleShowTitlePill => 3,
            HitId::ToggleAlwaysOnTop => 4,
            HitId::ToggleHwdec => 5,
            HitId::TogglePitchCorrection => 6,
            HitId::ToggleHrSeek => 7,
            HitId::ToggleSubAutoLoad => 8,
            HitId::ToggleRememberVolume => 9,
            HitId::TogglePreventSleep => 10,
            HitId::ToggleEdgeDblClickSeek => 11,
            HitId::ToggleDynamicTransparency => 12,
            HitId::ToggleWavySeekbar => 13,
            HitId::ToggleProcessLoopback => 15,
            HitId::ToggleSmtc => 16,
            HitId::ToggleSingleInstance => 17,
            HitId::ToggleAutoCheckUpdates => 18,
            HitId::ToggleGaplessAudio => 19,
            HitId::ToggleAudioExclusive => 20,
            HitId::ToggleSkipSilence => 21,
            HitId::ToggleSleepFinishTrack => 22,
            HitId::ToggleSleepFadeOut => 23,
            HitId::ToggleAudioLimiter => 24,
            HitId::ToggleSeparateModeState => 25,
            HitId::ToggleAudioMicroFade => 26,
            HitId::ToggleHoldSpeed => 27,
            HitId::ToggleSmoothZoomPan => 28,
            HitId::ToggleHighRefreshAnim => 29,
            _ => 47,
        }
    }

    fn draw_toggle_row(
        &self,
        x: f32,
        w: f32,
        y: f32,
        label: &str,
        hint: &str,
        enabled: bool,
        id: HitId,
        clip: RectF,
        st: &mut SettingsState,
    ) -> f32 {
        self.draw_toggle_row_ex(x, w, y, label, hint, None, enabled, id, clip, st)
    }

    fn draw_toggle_row_ex(
        &self,
        x: f32,
        w: f32,
        y: f32,
        label: &str,
        hint: &str,
        disabled_reason: Option<&str>,
        enabled: bool,
        id: HitId,
        clip: RectF,
        st: &mut SettingsState,
    ) -> f32 {
        // Concise single-line toggle row (detailed explanation shown in footer bar on hover)
        let row_h = 34.0;
        let row = RectF::new(x, y, w, row_h);
        let Some(vis_row) = row.intersect(clip) else {
            return y + row_h + 6.0;
        };
        let disabled = disabled_reason.is_some();
        if let Some(reason) = disabled_reason {
            st.hover_hints.push((vis_row, reason.to_string(), true));
        } else if !hint.is_empty() {
            st.hover_hints.push((vis_row, hint.to_string(), false));
        }

        let hov = !disabled && st.dragging_toggle.is_none() && st.hovered.as_ref() == Some(&id);
        if hov {
            self.draw_button_bg(row, 10.0, true, false, false, false, false);
        }
        let sw_w = 42.0;
        let sw_h = 22.0;
        self.draw_text(
            label,
            &self.res.fmt_body_med,
            RectF::new(row.x, row.y, (row.w - sw_w - 12.0).max(60.0), row_h),
            if disabled {
                rgba(0.70, 0.75, 0.84, 0.44)
            } else {
                rgba(0.97, 0.98, 1.0, 0.96)
            },
        );

        let sw = RectF::new(row.right() - sw_w, row.y + (row_h - sw_h) * 0.5, sw_w, sw_h);
        let anim_idx = Self::toggle_anim_idx(&id);
        if !disabled && sw.y >= clip.y - 2.0 && sw.bottom() <= clip.bottom() + 2.0 {
            st.toggle_tracks.push((anim_idx, id.clone(), sw));
        }
        let drag_t = if disabled {
            None
        } else {
            st.dragging_toggle
                .as_ref()
                .filter(|d| d.anim_idx == anim_idx && d.moved)
                .map(|d| d.drag_t)
        };
        let t = if disabled {
            if enabled { 1.0 } else { 0.0 }
        } else {
            drag_t.unwrap_or_else(|| {
                self.anim
                    .map(|a| a.toggle_value(anim_idx, enabled))
                    .unwrap_or(if enabled { 1.0 } else { 0.0 })
            })
        };
        let press_t = if disabled {
            0.0
        } else {
            self.anim
                .and_then(|a| a.toggle_press.get(anim_idx).map(|p| p.value))
                .unwrap_or(if drag_t.is_some() { 1.0 } else { 0.0 })
                .clamp(0.0, 1.0)
        };
        let (fill, rim) = if disabled {
            (
                lerp_col(rgba(1.0, 1.0, 1.0, 0.08), self.accent_base(0.30), t),
                lerp_col(rgba(1.0, 1.0, 1.0, 0.14), self.accent_hi(0.34), t),
            )
        } else if self.is_liquid() {
            (
                lerp_col(rgba(1.0, 1.0, 1.0, 0.20), self.accent_base(0.86), t),
                lerp_col(rgba(1.0, 1.0, 1.0, 0.36), self.accent_hi(0.68), t),
            )
        } else {
            (
                lerp_col(rgba(1.0, 1.0, 1.0, 0.12), self.accent_base(0.64), t),
                lerp_col(rgba(1.0, 1.0, 1.0, 0.20), self.accent_hi(0.64), t),
            )
        };
        unsafe {
            self.rt.FillRoundedRectangle(&rr(sw, sw_h * 0.5), self.solid(fill));
            self.rt.DrawRoundedRectangle(&rr(sw, sw_h * 0.5), self.solid(rim), 1.0, None);
            let rx = lerp_f(7.6, 10.4, press_t);
            let ry = lerp_f(7.6, 8.2, press_t);
            let pad_k = rx + 3.4;
            let kx = lerp_f(sw.x + pad_k, sw.right() - pad_k, t.clamp(0.0, 1.0));
            let ky = sw.y + sw_h * 0.5;
            if self.is_liquid() && !disabled {
                self.rt.FillEllipse(
                    &D2D1_ELLIPSE { point: pt(kx, ky + 0.9 + press_t * 0.6), radiusX: rx + 0.4, radiusY: ry + 0.4 },
                    self.solid(rgba(0.0, 0.0, 0.0, 0.24 + press_t * 0.08)),
                );
            }
            self.rt.FillEllipse(
                &D2D1_ELLIPSE { point: pt(kx, ky), radiusX: rx, radiusY: ry },
                self.solid(rgba(1.0, 1.0, 1.0, if disabled { if enabled { 0.62 } else { 0.36 } } else { 0.98 })),
            );
        }
        if !disabled {
            st.hits.push(HitBox { id, rect: vis_row });
        }
        y + row_h + 6.0
    }

    fn draw_color_slider_row(
        &self,
        x: f32,
        w: f32,
        y: f32,
        label: &str,
        val: i32,
        param: VideoColorParam,
        lang: UiLanguage,
        clip: RectF,
        st: &mut SettingsState,
    ) -> f32 {
        let row_h = 34.0;
        let row = RectF::new(x, y, w, row_h);
        let Some(vis_row) = row.intersect(clip) else {
            return y + row_h + 6.0;
        };
        st.hover_hints.push((
            vis_row,
            tr(
                lang,
                "ドラッグまたは −/+ で調整 · ダブルクリックで 0 にリセット",
                "Drag or click −/+ to adjust · Double-click slider to reset to 0",
            )
            .into(),
            false,
        ));
        let ctrl_w = (w * 0.55).clamp(210.0, 326.0);
        self.draw_text(
            label,
            &self.res.fmt_body_med,
            RectF::new(x, y, w - ctrl_w - 12.0, row_h),
            rgba(0.96, 0.98, 1.0, 0.95),
        );

        let rx = x + w - ctrl_w;
        let btn_s = 24.0;
        let val_w = 40.0;
        let cy = y + row_h * 0.5;
        let r_minus = RectF::new(rx, cy - btn_s * 0.5, btn_s, btn_s);
        let r_plus = RectF::new(rx + ctrl_w - val_w - btn_s - 4.0, cy - btn_s * 0.5, btn_s, btn_s);
        let slider_x = r_minus.right() + 8.0;
        let slider_w = (r_plus.x - slider_x - 8.0).max(60.0);
        let slider_hit = RectF::new(slider_x, y + 4.0, slider_w, row_h - 8.0);
        let track = RectF::new(slider_x, cy - 2.5, slider_w, 5.0);

        let minus_id = HitId::VideoColorStep(param, -5);
        let plus_id = HitId::VideoColorStep(param, 5);
        let slide_id = HitId::VideoColorSlider(param);

        self.draw_button_bg(r_minus, 12.0, st.hovered.as_ref() == Some(&minus_id), false, false, false, true);
        self.draw_text("−", &self.res.fmt_small_center, r_minus, rgba(0.96, 0.98, 1.0, 0.94));
        if let Some(iv) = r_minus.intersect(clip) {
            st.hits.push(HitBox { id: minus_id, rect: iv });
        }

        self.draw_button_bg(r_plus, 12.0, st.hovered.as_ref() == Some(&plus_id), false, false, false, true);
        self.draw_text("+", &self.res.fmt_small_center, r_plus, rgba(0.96, 0.98, 1.0, 0.94));
        if let Some(iv) = r_plus.intersect(clip) {
            st.hits.push(HitBox { id: plus_id, rect: iv });
        }

        let frac = ((val.clamp(-100, 100) + 100) as f32 / 200.0).clamp(0.0, 1.0);
        let mid_x = track.x + track.w * 0.5;
        let kx = track.x + track.w * frac;
        let active_drag = st.dragging_color.map(|(p, _)| p) == Some(param);
        let hov_s = active_drag || st.hovered.as_ref() == Some(&slide_id);

        unsafe {
            self.rt.FillRoundedRectangle(&rr(track, 2.5), self.solid(rgba(1.0, 1.0, 1.0, 0.18)));
            // Center 0 tick
            self.rt.DrawLine(
                pt(mid_x, cy - 5.5),
                pt(mid_x, cy + 5.5),
                self.solid(rgba(1.0, 1.0, 1.0, 0.34)),
                1.0,
                None,
            );
            if val != 0 {
                let fx0 = mid_x.min(kx);
                let fw = (kx - mid_x).abs().max(2.0);
                self.rt.FillRoundedRectangle(
                    &rr(RectF::new(fx0, track.y, fw, track.h), 2.5),
                    self.solid(self.accent_hi(0.94)),
                );
            }
            let kr = if hov_s { 6.2 } else { 5.0 };
            self.rt.FillEllipse(
                &D2D1_ELLIPSE { point: pt(kx, cy + 0.8), radiusX: kr + 0.4, radiusY: kr + 0.4 },
                self.solid(rgba(0.0, 0.0, 0.0, 0.28)),
            );
            self.rt.FillEllipse(
                &D2D1_ELLIPSE { point: pt(kx, cy), radiusX: kr, radiusY: kr },
                self.solid(rgba(1.0, 1.0, 1.0, 0.98)),
            );
        }
        if slider_hit.y >= clip.y - 2.0 && slider_hit.bottom() <= clip.bottom() + 2.0 {
            st.color_tracks.push((param, slider_hit));
        }
        if let Some(iv) = slider_hit.intersect(clip) {
            st.hits.push(HitBox { id: slide_id, rect: iv });
        }

        let val_txt = if val > 0 { format!("+{}", val) } else { format!("{}", val) };
        let val_col = if val != 0 { self.active_tint_color() } else { rgba(0.84, 0.88, 0.95, 0.78) };
        self.draw_text_tabular(
            &val_txt,
            &self.res.fmt_small_center,
            RectF::new(rx + ctrl_w - val_w, y, val_w, row_h),
            val_col,
        );
        y + row_h + 6.0
    }

    fn draw_tab_playback(&self, body: RectF, cfg: &AppConfig, st: &mut SettingsState) {
        let lang = cfg.ui_language;
        let en = is_en(lang);
        // Sections: 5 headers (26+4*32=154) + 11 seg rows (462) + 9 compact toggles (360) + 4 color sliders (160) + sleep card (106) + pad
        let content_h = 158.0 + 11.0 * 42.0 + 9.0 * 40.0 + 4.0 * 40.0 + 106.0 + 20.0;
        self.prepare_settings_scroll(body, content_h, st);
        let row_w = if st.max_scroll_y > 1.0 { body.w - 14.0 } else { body.w };
        let x = body.x;

        unsafe {
            self.rt.PushAxisAlignedClip(&r2d(body), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        let mut y = body.y + 2.0 - st.scroll_y;
        y = self.draw_settings_section_header(x, y, row_w, tr(lang, "シーク・速度", "Seek & Speed"), false, body);
        y = self.draw_segmented_row_ex(
            0, x, row_w, y, tr(lang, "早送り・巻戻し", "Seek Step"),
            tr(lang, "左右キーやホイールシークで移動する秒数", "Seconds jumped on arrow keys or seek wheel"),
            None, cfg.seek_step_sec.round() as u32,
            &[
                (3, tr(lang, "3秒", "3s"), HitId::SetSeekStep(3)),
                (5, tr(lang, "5秒", "5s"), HitId::SetSeekStep(5)),
                (10, tr(lang, "10秒", "10s"), HitId::SetSeekStep(10)),
                (15, tr(lang, "15秒", "15s"), HitId::SetSeekStep(15)),
            ],
            body, st,
        );
        y = self.draw_segmented_row_ex(
            1, x, row_w, y, tr(lang, "微調整シーク", "Fine Seek"),
            tr(lang, "微調整シーク操作で移動する短い秒数", "Short jump step for fine seek actions"),
            None, cfg.seek_fine_sec.round() as u32,
            &[
                (1, tr(lang, "1秒", "1s"), HitId::SetSeekFine(1)),
                (2, tr(lang, "2秒", "2s"), HitId::SetSeekFine(2)),
                (5, tr(lang, "5秒", "5s"), HitId::SetSeekFine(5)),
            ],
            body, st,
        );
        y = self.draw_segmented_row_ex(
            15, x, row_w, y, tr(lang, "画面端・ロングシーク", "Long / Edge Seek"),
            tr(lang, "画面端ダブルクリックやロングシーク時の移動秒数", "Seconds jumped on long seek or edge double-click"),
            None, cfg.edge_seek_sec.round() as u32,
            &[
                (5, tr(lang, "5秒", "5s"), HitId::SetEdgeSeekSec(5)),
                (10, tr(lang, "10秒", "10s"), HitId::SetEdgeSeekSec(10)),
                (15, tr(lang, "15秒", "15s"), HitId::SetEdgeSeekSec(15)),
                (30, tr(lang, "30秒", "30s"), HitId::SetEdgeSeekSec(30)),
                (60, tr(lang, "60秒", "60s"), HitId::SetEdgeSeekSec(60)),
            ],
            body, st,
        );
        y = self.draw_segmented_row_ex(
            12, x, row_w, y, tr(lang, "再生速度の刻み", "Speed Step"),
            tr(lang, "速度変更ショートカット 1 回あたりの増減幅", "Increment when stepping playback speed"),
            None, (cfg.speed_step * 100.0).round() as u32,
            &[(5, "0.05x", HitId::SetSpeedStep(5)), (10, "0.10x", HitId::SetSpeedStep(10)), (25, "0.25x", HitId::SetSpeedStep(25))],
            body, st,
        );
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "精密シーク", "Exact Seeking"),
            tr(lang, "正確なフレーム位置へ移動（オフでキーフレーム優先・高速）", "Seek to exact frame position (off prefers faster keyframes)"),
            cfg.hr_seek, HitId::ToggleHrSeek, body, st,
        );
        let edge_s = cfg.edge_seek_sec.round() as i32;
        let edge_lbl = if en {
            format!("Edge double-click seek ({}s)", edge_s)
        } else {
            format!("画面端ダブルクリックシーク ({}秒)", edge_s)
        };
        let edge_hint = if en {
            format!("Double-click left or right 25% of player to jump ±{}s", edge_s)
        } else {
            format!("画面の左端・右端 25% をダブルクリックして ±{}秒シーク", edge_s)
        };
        y = self.draw_toggle_row(
            x, row_w, y, &edge_lbl, &edge_hint,
            cfg.edge_dblclick_seek, HitId::ToggleEdgeDblClickSeek, body, st,
        );
        let strict_lock_top = cfg.bit_perfect_mode == BitPerfectMode::Strict;
        let hold_disabled = if strict_lock_top {
            Some(tr(lang, "厳密ビットパーフェクト有効中は再生速度 1.00x 固定のため無効", "Disabled while Strict Bit-Perfect locks playback speed at 1.00x"))
        } else {
            None
        };
        y = self.draw_toggle_row_ex(
            x, row_w, y,
            tr(lang, "長押し倍速再生", "Hold-to-Speedup"),
            tr(lang, "動画画面の左クリック長押しまたは Space 長押し中だけ一時的に倍速再生", "Hold left-click on video or Spacebar while playing to temporarily speed up"),
            hold_disabled,
            cfg.hold_speed_enabled, HitId::ToggleHoldSpeed, body, st,
        );
        let hold_rate_disabled = if strict_lock_top {
            hold_disabled
        } else if !cfg.hold_speed_enabled {
            Some(tr(lang, "長押し倍速再生がオフのため無効", "Enable Hold-to-Speedup to configure speed"))
        } else {
            None
        };
        y = self.draw_segmented_row_ex(
            35, x, row_w, y, tr(lang, "長押し時の倍速", "Hold Speed Rate"),
            tr(lang, "長押し中に適用する再生速度", "Temporary playback rate while holding click or Spacebar"),
            hold_rate_disabled, (cfg.hold_speed_rate * 100.0).round() as u32,
            &[
                (150, "1.5x", HitId::SetHoldSpeedRate(150)),
                (200, "2.0x", HitId::SetHoldSpeedRate(200)),
                (250, "2.5x", HitId::SetHoldSpeedRate(250)),
                (300, "3.0x", HitId::SetHoldSpeedRate(300)),
            ],
            body, st,
        );

        y = self.draw_settings_section_header(x, y, row_w, tr(lang, "動作・画質", "Playback & Video"), true, body);
        y = self.draw_segmented_row_ex(
            4, x, row_w, y, tr(lang, "再生終了時", "On Track End"),
            tr(lang, "トラック終了時の動作（停止 / 次へ / 全曲ループ / 1曲ループ）", "Action when the current track reaches its end"),
            None, cfg.end_action,
            &[
                (EndAction::Stop, tr(lang, "停止", "Stop"), HitId::SetEndAction(EndAction::Stop)),
                (EndAction::NextFile, tr(lang, "次へ", "Next"), HitId::SetEndAction(EndAction::NextFile)),
                (EndAction::LoopAll, tr(lang, "全ループ", "Loop All"), HitId::SetEndAction(EndAction::LoopAll)),
                (EndAction::LoopOne, tr(lang, "1曲", "Loop One"), HitId::SetEndAction(EndAction::LoopOne)),
            ],
            body, st,
        );
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "音楽・動画で再生状態を分離", "Separate Audio & Video State"),
            tr(lang, "音楽モードと動画モードで音量・ミュート・シャッフル・ループ・再生速度を個別に保持", "Keep volume, mute, shuffle, loop, and playback speed independent between audio and video modes"),
            cfg.separate_mode_playback_state, HitId::ToggleSeparateModeState, body, st,
        );
        y = self.draw_segmented_row_ex(
            5, x, row_w, y, tr(lang, "起動時サイズ", "Startup Window"),
            tr(lang, "起動時や動画切替時のウィンドウサイズ調整方法", "Window sizing behavior on startup and file load"),
            None, cfg.startup_size,
            &[
                (StartupSizeMode::RememberLast, StartupSizeMode::RememberLast.label(lang), HitId::SetStartupSize(StartupSizeMode::RememberLast)),
                (StartupSizeMode::FitVideo, StartupSizeMode::FitVideo.label(lang), HitId::SetStartupSize(StartupSizeMode::FitVideo)),
            ],
            body, st,
        );
        y = self.draw_segmented_row_ex(
            6, x, row_w, y, tr(lang, "画質プロファイル", "Video Scaling"),
            tr(lang, "動画スケーリング品質（高画質ほど鮮明・軽量ほど省電力）", "Video scaling shader quality vs GPU usage"),
            None, cfg.quality_profile,
            &[
                (QualityProfile::Lightweight, QualityProfile::Lightweight.label(lang), HitId::SetQualityProfile(QualityProfile::Lightweight)),
                (QualityProfile::Balanced, QualityProfile::Balanced.label(lang), HitId::SetQualityProfile(QualityProfile::Balanced)),
                (QualityProfile::HighSharp, QualityProfile::HighSharp.label(lang), HitId::SetQualityProfile(QualityProfile::HighSharp)),
            ],
            body, st,
        );
        y = self.draw_segmented_row_ex(
            18, x, row_w, y, tr(lang, "スライドショー間隔", "Slideshow Interval"),
            tr(lang, "画像スライドショー時の自動送り間隔", "Seconds per image during slideshow playback"),
            None, cfg.slideshow_interval_sec.round() as u32,
            &[
                (2, tr(lang, "2秒", "2s"), HitId::SetSlideshowInterval(2)),
                (4, tr(lang, "4秒", "4s"), HitId::SetSlideshowInterval(4)),
                (6, tr(lang, "6秒", "6s"), HitId::SetSlideshowInterval(6)),
                (10, tr(lang, "10秒", "10s"), HitId::SetSlideshowInterval(10)),
                (20, tr(lang, "20秒", "20s"), HitId::SetSlideshowInterval(20)),
            ],
            body, st,
        );
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "ハードウェアデコード", "Hardware Decoding"),
            tr(lang, "GPU (D3D11VA) を使用して低負荷・省電力で動画をデコード", "Use GPU D3D11VA decoding for lower CPU and power usage"),
            cfg.hwdec_enabled, HitId::ToggleHwdec, body, st,
        );
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "滑らかなズーム・パン", "Smooth Zoom & Pan"),
            tr(lang, "静止画・動画の拡大縮小とドラッグ移動に慣性スプリング補間を適用", "Apply spring interpolation and gentle inertia to zoom and pan"),
            cfg.smooth_zoom_pan, HitId::ToggleSmoothZoomPan, body, st,
        );

        let color_hdr_y = y;
        y = self.draw_settings_section_header(x, y, row_w, tr(lang, "映像カラー", "Video Color"), true, body);
        if cfg.has_custom_video_color() {
            let r_clr_reset = RectF::new(x + row_w - 86.0, color_hdr_y + 8.0, 86.0, 22.0);
            if let Some(iv) = r_clr_reset.intersect(body) {
                self.draw_button_bg(r_clr_reset, 11.0, st.hovered == Some(HitId::VideoColorReset), false, false, false, true);
                self.draw_text(tr(lang, "リセット", "Reset"), &self.res.fmt_small_center, r_clr_reset, rgba(0.95, 0.98, 1.0, 0.92));
                st.hits.push(HitBox { id: HitId::VideoColorReset, rect: iv });
            }
        }
        for &param in VideoColorParam::ALL {
            y = self.draw_color_slider_row(x, row_w, y, param.label(lang), cfg.video_color_value(param), param, lang, body, st);
        }

        y = self.draw_settings_section_header(x, y, row_w, tr(lang, "字幕", "Subtitles"), true, body);
        let sub_pct = (cfg.sub_scale * 100.0).round() as u32;
        y = self.draw_segmented_row_ex(
            13, x, row_w, y, tr(lang, "字幕サイズ", "Subtitle Size"),
            tr(lang, "字幕テキストの表示倍率", "Display scale for subtitle text"),
            None, sub_pct,
            &[
                (80, tr(lang, "小", "Small"), HitId::SetSubScale(80)),
                (100, tr(lang, "標準", "Normal"), HitId::SetSubScale(100)),
                (125, tr(lang, "大", "Large"), HitId::SetSubScale(125)),
                (150, tr(lang, "特大", "XL"), HitId::SetSubScale(150)),
            ],
            body, st,
        );
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "外部字幕を自動読込", "Auto-Load Subtitles"),
            tr(lang, "同フォルダの同名 SRT / ASS 字幕を自動で読み込み", "Automatically load matching SRT / ASS files in the same folder"),
            cfg.sub_auto_load, HitId::ToggleSubAutoLoad, body, st,
        );

        // Sleep Timer section
        y = self.draw_settings_section_header(x, y, row_w, tr(lang, "スリープタイマー", "Sleep Timer"), true, body);
        {
            let card_h = 96.0;
            let card = RectF::new(x, y, row_w, card_h);
            if let Some(vis_card) = card.intersect(body) {
                st.hover_hints.push((
                    vis_card,
                    tr(lang, "指定時間後に再生を一時停止（OS スリープ抑止も自動解除）", "Pauses playback after the timer expires").into(),
                    false,
                ));
                self.draw_recessed_well(card, 12.0);
                let pad = 10.0;
                let ix = card.x + pad;
                let iw = (card.w - pad * 2.0).max(120.0);
                let r1_y = card.y + 8.0;

                let status_txt = if st.sleep_timer_active {
                    if st.sleep_timer_waiting_track_end {
                        tr(lang, "稼働中 · 曲の最後で一時停止", "Active · Pausing at track end").to_string()
                    } else {
                        let m = st.sleep_timer_remaining_sec / 60;
                        let s = st.sleep_timer_remaining_sec % 60;
                        if en {
                            format!("Active · {:02}:{:02} remaining", m, s)
                        } else {
                            format!("稼働中 · 残り {:02}:{:02}", m, s)
                        }
                    }
                } else {
                    tr(lang, "オフ（満了時に一時停止）", "Off (pauses when expired)").to_string()
                };
                let dot_col = if st.sleep_timer_active {
                    rgba(0.38, 0.86, 1.0, 0.98)
                } else {
                    rgba(0.68, 0.74, 0.84, 0.55)
                };
                unsafe {
                    self.rt.FillEllipse(
                        &D2D1_ELLIPSE { point: pt(ix + 5.0, r1_y + 11.0), radiusX: 3.5, radiusY: 3.5 },
                        self.solid(dot_col),
                    );
                }
                let cancel_w = if st.sleep_timer_active { 66.0 } else { 0.0 };
                let st_disp = self.res.middle_ellipsis(&status_txt, iw - cancel_w - 20.0, &self.res.fmt_small);
                self.draw_text_tabular(
                    &st_disp,
                    &self.res.fmt_small,
                    RectF::new(ix + 14.0, r1_y, iw - cancel_w - 18.0, 22.0),
                    rgba(0.95, 0.98, 1.0, if st.sleep_timer_active { 0.98 } else { 0.76 }),
                );
                if st.sleep_timer_active {
                    let r_can = RectF::new(ix + iw - cancel_w, r1_y, cancel_w, 22.0);
                    let hov = st.hovered == Some(HitId::SleepTimerCancel);
                    self.draw_button_bg(r_can, 10.0, hov, false, false, hov, true);
                    self.draw_text(tr(lang, "解除", "Cancel"), &self.res.fmt_small_center, r_can, rgba(1.0, 0.88, 0.88, 0.95));
                    if let Some(iv) = r_can.intersect(body) {
                        st.hits.push(HitBox { id: HitId::SleepTimerCancel, rect: iv });
                    }
                }

                let r2_y = r1_y + 28.0;
                let presets: [u32; 5] = [15, 30, 45, 60, 90];
                let gap = 6.0;
                let pw = (iw - gap * 4.0) / 5.0;
                for (i, &mins) in presets.iter().enumerate() {
                    let pr = RectF::new(ix + i as f32 * (pw + gap), r2_y, pw, 22.0);
                    let id = HitId::SleepTimerStart(mins);
                    let hov = st.hovered.as_ref() == Some(&id);
                    self.draw_button_bg(pr, 10.0, hov, false, false, false, true);
                    let lbl = if en { format!("{}m", mins) } else { format!("{}分", mins) };
                    self.draw_text(&lbl, &self.res.fmt_small_center, pr, rgba(0.95, 0.98, 1.0, 0.92));
                    if let Some(iv) = pr.intersect(body) {
                        st.hits.push(HitBox { id, rect: iv });
                    }
                }

                let r3_y = r2_y + 28.0;
                let step_btns = [
                    (HitId::SleepTimerAdjustMin(-5), "−5"),
                    (HitId::SleepTimerAdjustMin(-1), "−1"),
                ];
                let mut cx = ix;
                for (id, lbl) in step_btns {
                    let br = RectF::new(cx, r3_y, 38.0, 22.0);
                    self.draw_button_bg(br, 10.0, st.hovered.as_ref() == Some(&id), false, false, false, true);
                    self.draw_text(lbl, &self.res.fmt_small_center, br, rgba(0.95, 0.98, 1.0, 0.90));
                    if let Some(iv) = br.intersect(body) {
                        st.hits.push(HitBox { id, rect: iv });
                    }
                    cx += 42.0;
                }
                let val_r = RectF::new(cx, r3_y, 76.0, 22.0);
                self.draw_recessed_well(val_r, 10.0);
                let cust_lbl = if en {
                    format!("{} min", cfg.sleep_timer_last_min)
                } else {
                    format!("{} 分", cfg.sleep_timer_last_min)
                };
                self.draw_text_tabular(&cust_lbl, &self.res.fmt_small_center, val_r, rgba(0.96, 0.98, 1.0, 0.96));
                cx += 80.0;
                for (id, lbl) in [(HitId::SleepTimerAdjustMin(1), "+1"), (HitId::SleepTimerAdjustMin(5), "+5")] {
                    let br = RectF::new(cx, r3_y, 38.0, 22.0);
                    self.draw_button_bg(br, 10.0, st.hovered.as_ref() == Some(&id), false, false, false, true);
                    self.draw_text(lbl, &self.res.fmt_small_center, br, rgba(0.95, 0.98, 1.0, 0.90));
                    if let Some(iv) = br.intersect(body) {
                        st.hits.push(HitBox { id, rect: iv });
                    }
                    cx += 42.0;
                }
                let start_r = RectF::new(cx + 4.0, r3_y, (ix + iw - cx - 4.0).max(64.0), 22.0);
                let hov_st = st.hovered == Some(HitId::SleepTimerStartCustom);
                self.draw_button_bg(start_r, 10.0, hov_st, true, false, false, false);
                self.draw_text(
                    if st.sleep_timer_active {
                        tr(lang, "再設定", "Restart")
                    } else {
                        tr(lang, "開始", "Start")
                    },
                    &self.res.fmt_small_center,
                    start_r,
                    rgba(1.0, 1.0, 1.0, 0.99),
                );
                if let Some(iv) = start_r.intersect(body) {
                    st.hits.push(HitBox { id: HitId::SleepTimerStartCustom, rect: iv });
                }
            }
            y += card_h + 10.0;
        }
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "曲の最後まで待って停止", "Finish Current Track"),
            tr(lang, "満了時に曲が再生中なら最後まで待ってから一時停止", "Wait until the current track ends before pausing"),
            cfg.sleep_timer_finish_track, HitId::ToggleSleepFinishTrack, body, st,
        );
        let strict_lock = cfg.bit_perfect_mode == BitPerfectMode::Strict;
        let fade_disabled = if strict_lock {
            Some(tr(lang, "厳密ビットパーフェクト有効中は音量 100% 固定のためフェード不可", "Disabled while Strict Bit-Perfect locks volume at 100%"))
        } else {
            None
        };
        y = self.draw_toggle_row_ex(
            x, row_w, y,
            tr(lang, "フェードアウト", "Fade Out Volume"),
            tr(lang, "終了前に徐々に音量を下げ、一時停止後に元の音量へ復元", "Gently lowers volume before pausing and restores it afterward"),
            fade_disabled,
            cfg.sleep_timer_fade_out, HitId::ToggleSleepFadeOut, body, st,
        );
        let fade_dur_disabled = if strict_lock {
            fade_disabled
        } else if !cfg.sleep_timer_fade_out {
            Some(tr(lang, "フェードアウトがオフのため無効", "Enable Fade Out Volume to configure duration"))
        } else {
            None
        };
        let _ = self.draw_segmented_row_ex(
            31, x, row_w, y, tr(lang, "フェード時間", "Fade Duration"),
            tr(lang, "フェードアウトにかける秒数（曲終了待ち時は曲末に合わせて調整）", "Seconds spent fading out before pausing"),
            fade_dur_disabled, cfg.sleep_timer_fade_sec,
            &[
                (10, tr(lang, "10秒", "10s"), HitId::SetSleepFadeSec(10)),
                (15, tr(lang, "15秒", "15s"), HitId::SetSleepFadeSec(15)),
                (30, tr(lang, "30秒", "30s"), HitId::SetSleepFadeSec(30)),
                (60, tr(lang, "60秒", "60s"), HitId::SetSleepFadeSec(60)),
            ],
            body, st,
        );
        unsafe {
            self.rt.PopAxisAlignedClip();
        }
        self.draw_settings_scrollbar(body, content_h, st);
    }

    fn draw_tab_audio(&self, body: RectF, cfg: &AppConfig, st: &mut SettingsState) {
        let lang = cfg.ui_language;
        let eq_status_h = if st.eq_status_msg.is_empty() { 0.0 } else { 18.0 };
        let est_iw = (body.w - 14.0 - 20.0).max(120.0);
        let active_band_count = if cfg.eq_custom_enabled {
            cfg.custom_eq.bands.len()
        } else {
            EqProfile::from_preset(cfg.eq_preset).bands.len()
        };
        let peq_chip_rows = Self::compute_peq_chip_rows(active_band_count, est_iw);
        let peq_chips_h = (peq_chip_rows as f32) * 26.0 + 4.0;
        let eq_card_h = match st.eq_editor_mode {
            EqEditorMode::Graphic10 => 386.0 + eq_status_h,
            EqEditorMode::Parametric => 382.0 + peq_chips_h + eq_status_h,
        };
        let dev_items_count = 1 + st
            .audio_devices
            .iter()
            .filter(|d| !d.name.is_empty() && d.name != "auto")
            .count();
        const DEV_DROPDOWN_MAX_ROWS: usize = 7;
        let dev_total_list_h = 10.0 + (dev_items_count as f32) * 26.0;
        let dev_visible_list_h = dev_total_list_h.min(10.0 + (DEV_DROPDOWN_MAX_ROWS as f32) * 26.0);
        let dev_dropdown_h = if st.audio_device_dropdown_open {
            st.audio_device_dropdown_max_scroll = (dev_total_list_h - dev_visible_list_h).max(0.0);
            st.audio_device_dropdown_scroll = st
                .audio_device_dropdown_scroll
                .clamp(0.0, st.audio_device_dropdown_max_scroll);
            dev_visible_list_h + 8.0
        } else {
            st.audio_device_dropdown_rect = RectF::default();
            st.audio_device_dropdown_max_scroll = 0.0;
            st.audio_device_dropdown_scroll = 0.0;
            0.0
        };
        // 5 headers (154) + device row (44 + dropdown) + signal card (72)
        // + 18 seg rows (756) + EQ preset grid (86) + EQ studio (eq_card_h + 10) + 9 compact toggles (360) + pad (20)
        let content_h =
            154.0 + 44.0 + dev_dropdown_h + 72.0 + 18.0 * 42.0 + 86.0 + eq_card_h + 10.0 + 9.0 * 40.0 + 20.0;
        self.prepare_settings_scroll(body, content_h, st);
        let row_w = if st.max_scroll_y > 1.0 { body.w - 14.0 } else { body.w };
        let x = body.x;

        let bp_on = cfg.bit_perfect_mode.is_active();
        let strict_on = cfg.bit_perfect_mode == BitPerfectMode::Strict;
        let bp_reason = if bp_on {
            Some(tr(
                lang,
                "ビットパーフェクト有効中はバイパスされます",
                "Bypassed while Bit-Perfect mode is active",
            ))
        } else {
            None
        };
        let excl_effective = cfg.audio_exclusive || bp_on || cfg.dsd_output_mode == DsdOutputMode::Dop;
        let norm_mode = cfg.effective_loudness_norm_mode();

        unsafe {
            self.rt.PushAxisAlignedClip(&r2d(body), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        let mut y = body.y + 2.0 - st.scroll_y;
        y = self.draw_settings_section_header(x, y, row_w, tr(lang, "出力・シグナルパス", "Output & Signal Path"), false, body);

        // Output device dropdown selector row
        {
            let row_h = 36.0;
            let row = RectF::new(x, y, row_w, row_h);
            if let Some(vis_row) = row.intersect(body) {
                st.hover_hints.push((
                    vis_row,
                    tr(
                        lang,
                        "クリックで出力デバイス一覧を開いて選択 · 右のボタンで一覧を再取得",
                        "Click to pick from all detected audio outputs · Refresh button re-scans devices",
                    )
                    .into(),
                    false,
                ));
                let ctrl_w = (row_w * 0.55).clamp(210.0, 326.0);
                self.draw_text(
                    tr(lang, "出力デバイス", "Output Device"),
                    &self.res.fmt_body_med,
                    RectF::new(x, y, row_w - ctrl_w - 12.0, row_h),
                    rgba(0.96, 0.98, 1.0, 0.95),
                );
                let rx = x + row_w - ctrl_w;
                let cy = y + row_h * 0.5;
                let btn_s = 26.0;
                let r_ref = RectF::new(rx + ctrl_w - btn_s, cy - btn_s * 0.5, btn_s, btn_s);
                let dev_box = RectF::new(rx, cy - 14.0, (r_ref.x - rx - 6.0).max(120.0), 28.0);
                let hov_dd = st.hovered == Some(HitId::AudioDeviceDropdownToggle);
                self.draw_button_bg(dev_box, 12.0, hov_dd, st.audio_device_dropdown_open, false, false, true);

                let active_label = if cfg.audio_device.is_empty() || cfg.audio_device == "auto" {
                    tr(lang, "システム既定 (自動)", "System Default (Auto)").to_string()
                } else {
                    st.audio_devices
                        .iter()
                        .find(|d| d.name == cfg.audio_device)
                        .map(|d| d.description.clone())
                        .unwrap_or_else(|| cfg.audio_device.clone())
                };
                let disp = self.res.middle_ellipsis(&active_label, dev_box.w - 30.0, &self.res.fmt_small);
                self.draw_text(
                    &disp,
                    &self.res.fmt_small,
                    RectF::new(dev_box.x + 10.0, dev_box.y, dev_box.w - 28.0, dev_box.h),
                    rgba(0.96, 0.98, 1.0, 0.96),
                );
                let arrow_txt = if st.audio_device_dropdown_open { "▴" } else { "▾" };
                self.draw_text(
                    arrow_txt,
                    &self.res.fmt_small_center,
                    RectF::new(dev_box.right() - 22.0, dev_box.y, 18.0, dev_box.h),
                    rgba(0.86, 0.92, 1.0, 0.86),
                );
                if let Some(iv) = dev_box.intersect(body) {
                    st.hits.push(HitBox { id: HitId::AudioDeviceDropdownToggle, rect: iv });
                }

                self.draw_button_bg(r_ref, 13.0, st.hovered == Some(HitId::AudioDeviceRefresh), false, false, false, true);
                self.draw_icon_reset(r_ref.x + btn_s * 0.5, r_ref.y + btn_s * 0.5, rgba(0.94, 0.97, 1.0, 0.90));
                if let Some(iv) = r_ref.intersect(body) {
                    st.hits.push(HitBox { id: HitId::AudioDeviceRefresh, rect: iv });
                }
            }
            y += row_h + 8.0;

            if st.audio_device_dropdown_open {
                let list_h = dev_visible_list_h;
                let list_box = RectF::new(x, y - 2.0, row_w, list_h);
                st.audio_device_dropdown_rect = list_box.intersect(body).unwrap_or_default();
                if list_box.intersect(body).is_some() {
                    self.draw_recessed_well(list_box, 12.0);
                    let inner_clip = RectF::new(
                        list_box.x + 2.0,
                        list_box.y + 4.0,
                        (list_box.w - 4.0).max(1.0),
                        (list_box.h - 8.0).max(1.0),
                    );
                    let has_dd_scroll = st.audio_device_dropdown_max_scroll > 0.5;
                    let item_w = if has_dd_scroll { list_box.w - 18.0 } else { list_box.w - 12.0 };
                    let mut iy = list_box.y + 5.0 - st.audio_device_dropdown_scroll;
                    let cur_dev = if cfg.audio_device.trim().is_empty() {
                        "auto"
                    } else {
                        cfg.audio_device.trim()
                    };

                    let mut entries: Vec<(usize, String, bool)> = Vec::with_capacity(dev_items_count);
                    entries.push((
                        0,
                        tr(lang, "システム既定 (自動)", "System Default (Auto)").to_string(),
                        cur_dev == "auto",
                    ));
                    for (raw_i, d) in st.audio_devices.iter().enumerate() {
                        if d.name.is_empty() || d.name == "auto" {
                            continue;
                        }
                        entries.push((raw_i + 1, d.description.clone(), cur_dev == d.name));
                    }

                    unsafe {
                        self.rt.PushAxisAlignedClip(&r2d(inner_clip), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    }
                    for (sel_id, label, is_cur) in entries {
                        let ir = RectF::new(list_box.x + 6.0, iy, item_w, 24.0);
                        if let Some(vis_ir) = ir.intersect(inner_clip) {
                            let id = HitId::AudioDeviceSelect(sel_id);
                            let hov = st.hovered.as_ref() == Some(&id);
                            if is_cur || hov {
                                self.draw_button_bg(ir, 8.0, hov, is_cur, false, false, false);
                            }
                            if is_cur {
                                self.draw_text(
                                    "✓",
                                    &self.res.fmt_small_center,
                                    RectF::new(ir.x + 4.0, ir.y, 16.0, ir.h),
                                    rgba(1.0, 1.0, 1.0, 0.98),
                                );
                            }
                            let disp = self.res.middle_ellipsis(&label, ir.w - 28.0, &self.res.fmt_small);
                            self.draw_text(
                                &disp,
                                &self.res.fmt_small,
                                RectF::new(ir.x + 22.0, ir.y, ir.w - 28.0, ir.h),
                                if is_cur { rgba(1.0, 1.0, 1.0, 0.99) } else { rgba(0.90, 0.94, 1.0, 0.88) },
                            );
                            if let Some(iv) = vis_ir.intersect(body) {
                                st.hits.push(HitBox { id, rect: iv });
                            }
                        }
                        iy += 26.0;
                    }
                    unsafe {
                        self.rt.PopAxisAlignedClip();
                    }
                    if has_dd_scroll {
                        let track_h = (list_box.h - 16.0).max(20.0);
                        let thumb_h = ((list_box.h / dev_total_list_h) * track_h).clamp(18.0, track_h);
                        let frac = (st.audio_device_dropdown_scroll / st.audio_device_dropdown_max_scroll).clamp(0.0, 1.0);
                        let thumb_y = list_box.y + 8.0 + frac * (track_h - thumb_h);
                        let thumb_r = RectF::new(list_box.right() - 7.0, thumb_y, 3.0, thumb_h);
                        unsafe {
                            self.rt.FillRoundedRectangle(
                                &rr(thumb_r, 1.5),
                                self.solid(rgba(1.0, 1.0, 1.0, 0.34)),
                            );
                        }
                    }
                }
                y += list_h + 8.0;
            }
        }

        // Live Signal Path verification card
        {
            let card_h = 62.0;
            let card = RectF::new(x, y, row_w, card_h);
            if let Some(vis_card) = card.intersect(body) {
                st.hover_hints.push((
                    vis_card,
                    tr(
                        lang,
                        "再生中の実測サンプルレート・出力方式・適用中の DSP をリアルタイム表示",
                        "Live verification of active output backend, sample rate, and DSP chain",
                    )
                    .into(),
                    false,
                ));
                self.draw_recessed_well(card, 12.0);
                let sp = &st.audio_signal_path;
                let (dot_col, pill_bg, pill_rim) = match sp.badge {
                    SignalPathBadge::BitPerfectStrict | SignalPathBadge::BitPerfectBypass => (
                        rgba(0.32, 0.92, 0.62, 0.98),
                        rgba(0.18, 0.55, 0.36, 0.30),
                        rgba(0.38, 0.95, 0.66, 0.44),
                    ),
                    SignalPathBadge::DsdDop => (
                        rgba(0.76, 0.56, 1.0, 0.98),
                        rgba(0.46, 0.28, 0.78, 0.34),
                        rgba(0.80, 0.62, 1.0, 0.48),
                    ),
                    SignalPathBadge::Upsampled => (
                        rgba(0.38, 0.78, 1.0, 0.98),
                        rgba(0.18, 0.44, 0.72, 0.32),
                        rgba(0.44, 0.82, 1.0, 0.44),
                    ),
                    SignalPathBadge::Fallback => (
                        rgba(1.0, 0.74, 0.32, 0.98),
                        rgba(0.68, 0.44, 0.14, 0.32),
                        rgba(1.0, 0.78, 0.38, 0.46),
                    ),
                    SignalPathBadge::Idle | SignalPathBadge::Standard => (
                        rgba(0.78, 0.84, 0.94, 0.88),
                        rgba(1.0, 1.0, 1.0, 0.08),
                        rgba(1.0, 1.0, 1.0, 0.16),
                    ),
                };
                let badge_label = if sp.badge_text.is_empty() {
                    tr(lang, "待機中 · 標準出力", "Ready · Standard Output")
                } else {
                    sp.badge_text.as_str()
                };
                let badge_w = (self.res.measure_text_width(badge_label, &self.res.fmt_small) + 26.0)
                    .clamp(112.0, card.w - 20.0);
                let pill_r = RectF::new(card.x + 10.0, card.y + 7.0, badge_w, 20.0);
                unsafe {
                    self.rt.FillRoundedRectangle(&rr(pill_r, 10.0), self.solid(pill_bg));
                    self.rt.DrawRoundedRectangle(&rr(pill_r, 10.0), self.solid(pill_rim), 0.85, None);
                    self.rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: pt(pill_r.x + 10.0, pill_r.y + pill_r.h * 0.5),
                            radiusX: 3.2,
                            radiusY: 3.2,
                        },
                        self.solid(dot_col),
                    );
                }
                self.draw_text(
                    badge_label,
                    &self.res.fmt_small,
                    RectF::new(pill_r.x + 18.0, pill_r.y, pill_r.w - 22.0, pill_r.h),
                    rgba(0.97, 0.99, 1.0, 0.96),
                );
                let detail_txt = if sp.detail_line.is_empty() {
                    tr(lang, "再生時に実測レート・フォーマットを表示", "Play media to inspect live sample rate & format")
                } else {
                    sp.detail_line.as_str()
                };
                let detail_disp = self.res.middle_ellipsis(detail_txt, card.w - 22.0, &self.res.fmt_small);
                self.draw_text(
                    &detail_disp,
                    &self.res.fmt_small,
                    RectF::new(card.x + 11.0, card.y + 29.0, card.w - 22.0, 16.0),
                    rgba(0.94, 0.97, 1.0, 0.93),
                );
                if !sp.sub_line.is_empty() {
                    let sub_disp = self.res.middle_ellipsis(&sp.sub_line, card.w - 22.0, &self.res.fmt_small);
                    self.draw_text(
                        &sub_disp,
                        &self.res.fmt_small,
                        RectF::new(card.x + 11.0, card.y + 44.0, card.w - 22.0, 15.0),
                        rgba(0.76, 0.82, 0.92, 0.78),
                    );
                }
            }
            y += card_h + 10.0;
        }

        y = self.draw_segmented_row_ex(
            22, x, row_w, y, tr(lang, "ビットパーフェクト", "Bit-Perfect"),
            tr(lang, "DSP バイパス＋WASAPI 排他で DAC へ直送（厳密は音量 100%・速度 1x 固定）", "WASAPI Exclusive + full DSP bypass (Strict also locks volume 100% and 1.0x speed)"),
            None, cfg.bit_perfect_mode,
            &[
                (BitPerfectMode::Off, BitPerfectMode::Off.label(lang), HitId::SetBitPerfectMode(BitPerfectMode::Off)),
                (BitPerfectMode::DspBypass, BitPerfectMode::DspBypass.label(lang), HitId::SetBitPerfectMode(BitPerfectMode::DspBypass)),
                (BitPerfectMode::Strict, BitPerfectMode::Strict.label(lang), HitId::SetBitPerfectMode(BitPerfectMode::Strict)),
            ],
            body, st,
        );
        let buf_disabled = if !excl_effective {
            Some(tr(lang, "WASAPI 排他・ビットパーフェクト・DoP のいずれかが有効なときに調整可能", "Available when WASAPI Exclusive, Bit-Perfect, or DSD DoP is enabled"))
        } else {
            None
        };
        y = self.draw_segmented_row_ex(
            23, x, row_w, y, tr(lang, "排他バッファ", "Exclusive Buffer"),
            tr(lang, "WASAPI 排他出力時のバッファ長（音切れ時は「安定 50ms」を推奨）", "WASAPI exclusive buffer size (use Safe 50ms if dropouts occur)"),
            buf_disabled, cfg.wasapi_buffer_mode,
            &[
                (WasapiBufferMode::Default, WasapiBufferMode::Default.label(lang), HitId::SetWasapiBufferMode(WasapiBufferMode::Default)),
                (WasapiBufferMode::Min, WasapiBufferMode::Min.label(lang), HitId::SetWasapiBufferMode(WasapiBufferMode::Min)),
                (WasapiBufferMode::Safe50ms, WasapiBufferMode::Safe50ms.label(lang), HitId::SetWasapiBufferMode(WasapiBufferMode::Safe50ms)),
            ],
            body, st,
        );
        y = self.draw_segmented_row_ex(
            28, x, row_w, y, tr(lang, "DSD 出力", "DSD Output"),
            tr(lang, "DSF / DFF 再生時に PCM 変換または DoP パススルーを選択（非対応 DAC は自動復帰）", "Choose PCM conversion or DoP passthrough for DSF/DFF (auto-fallbacks if unsupported)"),
            None, cfg.dsd_output_mode,
            &[
                (DsdOutputMode::Pcm, DsdOutputMode::Pcm.label(lang), HitId::SetDsdOutputMode(DsdOutputMode::Pcm)),
                (DsdOutputMode::Dop, DsdOutputMode::Dop.label(lang), HitId::SetDsdOutputMode(DsdOutputMode::Dop)),
            ],
            body, st,
        );
        let excl_disabled = if bp_on {
            Some(tr(lang, "ビットパーフェクト有効中は自動で排他出力になります", "Automatically forced ON while Bit-Perfect is enabled"))
        } else {
            None
        };
        y = self.draw_toggle_row_ex(
            x, row_w, y,
            tr(lang, "WASAPI 排他モード", "WASAPI Exclusive"),
            tr(lang, "Windows ミキサーを回避して DAC へ直接出力（ビジュアライザはダミー動作へ切替）", "Bypass Windows mixer for direct DAC output (visualizer switches to smooth fallback)"),
            excl_disabled,
            if bp_on { true } else { cfg.audio_exclusive },
            HitId::ToggleAudioExclusive, body, st,
        );

        y = self.draw_settings_section_header(x, y, row_w, tr(lang, "アップサンプリング・音質", "Upsampling & Quality"), true, body);
        y = self.draw_segmented_row_ex(
            24, x, row_w, y, tr(lang, "アップサンプリング", "Upsampling"),
            tr(lang, "音声のサンプルレートを高精度リサンプリング（整数倍は 44.1k/48k 系を厳密維持）", "Upsample audio via SoX (Integer preserves strict 44.1k / 48k families)"),
            bp_reason, cfg.audio_upsample_mode,
            &[
                (AudioUpsampleMode::Off, AudioUpsampleMode::Off.label(lang), HitId::SetAudioUpsampleMode(AudioUpsampleMode::Off)),
                (AudioUpsampleMode::IntegerMultiple, AudioUpsampleMode::IntegerMultiple.label(lang), HitId::SetAudioUpsampleMode(AudioUpsampleMode::IntegerMultiple)),
                (AudioUpsampleMode::Fixed96k, AudioUpsampleMode::Fixed96k.label(lang), HitId::SetAudioUpsampleMode(AudioUpsampleMode::Fixed96k)),
                (AudioUpsampleMode::Fixed192k, AudioUpsampleMode::Fixed192k.label(lang), HitId::SetAudioUpsampleMode(AudioUpsampleMode::Fixed192k)),
                (AudioUpsampleMode::Fixed384k, AudioUpsampleMode::Fixed384k.label(lang), HitId::SetAudioUpsampleMode(AudioUpsampleMode::Fixed384k)),
            ],
            body, st,
        );
        let ceil_disabled = if bp_on {
            bp_reason
        } else if cfg.audio_upsample_mode != AudioUpsampleMode::IntegerMultiple {
            Some(tr(lang, "アップサンプリング「整数倍」選択時のみ有効", "Only applies when Upsampling is set to Integer"))
        } else {
            None
        };
        y = self.draw_segmented_row_ex(
            25, x, row_w, y, tr(lang, "整数倍の上限", "Integer Ceiling"),
            tr(lang, "整数倍アップサンプリング時の最大サンプルレート上限", "Maximum rate ceiling for integer-multiple upsampling"),
            ceil_disabled, cfg.audio_upsample_max_rate,
            &[
                (AudioUpsampleMaxRate::K96, AudioUpsampleMaxRate::K96.label(), HitId::SetAudioUpsampleMaxRate(AudioUpsampleMaxRate::K96)),
                (AudioUpsampleMaxRate::K192, AudioUpsampleMaxRate::K192.label(), HitId::SetAudioUpsampleMaxRate(AudioUpsampleMaxRate::K192)),
                (AudioUpsampleMaxRate::K384, AudioUpsampleMaxRate::K384.label(), HitId::SetAudioUpsampleMaxRate(AudioUpsampleMaxRate::K384)),
                (AudioUpsampleMaxRate::K768, AudioUpsampleMaxRate::K768.label(), HitId::SetAudioUpsampleMaxRate(AudioUpsampleMaxRate::K768)),
            ],
            body, st,
        );
        let sox_disabled = if bp_on {
            bp_reason
        } else if cfg.audio_upsample_mode == AudioUpsampleMode::Off
            && cfg.audio_quality == AudioQualityProfile::Standard
        {
            Some(tr(lang, "高精度リサンプリングまたはアップサンプリング有効時に適用", "Applies when High-Precision resampling or Upsampling is enabled"))
        } else {
            None
        };
        y = self.draw_segmented_row_ex(
            26, x, row_w, y, tr(lang, "SoX フィルタ", "SoX Filter"),
            tr(lang, "SoX リサンプラの計算精度と通過帯域特性（28bit / Cheby / 33bit）", "SoX resampler filter precision and passband response"),
            sox_disabled, cfg.sox_filter_mode,
            &[
                (SoxFilterMode::Standard, SoxFilterMode::Standard.label(lang), HitId::SetSoxFilterMode(SoxFilterMode::Standard)),
                (SoxFilterMode::Chebyshev, SoxFilterMode::Chebyshev.label(lang), HitId::SetSoxFilterMode(SoxFilterMode::Chebyshev)),
                (SoxFilterMode::Ultra33, SoxFilterMode::Ultra33.label(lang), HitId::SetSoxFilterMode(SoxFilterMode::Ultra33)),
            ],
            body, st,
        );
        y = self.draw_segmented_row_ex(
            27, x, row_w, y, tr(lang, "出力ビット形式", "Bit Format"),
            tr(lang, "DAC へ渡すサンプル形式（自動 / 32-bit Float / 32-bit PCM）", "Output sample format sent to audio backend"),
            bp_reason, cfg.audio_output_format,
            &[
                (AudioOutputFormat::Auto, AudioOutputFormat::Auto.label(lang), HitId::SetAudioOutputFormat(AudioOutputFormat::Auto)),
                (AudioOutputFormat::Float32, AudioOutputFormat::Float32.label(lang), HitId::SetAudioOutputFormat(AudioOutputFormat::Float32)),
                (AudioOutputFormat::Int32, AudioOutputFormat::Int32.label(lang), HitId::SetAudioOutputFormat(AudioOutputFormat::Int32)),
            ],
            body, st,
        );
        y = self.draw_segmented_row_ex(
            19, x, row_w, y, tr(lang, "リサンプリング", "Resampling"),
            tr(lang, "標準または SoX 高精度リサンプリングを選択", "Standard vs high-precision SoX audio resampler"),
            bp_reason, cfg.audio_quality,
            &[
                (AudioQualityProfile::Standard, AudioQualityProfile::Standard.label(lang), HitId::SetAudioQuality(AudioQualityProfile::Standard)),
                (AudioQualityProfile::HighPrecision, AudioQualityProfile::HighPrecision.label(lang), HitId::SetAudioQuality(AudioQualityProfile::HighPrecision)),
            ],
            body, st,
        );
        let rg_disabled = if bp_on {
            bp_reason
        } else if norm_mode != LoudnessNormMode::Off {
            Some(tr(
                lang,
                "音量正規化が有効なため無効（二重適用防止）",
                "Disabled while Loudness Norm is active",
            ))
        } else {
            None
        };
        y = self.draw_segmented_row_ex(
            20, x, row_w, y, tr(lang, "ReplayGain", "ReplayGain"),
            tr(lang, "ファイルに埋め込まれた音量タグ（トラック／アルバム）を適用", "Apply embedded ReplayGain track or album tags"),
            rg_disabled, cfg.replaygain,
            &[
                (ReplayGainMode::Off, ReplayGainMode::Off.label(lang), HitId::SetReplayGain(ReplayGainMode::Off)),
                (ReplayGainMode::Track, ReplayGainMode::Track.label(lang), HitId::SetReplayGain(ReplayGainMode::Track)),
                (ReplayGainMode::Album, ReplayGainMode::Album.label(lang), HitId::SetReplayGain(ReplayGainMode::Album)),
            ],
            body, st,
        );

        y = self.draw_settings_section_header(x, y, row_w, tr(lang, "イコライザ・処理", "Equalizer & Processing"), true, body);

        // Equalizer preset grid (7 built-in presets + Custom button in 4x2 grid)
        {
            let lbl_r = RectF::new(x, y, row_w, 20.0);
            if lbl_r.intersect(body).is_some() {
                self.draw_text(
                    tr(lang, "イコライザ", "Equalizer"),
                    &self.res.fmt_body_med,
                    lbl_r,
                    if bp_on { rgba(0.70, 0.75, 0.84, 0.44) } else { rgba(0.96, 0.98, 1.0, 0.95) },
                );
            }
            y += 22.0;
            let eq_well = RectF::new(x, y, row_w, 56.0);
            if let Some(vis_well) = eq_well.intersect(body) {
                if let Some(reason) = bp_reason {
                    st.hover_hints.push((vis_well, reason.to_string(), true));
                } else {
                    st.hover_hints.push((
                        vis_well,
                        tr(lang, "プリセット切替またはカスタムで自由な GEQ / PEQ を編集", "Pick an EQ preset or switch to Custom GEQ / PEQ").into(),
                        false,
                    ));
                }
                self.draw_recessed_well(eq_well, 12.0);
                let pad = 6.0;
                let gap = 6.0;
                let bw = (eq_well.w - pad * 2.0 - gap * 3.0) / 4.0;
                for (idx, &preset) in EqPreset::ALL.iter().enumerate() {
                    let r_idx = idx / 4;
                    let c_idx = idx % 4;
                    let br = RectF::new(
                        eq_well.x + pad + c_idx as f32 * (bw + gap),
                        eq_well.y + 4.0 + r_idx as f32 * 26.0,
                        bw,
                        22.0,
                    );
                    let id = HitId::SetEqPreset(preset);
                    let active = !cfg.eq_custom_enabled && cfg.eq_preset == preset;
                    let hov = !bp_on && st.hovered.as_ref() == Some(&id);
                    if active || hov {
                        if bp_on {
                            unsafe {
                                self.rt.FillRoundedRectangle(&rr(br, 11.0), self.solid(rgba(1.0, 1.0, 1.0, 0.08)));
                            }
                        } else {
                            self.draw_button_bg(br, 11.0, hov, active, false, false, false);
                        }
                    }
                    let tc = if bp_on {
                        rgba(0.76, 0.80, 0.88, if active { 0.48 } else { 0.30 })
                    } else if active {
                        rgba(1.0, 1.0, 1.0, 0.99)
                    } else {
                        rgba(0.84, 0.88, 0.95, 0.78)
                    };
                    self.draw_text(preset.label(lang), &self.res.fmt_small_center, br, tc);
                    if !bp_on {
                        if let Some(iv) = br.intersect(body) {
                            st.hits.push(HitBox { id, rect: iv });
                        }
                    }
                }
                let custom_r = RectF::new(
                    eq_well.x + pad + 3.0 * (bw + gap),
                    eq_well.y + 30.0,
                    bw,
                    22.0,
                );
                let active = cfg.eq_custom_enabled;
                let hov = !bp_on && st.hovered == Some(HitId::SetEqCustom);
                if active || hov {
                    if bp_on {
                        unsafe {
                            self.rt.FillRoundedRectangle(&rr(custom_r, 11.0), self.solid(rgba(1.0, 1.0, 1.0, 0.08)));
                        }
                    } else {
                        self.draw_button_bg(custom_r, 11.0, hov, active, false, false, false);
                    }
                }
                let tc = if bp_on {
                    rgba(0.76, 0.80, 0.88, if active { 0.48 } else { 0.30 })
                } else if active {
                    rgba(1.0, 1.0, 1.0, 0.99)
                } else {
                    rgba(0.84, 0.88, 0.95, 0.82)
                };
                self.draw_text(tr(lang, "カスタム", "Custom"), &self.res.fmt_small_center, custom_r, tc);
                if !bp_on {
                    if let Some(iv) = custom_r.intersect(body) {
                        st.hits.push(HitBox { id: HitId::SetEqCustom, rect: iv });
                    }
                }
            }
            y += 64.0;
        }

        // Full Custom EQ Studio Card (grayed out and interaction-disabled during Bit-Perfect)
        y = self.draw_eq_studio_card(x, y, row_w, eq_card_h, cfg, bp_reason, body, st);

        // Loudness normalization (Off / Per-Track LUFS / Dynamic) + Target LUFS + Peak Limiter
        y = self.draw_segmented_row_ex(
            32, x, row_w, y, tr(lang, "音量正規化", "Loudness Norm"),
            tr(lang, "曲ごと (LUFS): 曲平均で一定音量に調整（曲中変動なし） / 動的: リアルタイム均一化", "Per-Track (LUFS): fixed gain per track (no mid-song pumping) / Dynamic: real-time"),
            bp_reason, norm_mode,
            &[
                (LoudnessNormMode::Off, LoudnessNormMode::Off.label(lang), HitId::SetLoudnessNormMode(LoudnessNormMode::Off)),
                (LoudnessNormMode::TrackLufs, LoudnessNormMode::TrackLufs.label(lang), HitId::SetLoudnessNormMode(LoudnessNormMode::TrackLufs)),
                (LoudnessNormMode::Dynamic, LoudnessNormMode::Dynamic.label(lang), HitId::SetLoudnessNormMode(LoudnessNormMode::Dynamic)),
            ],
            body, st,
        );
        let lufs_disabled = if bp_on {
            bp_reason
        } else if norm_mode != LoudnessNormMode::TrackLufs {
            Some(tr(lang, "音量正規化「曲ごと (LUFS)」選択時のみ有効", "Only applies when Loudness Norm is set to Per-Track"))
        } else {
            None
        };
        y = self.draw_segmented_row_ex(
            33, x, row_w, y, tr(lang, "基準音量 (LUFS)", "Target Loudness"),
            tr(lang, "曲ごと正規化の目標ラウドネス（-14: 標準配信 / -16〜-18: 余裕あり / -23: 放送基準）", "Target integrated loudness (-14 streaming / -16..-18 headroom / -23 broadcast)"),
            lufs_disabled, cfg.loudness_target_lufs,
            &[
                (-14, "-14", HitId::SetLoudnessTargetLufs(-14)),
                (-16, "-16", HitId::SetLoudnessTargetLufs(-16)),
                (-18, "-18", HitId::SetLoudnessTargetLufs(-18)),
                (-23, "-23", HitId::SetLoudnessTargetLufs(-23)),
            ],
            body, st,
        );
        y = self.draw_toggle_row_ex(
            x, row_w, y,
            tr(lang, "爆音抑制リミッター", "Peak Limiter"),
            tr(lang, "突発的な大音量やクリッピングを高速リミッター (alimiter) で自動抑制", "Prevent sudden loud spikes and clipping with lookahead peak limiting"),
            bp_reason, cfg.audio_limiter_enabled, HitId::ToggleAudioLimiter, body, st,
        );
        let lim_ceil_disabled = if bp_on {
            bp_reason
        } else if !cfg.audio_limiter_enabled {
            Some(tr(lang, "爆音抑制リミッターがオフのため無効", "Enable Peak Limiter to set ceiling"))
        } else {
            None
        };
        let lim_db10 = (cfg.audio_limiter_ceiling_db * 10.0).round() as i32;
        y = self.draw_segmented_row_ex(
            34, x, row_w, y, tr(lang, "リミッター上限", "Limiter Ceiling"),
            tr(lang, "ピーク抑制の上限レベル（値が低いほど強く音量を抑えます）", "Maximum peak ceiling before limiting engages"),
            lim_ceil_disabled, lim_db10,
            &[
                (-5, "-0.5 dB", HitId::SetAudioLimiterCeiling(-5)),
                (-10, "-1.0 dB", HitId::SetAudioLimiterCeiling(-10)),
                (-30, "-3.0 dB", HitId::SetAudioLimiterCeiling(-30)),
                (-60, "-6.0 dB", HitId::SetAudioLimiterCeiling(-60)),
            ],
            body, st,
        );

        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "ギャップレス再生", "Gapless Playback"),
            tr(lang, "連続トラック間の無音途切れやプチノイズを抑制", "Eliminate brief gaps and clicks between consecutive tracks"),
            cfg.gapless_audio, HitId::ToggleGaplessAudio, body, st,
        );
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "先頭・末尾の無音スキップ", "Skip Edge Silence"),
            tr(lang, "音声ファイルの先頭・末尾の無音のみ自動スキップ（曲中の静寂は維持・BP 両立）", "Skip only leading & trailing silence in audio files (preserves mid-track rests)"),
            cfg.skip_silence_enabled, HitId::ToggleSkipSilence, body, st,
        );
        let sil_disabled = if !cfg.skip_silence_enabled {
            Some(tr(lang, "先頭・末尾の無音スキップがオフのため無効", "Enable Skip Edge Silence to configure"))
        } else {
            None
        };
        y = self.draw_segmented_row_ex(
            29, x, row_w, y, tr(lang, "無音しきい値", "Silence Threshold"),
            tr(lang, "この音量レベル以下を無音として判定", "Audio below this level counts as silence"),
            sil_disabled, cfg.skip_silence_threshold_db,
            &[
                (-60, "-60 dB", HitId::SetSkipSilenceThreshold(-60)),
                (-50, "-50 dB", HitId::SetSkipSilenceThreshold(-50)),
                (-40, "-40 dB", HitId::SetSkipSilenceThreshold(-40)),
            ],
            body, st,
        );
        y = self.draw_segmented_row_ex(
            30, x, row_w, y, tr(lang, "無音最小長", "Min Silence Length"),
            tr(lang, "この時間以上続く先頭・末尾の無音のみスキップ", "Minimum silence duration required before skipping"),
            sil_disabled, cfg.skip_silence_min_ms,
            &[
                (150, "150 ms", HitId::SetSkipSilenceMinMs(150)),
                (250, "250 ms", HitId::SetSkipSilenceMinMs(250)),
                (500, "500 ms", HitId::SetSkipSilenceMinMs(500)),
            ],
            body, st,
        );
        let pitch_disabled = if strict_on {
            Some(tr(lang, "厳密ビットパーフェクト有効中は再生速度 1.00x 固定のため無効", "Disabled while Strict Bit-Perfect locks playback speed at 1.00x"))
        } else {
            None
        };
        y = self.draw_toggle_row_ex(
            x, row_w, y,
            tr(lang, "倍速時の音程補正", "Pitch Correction"),
            tr(lang, "再生速度を変えても声や楽器の音程が不自然に変わらないよう維持", "Preserve natural pitch when changing playback speed"),
            pitch_disabled, cfg.audio_pitch_correction, HitId::TogglePitchCorrection, body, st,
        );

        y = self.draw_settings_section_header(x, y, row_w, tr(lang, "音量", "Volume"), true, body);
        y = self.draw_segmented_row_ex(
            2, x, row_w, y, tr(lang, "音量の刻み幅", "Volume Step"),
            tr(lang, "上下キー・ホイール操作 1 回あたりの音量増減幅", "Volume increment per key or wheel step"),
            None, cfg.volume_step.round() as u32,
            &[(2, "2%", HitId::SetVolumeStep(2)), (5, "5%", HitId::SetVolumeStep(5)), (10, "10%", HitId::SetVolumeStep(10))],
            body, st,
        );
        y = self.draw_segmented_row_ex(
            3, x, row_w, y, tr(lang, "最大音量", "Max Volume"),
            tr(lang, "アプリ内で設定できる音量の最大値（100% 超はデジタル増幅）", "Maximum volume ceiling (above 100% applies digital boost)"),
            None, cfg.volume_max.round() as u32,
            &[(100, "100%", HitId::SetVolMax(100)), (150, "150%", HitId::SetVolMax(150)), (200, "200%", HitId::SetVolMax(200))],
            body, st,
        );
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "前回の音量を記憶", "Remember Volume"),
            tr(lang, "終了時の音量・ミュート状態を次回起動時に復元", "Restore last volume and mute state on startup"),
            cfg.remember_volume, HitId::ToggleRememberVolume, body, st,
        );
        let curve_disabled = if strict_on {
            Some(tr(lang, "厳密ビットパーフェクト有効中は音量 100% 固定のため無効", "Disabled while Strict Bit-Perfect locks volume at 100%"))
        } else {
            None
        };
        y = self.draw_segmented_row_ex(
            36, x, row_w, y, tr(lang, "音量カーブ", "Volume Curve"),
            tr(lang, "対数カーブは小音量域の微調整を聴感上なめらかにします", "Logarithmic curve gives finer perceptual control at low volumes"),
            curve_disabled, cfg.volume_curve,
            &[
                (VolumeCurve::Linear, VolumeCurve::Linear.label(lang), HitId::SetVolumeCurve(VolumeCurve::Linear)),
                (VolumeCurve::Logarithmic, VolumeCurve::Logarithmic.label(lang), HitId::SetVolumeCurve(VolumeCurve::Logarithmic)),
            ],
            body, st,
        );
        y = self.draw_toggle_row_ex(
            x, row_w, y,
            tr(lang, "停止・ミュート時のマイクロフェード", "Pause / Mute Micro-Fade"),
            tr(lang, "再生/一時停止・ミュート時に約 70ms の極短フェードでプチノイズを防止", "Apply a ~70ms micro-fade on pause/resume/mute to prevent audio clicks"),
            bp_reason, cfg.audio_micro_fade, HitId::ToggleAudioMicroFade, body, st,
        );

        y = self.draw_settings_section_header(x, y, row_w, tr(lang, "ビジュアライザ", "Audio Visualizer"), true, body);
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "波形ビジュアライザ", "Audio Visualizer"),
            tr(lang, "音楽モードでスペクトル／波形を表示（波形エリアのクリックで種類切替）", "Show spectrum or waveform in audio mode (click visualizer to cycle styles)"),
            cfg.audio_visualizer, HitId::ToggleAudioVis, body, st,
        );
        let vis_disabled = if !cfg.audio_visualizer {
            Some(tr(lang, "波形ビジュアライザがオフのため無効", "Enable Audio Visualizer to change style"))
        } else {
            None
        };
        y = self.draw_segmented_row_ex(
            16, x, row_w, y, tr(lang, "表示スタイル", "Visualizer Style"),
            tr(lang, "排他出力などで音声取得不可時はダミーミラーまたはバーへ自動切替", "Automatically falls back to smooth mirror/bars when audio capture is unavailable"),
            vis_disabled, cfg.audio_vis_style,
            &[
                (AudioVisStyle::Bars, AudioVisStyle::Bars.label(lang), HitId::SetAudioVisStyle(AudioVisStyle::Bars)),
                (AudioVisStyle::Spectrum, AudioVisStyle::Spectrum.label(lang), HitId::SetAudioVisStyle(AudioVisStyle::Spectrum)),
                (AudioVisStyle::Waveform, AudioVisStyle::Waveform.label(lang), HitId::SetAudioVisStyle(AudioVisStyle::Waveform)),
                (AudioVisStyle::MirrorBars, AudioVisStyle::MirrorBars.label(lang), HitId::SetAudioVisStyle(AudioVisStyle::MirrorBars)),
                (AudioVisStyle::MirrorSpectrum, AudioVisStyle::MirrorSpectrum.label(lang), HitId::SetAudioVisStyle(AudioVisStyle::MirrorSpectrum)),
            ],
            body, st,
        );
        let lb_disabled = if !cfg.audio_visualizer {
            vis_disabled
        } else if cfg.audio_exclusive || bp_on {
            Some(tr(lang, "排他出力中は Windows ミキサーを経由しないためダミー表示になります", "Bypassed in Exclusive/Bit-Perfect output (uses smooth dummy fallback)"))
        } else {
            None
        };
        let _ = self.draw_toggle_row_ex(
            x, row_w, y,
            tr(lang, "アプリ音声のみ取得", "App-Only Capture"),
            tr(lang, "他アプリや通知音を除外して SimplePlayer の音声のみ解析", "Capture only SimplePlayer audio via process loopback"),
            lb_disabled, cfg.process_loopback, HitId::ToggleProcessLoopback, body, st,
        );

        unsafe {
            self.rt.PopAxisAlignedClip();
        }
        self.draw_settings_scrollbar(body, content_h, st);
    }

    fn compute_peq_chip_rows(band_count: usize, iw: f32) -> usize {
        let row0_cap = ((iw - 96.0 + 4.0) / 48.0).floor().max(1.0) as usize;
        if band_count <= row0_cap {
            return 1;
        }
        let row_n_cap = ((iw + 4.0) / 48.0).floor().max(1.0) as usize;
        let rem = band_count - row0_cap;
        (1 + (rem + row_n_cap - 1) / row_n_cap).min(4)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_eq_studio_card(
        &self,
        x: f32,
        y: f32,
        w: f32,
        card_h: f32,
        cfg: &AppConfig,
        disabled_reason: Option<&str>,
        clip: RectF,
        st: &mut SettingsState,
    ) -> f32 {
        let lang = cfg.ui_language;
        let en = is_en(lang);
        let card = RectF::new(x, y, w, card_h);
        let Some(vis_card) = card.intersect(clip) else {
            return y + card_h + 10.0;
        };
        let disabled = disabled_reason.is_some();
        let hits_before = st.hits.len();
        let sliders_before = st.eq_sliders.len();
        if let Some(reason) = disabled_reason {
            st.hover_hints.push((vis_card, reason.to_string(), true));
            unsafe {
                let lp = D2D1_LAYER_PARAMETERS {
                    contentBounds: r2d(card),
                    geometricMask: ManuallyDrop::new(None),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: Matrix3x2::identity(),
                    opacity: 0.42,
                    opacityBrush: ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS_NONE,
                };
                self.rt.PushLayer(&lp, None);
            }
        } else {
            st.hover_hints.push((
                vis_card,
                tr(
                    lang,
                    "ドラッグで自由調整 · GEQ / PEQ ゲイン・プリゲインはダブルクリックで 0 dB にリセット",
                    "Drag to adjust · Double-click GEQ / PEQ Gain or Preamp sliders to reset to 0 dB",
                )
                .into(),
                false,
            ));
        }

        self.draw_recessed_well(card, 13.0);
        let pad = 10.0;
        let ix = card.x + pad;
        let iw = (card.w - pad * 2.0).max(120.0);
        let mut cy = card.y + 8.0;

        let active_prof: EqProfile = if cfg.eq_custom_enabled {
            cfg.custom_eq.clone()
        } else {
            EqProfile::from_preset(cfg.eq_preset)
        };

        // 1. Saved / Imported Profile selector row
        {
            let btn_s = 24.0;
            let r_prev = RectF::new(ix, cy + 1.0, btn_s, btn_s);
            let r_next = RectF::new(ix + iw - btn_s, cy + 1.0, btn_s, btn_s);
            let name_box = RectF::new(
                r_prev.right() + 6.0,
                cy,
                (r_next.x - r_prev.right() - 12.0).max(80.0),
                26.0,
            );

            self.draw_button_bg(r_prev, 12.0, st.hovered == Some(HitId::EqProfilePrev), false, false, false, true);
            self.draw_text("‹", &self.res.fmt_body_med, RectF::new(r_prev.x + 8.0, r_prev.y - 1.0, 12.0, r_prev.h), rgba(0.96, 0.98, 1.0, 0.92));
            if let Some(iv) = r_prev.intersect(clip) {
                st.hits.push(HitBox { id: HitId::EqProfilePrev, rect: iv });
            }

            self.draw_recessed_well(name_box, 12.0);
            let prof_label = if !cfg.eq_custom_enabled {
                format!(
                    "{}: {}",
                    tr(lang, "プリセット", "Preset"),
                    cfg.eq_preset.label(lang)
                )
            } else if cfg.eq_profiles.is_empty() {
                format!("{} ({})", cfg.custom_eq.name, tr(lang, "プロファイル未保存", "Unsaved"))
            } else if let Some(idx) = cfg.active_eq_profile_idx.filter(|&i| i < cfg.eq_profiles.len()) {
                format!(
                    "{} ({}/{})",
                    cfg.eq_profiles[idx].name,
                    idx + 1,
                    cfg.eq_profiles.len()
                )
            } else {
                format!(
                    "{} ({} {})",
                    cfg.custom_eq.name,
                    cfg.eq_profiles.len(),
                    tr(lang, "件保存済み", "saved")
                )
            };
            let disp = self.res.middle_ellipsis(&prof_label, name_box.w - 14.0, &self.res.fmt_small);
            self.draw_text(
                &disp,
                &self.res.fmt_small_center,
                name_box,
                rgba(0.95, 0.98, 1.0, 0.95),
            );

            self.draw_button_bg(r_next, 12.0, st.hovered == Some(HitId::EqProfileNext), false, false, false, true);
            self.draw_text("›", &self.res.fmt_body_med, RectF::new(r_next.x + 9.0, r_next.y - 1.0, 12.0, r_next.h), rgba(0.96, 0.98, 1.0, 0.92));
            if let Some(iv) = r_next.intersect(clip) {
                st.hits.push(HitBox { id: HitId::EqProfileNext, rect: iv });
            }
            cy += 32.0;
        }

        // 2. Profile action buttons (Save / Import / Export / Delete / Reset)
        {
            let gap = 5.0;
            let actions = [
                (HitId::EqProfileSave, tr(lang, "保存", "Save")),
                (HitId::EqProfileImport, tr(lang, "読込 .txt/.json", "Import")),
                (HitId::EqProfileExport, tr(lang, "書出", "Export")),
                (HitId::EqProfileDelete, tr(lang, "削除", "Delete")),
                (HitId::EqProfileReset, tr(lang, "フラット", "Flat")),
            ];
            let bw = (iw - gap * (actions.len() as f32 - 1.0)) / actions.len() as f32;
            for (i, (id, lbl)) in actions.into_iter().enumerate() {
                let br = RectF::new(ix + i as f32 * (bw + gap), cy, bw, 24.0);
                let hov = st.hovered.as_ref() == Some(&id);
                let is_danger = id == HitId::EqProfileDelete && cfg.active_eq_profile_idx.is_some();
                self.draw_button_bg(br, 11.0, hov, false, false, is_danger && hov, true);
                self.draw_text(lbl, &self.res.fmt_small_center, br, rgba(0.92, 0.96, 1.0, 0.90));
                if let Some(iv) = br.intersect(clip) {
                    st.hits.push(HitBox { id, rect: iv });
                }
            }
            cy += 32.0;
        }

        // 3. Real-time Frequency Response Curve (20 Hz .. 20 kHz log scale)
        let mut cached_eff_preamp: Option<f32> = None;
        {
            let gr = RectF::new(ix, cy, iw, 94.0);
            if gr.intersect(clip).is_some() {
                unsafe {
                    self.rt.FillRoundedRectangle(&rr(gr, 10.0), self.solid(rgba(0.04, 0.06, 0.11, 0.56)));
                    self.rt.DrawRoundedRectangle(&rr(gr, 10.0), self.solid(rgba(1.0, 1.0, 1.0, 0.12)), 0.85, None);
                }
                let plot = RectF::new(gr.x + 8.0, gr.y + 16.0, gr.w - 16.0, gr.h - 30.0);
                let mid_y = plot.y + plot.h * 0.5;
                let max_db = 15.0_f32;

                unsafe {
                    for db in [-12.0_f32, 0.0, 12.0] {
                        let gy = mid_y - (db / max_db) * (plot.h * 0.5);
                        let alpha = if db == 0.0 { 0.24 } else { 0.09 };
                        self.rt.DrawLine(
                            pt(plot.x, gy),
                            pt(plot.right(), gy),
                            self.solid(rgba(1.0, 1.0, 1.0, alpha)),
                            if db == 0.0 { 1.0 } else { 0.75 },
                            None,
                        );
                    }
                    for &f in &[31.0_f32, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0] {
                        let gx = plot.x + freq_to_norm(f) * plot.w;
                        self.rt.DrawLine(
                            pt(gx, plot.y),
                            pt(gx, plot.bottom()),
                            self.solid(rgba(1.0, 1.0, 1.0, 0.07)),
                            0.75,
                            None,
                        );
                    }

                    let samples = 96usize;
                    let lo = 20.0_f64.ln();
                    let hi = 20_000.0_f64.ln();
                    let mut eval_freqs: Vec<f64> = Vec::with_capacity(samples + 1 + active_prof.bands.len());
                    for i in 0..=samples {
                        let t = i as f64 / samples as f64;
                        eval_freqs.push((lo + (hi - lo) * t).exp());
                    }
                    let band_offset = eval_freqs.len();
                    for b in &active_prof.bands {
                        eval_freqs.push(b.freq_hz as f64);
                    }
                    let (eff_pre_batch, curve_db) = active_prof.evaluate_curve_db(&eval_freqs, 48_000.0);
                    cached_eff_preamp = Some(eff_pre_batch);

                    let mut prev_pt: Option<(f32, f32)> = None;
                    let fill_col = self.accent_hi(0.20);
                    let stroke_col = self.accent_hi(0.96);
                    for i in 0..=samples {
                        let t = i as f32 / samples as f32;
                        let db = curve_db[i] as f32;
                        let clamped = db.clamp(-max_db, max_db);
                        let px = plot.x + t * plot.w;
                        let py = mid_y - (clamped / max_db) * (plot.h * 0.5);
                        if i % 2 == 0 {
                            self.rt.DrawLine(
                                pt(px, mid_y),
                                pt(px, py),
                                self.solid(fill_col),
                                (plot.w / (samples as f32 * 0.5)).max(1.5),
                                None,
                            );
                        }
                        if let Some((lx, ly)) = prev_pt {
                            self.rt.DrawLine(pt(lx, ly), pt(px, py), self.solid(stroke_col), 1.8, None);
                        }
                        prev_pt = Some((px, py));
                    }

                    for (bi, b) in active_prof.bands.iter().enumerate() {
                        if !b.enabled {
                            continue;
                        }
                        let bx = plot.x + freq_to_norm(b.freq_hz) * plot.w;
                        let by_db = curve_db[band_offset + bi] as f32;
                        let by = mid_y - (by_db.clamp(-max_db, max_db) / max_db) * (plot.h * 0.5);
                        let sel = st.eq_editor_mode == EqEditorMode::Parametric && st.eq_selected_band == bi;
                        let r_dot = if sel { 4.2 } else { 2.6 };
                        self.rt.FillEllipse(
                            &D2D1_ELLIPSE { point: pt(bx, by), radiusX: r_dot, radiusY: r_dot },
                            self.solid(if sel { rgba(1.0, 1.0, 1.0, 0.99) } else { self.accent_hi(0.90) }),
                        );
                    }
                }

                let eff_pre = *cached_eff_preamp.get_or_insert_with(|| active_prof.effective_preamp_db());
                let pre_lbl = if active_prof.auto_preamp {
                    if en {
                        format!("Preamp {:+.1} dB (Auto)", eff_pre)
                    } else {
                        format!("プリゲイン {:+.1} dB (自動)", eff_pre)
                    }
                } else if en {
                    format!("Preamp {:+.1} dB", eff_pre)
                } else {
                    format!("プリゲイン {:+.1} dB", eff_pre)
                };
                let graph_note = if !active_prof.graphic_points.is_empty() {
                    if en {
                        format!("GraphicEQ ({} pts)", active_prof.graphic_points.len())
                    } else {
                        format!("GraphicEQ ({} 点)", active_prof.graphic_points.len())
                    }
                } else if st.eq_editor_mode == EqEditorMode::Parametric {
                    if let Some(b) = active_prof.bands.get(st.eq_selected_band) {
                        format!("B{}: {}", st.eq_selected_band + 1, b.filter_type.label(lang))
                    } else {
                        "±12 dB".to_string()
                    }
                } else {
                    "±12 dB".to_string()
                };
                self.draw_text(
                    &graph_note,
                    &self.res.fmt_small,
                    RectF::new(gr.x + 8.0, gr.y + 1.0, 180.0, 14.0),
                    rgba(0.76, 0.82, 0.92, 0.72),
                );
                let pre_w = (self.res.measure_text_width(&pre_lbl, &self.res.fmt_small) + 6.0)
                    .min(gr.w * 0.55);
                self.draw_text_tabular(
                    &pre_lbl,
                    &self.res.fmt_small,
                    RectF::new(gr.right() - pre_w - 6.0, gr.y + 1.0, pre_w, 14.0),
                    if eff_pre < -0.05 { rgba(1.0, 0.84, 0.45, 0.92) } else { rgba(0.80, 0.86, 0.95, 0.76) },
                );
                for &f in &[31.0_f32, 125.0, 500.0, 1000.0, 4000.0, 16000.0] {
                    let lx = plot.x + freq_to_norm(f) * plot.w - 16.0;
                    self.draw_text(
                        &format_freq_hz(f),
                        &self.res.fmt_small_center,
                        RectF::new(lx.clamp(gr.x + 2.0, gr.right() - 34.0), gr.bottom() - 14.0, 32.0, 13.0),
                        rgba(0.74, 0.80, 0.90, 0.66),
                    );
                }
            }
            cy += 102.0;
        }

        // 4. Preamp control row (Auto Clip-Prevention toggle + Manual Preamp slider)
        {
            let auto_r = RectF::new(ix, cy + 1.0, 136.0, 24.0);
            let auto_on = active_prof.auto_preamp;
            let hov = st.hovered == Some(HitId::EqToggleAutoPreamp);
            self.draw_button_bg(auto_r, 11.0, hov, auto_on, false, false, true);
            self.draw_text(
                if auto_on {
                    tr(lang, "クリップ防止: ON", "Auto Preamp: ON")
                } else {
                    tr(lang, "クリップ防止: OFF", "Auto Preamp: OFF")
                },
                &self.res.fmt_small_center,
                auto_r,
                rgba(0.96, 0.98, 1.0, if auto_on { 0.99 } else { 0.78 }),
            );
            if let Some(iv) = auto_r.intersect(clip) {
                st.hits.push(HitBox { id: HitId::EqToggleAutoPreamp, rect: iv });
            }

            let val_w = 56.0;
            let s_x = auto_r.right() + 10.0;
            let s_w = (ix + iw - s_x - val_w - 6.0).max(60.0);
            let s_hit = RectF::new(s_x, cy, s_w, 26.0);
            let track = RectF::new(s_x, cy + 10.5, s_w, 5.0);
            let val = *cached_eff_preamp.get_or_insert_with(|| active_prof.effective_preamp_db());
            let frac = ((val.clamp(-18.0, 12.0) + 18.0) / 30.0).clamp(0.0, 1.0);
            let zero_x = track.x + track.w * (18.0 / 30.0);
            let kx = track.x + track.w * frac;
            let dragging = st.dragging_eq.map(|(k, _)| k) == Some(EqSliderKind::Preamp);
            unsafe {
                self.rt.FillRoundedRectangle(&rr(track, 2.5), self.solid(rgba(1.0, 1.0, 1.0, 0.16)));
                self.rt.DrawLine(pt(zero_x, cy + 7.5), pt(zero_x, cy + 18.5), self.solid(rgba(1.0, 1.0, 1.0, 0.30)), 1.0, None);
                if val.abs() >= 0.05 {
                    let fx0 = zero_x.min(kx);
                    let fw = (kx - zero_x).abs().max(2.0);
                    self.rt.FillRoundedRectangle(
                        &rr(RectF::new(fx0, track.y, fw, track.h), 2.5),
                        self.solid(self.accent_hi(if auto_on { 0.50 } else { 0.92 })),
                    );
                }
                let kr = if dragging { 6.0 } else { 4.8 };
                self.rt.FillEllipse(
                    &D2D1_ELLIPSE { point: pt(kx, cy + 13.0), radiusX: kr, radiusY: kr },
                    self.solid(rgba(1.0, 1.0, 1.0, if auto_on { 0.65 } else { 0.98 })),
                );
            }
            if s_hit.y >= clip.y - 2.0 && s_hit.bottom() <= clip.bottom() + 2.0 {
                st.eq_sliders.push((EqSliderKind::Preamp, s_hit));
            }
            if let Some(iv) = s_hit.intersect(clip) {
                st.hits.push(HitBox { id: HitId::EqSlider(EqSliderKind::Preamp), rect: iv });
            }
            self.draw_text_tabular(
                &format!("{:+.1}dB", val),
                &self.res.fmt_small_center,
                RectF::new(ix + iw - val_w, cy, val_w, 26.0),
                rgba(0.90, 0.94, 1.0, 0.88),
            );
            cy += 34.0;
        }

        // 5. Editor View Switch (10-Band GEQ vs Full Parametric EQ)
        {
            let sw_r = RectF::new(ix, cy, iw, 26.0);
            self.draw_recessed_well(sw_r, 12.0);
            let half = (sw_r.w - 6.0) * 0.5;
            let tabs = [
                (EqEditorMode::Graphic10, tr(lang, "10バンド GEQ", "10-Band GEQ").to_string()),
                (
                    EqEditorMode::Parametric,
                    if en {
                        format!("Parametric EQ ({} bands)", active_prof.bands.len())
                    } else {
                        format!("パラメトリック EQ ({} バンド)", active_prof.bands.len())
                    },
                ),
            ];
            for (i, (mode, lbl)) in tabs.into_iter().enumerate() {
                let tr_r = RectF::new(sw_r.x + 2.0 + i as f32 * (half + 2.0), sw_r.y + 2.0, half, sw_r.h - 4.0);
                let id = HitId::EqEditorTab(mode);
                let active = st.eq_editor_mode == mode;
                let hov = st.hovered.as_ref() == Some(&id);
                if active || hov {
                    self.draw_button_bg(tr_r, 10.0, hov, active, false, false, false);
                }
                self.draw_text(
                    &lbl,
                    &self.res.fmt_small_center,
                    tr_r,
                    if active { rgba(1.0, 1.0, 1.0, 0.99) } else { rgba(0.84, 0.88, 0.95, 0.78) },
                );
                if let Some(iv) = tr_r.intersect(clip) {
                    st.hits.push(HitBox { id, rect: iv });
                }
            }
            cy += 34.0;
        }

        // 6. Active EQ Editor Body
        match st.eq_editor_mode {
            EqEditorMode::Graphic10 => {
                let col_w = iw / 10.0;
                let fader_top = cy + 16.0;
                let fader_h = 96.0;
                let mid_y = fader_top + fader_h * 0.5;
                for (slot, &freq) in EQ_GEQ_FREQS.iter().enumerate() {
                    let cx = ix + col_w * (slot as f32 + 0.5);
                    let gain = active_prof.geq_band_gain(slot).clamp(-12.0, 12.0);
                    let norm = ((gain + 12.0) / 24.0).clamp(0.0, 1.0);
                    let ky = fader_top + fader_h * (1.0 - norm);
                    let track = RectF::new(cx - 2.0, fader_top, 4.0, fader_h);
                    let hit = RectF::new(ix + col_w * slot as f32 + 2.0, fader_top - 4.0, (col_w - 4.0).max(16.0), fader_h + 8.0);
                    let kind = EqSliderKind::GeqBand(slot);
                    let dragging = st.dragging_eq.map(|(k, _)| k) == Some(kind);
                    let hov = dragging || st.hovered == Some(HitId::EqSlider(kind));

                    let g_txt = if gain.abs() < 0.05 {
                        "0".into()
                    } else if (gain - gain.round()).abs() < 0.05 {
                        format!("{:+.0}", gain)
                    } else {
                        format!("{:+.1}", gain)
                    };
                    self.draw_text_tabular(
                        &g_txt,
                        &self.res.fmt_small_center,
                        RectF::new(ix + col_w * slot as f32, cy, col_w, 14.0),
                        if gain.abs() >= 0.05 { self.active_tint_color() } else { rgba(0.76, 0.82, 0.90, 0.72) },
                    );
                    unsafe {
                        self.rt.FillRoundedRectangle(&rr(track, 2.0), self.solid(rgba(1.0, 1.0, 1.0, 0.16)));
                        self.rt.DrawLine(pt(cx - 5.0, mid_y), pt(cx + 5.0, mid_y), self.solid(rgba(1.0, 1.0, 1.0, 0.28)), 0.9, None);
                        if gain.abs() >= 0.05 {
                            let y0 = mid_y.min(ky);
                            let fh = (ky - mid_y).abs().max(2.0);
                            self.rt.FillRoundedRectangle(
                                &rr(RectF::new(track.x, y0, track.w, fh), 2.0),
                                self.solid(self.accent_hi(0.94)),
                            );
                        }
                        let kr = if hov { 5.8 } else { 4.6 };
                        self.rt.FillEllipse(
                            &D2D1_ELLIPSE { point: pt(cx, ky), radiusX: kr, radiusY: kr },
                            self.solid(rgba(1.0, 1.0, 1.0, 0.98)),
                        );
                    }
                    self.draw_text(
                        &format_freq_hz(freq),
                        &self.res.fmt_small_center,
                        RectF::new(ix + col_w * slot as f32, fader_top + fader_h + 4.0, col_w, 14.0),
                        rgba(0.82, 0.87, 0.95, 0.82),
                    );
                    if hit.y >= clip.y - 2.0 && hit.bottom() <= clip.bottom() + 2.0 {
                        st.eq_sliders.push((kind, hit));
                    }
                    if let Some(iv) = hit.intersect(clip) {
                        st.hits.push(HitBox { id: HitId::EqSlider(kind), rect: iv });
                    }
                }
                cy += 136.0;
            }
            EqEditorMode::Parametric => {
                let band_count = active_prof.bands.len();
                let sel_idx = st.eq_selected_band.min(band_count.saturating_sub(1));
                let chip_h = 22.0;
                let chip_gap = 4.0;
                let cw = 44.0;
                let chip_rows = Self::compute_peq_chip_rows(band_count, iw);
                let mut cx = ix;
                let mut row = 0usize;
                for bi in 0..band_count {
                    let b = &active_prof.bands[bi];
                    let lbl = format!("{}:{}", bi + 1, b.filter_type.short_code());
                    let row_limit = if row == 0 { ix + iw - 96.0 } else { ix + iw };
                    if cx + cw > row_limit + 0.5 && row + 1 < chip_rows {
                        row += 1;
                        cx = ix;
                    }
                    if row >= chip_rows || cx + cw > ix + iw + 0.5 {
                        break;
                    }
                    let br = RectF::new(cx, cy + row as f32 * 26.0, cw, chip_h);
                    let id = HitId::EqBandSelect(bi);
                    let active = bi == sel_idx;
                    let hov = st.hovered.as_ref() == Some(&id);
                    self.draw_button_bg(br, 9.0, hov, active, false, false, !active);
                    let alpha = if !b.enabled { 0.45 } else if active { 0.99 } else { 0.84 };
                    self.draw_text(&lbl, &self.res.fmt_small_center, br, rgba(0.96, 0.98, 1.0, alpha));
                    if let Some(iv) = br.intersect(clip) {
                        st.hits.push(HitBox { id, rect: iv });
                    }
                    cx += cw + chip_gap;
                }
                let r_rem = RectF::new(ix + iw - 44.0, cy, 44.0, chip_h);
                let r_add = RectF::new(r_rem.x - 48.0, cy, 44.0, chip_h);
                let can_add = band_count < EQ_MAX_BANDS;
                let can_rem = band_count > 1;
                self.draw_button_bg(r_add, 9.0, can_add && st.hovered == Some(HitId::EqBandAdd), false, false, false, true);
                self.draw_text(tr(lang, "+ 追加", "+ Add"), &self.res.fmt_small_center, r_add, rgba(0.96, 0.98, 1.0, if can_add { 0.92 } else { 0.35 }));
                if can_add {
                    if let Some(iv) = r_add.intersect(clip) {
                        st.hits.push(HitBox { id: HitId::EqBandAdd, rect: iv });
                    }
                }
                self.draw_button_bg(r_rem, 9.0, can_rem && st.hovered == Some(HitId::EqBandRemove), false, false, can_rem && st.hovered == Some(HitId::EqBandRemove), true);
                self.draw_text(tr(lang, "− 削除", "− Del"), &self.res.fmt_small_center, r_rem, rgba(0.96, 0.98, 1.0, if can_rem { 0.92 } else { 0.35 }));
                if can_rem {
                    if let Some(iv) = r_rem.intersect(clip) {
                        st.hits.push(HitBox { id: HitId::EqBandRemove, rect: iv });
                    }
                }
                cy += (chip_rows as f32) * 26.0 + 4.0;

                if let Some(band) = active_prof.bands.get(sel_idx) {
                    let r_en = RectF::new(ix, cy, 62.0, 24.0);
                    let id_en = HitId::EqBandToggleEnabled(sel_idx);
                    self.draw_button_bg(r_en, 10.0, st.hovered.as_ref() == Some(&id_en), band.enabled, false, false, true);
                    self.draw_text(
                        if band.enabled { "ON" } else { "OFF" },
                        &self.res.fmt_small_center,
                        r_en,
                        rgba(1.0, 1.0, 1.0, if band.enabled { 0.99 } else { 0.60 }),
                    );
                    if let Some(iv) = r_en.intersect(clip) {
                        st.hits.push(HitBox { id: id_en, rect: iv });
                    }

                    let ft_x = r_en.right() + 6.0;
                    let ft_gap = 4.0;
                    let ft_w = ((ix + iw - ft_x) - ft_gap * 4.0) / 5.0;
                    for (fi, &ft) in EqFilterType::ALL.iter().enumerate() {
                        let fr = RectF::new(ft_x + fi as f32 * (ft_w + ft_gap), cy, ft_w, 24.0);
                        let id = HitId::EqBandSetType(sel_idx, ft);
                        let active = band.filter_type == ft;
                        let hov = st.hovered.as_ref() == Some(&id);
                        self.draw_button_bg(fr, 10.0, hov, active, false, false, !active);
                        self.draw_text(
                            ft.short_code(),
                            &self.res.fmt_small_center,
                            fr,
                            if active { rgba(1.0, 1.0, 1.0, 0.99) } else { rgba(0.84, 0.88, 0.95, 0.82) },
                        );
                        if let Some(iv) = fr.intersect(clip) {
                            st.hits.push(HitBox { id, rect: iv });
                        }
                    }
                    cy += 34.0;

                    cy = self.draw_peq_param_slider(
                        ix,
                        cy,
                        iw,
                        tr(lang, "周波数 (Fc)", "Freq (Fc)"),
                        &format!("{} Hz", format_freq_hz(band.freq_hz)),
                        freq_to_norm(band.freq_hz),
                        None,
                        true,
                        EqSliderKind::PeqFreq(sel_idx),
                        HitId::EqBandStepFreq(sel_idx, -1),
                        HitId::EqBandStepFreq(sel_idx, 1),
                        clip,
                        st,
                    );
                    let uses_gain = band.filter_type.uses_gain();
                    cy = self.draw_peq_param_slider(
                        ix,
                        cy,
                        iw,
                        tr(lang, "ゲイン (dB)", "Gain (dB)"),
                        &if uses_gain { format!("{:+.1} dB", band.gain_db) } else { "—".into() },
                        ((band.gain_db.clamp(-18.0, 18.0) + 18.0) / 36.0).clamp(0.0, 1.0),
                        Some(0.5),
                        uses_gain,
                        EqSliderKind::PeqGain(sel_idx),
                        HitId::EqBandStepGain(sel_idx, -1),
                        HitId::EqBandStepGain(sel_idx, 1),
                        clip,
                        st,
                    );
                    cy = self.draw_peq_param_slider(
                        ix,
                        cy,
                        iw,
                        tr(lang, "帯域幅 (Q)", "Quality (Q)"),
                        &format!("{:.2}", band.q),
                        q_to_norm(band.q),
                        None,
                        true,
                        EqSliderKind::PeqQ(sel_idx),
                        HitId::EqBandStepQ(sel_idx, -1),
                        HitId::EqBandStepQ(sel_idx, 1),
                        clip,
                        st,
                    );
                } else {
                    cy += 130.0;
                }
            }
        }

        if !st.eq_status_msg.is_empty() {
            let msg_disp = self.res.middle_ellipsis(&st.eq_status_msg, iw, &self.res.fmt_small);
            self.draw_text(
                &msg_disp,
                &self.res.fmt_small,
                RectF::new(ix, cy, iw, 16.0),
                rgba(0.66, 0.90, 1.0, 0.90),
            );
        }

        if disabled {
            unsafe {
                self.rt.PopLayer();
            }
            st.hits.truncate(hits_before);
            st.eq_sliders.truncate(sliders_before);
        }

        y + card_h + 10.0
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_peq_param_slider(
        &self,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        value_txt: &str,
        norm: f32,
        center_norm: Option<f32>,
        enabled: bool,
        slider_kind: EqSliderKind,
        minus_id: HitId,
        plus_id: HitId,
        clip: RectF,
        st: &mut SettingsState,
    ) -> f32 {
        let row_h = 28.0;
        let lbl_w = 82.0;
        let val_w = 64.0;
        let btn_s = 22.0;
        let mid_y = y + row_h * 0.5;

        self.draw_text(
            label,
            &self.res.fmt_small,
            RectF::new(x, y, lbl_w, row_h),
            rgba(0.88, 0.92, 0.98, if enabled { 0.90 } else { 0.45 }),
        );
        let r_minus = RectF::new(x + lbl_w + 4.0, mid_y - btn_s * 0.5, btn_s, btn_s);
        let r_plus = RectF::new(x + w - val_w - btn_s - 4.0, mid_y - btn_s * 0.5, btn_s, btn_s);
        let sx = r_minus.right() + 6.0;
        let sw = (r_plus.x - sx - 6.0).max(50.0);
        let hit = RectF::new(sx, y + 2.0, sw, row_h - 4.0);
        let track = RectF::new(sx, mid_y - 2.2, sw, 4.4);

        self.draw_button_bg(r_minus, 11.0, enabled && st.hovered.as_ref() == Some(&minus_id), false, false, false, true);
        self.draw_text("−", &self.res.fmt_small_center, r_minus, rgba(0.96, 0.98, 1.0, if enabled { 0.92 } else { 0.35 }));
        self.draw_button_bg(r_plus, 11.0, enabled && st.hovered.as_ref() == Some(&plus_id), false, false, false, true);
        self.draw_text("+", &self.res.fmt_small_center, r_plus, rgba(0.96, 0.98, 1.0, if enabled { 0.92 } else { 0.35 }));

        let kx = track.x + track.w * norm.clamp(0.0, 1.0);
        let dragging = st.dragging_eq.map(|(k, _)| k) == Some(slider_kind);
        let hov = enabled && (dragging || st.hovered == Some(HitId::EqSlider(slider_kind)));
        unsafe {
            self.rt.FillRoundedRectangle(&rr(track, 2.2), self.solid(rgba(1.0, 1.0, 1.0, 0.16)));
            if let Some(cn) = center_norm {
                let cx = track.x + track.w * cn;
                self.rt.DrawLine(pt(cx, mid_y - 5.0), pt(cx, mid_y + 5.0), self.solid(rgba(1.0, 1.0, 1.0, 0.30)), 0.9, None);
                if enabled && (norm - cn).abs() > 0.005 {
                    let fx0 = cx.min(kx);
                    let fw = (kx - cx).abs().max(2.0);
                    self.rt.FillRoundedRectangle(&rr(RectF::new(fx0, track.y, fw, track.h), 2.2), self.solid(self.accent_hi(0.94)));
                }
            } else if enabled {
                let fw = (kx - track.x).max(2.0);
                self.rt.FillRoundedRectangle(&rr(RectF::new(track.x, track.y, fw, track.h), 2.2), self.solid(self.accent_hi(0.90)));
            }
            let kr = if hov { 5.8 } else { 4.6 };
            self.rt.FillEllipse(
                &D2D1_ELLIPSE { point: pt(kx, mid_y), radiusX: kr, radiusY: kr },
                self.solid(rgba(1.0, 1.0, 1.0, if enabled { 0.98 } else { 0.40 })),
            );
        }

        if enabled {
            if let Some(iv) = r_minus.intersect(clip) {
                st.hits.push(HitBox { id: minus_id, rect: iv });
            }
            if let Some(iv) = r_plus.intersect(clip) {
                st.hits.push(HitBox { id: plus_id, rect: iv });
            }
            if hit.y >= clip.y - 2.0 && hit.bottom() <= clip.bottom() + 2.0 {
                st.eq_sliders.push((slider_kind, hit));
            }
            if let Some(iv) = hit.intersect(clip) {
                st.hits.push(HitBox { id: HitId::EqSlider(slider_kind), rect: iv });
            }
        }
        self.draw_text_tabular(
            value_txt,
            &self.res.fmt_small_center,
            RectF::new(x + w - val_w, y, val_w, row_h),
            rgba(0.92, 0.96, 1.0, if enabled { 0.92 } else { 0.45 }),
        );
        y + row_h + 4.0
    }

    fn draw_tab_appearance(&self, body: RectF, cfg: &AppConfig, st: &mut SettingsState) {
        let lang = cfg.ui_language;
        let active_slots = if st.cbar_edit_audio {
            &cfg.audio_control_bar_items
        } else {
            &cfg.control_bar_items
        };
        // Pre-compute multi-row hidden-item tray layout so all hidden items remain visible & restorable.
        let est_row_w = (body.w - 14.0).max(160.0);
        let tray_pad_x = 10.0_f32;
        let tray_pad_y = 10.0_f32;
        let chip_h = 26.0_f32;
        let chip_gap_x = 6.0_f32;
        let chip_gap_y = 6.0_f32;
        let tray_inner_w = (est_row_w - tray_pad_x * 2.0).max(80.0);
        let mut tray_layout: Vec<(usize, ControlBarItem, f32, f32, f32)> = Vec::new();
        let mut cur_x = 0.0_f32;
        let mut cur_row = 0usize;
        for (slot_idx, slot) in active_slots.iter().enumerate() {
            if slot.visible {
                continue;
            }
            let lbl = slot.item.label(lang);
            let cw = (self.res.measure_text_width(lbl, &self.res.fmt_small) + 22.0)
                .clamp(52.0, 126.0)
                .min(tray_inner_w);
            if cur_x > 0.0 && cur_x + cw > tray_inner_w {
                cur_x = 0.0;
                cur_row += 1;
            }
            let rel_y = tray_pad_y + cur_row as f32 * (chip_h + chip_gap_y);
            tray_layout.push((slot_idx, slot.item, tray_pad_x + cur_x, rel_y, cw));
            cur_x += cw + chip_gap_x;
        }
        let tray_rows = if tray_layout.is_empty() { 1 } else { cur_row + 1 };
        let tray_h = if tray_rows <= 1 {
            46.0
        } else {
            tray_pad_y * 2.0 + tray_rows as f32 * chip_h + (tray_rows - 1) as f32 * chip_gap_y
        };
        let picker_h = if st.accent_picker_open { 134.0 } else { 0.0 };
        let editor_h = 178.0 + tray_h;
        // 3 headers (90) + 8 rows (7 seg + accent = 336) + picker + 7 compact toggles (280) + editor + pad
        let content_h = 92.0 + 8.0 * 42.0 + picker_h + 7.0 * 40.0 + editor_h + 16.0;
        self.prepare_settings_scroll(body, content_h, st);
        let row_w = if st.max_scroll_y > 1.0 { body.w - 14.0 } else { body.w };
        let x = body.x;

        let is_solid = cfg.ui_theme == UiTheme::Solid;
        let solid_reason = if is_solid {
            Some(tr(lang, "「ソリッド」外観では透過・ブラー効果が無効です", "Transparency and blur are disabled in Solid theme"))
        } else {
            None
        };

        unsafe {
            self.rt.PushAxisAlignedClip(&r2d(body), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        let mut y = body.y + 2.0 - st.scroll_y;
        y = self.draw_settings_section_header(x, y, row_w, tr(lang, "テーマ・ウィンドウ", "Theme & Window"), false, body);
        y = self.draw_segmented_row_ex(
            17, x, row_w, y, tr(lang, "言語 / Language", "Language"),
            tr(lang, "アプリの表示言語を切り替え", "Switch application display language"),
            None, cfg.ui_language,
            &[
                (UiLanguage::Japanese, UiLanguage::Japanese.label(), HitId::SetUiLanguage(UiLanguage::Japanese)),
                (UiLanguage::English, UiLanguage::English.label(), HitId::SetUiLanguage(UiLanguage::English)),
            ],
            body, st,
        );
        y = self.draw_segmented_row_ex(
            7, x, row_w, y, tr(lang, "外観スタイル", "Theme"),
            tr(lang, "ウィンドウの質感（Liquid Glass / スモーク / ソリッド）", "Window surface style (Liquid Glass, Dark Smoke, or Solid)"),
            None, cfg.ui_theme,
            &[
                (UiTheme::LiquidGlass, UiTheme::LiquidGlass.label(lang), HitId::SetUiTheme(UiTheme::LiquidGlass)),
                (UiTheme::DarkSmoke, UiTheme::DarkSmoke.label(lang), HitId::SetUiTheme(UiTheme::DarkSmoke)),
                (UiTheme::Solid, UiTheme::Solid.label(lang), HitId::SetUiTheme(UiTheme::Solid)),
            ],
            body, st,
        );
        y = self.draw_segmented_row_ex(
            8, x, row_w, y, tr(lang, "透け感", "Transparency"),
            tr(lang, "ガラス表現の透過度とブラー強度を調整", "Adjust glass translucency and blur intensity"),
            solid_reason, cfg.glass_style,
            &[
                (GlassStyle::UltraClear, GlassStyle::UltraClear.label(lang), HitId::SetGlassStyle(GlassStyle::UltraClear)),
                (GlassStyle::Clear, GlassStyle::Clear.label(lang), HitId::SetGlassStyle(GlassStyle::Clear)),
                (GlassStyle::Standard, GlassStyle::Standard.label(lang), HitId::SetGlassStyle(GlassStyle::Standard)),
                (GlassStyle::Subtle, GlassStyle::Subtle.label(lang), HitId::SetGlassStyle(GlassStyle::Subtle)),
            ],
            body, st,
        );
        y = self.draw_segmented_row_ex(
            21, x, row_w, y, tr(lang, "ウィンドウ角丸", "Window Corners"),
            tr(lang, "メインウィンドウ外枠の丸み（標準 8px / UI 統一 20px / なし）", "Main window corner radius (Standard, Match UI 20px, or Square)"),
            None, cfg.window_corner_style,
            &[
                (WindowCornerStyle::Standard, WindowCornerStyle::Standard.label(lang), HitId::SetWindowCornerStyle(WindowCornerStyle::Standard)),
                (WindowCornerStyle::MatchUi, WindowCornerStyle::MatchUi.label(lang), HitId::SetWindowCornerStyle(WindowCornerStyle::MatchUi)),
                (WindowCornerStyle::Square, WindowCornerStyle::Square.label(lang), HitId::SetWindowCornerStyle(WindowCornerStyle::Square)),
            ],
            body, st,
        );

        // Accent color swatches + Album + Custom color picker trigger
        {
            let row_h = 38.0;
            let row = RectF::new(x, y, row_w, row_h);
            if let Some(vis_row) = row.intersect(body) {
                st.hover_hints.push((
                    vis_row,
                    tr(
                        lang,
                        "UI とビジュアライザの強調色を選択（「カスタム」で自由な色を指定可能）",
                        "Choose UI & visualizer accent color (click Custom to pick any color)",
                    )
                    .into(),
                    false,
                ));
                self.draw_text(
                    tr(lang, "アクセントカラー", "Accent Color"),
                    &self.res.fmt_body_med,
                    RectF::new(x, y, 138.0, row_h),
                    rgba(0.96, 0.98, 1.0, 0.95),
                );
                let album_pill_w = 68.0;
                let custom_pill_w = 76.0;
                let swatch_d = 20.0;
                let swatch_gap = 6.0;
                let total_sw_w = 6.0 * swatch_d + 7.0 * swatch_gap + album_pill_w + custom_pill_w;
                let mut sx = row.right() - total_sw_w - 2.0;
                let cy = y + row_h * 0.5;
                for &ac in AccentColor::ALL {
                    let is_sel = cfg.accent_color == ac;
                    let hid = HitId::SetAccentColor(ac);
                    let hov = st.hovered.as_ref() == Some(&hid);
                    if ac == AccentColor::Album {
                        let pr = RectF::new(sx, cy - 12.0, album_pill_w, 24.0);
                        self.draw_button_bg(pr, 12.0, hov, is_sel, false, false, !is_sel);
                        let (ar, ag, ab) = self.res.album_accent_rgb.unwrap_or_else(|| AccentColor::Blue.base_rgb());
                        unsafe {
                            self.rt.FillEllipse(&D2D1_ELLIPSE { point: pt(pr.x + 11.0, cy), radiusX: 5.0, radiusY: 5.0 }, self.solid(rgba(ar, ag, ab, 0.96)));
                            if is_sel {
                                self.rt.DrawRoundedRectangle(&rr(pr, 12.0), self.solid(rgba(1.0, 1.0, 1.0, 0.85)), 1.3, None);
                            }
                        }
                        self.draw_text(tr(lang, "アルバム", "Album"), &self.res.fmt_small, RectF::new(pr.x + 20.0, pr.y, pr.w - 23.0, pr.h), if is_sel { rgba(1.0, 1.0, 1.0, 0.99) } else { rgba(0.90, 0.94, 1.0, 0.84) });
                        if let Some(iv) = pr.intersect(body) {
                            st.hits.push(HitBox { id: hid, rect: iv });
                        }
                        sx += album_pill_w + swatch_gap;
                    } else if ac == AccentColor::Custom {
                        let pr = RectF::new(sx, cy - 12.0, custom_pill_w, 24.0);
                        self.draw_button_bg(pr, 12.0, hov, is_sel || st.accent_picker_open, false, false, !(is_sel || st.accent_picker_open));
                        let cr = cfg.custom_accent_rgb[0] as f32 / 255.0;
                        let cg = cfg.custom_accent_rgb[1] as f32 / 255.0;
                        let cb = cfg.custom_accent_rgb[2] as f32 / 255.0;
                        unsafe {
                            self.rt.FillEllipse(&D2D1_ELLIPSE { point: pt(pr.x + 11.0, cy), radiusX: 5.0, radiusY: 5.0 }, self.solid(rgba(cr, cg, cb, 0.98)));
                            if is_sel {
                                self.rt.DrawRoundedRectangle(&rr(pr, 12.0), self.solid(rgba(1.0, 1.0, 1.0, 0.85)), 1.3, None);
                            }
                        }
                        self.draw_text(tr(lang, "カスタム", "Custom"), &self.res.fmt_small, RectF::new(pr.x + 20.0, pr.y, pr.w - 23.0, pr.h), if is_sel { rgba(1.0, 1.0, 1.0, 0.99) } else { rgba(0.90, 0.94, 1.0, 0.86) });
                        if let Some(iv) = pr.intersect(body) {
                            st.hits.push(HitBox { id: hid, rect: iv });
                        }
                        sx += custom_pill_w + swatch_gap;
                    } else {
                        let (sr, sg, sb) = ac.base_rgb();
                        let hr = RectF::new(sx - 2.0, cy - swatch_d * 0.5 - 2.0, swatch_d + 4.0, swatch_d + 4.0);
                        unsafe {
                            let rad = if hov || is_sel { swatch_d * 0.5 } else { swatch_d * 0.44 };
                            self.rt.FillEllipse(&D2D1_ELLIPSE { point: pt(sx + swatch_d * 0.5, cy), radiusX: rad, radiusY: rad }, self.solid(rgba(sr, sg, sb, 0.96)));
                            if is_sel {
                                self.rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(sx + swatch_d * 0.5, cy), radiusX: rad + 2.3, radiusY: rad + 2.3 }, self.solid(rgba(1.0, 1.0, 1.0, 0.94)), 1.5, None);
                            } else if hov {
                                self.rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(sx + swatch_d * 0.5, cy), radiusX: rad + 1.6, radiusY: rad + 1.6 }, self.solid(rgba(1.0, 1.0, 1.0, 0.55)), 1.1, None);
                            }
                        }
                        if let Some(iv) = hr.intersect(body) {
                            st.hits.push(HitBox { id: hid, rect: iv });
                        }
                        sx += swatch_d + swatch_gap;
                    }
                }
            }
            y += row_h + 4.0;

            if st.accent_picker_open {
                let card_h = 126.0;
                let card = RectF::new(x, y, row_w, card_h);
                if let Some(vis_c) = card.intersect(body) {
                    st.hover_hints.push((
                        vis_c,
                        tr(
                            lang,
                            "左パレットで彩度・明度、右バーで色相をドラッグしてリアルタイムに色を選択",
                            "Drag left palette for saturation/value and right bar for hue (live preview)",
                        )
                        .into(),
                        false,
                    ));
                    self.draw_recessed_well(card, 12.0);
                    let pad = 10.0;
                    let hue_w = 24.0;
                    let gap = 10.0;
                    let pal_h = 84.0;
                    let sv_r = RectF::new(card.x + pad, card.y + pad, (card.w - pad * 2.0 - hue_w - gap).max(80.0), pal_h);
                    let hue_r = RectF::new(sv_r.right() + gap, card.y + pad, hue_w, pal_h);
                    st.accent_sv_rect = sv_r;
                    st.accent_hue_rect = hue_r;

                    let (cr, cg, cb) = (
                        cfg.custom_accent_rgb[0] as f32 / 255.0,
                        cfg.custom_accent_rgb[1] as f32 / 255.0,
                        cfg.custom_accent_rgb[2] as f32 / 255.0,
                    );
                    let (_h_cur, cur_s, cur_v) = rgb_to_hsv(cr, cg, cb);
                    let (hr, hg, hb) = hsv_to_rgb(st.accent_hue, 1.0, 1.0);

                    // 2D SV gradient: horizontal white -> pure hue, overlaid with vertical transparent -> black
                    let sv_h_stops = [
                        D2D1_GRADIENT_STOP { position: 0.0, color: rgba(1.0, 1.0, 1.0, 1.0) },
                        D2D1_GRADIENT_STOP { position: 1.0, color: rgba(hr, hg, hb, 1.0) },
                    ];
                    let sv_v_stops = [
                        D2D1_GRADIENT_STOP { position: 0.0, color: rgba(0.0, 0.0, 0.0, 0.0) },
                        D2D1_GRADIENT_STOP { position: 1.0, color: rgba(0.0, 0.0, 0.0, 1.0) },
                    ];
                    unsafe {
                        if let Some(gb_h) = self.linear_grad(pt(sv_r.x, sv_r.y), pt(sv_r.right(), sv_r.y), &sv_h_stops) {
                            self.rt.FillRoundedRectangle(&rr(sv_r, 8.0), &gb_h);
                        }
                        if let Some(gb_v) = self.linear_grad(pt(sv_r.x, sv_r.y), pt(sv_r.x, sv_r.bottom()), &sv_v_stops) {
                            self.rt.FillRoundedRectangle(&rr(sv_r, 8.0), &gb_v);
                        }
                        self.rt.DrawRoundedRectangle(&rr(sv_r, 8.0), self.solid(rgba(1.0, 1.0, 1.0, 0.22)), 0.9, None);

                        let cx = sv_r.x + cur_s * sv_r.w;
                        let cy_sv = sv_r.y + (1.0 - cur_v) * sv_r.h;
                        self.rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(cx, cy_sv), radiusX: 6.2, radiusY: 6.2 }, self.solid(rgba(0.0, 0.0, 0.0, 0.72)), 1.6, None);
                        self.rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(cx, cy_sv), radiusX: 5.0, radiusY: 5.0 }, self.solid(rgba(1.0, 1.0, 1.0, 0.98)), 1.6, None);
                    }
                    if let Some(iv) = sv_r.intersect(body) {
                        st.hits.push(HitBox { id: HitId::AccentPickerSv, rect: iv });
                    }

                    // Vertical Hue rainbow bar
                    let hue_stops = [
                        D2D1_GRADIENT_STOP { position: 0.0 / 6.0, color: rgba(1.0, 0.0, 0.0, 1.0) },
                        D2D1_GRADIENT_STOP { position: 1.0 / 6.0, color: rgba(1.0, 1.0, 0.0, 1.0) },
                        D2D1_GRADIENT_STOP { position: 2.0 / 6.0, color: rgba(0.0, 1.0, 0.0, 1.0) },
                        D2D1_GRADIENT_STOP { position: 3.0 / 6.0, color: rgba(0.0, 1.0, 1.0, 1.0) },
                        D2D1_GRADIENT_STOP { position: 4.0 / 6.0, color: rgba(0.0, 0.0, 1.0, 1.0) },
                        D2D1_GRADIENT_STOP { position: 5.0 / 6.0, color: rgba(1.0, 0.0, 1.0, 1.0) },
                        D2D1_GRADIENT_STOP { position: 1.0, color: rgba(1.0, 0.0, 0.0, 1.0) },
                    ];
                    unsafe {
                        if let Some(gb_hue) = self.linear_grad(pt(hue_r.x, hue_r.y), pt(hue_r.x, hue_r.bottom()), &hue_stops) {
                            self.rt.FillRoundedRectangle(&rr(hue_r, 8.0), &gb_hue);
                        }
                        self.rt.DrawRoundedRectangle(&rr(hue_r, 8.0), self.solid(rgba(1.0, 1.0, 1.0, 0.22)), 0.9, None);
                        let hy = hue_r.y + (st.accent_hue.rem_euclid(360.0) / 360.0) * hue_r.h;
                        let bar_r = RectF::new(hue_r.x - 1.5, (hy - 3.0).clamp(hue_r.y, hue_r.bottom() - 6.0), hue_r.w + 3.0, 6.0);
                        self.rt.FillRoundedRectangle(&rr(bar_r, 3.0), self.solid(rgba(1.0, 1.0, 1.0, 0.96)));
                        self.rt.DrawRoundedRectangle(&rr(bar_r, 3.0), self.solid(rgba(0.0, 0.0, 0.0, 0.55)), 0.9, None);
                    }
                    if let Some(iv) = hue_r.intersect(body) {
                        st.hits.push(HitBox { id: HitId::AccentPickerHue, rect: iv });
                    }

                    // Bottom preview swatch + HEX readout
                    let info_y = sv_r.bottom() + 6.0;
                    unsafe {
                        self.rt.FillEllipse(
                            &D2D1_ELLIPSE { point: pt(card.x + pad + 8.0, info_y + 10.0), radiusX: 7.0, radiusY: 7.0 },
                            self.solid(rgba(cr, cg, cb, 0.98)),
                        );
                        self.rt.DrawEllipse(
                            &D2D1_ELLIPSE { point: pt(card.x + pad + 8.0, info_y + 10.0), radiusX: 7.0, radiusY: 7.0 },
                            self.solid(rgba(1.0, 1.0, 1.0, 0.65)),
                            1.0,
                            None,
                        );
                    }
                    let hex_txt = format!(
                        "#{:02X}{:02X}{:02X}   H:{:.0}°  S:{:.0}%  V:{:.0}%",
                        cfg.custom_accent_rgb[0],
                        cfg.custom_accent_rgb[1],
                        cfg.custom_accent_rgb[2],
                        st.accent_hue.rem_euclid(360.0),
                        cur_s * 100.0,
                        cur_v * 100.0
                    );
                    self.draw_text_tabular(
                        &hex_txt,
                        &self.res.fmt_small,
                        RectF::new(card.x + pad + 22.0, info_y, card.w - pad * 2.0 - 24.0, 20.0),
                        rgba(0.92, 0.96, 1.0, 0.92),
                    );
                }
                y += card_h + 8.0;
            }
        }
        y = self.draw_segmented_row_ex(
            11, x, row_w, y, tr(lang, "未読込時の背景", "Empty Background"),
            tr(lang, "ファイル未読み込み時の画面背景スタイル", "Background style when no media is loaded"),
            None, cfg.empty_bg,
            &[
                (EmptyBgStyle::AnimatedGradient, EmptyBgStyle::AnimatedGradient.label(lang), HitId::SetEmptyBg(EmptyBgStyle::AnimatedGradient)),
                (EmptyBgStyle::SolidDark, EmptyBgStyle::SolidDark.label(lang), HitId::SetEmptyBg(EmptyBgStyle::SolidDark)),
            ],
            body, st,
        );
        y = self.draw_segmented_row_ex(
            9, x, row_w, y, tr(lang, "操作バー自動非表示", "Auto-Hide Controls"),
            tr(lang, "動画再生時にマウス静止後コントロールを隠すまでの時間", "Delay before hiding playback controls during video playback"),
            None, cfg.overlay_hide_ms,
            &[
                (500, tr(lang, "0.5秒", "0.5s"), HitId::SetOverlayHide(500)),
                (900, tr(lang, "0.9秒", "0.9s"), HitId::SetOverlayHide(900)),
                (1500, tr(lang, "1.5秒", "1.5s"), HitId::SetOverlayHide(1500)),
                (2500, tr(lang, "2.5秒", "2.5s"), HitId::SetOverlayHide(2500)),
                (0, tr(lang, "常時", "Always"), HitId::SetOverlayHide(0)),
            ],
            body, st,
        );
        y = self.draw_segmented_row_ex(
            14, x, row_w, y, tr(lang, "操作バーの位置", "Control Bar Position"),
            tr(lang, "動画再生時のフローティング操作バーの配置位置", "Dock edge for the floating playback control bar"),
            None, cfg.control_bar_pos,
            &[
                (ControlBarPosition::Bottom, ControlBarPosition::Bottom.label(lang), HitId::SetControlBarPos(ControlBarPosition::Bottom)),
                (ControlBarPosition::Top, ControlBarPosition::Top.label(lang), HitId::SetControlBarPos(ControlBarPosition::Top)),
                (ControlBarPosition::Left, ControlBarPosition::Left.label(lang), HitId::SetControlBarPos(ControlBarPosition::Left)),
                (ControlBarPosition::Right, ControlBarPosition::Right.label(lang), HitId::SetControlBarPos(ControlBarPosition::Right)),
            ],
            body, st,
        );

        y = self.draw_settings_section_header(x, y, row_w, tr(lang, "表示・最適化", "Display & Performance"), true, body);
        y = self.draw_toggle_row_ex(
            x, row_w, y,
            tr(lang, "動的な透過最適化", "Dynamic Blur Saving"),
            tr(lang, "背景に動きがない時はブラー再計算を省いて GPU 負荷を削減", "Skip blur recomputation on static frames to save GPU usage"),
            solid_reason, cfg.dynamic_transparency, HitId::ToggleDynamicTransparency, body, st,
        );
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "高リフレッシュレート描画 (120Hz+)", "High-Refresh Animations (120Hz+)"),
            tr(lang, "120Hz / 144Hz モニタ接続時に UI アニメーションを最大 120fps で滑らかに描画（静止時は 0Hz）", "Render UI animations up to 120fps on 120Hz+ displays (0Hz when idle)"),
            cfg.high_refresh_anim, HitId::ToggleHighRefreshAnim, body, st,
        );
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "波形シークバー", "Wavy Seekbar"),
            tr(lang, "再生中のシークバー進行部分を滑らかに波打たせる", "Animate seekbar progress with a smooth wave while playing"),
            cfg.wavy_seekbar, HitId::ToggleWavySeekbar, body, st,
        );
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "シークサムネイル", "Seek Preview"),
            tr(lang, "シークバー上のカーソル位置の動画フレームをプレビュー表示", "Show video frame thumbnail when hovering the seekbar"),
            cfg.thumbnail_preview, HitId::ToggleThumbPreview, body, st,
        );
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "画面内通知", "On-Screen Toast"),
            tr(lang, "音量や速度変更・モード切替時に通知ピルを表示", "Show floating feedback pills when changing volume, speed, or modes"),
            cfg.osd_toast, HitId::ToggleOsdToast, body, st,
        );
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "タイトルバー表示", "Show Title Pill"),
            tr(lang, "動画再生時に画面左上へファイル名ピルを表示", "Display the current filename pill at top-left during playback"),
            cfg.show_title_pill, HitId::ToggleShowTitlePill, body, st,
        );
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "常に最前面", "Always on Top"),
            tr(lang, "他のウィンドウより前面に固定して表示", "Keep the player window above other windows"),
            cfg.always_on_top, HitId::ToggleAlwaysOnTop, body, st,
        );

        y = self.draw_settings_section_header(x, y, row_w, tr(lang, "シークバーのレイアウト編集", "Control Bar Layout Editor"), true, body);

        // Mode switcher (Video / Audio) + Reset button
        let mode_bar = RectF::new(x, y, 168.0, 26.0);
        if mode_bar.intersect(body).is_some() {
            self.draw_recessed_well(mode_bar, 13.0);
            for (mi, (is_aud, lbl)) in [
                (false, tr(lang, "動画", "Video")),
                (true, tr(lang, "音楽", "Audio")),
            ]
            .into_iter()
            .enumerate()
            {
                let mr = RectF::new(mode_bar.x + 2.0 + mi as f32 * 82.0, mode_bar.y + 2.0, 82.0, 22.0);
                let active = st.cbar_edit_audio == is_aud;
                let id = HitId::ControlBarEditMode(is_aud);
                let hov = st.hovered.as_ref() == Some(&id);
                if active || hov {
                    self.draw_button_bg(mr, 11.0, hov, active, false, false, false);
                }
                self.draw_text(lbl, &self.res.fmt_small_center, mr, if active { rgba(1.0, 1.0, 1.0, 0.99) } else { rgba(0.84, 0.88, 0.95, 0.76) });
                if let Some(iv) = mr.intersect(body) {
                    st.hits.push(HitBox { id, rect: iv });
                }
            }
        }
        let r_cbar_reset = RectF::new(x + row_w - 118.0, y, 118.0, 26.0);
        if let Some(rv) = r_cbar_reset.intersect(body) {
            self.draw_button_bg(r_cbar_reset, 13.0, st.hovered == Some(HitId::ControlBarReset), false, false, false, true);
            self.draw_text(tr(lang, "初期配置に戻す", "Reset Layout"), &self.res.fmt_small_center, r_cbar_reset, rgba(0.96, 0.98, 1.0, 0.94));
            st.hits.push(HitBox { id: HitId::ControlBarReset, rect: rv });
        }
        y += 34.0;

        let drag_opt = st.dragging_cbar.as_ref().filter(|d| d.moved).cloned();
        let skip_sec = cfg.edge_seek_sec.round() as i32;

        // Live WYSIWYG seekbar preview card
        let preview = RectF::new(x, y, row_w, 78.0);
        st.cbar_preview_rect = preview;
        if preview.intersect(body).is_some() {
            self.draw_recessed_well(preview, 18.0);
            // Mock progress bar track
            let mock_tr = RectF::new(preview.x + 16.0, preview.y + 15.0, preview.w - 32.0, 4.5);
            unsafe {
                self.rt.FillRoundedRectangle(&rr(mock_tr, 2.25), self.solid(rgba(1.0, 1.0, 1.0, 0.20)));
                let fw = mock_tr.w * 0.42;
                let fill_c = if self.is_liquid() { rgba(1.0, 1.0, 1.0, 0.88) } else { self.accent_hi(0.92) };
                self.rt.FillRoundedRectangle(&rr(RectF::new(mock_tr.x, mock_tr.y, fw, mock_tr.h), 2.25), self.solid(fill_c));
                self.rt.FillEllipse(&D2D1_ELLIPSE { point: pt(mock_tr.x + fw, mock_tr.y + 2.25), radiusX: 4.2, radiusY: 4.2 }, self.solid(rgba(1.0, 1.0, 1.0, 0.96)));
            }
            if drag_opt.is_some() {
                unsafe {
                    let z1 = preview.x + preview.w * 0.28;
                    let z2 = preview.x + preview.w * 0.72;
                    for zx in [z1, z2] {
                        self.rt.DrawLine(pt(zx, preview.y + 26.0), pt(zx, preview.bottom() - 8.0), self.solid(rgba(1.0, 1.0, 1.0, 0.14)), 1.0, None);
                    }
                }
                self.draw_text(tr(lang, "左", "Left"), &self.res.fmt_small_center, RectF::new(preview.x + 10.0, preview.y + 21.0, 40.0, 14.0), rgba(0.80, 0.86, 0.96, 0.46));
                self.draw_text(tr(lang, "中央", "Center"), &self.res.fmt_small_center, RectF::new(preview.x + preview.w * 0.5 - 24.0, preview.y + 21.0, 48.0, 14.0), rgba(0.80, 0.86, 0.96, 0.46));
                self.draw_text(tr(lang, "右", "Right"), &self.res.fmt_small_center, RectF::new(preview.right() - 50.0, preview.y + 21.0, 40.0, 14.0), rgba(0.80, 0.86, 0.96, 0.46));
            }
        }

        let draw_preview_glyph = |item: ControlBarItem, r: RectF, col: D2D1_COLOR_F| {
            let cx = r.x + r.w * 0.5;
            let cy = r.y + r.h * 0.5;
            match item {
                ControlBarItem::Prev => self.draw_icon_prev(cx, cy, col),
                ControlBarItem::SeekBack => self.draw_icon_seek_back(cx, cy, skip_sec, col),
                ControlBarItem::PlayPause => self.draw_icon_play(cx + 1.0, cy, 6.8, col),
                ControlBarItem::SeekForward => self.draw_icon_seek_forward(cx, cy, skip_sec, col),
                ControlBarItem::Next => self.draw_icon_next(cx, cy, col),
                ControlBarItem::Time => self.draw_text_tabular("01:23", &self.res.fmt_small_center, r, col),
                ControlBarItem::Loop => self.draw_icon_loop(cx, cy, LoopMode::All, col),
                ControlBarItem::Shuffle => self.draw_icon_shuffle(cx, cy, col),
                ControlBarItem::Speed => self.draw_text_tabular("1.0x", &self.res.fmt_small_center, r, col),
                ControlBarItem::Mute => self.draw_icon_volume(cx, cy, 80.0, false, col),
                ControlBarItem::Volume => {
                    let tr = RectF::new(r.x + 4.0, cy - 2.0, r.w - 8.0, 4.0);
                    unsafe {
                        self.rt.FillRoundedRectangle(&rr(tr, 2.0), self.solid(rgba(1.0, 1.0, 1.0, 0.25)));
                        self.rt.FillRoundedRectangle(&rr(RectF::new(tr.x, tr.y, tr.w * 0.65, tr.h), 2.0), self.solid(col));
                        self.rt.FillEllipse(&D2D1_ELLIPSE { point: pt(tr.x + tr.w * 0.65, cy), radiusX: 3.6, radiusY: 3.6 }, self.solid(col));
                    }
                }
                ControlBarItem::Fullscreen => self.draw_icon_fullscreen(cx, cy, false, col),
            }
        };

        let p_placed = Self::layout_3zone_horizontal(
            active_slots,
            preview.x + 16.0,
            preview.w - 32.0,
            4.0,
            |item| match item {
                ControlBarItem::PlayPause => 34.0,
                ControlBarItem::Time => 44.0,
                ControlBarItem::Speed => 36.0,
                ControlBarItem::Volume => 46.0,
                _ => 28.0,
            },
            &[],
            false,
        );
        let p_cy = preview.y + 52.0;
        for (slot_idx, item, zone, ix, iw) in p_placed {
            let ih = if item == ControlBarItem::PlayPause { 34.0 } else { 28.0 };
            let ir = RectF::new(ix, p_cy - ih * 0.5, iw, ih);
            st.cbar_preview_items.push((slot_idx, item, zone, ir));
            if let Some(iv) = ir.intersect(body) {
                let is_dragged = drag_opt.as_ref().map(|d| d.slot_idx == slot_idx).unwrap_or(false);
                let hov = drag_opt.is_none() && st.hovered == Some(HitId::ControlBarPreviewItem(slot_idx));
                if is_dragged {
                    unsafe {
                        self.rt.FillRoundedRectangle(&rr(ir, 8.0), self.solid(self.accent_base(0.14)));
                        self.rt.DrawRoundedRectangle(&rr(ir, 8.0), self.solid(self.accent_hi(0.45)), 1.0, None);
                    }
                } else {
                    self.draw_button_bg(ir, if item == ControlBarItem::PlayPause { ih * 0.5 } else { 8.0 }, hov, item == ControlBarItem::PlayPause, false, false, hov);
                    let col = if hov { self.accent_hi(0.98) } else { rgba(0.94, 0.97, 1.0, 0.92) };
                    draw_preview_glyph(item, ir, col);
                }
                st.hits.push(HitBox { id: HitId::ControlBarPreviewItem(slot_idx), rect: iv });
            }
        }
        if let Some(d) = drag_opt.as_ref() {
            if !d.over_tray {
                if let Some(dx_line) = d.drop_indicator_x {
                    unsafe {
                        self.rt.DrawLine(
                            pt(dx_line, preview.y + 30.0),
                            pt(dx_line, preview.bottom() - 8.0),
                            self.solid(self.accent_hi(0.98)),
                            2.4,
                            &self.res.stroke_round,
                        );
                    }
                }
            }
        }
        y = preview.bottom() + 6.0;

        // Context hint caption
        let hint_txt = if let Some(d) = drag_opt.as_ref() {
            if d.over_tray {
                if is_en(lang) {
                    format!("Drop \"{}\" here to hide", d.item.label(lang))
                } else {
                    format!("「{}」をドロップして非表示", d.item.label(lang))
                }
            } else {
                let zn = match d.drop_zone {
                    ControlBarZone::Left => tr(lang, "左", "Left"),
                    ControlBarZone::Center => tr(lang, "中央", "Center"),
                    ControlBarZone::Right => tr(lang, "右", "Right"),
                };
                if is_en(lang) {
                    format!("Moving \"{}\" to {}", d.item.label(lang), zn)
                } else {
                    format!("「{}」を {} に移動中", d.item.label(lang), zn)
                }
            }
        } else if let Some(HitId::ControlBarPreviewItem(idx)) | Some(HitId::ControlBarTrayItem(idx)) = st.hovered {
            if let Some(sl) = active_slots.get(idx) {
                if sl.visible {
                    if is_en(lang) {
                        format!("\"{}\" — Drag to move / drop below or right-click to hide", sl.item.label(lang))
                    } else {
                        format!("「{}」— ドラッグで移動 / 下へドロップ・右クリックで非表示", sl.item.label(lang))
                    }
                } else if is_en(lang) {
                    format!("\"{}\" — Click or drag onto bar to show", sl.item.label(lang))
                } else {
                    format!("「{}」— クリックまたはバーへドラッグして表示", sl.item.label(lang))
                }
            } else {
                tr(lang, "要素をドラッグして左・中央・右へ自由に配置（下へ出すと非表示）", "Drag controls freely across Left, Center, and Right (drop below to hide)").to_string()
            }
        } else {
            tr(lang, "要素をドラッグして左・中央・右へ自由に配置（下へ出すと非表示）", "Drag controls freely across Left, Center, and Right (drop below to hide)").to_string()
        };
        let hint_r = RectF::new(x + 2.0, y, row_w - 4.0, 18.0);
        if hint_r.intersect(body).is_some() {
            self.draw_text(&hint_txt, &self.res.fmt_small, hint_r, rgba(0.82, 0.88, 0.96, 0.72));
        }
        y += 22.0;

        // Hidden items tray (multi-row wrapped so every hidden item remains reachable)
        let tray = RectF::new(x, y, row_w, tray_h);
        st.cbar_tray_rect = tray;
        if tray.intersect(body).is_some() {
            let hl_tray = drag_opt.as_ref().map(|d| d.over_tray).unwrap_or(false);
            self.draw_recessed_well(tray, 12.0);
            if hl_tray {
                unsafe {
                    self.rt.DrawRoundedRectangle(&rr(tray, 12.0), self.solid(self.accent_hi(0.70)), 1.5, None);
                }
            }
        }
        let has_hidden = !tray_layout.is_empty();
        for &(slot_idx, item, rel_x, rel_y, cw) in &tray_layout {
            let lbl = item.label(lang);
            let cr = RectF::new(tray.x + rel_x, tray.y + rel_y, cw, chip_h);
            st.cbar_tray_items.push((slot_idx, item, cr));
            if let Some(iv) = cr.intersect(body) {
                let hov = drag_opt.is_none() && st.hovered == Some(HitId::ControlBarTrayItem(slot_idx));
                self.draw_button_bg(cr, 13.0, hov, false, false, false, true);
                self.draw_text(lbl, &self.res.fmt_small_center, cr, if hov { rgba(1.0, 1.0, 1.0, 0.98) } else { rgba(0.86, 0.90, 0.98, 0.86) });
                st.hits.push(HitBox { id: HitId::ControlBarTrayItem(slot_idx), rect: iv });
            }
        }
        if !has_hidden && tray.intersect(body).is_some() {
            self.draw_text(
                tr(lang, "ここにドロップして要素を非表示", "Drop items here to hide"),
                &self.res.fmt_small_center,
                tray,
                rgba(0.78, 0.84, 0.94, 0.50),
            );
        }

        // Floating dragged chip rendered on top
        if let Some(d) = drag_opt {
            let lbl = d.item.label(lang);
            let fw = (self.res.measure_text_width(lbl, &self.res.fmt_small) + 36.0).clamp(72.0, 148.0);
            let fr = RectF::new(d.cursor_x - fw * 0.5, d.cursor_y - 15.0, fw, 30.0);
            unsafe {
                self.rt.FillRoundedRectangle(
                    &rr(RectF::new(fr.x, fr.y + 3.0, fr.w, fr.h), 15.0),
                    self.solid(rgba(0.0, 0.0, 0.0, 0.36)),
                );
            }
            self.draw_button_bg(fr, 15.0, true, true, false, false, false);
            draw_preview_glyph(d.item, RectF::new(fr.x + 6.0, fr.y + 2.0, 24.0, 26.0), self.accent_hi(0.98));
            self.draw_text(lbl, &self.res.fmt_small, RectF::new(fr.x + 30.0, fr.y, fr.w - 38.0, fr.h), rgba(1.0, 1.0, 1.0, 0.99));
        }
        unsafe {
            self.rt.PopAxisAlignedClip();
        }
        self.draw_settings_scrollbar(body, content_h, st);
    }

    fn draw_tab_keybinds(&self, body: RectF, cfg: &AppConfig, st: &mut SettingsState) {
        let footer_h = 52.0;
        let row_h = 34.0;
        let hdr_h = 28.0;
        let list_area = RectF::new(body.x, body.y, body.w, (body.h - footer_h).max(row_h));

        let mouse_count = 5usize;
        let group_count = Action::GROUPS.len();
        let content_h = (1 + group_count) as f32 * hdr_h
            + (mouse_count + Action::ALL.len()) as f32 * row_h
            + 8.0;
        self.prepare_settings_scroll(list_area, content_h, st);

        unsafe {
            self.rt.PushAxisAlignedClip(&r2d(list_area), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }

        let lang = cfg.ui_language;
        let mut y = list_area.y - st.scroll_y;
        let track_w = if st.max_scroll_y > 1.0 { 14.0 } else { 0.0 };
        let row_w = list_area.w - track_w;

        if RectF::new(list_area.x, y, row_w, hdr_h).intersect(list_area).is_some() {
            self.draw_text(tr(lang, "マウス", "Mouse"), &self.res.fmt_section, RectF::new(list_area.x + 10.0, y + 4.0, 200.0, 20.0), rgba(0.86, 0.90, 0.98, 0.86));
        }
        y += hdr_h;

        let mouse_rows = [
            (tr(lang, "左クリック", "Left Click"), cfg.mouse.left_click.label(lang), HitId::SettingsMouseLeft),
            (tr(lang, "ダブルクリック", "Double Click"), cfg.mouse.double_click.label(lang), HitId::SettingsMouseDouble),
            (tr(lang, "中クリック", "Middle Click"), cfg.mouse.middle_click.label(lang), HitId::SettingsMouseMiddle),
            (tr(lang, "ホイール（動画・音声）", "Wheel (Video / Audio)"), cfg.mouse.wheel.label(lang), HitId::SettingsMouseWheel),
            (tr(lang, "ホイール（静止画）", "Wheel (Images)"), cfg.mouse.image_wheel.label(lang), HitId::SettingsMouseImageWheel),
        ];

        for (label, val, id) in mouse_rows {
            let row = RectF::new(list_area.x, y + 1.0, row_w, row_h - 3.0);
            if let Some(vis) = row.intersect(list_area) {
                let hov = st.hovered.as_ref() == Some(&id);
                self.draw_button_bg(row, 8.0, hov, false, false, false, false);
                self.draw_text(label, &self.res.fmt_body, RectF::new(row.x + 10.0, row.y, row.w - 154.0, row.h), rgba(0.96, 0.98, 1.0, 0.96));
                let badge = RectF::new(row.right() - 140.0, row.y + 3.0, 132.0, row.h - 6.0);
                self.draw_button_bg(badge, 12.0, false, true, false, false, false);
                self.draw_text(val, &self.res.fmt_small_center, badge, rgba(0.98, 0.99, 1.0, 0.98));
                st.hits.push(HitBox { id, rect: vis });
            }
            y += row_h;
        }

        for &(group_name, actions) in Action::GROUPS {
            let hdr_r = RectF::new(list_area.x, y, row_w, hdr_h);
            if hdr_r.intersect(list_area).is_some() {
                unsafe {
                    self.rt.DrawLine(
                        pt(list_area.x + 4.0, y + 5.0),
                        pt(list_area.x + row_w - 4.0, y + 5.0),
                        self.solid(rgba(1.0, 1.0, 1.0, if self.is_liquid() { 0.18 } else { 0.12 })),
                        1.0,
                        None,
                    );
                }
                self.draw_text(action_group_label(group_name, lang), &self.res.fmt_section, RectF::new(list_area.x + 10.0, y + 8.0, 220.0, 18.0), rgba(0.86, 0.90, 0.98, 0.86));
            }
            y += hdr_h;

            for &action in actions {
                let row = RectF::new(list_area.x, y + 1.0, row_w, row_h - 3.0);
                if row.intersect(list_area).is_some() {
                    let reset_id = HitId::SettingsKeyReset(action);
                    let hov_reset = st.hovered.as_ref() == Some(&reset_id);
                    let slot0_id = HitId::SettingsKeySlot(action, 0);
                    let slot1_id = HitId::SettingsKeySlot(action, 1);
                    let any_hov = st.hovered.as_ref() == Some(&slot0_id)
                        || st.hovered.as_ref() == Some(&slot1_id)
                        || hov_reset;

                    let cap_any = st.capturing_action.map(|(a, _)| a) == Some(action);
                    self.draw_button_bg(row, 8.0, any_hov, cap_any, false, false, false);

                    let btn_sz = 22.0;
                    let btn_y = row.y + (row.h - btn_sz) * 0.5;
                    let r_reset = RectF::new(row.right() - btn_sz - 6.0, btn_y, btn_sz, btn_sz);
                    let slot_w = 104.0;
                    let b1 = RectF::new(r_reset.x - slot_w - 6.0, row.y + 3.0, slot_w, row.h - 6.0);
                    let b0 = RectF::new(b1.x - slot_w - 6.0, row.y + 3.0, slot_w, row.h - 6.0);

                    let label_w = (b0.x - row.x - 14.0).max(80.0);
                    self.draw_text(
                        action.label(lang),
                        &self.res.fmt_body,
                        RectF::new(row.x + 10.0, row.y, label_w, row.h),
                        rgba(0.96, 0.98, 1.0, 0.96),
                    );

                    let mut any_non_default = false;
                    for (slot, badge) in [(0u8, b0), (1u8, b1)] {
                        let key_val = cfg.key_for(action, slot);
                        let is_empty = key_val.is_empty();
                        if (slot == 0 && key_val != action.default_key())
                            || (slot == 1 && key_val != action.default_alt_key())
                        {
                            any_non_default = true;
                        }
                        let capturing = st.capturing_action == Some((action, slot));
                        let sid = HitId::SettingsKeySlot(action, slot);
                        let hov_s = st.hovered.as_ref() == Some(&sid);
                        let key_text = if capturing {
                            tr(lang, "キー入力...", "Press key...")
                        } else if is_empty {
                            if slot == 0 { tr(lang, "未設定", "Unbound") } else { tr(lang, "追加 (+)", "Add (+)") }
                        } else {
                            key_val
                        };
                        self.draw_button_bg(badge, 11.0, capturing || hov_s, !is_empty, capturing, false, is_empty);
                        let badge_col = if capturing {
                            self.primary_btn_text_color()
                        } else if is_empty {
                            rgba(0.80, 0.84, 0.92, 0.56)
                        } else {
                            rgba(0.97, 0.99, 1.0, 0.96)
                        };
                        self.draw_text(key_text, &self.res.fmt_small_center, badge, badge_col);
                        if let Some(vb) = badge.intersect(list_area) {
                            st.hits.push(HitBox { id: sid, rect: vb });
                        }
                    }

                    if any_non_default {
                        self.draw_button_bg(r_reset, 11.0, hov_reset, false, false, false, false);
                        let rc_col = if hov_reset {
                            rgba(1.0, 1.0, 1.0, 0.98)
                        } else {
                            rgba(0.84, 0.90, 0.98, 0.72)
                        };
                        self.draw_icon_reset(r_reset.x + btn_sz * 0.5, r_reset.y + btn_sz * 0.5, rc_col);
                        if let Some(vr) = r_reset.intersect(list_area) {
                            st.hits.push(HitBox { id: reset_id, rect: vr });
                        }
                    }
                }
                y += row_h;
            }
        }

        unsafe {
            self.rt.PopAxisAlignedClip();
        }
        self.draw_settings_scrollbar(list_area, content_h, st);

        let sep_y = list_area.bottom() + 8.0;
        unsafe {
            self.rt.DrawLine(
                pt(body.x, sep_y),
                pt(body.right(), sep_y),
                self.solid(rgba(1.0, 1.0, 1.0, if self.is_liquid() { 0.20 } else { 0.12 })),
                1.0,
                None,
            );
        }

        let fy = sep_y + 10.0;
        let (hint, hint_col) = if let Some((act, slot)) = st.capturing_action {
            (
                if is_en(lang) {
                    format!("Press key {} for \"{}\" · Delete to clear · Esc to cancel", slot + 1, act.label(lang))
                } else {
                    format!("「{}」キー{}を入力 · Delete で空にする · Esc でキャンセル", act.label(lang), slot + 1)
                },
                self.active_tint_color(),
            )
        } else if !st.key_status_msg.is_empty() {
            (st.key_status_msg.clone(), rgba(0.76, 0.96, 0.84, 0.96))
        } else {
            (
                tr(lang, "各枠をクリックで変更 (2つまで割当可) · Delete / 右クリックで空", "Click slot to bind (up to 2 keys) · Delete or right-click to clear").to_string(),
                rgba(0.84, 0.88, 0.95, 0.82),
            )
        };
        self.draw_text(&hint, &self.res.fmt_small, RectF::new(body.x, fy, body.w - 138.0, 28.0), hint_col);

        let r_reset = RectF::new(body.right() - 128.0, fy, 128.0, 28.0);
        self.draw_button_bg(r_reset, 14.0, st.hovered == Some(HitId::SettingsResetKeys), false, false, false, true);
        self.draw_text(tr(lang, "デフォルトに戻す", "Reset Defaults"), &self.res.fmt_small_center, r_reset, rgba(0.96, 0.98, 1.0, 0.94));
        st.hits.push(HitBox { id: HitId::SettingsResetKeys, rect: r_reset });
    }

    fn draw_tab_apps_and_files(&self, body: RectF, cfg: &AppConfig, cfg_path_str: &str, st: &mut SettingsState) {
        let lang = cfg.ui_language;
        let total_ext = VIDEO_EXTENSIONS.len() + AUDIO_EXTENSIONS.len() + IMAGE_EXTENSIONS.len();
        let status_extra = if st.status_msg.is_empty() { 0.0 } else { 14.0 };
        let content_h = 752.0 + status_extra;
        self.prepare_settings_scroll(body, content_h, st);
        let row_w = if st.max_scroll_y > 1.0 { body.w - 14.0 } else { body.w };
        let x = body.x;

        unsafe {
            self.rt.PushAxisAlignedClip(&r2d(body), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        let mut y = body.y + 4.0 - st.scroll_y;

        let hdr_r = RectF::new(x, y, row_w, 22.0);
        if hdr_r.intersect(body).is_some() {
            let dot_col = if st.is_registered {
                rgba(0.26, 0.88, 0.48, 0.98)
            } else {
                rgba(0.98, 0.78, 0.36, 0.98)
            };
            unsafe {
                self.rt.FillEllipse(
                    &D2D1_ELLIPSE { point: pt(x + 5.0, y + 10.0), radiusX: 3.8, radiusY: 3.8 },
                    self.solid(dot_col),
                );
            }
            self.draw_text(
                if st.is_registered {
                    tr(lang, "既定のアプリ · 登録済み", "Default Apps · Registered")
                } else {
                    tr(lang, "既定のアプリ · 未登録", "Default Apps · Not Registered")
                },
                &self.res.fmt_section,
                RectF::new(x + 16.0, y, row_w - 16.0, 20.0),
                rgba(0.97, 0.99, 1.0, 0.96),
            );
        }
        y += 26.0;

        let desc_r = RectF::new(x, y, row_w, 34.0);
        if desc_r.intersect(body).is_some() {
            let desc = if is_en(lang) {
                format!("Registers {} video, audio, and image formats with Windows Default Apps.", total_ext)
            } else {
                format!("動画・音声・画像の計 {} 形式を Windows の既定のアプリ候補へ登録します。", total_ext)
            };
            self.draw_text(
                &desc,
                &self.res.fmt_wrap,
                desc_r,
                rgba(0.88, 0.92, 0.97, 0.86),
            );
        }
        y += 40.0;

        let gap = 8.0;
        let btn_w = (row_w - gap * 2.0) / 3.0;
        let r_reg = RectF::new(x, y, btn_w, 34.0);
        let r_win = RectF::new(x + btn_w + gap, y, btn_w, 34.0);
        let r_unreg = RectF::new(x + (btn_w + gap) * 2.0, y, btn_w, 34.0);
        if r_reg.intersect(body).is_some() {
            let reg_primary = !st.is_registered;
            self.draw_button_bg(r_reg, 17.0, st.hovered == Some(HitId::SettingsAssocRegister), false, reg_primary, false, !reg_primary);
            self.draw_text(
                if st.is_registered { tr(lang, "登録を更新", "Update Registration") } else { tr(lang, "アプリを登録", "Register App") },
                &self.res.fmt_small_center,
                r_reg,
                if reg_primary { self.primary_btn_text_color() } else { rgba(0.97, 0.99, 1.0, 0.96) },
            );
            if let Some(v) = r_reg.intersect(body) {
                st.hits.push(HitBox { id: HitId::SettingsAssocRegister, rect: v });
                st.hover_hints.push((v, tr(lang, "現在の実行ファイルパスで対応拡張子を Windows に登録", "Register supported formats for this executable in Windows").into(), false));
            }

            let win_primary = st.is_registered;
            self.draw_button_bg(r_win, 17.0, st.hovered == Some(HitId::SettingsAssocOpenWin), false, win_primary, false, !win_primary);
            self.draw_text(
                tr(lang, "既定のアプリ設定", "Default Apps Settings"),
                &self.res.fmt_small_center,
                r_win,
                if win_primary { self.primary_btn_text_color() } else { rgba(0.97, 0.99, 1.0, 0.96) },
            );
            if let Some(v) = r_win.intersect(body) {
                st.hits.push(HitBox { id: HitId::SettingsAssocOpenWin, rect: v });
                st.hover_hints.push((v, tr(lang, "Windows 設定の「既定のアプリ」画面を開く", "Open Windows Default Apps settings").into(), false));
            }

            self.draw_button_bg(r_unreg, 17.0, st.hovered == Some(HitId::SettingsAssocUnregister), false, false, true, true);
            self.draw_text(
                tr(lang, "登録解除", "Unregister"),
                &self.res.fmt_small_center,
                r_unreg,
                if self.is_liquid() { rgba(1.0, 1.0, 1.0, 0.99) } else { rgba(1.0, 0.78, 0.78, 0.98) },
            );
            if let Some(v) = r_unreg.intersect(body) {
                st.hits.push(HitBox { id: HitId::SettingsAssocUnregister, rect: v });
                st.hover_hints.push((v, tr(lang, "Windows への関連付け登録を解除", "Remove SimplePlayer file associations from Windows").into(), false));
            }
        }
        y += 42.0;

        if !st.status_msg.is_empty() {
            let sr = RectF::new(x, y, row_w, 18.0);
            if sr.intersect(body).is_some() {
                self.draw_text(&st.status_msg, &self.res.fmt_small, sr, rgba(0.76, 0.96, 0.84, 0.96));
            }
            y += 22.0;
        } else {
            y += 8.0;
        }

        y = self.draw_settings_section_header(x, y, row_w, tr(lang, "スクリーンショット", "Screenshots"), true, body);
        y = self.draw_segmented_row_ex(
            10, x, row_w, y, tr(lang, "保存形式", "Format"),
            tr(lang, "スクリーンショット保存時の画像フォーマット", "Image format used when saving screenshots"),
            None, cfg.screenshot_format,
            &[
                (ScreenshotFormat::Png, ScreenshotFormat::Png.label(), HitId::SetScreenshotFormat(ScreenshotFormat::Png)),
                (ScreenshotFormat::Jpg, ScreenshotFormat::Jpg.label(), HitId::SetScreenshotFormat(ScreenshotFormat::Jpg)),
                (ScreenshotFormat::Webp, ScreenshotFormat::Webp.label(), HitId::SetScreenshotFormat(ScreenshotFormat::Webp)),
            ],
            body, st,
        );

        let ss_lbl = RectF::new(x, y, row_w, 18.0);
        if ss_lbl.intersect(body).is_some() {
            self.draw_text(tr(lang, "保存先フォルダ", "Save Folder"), &self.res.fmt_small, ss_lbl, rgba(0.90, 0.94, 1.0, 0.90));
        }
        y += 20.0;

        let ss_box = RectF::new(x, y, row_w - 196.0, 30.0);
        if ss_box.intersect(body).is_some() {
            self.draw_recessed_well(ss_box, 10.0);
            let ss_dir = cfg.resolved_screenshot_dir().to_string_lossy().into_owned();
            let ss_disp = self.res.middle_ellipsis(&ss_dir, ss_box.w - 20.0, &self.res.fmt_small);
            self.draw_text(&ss_disp, &self.res.fmt_small, RectF::new(ss_box.x + 10.0, ss_box.y, ss_box.w - 18.0, ss_box.h), rgba(0.94, 0.96, 1.0, 0.94));

            let r_pick = RectF::new(ss_box.right() + 8.0, y, 90.0, 30.0);
            self.draw_button_bg(r_pick, 15.0, st.hovered == Some(HitId::SettingsPickScreenshotDir), false, false, false, true);
            self.draw_text(tr(lang, "変更...", "Browse..."), &self.res.fmt_small_center, r_pick, rgba(0.96, 0.98, 1.0, 0.95));
            if let Some(v) = r_pick.intersect(body) {
                st.hits.push(HitBox { id: HitId::SettingsPickScreenshotDir, rect: v });
            }

            let r_open_ss = RectF::new(r_pick.right() + 8.0, y, 90.0, 30.0);
            self.draw_button_bg(r_open_ss, 15.0, st.hovered == Some(HitId::SettingsOpenScreenshotDir), false, false, false, true);
            self.draw_text(tr(lang, "開く", "Open"), &self.res.fmt_small_center, r_open_ss, rgba(0.96, 0.98, 1.0, 0.95));
            if let Some(v) = r_open_ss.intersect(body) {
                st.hits.push(HitBox { id: HitId::SettingsOpenScreenshotDir, rect: v });
            }
        }
        y += 40.0;

        y = self.draw_settings_section_header(x, y, row_w, tr(lang, "システム", "System"), true, body);
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "メディアコントロール連携 (SMTC)", "Windows Media Controls (SMTC)"),
            tr(lang, "Windows 音量パネル・ロック画面・メディアキーと連携", "Integrate with Windows media flyout, lock screen, and media keys"),
            cfg.smtc_enabled, HitId::ToggleSmtc, body, st,
        );
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "単一ウィンドウで開く", "Single Instance"),
            tr(lang, "別ファイルを開いた時に既存ウィンドウで切り替える", "Reuse the existing window when opening files from Explorer"),
            cfg.single_instance, HitId::ToggleSingleInstance, body, st,
        );
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "再生中のスリープ防止", "Prevent System Sleep"),
            tr(lang, "動画再生中は画面消灯とシステムスリープを抑止", "Keep display and system awake during video playback"),
            cfg.prevent_sleep, HitId::TogglePreventSleep, body, st,
        );

        let upd_hdr = if is_en(lang) {
            format!("Updates · v{}", CURRENT_VERSION)
        } else {
            format!("アップデート · v{}", CURRENT_VERSION)
        };
        y = self.draw_settings_section_header(x, y, row_w, &upd_hdr, true, body);
        y = self.draw_toggle_row(
            x, row_w, y,
            tr(lang, "起動時に自動で更新確認", "Auto-Check Updates"),
            tr(lang, "オフ時は自動のネットワーク通信を行いません", "When off, no automatic network connections are made"),
            cfg.auto_check_updates, HitId::ToggleAutoCheckUpdates, body, st,
        );

        // Update actions row
        let upd_row = RectF::new(x, y, row_w, 30.0);
        if upd_row.intersect(body).is_some() {
            let is_checking = matches!(st.update_status, UpdateStatus::Checking { .. });
            let is_busy = matches!(
                st.update_status,
                UpdateStatus::Checking { .. }
                    | UpdateStatus::Downloading { .. }
                    | UpdateStatus::Applying { .. }
                    | UpdateStatus::ReadyToRestart { .. }
            );
            let chk_w = if is_en(lang) { 104.0 } else { 106.0 };
            let r_chk = RectF::new(x, y, chk_w, 30.0);
            self.draw_button_bg(
                r_chk,
                15.0,
                !is_busy && st.hovered == Some(HitId::SettingsCheckUpdates),
                false,
                false,
                false,
                true,
            );
            let chk_lbl = if is_checking {
                tr(lang, "確認中...", "Checking...")
            } else {
                tr(lang, "今すぐ確認", "Check Now")
            };
            self.draw_text(
                chk_lbl,
                &self.res.fmt_small_center,
                r_chk,
                if is_busy { rgba(0.84, 0.88, 0.94, 0.56) } else { rgba(0.96, 0.98, 1.0, 0.96) },
            );
            if !is_busy {
                if let Some(v) = r_chk.intersect(body) {
                    st.hits.push(HitBox { id: HitId::SettingsCheckUpdates, rect: v });
                }
            }

            let mut bx = r_chk.right() + 8.0;
            match &st.update_status {
                UpdateStatus::Available { .. } => {
                    let apply_w = if is_en(lang) { 132.0 } else { 126.0 };
                    let r_app = RectF::new(bx, y, apply_w, 30.0);
                    self.draw_button_bg(
                        r_app,
                        15.0,
                        st.hovered == Some(HitId::SettingsApplyUpdate),
                        false,
                        true,
                        false,
                        false,
                    );
                    self.draw_text(
                        tr(lang, "更新して再起動", "Update & Restart"),
                        &self.res.fmt_small_center,
                        r_app,
                        self.primary_btn_text_color(),
                    );
                    if let Some(v) = r_app.intersect(body) {
                        st.hits.push(HitBox { id: HitId::SettingsApplyUpdate, rect: v });
                    }
                    bx = r_app.right() + 8.0;

                    let skip_w = if is_en(lang) { 96.0 } else { 90.0 };
                    let r_skp = RectF::new(bx, y, skip_w, 30.0);
                    self.draw_button_bg(
                        r_skp,
                        15.0,
                        st.hovered == Some(HitId::SettingsSkipUpdate),
                        false,
                        false,
                        false,
                        true,
                    );
                    self.draw_text(
                        tr(lang, "スキップ", "Skip Version"),
                        &self.res.fmt_small_center,
                        r_skp,
                        rgba(0.95, 0.97, 1.0, 0.94),
                    );
                    if let Some(v) = r_skp.intersect(body) {
                        st.hits.push(HitBox { id: HitId::SettingsSkipUpdate, rect: v });
                    }
                    bx = r_skp.right() + 8.0;

                    let notes_w = (row_w - (bx - x)).clamp(52.0, 76.0);
                    if bx + notes_w <= x + row_w + 1.0 {
                        let r_nt = RectF::new(bx, y, notes_w, 30.0);
                        self.draw_button_bg(
                            r_nt,
                            15.0,
                            st.hovered == Some(HitId::SettingsOpenReleaseNotes),
                            false,
                            false,
                            false,
                            true,
                        );
                        self.draw_text(
                            tr(lang, "詳細", "Notes"),
                            &self.res.fmt_small_center,
                            r_nt,
                            rgba(0.92, 0.96, 1.0, 0.90),
                        );
                        if let Some(v) = r_nt.intersect(body) {
                            st.hits.push(HitBox { id: HitId::SettingsOpenReleaseNotes, rect: v });
                        }
                    }
                }
                UpdateStatus::Downloading { received, total, .. } => {
                    let bar_w = (x + row_w - bx).max(60.0);
                    let bar_bg = RectF::new(bx, y + 11.0, bar_w, 8.0);
                    self.draw_recessed_well(bar_bg, 4.0);
                    let frac = if *total > 0 {
                        (*received as f32 / *total as f32).clamp(0.03, 1.0)
                    } else {
                        0.25
                    };
                    let fill_r = RectF::new(bar_bg.x, bar_bg.y, (bar_bg.w * frac).max(8.0), bar_bg.h);
                    unsafe {
                        self.rt.FillRoundedRectangle(&rr(fill_r, 4.0), self.solid(self.active_tint_color()));
                    }
                }
                _ => {}
            }
        }
        y += 36.0;

        // Update status line
        let upd_stat_r = RectF::new(x, y, row_w, 20.0);
        if upd_stat_r.intersect(body).is_some() {
            let (stat_txt, stat_col) = match &st.update_status {
                UpdateStatus::Idle => {
                    if !cfg.skipped_update_version.is_empty() {
                        let s = if is_en(lang) {
                            format!("Skipped v{} (click Check Now to view again)", cfg.skipped_update_version)
                        } else {
                            format!("v{} をスキップ中（「今すぐ確認」で再表示できます）", cfg.skipped_update_version)
                        };
                        (s, rgba(0.84, 0.89, 0.96, 0.82))
                    } else {
                        let s = tr(
                            lang,
                            "GitHub Releases から最新版の有無を確認できます",
                            "Check GitHub Releases for newer versions",
                        )
                        .to_string();
                        (s, rgba(0.84, 0.89, 0.96, 0.80))
                    }
                }
                UpdateStatus::Checking { .. } => (
                    tr(lang, "GitHub で最新版を確認中...", "Checking GitHub Releases...").to_string(),
                    rgba(0.86, 0.92, 1.0, 0.90),
                ),
                UpdateStatus::UpToDate => (
                    if is_en(lang) {
                        format!("Up to date (v{})", CURRENT_VERSION)
                    } else {
                        format!("最新バージョンです (v{})", CURRENT_VERSION)
                    },
                    rgba(0.68, 0.95, 0.78, 0.96),
                ),
                UpdateStatus::Available { info, .. } => {
                    let t = self.active_tint_color();
                    let bright_tint = rgba(
                        (t.r + (1.0 - t.r) * 0.34).min(1.0),
                        (t.g + (1.0 - t.g) * 0.34).min(1.0),
                        (t.b + (1.0 - t.b) * 0.34).min(1.0),
                        0.98,
                    );
                    (format_update_summary(lang, info), bright_tint)
                }
                UpdateStatus::Downloading { info, received, total } => {
                    let pct = if *total > 0 { (*received * 100 / *total).min(100) } else { 0 };
                    let s = if is_en(lang) {
                        format!("Downloading {} ({}%)...", info.asset_name, pct)
                    } else {
                        format!("{} をダウンロード中 ({}%)...", info.asset_name, pct)
                    };
                    (s, rgba(0.88, 0.94, 1.0, 0.95))
                }
                UpdateStatus::Applying { .. } => (
                    tr(lang, "SHA-256 を検証して更新を適用しています...", "Verifying SHA-256 and applying update...").to_string(),
                    rgba(0.88, 0.94, 1.0, 0.95),
                ),
                UpdateStatus::ReadyToRestart { version } => (
                    if is_en(lang) {
                        format!("Updated to v{}. Restarting...", version)
                    } else {
                        format!("v{} へ更新しました。再起動しています...", version)
                    },
                    rgba(0.68, 0.95, 0.78, 0.98),
                ),
                UpdateStatus::Error { code, detail, .. } => (
                    format_update_error(lang, *code, detail),
                    rgba(1.0, 0.78, 0.56, 0.96),
                ),
            };
            let disp = self.res.middle_ellipsis(&stat_txt, row_w, &self.res.fmt_small);
            self.draw_text(&disp, &self.res.fmt_small, upd_stat_r, stat_col);
        }
        y += 28.0;

        let mode_str = if st.portable_mode {
            tr(lang, "設定ファイル（ポータブル）", "Configuration File (Portable)")
        } else {
            tr(lang, "設定ファイル（インストール）", "Configuration File (Installed)")
        };
        y = self.draw_settings_section_header(x, y, row_w, mode_str, true, body);

        let cfg_box = RectF::new(x, y, row_w - 118.0, 30.0);
        if cfg_box.intersect(body).is_some() {
            self.draw_recessed_well(cfg_box, 10.0);
            let cfg_disp = self.res.middle_ellipsis(cfg_path_str, cfg_box.w - 20.0, &self.res.fmt_small);
            self.draw_text(&cfg_disp, &self.res.fmt_small, RectF::new(cfg_box.x + 10.0, cfg_box.y, cfg_box.w - 18.0, cfg_box.h), rgba(0.92, 0.95, 1.0, 0.94));

            let r_cfg = RectF::new(cfg_box.right() + 8.0, y, 110.0, 30.0);
            self.draw_button_bg(r_cfg, 15.0, st.hovered == Some(HitId::SettingsOpenConfigFile), false, false, false, true);
            self.draw_text(tr(lang, "ファイルを開く", "Open File"), &self.res.fmt_small_center, r_cfg, rgba(0.96, 0.98, 1.0, 0.95));
            if let Some(v) = r_cfg.intersect(body) {
                st.hits.push(HitBox { id: HitId::SettingsOpenConfigFile, rect: v });
            }
        }
        y += 38.0;

        // Export / Import buttons row
        let io_btn_w = ((row_w - 8.0) * 0.5).min(176.0);
        let r_exp = RectF::new(x, y, io_btn_w, 30.0);
        let r_imp = RectF::new(x + io_btn_w + 8.0, y, io_btn_w, 30.0);
        if r_exp.intersect(body).is_some() {
            self.draw_button_bg(r_exp, 15.0, st.hovered == Some(HitId::SettingsExportConfig), false, false, false, true);
            self.draw_text(tr(lang, "設定をエクスポート...", "Export Settings..."), &self.res.fmt_small_center, r_exp, rgba(0.96, 0.98, 1.0, 0.95));
            if let Some(v) = r_exp.intersect(body) {
                st.hits.push(HitBox { id: HitId::SettingsExportConfig, rect: v });
            }
            self.draw_button_bg(r_imp, 15.0, st.hovered == Some(HitId::SettingsImportConfig), false, false, false, true);
            self.draw_text(tr(lang, "設定をインポート...", "Import Settings..."), &self.res.fmt_small_center, r_imp, rgba(0.96, 0.98, 1.0, 0.95));
            if let Some(v) = r_imp.intersect(body) {
                st.hits.push(HitBox { id: HitId::SettingsImportConfig, rect: v });
            }
        }
        y += 40.0;

        let r_reset_all = RectF::new(x, y, 210.0, 32.0);
        if r_reset_all.intersect(body).is_some() {
            let confirm = st.confirm_reset_all;
            self.draw_button_bg(
                r_reset_all,
                16.0,
                st.hovered == Some(HitId::SettingsResetAll) || confirm,
                false,
                false,
                true,
                true,
            );
            self.draw_text(
                if confirm {
                    tr(lang, "もう一度クリックで初期化", "Click again to confirm")
                } else {
                    tr(lang, "すべての設定を初期化", "Reset All Settings")
                },
                &self.res.fmt_small_center,
                r_reset_all,
                rgba(1.0, if confirm { 1.0 } else { 0.88 }, if confirm { 1.0 } else { 0.88 }, 0.98),
            );
            if let Some(v) = r_reset_all.intersect(body) {
                st.hits.push(HitBox { id: HitId::SettingsResetAll, rect: v });
            }
        }

        unsafe {
            self.rt.PopAxisAlignedClip();
        }
        self.draw_settings_scrollbar(body, content_h, st);
    }

    // =========================================================================
    // SHARED SLIDERS & REFINED VECTOR ICONS
    // =========================================================================
    fn draw_volume_slider(&self, rect: RectF, vol: f64, vol_max: f64, muted: bool, hovered: bool) {
        let vt = self
            .anim
            .map(|a| a.vol_hover_t.value)
            .unwrap_or(if hovered { 1.0 } else { 0.0 });
        let disp_vol = self
            .anim
            .map(|a| a.vol_display.value as f64)
            .unwrap_or(vol);
        let th = lerp_f(3.6, 5.2, vt);
        let tr = RectF::new(rect.x, rect.y + (rect.h - th) * 0.5, rect.w, th);
        unsafe {
            let track_col = if self.is_liquid() {
                lerp_col(rgba(1.0, 1.0, 1.0, 0.26), rgba(0.06, 0.08, 0.14, 0.22), self.light_factor())
            } else {
                rgba(1.0, 1.0, 1.0, 0.18)
            };
            if self.is_liquid() && self.light_factor() < 0.5 {
                self.rt.FillRoundedRectangle(
                    &rr(RectF::new(tr.x, tr.y + 0.7, tr.w, tr.h), th * 0.5),
                    self.solid(rgba(0.0, 0.0, 0.0, 0.18 * (1.0 - self.light_factor()))),
                );
            }
            self.rt.FillRoundedRectangle(&rr(tr, th * 0.5), self.solid(track_col));

            let eff = if muted { 0.0 } else { (disp_vol / vol_max.max(100.0)).clamp(0.0, 1.0) as f32 };
            let kr_base = 3.5_f32.min(tr.w * 0.5);
            let span = (tr.w - kr_base * 2.0).max(0.0);
            let knob_x = tr.x + kr_base + span * eff;
            let fw = if eff >= 0.999 {
                tr.w
            } else if eff <= 0.001 {
                0.0
            } else {
                (knob_x - tr.x).clamp(0.0, tr.w)
            };
            if fw > 0.5 {
                let color = if disp_vol > 100.5 && !muted {
                    lerp_col(rgba(1.0, 0.80, 0.42, 0.96), rgba(0.84, 0.50, 0.05, 0.95), self.light_factor())
                } else if self.is_liquid() {
                    lerp_col(rgba(1.0, 1.0, 1.0, 0.95), rgba(0.06, 0.08, 0.14, 0.88), self.light_factor())
                } else {
                    self.accent_hi(0.94)
                };
                self.rt.FillRoundedRectangle(&rr(RectF::new(tr.x, tr.y, fw, th), th * 0.5), self.solid(color));
            }

            // Crisp 100% nominal notch drawn on the exact same travel span as the knob
            if vol_max > 105.0 {
                let nx = tr.x + kr_base + span * (100.0 / vol_max) as f32;
                let notch_bg = lerp_col(rgba(0.0, 0.0, 0.0, 0.42), rgba(1.0, 1.0, 1.0, 0.55), self.light_factor());
                let notch_fg = lerp_col(rgba(1.0, 1.0, 1.0, 0.88), rgba(0.06, 0.08, 0.14, 0.82), self.light_factor());
                self.rt.DrawLine(pt(nx, tr.y - 3.2), pt(nx, tr.bottom() + 3.2), self.solid(notch_bg), 2.8, None);
                self.rt.DrawLine(pt(nx, tr.y - 3.0), pt(nx, tr.bottom() + 3.0), self.solid(notch_fg), 1.4, None);
            }

            let kr = lerp_f(3.5, 5.4, vt);
            let knob_col = lerp_col(
                rgba(1.0, 1.0, 1.0, lerp_f(0.90, 0.99, vt)),
                rgba(0.06, 0.08, 0.14, 0.94),
                self.light_factor(),
            );
            if self.is_liquid() && self.light_factor() < 0.5 {
                self.rt.FillEllipse(
                    &D2D1_ELLIPSE { point: pt(knob_x, tr.y + th * 0.5 + 0.9), radiusX: kr + 0.4, radiusY: kr + 0.4 },
                    self.solid(rgba(0.0, 0.0, 0.0, 0.28 * (1.0 - self.light_factor()))),
                );
            }
            self.rt.FillEllipse(
                &D2D1_ELLIPSE { point: pt(knob_x, tr.y + th * 0.5), radiusX: kr, radiusY: kr },
                self.solid(knob_col),
            );
        }
    }

    fn draw_volume_slider_vertical(&self, rect: RectF, vol: f64, vol_max: f64, muted: bool, hovered: bool) {
        let vt = self
            .anim
            .map(|a| a.vol_hover_t.value)
            .unwrap_or(if hovered { 1.0 } else { 0.0 });
        let disp_vol = self
            .anim
            .map(|a| a.vol_display.value as f64)
            .unwrap_or(vol);
        let tw = lerp_f(3.6, 5.2, vt);
        let tr = RectF::new(rect.x + (rect.w - tw) * 0.5, rect.y, tw, rect.h);
        unsafe {
            let track_col = if self.is_liquid() {
                lerp_col(rgba(1.0, 1.0, 1.0, 0.26), rgba(0.06, 0.08, 0.14, 0.22), self.light_factor())
            } else {
                rgba(1.0, 1.0, 1.0, 0.18)
            };
            self.rt.FillRoundedRectangle(&rr(tr, tw * 0.5), self.solid(track_col));

            let eff = if muted { 0.0 } else { (disp_vol / vol_max.max(100.0)).clamp(0.0, 1.0) as f32 };
            let kr_base = 3.5_f32.min(tr.h * 0.5);
            let span = (tr.h - kr_base * 2.0).max(0.0);
            let knob_y = tr.bottom() - kr_base - span * eff;
            let fh = if eff >= 0.999 {
                tr.h
            } else if eff <= 0.001 {
                0.0
            } else {
                (tr.bottom() - knob_y).clamp(0.0, tr.h)
            };
            if fh > 0.5 {
                let color = if disp_vol > 100.5 && !muted {
                    lerp_col(rgba(1.0, 0.80, 0.42, 0.96), rgba(0.84, 0.50, 0.05, 0.95), self.light_factor())
                } else if self.is_liquid() {
                    lerp_col(rgba(1.0, 1.0, 1.0, 0.95), rgba(0.06, 0.08, 0.14, 0.88), self.light_factor())
                } else {
                    self.accent_hi(0.94)
                };
                self.rt.FillRoundedRectangle(&rr(RectF::new(tr.x, tr.bottom() - fh, tw, fh), tw * 0.5), self.solid(color));
            }
            if vol_max > 105.0 {
                let ny = tr.bottom() - kr_base - span * (100.0 / vol_max) as f32;
                let notch_fg = lerp_col(rgba(1.0, 1.0, 1.0, 0.88), rgba(0.06, 0.08, 0.14, 0.82), self.light_factor());
                self.rt.DrawLine(pt(tr.x - 3.0, ny), pt(tr.right() + 3.0, ny), self.solid(notch_fg), 1.4, None);
            }
            let kr = lerp_f(3.5, 5.2, vt);
            let knob_col = lerp_col(
                rgba(1.0, 1.0, 1.0, lerp_f(0.90, 0.99, vt)),
                rgba(0.06, 0.08, 0.14, 0.94),
                self.light_factor(),
            );
            self.rt.FillEllipse(
                &D2D1_ELLIPSE { point: pt(tr.x + tw * 0.5, knob_y), radiusX: kr, radiusY: kr },
                self.solid(knob_col),
            );
        }
    }

    fn draw_chrome_icon(&self, id: &HitId, cx: f32, cy: f32, maximized: bool, ic: D2D1_COLOR_F) {
        match id {
            HitId::BtnPip => self.draw_icon_pip(cx, cy, ic),
            HitId::BtnPin => self.draw_icon_pin(cx, cy, ic),
            HitId::BtnSettings => self.draw_icon_gear(cx, cy, ic),
            HitId::BtnMinimize => self.draw_icon_minimize(cx, cy, ic),
            HitId::BtnMaximize => self.draw_icon_maximize(cx, cy, maximized, ic),
            HitId::BtnClose => self.draw_icon_close(cx, cy, ic),
            _ => {}
        }
    }

    fn draw_icon_play(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let Ok(geo) = self.res.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(pt(cx - r * 0.72, cy - r), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(pt(cx + r * 0.92, cy));
            sink.AddLine(pt(cx - r * 0.72, cy + r));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            self.rt.FillGeometry(&geo, self.solid(c), None);
        });
    }

    fn draw_icon_pause(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            self.rt.FillRoundedRectangle(&rr(RectF::new(cx - 5.2, cy - 6.5, 3.4, 13.0), 1.5), b);
            self.rt.FillRoundedRectangle(&rr(RectF::new(cx + 1.8, cy - 6.5, 3.4, 13.0), 1.5), b);
        });
    }

    fn draw_icon_prev(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            self.rt.FillRoundedRectangle(&rr(RectF::new(cx - 6.2, cy - 5.2, 2.2, 10.4), 1.0), b);
            let Ok(geo) = self.res.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(pt(cx + 5.6, cy - 5.2), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(pt(cx - 3.0, cy));
            sink.AddLine(pt(cx + 5.6, cy + 5.2));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            self.rt.FillGeometry(&geo, b, None);
        });
    }

    fn draw_icon_next(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            self.rt.FillRoundedRectangle(&rr(RectF::new(cx + 4.0, cy - 5.2, 2.2, 10.4), 1.0), b);
            let Ok(geo) = self.res.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(pt(cx - 5.6, cy - 5.2), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(pt(cx + 3.0, cy));
            sink.AddLine(pt(cx - 5.6, cy + 5.2));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            self.rt.FillGeometry(&geo, b, None);
        });
    }

    fn draw_icon_seek_back(&self, cx: f32, cy: f32, secs: i32, color: D2D1_COLOR_F) {
        self.draw_icon_seek_ring(cx, cy, secs, false, color);
    }

    fn draw_icon_seek_forward(&self, cx: f32, cy: f32, secs: i32, color: D2D1_COLOR_F) {
        self.draw_icon_seek_ring(cx, cy, secs, true, color);
    }

    fn draw_icon_seek_ring(&self, cx: f32, cy: f32, secs: i32, forward: bool, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            let rad = 7.4_f32;
            let Ok(geo) = self.res.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            let segs = 18usize;
            // ~265° open arc starting near top (12 o'clock)
            let start_deg = if forward { -90.0_f32 } else { -90.0_f32 };
            let sweep_deg = if forward { 265.0_f32 } else { -265.0_f32 };
            for i in 0..=segs {
                let t = i as f32 / segs as f32;
                let a = (start_deg + sweep_deg * t).to_radians();
                let p = pt(cx + a.cos() * rad, cy + a.sin() * rad);
                if i == 0 {
                    sink.BeginFigure(p, D2D1_FIGURE_BEGIN_HOLLOW);
                } else {
                    sink.AddLine(p);
                }
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            self.rt.DrawGeometry(&geo, b, 1.45, &self.res.stroke_round);

            // Arrowhead at top end pointing forward (right) or back (left)
            let tip_x = cx + if forward { 2.4 } else { -2.4 };
            let top_y = cy - rad;
            let dir = if forward { -1.0 } else { 1.0 };
            self.rt.DrawLine(pt(tip_x, top_y), pt(tip_x + dir * 2.8, top_y - 2.4), b, 1.4, &self.res.stroke_round);
            self.rt.DrawLine(pt(tip_x, top_y), pt(tip_x + dir * 2.8, top_y + 2.4), b, 1.4, &self.res.stroke_round);
        });
        let label = format!("{}", secs.clamp(1, 99));
        self.draw_text_tabular(
            &label,
            &self.res.fmt_small_center,
            RectF::new(cx - 10.0, cy - 5.5, 20.0, 13.0),
            color,
        );
    }

    fn draw_icon_volume(&self, cx: f32, cy: f32, vol: f64, muted: bool, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            let Ok(geo) = self.res.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(pt(cx - 7.0, cy - 2.6), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(pt(cx - 3.4, cy - 2.6));
            sink.AddLine(pt(cx + 0.6, cy - 5.8));
            sink.AddLine(pt(cx + 0.6, cy + 5.8));
            sink.AddLine(pt(cx - 3.4, cy + 2.6));
            sink.AddLine(pt(cx - 7.0, cy + 2.6));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            self.rt.FillGeometry(&geo, b, None);

            if muted || vol <= 0.1 {
                self.rt.DrawLine(pt(cx + 3.0, cy - 3.0), pt(cx + 7.4, cy + 3.0), b, 1.5, &self.res.stroke_round);
                self.rt.DrawLine(pt(cx + 7.4, cy - 3.0), pt(cx + 3.0, cy + 3.0), b, 1.5, &self.res.stroke_round);
            } else {
                self.rt.DrawLine(pt(cx + 3.2, cy - 2.5), pt(cx + 4.4, cy), b, 1.5, &self.res.stroke_round);
                self.rt.DrawLine(pt(cx + 4.4, cy), pt(cx + 3.2, cy + 2.5), b, 1.5, &self.res.stroke_round);
                if vol > 40.0 {
                    self.rt.DrawLine(pt(cx + 5.8, cy - 4.6), pt(cx + 7.4, cy), b, 1.5, &self.res.stroke_round);
                    self.rt.DrawLine(pt(cx + 7.4, cy), pt(cx + 5.8, cy + 4.6), b, 1.5, &self.res.stroke_round);
                }
            }
        });
    }

    fn draw_icon_loop(&self, cx: f32, cy: f32, mode: LoopMode, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            self.rt.DrawRoundedRectangle(&rr(RectF::new(cx - 6.2, cy - 4.4, 12.4, 8.8), 3.4), b, 1.5, &self.res.stroke_round);
            self.rt.DrawLine(pt(cx + 2.4, cy - 6.6), pt(cx + 4.8, cy - 4.4), b, 1.5, &self.res.stroke_round);
            self.rt.DrawLine(pt(cx + 2.4, cy - 2.2), pt(cx + 4.8, cy - 4.4), b, 1.5, &self.res.stroke_round);
            if mode == LoopMode::One {
                // Crisp embedded "1" glyph differentiating Single-Track Loop vs Repeat All
                self.rt.DrawLine(pt(cx + 0.2, cy - 2.4), pt(cx + 0.2, cy + 2.6), b, 1.45, &self.res.stroke_round);
                self.rt.DrawLine(pt(cx - 1.2, cy - 1.2), pt(cx + 0.2, cy - 2.4), b, 1.35, &self.res.stroke_round);
            }
        });
    }

    fn draw_icon_chevron_down(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        unsafe {
            let b = self.solid(color);
            self.rt.DrawLine(pt(cx - 3.6, cy - 1.8), pt(cx, cy + 1.8), b, 1.45, &self.res.stroke_round);
            self.rt.DrawLine(pt(cx, cy + 1.8), pt(cx + 3.6, cy - 1.8), b, 1.45, &self.res.stroke_round);
        }
    }

    fn draw_icon_sort_dir(&self, cx: f32, cy: f32, asc: bool, color: D2D1_COLOR_F) {
        unsafe {
            let b = self.solid(color);
            self.rt.DrawLine(pt(cx, cy - 4.5), pt(cx, cy + 4.5), b, 1.45, &self.res.stroke_round);
            if asc {
                self.rt.DrawLine(pt(cx - 3.2, cy - 1.3), pt(cx, cy - 4.5), b, 1.45, &self.res.stroke_round);
                self.rt.DrawLine(pt(cx + 3.2, cy - 1.3), pt(cx, cy - 4.5), b, 1.45, &self.res.stroke_round);
            } else {
                self.rt.DrawLine(pt(cx - 3.2, cy + 1.3), pt(cx, cy + 4.5), b, 1.45, &self.res.stroke_round);
                self.rt.DrawLine(pt(cx + 3.2, cy + 1.3), pt(cx, cy + 4.5), b, 1.45, &self.res.stroke_round);
            }
        }
    }

    fn draw_icon_fullscreen(&self, cx: f32, cy: f32, is_fs: bool, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            let d = if is_fs { 2.4 } else { 5.6 };
            let arm = 3.4;
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let px = cx + sx * d;
                let py = cy + sy * d;
                let dir = if is_fs { 1.0 } else { -1.0 };
                self.rt.DrawLine(pt(px, py), pt(px + dir * sx * arm, py), b, 1.5, &self.res.stroke_round);
                self.rt.DrawLine(pt(px, py), pt(px, py + dir * sy * arm), b, 1.5, &self.res.stroke_round);
            }
        });
    }

    /// Refined 45-degree angled pushpin icon matching uniform 1.5px stroke weight.
    fn draw_icon_pin(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            let Ok(geo) = self.res.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(pt(cx + 0.8, cy - 5.8), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLine(pt(cx + 5.6, cy - 1.0));
            sink.AddLine(pt(cx + 3.4, cy + 0.2));
            sink.AddLine(pt(cx + 1.4, cy + 3.2));
            sink.AddLine(pt(cx - 3.2, cy - 1.4));
            sink.AddLine(pt(cx - 0.2, cy - 3.4));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            self.rt.DrawGeometry(&geo, b, 1.4, &self.res.stroke_round);
            self.rt.DrawLine(pt(cx - 1.0, cy + 1.0), pt(cx - 5.4, cy + 5.4), b, 1.5, &self.res.stroke_round);
        });
    }

    /// Crisp 8-tooth precision gear icon (avoids sun-ray look).
    fn draw_icon_gear(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            let Ok(geo) = self.res.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            let teeth = 8;
            let r_out = 6.2_f32;
            let r_in = 4.6_f32;
            let step = std::f32::consts::TAU / (teeth as f32 * 4.0);
            for i in 0..(teeth * 4) {
                let ang = i as f32 * step;
                let r = if (i % 4) < 2 { r_out } else { r_in };
                let p = pt(cx + ang.cos() * r, cy + ang.sin() * r);
                if i == 0 {
                    sink.BeginFigure(p, D2D1_FIGURE_BEGIN_HOLLOW);
                } else {
                    sink.AddLine(p);
                }
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            self.rt.DrawGeometry(&geo, b, 1.35, &self.res.stroke_round);
            self.rt.DrawEllipse(
                &D2D1_ELLIPSE { point: pt(cx, cy), radiusX: 2.2, radiusY: 2.2 },
                b,
                1.35,
                None,
            );
        });
    }

    fn draw_icon_minimize(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            self.rt.DrawLine(pt(cx - 4.8, cy + 0.5), pt(cx + 4.8, cy + 0.5), self.solid(c), 1.5, &self.res.stroke_round);
        });
    }

    fn draw_icon_maximize(&self, cx: f32, cy: f32, maximized: bool, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            if maximized {
                self.rt.DrawRoundedRectangle(&rr(RectF::new(cx - 4.4, cy - 2.4, 7.2, 7.2), 1.4), b, 1.4, None);
                self.rt.DrawLine(pt(cx - 1.8, cy - 4.6), pt(cx + 4.6, cy - 4.6), b, 1.35, &self.res.stroke_round);
                self.rt.DrawLine(pt(cx + 4.6, cy - 4.6), pt(cx + 4.6, cy + 1.8), b, 1.35, &self.res.stroke_round);
            } else {
                self.rt.DrawRoundedRectangle(&rr(RectF::new(cx - 4.6, cy - 4.6, 9.2, 9.2), 1.8), b, 1.45, None);
            }
        });
    }

    fn draw_icon_close(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            self.rt.DrawLine(pt(cx - 4.4, cy - 4.4), pt(cx + 4.4, cy + 4.4), b, 1.5, &self.res.stroke_round);
            self.rt.DrawLine(pt(cx + 4.4, cy - 4.4), pt(cx - 4.4, cy + 4.4), b, 1.5, &self.res.stroke_round);
        });
    }

    fn draw_icon_clear_x(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        unsafe {
            let b = self.solid(color);
            self.rt.DrawLine(pt(cx - 3.6, cy - 3.6), pt(cx + 3.6, cy + 3.6), b, 1.45, &self.res.stroke_round);
            self.rt.DrawLine(pt(cx + 3.6, cy - 3.6), pt(cx - 3.6, cy + 3.6), b, 1.45, &self.res.stroke_round);
        }
    }

    fn draw_icon_reset(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        unsafe {
            let b = self.solid(color);
            let r = 4.6_f32;
            let Ok(geo) = self.res.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            // 270-degree CCW open arc starting at upper-left
            let steps = 14usize;
            let start = -2.2_f32;
            let end = 2.9_f32;
            for i in 0..=steps {
                let a = start + (end - start) * (i as f32 / steps as f32);
                let px = cx + r * a.cos();
                let py = cy + r * a.sin();
                if i == 0 {
                    sink.BeginFigure(pt(px, py), D2D1_FIGURE_BEGIN_HOLLOW);
                } else {
                    sink.AddLine(pt(px, py));
                }
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            self.rt.DrawGeometry(&geo, b, 1.35, &self.res.stroke_round);
            // Arrow head near start angle
            let ax = cx + r * start.cos();
            let ay = cy + r * start.sin();
            self.rt.DrawLine(pt(ax, ay), pt(ax - 0.6, ay - 3.3), b, 1.35, &self.res.stroke_round);
            self.rt.DrawLine(pt(ax, ay), pt(ax + 3.3, ay - 0.5), b, 1.35, &self.res.stroke_round);
        }
    }

    fn draw_icon_plus(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            self.rt.DrawLine(pt(cx - 4.8, cy), pt(cx + 4.8, cy), b, 1.6, &self.res.stroke_round);
            self.rt.DrawLine(pt(cx, cy - 4.8), pt(cx, cy + 4.8), b, 1.6, &self.res.stroke_round);
        });
    }

    fn draw_icon_minus(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            self.rt.DrawLine(pt(cx - 4.8, cy), pt(cx + 4.8, cy), self.solid(c), 1.6, &self.res.stroke_round);
        });
    }

    fn draw_icon_check(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            self.rt.DrawLine(pt(cx - 4.0, cy + 0.2), pt(cx - 1.2, cy + 3.2), b, 1.7, &self.res.stroke_round);
            self.rt.DrawLine(pt(cx - 1.2, cy + 3.2), pt(cx + 4.4, cy - 3.2), b, 1.7, &self.res.stroke_round);
        });
    }

    fn draw_icon_chevron_right(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            self.rt.DrawLine(pt(cx - 2.2, cy - 4.2), pt(cx + 2.4, cy), b, 1.6, &self.res.stroke_round);
            self.rt.DrawLine(pt(cx + 2.4, cy), pt(cx - 2.2, cy + 4.2), b, 1.6, &self.res.stroke_round);
        });
    }

    fn draw_icon_note(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            let Ok(geo) = self.res.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(pt(cx - 5.0, cy + 8.0), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLine(pt(cx - 5.0, cy - 8.0));
            sink.AddLine(pt(cx + 9.0, cy - 11.0));
            sink.AddLine(pt(cx + 9.0, cy + 5.0));
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            self.rt.DrawGeometry(&geo, b, 2.2, &self.res.stroke_round);
            self.rt.FillEllipse(&D2D1_ELLIPSE { point: pt(cx - 8.0, cy + 8.5), radiusX: 4.2, radiusY: 3.2 }, b);
            self.rt.FillEllipse(&D2D1_ELLIPSE { point: pt(cx + 6.0, cy + 5.5), radiusX: 4.2, radiusY: 3.2 }, b);
        });
    }

    fn draw_icon_shuffle(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            let s = &self.res.stroke_round;
            self.rt.DrawLine(pt(cx - 6.5, cy - 3.8), pt(cx - 2.0, cy - 3.8), b, 1.5, s);
            self.rt.DrawLine(pt(cx - 2.0, cy - 3.8), pt(cx + 2.5, cy + 3.8), b, 1.5, s);
            self.rt.DrawLine(pt(cx + 2.5, cy + 3.8), pt(cx + 6.2, cy + 3.8), b, 1.5, s);
            self.rt.DrawLine(pt(cx - 6.5, cy + 3.8), pt(cx - 2.0, cy + 3.8), b, 1.5, s);
            self.rt.DrawLine(pt(cx - 2.0, cy + 3.8), pt(cx + 2.5, cy - 3.8), b, 1.5, s);
            self.rt.DrawLine(pt(cx + 2.5, cy - 3.8), pt(cx + 6.2, cy - 3.8), b, 1.5, s);
            self.rt.DrawLine(pt(cx + 4.3, cy - 5.8), pt(cx + 6.4, cy - 3.8), b, 1.4, s);
            self.rt.DrawLine(pt(cx + 4.3, cy - 1.8), pt(cx + 6.4, cy - 3.8), b, 1.4, s);
            self.rt.DrawLine(pt(cx + 4.3, cy + 1.8), pt(cx + 6.4, cy + 3.8), b, 1.4, s);
            self.rt.DrawLine(pt(cx + 4.3, cy + 5.8), pt(cx + 6.4, cy + 3.8), b, 1.4, s);
        });
    }

    fn draw_icon_reload(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_icon_reset(cx, cy, color);
    }

    fn draw_icon_info(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            self.rt.DrawEllipse(
                &D2D1_ELLIPSE { point: pt(cx, cy), radiusX: 6.4, radiusY: 6.4 },
                b,
                1.4,
                &self.res.stroke_round,
            );
            self.rt.FillEllipse(
                &D2D1_ELLIPSE { point: pt(cx, cy - 3.0), radiusX: 1.05, radiusY: 1.05 },
                b,
            );
            self.rt.DrawLine(pt(cx, cy - 0.6), pt(cx, cy + 3.4), b, 1.5, &self.res.stroke_round);
        });
    }

    fn draw_icon_copy(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            let front = RectF::new(cx - 2.2, cy - 2.0, 6.2, 6.6);
            self.rt.DrawRoundedRectangle(&rr(front, 1.2), b, 1.25, &self.res.stroke_round);
            let s = &self.res.stroke_round;
            self.rt.DrawLine(pt(cx - 4.2, cy + 2.2), pt(cx - 4.2, cy - 4.2), b, 1.25, s);
            self.rt.DrawLine(pt(cx - 4.2, cy - 4.2), pt(cx + 1.4, cy - 4.2), b, 1.25, s);
        });
    }

    fn draw_icon_rotate_cw(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            let s = &self.res.stroke_round;
            let r = 5.4_f32;
            let mut prev = pt(cx + r * (-2.2_f32).cos(), cy + r * (-2.2_f32).sin());
            for step in 1..=10 {
                let ang = -2.2 + (step as f32 / 10.0) * 4.55;
                let cur = pt(cx + r * ang.cos(), cy + r * ang.sin());
                self.rt.DrawLine(prev, cur, b, 1.45, s);
                prev = cur;
            }
            // Clockwise arrowhead near top-right
            let tip = pt(cx + r * (-0.35_f32).cos() + 0.4, cy + r * (-0.35_f32).sin() - 0.6);
            self.rt.DrawLine(tip, pt(tip.x - 3.6, tip.y - 0.8), b, 1.45, s);
            self.rt.DrawLine(tip, pt(tip.x - 0.6, tip.y - 3.6), b, 1.45, s);
        });
    }

    fn draw_icon_flip_h(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            let s = &self.res.stroke_round;
            // Center mirror axis
            self.rt.DrawLine(pt(cx, cy - 5.6), pt(cx, cy + 5.6), b, 1.25, s);
            // Left triangle
            self.rt.DrawLine(pt(cx - 2.0, cy - 4.0), pt(cx - 6.0, cy + 4.0), b, 1.35, s);
            self.rt.DrawLine(pt(cx - 6.0, cy + 4.0), pt(cx - 2.0, cy + 4.0), b, 1.35, s);
            self.rt.DrawLine(pt(cx - 2.0, cy + 4.0), pt(cx - 2.0, cy - 4.0), b, 1.35, s);
            // Right triangle
            self.rt.DrawLine(pt(cx + 2.0, cy - 4.0), pt(cx + 6.0, cy + 4.0), b, 1.35, s);
            self.rt.DrawLine(pt(cx + 6.0, cy + 4.0), pt(cx + 2.0, cy + 4.0), b, 1.35, s);
            self.rt.DrawLine(pt(cx + 2.0, cy + 4.0), pt(cx + 2.0, cy - 4.0), b, 1.35, s);
        });
    }

    fn draw_icon_slideshow(&self, cx: f32, cy: f32, active: bool, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            let frame = RectF::new(cx - 6.2, cy - 4.8, 12.4, 9.6);
            self.rt.DrawRoundedRectangle(&rr(frame, 1.8), b, 1.35, &self.res.stroke_round);
            if active {
                // Pause bars inside frame
                self.rt.DrawLine(pt(cx - 1.6, cy - 2.2), pt(cx - 1.6, cy + 2.2), b, 1.6, &self.res.stroke_round);
                self.rt.DrawLine(pt(cx + 1.6, cy - 2.2), pt(cx + 1.6, cy + 2.2), b, 1.6, &self.res.stroke_round);
            } else {
                // Small play triangle inside frame
                self.draw_icon_play(cx + 0.5, cy, 3.0, c);
            }
        });
    }

    fn draw_icon_pip(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            let outer = RectF::new(cx - 6.2, cy - 4.6, 12.4, 9.2);
            self.rt.DrawRoundedRectangle(&rr(outer, 1.8), b, 1.3, &self.res.stroke_round);
            let mini = RectF::new(cx - 0.2, cy + 0.1, 4.8, 3.2);
            self.rt.FillRoundedRectangle(&rr(mini, 0.9), b);
        });
    }

    fn draw_icon_search(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.shadowed(color, |oy, c| unsafe {
            let cy = cy + oy;
            let b = self.solid(c);
            self.rt.DrawEllipse(
                &D2D1_ELLIPSE { point: pt(cx - 1.2, cy - 1.2), radiusX: 4.0, radiusY: 4.0 },
                b,
                1.35,
                None,
            );
            self.rt.DrawLine(
                pt(cx + 1.8, cy + 1.8),
                pt(cx + 5.0, cy + 5.0),
                b,
                1.45,
                &self.res.stroke_round,
            );
        });
    }
}

fn make_format(
    dwrite: &IDWriteFactory,
    size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
    wrap: bool,
) -> Result<IDWriteTextFormat, String> {
    let family = to_wide_null("Yu Gothic UI");
    let locale = to_wide_null("ja-jp");
    unsafe {
        let fmt = dwrite
            .CreateTextFormat(
                PCWSTR(family.as_ptr()),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                PCWSTR(locale.as_ptr()),
            )
            .map_err(|e| format!("CreateTextFormat: {:?}", e))?;
        let _ = fmt.SetTextAlignment(align);
        let _ = fmt.SetParagraphAlignment(if wrap {
            DWRITE_PARAGRAPH_ALIGNMENT_NEAR
        } else {
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER
        });
        let _ = fmt.SetWordWrapping(if wrap {
            DWRITE_WORD_WRAPPING_WRAP
        } else {
            DWRITE_WORD_WRAPPING_NO_WRAP
        });
        if !wrap {
            if let Ok(sign) = dwrite.CreateEllipsisTrimmingSign(&fmt) {
                let trim = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                let _ = fmt.SetTrimming(&trim, &sign);
            }
        }
        Ok(fmt)
    }
}

#[cfg(test)]
mod ui_snapshot_tests {
    use super::*;
    use crate::metadata::read_audio_metadata;
    use crate::mpv_ffi::MpvApi;
    use crate::thumbnail::ThumbnailService;
    use std::path::PathBuf;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if (crc & 1) != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }

    fn adler32(data: &[u8]) -> u32 {
        let mut s1 = 1u32;
        let mut s2 = 0u32;
        for &b in data {
            s1 = (s1 + b as u32) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        (s2 << 16) | s1
    }

    fn write_png(path: &std::path::Path, w: u32, h: u32, rgba: &[u8]) {
        let mut raw = Vec::with_capacity((w as usize * 4 + 1) * h as usize);
        for y in 0..h as usize {
            raw.push(0);
            raw.extend_from_slice(&rgba[y * w as usize * 4..(y + 1) * w as usize * 4]);
        }
        let mut z = Vec::new();
        z.push(0x78);
        z.push(0x01);
        let mut pos = 0;
        while pos < raw.len() {
            let chunk_len = (raw.len() - pos).min(65535);
            let is_last = pos + chunk_len >= raw.len();
            z.push(if is_last { 0x01 } else { 0x00 });
            let l = chunk_len as u16;
            z.extend_from_slice(&l.to_le_bytes());
            z.extend_from_slice(&(!l).to_le_bytes());
            z.extend_from_slice(&raw[pos..pos + chunk_len]);
            pos += chunk_len;
        }
        z.extend_from_slice(&adler32(&raw).to_be_bytes());

        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let push_chunk = |out: &mut Vec<u8>, tag: &[u8; 4], body: &[u8]| {
            out.extend_from_slice(&(body.len() as u32).to_be_bytes());
            out.extend_from_slice(tag);
            out.extend_from_slice(body);
            let mut crc_in = Vec::with_capacity(4 + body.len());
            crc_in.extend_from_slice(tag);
            crc_in.extend_from_slice(body);
            out.extend_from_slice(&crc32(&crc_in).to_be_bytes());
        };
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        push_chunk(&mut png, b"IHDR", &ihdr);
        push_chunk(&mut png, b"IDAT", &z);
        push_chunk(&mut png, b"IEND", &[]);
        std::fs::write(path, png).expect("write png");
    }

    #[derive(Clone, Copy)]
    enum SceneKind {
        VideoCity,
        BrightSnow,
    }

    fn make_backdrop(w: usize, h: usize, scene: SceneKind) -> Vec<u8> {
        let mut bg = vec![0u8; w * h * 4];
        for y in 0..h {
            let fy = y as f32 / h.max(1) as f32;
            for x in 0..w {
                let fx = x as f32 / w.max(1) as f32;
                let (r, g, b) = match scene {
                    SceneKind::VideoCity => {
                        // Vivid cinematic sunset over neon twilight skyline & reflective bay
                        // High-contrast vertical towers, horizon & colorful reflections pass directly
                        // beneath top/bottom capsules so Liquid Glass edge refraction & dispersion shine!
                        let sun = (-((fx - 0.76).powi(2) * 18.0 + (fy - 0.24).powi(2) * 18.0)).exp();
                        let mut r = 24.0 + (1.0 - fy) * 58.0 + sun * 215.0 + (fx * 6.0).sin().max(0.0) * 18.0;
                        let mut g = 22.0 + (1.0 - fy) * 46.0 + sun * 165.0 + ((fx * 4.5 + fy * 3.0).cos() * 0.5 + 0.5) * 26.0;
                        let mut b = 56.0 + (1.0 - fy) * 95.0 + sun * 95.0;
                        // Dramatic colorful cloud ribbons near top pills
                        let cloud = ((fx * 11.0 + (fy * 9.0).sin() * 1.4).sin() * 0.5 + 0.5)
                            * (-((fy - 0.08) * 9.0).powi(2)).exp();
                        r += cloud * 135.0;
                        g += cloud * 82.0;
                        b += cloud * 70.0;
                        // Crisp glowing city towers + lit windows near bottom capsule (fy > 0.58)
                        let col_id = (fx * 28.0).floor() as i32;
                        let tower_h = 0.58 + (((col_id * 37 + 13).rem_euclid(11)) as f32) * 0.024;
                        if fy > tower_h {
                            let local_x = (fx * 28.0).fract();
                            let local_y = (fy * 46.0).fract();
                            let is_win = local_x > 0.22 && local_x < 0.78 && local_y > 0.25 && local_y < 0.72;
                            if is_win {
                                let warm = (col_id % 3) != 0;
                                if warm {
                                    r = 250.0; g = 188.0; b = 96.0;
                                } else {
                                    r = 95.0; g = 218.0; b = 255.0;
                                }
                            } else {
                                r = 16.0 + (fx * 24.0);
                                g = 20.0 + ((col_id % 5) as f32 * 5.0);
                                b = 42.0 + (1.0 - fx) * 28.0;
                            }
                        }
                        // Shimmering colorful bay water reflections right behind bottom dock (fy > 0.84)
                        if fy > 0.84 {
                            let ripple = (fx * 34.0 + (fy * 90.0).sin() * 1.5).sin() * 0.5 + 0.5;
                            let coral = (-((fx - 0.36) * 5.5).powi(2)).exp();
                            let cyan = (-((fx - 0.68) * 5.0).powi(2)).exp();
                            r = (28.0 + coral * 210.0 * ripple + sun * 120.0).min(255.0);
                            g = (36.0 + coral * 92.0 * ripple + cyan * 185.0 * ripple).min(255.0);
                            b = (64.0 + cyan * 220.0 * ripple + (1.0 - ripple) * 40.0).min(255.0);
                        }
                        (r.clamp(0.0, 255.0), g.clamp(0.0, 255.0), b.clamp(0.0, 255.0))
                    }
                    SceneKind::BrightSnow => {
                        // High-luminance sunlit alpine snow peaks (triggers adaptive dark-ink Liquid Glass!)
                        let ridge = 0.54 + (fx * 5.0).sin() * 0.08 + (fx * 13.0).cos() * 0.03;
                        let mut r = 212.0 + (1.0 - fy) * 32.0;
                        let mut g = 226.0 + (1.0 - fy) * 24.0;
                        let mut b = 244.0 + (1.0 - fy) * 10.0;
                        if fy > ridge {
                            let shade = ((fx * 18.0 + fy * 12.0).sin() * 0.5 + 0.5) * 18.0;
                            r = 228.0 - shade;
                            g = 236.0 - shade * 0.7;
                            b = 248.0 - shade * 0.3;
                        }
                        // Dark pine silhouette accents for refractive edge visibility
                        if fy > 0.78 && ((fx * 38.0).fract() > 0.65) && fy < 0.90 {
                            r *= 0.65; g *= 0.72; b *= 0.78;
                        }
                        (r.clamp(0.0, 255.0), g.clamp(0.0, 255.0), b.clamp(0.0, 255.0))
                    }
                };
                let i = (y * w + x) * 4;
                bg[i] = r as u8;
                bg[i + 1] = g as u8;
                bg[i + 2] = b as u8;
                bg[i + 3] = 255;
            }
        }
        bg
    }

    struct OffscreenCanvas {
        res: UiResources,
        w: usize,
        h: usize,
        scale: f32,
        theme: UiTheme,
        glass_style: GlassStyle,
        out: Vec<u8>,
    }

    impl OffscreenCanvas {
        fn new(mut res: UiResources, w: usize, h: usize, scale: f32, scene: SceneKind, theme: UiTheme, glass_style: GlassStyle) -> Self {
            let bg = make_backdrop(w, h, scene);
            // Convert RGBA -> BGRA and upload directly into the REAL production GPU HLSL shader engine!
            let mut bgra = vec![0u8; bg.len()];
            for i in (0..bg.len()).step_by(4) {
                bgra[i] = bg[i + 2];
                bgra[i + 1] = bg[i + 1];
                bgra[i + 2] = bg[i];
                bgra[i + 3] = 255;
            }
            if let (Some(sh), Some(d3d), Some(ctx)) =
                (res.glass_shader.as_mut(), res.d3d.as_ref(), res.d3d_ctx.as_ref())
            {
                let rc = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
                sh.upload_bgra_backdrop(d3d, ctx, &bgra, w as u32, h as u32, rc);
            }
            let out = bg;
            Self { res, w, h, scale, theme, glass_style, out }
        }

        fn new_opaque_layer0(mut res: UiResources, w: usize, h: usize, scale: f32, bgra: Vec<u8>, theme: UiTheme, glass_style: GlassStyle) -> Self {
            assert!(res.upload_canvas_layer0(&bgra, w as u32, h as u32), "upload_canvas_layer0");
            let mut out = vec![255u8; w * h * 4];
            for i in (0..out.len()).step_by(4) {
                out[i] = bgra[i + 2];
                out[i + 1] = bgra[i + 1];
                out[i + 2] = bgra[i];
                out[i + 3] = 255;
            }
            Self { res, w, h, scale, theme, glass_style, out }
        }

        /// Executes the exact production opaque Layer 0 + in-window HLSL floating cards + D2D pass,
        /// AND copies the finished VRAM texture into `popup_tex` so overlay popups can refract it.
        fn render_opaque_with_cards<F>(&mut self, cards: &[InWindowGlassCard], draw_fn: F)
        where
            F: FnOnce(&DrawCtx, f32, f32, &mut Option<CachedBitmap>),
        {
            use windows::Win32::Graphics::Direct3D11::{D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ};
            let pw = self.w as u32;
            let ph = self.h as u32;
            let lw = self.w as f32 / self.scale;
            let lh = self.h as f32 / self.scale;
            let d3d = self.res.d3d.as_ref().expect("d3d");
            let d3d_ctx = self.res.d3d_ctx.as_ref().expect("d3d_ctx");
            let d2d_dev = self.res.d2d_device.as_ref().expect("d2d_dev");
            let shader = self.res.glass_shader.as_ref().expect("glass_shader");

            let gpu = TestGpuTarget::create(d3d, d2d_dev, pw, ph).expect("gpu target");
            assert!(shader.blit_canvas_layer0_to_rtv(d3d_ctx, &gpu.rtv, pw, ph));
            let mut shader_drawn = false;
            if self.theme != UiTheme::Solid && !cards.is_empty() {
                shader_drawn = true;
                for card in cards {
                    assert!(shader.render_in_window_glass_to_rtv(
                        d3d_ctx, &gpu.rtv, pw, ph, self.scale, card.rect_dip, &card.params,
                    ));
                }
            }

            unsafe {
                let rt_base: ID2D1RenderTarget = gpu.d2d_ctx.cast().expect("rt");
                rt_base.BeginDraw();
                rt_base.SetTransform(&Matrix3x2 {
                    M11: self.scale, M12: 0.0, M21: 0.0, M22: self.scale, M31: 0.0, M32: 0.0,
                });
                let ctx = DrawCtx {
                    res: &self.res,
                    rt: &rt_base,
                    brush: &gpu.brush,
                    theme: self.theme,
                    light_t: 0.0,
                    shader_glass_rendered: shader_drawn,
                    layer0_blitted: true,
                    anim: None,
                };
                let mut cache = None;
                draw_fn(&ctx, lw, lh, &mut cache);
                rt_base.EndDraw(None, None).expect("enddraw");

                d3d_ctx.CopyResource(&gpu.staging, &gpu.tex);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                d3d_ctx.Map(&gpu.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).expect("map");
                let pitch = mapped.RowPitch as usize;
                let base = mapped.pData as *const u8;
                for y in 0..self.h {
                    for x in 0..self.w {
                        let off = y * pitch + x * 4;
                        let oi = (y * self.w + x) * 4;
                        self.out[oi] = *base.add(off + 2);
                        self.out[oi + 1] = *base.add(off + 1);
                        self.out[oi + 2] = *base.add(off);
                        self.out[oi + 3] = 255;
                    }
                }
                d3d_ctx.Unmap(&gpu.staging, 0);
            }

            // Copy finished opaque canvas into popup_tex in VRAM (exact production Pass D!)
            let rc = RECT { left: 0, top: 0, right: pw as i32, bottom: ph as i32 };
            if let (Some(sh), Some(d3d), Some(ctx)) =
                (self.res.glass_shader.as_mut(), self.res.d3d.as_ref(), self.res.d3d_ctx.as_ref())
            {
                assert!(sh.capture_texture_as_popup_backdrop(d3d, ctx, &gpu.tex, pw, ph, rc));
            }
        }

        fn composite_d2d_overlay<F>(&mut self, draw_fn: F)
        where
            F: FnOnce(&DrawCtx, f32, f32),
        {
            use windows::Win32::Graphics::Direct3D11::{D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ};
            let pw = self.w as u32;
            let ph = self.h as u32;
            let lw = self.w as f32 / self.scale;
            let lh = self.h as f32 / self.scale;
            let d3d = self.res.d3d.as_ref().expect("d3d");
            let d3d_ctx = self.res.d3d_ctx.as_ref().expect("d3d_ctx");
            let d2d_dev = self.res.d2d_device.as_ref().expect("d2d_dev");
            let gpu = TestGpuTarget::create(d3d, d2d_dev, pw, ph).expect("gpu target");
            unsafe {
                let rt_base: ID2D1RenderTarget = gpu.d2d_ctx.cast().expect("rt");
                rt_base.BeginDraw();
                rt_base.SetTransform(&Matrix3x2::identity());
                rt_base.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));
                rt_base.SetTransform(&Matrix3x2 {
                    M11: self.scale, M12: 0.0, M21: 0.0, M22: self.scale, M31: 0.0, M32: 0.0,
                });
                let ctx = DrawCtx {
                    res: &self.res,
                    rt: &rt_base,
                    brush: &gpu.brush,
                    theme: self.theme,
                    light_t: 0.0,
                    shader_glass_rendered: false,
                    layer0_blitted: false,
                    anim: None,
                };
                draw_fn(&ctx, lw, lh);
                rt_base.EndDraw(None, None).expect("enddraw");

                d3d_ctx.CopyResource(&gpu.staging, &gpu.tex);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                d3d_ctx.Map(&gpu.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).expect("map");
                let pitch = mapped.RowPitch as usize;
                let base = mapped.pData as *const u8;
                for y in 0..self.h {
                    for x in 0..self.w {
                        let off = y * pitch + x * 4;
                        let sa = *base.add(off + 3) as f32 / 255.0;
                        if sa <= 0.001 {
                            continue;
                        }
                        let sr = *base.add(off + 2) as f32;
                        let sg = *base.add(off + 1) as f32;
                        let sb = *base.add(off) as f32;
                        let oi = (y * self.w + x) * 4;
                        let inv = 1.0 - sa;
                        self.out[oi] = (sr + self.out[oi] as f32 * inv).clamp(0.0, 255.0) as u8;
                        self.out[oi + 1] = (sg + self.out[oi + 1] as f32 * inv).clamp(0.0, 255.0) as u8;
                        self.out[oi + 2] = (sb + self.out[oi + 2] as f32 * inv).clamp(0.0, 255.0) as u8;
                        self.out[oi + 3] = 255;
                    }
                }
                d3d_ctx.Unmap(&gpu.staging, 0);
            }
        }

        fn sample_rect_luma(&self, lx: f32, ly: f32, lw: f32, lh: f32) -> f32 {
            let px = (lx * self.scale).round() as i32;
            let py = (ly * self.scale).round() as i32;
            let pw = (lw * self.scale).round().max(1.0) as i32;
            let ph = (lh * self.scale).round().max(1.0) as i32;
            let x0 = px.max(0) as usize;
            let x1 = (px + pw).min(self.w as i32).max(0) as usize;
            let y0 = py.max(0) as usize;
            let y1 = (py + ph).min(self.h as i32).max(0) as usize;
            let mut sum = 0.0_f32;
            let mut cnt = 0.0_f32;
            for y in (y0..y1).step_by(4) {
                for x in (x0..x1).step_by(4) {
                    let oi = (y * self.w + x) * 4;
                    let r = self.out[oi] as f32 / 255.0;
                    let g = self.out[oi + 1] as f32 / 255.0;
                    let b = self.out[oi + 2] as f32 / 255.0;
                    sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
                    cnt += 1.0;
                }
            }
            if cnt > 0.0 { sum / cnt } else { 0.0 }
        }

        /// Computes unified top-row ink polarity matching runtime `src/app.rs` (`(l_title + l_chrome) * 0.5 > 0.75`).
        fn top_row_light_t(&self, title_rect: (f32, f32, f32, f32), chrome_rect: (f32, f32, f32, f32)) -> f32 {
            if self.theme != UiTheme::LiquidGlass {
                return 0.0;
            }
            let lt = self.sample_rect_luma(title_rect.0, title_rect.1, title_rect.2, title_rect.3);
            let lc = self.sample_rect_luma(chrome_rect.0, chrome_rect.1, chrome_rect.2, chrome_rect.3);
            if (lt + lc) * 0.5 > 0.75 { 1.0 } else { 0.0 }
        }

        /// Renders a glass window using the 100% REAL production GPU HLSL Liquid Glass refraction shader
        /// + Direct2D typography/controls on top, then composites onto the audit canvas!
        fn blit_glass_window<F>(&mut self, lx: f32, ly: f32, lw: f32, lh: f32, radius_dip: f32, draw_fn: F)
        where
            F: FnOnce(&DrawCtx, f32, f32, &mut Option<CachedBitmap>),
        {
            self.blit_glass_window_ex(lx, ly, lw, lh, radius_dip, 0, true, None, None, draw_fn);
        }

        fn blit_glass_window_opts<F>(
            &mut self,
            lx: f32,
            ly: f32,
            lw: f32,
            lh: f32,
            radius_dip: f32,
            surface_kind: u8,
            adaptive_ink: bool,
            cursor_dip: Option<(f32, f32)>,
            draw_fn: F,
        )
        where
            F: FnOnce(&DrawCtx, f32, f32, &mut Option<CachedBitmap>),
        {
            self.blit_glass_window_ex(lx, ly, lw, lh, radius_dip, surface_kind, adaptive_ink, None, cursor_dip, draw_fn);
        }

        fn blit_glass_window_ex<F>(
            &mut self,
            lx: f32,
            ly: f32,
            lw: f32,
            lh: f32,
            radius_dip: f32,
            surface_kind: u8,
            adaptive_ink: bool,
            light_override: Option<f32>,
            cursor_dip: Option<(f32, f32)>,
            draw_fn: F,
        )
        where
            F: FnOnce(&DrawCtx, f32, f32, &mut Option<CachedBitmap>),
        {
            let px = (lx * self.scale).round() as i32;
            let py = (ly * self.scale).round() as i32;
            let pw = (lw * self.scale).round().max(1.0) as u32;
            let ph = (lh * self.scale).round().max(1.0) as u32;
            let screen_rect = RECT {
                left: px,
                top: py,
                right: px + pw as i32,
                bottom: py + ph as i32,
            };

            let light_t = if let Some(ov) = light_override {
                if self.theme == UiTheme::LiquidGlass { ov } else { 0.0 }
            } else if adaptive_ink && self.theme == UiTheme::LiquidGlass {
                if self.sample_rect_luma(lx, ly, lw, lh) > 0.75 { 1.0 } else { 0.0 }
            } else {
                0.0
            };

            let d3d = self.res.d3d.as_ref().expect("d3d");
            let d3d_ctx = self.res.d3d_ctx.as_ref().expect("d3d_ctx");
            let d2d_dev = self.res.d2d_device.as_ref().expect("d2d_dev");
            let shader = self.res.glass_shader.as_ref().expect("glass_shader");

            use windows::Win32::Graphics::Direct3D11::{D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ};
            let gpu = TestGpuTarget::create(d3d, d2d_dev, pw, ph).expect("gpu target");
            let glass = GlassPassParams {
                corner_radius_dip: radius_dip,
                style: self.glass_style,
                theme: self.theme,
                light_backdrop: light_t,
                surface_kind,
                materialize: 1.0,
                opacity: 1.0,
                content_scale: 1.0,
                cursor_dip: cursor_dip.unwrap_or((lw * 0.35, lh * 0.45)),
                cursor_active: if cursor_dip.is_some() { 1.0 } else { 0.0 },
                press_swell: 0.0,
                screen_rect,
            };
            assert!(shader.render_glass_to_rtv(d3d_ctx, &gpu.rtv, pw, ph, lw, lh, 0.0, 0.0, self.scale, &glass));

            unsafe {
                let rt_base: ID2D1RenderTarget = gpu.d2d_ctx.cast().expect("rt");
                rt_base.BeginDraw();
                rt_base.SetTransform(&Matrix3x2 {
                    M11: self.scale, M12: 0.0, M21: 0.0, M22: self.scale, M31: 0.0, M32: 0.0,
                });
                let ctx = DrawCtx {
                    res: &self.res,
                    rt: &rt_base,
                    brush: &gpu.brush,
                    theme: self.theme,
                    light_t,
                    shader_glass_rendered: true,
                    layer0_blitted: false,
                    anim: None,
                };
                let mut cache = None;
                draw_fn(&ctx, lw, lh, &mut cache);
                rt_base.EndDraw(None, None).expect("enddraw");

                d3d_ctx.CopyResource(&gpu.staging, &gpu.tex);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                d3d_ctx.Map(&gpu.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).expect("map");
                let pitch = mapped.RowPitch as usize;
                let base = mapped.pData as *const u8;

                // Soft elevation ambient drop shadow outside rounded glass capsule
                let rad = radius_dip * self.scale;
                let sh_pad = (16.0 * self.scale) as i32;
                let sh_off_y = (6.0 * self.scale) as i32;
                let sh_strength = if self.theme == UiTheme::LiquidGlass { 0.28 } else { 0.36 };
                for sy in (py - sh_pad).max(0)..(py + ph as i32 + sh_pad + sh_off_y).min(self.h as i32) {
                    for sx in (px - sh_pad).max(0)..(px + pw as i32 + sh_pad).min(self.w as i32) {
                        let rx = (sx - px) as f32 + 0.5 - pw as f32 * 0.5;
                        let ry = (sy - py - sh_off_y) as f32 + 0.5 - ph as f32 * 0.5;
                        let qx = rx.abs() - (pw as f32 * 0.5 - rad);
                        let qy = ry.abs() - (ph as f32 * 0.5 - rad);
                        let d = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rad;
                        let dc = d.max(0.0);
                        if dc < sh_pad as f32 {
                            let s = (1.0 - dc / sh_pad as f32).powi(2) * sh_strength;
                            let oi = (sy as usize * self.w + sx as usize) * 4;
                            self.out[oi] = (self.out[oi] as f32 * (1.0 - s)) as u8;
                            self.out[oi + 1] = (self.out[oi + 1] as f32 * (1.0 - s)) as u8;
                            self.out[oi + 2] = (self.out[oi + 2] as f32 * (1.0 - s)) as u8;
                        }
                    }
                }

                // Premultiplied alpha composite of REAL GPU-rendered BGRA surface onto canvas
                for y in 0..ph as i32 {
                    let cy = py + y;
                    if cy < 0 || cy >= self.h as i32 { continue; }
                    for x in 0..pw as i32 {
                        let cx = px + x;
                        if cx < 0 || cx >= self.w as i32 { continue; }
                        let off = y as usize * pitch + x as usize * 4;
                        let sb = *base.add(off) as f32;
                        let sg = *base.add(off + 1) as f32;
                        let sr = *base.add(off + 2) as f32;
                        let sa = *base.add(off + 3) as f32 / 255.0;
                        if sa <= 0.001 { continue; }
                        let oi = (cy as usize * self.w + cx as usize) * 4;
                        let inv = 1.0 - sa;
                        self.out[oi] = (sr + self.out[oi] as f32 * inv).clamp(0.0, 255.0) as u8;
                        self.out[oi + 1] = (sg + self.out[oi + 1] as f32 * inv).clamp(0.0, 255.0) as u8;
                        self.out[oi + 2] = (sb + self.out[oi + 2] as f32 * inv).clamp(0.0, 255.0) as u8;
                    }
                }
                d3d_ctx.Unmap(&gpu.staging, 0);
            }
        }

        fn save(&self, path: &std::path::Path) {
            write_png(path, self.w as u32, self.h as u32, &self.out);
        }
    }

    #[test]
    fn render_all_ui_snapshots_v2() {
        let Ok(out_dir_str) = std::env::var("SIMPLEPLAYER_UI_SNAPSHOT_DIR") else {
            return;
        };
        let out_dir = PathBuf::from(out_dir_str);
        std::fs::create_dir_all(&out_dir).expect("mkdir snapshots");
        let media_dir = std::env::var("SIMPLEPLAYER_TEST_MEDIA").ok().map(PathBuf::from);
        unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }

        let cfg = AppConfig::default();
        let cfg_path = r"C:\Users\ExampleUser\Documents\Projects\MediaApps\SimplePlayer\dist\portable\config.json";
        let vis_zero = [0.0f32; VIS_BAR_COUNT];
        let mut vis_live = [0.0f32; VIS_BAR_COUNT];
        for i in 0..VIS_BAR_COUNT {
            let t = (i as f32 / (VIS_BAR_COUNT - 1) as f32) * std::f32::consts::PI;
            vis_live[i] = (t.sin() * (0.45 + 0.45 * ((i as f32 * 0.7).cos().abs()))).clamp(0.05, 0.95);
        }

        let audio_meta = media_dir
            .as_ref()
            .map(|d| read_audio_metadata(&d.join("sample_audio.mp3")))
            .unwrap_or_else(|| AudioMeta {
                title: "Midnight Resonance (FLAC 24bit)".into(),
                artist: "SimplePlayer Acoustic Ensemble".into(),
                album: "Liquid Glass Sessions".into(),
                ..Default::default()
            });

        let thumb_img = media_dir.as_ref().and_then(|d| {
            let api = MpvApi::load().ok()?;
            let svc = ThumbnailService::new(api, HWND::default());
            let mp4 = d.join("sample_360p.mp4");
            for _ in 0..60 {
                if let Some(img) = svc.get_or_request(&mp4, 2.0, 4.0, 640, 360) {
                    return Some(img);
                }
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            None
        });

        let make_card_gp = |rad: f32, theme: UiTheme, style: GlassStyle, cursor: Option<(f32, f32)>| GlassPassParams {
            corner_radius_dip: rad,
            style,
            theme,
            light_backdrop: 0.0,
            surface_kind: 4,
            materialize: 1.0,
            opacity: 1.0,
            content_scale: 1.0,
            cursor_dip: cursor.unwrap_or((0.0, 0.0)),
            cursor_active: if cursor.is_some() { 1.0 } else { 0.0 },
            press_swell: 0.0,
            screen_rect: RECT::default(),
        };

        // 1. Empty state on GPU HLSL animated Layer 0 + in-window Liquid Glass cards (t=0s)
        let empty_t0_px: Vec<u8>;
        {
            let mut res = UiResources::new().unwrap();
            assert!(res.render_empty_bg_to_canvas(960, 540, 0.0, EmptyBgStyle::AnimatedGradient, cfg.ui_theme));
            let mut c = OffscreenCanvas { res, w: 960, h: 540, scale: 1.0, theme: cfg.ui_theme, glass_style: cfg.glass_style, out: vec![0u8; 960 * 540 * 4] };
            let lay = compute_empty_layout(960.0, 540.0);
            let cards = [
                InWindowGlassCard { rect_dip: (lay.chrome_pill.x, lay.chrome_pill.y, lay.chrome_pill.w, lay.chrome_pill.h), params: make_card_gp(lay.chrome_pill.h * 0.5, cfg.ui_theme, cfg.glass_style, None) },
                InWindowGlassCard { rect_dip: (lay.drop_card.x, lay.drop_card.y, lay.drop_card.w, lay.drop_card.h), params: make_card_gp(lay.drop_radius, cfg.ui_theme, cfg.glass_style, Some((480.0, 260.0))) },
            ];
            let mut hits = Vec::new();
            c.render_opaque_with_cards(&cards, |ctx, w, h, _| {
                ctx.draw_empty_window(w, h, false, &cfg, Some(&HitId::BtnOpenFile), &mut hits);
            });
            empty_t0_px = c.out.clone();
            c.save(&out_dir.join("01_empty_state.png"));
        }

        // 23. Empty state GPU animated gradient at t=6.0s (assert smooth animation pixel delta!)
        {
            let mut res = UiResources::new().unwrap();
            assert!(res.render_empty_bg_to_canvas(960, 540, 6.0, EmptyBgStyle::AnimatedGradient, cfg.ui_theme));
            let mut c = OffscreenCanvas { res, w: 960, h: 540, scale: 1.0, theme: cfg.ui_theme, glass_style: cfg.glass_style, out: vec![0u8; 960 * 540 * 4] };
            let lay = compute_empty_layout(960.0, 540.0);
            let cards = [
                InWindowGlassCard { rect_dip: (lay.chrome_pill.x, lay.chrome_pill.y, lay.chrome_pill.w, lay.chrome_pill.h), params: make_card_gp(lay.chrome_pill.h * 0.5, cfg.ui_theme, cfg.glass_style, None) },
                InWindowGlassCard { rect_dip: (lay.drop_card.x, lay.drop_card.y, lay.drop_card.w, lay.drop_card.h), params: make_card_gp(lay.drop_radius, cfg.ui_theme, cfg.glass_style, None) },
            ];
            let mut hits = Vec::new();
            c.render_opaque_with_cards(&cards, |ctx, w, h, _| {
                ctx.draw_empty_window(w, h, false, &cfg, None, &mut hits);
            });
            let mut max_diff = 0i32;
            let mut sum_diff = 0u64;
            let mut samples = 0u64;
            for y in (60..480).step_by(20) {
                for x in (40..240).step_by(20) {
                    let i = (y * 960 + x) * 4;
                    let d = (c.out[i] as i32 - empty_t0_px[i] as i32).abs()
                        + (c.out[i + 1] as i32 - empty_t0_px[i + 1] as i32).abs()
                        + (c.out[i + 2] as i32 - empty_t0_px[i + 2] as i32).abs();
                    max_diff = max_diff.max(d);
                    sum_diff += d as u64;
                    samples += 1;
                }
            }
            let avg_diff = sum_diff as f32 / samples.max(1) as f32;
            assert!(avg_diff > 4.0 && max_diff > 10, "Animated gradient must visibly move: avg_diff={}, max_diff={}", avg_diff, max_diff);
            c.save(&out_dir.join("23_empty_animated_t6.png"));
        }

        // 24. Empty state SolidDark option (assert uniform dark low-variance canvas!)
        {
            let mut solid_cfg = cfg.clone();
            solid_cfg.empty_bg = EmptyBgStyle::SolidDark;
            let mut res = UiResources::new().unwrap();
            assert!(res.render_empty_bg_to_canvas(960, 540, 0.0, EmptyBgStyle::SolidDark, solid_cfg.ui_theme));
            let mut c = OffscreenCanvas { res, w: 960, h: 540, scale: 1.0, theme: solid_cfg.ui_theme, glass_style: solid_cfg.glass_style, out: vec![0u8; 960 * 540 * 4] };
            let lay = compute_empty_layout(960.0, 540.0);
            let cards = [
                InWindowGlassCard { rect_dip: (lay.chrome_pill.x, lay.chrome_pill.y, lay.chrome_pill.w, lay.chrome_pill.h), params: make_card_gp(lay.chrome_pill.h * 0.5, solid_cfg.ui_theme, solid_cfg.glass_style, None) },
                InWindowGlassCard { rect_dip: (lay.drop_card.x, lay.drop_card.y, lay.drop_card.w, lay.drop_card.h), params: make_card_gp(lay.drop_radius, solid_cfg.ui_theme, solid_cfg.glass_style, None) },
            ];
            let mut hits = Vec::new();
            c.render_opaque_with_cards(&cards, |ctx, w, h, _| {
                ctx.draw_empty_window(w, h, false, &solid_cfg, None, &mut hits);
            });
            let p1 = (120 * 960 + 80) * 4;
            let p2 = (420 * 960 + 860) * 4;
            let d = (c.out[p1] as i32 - c.out[p2] as i32).abs()
                + (c.out[p1 + 1] as i32 - c.out[p2 + 1] as i32).abs()
                + (c.out[p1 + 2] as i32 - c.out[p2 + 2] as i32).abs();
            assert!(d <= 6, "SolidDark background must be uniform, delta={}", d);
            c.save(&out_dir.join("24_empty_solid_dark.png"));
        }

        // 2. Video overlay + real seek thumbnail + toast (1280x720, LiquidGlass Standard over vibrant city skyline!)
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1280, 720, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 254.0;
            pb.time_pos = 96.0;
            pb.volume = 120.0;
            pb.speed = 1.25;
            pb.loop_file = true;
            let mut ui = UiState::default();
            ui.hovered_bottom = Some(HitId::SeekBar);
            ui.seek_hover = SeekHoverState { active: true, frac: 0.48, hover_x: 380.0, hover_y: 0.0, time_sec: 122.0, thumb: thumb_img.clone() };

            let title = "長い日本語ファイル名のサンプル動画_2026_1080p_HEVC.mkv";
            let pos = "3 / 14";
            let tw = (c.res.measure_text_width(&format!("{}   ·   {}", title, pos), &c.res.fmt_body_med) + 34.0).clamp(110.0, 620.0);
            let top_lt = c.top_row_light_t((14.0, 12.0, tw, 36.0), (1280.0 - 188.0 - 14.0, 12.0, 188.0, 36.0));
            c.blit_glass_window_ex(14.0, 12.0, tw, 36.0, 18.0, 0, true, Some(top_lt), None, |ctx, w, h, _| {
                ctx.draw_top_title_pill(w, h, title, pos, cfg.glass_style);
            });
            let mut ch_hits = Vec::new();
            c.blit_glass_window_ex(1280.0 - 188.0 - 14.0, 12.0, 188.0, 36.0, 18.0, 0, true, Some(top_lt), None, |ctx, w, h, _| {
                ctx.draw_top_chrome_pill(w, h, false, false, false, cfg.glass_style, Some(&HitId::BtnSettings), &mut ch_hits);
            });
            let bar_w = 820.0_f32;
            let bar_x = (1280.0 - bar_w) * 0.5;
            let bar_y = 720.0 - 76.0 - 18.0;
            c.blit_glass_window_opts(bar_x, bar_y, bar_w, 76.0, 22.0, 0, true, Some((390.0, 18.0)), |ctx, w, h, _| {
                ctx.draw_video_bottom_capsule(w, h, &pb, &cfg, false, true, true, &mut ui);
            });
            if let Some(im) = thumb_img.as_deref() {
                let pw = im.width as f32 + 12.0;
                let ph = im.height as f32 + 34.0;
                let hx = bar_x + 18.0 + (bar_w - 36.0) * 0.48;
                c.blit_glass_window(hx - pw * 0.5, bar_y - ph - 12.0, pw, ph, 14.0, |ctx, w, h, cache| {
                    ctx.draw_thumb_preview_window(w, h, 122.0, Some(im), cfg.glass_style, cache);
                });
            }
            c.blit_glass_window((1280.0 - 160.0) * 0.5, 60.0, 160.0, 32.0, 16.0, |ctx, w, h, _| {
                ctx.draw_toast_window(w, h, "再生速度: 1.25x", cfg.glass_style);
            });
            c.save(&out_dir.join("02_video_overlay_thumb_toast.png"));
        }

        // 3. Narrow video window (480x320)
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 480, 320, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 3665.0;
            pb.time_pos = 1820.0;
            let mut ui = UiState::default();
            let title = "narrow_window_clip.mp4";
            let pos = "1 / 2";
            let tw = (c.res.measure_text_width(&format!("{}   ·   {}", title, pos), &c.res.fmt_body_med) + 34.0).clamp(110.0, 480.0 - 188.0 - 38.0);
            let top_lt = c.top_row_light_t((12.0, 10.0, tw, 36.0), (480.0 - 188.0 - 12.0, 10.0, 188.0, 36.0));
            c.blit_glass_window_ex(12.0, 10.0, tw, 36.0, 18.0, 0, true, Some(top_lt), None, |ctx, w, h, _| {
                ctx.draw_top_title_pill(w, h, title, pos, cfg.glass_style);
            });
            let mut ch_hits = Vec::new();
            c.blit_glass_window_ex(480.0 - 188.0 - 12.0, 10.0, 188.0, 36.0, 18.0, 0, true, Some(top_lt), None, |ctx, w, h, _| {
                ctx.draw_top_chrome_pill(w, h, false, false, false, cfg.glass_style, None, &mut ch_hits);
            });
            c.blit_glass_window(14.0, 320.0 - 76.0 - 14.0, 452.0, 76.0, 22.0, |ctx, w, h, _| {
                ctx.draw_video_bottom_capsule(w, h, &pb, &cfg, false, false, true, &mut ui);
            });
            c.save(&out_dir.join("03_video_narrow_480x320.png"));
        }

        // 4. Image viewer overlay (1120x630)
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 630, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.is_still_image = true;
            pb.video_w = 3840;
            pb.video_h = 2160;
            pb.zoom = 0.32;
            let mut ui = UiState::default();
            ui.hovered_bottom = Some(HitId::BtnOriginalSize);
            let title = "landscape_photo_4k.webp";
            let pos = "7 / 24";
            let tw = (c.res.measure_text_width(&format!("{}   ·   {}", title, pos), &c.res.fmt_body_med) + 34.0).clamp(110.0, 540.0);
            let top_lt = c.top_row_light_t((14.0, 12.0, tw, 36.0), (1120.0 - 188.0 - 14.0, 12.0, 188.0, 36.0));
            c.blit_glass_window_ex(14.0, 12.0, tw, 36.0, 18.0, 0, true, Some(top_lt), None, |ctx, w, h, _| {
                ctx.draw_top_title_pill(w, h, title, pos, cfg.glass_style);
            });
            let mut ch_hits = Vec::new();
            c.blit_glass_window_ex(1120.0 - 188.0 - 14.0, 12.0, 188.0, 36.0, 18.0, 0, true, Some(top_lt), None, |ctx, w, h, _| {
                ctx.draw_top_chrome_pill(w, h, false, false, false, cfg.glass_style, None, &mut ch_hits);
            });
            c.blit_glass_window((1120.0 - 440.0) * 0.5, 630.0 - 46.0 - 18.0, 440.0, 46.0, 23.0, |ctx, w, h, _| {
                ctx.draw_image_bottom_capsule(w, h, &pb, cfg.glass_style, false, true, true, false, &mut ui);
            });
            c.save(&out_dir.join("04_image_overlay.png"));
        }

        // 5. Audio mini-player (opaque blurred-cover Layer 0 + floating glass chrome pill & dock, 516x188)
        {
            let bgra = generate_audio_canvas_bgra(516, 188, audio_meta.cover.as_ref(), cfg.ui_theme);
            let mut c = OffscreenCanvas::new_opaque_layer0(UiResources::new().unwrap(), 516, 188, 1.0, bgra, cfg.ui_theme, cfg.glass_style);
            let lay = compute_audio_layout(516.0, 188.0);
            let cards = [
                InWindowGlassCard { rect_dip: (lay.chrome_pill.x, lay.chrome_pill.y, lay.chrome_pill.w, lay.chrome_pill.h), params: make_card_gp(lay.chrome_pill.h * 0.5, cfg.ui_theme, cfg.glass_style, None) },
                InWindowGlassCard { rect_dip: (lay.dock_rect.x, lay.dock_rect.y, lay.dock_rect.w, lay.dock_rect.h), params: make_card_gp(lay.dock_radius, cfg.ui_theme, cfg.glass_style, Some((240.0, 138.0))) },
            ];
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 218.0;
            pb.time_pos = 74.0;
            pb.volume = 85.0;
            let mut ui = UiState::default();
            c.render_opaque_with_cards(&cards, |ctx, w, h, cache| {
                ctx.draw_audio_mini_player(w, h, "sample_audio.mp3", "2 / 10", true, true, &pb, &audio_meta, &vis_live, &vis_live, &[0.0; VIS_WAVE_SAMPLES], &cfg, false, false, &mut ui, cache);
            });
            c.save(&out_dir.join("05_audio_mini_cover.png"));
        }

        // 6. Audio mini-player (no cover, midnight-sapphire studio ambient Layer 0, paused)
        {
            let bgra = generate_audio_canvas_bgra(516, 188, None, cfg.ui_theme);
            let mut c = OffscreenCanvas::new_opaque_layer0(UiResources::new().unwrap(), 516, 188, 1.0, bgra, cfg.ui_theme, cfg.glass_style);
            let lay = compute_audio_layout(516.0, 188.0);
            let cards = [
                InWindowGlassCard { rect_dip: (lay.chrome_pill.x, lay.chrome_pill.y, lay.chrome_pill.w, lay.chrome_pill.h), params: make_card_gp(lay.chrome_pill.h * 0.5, cfg.ui_theme, cfg.glass_style, None) },
                InWindowGlassCard { rect_dip: (lay.dock_rect.x, lay.dock_rect.y, lay.dock_rect.w, lay.dock_rect.h), params: make_card_gp(lay.dock_radius, cfg.ui_theme, cfg.glass_style, None) },
            ];
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 180.0;
            pb.time_pos = 45.0;
            pb.paused = true;
            let mut ui = UiState::default();
            let nocover = AudioMeta {
                title: "04. Nocturne in C-sharp Minor (FLAC 24-bit)".into(),
                artist: "Artist Name".into(),
                album: String::new(),
                ..Default::default()
            };
            c.render_opaque_with_cards(&cards, |ctx, w, h, cache| {
                ctx.draw_audio_mini_player(w, h, "nocturne.flac", "", false, false, &pb, &nocover, &vis_zero, &vis_zero, &[0.0; VIS_WAVE_SAMPLES], &cfg, false, false, &mut ui, cache);
            });
            c.save(&out_dir.join("06_audio_mini_nocover.png"));
        }

        // 7. Context menu + submenu
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 630, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let main_items = vec![
                MenuEntry { label: "ファイルを開く...".into(), shortcut: "Ctrl+O".into(), checked: false, has_submenu: false, enabled: true, command: MenuCommand::OpenFile },
                MenuEntry { label: "一時停止".into(), shortcut: "Space".into(), checked: false, has_submenu: false, enabled: true, command: MenuCommand::PlayPause },
                MenuEntry { label: "前のファイル".into(), shortcut: "PageUp".into(), checked: false, has_submenu: false, enabled: true, command: MenuCommand::PrevFile },
                MenuEntry { label: "次のファイル".into(), shortcut: "PageDown".into(), checked: false, has_submenu: false, enabled: true, command: MenuCommand::NextFile },
                MenuEntry { label: "".into(), shortcut: "".into(), checked: false, has_submenu: false, enabled: false, command: MenuCommand::Separator },
                MenuEntry { label: "オリジナルサイズ (1:1)".into(), shortcut: "1".into(), checked: false, has_submenu: false, enabled: true, command: MenuCommand::OriginalSize },
                MenuEntry { label: "再生速度 (1.00x)".into(), shortcut: "".into(), checked: false, has_submenu: true, enabled: true, command: MenuCommand::SubMenu(SubMenuKind::Speed) },
                MenuEntry { label: "音声トラック".into(), shortcut: "".into(), checked: false, has_submenu: true, enabled: true, command: MenuCommand::SubMenu(SubMenuKind::AudioTracks) },
                MenuEntry { label: "字幕トラック".into(), shortcut: "".into(), checked: false, has_submenu: true, enabled: true, command: MenuCommand::SubMenu(SubMenuKind::SubTracks) },
                MenuEntry { label: "".into(), shortcut: "".into(), checked: false, has_submenu: false, enabled: false, command: MenuCommand::Separator },
                MenuEntry { label: "ループ再生".into(), shortcut: "L".into(), checked: true, has_submenu: false, enabled: true, command: MenuCommand::ToggleLoop },
                MenuEntry { label: "設定...".into(), shortcut: "Ctrl+,".into(), checked: false, has_submenu: false, enabled: true, command: MenuCommand::OpenSettings },
            ];
            let sub_items = vec![
                MenuEntry { label: "0.50x".into(), shortcut: "".into(), checked: false, has_submenu: false, enabled: true, command: MenuCommand::SetSpeed(0.5) },
                MenuEntry { label: "1.00x".into(), shortcut: "".into(), checked: true, has_submenu: false, enabled: true, command: MenuCommand::SetSpeed(1.0) },
                MenuEntry { label: "1.50x".into(), shortcut: "".into(), checked: false, has_submenu: false, enabled: true, command: MenuCommand::SetSpeed(1.5) },
                MenuEntry { label: "2.00x".into(), shortcut: "".into(), checked: false, has_submenu: false, enabled: true, command: MenuCommand::SetSpeed(2.0) },
            ];
            let (mw, mh) = c.res.measure_menu_size(&main_items);
            let (sw, sh) = c.res.measure_menu_size(&sub_items);
            let mut rects = Vec::new();
            let mx = 220.0;
            let my = 96.0;
            c.blit_glass_window_opts(mx, my, mw, mh, 14.0, 2, false, Some((100.0, 195.0)), |ctx, w, h, _| {
                ctx.draw_menu_window(w, h, &main_items, Some(6), None, cfg.glass_style, &mut rects);
            });
            let anchor_y = my + rects[6].y - 9.0;
            let mut srects = Vec::new();
            c.blit_glass_window_opts(mx + mw + 8.0, anchor_y, sw, sh, 14.0, 2, false, None, |ctx, w, h, _| {
                ctx.draw_menu_window(w, h, &sub_items, Some(1), None, cfg.glass_style, &mut srects);
            });
            c.save(&out_dir.join("07_context_menu.png"));
        }

        // 8-11b. Independent Liquid Glass Settings Window (all 5 tabs, 640x560)
        for (tab, fname) in [
            (SettingsTab::Playback, "08_settings_playback.png"),
            (SettingsTab::Audio, "08b_settings_audio.png"),
            (SettingsTab::Appearance, "09_settings_appearance.png"),
            (SettingsTab::Keybinds, "10_settings_keybinds.png"),
            (SettingsTab::AppsAndFiles, "11_settings_apps_files.png"),
        ] {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 680, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let mut kb_cfg = cfg.clone();
            let mut st = SettingsState::default();
            st.open = true;
            st.tab = tab;
            st.is_registered = true;
            st.portable_mode = true;
            st.audio_devices = vec![
                AudioDeviceInfo { name: "auto".into(), description: "Autoselect device".into() },
                AudioDeviceInfo { name: "wasapi/{1}".into(), description: "Headphones (DAC)".into() },
            ];
            if tab == SettingsTab::Keybinds {
                kb_cfg.keys.insert(Action::SeekBack, String::new());
                kb_cfg.keys.insert(Action::Mute, "Ctrl+M".into());
                st.capturing_action = Some((Action::PlayPause, 0));
                st.scroll_y = 140.0;
                st.scroll_target = 140.0;
            }
            let sw = 640.0;
            let sh = 560.0;
            c.blit_glass_window_opts((1120.0 - sw) * 0.5, (680.0 - sh) * 0.5, sw, sh, 18.0, 3, false, Some((280.0, 70.0)), |ctx, w, h, _| {
                ctx.draw_settings_window(w, h, &kb_cfg, cfg_path, &mut st);
            });
            c.save(&out_dir.join(fname));
        }

        // 25. Settings Playback tab scrolled to bottom (shows Sleep Timer + subtitle section)
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 680, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let mut st = SettingsState::default();
            st.open = true;
            st.tab = SettingsTab::Playback;
            st.sleep_timer_active = true;
            st.sleep_timer_remaining_sec = 24 * 60 + 15;
            st.scroll_y = 9999.0;
            st.scroll_target = 9999.0;
            let sw = 640.0;
            let sh = 560.0;
            c.blit_glass_window_opts((1120.0 - sw) * 0.5, (680.0 - sh) * 0.5, sw, sh, 18.0, 3, false, None, |ctx, w, h, _| {
                ctx.draw_settings_window(w, h, &cfg, cfg_path, &mut st);
            });
            c.save(&out_dir.join("25_settings_playback_scrolled.png"));
        }

        // 45-46. Settings Audio tab: Signal Path + EQ Studio (10-Band GEQ & Full Parametric EQ + Skip Silence)
        {
            let mut eq_cfg = cfg.clone();
            eq_cfg.eq_custom_enabled = true;
            eq_cfg.skip_silence_enabled = true;
            eq_cfg.custom_eq = crate::eq::parse_eq_profile_text(
                "Preamp: -4.2 dB\nFilter 1: ON LSC Fc 105 Hz Gain 4.5 dB Q 0.70\nFilter 2: ON PK Fc 250 Hz Gain -2.0 dB Q 1.20\nFilter 3: ON PK Fc 1000 Hz Gain 1.5 dB Q 1.41\nFilter 4: ON HSC Fc 8000 Hz Gain 3.0 dB Q 0.70\n",
                "HD600 AutoEq",
            )
            .unwrap()
            .remove(0);
            eq_cfg.eq_profiles.push(eq_cfg.custom_eq.clone());
            eq_cfg.active_eq_profile_idx = Some(0);

            for (mode, scroll, fname) in [
                (EqEditorMode::Graphic10, 620.0_f32, "45_settings_audio_eq_geq.png"),
                (EqEditorMode::Parametric, 660.0_f32, "46_settings_audio_eq_peq.png"),
            ] {
                let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 680, 1.0, SceneKind::VideoCity, eq_cfg.ui_theme, eq_cfg.glass_style);
                let mut st = SettingsState::default();
                st.open = true;
                st.tab = SettingsTab::Audio;
                st.eq_editor_mode = mode;
                st.eq_selected_band = 0;
                st.audio_signal_path = AudioSignalPathSnapshot {
                    badge: SignalPathBadge::BitPerfectStrict,
                    badge_text: "ビットパーフェクト (厳密) ✓".into(),
                    detail_line: "96 kHz / 24-bit 整数  →  96 kHz / 32-bit 整数".into(),
                    sub_line: "WASAPI 排他 · DSP バイパス · 音量 100% 固定".into(),
                    dsp_bypassed: false,
                    volume_locked_100: false,
                };
                st.scroll_y = scroll;
                st.scroll_target = scroll;
                let sw = 640.0;
                let sh = 560.0;
                c.blit_glass_window_opts((1120.0 - sw) * 0.5, (680.0 - sh) * 0.5, sw, sh, 18.0, 3, false, None, |ctx, w, h, _| {
                    ctx.draw_settings_window(w, h, &eq_cfg, cfg_path, &mut st);
                });
                c.save(&out_dir.join(fname));
            }
        }

        // 47-49. v0.4.1 UI snapshots: Device dropdown + Bit-Perfect gray-out + LUFS/Limiter + Custom HSV picker
        {
            // 47. Audio tab with output device list expanded & Bit-Perfect Strict graying out DSP rows
            let mut bp_cfg = cfg.clone();
            bp_cfg.bit_perfect_mode = BitPerfectMode::Strict;
            bp_cfg.audio_device = "wasapi/{dac-01}".into();
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 680, 1.0, SceneKind::VideoCity, bp_cfg.ui_theme, bp_cfg.glass_style);
            let mut st = SettingsState::default();
            st.open = true;
            st.tab = SettingsTab::Audio;
            st.audio_device_dropdown_open = true;
            st.audio_devices = vec![
                AudioDeviceInfo { name: "wasapi/{dac-01}".into(), description: "USB Hi-Res DAC (WASAPI)".into() },
                AudioDeviceInfo { name: "wasapi/{spk-02}".into(), description: "Studio Monitors (Realtek)".into() },
                AudioDeviceInfo { name: "wasapi/{hp-03}".into(), description: "Headphones (Balanced Out)".into() },
            ];
            st.audio_signal_path = AudioSignalPathSnapshot {
                badge: SignalPathBadge::BitPerfectStrict,
                badge_text: "ビットパーフェクト (厳密) ✓".into(),
                detail_line: "96 kHz / 24-bit 整数  →  96 kHz / 32-bit 整数".into(),
                sub_line: "WASAPI 排他 · DSP バイパス · 音量 100% 固定".into(),
                dsp_bypassed: true,
                volume_locked_100: true,
            };
            let sw = 640.0;
            let sh = 560.0;
            c.blit_glass_window_opts((1120.0 - sw) * 0.5, (680.0 - sh) * 0.5, sw, sh, 18.0, 3, false, None, |ctx, w, h, _| {
                ctx.draw_settings_window(w, h, &bp_cfg, cfg_path, &mut st);
            });
            c.save(&out_dir.join("47_settings_audio_dropdown_bp.png"));

            // 48. Audio tab scrolled to Loudness Norm (Track LUFS) + Peak Limiter + active hover hint
            let mut norm_cfg = cfg.clone();
            norm_cfg.set_loudness_norm_mode(LoudnessNormMode::TrackLufs);
            norm_cfg.loudness_target_lufs = -16;
            norm_cfg.audio_limiter_enabled = true;
            norm_cfg.audio_limiter_ceiling_db = -1.0;
            let mut c2 = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 680, 1.0, SceneKind::VideoCity, norm_cfg.ui_theme, norm_cfg.glass_style);
            let mut st2 = SettingsState::default();
            st2.open = true;
            st2.tab = SettingsTab::Audio;
            st2.scroll_y = 1120.0;
            st2.scroll_target = 1120.0;
            st2.hover_cursor = Some((120.0, 140.0));
            c2.blit_glass_window_opts((1120.0 - sw) * 0.5, (680.0 - sh) * 0.5, sw, sh, 18.0, 3, false, None, |ctx, w, h, _| {
                ctx.draw_settings_window(w, h, &norm_cfg, cfg_path, &mut st2);
            });
            c2.save(&out_dir.join("48_settings_audio_lufs_limiter.png"));

            // 49. Appearance tab with Custom HSV Color Picker expanded
            let mut col_cfg = cfg.clone();
            col_cfg.accent_color = AccentColor::Custom;
            col_cfg.custom_accent_rgb = [255, 92, 168];
            let mut res3 = UiResources::new().unwrap();
            res3.accent_rgb = col_cfg.resolved_accent_rgb(None);
            let mut c3 = OffscreenCanvas::new(res3, 1120, 680, 1.0, SceneKind::VideoCity, col_cfg.ui_theme, col_cfg.glass_style);
            let mut st3 = SettingsState::default();
            st3.open = true;
            st3.tab = SettingsTab::Appearance;
            st3.accent_picker_open = true;
            st3.accent_hue = 332.0;
            c3.blit_glass_window_opts((1120.0 - sw) * 0.5, (680.0 - sh) * 0.5, sw, sh, 18.0, 3, false, None, |ctx, w, h, _| {
                ctx.draw_settings_window(w, h, &col_cfg, cfg_path, &mut st3);
            });
            c3.save(&out_dir.join("49_settings_appearance_hsv_picker.png"));
        }

        // 26. Settings General tab scrolled to bottom (verifies full SettingsResetAll button unclipped!)
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 680, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let mut st = SettingsState::default();
            st.open = true;
            st.tab = SettingsTab::AppsAndFiles;
            st.is_registered = true;
            st.portable_mode = true;
            st.status_msg = "登録が完了しました。".into();
            st.scroll_y = 999.0;
            st.scroll_target = 999.0;
            let sw = 640.0;
            let sh = 560.0;
            c.blit_glass_window_opts((1120.0 - sw) * 0.5, (680.0 - sh) * 0.5, sw, sh, 18.0, 3, false, None, |ctx, w, h, _| {
                ctx.draw_settings_window(w, h, &cfg, cfg_path, &mut st);
            });
            c.save(&out_dir.join("26_settings_apps_files_scrolled.png"));
        }

        // 12-13. HiDPI 150% video + audio verification (LiquidGlass Standard)
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1920, 1080, 1.5, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 600.0;
            pb.time_pos = 210.0;
            pb.volume = 90.0;
            let mut ui = UiState::default();
            let title = "hidpi_150_test_video.mp4";
            let pos = "2 / 8";
            let tw = (c.res.measure_text_width(&format!("{}   ·   {}", title, pos), &c.res.fmt_body_med) + 34.0).clamp(110.0, 560.0);
            let top_lt = c.top_row_light_t((14.0, 12.0, tw, 36.0), (1280.0 - 188.0 - 14.0, 12.0, 188.0, 36.0));
            c.blit_glass_window_ex(14.0, 12.0, tw, 36.0, 18.0, 0, true, Some(top_lt), None, |ctx, w, h, _| {
                ctx.draw_top_title_pill(w, h, title, pos, cfg.glass_style);
            });
            let mut ch_hits = Vec::new();
            c.blit_glass_window_ex(1280.0 - 188.0 - 14.0, 12.0, 188.0, 36.0, 18.0, 0, true, Some(top_lt), None, |ctx, w, h, _| {
                ctx.draw_top_chrome_pill(w, h, false, false, false, cfg.glass_style, None, &mut ch_hits);
            });
            c.blit_glass_window((1280.0 - 820.0) * 0.5, 720.0 - 76.0 - 18.0, 820.0, 76.0, 22.0, |ctx, w, h, _| {
                ctx.draw_video_bottom_capsule(w, h, &pb, &cfg, false, true, true, &mut ui);
            });
            c.save(&out_dir.join("12_hidpi_150_video.png"));
        }
        {
            let bgra = generate_audio_canvas_bgra(774, 282, audio_meta.cover.as_ref(), cfg.ui_theme);
            let mut c = OffscreenCanvas::new_opaque_layer0(UiResources::new().unwrap(), 774, 282, 1.5, bgra, cfg.ui_theme, cfg.glass_style);
            let lay = compute_audio_layout(516.0, 188.0);
            let cards = [
                InWindowGlassCard { rect_dip: (lay.chrome_pill.x, lay.chrome_pill.y, lay.chrome_pill.w, lay.chrome_pill.h), params: make_card_gp(lay.chrome_pill.h * 0.5, cfg.ui_theme, cfg.glass_style, None) },
                InWindowGlassCard { rect_dip: (lay.dock_rect.x, lay.dock_rect.y, lay.dock_rect.w, lay.dock_rect.h), params: make_card_gp(lay.dock_radius, cfg.ui_theme, cfg.glass_style, None) },
            ];
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 218.0;
            pb.time_pos = 109.0;
            let mut ui = UiState::default();
            c.render_opaque_with_cards(&cards, |ctx, w, h, cache| {
                ctx.draw_audio_mini_player(w, h, "sample_audio.mp3", "2 / 10", true, true, &pb, &audio_meta, &vis_live, &vis_live, &[0.0; VIS_WAVE_SAMPLES], &cfg, false, false, &mut ui, cache);
            });
            c.save(&out_dir.join("13_hidpi_150_audio.png"));
        }

        // 14. Liquid Glass Clear variant over high-contrast sunlit city
        {
            let mut clear_cfg = cfg.clone();
            clear_cfg.ui_theme = UiTheme::LiquidGlass;
            clear_cfg.glass_style = GlassStyle::Clear;
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1280, 720, 1.0, SceneKind::VideoCity, clear_cfg.ui_theme, clear_cfg.glass_style);
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 254.0;
            pb.time_pos = 96.0;
            pb.volume = 85.0;
            let mut ui = UiState::default();
            let title = "liquid_glass_clear_demo.mkv";
            let pos = "1 / 5";
            let tw = (c.res.measure_text_width(&format!("{}   ·   {}", title, pos), &c.res.fmt_body_med) + 34.0).clamp(110.0, 560.0);
            let top_lt = c.top_row_light_t((14.0, 12.0, tw, 36.0), (1280.0 - 188.0 - 14.0, 12.0, 188.0, 36.0));
            c.blit_glass_window_ex(14.0, 12.0, tw, 36.0, 18.0, 0, true, Some(top_lt), None, |ctx, w, h, _| {
                ctx.draw_top_title_pill(w, h, title, pos, clear_cfg.glass_style);
            });
            let mut ch_hits = Vec::new();
            c.blit_glass_window_ex(1280.0 - 188.0 - 14.0, 12.0, 188.0, 36.0, 18.0, 0, true, Some(top_lt), None, |ctx, w, h, _| {
                ctx.draw_top_chrome_pill(w, h, false, false, false, clear_cfg.glass_style, None, &mut ch_hits);
            });
            c.blit_glass_window((1280.0 - 820.0) * 0.5, 720.0 - 76.0 - 18.0, 820.0, 76.0, 22.0, |ctx, w, h, _| {
                ctx.draw_video_bottom_capsule(w, h, &pb, &clear_cfg, false, true, true, &mut ui);
            });
            c.save(&out_dir.join("14_liquid_clear_video.png"));
        }

        // 15-16. Preserved Dark Smoke theme verification (now with real GPU frosted blur!)
        {
            let mut dark_cfg = cfg.clone();
            dark_cfg.ui_theme = UiTheme::DarkSmoke;
            dark_cfg.glass_style = GlassStyle::Standard;
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1280, 720, 1.0, SceneKind::VideoCity, dark_cfg.ui_theme, dark_cfg.glass_style);
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 254.0;
            pb.time_pos = 96.0;
            pb.volume = 120.0;
            pb.speed = 1.25;
            pb.loop_file = true;
            let mut ui = UiState::default();
            let title = "dark_smoke_preserved_demo.mkv";
            let pos = "2 / 6";
            let tw = (c.res.measure_text_width(&format!("{}   ·   {}", title, pos), &c.res.fmt_body_med) + 34.0).clamp(110.0, 560.0);
            c.blit_glass_window(14.0, 12.0, tw, 36.0, 18.0, |ctx, w, h, _| {
                ctx.draw_top_title_pill(w, h, title, pos, dark_cfg.glass_style);
            });
            let mut ch_hits = Vec::new();
            c.blit_glass_window(1280.0 - 188.0 - 14.0, 12.0, 188.0, 36.0, 18.0, |ctx, w, h, _| {
                ctx.draw_top_chrome_pill(w, h, false, false, false, dark_cfg.glass_style, None, &mut ch_hits);
            });
            c.blit_glass_window((1280.0 - 820.0) * 0.5, 720.0 - 76.0 - 18.0, 820.0, 76.0, 22.0, |ctx, w, h, _| {
                ctx.draw_video_bottom_capsule(w, h, &pb, &dark_cfg, false, true, true, &mut ui);
            });
            c.save(&out_dir.join("15_dark_smoke_video.png"));

            let mut cs = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 680, 1.0, SceneKind::VideoCity, dark_cfg.ui_theme, dark_cfg.glass_style);
            let mut st = SettingsState::default();
            st.open = true;
            st.tab = SettingsTab::Appearance;
            let sw = 640.0;
            let sh = 560.0;
            cs.blit_glass_window_opts((1120.0 - sw) * 0.5, (680.0 - sh) * 0.5, sw, sh, 18.0, 3, false, None, |ctx, w, h, _| {
                ctx.draw_settings_window(w, h, &dark_cfg, cfg_path, &mut st);
            });
            cs.save(&out_dir.join("16_dark_smoke_settings.png"));
        }

        // 17. Minimum window size empty state (360x220 DIP — verifies zero header overlap on opaque Layer 0)
        {
            let bgra = generate_empty_canvas_bgra(360, 220, cfg.ui_theme);
            let mut c = OffscreenCanvas::new_opaque_layer0(UiResources::new().unwrap(), 360, 220, 1.0, bgra, cfg.ui_theme, cfg.glass_style);
            let lay = compute_empty_layout(360.0, 220.0);
            let cards = [
                InWindowGlassCard { rect_dip: (lay.chrome_pill.x, lay.chrome_pill.y, lay.chrome_pill.w, lay.chrome_pill.h), params: make_card_gp(lay.chrome_pill.h * 0.5, cfg.ui_theme, cfg.glass_style, None) },
                InWindowGlassCard { rect_dip: (lay.drop_card.x, lay.drop_card.y, lay.drop_card.w, lay.drop_card.h), params: make_card_gp(lay.drop_radius, cfg.ui_theme, cfg.glass_style, None) },
            ];
            let mut hits = Vec::new();
            c.render_opaque_with_cards(&cards, |ctx, w, h, _| {
                ctx.draw_empty_window(w, h, false, &cfg, None, &mut hits);
            });
            c.save(&out_dir.join("17_empty_narrow_360x220.png"));
        }

        // 18. Bright Snow / High-Key Scene (verifies Apple adaptive dark-ink Liquid Glass!)
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1280, 720, 1.0, SceneKind::BrightSnow, cfg.ui_theme, cfg.glass_style);
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 254.0;
            pb.time_pos = 140.0;
            pb.volume = 85.0;
            let mut ui = UiState::default();
            let title = "alpine_snow_hdr_sample.mp4";
            let pos = "5 / 12";
            let tw = (c.res.measure_text_width(&format!("{}   ·   {}", title, pos), &c.res.fmt_body_med) + 34.0).clamp(110.0, 560.0);
            let top_lt = c.top_row_light_t((14.0, 12.0, tw, 36.0), (1280.0 - 188.0 - 14.0, 12.0, 188.0, 36.0));
            c.blit_glass_window_ex(14.0, 12.0, tw, 36.0, 18.0, 0, true, Some(top_lt), None, |ctx, w, h, _| {
                ctx.draw_top_title_pill(w, h, title, pos, cfg.glass_style);
            });
            let mut ch_hits = Vec::new();
            c.blit_glass_window_ex(1280.0 - 188.0 - 14.0, 12.0, 188.0, 36.0, 18.0, 0, true, Some(top_lt), None, |ctx, w, h, _| {
                ctx.draw_top_chrome_pill(w, h, false, false, false, cfg.glass_style, None, &mut ch_hits);
            });
            c.blit_glass_window((1280.0 - 820.0) * 0.5, 720.0 - 76.0 - 18.0, 820.0, 76.0, 22.0, |ctx, w, h, _| {
                ctx.draw_video_bottom_capsule(w, h, &pb, &cfg, false, true, true, &mut ui);
            });
            c.save(&out_dir.join("18_liquid_bright_snow.png"));
        }

        // 19. Empty opaque canvas -> VRAM CopyResource -> floating Settings glass overlay
        {
            let bgra = generate_empty_canvas_bgra(1040, 640, cfg.ui_theme);
            let mut c = OffscreenCanvas::new_opaque_layer0(UiResources::new().unwrap(), 1040, 640, 1.0, bgra, cfg.ui_theme, cfg.glass_style);
            let lay = compute_empty_layout(1040.0, 640.0);
            let cards = [
                InWindowGlassCard { rect_dip: (lay.chrome_pill.x, lay.chrome_pill.y, lay.chrome_pill.w, lay.chrome_pill.h), params: make_card_gp(lay.chrome_pill.h * 0.5, cfg.ui_theme, cfg.glass_style, None) },
                InWindowGlassCard { rect_dip: (lay.drop_card.x, lay.drop_card.y, lay.drop_card.w, lay.drop_card.h), params: make_card_gp(lay.drop_radius, cfg.ui_theme, cfg.glass_style, None) },
            ];
            let mut hits = Vec::new();
            c.render_opaque_with_cards(&cards, |ctx, w, h, _| {
                ctx.draw_empty_window(w, h, false, &cfg, None, &mut hits);
            });
            let mut st = SettingsState::default();
            st.open = true;
            st.tab = SettingsTab::Appearance;
            let sw = 640.0;
            let sh = 560.0;
            c.blit_glass_window_opts((1040.0 - sw) * 0.5, (640.0 - sh) * 0.5, sw, sh, 18.0, 3, false, Some((240.0, 64.0)), |ctx, w, h, _| {
                ctx.draw_settings_window(w, h, &cfg, cfg_path, &mut st);
            });
            c.save(&out_dir.join("19_empty_with_settings_overlay.png"));
        }

        // 20. Audio opaque canvas (blurred cover) -> VRAM CopyResource -> floating Context Menu overlay
        {
            let bgra = generate_audio_canvas_bgra(516, 188, audio_meta.cover.as_ref(), cfg.ui_theme);
            let mut c = OffscreenCanvas::new_opaque_layer0(UiResources::new().unwrap(), 516, 188, 1.0, bgra, cfg.ui_theme, cfg.glass_style);
            let lay = compute_audio_layout(516.0, 188.0);
            let cards = [
                InWindowGlassCard { rect_dip: (lay.chrome_pill.x, lay.chrome_pill.y, lay.chrome_pill.w, lay.chrome_pill.h), params: make_card_gp(lay.chrome_pill.h * 0.5, cfg.ui_theme, cfg.glass_style, None) },
                InWindowGlassCard { rect_dip: (lay.dock_rect.x, lay.dock_rect.y, lay.dock_rect.w, lay.dock_rect.h), params: make_card_gp(lay.dock_radius, cfg.ui_theme, cfg.glass_style, None) },
            ];
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 218.0;
            pb.time_pos = 74.0;
            let mut ui = UiState::default();
            c.render_opaque_with_cards(&cards, |ctx, w, h, cache| {
                ctx.draw_audio_mini_player(w, h, "sample_audio.mp3", "2 / 10", true, true, &pb, &audio_meta, &vis_live, &vis_live, &[0.0; VIS_WAVE_SAMPLES], &cfg, false, false, &mut ui, cache);
            });
            let items = vec![
                MenuEntry { label: "ファイルを開く...".into(), shortcut: "Ctrl+O".into(), checked: false, has_submenu: false, enabled: true, command: MenuCommand::OpenFile },
                MenuEntry { label: "一時停止".into(), shortcut: "Space".into(), checked: false, has_submenu: false, enabled: true, command: MenuCommand::PlayPause },
                MenuEntry { label: "ループ再生".into(), shortcut: "L".into(), checked: true, has_submenu: false, enabled: true, command: MenuCommand::ToggleLoop },
                MenuEntry { label: "設定...".into(), shortcut: "Ctrl+,".into(), checked: false, has_submenu: false, enabled: true, command: MenuCommand::OpenSettings },
            ];
            let (mw, mh) = c.res.measure_menu_size(&items);
            let mut rects = Vec::new();
            c.blit_glass_window_opts(210.0, 22.0, mw, mh.min(152.0), 14.0, 2, false, Some((90.0, 54.0)), |ctx, w, h, _| {
                ctx.draw_menu_window(w, h, &items, Some(1), None, cfg.glass_style, &mut rects);
            });
            c.save(&out_dir.join("20_audio_with_menu_overlay.png"));
        }

        // 21. Settings tab pill grabbed & stretched mid-drag (between Appearance & Keybinds)
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 630, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let mut st = SettingsState::default();
            st.open = true;
            st.tab = SettingsTab::Appearance;
            st.dragging_tab = true;
            st.tab_drag_on_active = true;
            st.tab_drag_pos = 1.48;
            let mut anim = UiAnimState::default();
            anim.settings_tab_press.snap(1.0);
            anim.settings_tab_stretch.snap(0.75);
            anim.settings_tab_pos.snap(1.48);
            anim.settings_content_t.snap(0.82);
            anim.seed_segments(&[1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 0.0, 2.0, 1.0, 0.0]);
            anim.seed_toggles(&[cfg.thumbnail_preview, cfg.audio_visualizer, cfg.osd_toast, cfg.show_title_pill, cfg.always_on_top, cfg.hwdec_enabled, cfg.audio_pitch_correction, cfg.hr_seek, cfg.sub_auto_load, cfg.remember_volume, cfg.prevent_sleep, cfg.edge_dblclick_seek]);
            let sw = 640.0;
            let sh = 560.0;
            c.blit_glass_window_opts((1120.0 - sw) * 0.5, (680.0 - sh) * 0.5, sw, sh, 18.0, 3, false, Some((320.0, 68.0)), |ctx, w, h, _| {
                let mut anim_ctx = DrawCtx {
                    res: ctx.res,
                    rt: ctx.rt,
                    brush: ctx.brush,
                    theme: ctx.theme,
                    light_t: ctx.light_t,
                    shader_glass_rendered: ctx.shader_glass_rendered,
                    layer0_blitted: ctx.layer0_blitted,
                    anim: Some(&anim),
                };
                anim_ctx.draw_settings_window(w, h, &cfg, cfg_path, &mut st);
                let _ = &mut anim_ctx;
            });
            c.save(&out_dir.join("21_settings_tab_drag_midway.png"));
        }

        // 22. Settings sheet straddling half-over bright video and half-outside dark desktop
        //     (verifies 100% uniform translucent Settings glass: zero L-seam, zero white blow-out!)
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1200, 660, 1.0, SceneKind::BrightSnow, cfg.ui_theme, cfg.glass_style);
            // Paint right half as dark Windows 11 desktop to simulate Settings straddling app edge
            for y in 0..c.h {
                for x in 700..c.w {
                    let oi = (y * c.w + x) * 4;
                    c.out[oi] = 18;
                    c.out[oi + 1] = 26;
                    c.out[oi + 2] = 44;
                    c.out[oi + 3] = 255;
                }
            }
            let mut st = SettingsState::default();
            st.open = true;
            st.tab = SettingsTab::Appearance;
            let sw = 640.0;
            let sh = 560.0;
            c.blit_glass_window_opts(390.0, 70.0, sw, sh, 18.0, 3, false, Some((280.0, 70.0)), |ctx, w, h, _| {
                ctx.draw_settings_window(w, h, &cfg, cfg_path, &mut st);
            });
            c.save(&out_dir.join("22_settings_over_bright_video.png"));
        }

        // 27. Video control bar at TOP + Top-right xx/xx playlist pill + LoopMode::All
        {
            let mut top_cfg = cfg.clone();
            top_cfg.control_bar_pos = ControlBarPosition::Top;
            top_cfg.loop_mode = LoopMode::All;
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1280, 720, 1.0, SceneKind::VideoCity, top_cfg.ui_theme, top_cfg.glass_style);
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 254.0;
            pb.time_pos = 96.0;
            pb.volume = 80.0;
            let mut ui = UiState::default();
            let title = "top_bar_demo_video.mkv";
            let pos = "3 / 14";
            let pl_w = (c.res.measure_text_width_tabular(pos, &c.res.fmt_small) + 32.0).clamp(64.0, 124.0);
            let tw = (c.res.measure_text_width(title, &c.res.fmt_body_med) + 34.0).clamp(110.0, 560.0);
            let chrome_x = 1280.0 - 188.0 - 14.0;
            let pl_x = chrome_x - 8.0 - pl_w;
            let top_lt = c.top_row_light_t((14.0, 12.0, tw, 36.0), (chrome_x, 12.0, 188.0, 36.0));
            c.blit_glass_window_ex(14.0, 12.0, tw, 36.0, 18.0, 0, true, Some(top_lt), None, |ctx, w, h, _| {
                ctx.draw_top_title_pill(w, h, title, "", top_cfg.glass_style);
            });
            let mut pl_hits = Vec::new();
            c.blit_glass_window_ex(pl_x, 12.0, pl_w, 36.0, 18.0, 0, true, Some(top_lt), None, |ctx, w, h, _| {
                ctx.draw_top_playlist_pill(w, h, pos, false, false, top_cfg.glass_style, &mut pl_hits);
            });
            let mut ch_hits = Vec::new();
            c.blit_glass_window_ex(chrome_x, 12.0, 188.0, 36.0, 18.0, 0, true, Some(top_lt), None, |ctx, w, h, _| {
                ctx.draw_top_chrome_pill(w, h, false, false, false, top_cfg.glass_style, None, &mut ch_hits);
            });
            c.blit_glass_window((1280.0 - 820.0) * 0.5, 56.0, 820.0, 76.0, 22.0, |ctx, w, h, _| {
                ctx.draw_video_bottom_capsule(w, h, &pb, &top_cfg, false, true, true, &mut ui);
            });
            c.save(&out_dir.join("27_video_bar_top.png"));
        }

        // 28. Vertical control rail LEFT + LoopMode::One ("1" badge)
        {
            let mut left_cfg = cfg.clone();
            left_cfg.control_bar_pos = ControlBarPosition::Left;
            left_cfg.loop_mode = LoopMode::One;
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1280, 720, 1.0, SceneKind::VideoCity, left_cfg.ui_theme, left_cfg.glass_style);
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 254.0;
            pb.time_pos = 120.0;
            pb.volume = 85.0;
            let mut ui = UiState::default();
            ui.seek_hover = SeekHoverState { active: true, frac: 0.62, hover_x: 36.0, hover_y: 260.0, time_sec: 157.0, thumb: None };
            c.blit_glass_window(14.0, 134.0, 72.0, 500.0, 22.0, |ctx, w, h, _| {
                ctx.draw_video_vertical_capsule(w, h, &pb, &left_cfg, false, true, true, &mut ui);
            });
            c.save(&out_dir.join("28_video_bar_left_vertical.png"));
        }

        // 29. Vertical control rail RIGHT + LoopMode::All + thumbnail preview
        {
            let mut right_cfg = cfg.clone();
            right_cfg.control_bar_pos = ControlBarPosition::Right;
            right_cfg.loop_mode = LoopMode::All;
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1280, 720, 1.0, SceneKind::VideoCity, right_cfg.ui_theme, right_cfg.glass_style);
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 254.0;
            pb.time_pos = 72.0;
            pb.volume = 125.0;
            let mut ui = UiState::default();
            ui.seek_hover = SeekHoverState { active: true, frac: 0.44, hover_x: 36.0, hover_y: 210.0, time_sec: 112.0, thumb: thumb_img.clone() };
            c.blit_glass_window(1280.0 - 72.0 - 14.0, 134.0, 72.0, 500.0, 22.0, |ctx, w, h, _| {
                ctx.draw_video_vertical_capsule(w, h, &pb, &right_cfg, false, true, true, &mut ui);
            });
            if let Some(im) = thumb_img.as_ref() {
                let tw = im.width as f32 + 12.0;
                let th = im.height as f32 + 34.0;
                let mut tc = None;
                c.blit_glass_window(1280.0 - 72.0 - 14.0 - tw - 12.0, 134.0 + 210.0 - th * 0.5, tw, th, 14.0, |ctx, w, h, _| {
                    ctx.draw_thumb_preview_window(w, h, 112.0, Some(im), right_cfg.glass_style, &mut tc);
                });
            }
            c.save(&out_dir.join("29_video_bar_right_vertical.png"));
        }

        // 30. Audio mini-player with in-window "ミュート解除" toast, lively AGC waveform, & xx/xx badge
        {
            let mut a_cfg = cfg.clone();
            a_cfg.loop_mode = LoopMode::One;
            let bgra = generate_audio_canvas_bgra(516, 188, audio_meta.cover.as_ref(), a_cfg.ui_theme);
            let mut c = OffscreenCanvas::new_opaque_layer0(UiResources::new().unwrap(), 516, 188, 1.0, bgra, a_cfg.ui_theme, a_cfg.glass_style);
            let lay = compute_audio_layout(516.0, 188.0);
            let toast_txt = "ミュート解除";
            let tw_dip = (c.res.measure_text_width(toast_txt, &c.res.fmt_small) + 34.0).clamp(88.0, 320.0);
            let tr = compute_audio_toast_rect(516.0, 188.0, tw_dip, 1.0);
            let (pl_rect, info_rect, _) = compute_audio_top_buttons(&lay, "2 / 10", &c.res);
            let mut cards = vec![
                InWindowGlassCard { rect_dip: (lay.chrome_pill.x, lay.chrome_pill.y, lay.chrome_pill.w, lay.chrome_pill.h), params: make_card_gp(lay.chrome_pill.h * 0.5, a_cfg.ui_theme, a_cfg.glass_style, None) },
                InWindowGlassCard { rect_dip: (lay.dock_rect.x, lay.dock_rect.y, lay.dock_rect.w, lay.dock_rect.h), params: make_card_gp(lay.dock_radius, a_cfg.ui_theme, a_cfg.glass_style, None) },
                InWindowGlassCard { rect_dip: (tr.x, tr.y, tr.w, tr.h), params: make_card_gp(tr.h * 0.5, a_cfg.ui_theme, a_cfg.glass_style, None) },
            ];
            if let Some(r) = pl_rect {
                cards.push(InWindowGlassCard { rect_dip: (r.x, r.y, r.w, r.h), params: make_card_gp(r.h * 0.5, a_cfg.ui_theme, a_cfg.glass_style, None) });
            }
            if let Some(r) = info_rect {
                cards.push(InWindowGlassCard { rect_dip: (r.x, r.y, r.w, r.h), params: make_card_gp(r.h * 0.5, a_cfg.ui_theme, a_cfg.glass_style, None) });
            }
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 218.0;
            pb.time_pos = 74.0;
            let mut ui = UiState::default();
            c.render_opaque_with_cards(&cards, |ctx, w, h, cache| {
                ctx.draw_audio_mini_player(w, h, "sample_audio.mp3", "2 / 10", true, true, &pb, &audio_meta, &vis_live, &vis_live, &[0.0; VIS_WAVE_SAMPLES], &a_cfg, false, false, &mut ui, cache);
                ctx.with_pill_transform(tr, 0.0, 1.0, 1.0, |pctx| {
                    pctx.draw_audio_toast_pill(tr.w, tr.h, toast_txt, a_cfg.glass_style);
                });
            });
            c.save(&out_dir.join("30_audio_toast_and_playlist_pill.png"));
        }

        // 31. Floating Glass Folder Playlist Panel (sortable list)
        {
            use crate::playlist::PlaylistEntryMeta;
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 620, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let mut pl = Playlist::default();
            let sample_names = [
                "01_intro_opening_4k.mkv",
                "02_main_episode_長い日本語タイトル確認.mp4",
                "03_behind_the_scenes.mp4",
                "04_color_grade_test.mov",
                "05_ending_credits.mkv",
                "06_bonus_clip.webm",
                "07_raw_capture_01.mp4",
                "08_raw_capture_02.mp4",
                "09_raw_capture_03.mp4",
                "10_raw_capture_04.mp4",
                "11_raw_capture_05.mp4",
                "12_raw_capture_06.mp4",
            ];
            for (i, n) in sample_names.iter().enumerate() {
                pl.items.push(PathBuf::from(n));
                pl.meta.push(PlaylistEntryMeta {
                    path: PathBuf::from(n),
                    name: (*n).to_string(),
                    size: ((i + 1) * 1024 * 1024) as u64,
                    modified_unix: 1_700_000_000 + i as u64 * 60,
                    ext_lower: std::path::Path::new(n).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase(),
                });
            }
            pl.index = 1;
            let mut st = PlaylistPanelState::default();
            st.open = true;
            st.hovered = Some(HitId::PlaylistItem(2));
            let pos = pl.position_text();
            let pl_w = (c.res.measure_text_width_tabular(&pos, &c.res.fmt_small) + 32.0).clamp(64.0, 124.0);
            let chrome_x = 1120.0 - 188.0 - 14.0;
            let pl_btn_x = chrome_x - 8.0 - pl_w;
            let mut pl_hits = Vec::new();
            c.blit_glass_window_opts(pl_btn_x, 12.0, pl_w, 36.0, 18.0, 0, true, None, |ctx, w, h, _| {
                ctx.draw_top_playlist_pill(w, h, &pos, true, false, cfg.glass_style, &mut pl_hits);
            });
            let mut ch_hits = Vec::new();
            c.blit_glass_window_opts(chrome_x, 12.0, 188.0, 36.0, 18.0, 0, true, None, |ctx, w, h, _| {
                ctx.draw_top_chrome_pill(w, h, false, false, false, cfg.glass_style, None, &mut ch_hits);
            });
            c.blit_glass_window_opts(pl_btn_x + pl_w - 340.0, 56.0, 340.0, 420.0, 16.0, 2, false, None, |ctx, w, h, _| {
                ctx.draw_playlist_window(w, h, &pl, &cfg, &mut st);
            });
            c.save(&out_dir.join("31_playlist_panel_open.png"));
        }

        // 32. Settings Appearance tab scrolled showing コントロールの位置
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 680, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let mut st = SettingsState::default();
            st.open = true;
            st.tab = SettingsTab::Appearance;
            st.scroll_y = 999.0;
            st.scroll_target = 999.0;
            let sw = 640.0;
            let sh = 560.0;
            c.blit_glass_window_opts((1120.0 - sw) * 0.5, (680.0 - sh) * 0.5, sw, sh, 18.0, 3, false, None, |ctx, w, h, _| {
                ctx.draw_settings_window(w, h, &cfg, cfg_path, &mut st);
            });
            c.save(&out_dir.join("32_settings_appearance_pos.png"));
        }

        // 33. UltraClear (4th transparency tier) Liquid Glass video overlay
        {
            let mut uc_cfg = cfg.clone();
            uc_cfg.glass_style = GlassStyle::UltraClear;
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1280, 720, 1.0, SceneKind::VideoCity, uc_cfg.ui_theme, uc_cfg.glass_style);
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 254.0;
            pb.time_pos = 102.0;
            let mut ui = UiState::default();
            c.blit_glass_window(14.0, 12.0, 360.0, 36.0, 18.0, |ctx, w, h, _| {
                ctx.draw_top_title_pill(w, h, "ultraclear_glass_sample.mkv", "1 / 4", uc_cfg.glass_style);
            });
            c.blit_glass_window((1280.0 - 940.0) * 0.5, 720.0 - 76.0 - 18.0, 940.0, 76.0, 22.0, |ctx, w, h, _| {
                ctx.draw_video_bottom_capsule(w, h, &pb, &uc_cfg, false, true, true, &mut ui);
            });
            c.save(&out_dir.join("33_glass_ultraclear_video.png"));
        }

        // 34. WYSIWYG seekbar editor with 8 hidden items (verifies multi-row hidden tray wrapping)
        {
            let mut tray_cfg = cfg.clone();
            for (i, slot) in tray_cfg.control_bar_items.iter_mut().enumerate() {
                if i < 8 {
                    slot.visible = false;
                }
            }
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 680, 1.0, SceneKind::VideoCity, tray_cfg.ui_theme, tray_cfg.glass_style);
            let mut st = SettingsState::default();
            st.open = true;
            st.tab = SettingsTab::Appearance;
            st.scroll_y = 9999.0;
            st.scroll_target = 9999.0;
            let sw = 640.0;
            let sh = 560.0;
            c.blit_glass_window_opts((1120.0 - sw) * 0.5, (680.0 - sh) * 0.5, sw, sh, 18.0, 3, false, None, |ctx, w, h, _| {
                ctx.draw_settings_window(w, h, &tray_cfg, cfg_path, &mut st);
            });
            assert_eq!(st.cbar_tray_items.len(), 8, "all 8 hidden items must be laid out in multi-row tray");
            c.save(&out_dir.join("34_settings_wysiwyg_seekbar_multiline.png"));
        }

        // 35. Dual keybinds UI (default primary + secondary keys)
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 680, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let mut st = SettingsState::default();
            st.open = true;
            st.tab = SettingsTab::Keybinds;
            st.scroll_y = 180.0;
            st.scroll_target = 180.0;
            let sw = 640.0;
            let sh = 560.0;
            c.blit_glass_window_opts((1120.0 - sw) * 0.5, (680.0 - sh) * 0.5, sw, sh, 18.0, 3, false, None, |ctx, w, h, _| {
                ctx.draw_settings_window(w, h, &cfg, cfg_path, &mut st);
            });
            c.save(&out_dir.join("35_settings_dual_keybinds.png"));
        }

        // 36. English UI Settings (General tab showing SMTC, Single Instance, Export/Import)
        {
            let mut en_cfg = cfg.clone();
            en_cfg.ui_language = UiLanguage::English;
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 680, 1.0, SceneKind::VideoCity, en_cfg.ui_theme, en_cfg.glass_style);
            let mut st = SettingsState::default();
            st.open = true;
            st.tab = SettingsTab::AppsAndFiles;
            st.scroll_y = 260.0;
            st.scroll_target = 260.0;
            let sw = 640.0;
            let sh = 560.0;
            c.blit_glass_window_opts((1120.0 - sw) * 0.5, (680.0 - sh) * 0.5, sw, sh, 18.0, 3, false, None, |ctx, w, h, _| {
                ctx.draw_settings_window(w, h, &en_cfg, cfg_path, &mut st);
            });
            c.save(&out_dir.join("36_settings_english_ui.png"));
        }

        // 37. Image viewer bottom bar with Rotate, Flip, Copy, and active Slideshow
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 630, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.is_still_image = true;
            pb.video_w = 3840;
            pb.video_h = 2160;
            pb.user_rotate = 90;
            pb.rotate = 90;
            pb.flip_h = true;
            let mut ui = UiState::default();
            c.blit_glass_window((1120.0 - 580.0) * 0.5, 630.0 - 46.0 - 16.0, 580.0, 46.0, 23.0, |ctx, w, h, _| {
                ctx.draw_image_bottom_capsule(w, h, &pb, cfg.glass_style, false, true, true, true, &mut ui);
            });
            c.save(&out_dir.join("37_image_bar_tools.png"));
        }

        // 38. Settings -> General tab showing Updates section with available v0.3.0 update
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 680, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let mut st = SettingsState::default();
            st.open = true;
            st.tab = SettingsTab::AppsAndFiles;
            st.scroll_y = 320.0;
            st.scroll_target = 320.0;
            st.update_status = UpdateStatus::Available {
                info: crate::updater::UpdateInfo {
                    version: "0.3.0".into(),
                    tag: "v0.3.0".into(),
                    release_url: "https://github.com/menzukuri4762/SimplePlayer/releases/tag/v0.3.0".into(),
                    download_url: "https://github.com/menzukuri4762/SimplePlayer/releases/download/v0.3.0/simpleplayer.exe".into(),
                    asset_name: "simpleplayer.exe".into(),
                    expected_sha256: "0".repeat(64),
                    asset_size: 2_380_000,
                    kind: crate::updater::UpdateKind::PortableExeOnly,
                    manifest: None,
                },
                manual: true,
            };
            let sw = 640.0;
            let sh = 560.0;
            c.blit_glass_window_opts((1120.0 - sw) * 0.5, (680.0 - sh) * 0.5, sw, sh, 18.0, 3, false, None, |ctx, w, h, _| {
                ctx.draw_settings_window(w, h, &cfg, cfg_path, &mut st);
            });
            c.save(&out_dir.join("38_settings_updates.png"));
        }

        // 39. Subtle floating update notification pill over video scene
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 630, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let upd_status = UpdateStatus::Available {
                info: crate::updater::UpdateInfo {
                    version: "0.3.0".into(),
                    tag: "v0.3.0".into(),
                    release_url: "https://github.com/menzukuri4762/SimplePlayer/releases/tag/v0.3.0".into(),
                    download_url: "https://github.com/menzukuri4762/SimplePlayer/releases/download/v0.3.0/simpleplayer.exe".into(),
                    asset_name: "simpleplayer.exe".into(),
                    expected_sha256: "0".repeat(64),
                    asset_size: 2_380_000,
                    kind: crate::updater::UpdateKind::PortableExeOnly,
                    manifest: None,
                },
                manual: false,
            };
            let br = DrawCtx::compute_update_banner_rect(1120.0, 630.0, false, ControlBarPosition::Bottom, true);
            let mut banner_hits = Vec::new();
            c.blit_glass_window(14.0, 12.0, 260.0, 36.0, 18.0, |ctx, w, h, _| {
                ctx.draw_top_title_pill(w, h, "Never Gonna Give You Up.mp4", "", cfg.glass_style);
            });
            c.blit_glass_window(1120.0 - 188.0 - 14.0, 12.0, 188.0, 36.0, 18.0, |ctx, w, h, _| {
                let mut ch = Vec::new();
                ctx.draw_top_chrome_pill(w, h, false, false, false, cfg.glass_style, None, &mut ch);
            });
            c.blit_glass_window(br.x, br.y, br.w, br.h, br.h * 0.5, |ctx, w, h, _| {
                ctx.draw_update_banner_pill(w, h, &upd_status, cfg.ui_language, cfg.glass_style, None, &mut banner_hits);
            });
            c.save(&out_dir.join("39_update_banner_subtle.png"));
        }

        // 40. Minimum Audio mode (516x188) with long Japanese title — verifies full-width title below top bar!
        {
            let long_meta = AudioMeta {
                title: "とても長い日本語の楽曲タイトルでもしっかり表示されることを確認するテスト".into(),
                artist: "アーティスト名".into(),
                album: "アルバム名".into(),
                cover: audio_meta.cover.clone(),
                ..Default::default()
            };
            let bgra = generate_audio_canvas_bgra(516, 188, long_meta.cover.as_ref(), cfg.ui_theme);
            let mut c = OffscreenCanvas::new_opaque_layer0(UiResources::new().unwrap(), 516, 188, 1.0, bgra, cfg.ui_theme, cfg.glass_style);
            let lay = compute_audio_layout(516.0, 188.0);
            let (pl_rect, info_rect, _) = compute_audio_top_buttons(&lay, "12 / 99", &c.res);
            let mut cards = vec![
                InWindowGlassCard { rect_dip: (lay.chrome_pill.x, lay.chrome_pill.y, lay.chrome_pill.w, lay.chrome_pill.h), params: make_card_gp(lay.chrome_pill.h * 0.5, cfg.ui_theme, cfg.glass_style, None) },
                InWindowGlassCard { rect_dip: (lay.dock_rect.x, lay.dock_rect.y, lay.dock_rect.w, lay.dock_rect.h), params: make_card_gp(lay.dock_radius, cfg.ui_theme, cfg.glass_style, None) },
            ];
            if let Some(r) = pl_rect {
                cards.push(InWindowGlassCard { rect_dip: (r.x, r.y, r.w, r.h), params: make_card_gp(r.h * 0.5, cfg.ui_theme, cfg.glass_style, None) });
            }
            if let Some(r) = info_rect {
                cards.push(InWindowGlassCard { rect_dip: (r.x, r.y, r.w, r.h), params: make_card_gp(r.h * 0.5, cfg.ui_theme, cfg.glass_style, None) });
            }
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 240.0;
            pb.time_pos = 88.0;
            let mut ui = UiState::default();
            c.render_opaque_with_cards(&cards, |ctx, w, h, cache| {
                ctx.draw_audio_mini_player(w, h, "long_track.flac", "12 / 99", true, true, &pb, &long_meta, &vis_live, &vis_live, &[0.0; VIS_WAVE_SAMPLES], &cfg, false, false, &mut ui, cache);
            });
            c.save(&out_dir.join("40_audio_min_516x188_long_title.png"));
        }

        // 41. Medium Audio mode (660x260) — verifies smooth intermediate scaling
        {
            let bgra = generate_audio_canvas_bgra(660, 260, audio_meta.cover.as_ref(), cfg.ui_theme);
            let mut c = OffscreenCanvas::new_opaque_layer0(UiResources::new().unwrap(), 660, 260, 1.0, bgra, cfg.ui_theme, cfg.glass_style);
            let lay = compute_audio_layout(660.0, 260.0);
            let (pl_rect, info_rect, _) = compute_audio_top_buttons(&lay, "2 / 10", &c.res);
            let mut cards = vec![
                InWindowGlassCard { rect_dip: (lay.chrome_pill.x, lay.chrome_pill.y, lay.chrome_pill.w, lay.chrome_pill.h), params: make_card_gp(lay.chrome_pill.h * 0.5, cfg.ui_theme, cfg.glass_style, None) },
                InWindowGlassCard { rect_dip: (lay.dock_rect.x, lay.dock_rect.y, lay.dock_rect.w, lay.dock_rect.h), params: make_card_gp(lay.dock_radius, cfg.ui_theme, cfg.glass_style, None) },
            ];
            if let Some(r) = pl_rect {
                cards.push(InWindowGlassCard { rect_dip: (r.x, r.y, r.w, r.h), params: make_card_gp(r.h * 0.5, cfg.ui_theme, cfg.glass_style, None) });
            }
            if let Some(r) = info_rect {
                cards.push(InWindowGlassCard { rect_dip: (r.x, r.y, r.w, r.h), params: make_card_gp(r.h * 0.5, cfg.ui_theme, cfg.glass_style, None) });
            }
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 218.0;
            pb.time_pos = 74.0;
            let mut ui = UiState::default();
            c.render_opaque_with_cards(&cards, |ctx, w, h, cache| {
                ctx.draw_audio_mini_player(w, h, "sample_audio.flac", "2 / 10", true, true, &pb, &audio_meta, &vis_live, &vis_live, &[0.0; VIS_WAVE_SAMPLES], &cfg, false, false, &mut ui, cache);
            });
            c.save(&out_dir.join("41_audio_medium_660x260.png"));
        }

        // 42. Settings Audio tab (scrolled to bottom showing Volume + Visualizer)
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 680, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let mut a_cfg = cfg.clone();
            a_cfg.eq_preset = EqPreset::Vocal;
            let mut st = SettingsState::default();
            st.open = true;
            st.tab = SettingsTab::Audio;
            st.scroll_y = 999.0;
            st.scroll_target = 999.0;
            let sw = 640.0;
            let sh = 560.0;
            c.blit_glass_window_opts((1120.0 - sw) * 0.5, (680.0 - sh) * 0.5, sw, sh, 18.0, 3, false, None, |ctx, w, h, _| {
                ctx.draw_settings_window(w, h, &a_cfg, cfg_path, &mut st);
            });
            c.save(&out_dir.join("42_settings_audio_scrolled.png"));
        }

        // 43. English Media Info window
        {
            let mut en_cfg = cfg.clone();
            en_cfg.ui_language = UiLanguage::English;
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 600, 560, 1.0, SceneKind::VideoCity, en_cfg.ui_theme, en_cfg.glass_style);
            let mut ist = MediaInfoPanelState::default();
            ist.open = true;
            ist.snapshot = MediaInfoSnapshot {
                headline: "lossless_master.flac".into(),
                subtitle: "FLAC · 96kHz · 24-bit · 2ch".into(),
                sections: vec![
                    MediaInfoSection {
                        title: "File".into(),
                        rows: vec![
                            MediaInfoRow { label: "File Name".into(), value: "lossless_master.flac".into() },
                            MediaInfoRow { label: "Container".into(), value: "FLAC".into() },
                            MediaInfoRow { label: "Duration".into(), value: "04:12.5".into() },
                        ],
                    },
                    MediaInfoSection {
                        title: "Audio".into(),
                        rows: vec![
                            MediaInfoRow { label: "Audio Codec".into(), value: "FLAC".into() },
                            MediaInfoRow { label: "Sample Rate".into(), value: "96 kHz (96000 Hz)".into() },
                            MediaInfoRow { label: "Bit Depth / Format".into(), value: "24-bit (Output: 32-bit Float)".into() },
                            MediaInfoRow { label: "Channels".into(), value: "2ch (Stereo)".into() },
                        ],
                    },
                ],
            };
            c.blit_glass_window_opts(90.0, 40.0, 420.0, 480.0, 16.0, 2, false, None, |ctx, w, h, _| {
                ctx.draw_info_window(w, h, &en_cfg, &mut ist);
            });
            c.save(&out_dir.join("43_media_info_english.png"));
        }

        // 50-52. v0.4.2 Multi-size Audio layouts (verifies exact center/edge & seekbar/volume alignment!)
        for &(aw, ah, fname) in &[
            (620u32, 440u32, "50_audio_expanded_620x440.png"),
            (960u32, 620u32, "51_audio_expanded_960x620.png"),
            (880u32, 220u32, "52_audio_wide_compact_880x220.png"),
        ] {
            let bgra = generate_audio_canvas_bgra(aw, ah, audio_meta.cover.as_ref(), cfg.ui_theme);
            let mut c = OffscreenCanvas::new_opaque_layer0(UiResources::new().unwrap(), aw as usize, ah as usize, 1.0, bgra, cfg.ui_theme, cfg.glass_style);
            let lay = compute_audio_layout(aw as f32, ah as f32);
            let (pl_rect, info_rect, _) = compute_audio_top_buttons(&lay, "2 / 10", &c.res);
            let mut cards = vec![
                InWindowGlassCard { rect_dip: (lay.chrome_pill.x, lay.chrome_pill.y, lay.chrome_pill.w, lay.chrome_pill.h), params: make_card_gp(lay.chrome_pill.h * 0.5, cfg.ui_theme, cfg.glass_style, None) },
                InWindowGlassCard { rect_dip: (lay.dock_rect.x, lay.dock_rect.y, lay.dock_rect.w, lay.dock_rect.h), params: make_card_gp(lay.dock_radius, cfg.ui_theme, cfg.glass_style, None) },
            ];
            if let Some(r) = pl_rect {
                cards.push(InWindowGlassCard { rect_dip: (r.x, r.y, r.w, r.h), params: make_card_gp(r.h * 0.5, cfg.ui_theme, cfg.glass_style, None) });
            }
            if let Some(r) = info_rect {
                cards.push(InWindowGlassCard { rect_dip: (r.x, r.y, r.w, r.h), params: make_card_gp(r.h * 0.5, cfg.ui_theme, cfg.glass_style, None) });
            }
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 218.0;
            pb.time_pos = 74.0;
            pb.volume = 100.0;
            let mut ui = UiState::default();
            c.render_opaque_with_cards(&cards, |ctx, w, h, cache| {
                ctx.draw_audio_mini_player(w, h, "sample_audio.flac", "2 / 10", true, true, &pb, &audio_meta, &vis_live, &vis_live, &[0.0; VIS_WAVE_SAMPLES], &cfg, false, false, &mut ui, cache);
            });
            c.save(&out_dir.join(fname));
        }

        // 53. Empty screen with UiTheme::Solid + EmptyBgStyle::AnimatedGradient (verifies Layer 0 shows through!)
        {
            let mut solid_cfg = cfg.clone();
            solid_cfg.ui_theme = UiTheme::Solid;
            solid_cfg.empty_bg = EmptyBgStyle::AnimatedGradient;
            let mut c = OffscreenCanvas::new_opaque_layer0(
                UiResources::new().unwrap(),
                960,
                540,
                1.0,
                generate_empty_canvas_bgra(960, 540, UiTheme::LiquidGlass),
                UiTheme::Solid,
                solid_cfg.glass_style,
            );
            assert!(c.res.render_empty_bg_to_canvas(640, 360, 2.4, EmptyBgStyle::AnimatedGradient, UiTheme::Solid));
            let mut hits = Vec::new();
            c.render_opaque_with_cards(&[], |ctx, w, h, _| {
                ctx.draw_empty_window(w, h, false, &solid_cfg, None, &mut hits);
            });
            c.save(&out_dir.join("53_empty_solid_animated_bg.png"));
        }

        // 54. Video overlay with PiP chrome button + Seek Ripple (+20s) + Hold-2.0x badge + Fine-scrub 1/2x
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 1120, 630, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let mut pb = PlaybackState::default();
            pb.loaded = true;
            pb.duration = 600.0;
            pb.time_pos = 210.0;
            pb.volume = 100.0;
            let mut ui = UiState::default();
            ui.dragging_seek = true;
            ui.fine_scrub_scale = 0.5;
            ui.pip_active = true;
            let chrome_w = top_chrome_pill_width(true);
            c.blit_glass_window(14.0, 12.0, 280.0, 36.0, 18.0, |ctx, w, h, _| {
                ctx.draw_top_title_pill(w, h, "cinema_demo_4k.mkv", "1 / 4", cfg.glass_style);
            });
            c.blit_glass_window(1120.0 - chrome_w - 14.0, 12.0, chrome_w, 36.0, 18.0, |ctx, w, h, _| {
                let mut ch = Vec::new();
                ctx.draw_top_chrome_pill_ex(w, h, Some(true), false, false, false, cfg.glass_style, None, &mut ch);
            });
            let bar_r = RectF::new((1120.0 - 920.0) * 0.5, 630.0 - 76.0 - 16.0, 920.0, 76.0);
            c.blit_glass_window(bar_r.x, bar_r.y, bar_r.w, bar_r.h, 22.0, |ctx, w, h, _| {
                ctx.draw_video_bottom_capsule(w, h, &pb, &cfg, false, true, true, &mut ui);
            });
            ui.seek_bar_rect.x += bar_r.x;
            ui.seek_bar_rect.y += bar_r.y;
            // Composite seek ripple, hold-speed pill & floating fine-scrub badge outside the bar
            let rip = SeekRippleState {
                side: 1,
                acc_sec: 20,
                expires_at: std::time::Instant::now() + std::time::Duration::from_secs(1),
            };
            let frac = (pb.time_pos / pb.duration) as f32;
            c.composite_d2d_overlay(|ctx, w, h| {
                ctx.draw_seek_ripple_overlay(w, h, &rip, 0.32);
                ctx.draw_hold_speed_badge(w, 58.0, 2.0, 1.0);
                ctx.draw_fine_scrub_badge(bar_r, ui.seek_bar_rect, frac, ui.fine_scrub_scale, ControlBarPosition::Bottom, w, h);
            });
            c.save(&out_dir.join("54_video_pip_ripple_hold2x.png"));
        }

        // 55. Playlist panel with incremental search bar active & filtered results
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 600, 560, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let mut pl = Playlist::default();
            pl.items = vec![
                std::path::PathBuf::from("01_Opening_Theme.flac"),
                std::path::PathBuf::from("02_Midnight_Jazz.flac"),
                std::path::PathBuf::from("03_Jazz_Reprise.flac"),
                std::path::PathBuf::from("04_Closing_Credits.flac"),
            ];
            pl.index = 1;
            let mut pst = PlaylistPanelState::default();
            pst.open = true;
            pst.search_query = "jazz".into();
            pst.search_focused = true;
            c.blit_glass_window_opts(130.0, 60.0, 340.0, 420.0, 16.0, 2, false, None, |ctx, w, h, _| {
                ctx.draw_playlist_window(w, h, &pl, &cfg, &mut pst);
            });
            c.save(&out_dir.join("55_playlist_incremental_search.png"));
        }

        unsafe { CoUninitialize(); }
    }

    #[test]
    fn audio_responsive_layout_preserves_wide_title_and_zero_overlap() {
        unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
        let res_probe = UiResources::new().expect("UiResources");
        for &(w, h) in &[
            (516.0_f32, 188.0_f32),
            (600.0, 220.0),
            (660.0, 260.0),
            (720.0, 260.0),
            (750.0, 260.0),
            (880.0, 220.0),
            (560.0, 340.0),
            (620.0, 440.0),
            (800.0, 480.0),
            (960.0, 620.0),
            (1180.0, 380.0),
            (1920.0, 1080.0),
        ] {
            let lay = compute_audio_layout(w, h);
            let (_, _, top_right_edge) = compute_audio_top_buttons(&lay, "12 / 99", &res_probe);
            assert!(lay.dock_rect.bottom() <= h + 0.5, "dock bottom overflow at {}x{}", w, h);
            assert!(lay.vis_rect.bottom() <= lay.dock_rect.y + 0.5, "vis overlaps dock at {}x{}", w, h);
            if !lay.expanded {
                let outer_pad = if h < 215.0 { 12.0_f32 } else { 14.0_f32 };
                assert!((lay.art_rect.x - outer_pad).abs() < 0.01, "art left pad mismatch at {}x{}", w, h);
                assert!(((w - lay.chrome_pill.right()) - outer_pad).abs() < 0.01, "chrome right pad mismatch at {}x{}", w, h);
                assert!((lay.chrome_pill.y - outer_pad).abs() < 0.01, "chrome top pad mismatch at {}x{}", w, h);
                assert!((lay.dock_rect.x - lay.col_x).abs() < 0.01, "dock left edge must align to col_x at {}x{}", w, h);
                assert!(((w - lay.dock_rect.right()) - outer_pad).abs() < 0.01, "dock right edge must align to outer_pad at {}x{}", w, h);
                assert!(((h - lay.dock_rect.bottom()) - outer_pad).abs() < 0.01, "dock bottom edge must align to outer_pad at {}x{}", w, h);
                assert!((lay.vis_rect.x - lay.col_x).abs() < 0.01 && (lay.vis_rect.right() - lay.dock_rect.right()).abs() < 0.01, "vis edges must align to column at {}x{}", w, h);
                assert!(lay.col_w >= 260.0, "right column should stay generous at {}x{}: {}", w, h, lay.col_w);
                if w < 740.0 {
                    assert!(lay.stacked_header, "narrow compact audio must stack title below top pills at {}x{}", w, h);
                    assert!(lay.title_y >= lay.chrome_pill.bottom(), "stacked title must clear chrome pill at {}x{}", w, h);
                } else {
                    let title_w = (top_right_edge - lay.col_x).max(40.0).min(lay.col_w);
                    assert!(
                        lay.col_x + title_w <= top_right_edge + 0.01 && title_w >= 140.0,
                        "unstacked title ({}..{}) must stay clear of top pills ({}) at {}x{}",
                        lay.col_x,
                        lay.col_x + title_w,
                        top_right_edge,
                        w,
                        h
                    );
                }
                assert!(lay.sub_y >= lay.title_y + 18.0, "subtitle must not overlap title at {}x{}", w, h);
                assert!(lay.vis_rect.y >= lay.sub_y + 16.0, "visualizer must not overlap subtitle at {}x{}", w, h);
            } else {
                // Expanded mode: strict center symmetry & exact alignment of vis_rect with dock inner seekbar edges
                assert!(((lay.dock_rect.x + lay.dock_rect.right()) * 0.5 - w * 0.5).abs() < 0.1, "dock must be centered at {}x{}", w, h);
                assert!(((lay.art_rect.x + lay.art_rect.right()) * 0.5 - w * 0.5).abs() < 0.1, "art must be centered at {}x{}", w, h);
                assert!((lay.vis_rect.x - (lay.dock_rect.x + 16.0)).abs() < 0.1, "vis left must match seekbar left at {}x{}", w, h);
                assert!((lay.vis_rect.right() - (lay.dock_rect.right() - 16.0)).abs() < 0.1, "vis right must match seekbar right at {}x{}", w, h);
                assert!(lay.art_rect.y >= lay.chrome_pill.bottom(), "expanded art must clear chrome pill at {}x{}", w, h);
                assert!(lay.sub_y + 18.0 <= lay.vis_rect.y + 1.0, "expanded meta must clear vis at {}x{}", w, h);
            }
            // Verify both short and long Audio toasts never overlap transport dock
            for &tw in &[110.0_f32, 260.0, 320.0] {
                let tr = compute_audio_toast_rect(w, h, tw, 1.0);
                assert!(
                    tr.intersect(lay.dock_rect).is_none(),
                    "Audio toast (tw={}) must not overlap dock at {}x{}: toast={:?} dock={:?}",
                    tw,
                    w,
                    h,
                    tr,
                    lay.dock_rect
                );
                assert!(tr.x >= 0.0 && tr.right() <= w + 0.5, "Audio toast out of horizontal bounds at {}x{}", w, h);
            }
        }

        // Verify seek ripple never panics even on extremely narrow canvas widths (120..265 DIP)
        let mut narrow = OffscreenCanvas::new(UiResources::new().unwrap(), 160, 120, 1.0, SceneKind::VideoCity, UiTheme::Solid, GlassStyle::Standard);
        for side in [-1i8, 1i8] {
            let rip = SeekRippleState {
                side,
                acc_sec: side as i32 * 10,
                expires_at: std::time::Instant::now() + std::time::Duration::from_secs(1),
            };
            narrow.composite_d2d_overlay(|ctx, w, h| {
                ctx.draw_seek_ripple_overlay(w, h, &rip, 0.4);
            });
        }
        unsafe { CoUninitialize(); }
    }

    #[test]
    fn seekbar_and_control_row_edges_align_strictly() {
        unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
        let cfg = AppConfig::default();
        let mut pb = PlaybackState::default();
        pb.loaded = true;
        pb.duration = 200.0;
        pb.time_pos = 50.0;
        pb.volume = 100.0;

        // 1. Video bottom bar (920px wide, default layout: Time left, Fullscreen right)
        {
            let mut c = OffscreenCanvas::new(UiResources::new().unwrap(), 960, 120, 1.0, SceneKind::VideoCity, cfg.ui_theme, cfg.glass_style);
            let mut ui = UiState::default();
            c.blit_glass_window(20.0, 20.0, 920.0, 76.0, 22.0, |ctx, w, h, _| {
                ctx.draw_video_bottom_capsule(w, h, &pb, &cfg, false, true, true, &mut ui);
            });
            let fs_hit = ui.hits_bottom.iter().find(|hb| hb.id == HitId::BtnFullscreen).expect("fs hit");
            assert!((ui.seek_bar_rect.x - 18.0).abs() < 0.01);
            assert!((ui.seek_bar_rect.right() - (920.0 - 18.0)).abs() < 0.01);
            assert!(
                (fs_hit.rect.right() - ui.seek_bar_rect.right()).abs() < 0.5,
                "Video rightmost control ({}) must align with seekbar right ({})",
                fs_hit.rect.right(),
                ui.seek_bar_rect.right()
            );
        }

        // 2. Audio compact dock (516x188, default layout: Volume slider is rightmost item with % hidden)
        {
            let bgra = generate_audio_canvas_bgra(516, 188, None, cfg.ui_theme);
            let mut c = OffscreenCanvas::new_opaque_layer0(UiResources::new().unwrap(), 516, 188, 1.0, bgra, cfg.ui_theme, cfg.glass_style);
            let mut ui = UiState::default();
            let meta = AudioMeta::default();
            c.render_opaque_with_cards(&[], |ctx, w, h, cache| {
                ctx.draw_audio_mini_player(w, h, "a.flac", "", true, true, &pb, &meta, &[0.0; VIS_BAR_COUNT], &[0.0; VIS_BAR_COUNT], &[0.0; VIS_WAVE_SAMPLES], &cfg, false, false, &mut ui, cache);
            });
            assert!(
                (ui.volume_bar_rect.right() - ui.seek_bar_rect.right()).abs() < 0.5,
                "Audio compact volume slider right ({}) must align pixel-for-pixel with seekbar right ({})",
                ui.volume_bar_rect.right(),
                ui.seek_bar_rect.right()
            );
        }
        unsafe { CoUninitialize(); }
    }

    #[test]
    fn layout_3zone_horizontal_never_overlaps_when_crowded() {
        let mut slots = AppConfig::default().control_bar_items;
        for s in &mut slots {
            s.visible = true;
        }
        // Simulate WYSIWYG preview width with drop_order = &[] and all 12 items visible
        let placed = DrawCtx::layout_3zone_horizontal(
            &slots,
            12.0,
            420.0,
            4.0,
            |item| match item {
                ControlBarItem::PlayPause => 34.0,
                ControlBarItem::Time => 44.0,
                ControlBarItem::Speed => 36.0,
                ControlBarItem::Volume => 46.0,
                _ => 28.0,
            },
            &[],
            false,
        );
        assert_eq!(placed.len(), slots.len());
        let mut sorted: Vec<(f32, f32)> = placed.iter().map(|&(_, _, _, x, w)| (x, x + w)).collect();
        sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
        for pair in sorted.windows(2) {
            assert!(
                pair[0].1 <= pair[1].0 + 0.01,
                "overlapping items detected: {:?} vs {:?}",
                pair[0],
                pair[1]
            );
        }
        assert!(sorted.first().unwrap().0 >= 11.99);
        assert!(sorted.last().unwrap().1 <= 432.05);
    }

    #[test]
    fn waveform_renders_visible_pixels_without_nan() {
        unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
        let res = UiResources::new().expect("UiResources");
        let bgra = generate_audio_canvas_bgra(800, 460, None, UiTheme::Solid);
        let mut c = OffscreenCanvas::new_opaque_layer0(res, 800, 460, 1.0, bgra, UiTheme::Solid, GlassStyle::Clear);
        let lay = compute_audio_layout(800.0, 460.0);
        let mut cfg = AppConfig::default();
        cfg.ui_theme = UiTheme::Solid;
        cfg.audio_visualizer = true;
        cfg.audio_vis_style = AudioVisStyle::Waveform;
        let mut wave = [0.0f32; VIS_WAVE_SAMPLES];
        for i in 0..VIS_WAVE_SAMPLES {
            wave[i] = (i as f32 / VIS_WAVE_SAMPLES as f32 * std::f32::consts::TAU * 3.0).sin() * 0.85;
        }
        let mut pb = PlaybackState::default();
        pb.loaded = true;
        pb.duration = 120.0;
        pb.time_pos = 10.0;
        let meta = AudioMeta { title: "WaveTest".into(), ..Default::default() };
        let mut ui = UiState::default();
        let z = [0.0f32; VIS_BAR_COUNT];
        c.render_opaque_with_cards(&[], |ctx, w, h, cache| {
            ctx.draw_audio_mini_player(w, h, "wave.wav", "", false, false, &pb, &meta, &z, &z, &wave, &cfg, false, false, &mut ui, cache);
        });
        // Check that bright waveform pixels actually appear inside lay.vis_rect
        let x0 = (lay.vis_rect.x + 20.0) as usize;
        let x1 = (lay.vis_rect.right() - 20.0) as usize;
        let y0 = (lay.vis_rect.y + 2.0) as usize;
        let y1 = (lay.vis_rect.bottom() - 2.0) as usize;
        let mut bright_px = 0usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let off = (y * 800 + x) * 4;
                // Solid theme draws cyan-ice curve: rgba(0.68, 0.88, 1.0, 0.96) -> check G & B channels
                if c.out[off + 1] > 160 && c.out[off + 2] > 180 {
                    bright_px += 1;
                }
            }
        }
        assert!(bright_px > 100, "Waveform must render bright visible curve pixels, got {}", bright_px);
        unsafe { CoUninitialize(); }
    }

    #[test]
    fn vertical_and_audio_bars_respect_custom_control_bar_layout() {
        unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
        let res = UiResources::new().expect("UiResources");
        let mut cfg = AppConfig::default();
        cfg.ui_theme = UiTheme::Solid;
        cfg.control_bar_items = vec![
            ControlBarSlot { item: ControlBarItem::Fullscreen, visible: true, zone: ControlBarZone::Left },
            ControlBarSlot { item: ControlBarItem::Loop, visible: true, zone: ControlBarZone::Left },
            ControlBarSlot { item: ControlBarItem::PlayPause, visible: true, zone: ControlBarZone::Center },
            ControlBarSlot { item: ControlBarItem::Time, visible: true, zone: ControlBarZone::Center },
            ControlBarSlot { item: ControlBarItem::Prev, visible: true, zone: ControlBarZone::Center },
            ControlBarSlot { item: ControlBarItem::SeekBack, visible: true, zone: ControlBarZone::Center },
            ControlBarSlot { item: ControlBarItem::SeekForward, visible: true, zone: ControlBarZone::Center },
            ControlBarSlot { item: ControlBarItem::Next, visible: true, zone: ControlBarZone::Center },
            ControlBarSlot { item: ControlBarItem::Shuffle, visible: true, zone: ControlBarZone::Right },
            ControlBarSlot { item: ControlBarItem::Speed, visible: true, zone: ControlBarZone::Right },
            ControlBarSlot { item: ControlBarItem::Mute, visible: true, zone: ControlBarZone::Right },
            ControlBarSlot { item: ControlBarItem::Volume, visible: false, zone: ControlBarZone::Right },
        ];
        cfg.audio_control_bar_items = cfg.control_bar_items.clone();
        let mut pb = PlaybackState::default();
        pb.loaded = true;
        pb.duration = 120.0;
        pb.time_pos = 15.0;

        // 1. Vertical Left/Right capsule
        let bg_v = vec![20u8; 72 * 600 * 4];
        let mut cv = OffscreenCanvas::new_opaque_layer0(res, 72, 600, 1.0, bg_v, UiTheme::Solid, GlassStyle::Standard);
        let mut ui_v = UiState::default();
        cv.render_opaque_with_cards(&[], |ctx, w, h, _| {
            ctx.draw_video_vertical_capsule(w, h, &pb, &cfg, false, true, true, &mut ui_v);
        });
        let find_y = |id: HitId| ui_v.hits_bottom.iter().find(|hb| hb.id == id).map(|hb| hb.rect.y);
        let vy_fs = find_y(HitId::BtnFullscreen).expect("vertical BtnFullscreen");
        let vy_loop = find_y(HitId::BtnLoop).expect("vertical BtnLoop");
        let vy_play = find_y(HitId::BtnPlayPause).expect("vertical BtnPlayPause");
        assert!(vy_fs < vy_loop && vy_loop < vy_play, "vertical order wrong: fs={} loop={} play={}", vy_fs, vy_loop, vy_play);
        assert!(find_y(HitId::VolumeBar).is_none(), "vertical VolumeBar must be hidden");
        assert_eq!(ui_v.volume_bar_rect.w, 0.0);

        // 2. Audio mode dock (custom order)
        let bg_a = generate_audio_canvas_bgra(800, 460, None, UiTheme::Solid);
        let mut ca = OffscreenCanvas::new_opaque_layer0(UiResources::new().expect("UiResources"), 800, 460, 1.0, bg_a, UiTheme::Solid, GlassStyle::Standard);
        let mut ui_a = UiState::default();
        let meta = AudioMeta { title: "OrderTest".into(), ..Default::default() };
        let z = [0.0f32; VIS_BAR_COUNT];
        let wv = [0.0f32; VIS_WAVE_SAMPLES];
        ca.render_opaque_with_cards(&[], |ctx, w, h, cache| {
            ctx.draw_audio_mini_player(w, h, "order.flac", "", true, true, &pb, &meta, &z, &z, &wv, &cfg, false, false, &mut ui_a, cache);
        });
        let find_x = |id: HitId| ui_a.hits_main.iter().find(|hb| hb.id == id).map(|hb| hb.rect.x);
        let ax_fs = find_x(HitId::BtnFullscreen).expect("audio BtnFullscreen");
        let ax_loop = find_x(HitId::BtnLoop).expect("audio BtnLoop");
        let ax_play = find_x(HitId::BtnPlayPause).expect("audio BtnPlayPause");
        assert!(ax_fs < ax_loop && ax_loop < ax_play, "audio order wrong: fs={} loop={} play={}", ax_fs, ax_loop, ax_play);
        assert!(find_x(HitId::VolumeBar).is_none(), "audio VolumeBar must be hidden");
        assert_eq!(ui_a.volume_bar_rect.w, 0.0);

        // 3. Default centered layout: Prev < SeekBack < PlayPause < SeekForward < Next
        let def_cfg = AppConfig::default();
        let mut ui_d = UiState::default();
        ca.render_opaque_with_cards(&[], |ctx, w, h, cache| {
            ctx.draw_audio_mini_player(w, h, "def.flac", "", true, true, &pb, &meta, &z, &z, &wv, &def_cfg, false, false, &mut ui_d, cache);
        });
        let fx = |id: HitId| ui_d.hits_main.iter().find(|hb| hb.id == id).map(|hb| hb.rect.x + hb.rect.w * 0.5).expect("btn");
        let (xp, xsb, xpp, xsf, xn) = (fx(HitId::BtnPrev), fx(HitId::BtnSeekBack), fx(HitId::BtnPlayPause), fx(HitId::BtnSeekForward), fx(HitId::BtnNext));
        assert!(xp < xsb && xsb < xpp && xpp < xsf && xsf < xn, "default transport order wrong: {} {} {} {} {}", xp, xsb, xpp, xsf, xn);

        unsafe { CoUninitialize(); }
    }

    #[test]
    fn visualizer_colors_unified_and_follow_accent_color() {
        unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
        let mut spec = [0.0f32; VIS_BAR_COUNT];
        for i in 0..VIS_BAR_COUNT { spec[i] = 0.72; }
        let lay = compute_audio_layout(800.0, 460.0);
        let meta = AudioMeta { title: "AccentTest".into(), ..Default::default() };
        let mut pb = PlaybackState::default();
        pb.loaded = true;
        pb.duration = 120.0;
        let wv = [0.0f32; VIS_WAVE_SAMPLES];

        for style in [AudioVisStyle::Spectrum, AudioVisStyle::MirrorSpectrum, AudioVisStyle::Bars, AudioVisStyle::MirrorBars] {
            let mut res = UiResources::new().expect("UiResources");
            res.accent_rgb = AccentColor::Orange.base_rgb();
            let bg = generate_audio_canvas_bgra(800, 460, None, UiTheme::Solid);
            let mut c = OffscreenCanvas::new_opaque_layer0(res, 800, 460, 1.0, bg, UiTheme::Solid, GlassStyle::Standard);
            let mut cfg = AppConfig::default();
            cfg.ui_theme = UiTheme::Solid;
            cfg.audio_visualizer = true;
            cfg.audio_vis_style = style;
            let mut ui = UiState::default();
            c.render_opaque_with_cards(&[], |ctx, w, h, cache| {
                ctx.draw_audio_mini_player(w, h, "t.flac", "", false, false, &pb, &meta, &spec, &spec, &wv, &cfg, false, false, &mut ui, cache);
            });
            let mut warm_px = 0usize;
            for y in (lay.vis_rect.y as usize + 2)..(lay.vis_rect.bottom() as usize - 2) {
                for x in (lay.vis_rect.x as usize + 20)..(lay.vis_rect.right() as usize - 20) {
                    let off = (y * 800 + x) * 4;
                    let b = c.out[off] as i32;
                    let r = c.out[off + 2] as i32;
                    if r > b + 20 {
                        warm_px += 1;
                    }
                }
            }
            assert!(warm_px > 200, "style {:?} must render Orange accent pixels (warm_px={})", style, warm_px);
        }
        unsafe { CoUninitialize(); }
    }

    #[test]
    fn ultraclear_glass_and_audio_top_buttons_unified() {
        unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
        let make_card = |rect: RectF, style: GlassStyle| InWindowGlassCard {
            rect_dip: (rect.x, rect.y, rect.w, rect.h),
            params: GlassPassParams {
                corner_radius_dip: rect.h * 0.5,
                style,
                theme: UiTheme::LiquidGlass,
                light_backdrop: 0.0,
                surface_kind: 4,
                materialize: 1.0,
                opacity: 1.0,
                content_scale: 1.0,
                cursor_dip: (0.0, 0.0),
                cursor_active: 0.0,
                press_swell: 0.0,
                screen_rect: RECT { left: 0, top: 0, right: 800, bottom: 460 },
            },
        };
        let mut bg = vec![0u8; 800 * 460 * 4];
        for px in bg.chunks_exact_mut(4) {
            px[0] = 140; px[1] = 100; px[2] = 70; px[3] = 255;
        }
        let lay = compute_audio_layout(800.0, 460.0);
        let res_probe = UiResources::new().expect("UiResources");
        let (pl_r, info_r, _) = compute_audio_top_buttons(&lay, "2 / 10", &res_probe);
        let pl_r = pl_r.expect("playlist rect");
        let info_r = info_r.expect("info rect");
        assert!(info_r.right() < pl_r.x && pl_r.right() < lay.chrome_pill.x);

        let sample_luma = |style: GlassStyle| -> f32 {
            let res = UiResources::new().expect("UiResources");
            let mut c = OffscreenCanvas::new_opaque_layer0(res, 800, 460, 1.0, bg.clone(), UiTheme::LiquidGlass, style);
            let cards = [make_card(info_r, style), make_card(pl_r, style)];
            c.render_opaque_with_cards(&cards, |_ctx, _w, _h, _| {});
            let sx = (pl_r.x + pl_r.w * 0.5) as usize;
            let sy = (pl_r.y + pl_r.h * 0.5) as usize;
            let off = (sy * 800 + sx) * 4;
            c.out[off] as f32 + c.out[off + 1] as f32 + c.out[off + 2] as f32
        };
        let luma_ultra = sample_luma(GlassStyle::UltraClear);
        let luma_subtle = sample_luma(GlassStyle::Subtle);
        assert!(
            luma_ultra > luma_subtle + 30.0,
            "UltraClear ({}) must be clearly brighter/more transparent than Subtle ({})",
            luma_ultra,
            luma_subtle
        );
        unsafe { CoUninitialize(); }
    }

    #[test]
    fn middle_ellipsis_utf8_safety() {
        unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
        let res = UiResources::new().expect("UiResources");
        // Multibyte Japanese string WITHOUT any path separator (previously panicked on odd byte len/2)
        let jp_no_sep = "スクリーンショット保存用カスタムフォルダ名テスト長い日本語文字列";
        let out_jp = res.middle_ellipsis(jp_no_sep, 160.0, &res.fmt_small);
        assert!(out_jp.contains("..."));
        assert!(res.measure_text_width(&out_jp, &res.fmt_small) <= 165.0);

        // Long Windows path should keep trailing config.json intact and utilize available width
        let cfg_path = r"C:\Users\ExampleUser\Documents\Projects\MediaApps\SimplePlayer\dist\portable\config.json";
        let out_cfg = res.middle_ellipsis(cfg_path, 380.0, &res.fmt_small);
        assert!(out_cfg.ends_with("config.json"), "got: {}", out_cfg);
        assert!(out_cfg.contains("..."));
        assert!(res.measure_text_width(&out_cfg, &res.fmt_small) <= 380.0);
        unsafe { CoUninitialize(); }
    }

    #[test]
    fn real_dwm_transparency_check() {
        use crate::glass;
        use windows::core::w;
        use windows::Win32::Graphics::Direct3D11::{
            ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
            D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
        };
        use windows::Win32::Graphics::Dwm::{
            DwmGetWindowAttribute, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_WINDOW_CORNER_PREFERENCE,
            DWMSBT_NONE, DWMWCP_DONOTROUND, DWM_SYSTEMBACKDROP_TYPE, DWM_WINDOW_CORNER_PREFERENCE,
        };
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SetWindowPos,
            UnregisterClassW, HWND_TOP, SWP_NOACTIVATE, SWP_NOZORDER,
            WNDCLASSW, WS_CHILD, WS_CLIPSIBLINGS, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
            WS_EX_TOOLWINDOW, WS_POPUP, WS_THICKFRAME,
        };

        struct TestCleanup {
            hwnds: Vec<HWND>,
            classes: Vec<PCWSTR>,
            hinst: HMODULE,
            com_init: bool,
        }
        impl Drop for TestCleanup {
            fn drop(&mut self) {
                unsafe {
                    for h in self.hwnds.drain(..).rev() {
                        if !h.0.is_null() {
                            let _ = DestroyWindow(h);
                        }
                    }
                    for c in self.classes.drain(..).rev() {
                        let _ = UnregisterClassW(c, self.hinst);
                    }
                    if self.com_init {
                        CoUninitialize();
                    }
                }
            }
        }

        let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        let hinst = unsafe { GetModuleHandleW(None).unwrap() };
        let mut cleanup = TestCleanup {
            hwnds: Vec::new(),
            classes: Vec::new(),
            hinst,
            com_init: com_ok,
        };

        let mut res = UiResources::new().expect("UiResources");
        assert!(res.dcomp.is_some(), "DirectComposition device must initialize");

        let fg_cls = w!("SimplePlayerTransTestFg2");
        unsafe extern "system" fn def_proc(
            hwnd: HWND,
            msg: u32,
            wp: windows::Win32::Foundation::WPARAM,
            lp: windows::Win32::Foundation::LPARAM,
        ) -> windows::Win32::Foundation::LRESULT {
            DefWindowProcW(hwnd, msg, wp, lp)
        }

        unsafe {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(def_proc),
                hInstance: hinst.into(),
                lpszClassName: fg_cls,
                ..Default::default()
            });
            cleanup.classes.push(fg_cls);

            let read_gpu_bgra = |res: &UiResources, swapchain: &IDXGISwapChain1, px_x: u32, px_y: u32| -> (u8, u8, u8, u8) {
                let d3d = res.d3d.as_ref().expect("d3d");
                let dev_ctx = d3d.GetImmediateContext().expect("ctx");
                let tex: ID3D11Texture2D = swapchain.GetBuffer(0).expect("backbuf");
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                tex.GetDesc(&mut desc);
                desc.Usage = D3D11_USAGE_STAGING;
                desc.BindFlags = 0;
                desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                desc.MiscFlags = 0;
                let mut staging: Option<ID3D11Texture2D> = None;
                d3d.CreateTexture2D(&desc, None, Some(&mut staging)).expect("staging");
                let staging = staging.unwrap();
                dev_ctx.CopyResource(&staging, &tex);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                dev_ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).expect("map");
                let row = mapped.RowPitch as usize;
                let ptr = mapped.pData as *const u8;
                let off = px_y as usize * row + px_x as usize * 4;
                let bgra = (*ptr.add(off), *ptr.add(off + 1), *ptr.add(off + 2), *ptr.add(off + 3));
                dev_ctx.Unmap(&staging, 0);
                bgra
            };

            let read_popup_full = |res: &UiResources| -> Vec<u8> {
                let sh = res.glass_shader.as_ref().expect("shader");
                let d3d = res.d3d.as_ref().expect("d3d");
                let ctx = res.d3d_ctx.as_ref().expect("ctx");
                let (w, h, data) = sh.read_popup_raw_bgra(d3d, ctx).expect("popup raw bgra");
                assert_eq!((w, h), (400, 240));
                data
            };

            let make_gp = |theme: UiTheme, style: GlassStyle, rad: f32, sk: u8, rect: RECT| GlassPassParams {
                corner_radius_dip: rad,
                style,
                theme,
                light_backdrop: 0.0,
                surface_kind: sk,
                materialize: 1.0,
                opacity: 1.0,
                content_scale: 1.0,
                cursor_dip: (120.0, 50.0),
                cursor_active: 0.0,
                press_swell: 0.0,
                screen_rect: rect,
            };

            // 1. DirectComposition floating glass bar (without backdrop -> translucent alpha fallback)
            let fg_comp = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
                fg_cls, PCWSTR::null(), WS_POPUP,
                -2000, -2000, 240, 100, None, None, hinst, None,
            ).expect("fg_comp");
            cleanup.hwnds.push(fg_comp);
            glass::apply_acrylic_glass(fg_comp, false);

            let mut actual_backdrop = DWM_SYSTEMBACKDROP_TYPE(0);
            let _ = DwmGetWindowAttribute(
                fg_comp,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &mut actual_backdrop as *mut _ as *mut c_void,
                std::mem::size_of_val(&actual_backdrop) as u32,
            );
            assert_eq!(actual_backdrop, DWMSBT_NONE, "Floating DirectComp must always use DWMSBT_NONE");

            let mut actual_corner = DWM_WINDOW_CORNER_PREFERENCE(0);
            let _ = DwmGetWindowAttribute(
                fg_comp,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &mut actual_corner as *mut _ as *mut c_void,
                std::mem::size_of_val(&actual_corner) as u32,
            );
            assert_eq!(actual_corner, DWMWCP_DONOTROUND, "Floating DirectComp must use DWMWCP_DONOTROUND");

            let comp_rc = RECT { left: -2000, top: -2000, right: -1760, bottom: -1900 };
            let gp_lg = make_gp(UiTheme::LiquidGlass, GlassStyle::Standard, 18.0, 0, comp_rc);
            let mut surf_c = HwndSurface::new_composition(fg_comp);
            for _ in 0..2 {
                assert!(surf_c.draw(&res, 1.0, &gp_lg, None, |ctx, w, h, _| {
                    ctx.draw_liquid_glass_chrome(RectF::new(0.0, 0.0, w, h), 18.0, GlassStyle::Standard);
                }));
            }
            let sc_desc = surf_c.comp.as_ref().expect("comp").swapchain.GetDesc1().expect("desc1");
            assert_eq!(sc_desc.AlphaMode, DXGI_ALPHA_MODE_PREMULTIPLIED);
            assert_eq!(sc_desc.Format, DXGI_FORMAT_B8G8R8A8_UNORM);
            assert_eq!((sc_desc.Width, sc_desc.Height), (240, 100));
            let gpu_center = read_gpu_bgra(&res, &surf_c.comp.as_ref().expect("comp").swapchain, 120, 50);
            let gpu_corner = read_gpu_bgra(&res, &surf_c.comp.as_ref().expect("comp").swapchain, 0, 0);
            assert!(gpu_center.3 >= 40 && gpu_center.3 <= 150, "LiquidGlass no-backdrop center must be translucent 40..150, got {:?}", gpu_center);
            assert_eq!(gpu_corner.3, 0, "Rounded corner outside pill must be alpha=0, got {:?}", gpu_corner);

            // 1b. Optical HLSL Refraction & Chromatic Dispersion over high-contrast RED | BLUE backdrop!
            {
                let mut bgra = vec![0u8; 400 * 200 * 4];
                for y in 0..200usize {
                    for x in 0..400usize {
                        let off = (y * 400 + x) * 4;
                        if x < 200 {
                            bgra[off] = 20; bgra[off + 1] = 25; bgra[off + 2] = 240; bgra[off + 3] = 255;
                        } else {
                            bgra[off] = 240; bgra[off + 1] = 60; bgra[off + 2] = 20; bgra[off + 3] = 255;
                        }
                    }
                }
                let bg_rect = RECT { left: -2080, top: -2050, right: -1680, bottom: -1850 };
                let sh = res.glass_shader.as_mut().expect("glass_shader");
                let d3d = res.d3d.as_ref().expect("d3d");
                let d3d_ctx = res.d3d_ctx.as_ref().expect("d3d_ctx");
                assert!(sh.upload_bgra_backdrop(d3d, d3d_ctx, &bgra, 400, 200, bg_rect));
            }
            for _ in 0..2 {
                assert!(surf_c.draw(&res, 1.0, &gp_lg, None, |ctx, w, h, _| {
                    ctx.draw_liquid_glass_chrome(RectF::new(0.0, 0.0, w, h), 18.0, GlassStyle::Standard);
                }));
            }
            let refr_l = read_gpu_bgra(&res, &surf_c.comp.as_ref().expect("comp").swapchain, 60, 50);
            let refr_r = read_gpu_bgra(&res, &surf_c.comp.as_ref().expect("comp").swapchain, 180, 50);
            assert!(refr_l.2 as i32 - refr_l.0 as i32 > 60, "HLSL glass must transmit refracted RED on left, got {:?}", refr_l);
            assert!(refr_r.0 as i32 - refr_r.2 as i32 > 60, "HLSL glass must transmit refracted BLUE on right, got {:?}", refr_r);
            assert_eq!(refr_l.3, 255, "Live refracted backdrop glass body is full premul coverage inside SDF");
            assert_eq!(read_gpu_bgra(&res, &surf_c.comp.as_ref().expect("comp").swapchain, 0, 0).3, 0, "Outside rounded corner stays strictly alpha=0");
            res.invalidate_backdrop();

            // 2. ResizeBuffers + DarkSmoke
            let _ = SetWindowPos(fg_comp, HWND_TOP, -2000, -2000, 280, 110, SWP_NOACTIVATE | SWP_NOZORDER);
            let gp_ds = make_gp(UiTheme::DarkSmoke, GlassStyle::Standard, 18.0, 0, RECT { left: -2000, top: -2000, right: -1720, bottom: -1890 });
            for _ in 0..2 {
                assert!(surf_c.draw(&res, 1.0, &gp_ds, None, |ctx, w, h, _| {
                    ctx.draw_liquid_glass_chrome(RectF::new(0.0, 0.0, w, h), 18.0, GlassStyle::Standard);
                }));
            }
            let sc_desc2 = surf_c.comp.as_ref().expect("comp").swapchain.GetDesc1().expect("desc2");
            assert_eq!((sc_desc2.Width, sc_desc2.Height), (280, 110));
            let gpu_ds_center = read_gpu_bgra(&res, &surf_c.comp.as_ref().expect("comp").swapchain, 140, 55);
            assert!(gpu_ds_center.3 >= 120 && gpu_ds_center.3 <= 240, "DarkSmoke resized center must be translucent 120..240, got {:?}", gpu_ds_center);
            assert_eq!(read_gpu_bgra(&res, &surf_c.comp.as_ref().expect("comp").swapchain, 0, 0).3, 0);

            // 3. Invalidate + recreate on SAME HWND (verifies clean DComp detach, no ALREADY_COMPOSED!)
            surf_c.invalidate();
            assert!(surf_c.comp.is_none());
            let gp_clr = make_gp(UiTheme::LiquidGlass, GlassStyle::Clear, 18.0, 0, RECT { left: -2000, top: -2000, right: -1720, bottom: -1890 });
            for _ in 0..2 {
                assert!(surf_c.draw(&res, 1.0, &gp_clr, None, |ctx, w, h, _| {
                    ctx.draw_liquid_glass_chrome(RectF::new(0.0, 0.0, w, h), 18.0, GlassStyle::Clear);
                }));
            }
            let gpu_re = read_gpu_bgra(&res, &surf_c.comp.as_ref().expect("comp").swapchain, 140, 55);
            assert!(gpu_re.3 >= 30 && gpu_re.3 <= 130, "Recreated DirectComp must remain translucent, got {:?}", gpu_re);

            // 4. Shared GPU device-lost recovery (`recreate_gpu_devices` including HLSL shader engine!)
            surf_c.invalidate();
            assert!(res.recreate_gpu_devices(), "GPU device recreation must succeed");
            assert!(res.glass_shader.is_some(), "HLSL glass shader must recreate on GPU recovery");
            for _ in 0..2 {
                assert!(surf_c.draw(&res, 1.0, &gp_lg, None, |ctx, w, h, _| {
                    ctx.draw_liquid_glass_chrome(RectF::new(0.0, 0.0, w, h), 18.0, GlassStyle::Standard);
                }));
            }
            let gpu_rec = read_gpu_bgra(&res, &surf_c.comp.as_ref().expect("comp").swapchain, 140, 55);
            assert!(gpu_rec.3 >= 40 && gpu_rec.3 <= 150, "Post-recovery DirectComp must remain translucent, got {:?}", gpu_rec);

            // 5. Opaque child canvas_hwnd (CreateSwapChainForHwnd, FLIP_DISCARD, ALPHA_MODE_IGNORE)
            //    + 10-frame non-compounding regression test!
            let host_win = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                fg_cls, PCWSTR::null(), WS_POPUP | WS_THICKFRAME,
                -2000, -2000, 420, 260, None, None, hinst, None,
            ).expect("host_win");
            cleanup.hwnds.push(host_win);
            let canvas_child = CreateWindowExW(
                windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
                fg_cls, PCWSTR::null(), WS_CHILD | WS_CLIPSIBLINGS,
                0, 0, 400, 240, host_win, None, hinst, None,
            ).expect("canvas_child");
            cleanup.hwnds.push(canvas_child);

            let bgra_empty = generate_empty_canvas_bgra(400, 240, UiTheme::LiquidGlass);
            // Regression guard: Empty Layer 0 must stay dark obsidian (never blown out white!)
            assert!(bgra_empty[0] < 80 && bgra_empty[1] < 80 && bgra_empty[2] < 80 && bgra_empty[3] == 255,
                "Empty Layer 0 corner must be dark obsidian opaque, got {:?}", &bgra_empty[..4]);
            // Regression guard: 1x1 cover art must never panic on clamp(min, max)
            let tiny_cover = DecodedImage { id: 999999, width: 1, height: 1, pbgra: vec![40, 80, 180, 255] };
            let tiny_audio = generate_audio_canvas_bgra(64, 32, Some(&tiny_cover), UiTheme::LiquidGlass);
            assert_eq!(tiny_audio.len(), 64 * 32 * 4);
            assert_eq!(tiny_audio[3], 255);
            assert!(res.upload_canvas_layer0(&bgra_empty, 400, 240));
            let lay = compute_empty_layout(400.0, 240.0);
            let canvas_rc = RECT { left: -2000, top: -2000, right: -1600, bottom: -1760 };
            let make_inwin = |rad: f32| GlassPassParams {
                corner_radius_dip: rad,
                style: GlassStyle::Standard,
                theme: UiTheme::LiquidGlass,
                light_backdrop: 0.0,
                surface_kind: 4,
                materialize: 1.0,
                opacity: 1.0,
                content_scale: 1.0,
                cursor_dip: (200.0, 120.0),
                cursor_active: 0.0,
                press_swell: 0.0,
                screen_rect: canvas_rc,
            };
            let cards = [
                InWindowGlassCard { rect_dip: (lay.chrome_pill.x, lay.chrome_pill.y, lay.chrome_pill.w, lay.chrome_pill.h), params: make_inwin(lay.chrome_pill.h * 0.5) },
                InWindowGlassCard { rect_dip: (lay.drop_card.x, lay.drop_card.y, lay.drop_card.w, lay.drop_card.h), params: make_inwin(lay.drop_radius) },
            ];
            let cfg = AppConfig::default();
            let mut hits = Vec::new();
            let mut surf_o = HwndSurface::new_opaque_hwnd(canvas_child);
            assert!(surf_o.draw_opaque_canvas(&mut res, 1.0, 0.0, &cards, Some(canvas_rc), None, |ctx, w, h, _| {
                ctx.draw_empty_window(w, h, false, &cfg, None, &mut hits);
            }));
            let op_desc = surf_o.opaque.as_ref().expect("opaque").swapchain.GetDesc1().expect("op_desc");
            assert_eq!(op_desc.AlphaMode, DXGI_ALPHA_MODE_PREMULTIPLIED);
            let frame1 = read_popup_full(&res);
            assert_eq!(frame1[3], 255, "Canvas (0,0) must be opaque alpha=255");
            assert_eq!(frame1[(120 * 400 + 20) * 4 + 3], 255, "Canvas background must be opaque alpha=255");
            assert_eq!(frame1[(120 * 400 + 200) * 4 + 3], 255, "Drop card center must be opaque alpha=255");

            // Render 9 more consecutive frames (10 total) — zero feedback/compounding permitted!
            for _ in 0..9 {
                assert!(surf_o.draw_opaque_canvas(&mut res, 1.0, 0.0, &cards, Some(canvas_rc), None, |ctx, w, h, _| {
                    ctx.draw_empty_window(w, h, false, &cfg, None, &mut hits);
                }));
            }
            let frame10 = read_popup_full(&res);
            assert_eq!(frame1, frame10, "10-frame non-compounding test: frame 10 must match frame 1 pixel-for-pixel");

            // 6. Uniform DComp Settings/Menu sheets (never sample popup_tex — zero L-seam inside vs outside!)
            assert!(res.has_valid_backdrop(), "Pass D VRAM CopyResource must populate popup_tex");
            let popup_in_rc = RECT { left: -1950, top: -1950, right: -1670, bottom: -1840 };
            let gp_pop_in = make_gp(UiTheme::LiquidGlass, GlassStyle::Standard, 18.0, 3, popup_in_rc);
            for _ in 0..2 {
                assert!(surf_c.draw(&res, 1.0, &gp_pop_in, None, |ctx, w, h, _| {
                    ctx.draw_liquid_glass_chrome(RectF::new(0.0, 0.0, w, h), 18.0, GlassStyle::Standard);
                }));
            }
            let pop_in_mid = read_gpu_bgra(&res, &surf_c.comp.as_ref().expect("comp").swapchain, 140, 55);
            assert!(pop_in_mid.3 >= 228 && pop_in_mid.3 <= 246, "Settings inside main_hwnd must be uniform translucent ~0.93 (237), got {:?}", pop_in_mid);
            assert_eq!(read_gpu_bgra(&res, &surf_c.comp.as_ref().expect("comp").swapchain, 0, 0).3, 0, "Popup rounded corner stays strictly alpha=0");

            res.shift_backdrop_rect(2000, 0);
            let popup_out_rc = RECT { left: 2000, top: -1950, right: 2280, bottom: -1840 };
            let gp_pop_out = make_gp(UiTheme::LiquidGlass, GlassStyle::Standard, 18.0, 3, popup_out_rc);
            for _ in 0..2 {
                assert!(surf_c.draw(&res, 1.0, &gp_pop_out, None, |ctx, w, h, _| {
                    ctx.draw_liquid_glass_chrome(RectF::new(0.0, 0.0, w, h), 18.0, GlassStyle::Standard);
                }));
            }
            let pop_out_mid = read_gpu_bgra(&res, &surf_c.comp.as_ref().expect("comp").swapchain, 140, 55);
            assert_eq!(pop_in_mid, pop_out_mid, "Settings pixel must be 100% IDENTICAL inside and outside main_hwnd!");

            // 7. Regression: Light-backdrop Beer-Lambert crystal transparency over WHITE | BLUE
            //    + Settings over pure bright white stays uniform translucent dark quartz (identical inside/outside)
            //    + GPU 32x18 luma grid matches bright vs dark quadrants!
            {
                let mut wb = vec![0u8; 400 * 200 * 4];
                for y in 0..200usize {
                    for x in 0..400usize {
                        let off = (y * 400 + x) * 4;
                        if x < 200 {
                            // Vivid blue
                            wb[off] = 250; wb[off + 1] = 130; wb[off + 2] = 24; wb[off + 3] = 255;
                        } else {
                            // Bright snow white
                            wb[off] = 250; wb[off + 1] = 248; wb[off + 2] = 245; wb[off + 3] = 255;
                        }
                    }
                }
                let wb_rc = RECT { left: -2000, top: -2000, right: -1600, bottom: -1800 };
                let sh = res.glass_shader.as_mut().expect("shader");
                let d3d = res.d3d.as_ref().expect("d3d");
                let ctx = res.d3d_ctx.as_ref().expect("ctx");
                assert!(sh.upload_bgra_backdrop(d3d, ctx, &wb, 400, 200, wb_rc));
                let l_blue = res.sample_backdrop_luma(RECT { left: -1990, top: -1980, right: -1830, bottom: -1820 }).expect("l_blue");
                let l_white = res.sample_backdrop_luma(RECT { left: -1770, top: -1980, right: -1610, bottom: -1820 }).expect("l_white");
                assert!(l_white > 0.85, "GPU 32x18 luma grid white quadrant must be >0.85, got {}", l_white);
                assert!(l_blue < 0.60, "GPU 32x18 luma grid blue quadrant must be <0.60, got {}", l_blue);

                let mut gp_light = make_gp(UiTheme::LiquidGlass, GlassStyle::Standard, 18.0, 0, RECT { left: -1950, top: -1950, right: -1670, bottom: -1840 });
                gp_light.light_backdrop = 1.0;
                for _ in 0..2 {
                    assert!(surf_c.draw(&res, 1.0, &gp_light, None, |ctx, w, h, _| {
                        ctx.draw_liquid_glass_chrome(RectF::new(0.0, 0.0, w, h), 18.0, GlassStyle::Standard);
                    }));
                }
                let px_blue = read_gpu_bgra(&res, &surf_c.comp.as_ref().expect("comp").swapchain, 60, 55);
                assert!(px_blue.0 as i32 - px_blue.2 as i32 > 140,
                    "Light-backdrop Beer-Lambert crystal glass must stay vividly blue & transparent, got {:?}", px_blue);

                // Dark-mode floating pill over bright blue must stay vivid (Beer-Lambert absorption, no milky haze!)
                let mut gp_dark = make_gp(UiTheme::LiquidGlass, GlassStyle::Standard, 18.0, 0, RECT { left: -1950, top: -1950, right: -1670, bottom: -1840 });
                gp_dark.light_backdrop = 0.0;
                for _ in 0..2 {
                    assert!(surf_c.draw(&res, 1.0, &gp_dark, None, |ctx, w, h, _| {
                        ctx.draw_liquid_glass_chrome(RectF::new(0.0, 0.0, w, h), 18.0, GlassStyle::Standard);
                    }));
                }
                let px_dark_blue = read_gpu_bgra(&res, &surf_c.comp.as_ref().expect("comp").swapchain, 60, 55);
                assert!(px_dark_blue.0 as i32 - px_dark_blue.2 as i32 > 100,
                    "Dark-mode Beer-Lambert crystal glass must preserve blue saturation (no milky wash), got {:?}", px_dark_blue);

                // Uniform Settings over bright white ignores popup_tex completely
                let mut gp_set_w = make_gp(UiTheme::LiquidGlass, GlassStyle::Standard, 18.0, 3, RECT { left: -1790, top: -1950, right: -1610, bottom: -1840 });
                gp_set_w.light_backdrop = 0.0;
                for _ in 0..2 {
                    assert!(surf_c.draw(&res, 1.0, &gp_set_w, None, |ctx, w, h, _| {
                        ctx.draw_liquid_glass_chrome(RectF::new(0.0, 0.0, w, h), 18.0, GlassStyle::Standard);
                    }));
                }
                let px_set_w = read_gpu_bgra(&res, &surf_c.comp.as_ref().expect("comp").swapchain, 90, 55);
                assert!(px_set_w.2 < 40 && px_set_w.1 < 40 && px_set_w.0 < 40 && px_set_w.3 >= 228 && px_set_w.3 <= 246,
                    "Settings must be uniform dark-quartz premul alpha (~0.93), ignoring white video backdrop, got {:?}", px_set_w);

                // Non-blocking double-buffered luma grid on unified video target
                let (_vtex, realloc) = res.ensure_canvas_video_target(400, 200).expect("video target");
                assert!(realloc);
                assert!(res.finalize_canvas_video_frame(true, true));
                // Give GPU a tiny moment and poll second frame to read back slot 0
                std::thread::sleep(std::time::Duration::from_millis(15));
                assert!(res.finalize_canvas_video_frame(true, true));
                let _ = res.sample_canvas_luma(0.0, 0.0, 400.0, 200.0, 400.0, 200.0);
            }
            res.invalidate_backdrop();
            drop(surf_o);
            drop(surf_c);
        }
    }

    #[test]
    fn peq_all_24_bands_selectable_and_dynamic_rows() {
        let mut cfg = AppConfig::default();
        cfg.eq_custom_enabled = true;
        cfg.custom_eq.bands = (0..EQ_MAX_BANDS)
            .map(|i| crate::eq::EqBand::peaking(40.0 + i as f32 * 500.0, 1.5, 1.41))
            .collect();
        let mut st = SettingsState::default();
        st.open = true;
        st.tab = SettingsTab::Audio;
        st.eq_editor_mode = EqEditorMode::Parametric;
        st.eq_selected_band = 23;
        st.scroll_y = 700.0;
        st.scroll_target = 700.0;

        let mut c = OffscreenCanvas::new(
            UiResources::new().unwrap(),
            1120,
            680,
            1.0,
            SceneKind::VideoCity,
            cfg.ui_theme,
            cfg.glass_style,
        );
        c.blit_glass_window_opts(240.0, 60.0, 640.0, 560.0, 18.0, 3, false, None, |ctx, w, h, _| {
            ctx.draw_settings_window(w, h, &cfg, "config.json", &mut st);
        });
        let band_hits: Vec<usize> = st
            .hits
            .iter()
            .filter_map(|hb| match hb.id {
                HitId::EqBandSelect(idx) => Some(idx),
                _ => None,
            })
            .collect();
        assert_eq!(band_hits.len(), EQ_MAX_BANDS, "All 24 PEQ bands must be clickable, got {:?}", band_hits);
        assert!(band_hits.contains(&0) && band_hits.contains(&23));
    }

    #[test]
    fn replaygain_row_disabled_when_loudness_norm_active_and_restored_when_off() {
        let mut cfg = AppConfig::default();
        cfg.ui_language = UiLanguage::Japanese;
        cfg.bit_perfect_mode = BitPerfectMode::Off;
        cfg.replaygain = ReplayGainMode::Track;
        cfg.set_loudness_norm_mode(LoudnessNormMode::TrackLufs);

        let mut c = OffscreenCanvas::new(
            UiResources::new().unwrap(),
            1120,
            680,
            1.0,
            SceneKind::VideoCity,
            cfg.ui_theme,
            cfg.glass_style,
        );

        // 1. TrackLufs active -> ReplayGain row must be disabled (no SetReplayGain hitboxes) & show reason hint
        let mut st = SettingsState::default();
        st.open = true;
        st.tab = SettingsTab::Audio;
        st.scroll_y = 320.0;
        st.scroll_target = 320.0;
        c.blit_glass_window_opts(240.0, 60.0, 640.0, 560.0, 18.0, 3, false, None, |ctx, w, h, _| {
            ctx.draw_settings_window(w, h, &cfg, "config.json", &mut st);
        });
        let rg_hits_on = st
            .hits
            .iter()
            .filter(|hb| matches!(hb.id, HitId::SetReplayGain(_)))
            .count();
        assert_eq!(rg_hits_on, 0, "ReplayGain controls must be non-interactive when Loudness Norm is active");
        assert!(
            st.hover_hints
                .iter()
                .any(|(_, msg, is_warn)| *is_warn && msg.contains("音量正規化")),
            "Expected Japanese disable reason hint for ReplayGain, got {:?}",
            st.hover_hints
        );
        assert_eq!(cfg.replaygain, ReplayGainMode::Track, "cfg.replaygain value must be preserved");

        // 2. Dynamic active + English UI -> disabled with English reason
        cfg.ui_language = UiLanguage::English;
        cfg.set_loudness_norm_mode(LoudnessNormMode::Dynamic);
        let mut st_en = SettingsState::default();
        st_en.open = true;
        st_en.tab = SettingsTab::Audio;
        st_en.scroll_y = 320.0;
        st_en.scroll_target = 320.0;
        c.blit_glass_window_opts(240.0, 60.0, 640.0, 560.0, 18.0, 3, false, None, |ctx, w, h, _| {
            ctx.draw_settings_window(w, h, &cfg, "config.json", &mut st_en);
        });
        assert!(
            !st_en.hits.iter().any(|hb| matches!(hb.id, HitId::SetReplayGain(_))),
            "ReplayGain must remain disabled when Dynamic Loudness Norm is active"
        );
        assert!(
            st_en.hover_hints
                .iter()
                .any(|(_, msg, is_warn)| *is_warn && msg.contains("Loudness Norm")),
            "Expected English disable reason hint for ReplayGain"
        );

        // 3. Loudness Norm turned Off -> ReplayGain row becomes interactive again (3 segments)
        cfg.set_loudness_norm_mode(LoudnessNormMode::Off);
        let mut st_off = SettingsState::default();
        st_off.open = true;
        st_off.tab = SettingsTab::Audio;
        st_off.scroll_y = 320.0;
        st_off.scroll_target = 320.0;
        c.blit_glass_window_opts(240.0, 60.0, 640.0, 560.0, 18.0, 3, false, None, |ctx, w, h, _| {
            ctx.draw_settings_window(w, h, &cfg, "config.json", &mut st_off);
        });
        let rg_hits_off = st_off
            .hits
            .iter()
            .filter(|hb| matches!(hb.id, HitId::SetReplayGain(_)))
            .count();
        assert_eq!(rg_hits_off, 3, "ReplayGain controls must re-enable when Loudness Norm is Off");
    }
}
