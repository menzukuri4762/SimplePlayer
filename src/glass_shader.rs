use crate::config::{EmptyBgStyle, GlassStyle, UiTheme};
use std::ffi::c_void;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
    ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE,
    D3D11_BLEND_OP_ADD, D3D11_BLEND_ZERO, D3D11_BUFFER_DESC,
    D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_READ,
    D3D11_CPU_ACCESS_WRITE, D3D11_CULL_NONE, D3D11_FILL_SOLID, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ, D3D11_MAP_WRITE_DISCARD,
    D3D11_RASTERIZER_DESC, D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SAMPLER_DESC,
    D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC,
    D3D11_USAGE_STAGING, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

const FULLSCREEN_VS_CSO: &[u8] = include_bytes!("../shaders/fullscreen_vs.cso");
const BLUR_H_PS_CSO: &[u8] = include_bytes!("../shaders/blur_h_ps.cso");
const BLUR_V_PS_CSO: &[u8] = include_bytes!("../shaders/blur_v_ps.cso");
const BLIT_OPAQUE_PS_CSO: &[u8] = include_bytes!("../shaders/blit_opaque_ps.cso");
const LIQUID_GLASS_PS_CSO: &[u8] = include_bytes!("../shaders/liquid_glass_ps.cso");
const EMPTY_BG_PS_CSO: &[u8] = include_bytes!("../shaders/empty_bg_ps.cso");
const IMAGE_BLIT_PS_CSO: &[u8] = include_bytes!("../shaders/image_blit_ps.cso");

const PW_RENDERFULLCONTENT_FLAG: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);
const LUMA_W: u32 = 32;
const LUMA_H: u32 = 18;

#[repr(C)]
#[derive(Clone, Copy)]
struct BlurCB {
    texel_size: [f32; 2],
    spread: f32,
    _pad: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EmptyBgCB {
    params: [f32; 4], // x = time_sec, y = solid_dark (0/1), z = dark_smoke (0/1), w = aspect
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ImageBlitCB {
    fit_pan: [f32; 4],  // xy = uv_scale, zw = pan_offset_uv
    img_info: [f32; 4], // xy = inv_img_size, zw = unused
}

/// 16-byte aligned constant buffer matching `cbuffer GlassCB` in `shaders/liquid_glass.hlsl`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct GlassCB {
    pub geom: [f32; 4],      // cli_dip_w, cli_dip_h, dpi_scale, corner_radius_dip
    pub uv_rect: [f32; 4],   // u0, v0, u1, v1
    pub cursor: [f32; 4],    // cursor_x_dip, cursor_y_dip, cursor_active, content_scale
    pub optics: [f32; 4],    // materialize, opacity, has_backdrop, style_idx
    pub flags: [f32; 4],     // is_dark_smoke, light_backdrop, surface_kind, client_off_x_dip
    pub client_ex: [f32; 4], // client_off_y_dip, win_dip_w, win_dip_h, press_swell
}

/// High-level visual parameters for a single Liquid Glass optical pass.
#[derive(Clone, Copy)]
pub struct GlassPassParams {
    pub corner_radius_dip: f32,
    pub style: GlassStyle,
    pub theme: UiTheme,
    pub light_backdrop: f32, // 0.0 (dark scene) .. 1.0 (bright snow/white scene)
    pub surface_kind: u8,    // 0=Floating, 1=Window, 2=Menu, 3=Settings, 4=InWindowCard
    pub materialize: f32,    // 0.0 .. 1.0 (ramping refraction/blur/specular)
    pub opacity: f32,        // 0.0 .. 1.0 (overall surface alpha fade)
    pub content_scale: f32,  // 0.85 .. 1.08 (unified spring scale for BOTH glass & D2D!)
    pub cursor_dip: (f32, f32),
    pub cursor_active: f32,  // 0.0 .. 1.0
    pub press_swell: f32,    // -0.6 .. +0.6
    pub screen_rect: RECT,   // exact screen coordinates of this window's client rect
}

impl GlassPassParams {
    pub fn style_index(style: GlassStyle) -> f32 {
        match style {
            GlassStyle::UltraClear => 0.0,
            GlassStyle::Clear => 1.0,
            GlassStyle::Standard => 2.0,
            GlassStyle::Subtle => 3.0,
        }
    }
}

/// Reusable top-down 32-bit BGRA GDI capture buffer for `PrintWindow(video_hwnd)`.
struct CaptureBuf {
    mem_dc: HDC,
    hbmp: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u8,
    w: u32,
    h: u32,
}

impl CaptureBuf {
    fn new() -> Self {
        Self {
            mem_dc: HDC::default(),
            hbmp: HBITMAP::default(),
            old_obj: HGDIOBJ::default(),
            bits: std::ptr::null_mut(),
            w: 0,
            h: 0,
        }
    }

    fn ensure(&mut self, w: u32, h: u32) -> bool {
        let w = w.max(1);
        let h = h.max(1);
        if !self.mem_dc.is_invalid() && !self.hbmp.is_invalid() && self.w == w && self.h == h {
            return true;
        }
        unsafe {
            if self.mem_dc.is_invalid() {
                let sdc = GetDC(HWND::default());
                self.mem_dc = CreateCompatibleDC(sdc);
                let _ = ReleaseDC(HWND::default(), sdc);
                if self.mem_dc.is_invalid() {
                    return false;
                }
            }
            if !self.hbmp.is_invalid() {
                if !self.old_obj.is_invalid() {
                    SelectObject(self.mem_dc, self.old_obj);
                    self.old_obj = HGDIOBJ::default();
                }
                let _ = DeleteObject(self.hbmp);
                self.hbmp = HBITMAP::default();
                self.bits = std::ptr::null_mut();
                self.w = 0;
                self.h = 0;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut ptr: *mut c_void = std::ptr::null_mut();
            let Ok(hbmp) = CreateDIBSection(self.mem_dc, &bmi, DIB_RGB_COLORS, &mut ptr, None, 0)
            else {
                return false;
            };
            self.old_obj = SelectObject(self.mem_dc, hbmp);
            self.hbmp = hbmp;
            self.bits = ptr as *mut u8;
            self.w = w;
            self.h = h;
            true
        }
    }
}

impl Drop for CaptureBuf {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_dc.is_invalid() {
                if !self.old_obj.is_invalid() {
                    SelectObject(self.mem_dc, self.old_obj);
                }
                if !self.hbmp.is_invalid() {
                    let _ = DeleteObject(self.hbmp);
                }
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}

struct BackdropTextures {
    raw_srv: ID3D11ShaderResourceView,
    raw_rtv: ID3D11RenderTargetView,
    raw_tex: ID3D11Texture2D,
    tmp_srv: ID3D11ShaderResourceView,
    tmp_rtv: ID3D11RenderTargetView,
    _tmp_tex: ID3D11Texture2D,
    blur_srv: ID3D11ShaderResourceView,
    blur_rtv: ID3D11RenderTargetView,
    _blur_tex: ID3D11Texture2D,
    w: u32,
    h: u32,
    blur_w: u32,
    blur_h: u32,
}

/// Shared D3D11 HLSL Liquid Glass engine using a strict acyclic two-slot DAG:
/// - `canvas_tex`: immutable Layer 0 opaque studio/artwork canvas (never self-captured!)
/// - `popup_tex`: captured from `video_hwnd` (Video/Image) or VRAM `CopyResource` from
///   `canvas_hwnd`'s backbuffer (Empty/Audio) so floating popups refract app content with zero
///   desktop scraping and zero feedback loop.
pub struct GlassShaderEngine {
    // Declared child -> parent relative to UiResources::d3d
    vs: ID3D11VertexShader,
    blur_h_ps: ID3D11PixelShader,
    blur_v_ps: ID3D11PixelShader,
    blit_opaque_ps: ID3D11PixelShader,
    glass_ps: ID3D11PixelShader,
    empty_bg_ps: ID3D11PixelShader,
    image_blit_ps: ID3D11PixelShader,
    cb_blur: ID3D11Buffer,
    cb_glass: ID3D11Buffer,
    cb_empty_bg: ID3D11Buffer,
    cb_image_blit: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    blend_replace: ID3D11BlendState,
    blend_premul: ID3D11BlendState,
    rast_none: ID3D11RasterizerState,
    canvas_tex: Option<BackdropTextures>,
    canvas_valid: bool,
    canvas_blur_valid: bool,
    still_img_id: u64,
    still_img_tex: Option<ID3D11Texture2D>,
    still_img_srv: Option<ID3D11ShaderResourceView>,
    still_img_w: u32,
    still_img_h: u32,
    still_canvas_key: Option<(u64, u32, u32, i32, i32, i32, u8, bool)>,
    popup_tex: Option<BackdropTextures>,
    luma_rtv: Option<ID3D11RenderTargetView>,
    luma_tex: Option<ID3D11Texture2D>,
    luma_staging: [Option<ID3D11Texture2D>; 2],
    luma_write_idx: usize,
    luma_in_flight: [bool; 2],
    canvas_luma_grid: Vec<f32>,
    popup_luma_grid: Vec<f32>,
    cap: CaptureBuf,
    backdrop_rect: RECT,
    backdrop_valid: bool,
}

impl GlassShaderEngine {
    pub fn new(d3d: &ID3D11Device) -> Option<Self> {
        unsafe {
            let mut vs = None;
            d3d.CreateVertexShader(FULLSCREEN_VS_CSO, None, Some(&mut vs)).ok()?;
            let mut blur_h_ps = None;
            d3d.CreatePixelShader(BLUR_H_PS_CSO, None, Some(&mut blur_h_ps)).ok()?;
            let mut blur_v_ps = None;
            d3d.CreatePixelShader(BLUR_V_PS_CSO, None, Some(&mut blur_v_ps)).ok()?;
            let mut blit_opaque_ps = None;
            d3d.CreatePixelShader(BLIT_OPAQUE_PS_CSO, None, Some(&mut blit_opaque_ps)).ok()?;
            let mut glass_ps = None;
            d3d.CreatePixelShader(LIQUID_GLASS_PS_CSO, None, Some(&mut glass_ps)).ok()?;
            let mut empty_bg_ps = None;
            d3d.CreatePixelShader(EMPTY_BG_PS_CSO, None, Some(&mut empty_bg_ps)).ok()?;
            let mut image_blit_ps = None;
            d3d.CreatePixelShader(IMAGE_BLIT_PS_CSO, None, Some(&mut image_blit_ps)).ok()?;

            let make_cb = |bytes: u32| -> Option<ID3D11Buffer> {
                let desc = D3D11_BUFFER_DESC {
                    ByteWidth: bytes,
                    Usage: D3D11_USAGE_DYNAMIC,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                    ..Default::default()
                };
                let mut buf = None;
                d3d.CreateBuffer(&desc, None, Some(&mut buf)).ok()?;
                buf
            };
            let cb_blur = make_cb(std::mem::size_of::<BlurCB>() as u32)?;
            let cb_glass = make_cb(std::mem::size_of::<GlassCB>() as u32)?;
            let cb_empty_bg = make_cb(std::mem::size_of::<EmptyBgCB>() as u32)?;
            let cb_image_blit = make_cb(std::mem::size_of::<ImageBlitCB>() as u32)?;

            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MinLOD: 0.0,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            d3d.CreateSamplerState(&samp_desc, Some(&mut sampler)).ok()?;

            let mut blend_desc = D3D11_BLEND_DESC::default();
            blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: false.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_ZERO,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_ZERO,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend_replace = None;
            d3d.CreateBlendState(&blend_desc, Some(&mut blend_replace)).ok()?;

            let mut premul_desc = D3D11_BLEND_DESC::default();
            premul_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend_premul = None;
            d3d.CreateBlendState(&premul_desc, Some(&mut blend_premul)).ok()?;

            let rast_desc = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: false.into(),
                ..Default::default()
            };
            let mut rast_none = None;
            d3d.CreateRasterizerState(&rast_desc, Some(&mut rast_none)).ok()?;

            let luma_desc = D3D11_TEXTURE2D_DESC {
                Width: LUMA_W,
                Height: LUMA_H,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                ..Default::default()
            };
            let mut luma_tex: Option<ID3D11Texture2D> = None;
            let _ = d3d.CreateTexture2D(&luma_desc, None, Some(&mut luma_tex));
            let mut luma_rtv: Option<ID3D11RenderTargetView> = None;
            if let Some(lt) = luma_tex.as_ref() {
                let _ = d3d.CreateRenderTargetView(lt, None, Some(&mut luma_rtv));
            }
            let luma_st_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..luma_desc
            };
            let mut luma_staging_0: Option<ID3D11Texture2D> = None;
            let _ = d3d.CreateTexture2D(&luma_st_desc, None, Some(&mut luma_staging_0));
            let mut luma_staging_1: Option<ID3D11Texture2D> = None;
            let _ = d3d.CreateTexture2D(&luma_st_desc, None, Some(&mut luma_staging_1));

            Some(Self {
                vs: vs?,
                blur_h_ps: blur_h_ps?,
                blur_v_ps: blur_v_ps?,
                blit_opaque_ps: blit_opaque_ps?,
                glass_ps: glass_ps?,
                empty_bg_ps: empty_bg_ps?,
                image_blit_ps: image_blit_ps?,
                cb_blur,
                cb_glass,
                cb_empty_bg,
                cb_image_blit,
                sampler: sampler?,
                blend_replace: blend_replace?,
                blend_premul: blend_premul?,
                rast_none: rast_none?,
                canvas_tex: None,
                canvas_valid: false,
                canvas_blur_valid: false,
                still_img_id: 0,
                still_img_tex: None,
                still_img_srv: None,
                still_img_w: 0,
                still_img_h: 0,
                still_canvas_key: None,
                popup_tex: None,
                luma_rtv,
                luma_tex,
                luma_staging: [luma_staging_0, luma_staging_1],
                luma_write_idx: 0,
                luma_in_flight: [false, false],
                canvas_luma_grid: Vec::new(),
                popup_luma_grid: Vec::new(),
                cap: CaptureBuf::new(),
                backdrop_rect: RECT::default(),
                backdrop_valid: false,
            })
        }
    }

    pub fn invalidate_backdrop(&mut self) {
        self.backdrop_valid = false;
        self.popup_luma_grid.clear();
    }

    pub fn invalidate_canvas(&mut self) {
        self.canvas_valid = false;
        self.canvas_blur_valid = false;
        self.still_canvas_key = None;
        self.canvas_luma_grid.clear();
        self.luma_in_flight = [false, false];
    }

    pub fn has_valid_canvas(&self) -> bool {
        self.canvas_valid && self.canvas_tex.is_some()
    }

    pub fn has_canvas_blur(&self) -> bool {
        self.canvas_valid && self.canvas_blur_valid
    }

    pub fn has_canvas_luma_in_flight(&self) -> bool {
        self.luma_in_flight[0] || self.luma_in_flight[1]
    }

    pub fn has_valid_backdrop(&self) -> bool {
        self.backdrop_valid && self.popup_tex.is_some()
    }

    /// Shifts cached popup backdrop screen coordinates when the parent window is dragged,
    /// keeping popup glass UVs aligned 1:1 with zero recapture or re-compositing!
    pub fn shift_backdrop_rect(&mut self, dx: i32, dy: i32) {
        if self.backdrop_valid {
            self.backdrop_rect.left += dx;
            self.backdrop_rect.right += dx;
            self.backdrop_rect.top += dy;
            self.backdrop_rect.bottom += dy;
        }
    }

    /// Explicitly clears all D3D11 pipeline stages that Direct2D may have dirtied on the shared
    /// `ID3D11DeviceContext` (scissor rects, depth-stencil, GS/HS/DS shaders, IA, RS, samplers).
    unsafe fn reset_d3d11_pipeline(&self, ctx: &ID3D11DeviceContext) {
        ctx.OMSetDepthStencilState(None, 0);
        ctx.RSSetScissorRects(None);
        ctx.GSSetShader(None, None);
        ctx.HSSetShader(None, None);
        ctx.DSSetShader(None, None);
        ctx.IASetInputLayout(None);
        ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.VSSetShader(&self.vs, None);
        ctx.RSSetState(&self.rast_none);
        ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
    }

    fn ensure_slot_textures(
        slot: &mut Option<BackdropTextures>,
        d3d: &ID3D11Device,
        w: u32,
        h: u32,
    ) -> bool {
        let w = w.max(1);
        let h = h.max(1);
        if let Some(t) = slot.as_ref() {
            if t.w == w && t.h == h {
                return true;
            }
        }
        *slot = None;
        let blur_w = (w / 2).clamp(1, 720);
        let blur_h = (h / 2).clamp(1, 480);

        let make_tex = |tw: u32, th: u32, bind: u32| -> Option<ID3D11Texture2D> {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: tw,
                Height: th,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: bind,
                ..Default::default()
            };
            let mut tex = None;
            unsafe { d3d.CreateTexture2D(&desc, None, Some(&mut tex)).ok()? };
            tex
        };

        unsafe {
            let rt_bind = (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0 as u32;
            let Some(raw_tex) = make_tex(w, h, rt_bind) else {
                return false;
            };
            let mut raw_srv = None;
            let mut raw_rtv = None;
            if d3d.CreateShaderResourceView(&raw_tex, None, Some(&mut raw_srv)).is_err()
                || d3d.CreateRenderTargetView(&raw_tex, None, Some(&mut raw_rtv)).is_err()
            {
                return false;
            }

            let Some(tmp_tex) = make_tex(blur_w, blur_h, rt_bind) else { return false };
            let mut tmp_srv = None;
            let mut tmp_rtv = None;
            if d3d.CreateShaderResourceView(&tmp_tex, None, Some(&mut tmp_srv)).is_err()
                || d3d.CreateRenderTargetView(&tmp_tex, None, Some(&mut tmp_rtv)).is_err()
            {
                return false;
            }

            let Some(blur_tex) = make_tex(blur_w, blur_h, rt_bind) else { return false };
            let mut blur_srv = None;
            let mut blur_rtv = None;
            if d3d.CreateShaderResourceView(&blur_tex, None, Some(&mut blur_srv)).is_err()
                || d3d.CreateRenderTargetView(&blur_tex, None, Some(&mut blur_rtv)).is_err()
            {
                return false;
            }

            *slot = Some(BackdropTextures {
                raw_srv: raw_srv.unwrap(),
                raw_rtv: raw_rtv.unwrap(),
                raw_tex,
                tmp_srv: tmp_srv.unwrap(),
                tmp_rtv: tmp_rtv.unwrap(),
                _tmp_tex: tmp_tex,
                blur_srv: blur_srv.unwrap(),
                blur_rtv: blur_rtv.unwrap(),
                _blur_tex: blur_tex,
                w,
                h,
                blur_w,
                blur_h,
            });
            true
        }
    }

    unsafe fn write_cb<T: Copy>(ctx: &ID3D11DeviceContext, buf: &ID3D11Buffer, val: &T) -> bool {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if ctx.Map(buf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped)).is_err() {
            return false;
        }
        std::ptr::copy_nonoverlapping(
            val as *const T as *const u8,
            mapped.pData as *mut u8,
            std::mem::size_of::<T>(),
        );
        ctx.Unmap(buf, 0);
        true
    }

    unsafe fn run_blur_on_slot(&self, ctx: &ID3D11DeviceContext, t: &BackdropTextures) -> bool {
        self.reset_d3d11_pipeline(ctx);
        let vp = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: t.blur_w as f32,
            Height: t.blur_h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        ctx.RSSetViewports(Some(&[vp]));
        ctx.OMSetBlendState(&self.blend_replace, None, 0xFFFF_FFFF);

        let run_pass = |ps: &ID3D11PixelShader,
                        src: &ID3D11ShaderResourceView,
                        dst: &ID3D11RenderTargetView,
                        tx_w: u32,
                        tx_h: u32,
                        spread: f32|
         -> bool {
            let cb = BlurCB {
                texel_size: [1.0 / tx_w.max(1) as f32, 1.0 / tx_h.max(1) as f32],
                spread,
                _pad: 0.0,
            };
            if !Self::write_cb(ctx, &self.cb_blur, &cb) {
                return false;
            }
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(Some(&[Some(dst.clone())]), None);
            ctx.PSSetShader(ps, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb_blur.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(src.clone())]));
            ctx.Draw(3, 0);
            true
        };

        // Pass 1 (tight Gaussian) + Pass 2 (wide optical frost): zero banding, silky glass blur
        let ok = run_pass(&self.blur_h_ps, &t.raw_srv, &t.tmp_rtv, t.w, t.h, 1.40)
            && run_pass(&self.blur_v_ps, &t.tmp_srv, &t.blur_rtv, t.blur_w, t.blur_h, 1.40)
            && run_pass(&self.blur_h_ps, &t.blur_srv, &t.tmp_rtv, t.blur_w, t.blur_h, 3.05)
            && run_pass(&self.blur_v_ps, &t.tmp_srv, &t.blur_rtv, t.blur_w, t.blur_h, 3.05);

        ctx.PSSetShaderResources(0, Some(&[None, None]));
        ctx.OMSetRenderTargets(None, None);
        ok
    }

    /// Downsamples `popup_tex.blur_srv` to a 32x18 GPU BT.709 luminance grid so adaptive
    /// dark/light ink polarity works cleanly for fallback `PrintWindow` & tests.
    unsafe fn update_popup_luma(&mut self, ctx: &ID3D11DeviceContext) {
        let (Some(t), Some(rtv), Some(lt), Some(st)) = (
            self.popup_tex.as_ref(),
            self.luma_rtv.as_ref(),
            self.luma_tex.as_ref(),
            self.luma_staging[0].as_ref(),
        ) else {
            return;
        };
        self.reset_d3d11_pipeline(ctx);
        let vp = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: LUMA_W as f32,
            Height: LUMA_H as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        ctx.RSSetViewports(Some(&[vp]));
        ctx.OMSetBlendState(&self.blend_replace, None, 0xFFFF_FFFF);
        ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
        ctx.PSSetShader(&self.blit_opaque_ps, None);
        ctx.PSSetShaderResources(0, Some(&[Some(t.blur_srv.clone())]));
        ctx.Draw(3, 0);
        ctx.PSSetShaderResources(0, Some(&[None]));
        ctx.OMSetRenderTargets(None, None);

        ctx.CopyResource(st, lt);
        self.luma_in_flight[0] = false;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if ctx.Map(st, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).is_ok() {
            let pitch = mapped.RowPitch as usize;
            let ptr = mapped.pData as *const u8;
            let mut grid = Vec::with_capacity((LUMA_W * LUMA_H) as usize);
            for y in 0..LUMA_H as usize {
                for x in 0..LUMA_W as usize {
                    let off = y * pitch + x * 4;
                    let b = *ptr.add(off) as f32 / 255.0;
                    let g = *ptr.add(off + 1) as f32 / 255.0;
                    let r = *ptr.add(off + 2) as f32 / 255.0;
                    grid.push(0.2126 * r + 0.7152 * g + 0.0722 * b);
                }
            }
            ctx.Unmap(st, 0);
            self.popup_luma_grid = grid;
        }
    }

    /// Drains any completed non-blocking luminance staging slot(s) (oldest slot first)
    /// so double-buffering can never deadlock even when a GPU frame completes out of order.
    unsafe fn drain_canvas_luma_slots(&mut self, ctx: &ID3D11DeviceContext) -> bool {
        let mut updated = false;
        let order = [self.luma_write_idx, self.luma_write_idx ^ 1];
        for idx in order {
            if !self.luma_in_flight[idx] {
                continue;
            }
            let Some(st_read) = self.luma_staging[idx].as_ref() else {
                self.luma_in_flight[idx] = false;
                continue;
            };
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if ctx
                .Map(
                    st_read,
                    0,
                    D3D11_MAP_READ,
                    D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                    Some(&mut mapped),
                )
                .is_ok()
            {
                let pitch = mapped.RowPitch as usize;
                let ptr = mapped.pData as *const u8;
                let mut grid = Vec::with_capacity((LUMA_W * LUMA_H) as usize);
                for y in 0..LUMA_H as usize {
                    for x in 0..LUMA_W as usize {
                        let off = y * pitch + x * 4;
                        let b = *ptr.add(off) as f32 / 255.0;
                        let g = *ptr.add(off + 1) as f32 / 255.0;
                        let r = *ptr.add(off + 2) as f32 / 255.0;
                        grid.push(0.2126 * r + 0.7152 * g + 0.0722 * b);
                    }
                }
                ctx.Unmap(st_read, 0);
                self.canvas_luma_grid = grid;
                self.luma_in_flight[idx] = false;
                updated = true;
            }
        }
        updated
    }

    /// Polls any in-flight staging slot with `D3D11_MAP_FLAG_DO_NOT_WAIT` without
    /// dispatching another GPU downsample (used for paused video / still images).
    pub fn poll_canvas_luma_only(&mut self, ctx: &ID3D11DeviceContext) -> bool {
        unsafe { self.drain_canvas_luma_slots(ctx) }
    }

    /// Zero-stall double-buffered 32x18 luminance readback for unified video frames:
    /// drains both staging slots (oldest first) with `D3D11_MAP_FLAG_DO_NOT_WAIT`, then
    /// dispatches a new GPU downsample into `luma_write_idx` if free.
    unsafe fn update_canvas_luma_nonblocking(&mut self, ctx: &ID3D11DeviceContext) {
        if !self.canvas_blur_valid || self.canvas_tex.is_none() || self.luma_rtv.is_none() || self.luma_tex.is_none() {
            return;
        }

        let _ = self.drain_canvas_luma_slots(ctx);

        let write_idx = self.luma_write_idx;
        if !self.luma_in_flight[write_idx] {
            let (Some(blur_srv), Some(rtv), Some(lt), Some(st_write)) = (
                self.canvas_tex.as_ref().map(|t| t.blur_srv.clone()),
                self.luma_rtv.as_ref().cloned(),
                self.luma_tex.as_ref().cloned(),
                self.luma_staging[write_idx].as_ref().cloned(),
            ) else {
                return;
            };
            self.reset_d3d11_pipeline(ctx);
            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: LUMA_W as f32,
                Height: LUMA_H as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[vp]));
            ctx.OMSetBlendState(&self.blend_replace, None, 0xFFFF_FFFF);
            ctx.OMSetRenderTargets(Some(&[Some(rtv)]), None);
            ctx.PSSetShader(&self.blit_opaque_ps, None);
            ctx.PSSetShaderResources(0, Some(&[Some(blur_srv)]));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(None, None);

            ctx.CopyResource(&st_write, &lt);
            self.luma_in_flight[write_idx] = true;
            self.luma_write_idx ^= 1;
        }
    }

    /// Ensures `canvas_tex.raw_tex` matches `(w, h)` as a D3D11 RTV+SRV video render target
    /// for native `mpv_render_context_render` (`MPV_RENDER_API_TYPE_D3D11`).
    /// Returns `(raw_tex, was_reallocated)`.
    pub fn ensure_canvas_video_target(
        &mut self,
        d3d: &ID3D11Device,
        w: u32,
        h: u32,
    ) -> Option<(ID3D11Texture2D, bool)> {
        let w = w.max(1);
        let h = h.max(1);
        let same_size = self
            .canvas_tex
            .as_ref()
            .map(|t| t.w == w && t.h == h)
            .unwrap_or(false);
        if !same_size {
            if !Self::ensure_slot_textures(&mut self.canvas_tex, d3d, w, h) {
                self.invalidate_canvas();
                return None;
            }
            self.canvas_valid = false;
            self.canvas_blur_valid = false;
            self.still_canvas_key = None;
            self.canvas_luma_grid.clear();
            self.luma_in_flight = [false, false];
        }
        self.canvas_tex
            .as_ref()
            .map(|t| (t.raw_tex.clone(), !same_size))
    }

    /// Marks `canvas_tex` valid after `mpv` rendered directly into `raw_tex`, optionally
    /// running the 2-pass blur and non-blocking double-buffered luma downsample.
    pub fn finalize_canvas_video_frame(
        &mut self,
        ctx: &ID3D11DeviceContext,
        need_blur: bool,
        update_luma: bool,
    ) -> bool {
        let Some(t) = self.canvas_tex.as_ref() else {
            self.canvas_valid = false;
            self.canvas_blur_valid = false;
            return false;
        };
        self.canvas_valid = true;
        self.still_canvas_key = None;
        if need_blur {
            let ok = unsafe { self.run_blur_on_slot(ctx, t) };
            self.canvas_blur_valid = ok;
            if ok && update_luma {
                unsafe { self.update_canvas_luma_nonblocking(ctx) };
            }
            ok
        } else {
            self.canvas_blur_valid = false;
            true
        }
    }

    /// Ensures `canvas_tex.blur_tex` is up-to-date when waking overlays over a paused video
    /// frame without re-running `mpv`.
    pub fn ensure_canvas_blur(
        &mut self,
        ctx: &ID3D11DeviceContext,
        update_luma: bool,
    ) -> bool {
        if !self.canvas_valid {
            return false;
        }
        let mut ok = self.canvas_blur_valid;
        if !ok {
            if let Some(t) = self.canvas_tex.as_ref() {
                ok = unsafe { self.run_blur_on_slot(ctx, t) };
                self.canvas_blur_valid = ok;
            }
        }
        if ok && update_luma {
            unsafe { self.update_canvas_luma_nonblocking(ctx) };
        }
        ok
    }

    /// Samples perceived BT.709 luminance (0.0..1.0) inside a DIP rectangle of the unified
    /// video canvas directly from the double-buffered 32x18 GPU luma grid.
    pub fn sample_canvas_luma(
        &self,
        x_dip: f32,
        y_dip: f32,
        w_dip: f32,
        h_dip: f32,
        win_dip_w: f32,
        win_dip_h: f32,
    ) -> Option<f32> {
        if !self.canvas_valid || self.canvas_luma_grid.len() != (LUMA_W * LUMA_H) as usize {
            return None;
        }
        let bw = win_dip_w.max(1.0);
        let bh = win_dip_h.max(1.0);
        let u0 = (x_dip / bw).clamp(0.0, 1.0);
        let v0 = (y_dip / bh).clamp(0.0, 1.0);
        let u1 = ((x_dip + w_dip) / bw).clamp(0.0, 1.0);
        let v1 = ((y_dip + h_dip) / bh).clamp(0.0, 1.0);
        if u1 <= u0 || v1 <= v0 {
            return None;
        }
        let gx0 = (u0 * LUMA_W as f32).floor().clamp(0.0, (LUMA_W - 1) as f32) as usize;
        let gy0 = (v0 * LUMA_H as f32).floor().clamp(0.0, (LUMA_H - 1) as f32) as usize;
        let gx1 = (u1 * LUMA_W as f32).ceil().clamp((gx0 + 1) as f32, LUMA_W as f32) as usize;
        let gy1 = (v1 * LUMA_H as f32).ceil().clamp((gy0 + 1) as f32, LUMA_H as f32) as usize;
        let mut sum = 0.0f32;
        let mut cnt = 0u32;
        for gy in gy0..gy1 {
            for gx in gx0..gx1 {
                sum += self.canvas_luma_grid[gy * LUMA_W as usize + gx];
                cnt += 1;
            }
        }
        if cnt > 0 { Some(sum / cnt as f32) } else { None }
    }

    /// Uploads opaque Layer 0 BGRA canvas pixels into `canvas_tex` and generates its blurred glass twin.
    pub fn upload_canvas_layer0(
        &mut self,
        d3d: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        bgra: &[u8],
        w: u32,
        h: u32,
    ) -> bool {
        if w == 0 || h == 0 || bgra.len() < (w as usize) * (h as usize) * 4 {
            self.canvas_valid = false;
            return false;
        }
        if !Self::ensure_slot_textures(&mut self.canvas_tex, d3d, w, h) {
            self.canvas_valid = false;
            return false;
        }
        let Some(t) = self.canvas_tex.as_ref() else {
            self.canvas_valid = false;
            return false;
        };
        let ok = unsafe {
            ctx.UpdateSubresource(&t.raw_tex, 0, None, bgra.as_ptr() as *const c_void, w * 4, 0);
            self.run_blur_on_slot(ctx, t)
        };
        self.canvas_valid = ok;
        self.canvas_blur_valid = ok;
        self.still_canvas_key = None;
        ok
    }

    /// Renders the GPU HLSL Empty-state background (animated mesh/aurora or solid dark) directly
    /// into `canvas_tex.raw_tex` and immediately runs the separable blur pass so floating Liquid Glass
    /// cards refract the live frame with zero CPU upload and zero latency.
    pub fn render_empty_bg_to_canvas(
        &mut self,
        d3d: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        w: u32,
        h: u32,
        time_sec: f32,
        style: EmptyBgStyle,
        theme: UiTheme,
    ) -> bool {
        if w == 0 || h == 0 {
            self.canvas_valid = false;
            return false;
        }
        if !Self::ensure_slot_textures(&mut self.canvas_tex, d3d, w, h) {
            self.canvas_valid = false;
            return false;
        }
        let Some(t) = self.canvas_tex.as_ref() else {
            self.canvas_valid = false;
            return false;
        };
        let cb = EmptyBgCB {
            params: [
                time_sec,
                if style == EmptyBgStyle::SolidDark { 1.0 } else { 0.0 },
                if theme == UiTheme::DarkSmoke { 1.0 } else { 0.0 },
                (w as f32) / (h.max(1) as f32),
            ],
        };
        let ok = unsafe {
            if !Self::write_cb(ctx, &self.cb_empty_bg, &cb) {
                self.canvas_valid = false;
                self.canvas_blur_valid = false;
                return false;
            }
            self.reset_d3d11_pipeline(ctx);
            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[vp]));
            ctx.OMSetBlendState(&self.blend_replace, None, 0xFFFF_FFFF);
            ctx.OMSetRenderTargets(Some(&[Some(t.raw_rtv.clone())]), None);
            ctx.PSSetShader(&self.empty_bg_ps, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb_empty_bg.clone())]));
            ctx.Draw(3, 0);
            ctx.OMSetRenderTargets(None, None);
            self.run_blur_on_slot(ctx, t)
        };
        self.canvas_valid = ok;
        self.canvas_blur_valid = ok;
        self.still_canvas_key = None;
        ok
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_still_image_to_canvas(
        &mut self,
        d3d: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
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
        if out_w == 0 || out_h == 0 || img_w == 0 || img_h == 0 {
            return false;
        }
        let rot_quad = ((rotate_deg.rem_euclid(360)) / 90) as u8;
        let cache_key = (
            img_id,
            out_w,
            out_h,
            (zoom * 1000.0).round() as i32,
            (pan_x * 10000.0).round() as i32,
            (pan_y * 10000.0).round() as i32,
            rot_quad,
            flip_h,
        );
        if dynamic_opt
            && self.still_img_id == img_id
            && self.canvas_valid
            && self.still_canvas_key == Some(cache_key)
        {
            if !need_blur || self.canvas_blur_valid {
                return true;
            }
            if let Some(t) = self.canvas_tex.as_ref() {
                let ok = unsafe { self.run_blur_on_slot(ctx, t) };
                self.canvas_blur_valid = ok;
                if ok && update_luma {
                    unsafe { self.update_canvas_luma_nonblocking(ctx); }
                }
                return ok;
            }
        }
        if self.still_img_id != img_id
            || self.still_img_srv.is_none()
            || self.still_img_w != img_w
            || self.still_img_h != img_h
        {
            if pbgra.len() < (img_w as usize) * (img_h as usize) * 4 {
                return false;
            }
            if self.still_img_tex.is_none() || self.still_img_w != img_w || self.still_img_h != img_h
            {
                self.still_img_srv = None;
                self.still_img_tex = None;
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: img_w,
                    Height: img_h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    ..Default::default()
                };
                let mut tex = None;
                let mut srv = None;
                unsafe {
                    if d3d.CreateTexture2D(&desc, None, Some(&mut tex)).is_err() {
                        return false;
                    }
                    let Some(tx) = tex else { return false };
                    if d3d.CreateShaderResourceView(&tx, None, Some(&mut srv)).is_err() {
                        return false;
                    }
                    self.still_img_tex = Some(tx);
                    self.still_img_srv = srv;
                }
                self.still_img_w = img_w;
                self.still_img_h = img_h;
            }
            if let Some(tx) = self.still_img_tex.as_ref() {
                unsafe {
                    ctx.UpdateSubresource(tx, 0, None, pbgra.as_ptr() as *const c_void, img_w * 4, 0);
                }
            } else {
                return false;
            }
            self.still_img_id = img_id;
        }
        if !Self::ensure_slot_textures(&mut self.canvas_tex, d3d, out_w, out_h) {
            self.canvas_valid = false;
            self.still_canvas_key = None;
            return false;
        }
        let Some(src_srv) = self.still_img_srv.clone() else {
            return false;
        };
        let raw_rtv = match self.canvas_tex.as_ref() {
            Some(t) => t.raw_rtv.clone(),
            None => return false,
        };

        let vp_aspect = out_w as f32 / out_h.max(1) as f32;
        let (eff_w, eff_h) = if rot_quad % 2 == 1 {
            (img_h, img_w)
        } else {
            (img_w, img_h)
        };
        let img_aspect = eff_w as f32 / eff_h.max(1) as f32;
        let zoom_lin = 2.0_f32.powf(zoom as f32).clamp(0.125, 16.0);
        let (sx, sy) = if img_aspect > vp_aspect {
            (1.0 / zoom_lin, (img_aspect / vp_aspect) / zoom_lin)
        } else {
            ((vp_aspect / img_aspect) / zoom_lin, 1.0 / zoom_lin)
        };
        let cb = ImageBlitCB {
            fit_pan: [sx, sy, pan_x as f32, pan_y as f32],
            img_info: [
                1.0 / img_w as f32,
                1.0 / img_h as f32,
                rot_quad as f32,
                if flip_h { 1.0 } else { 0.0 },
            ],
        };

        let ok = unsafe {
            if !Self::write_cb(ctx, &self.cb_image_blit, &cb) {
                return false;
            }
            self.reset_d3d11_pipeline(ctx);
            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: out_w as f32,
                Height: out_h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[vp]));
            ctx.OMSetBlendState(&self.blend_replace, None, 0xFFFF_FFFF);
            ctx.OMSetRenderTargets(Some(&[Some(raw_rtv)]), None);
            ctx.PSSetShader(&self.image_blit_ps, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb_image_blit.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(src_srv)]));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(None, None);
            if need_blur {
                if let Some(t) = self.canvas_tex.as_ref() {
                    self.run_blur_on_slot(ctx, t)
                } else {
                    false
                }
            } else {
                true
            }
        };
        self.canvas_valid = ok;
        self.canvas_blur_valid = ok && need_blur;
        self.still_canvas_key = if ok { Some(cache_key) } else { None };
        if ok && need_blur && update_luma {
            unsafe { self.update_canvas_luma_nonblocking(ctx); }
        }
        ok
    }

    /// Blits the opaque Layer 0 canvas (`alpha = 1.0`) directly onto `rtv`.
    pub fn blit_canvas_layer0_to_rtv(
        &self,
        ctx: &ID3D11DeviceContext,
        rtv: &ID3D11RenderTargetView,
        pw: u32,
        ph: u32,
    ) -> bool {
        let Some(t) = self.canvas_tex.as_ref().filter(|_| self.canvas_valid) else {
            return false;
        };
        unsafe {
            self.reset_d3d11_pipeline(ctx);
            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: pw.max(1) as f32,
                Height: ph.max(1) as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[vp]));
            ctx.OMSetBlendState(&self.blend_replace, None, 0xFFFF_FFFF);
            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            ctx.PSSetShader(&self.blit_opaque_ps, None);
            ctx.PSSetShaderResources(0, Some(&[Some(t.raw_srv.clone())]));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(None, None);
        }
        true
    }

    /// Premultiplied-alpha renders an in-window floating Liquid Glass pill/card (`surface_kind = 4`)
    /// directly onto Layer 0 inside `canvas_hwnd`, sampling strictly from immutable `canvas_tex`
    /// (zero feedback, zero desktop scraping, soft elevation drop shadow included).
    pub fn render_in_window_glass_to_rtv(
        &self,
        ctx: &ID3D11DeviceContext,
        rtv: &ID3D11RenderTargetView,
        win_pw: u32,
        win_ph: u32,
        dpi_scale: f32,
        rect_dip: (f32, f32, f32, f32),
        params: &GlassPassParams,
    ) -> bool {
        let Some(t) = self.canvas_tex.as_ref().filter(|_| self.canvas_valid) else {
            return false;
        };
        let scale = dpi_scale.max(0.5);
        let win_dip_w = (win_pw.max(1) as f32) / scale;
        let win_dip_h = (win_ph.max(1) as f32) / scale;
        let (rx, ry, rw, rh) = rect_dip;
        let uv_rect = [
            rx / win_dip_w.max(1.0),
            ry / win_dip_h.max(1.0),
            (rx + rw) / win_dip_w.max(1.0),
            (ry + rh) / win_dip_h.max(1.0),
        ];
        let cb = GlassCB {
            geom: [rw.max(1.0), rh.max(1.0), scale, params.corner_radius_dip],
            uv_rect,
            cursor: [
                params.cursor_dip.0 - rx,
                params.cursor_dip.1 - ry,
                params.cursor_active.clamp(0.0, 1.0),
                params.content_scale.clamp(0.85, 1.08),
            ],
            optics: [
                params.materialize.clamp(0.0, 1.0),
                params.opacity.clamp(0.0, 1.0),
                1.0,
                GlassPassParams::style_index(params.style),
            ],
            flags: [
                if params.theme == UiTheme::DarkSmoke { 1.0 } else { 0.0 },
                params.light_backdrop.clamp(0.0, 1.0),
                4.0, // InWindowCard with soft elevation drop shadow
                rx,
            ],
            client_ex: [
                ry,
                win_dip_w,
                win_dip_h,
                params.press_swell.clamp(-0.6, 0.6),
            ],
        };

        unsafe {
            if !Self::write_cb(ctx, &self.cb_glass, &cb) {
                return false;
            }
            self.reset_d3d11_pipeline(ctx);
            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: win_pw.max(1) as f32,
                Height: win_ph.max(1) as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[vp]));
            ctx.OMSetBlendState(&self.blend_premul, None, 0xFFFF_FFFF);
            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            ctx.PSSetShader(&self.glass_ps, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb_glass.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(t.raw_srv.clone()), Some(t.blur_srv.clone())]));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None, None]));
            ctx.OMSetRenderTargets(None, None);
        }
        true
    }

    /// Copies the finished opaque `canvas_hwnd` backbuffer directly into `popup_tex` in VRAM
    /// (zero CPU readback, zero `BitBlt`, zero feedback!) and runs its 2-pass blur so floating
    /// DirectComposition popups (`settings`, `menu`, `submenu`, `toast`) refract live app UI.
    pub fn capture_texture_as_popup_backdrop(
        &mut self,
        d3d: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        src_tex: &ID3D11Texture2D,
        w: u32,
        h: u32,
        screen_rect: RECT,
    ) -> bool {
        if w == 0 || h == 0 {
            self.backdrop_valid = false;
            return false;
        }
        if !Self::ensure_slot_textures(&mut self.popup_tex, d3d, w, h) {
            self.backdrop_valid = false;
            return false;
        }
        let Some(t) = self.popup_tex.as_ref() else {
            self.backdrop_valid = false;
            return false;
        };
        let ok = unsafe {
            ctx.CopyResource(&t.raw_tex, src_tex);
            self.run_blur_on_slot(ctx, t)
        };
        if ok {
            self.backdrop_rect = screen_rect;
            self.backdrop_valid = true;
        } else {
            self.backdrop_valid = false;
        }
        ok
    }

    /// Uploads raw BGRA backdrop pixels (row-major, top-down) into `popup_tex` and runs the 2-pass
    /// separable GPU Gaussian blur (`raw_tex` -> `blur_tex`).
    pub fn upload_bgra_backdrop(
        &mut self,
        d3d: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        bgra: &[u8],
        w: u32,
        h: u32,
        screen_rect: RECT,
    ) -> bool {
        if w == 0 || h == 0 || bgra.len() < (w as usize) * (h as usize) * 4 {
            self.backdrop_valid = false;
            return false;
        }
        if !Self::ensure_slot_textures(&mut self.popup_tex, d3d, w, h) {
            self.backdrop_valid = false;
            return false;
        }
        let Some(t) = self.popup_tex.as_ref() else {
            self.backdrop_valid = false;
            return false;
        };
        let ok = unsafe {
            ctx.UpdateSubresource(&t.raw_tex, 0, None, bgra.as_ptr() as *const c_void, w * 4, 0);
            self.run_blur_on_slot(ctx, t)
        };
        if ok {
            unsafe { self.update_popup_luma(ctx) };
            self.backdrop_rect = screen_rect;
            self.backdrop_valid = true;
        } else {
            self.backdrop_valid = false;
        }
        ok
    }

    /// Captures the live mpv D3D11 + RTX VSR video/image frame directly from `video_hwnd`
    /// without including any floating overlay windows (zero feedback loop, works even when occluded).
    pub fn capture_video_backdrop(
        &mut self,
        video_hwnd: HWND,
        d3d: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
    ) -> bool {
        let mut crc = RECT::default();
        let mut pt = POINT { x: 0, y: 0 };
        unsafe {
            if GetClientRect(video_hwnd, &mut crc).is_err() {
                self.backdrop_valid = false;
                return false;
            }
            let _ = ClientToScreen(video_hwnd, &mut pt);
        }
        let w = (crc.right - crc.left).max(0) as u32;
        let h = (crc.bottom - crc.top).max(0) as u32;
        if w < 16 || h < 16 {
            self.backdrop_valid = false;
            return false;
        }
        if !self.cap.ensure(w, h) {
            self.backdrop_valid = false;
            return false;
        }
        let ok = unsafe { PrintWindow(video_hwnd, self.cap.mem_dc, PW_RENDERFULLCONTENT_FLAG).as_bool() };
        if !ok {
            self.backdrop_valid = false;
            return false;
        }
        let screen_rect = RECT {
            left: pt.x,
            top: pt.y,
            right: pt.x + w as i32,
            bottom: pt.y + h as i32,
        };
        let ptr = self.cap.bits;
        let len = (w as usize) * (h as usize) * 4;
        if ptr.is_null() {
            self.backdrop_valid = false;
            return false;
        }
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        self.upload_bgra_backdrop(d3d, ctx, slice, w, h, screen_rect)
    }

    /// Samples perceived BT.709 luminance (0.0..1.0) inside `screen_rect` directly from the
    /// GPU 32x18 downsampled luminance grid (O(1), works identically for WGC and `PrintWindow`).
    pub fn sample_region_luma(&self, screen_rect: RECT) -> Option<f32> {
        if !self.backdrop_valid || self.popup_luma_grid.len() != (LUMA_W * LUMA_H) as usize {
            return None;
        }
        let bw = (self.backdrop_rect.right - self.backdrop_rect.left).max(1) as f32;
        let bh = (self.backdrop_rect.bottom - self.backdrop_rect.top).max(1) as f32;
        let u0 = ((screen_rect.left - self.backdrop_rect.left) as f32 / bw).clamp(0.0, 1.0);
        let v0 = ((screen_rect.top - self.backdrop_rect.top) as f32 / bh).clamp(0.0, 1.0);
        let u1 = ((screen_rect.right - self.backdrop_rect.left) as f32 / bw).clamp(0.0, 1.0);
        let v1 = ((screen_rect.bottom - self.backdrop_rect.top) as f32 / bh).clamp(0.0, 1.0);
        if u1 <= u0 || v1 <= v0 {
            return None;
        }
        let gx0 = (u0 * LUMA_W as f32).floor().clamp(0.0, (LUMA_W - 1) as f32) as usize;
        let gy0 = (v0 * LUMA_H as f32).floor().clamp(0.0, (LUMA_H - 1) as f32) as usize;
        let gx1 = (u1 * LUMA_W as f32).ceil().clamp((gx0 + 1) as f32, LUMA_W as f32) as usize;
        let gy1 = (v1 * LUMA_H as f32).ceil().clamp((gy0 + 1) as f32, LUMA_H as f32) as usize;
        let mut sum = 0.0f32;
        let mut cnt = 0u32;
        for gy in gy0..gy1 {
            for gx in gx0..gx1 {
                sum += self.popup_luma_grid[gy * LUMA_W as usize + gx];
                cnt += 1;
            }
        }
        if cnt > 0 { Some(sum / cnt as f32) } else { None }
    }

    /// Computes normalized backdrop UV rectangle `(u0, v0, u1, v1)` for a window's `screen_rect`.
    pub fn compute_uv_rect(&self, screen_rect: RECT) -> ([f32; 4], bool) {
        if !self.has_valid_backdrop() {
            return ([0.0, 0.0, 1.0, 1.0], false);
        }
        let bw = (self.backdrop_rect.right - self.backdrop_rect.left) as f32;
        let bh = (self.backdrop_rect.bottom - self.backdrop_rect.top) as f32;
        if bw < 1.0 || bh < 1.0 {
            return ([0.0, 0.0, 1.0, 1.0], false);
        }
        let u0 = (screen_rect.left - self.backdrop_rect.left) as f32 / bw;
        let v0 = (screen_rect.top - self.backdrop_rect.top) as f32 / bh;
        let u1 = (screen_rect.right - self.backdrop_rect.left) as f32 / bw;
        let v1 = (screen_rect.bottom - self.backdrop_rect.top) as f32 / bh;
        ([u0, v0, u1, v1], true)
    }

    /// Renders the physical Liquid Glass optical shader for a standalone `WS_POPUP` DirectComposition
    /// window directly into `rtv`, reading strictly from `popup_tex`.
    pub fn render_glass_to_rtv(
        &self,
        ctx: &ID3D11DeviceContext,
        rtv: &ID3D11RenderTargetView,
        win_pw: u32,
        win_ph: u32,
        cli_dip_w: f32,
        cli_dip_h: f32,
        off_x_px: f32,
        off_y_px: f32,
        dpi_scale: f32,
        params: &GlassPassParams,
    ) -> bool {
        let scale = dpi_scale.max(0.5);
        let is_sheet = params.surface_kind == 2 || params.surface_kind == 3;
        let (uv_rect, has_bg) = if is_sheet {
            ([0.0, 0.0, 1.0, 1.0], false)
        } else {
            self.compute_uv_rect(params.screen_rect)
        };
        let cb = GlassCB {
            geom: [cli_dip_w, cli_dip_h, scale, params.corner_radius_dip],
            uv_rect,
            cursor: [
                params.cursor_dip.0,
                params.cursor_dip.1,
                params.cursor_active.clamp(0.0, 1.0),
                params.content_scale.clamp(0.85, 1.08),
            ],
            optics: [
                params.materialize.clamp(0.0, 1.0),
                params.opacity.clamp(0.0, 1.0),
                if has_bg { 1.0 } else { 0.0 },
                GlassPassParams::style_index(params.style),
            ],
            flags: [
                if params.theme == UiTheme::DarkSmoke { 1.0 } else { 0.0 },
                params.light_backdrop.clamp(0.0, 1.0),
                params.surface_kind as f32,
                off_x_px / scale,
            ],
            client_ex: [
                off_y_px / scale,
                win_pw as f32 / scale,
                win_ph as f32 / scale,
                params.press_swell.clamp(-0.6, 0.6),
            ],
        };

        unsafe {
            self.reset_d3d11_pipeline(ctx);
            let clear = [0.0f32, 0.0, 0.0, 0.0];
            ctx.ClearRenderTargetView(rtv, &clear);
            if !Self::write_cb(ctx, &self.cb_glass, &cb) {
                return false;
            }
            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: win_pw.max(1) as f32,
                Height: win_ph.max(1) as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[vp]));
            ctx.OMSetBlendState(&self.blend_replace, None, 0xFFFF_FFFF);
            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            ctx.PSSetShader(&self.glass_ps, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb_glass.clone())]));
            if let Some(t) = self.popup_tex.as_ref().filter(|_| has_bg) {
                ctx.PSSetShaderResources(0, Some(&[Some(t.raw_srv.clone()), Some(t.blur_srv.clone())]));
            } else {
                ctx.PSSetShaderResources(0, Some(&[None, None]));
            }
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None, None]));
            ctx.OMSetRenderTargets(None, None);
        }
        true
    }

    #[cfg(test)]
    pub fn read_popup_raw_bgra(&self, d3d: &ID3D11Device, ctx: &ID3D11DeviceContext) -> Option<(u32, u32, Vec<u8>)> {
        let t = self.popup_tex.as_ref().filter(|_| self.backdrop_valid)?;
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            t.raw_tex.GetDesc(&mut desc);
            let w = desc.Width;
            let h = desc.Height;
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            let mut staging = None;
            d3d.CreateTexture2D(&desc, None, Some(&mut staging)).ok()?;
            let staging = staging?;
            ctx.CopyResource(&staging, &t.raw_tex);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).ok()?;
            let row = mapped.RowPitch as usize;
            let ptr = mapped.pData as *const u8;
            let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
            for y in 0..h as usize {
                std::ptr::copy_nonoverlapping(
                    ptr.add(y * row),
                    out.as_mut_ptr().add(y * (w as usize) * 4),
                    (w as usize) * 4,
                );
            }
            ctx.Unmap(&staging, 0);
            Some((w, h, out))
        }
    }
}
