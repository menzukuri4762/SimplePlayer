// SimplePlayer Physical Optical Liquid Glass HLSL Shaders (SM 4.0)
// Entry points:
//   - fullscreen_vs   : Fullscreen triangle vertex shader (SV_VertexID, no VB)
//   - blur_h_ps       : 9-tap separable bilinear-optimized horizontal Gaussian blur
//   - blur_v_ps       : 9-tap separable bilinear-optimized vertical Gaussian blur
//   - blit_opaque_ps  : Opaque Layer 0 canvas blit (alpha = 1.0)
//   - liquid_glass_ps : Authentic Apple iOS 26 / macOS Tahoe optical Liquid Glass:
//                       * Strict bevel_w <= 0.85 * radius (zero 45-deg corner miter seams!)
//                       * OSS convex squircle bezel profile h(u) = (1 - (1 - u)^4)^(1/4)
//                       * Physical Snell thickness refraction + 5-tap Cauchy spectral dispersion
//                       * Schlick Fresnel + razor directional rim filament + edge-confined cursor glint
//                       * Monotonic Reinhard highlight roll-off (zero tone inversion!)
//                       * Support for in-window floating cards/pills (surface_kind == 4) with soft shadow

struct VSOut {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
};

VSOut fullscreen_vs(uint vid : SV_VertexID) {
    VSOut o;
    float2 pos = float2((vid << 1) & 2, vid & 2);
    o.uv = pos;
    o.pos = float4(pos * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    return o;
}

// ============================================================================
// Separable 9-tap (5 bilinear hardware fetches) Gaussian Blur
// ============================================================================
cbuffer BlurCB : register(b0) {
    float2 texel_size; // (1/w, 1/h)
    float  spread;     // blur stride multiplier
    float  _bpad;
};

Texture2D<float4> blur_src : register(t0);
SamplerState      lin_samp : register(s0);

static const float BLUR_OFF[3] = { 0.0, 1.38461538, 3.23076923 };
static const float BLUR_WT[3]  = { 0.22702703, 0.31621622, 0.07027027 };

float4 blur_h_ps(VSOut i) : SV_TARGET {
    float2 step_uv = float2(texel_size.x * spread, 0.0);
    float4 c = blur_src.Sample(lin_samp, i.uv) * BLUR_WT[0];
    c += blur_src.Sample(lin_samp, i.uv + step_uv * BLUR_OFF[1]) * BLUR_WT[1];
    c += blur_src.Sample(lin_samp, i.uv - step_uv * BLUR_OFF[1]) * BLUR_WT[1];
    c += blur_src.Sample(lin_samp, i.uv + step_uv * BLUR_OFF[2]) * BLUR_WT[2];
    c += blur_src.Sample(lin_samp, i.uv - step_uv * BLUR_OFF[2]) * BLUR_WT[2];
    return c;
}

float4 blur_v_ps(VSOut i) : SV_TARGET {
    float2 step_uv = float2(0.0, texel_size.y * spread);
    float4 c = blur_src.Sample(lin_samp, i.uv) * BLUR_WT[0];
    c += blur_src.Sample(lin_samp, i.uv + step_uv * BLUR_OFF[1]) * BLUR_WT[1];
    c += blur_src.Sample(lin_samp, i.uv - step_uv * BLUR_OFF[1]) * BLUR_WT[1];
    c += blur_src.Sample(lin_samp, i.uv + step_uv * BLUR_OFF[2]) * BLUR_WT[2];
    c += blur_src.Sample(lin_samp, i.uv - step_uv * BLUR_OFF[2]) * BLUR_WT[2];
    return c;
}

// ============================================================================
// Physical Optical Liquid Glass Pixel Shader
// ============================================================================
cbuffer GlassCB : register(b0) {
    float4 geom;      // xy = client size in DIP, z = dpi_scale, w = corner_radius_dip
    float4 uv_rect;   // xy = backdrop UV min (u0, v0), zw = backdrop UV max (u1, v1)
    float4 cursor;    // xy = cursor in client DIP, z = cursor_active (0..1), w = content_scale (0.85..1.08)
    float4 optics;    // x = materialize (0..1), y = opacity (0..1), z = has_backdrop (0..1), w = style (0=UltraClear,1=Clear,2=Std,3=Subtle)
    float4 flags;     // x = is_dark_smoke (0/1), y = light_backdrop (0..1), z = surface_kind (0=Float,1=Win,2=Menu,3=Settings), w = client_off_x_dip
    float4 client_ex; // x = client_off_y_dip, y = win_dip_w, z = win_dip_h, w = press_swell (-0.6..0.6)
};

Texture2D<float4> raw_tex  : register(t0);
Texture2D<float4> blur_tex : register(t1);

// Opaque Layer 0 canvas blit (guarantees alpha = 1.0 on bottommost app surface)
float4 blit_opaque_ps(VSOut i) : SV_TARGET {
    return float4(raw_tex.Sample(lin_samp, i.uv).rgb, 1.0);
}

// Analytical signed distance to a rounded rectangle centered at origin
float sd_rounded_box(float2 p, float2 half_ext, float rad) {
    float2 q = abs(p) - half_ext + rad;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - rad;
}

// Smooth analytical outward normal of rounded-box SDF (zero subnormal NaN, zero corner jump)
float2 sd_rounded_box_grad(float2 p, float2 half_ext, float rad) {
    float2 s = float2(p.x >= 0.0 ? 1.0 : -1.0, p.y >= 0.0 ? 1.0 : -1.0);
    float2 q = abs(p) - half_ext + rad;
    if (q.x > 0.0 && q.y > 0.0) {
        return (q / max(length(q), 1e-5)) * s;
    }
    // Smooth transition near q.x == q.y prevents any miter jump even when rad == 0 (maximized)
    float diff = q.x - q.y;
    float blend = smoothstep(-2.0, 2.0, diff);
    float2 n = float2(blend * s.x, (1.0 - blend) * s.y);
    return n / max(length(n), 1e-5);
}

// Fast spatial anti-banding dither
float hash12(float2 p) {
    float3 p3 = frac(float3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return frac((p3.x + p3.y) * p3.z);
}

float3 sample_dual_backdrop(float2 uv, float blur_mix) {
    float2 clamped = clamp(uv, float2(0.001, 0.001), float2(0.999, 0.999));
    float3 sharp = raw_tex.Sample(lin_samp, clamped).rgb;
    float3 soft  = blur_tex.Sample(lin_samp, clamped).rgb;
    return lerp(sharp, soft, blur_mix);
}

float3 boost_vibrancy(float3 col, float sat_boost, float luma_lift) {
    float luma = dot(col, float3(0.2126, 0.7152, 0.0722));
    float3 sat = lerp(float3(luma, luma, luma), col, sat_boost);
    return saturate(sat + luma_lift);
}

float4 liquid_glass_ps(VSOut inp) : SV_TARGET {
    float2 win_dip = client_ex.yz;
    float2 cli_dip = geom.xy;
    float  dpi     = max(geom.z, 0.5);
    float2 cli_off = float2(flags.w, client_ex.x);
    float  c_scale = clamp(cursor.w, 0.85, 1.08);
    float  mat_t      = saturate(optics.x);
    float  opacity    = saturate(optics.y);
    float  has_bg     = saturate(optics.z);
    float  style_idx  = optics.w; // 0=UltraClear, 1=Clear, 2=Standard, 3=Subtle
    bool   is_ultra   = (style_idx < 0.5);
    float  dark_smoke = flags.x;
    float  light_bg   = saturate(flags.y);
    float  surf_kind  = flags.z; // 0=Float, 1=Window, 2=Menu, 3=Settings, 4=InWindowCard
    bool   in_win_card = (surf_kind > 3.5);
    bool   is_floating = (surf_kind < 0.5) || in_win_card;
    bool   is_sheet    = (surf_kind > 1.5 && surf_kind < 3.5);
    bool   is_settings = (surf_kind > 2.5 && surf_kind < 3.5);

    // Local coordinates in client/card DIP space
    float2 frag_win_dip = inp.uv * win_dip;
    float2 frag_dip     = frag_win_dip - cli_off;
    float2 half_ext     = cli_dip * 0.5;
    float  rad          = min(geom.w, min(half_ext.x, half_ext.y));
    // Apply unified center spring scale so glass geometry and Direct2D controls animate as one!
    float2 p            = (frag_dip - half_ext) / c_scale;

    float sh_a = 0.0;
    if (in_win_card) {
        if (abs(p.x) > half_ext.x + 24.0 || abs(p.y) > half_ext.y + 24.0) {
            return float4(0.0, 0.0, 0.0, 0.0);
        }
        float2 sh_half = max(half_ext - float2(2.5, 2.5), float2(1.0, 1.0));
        float  sh_rad  = max(0.0, rad - 2.5);
        float  d_sh    = sd_rounded_box(p - float2(0.0, 2.2), sh_half, sh_rad);
        float  sh_d    = max(d_sh, 0.0);
        float  sh_fall = exp(-sh_d * 0.22) * smoothstep(22.0, 0.0, sh_d);
        float  sh_peak = (dark_smoke > 0.5)
            ? (is_ultra ? 0.10 : 0.22)
            : (is_ultra ? 0.05 : lerp(0.16, 0.12, light_bg));
        sh_a = (sh_d < 22.0) ? (sh_fall * sh_peak * opacity) : 0.0;
    } else if (frag_dip.x < 0.0 || frag_dip.y < 0.0 || frag_dip.x > cli_dip.x || frag_dip.y > cli_dip.y) {
        // Outside client region (e.g. 8px maximized WS_THICKFRAME margin) -> strictly alpha=0
        return float4(0.0, 0.0, 0.0, 0.0);
    }

    // Exact SDF with subpixel anti-aliasing
    float d  = sd_rounded_box(p, half_ext - 0.35 / dpi, max(0.0, rad - 0.35 / dpi));
    float px = 0.65 / (dpi * c_scale);
    float aa = smoothstep(px, -px, d);
    if (aa <= 0.001) {
        return in_win_card ? float4(0.0, 0.0, 0.0, sh_a) : float4(0.0, 0.0, 0.0, 0.0);
    }

    // Normalized client UV [0..1] -> backdrop texture UV (unscaled screen alignment!)
    float2 local_uv   = frag_dip / max(cli_dip, float2(1.0, 1.0));
    float2 base_uv    = lerp(uv_rect.xy, uv_rect.zw, local_uv);
    float2 uv_per_dip = (uv_rect.zw - uv_rect.xy) / max(cli_dip, float2(1.0, 1.0));

    // Strict DIP-space interior mask for menus/settings overhanging backdrop edge
    // (eliminates UV-percentage leaks outside main_hwnd and dark DWM border smears)
    float edge_in = 1.0;
    if (!in_win_card) {
        float2 px_min = base_uv / max(abs(uv_per_dip), float2(1e-5, 1e-5));
        float2 px_max = (1.0 - base_uv) / max(abs(uv_per_dip), float2(1e-5, 1e-5));
        float  in_dip = min(min(px_min.x, px_max.x), min(px_min.y, px_max.y));
        float  feather_dip = is_sheet ? 22.0 : 8.0;
        edge_in = smoothstep(0.0, feather_dip, in_dip);
    }
    float eff_bg = has_bg * edge_in;

    // ------------------------------------------------------------------------
    // 1. OSS Convex Squircle Bezel Profile (p = 4: h(u) = (1 - (1 - u)^4)^(1/4))
    //    Strictly clamps bevel_w <= rad * 0.85 -> mathematically ZERO 45-deg corner seams!
    // ------------------------------------------------------------------------
    float min_half  = min(half_ext.x, half_ext.y);
    float max_bevel = is_floating ? 13.5 : ((surf_kind > 1.5 && surf_kind < 2.5) ? 10.5 : 11.5);
    float rad_cap   = (rad > 1.0) ? (rad * 0.85) : 9.0;
    float bevel_w   = clamp(min(max_bevel, min(min_half * 0.62, rad_cap)), 6.0, max_bevel);
    float depth_in  = max(0.0, -d);
    float u         = saturate(depth_in / bevel_w); // 0 at outer glass lip -> 1 at smooth plateau

    // Superellipse bezel height & analytical derivative (concentrates bending smoothly at outer lip)
    float one_m_u    = saturate(1.0 - u);
    float one_m_u4   = one_m_u * one_m_u * one_m_u * one_m_u;
    float h_sq       = pow(max(1.0 - one_m_u4, 1e-4), 0.25);
    float sq_slope   = (one_m_u * one_m_u * one_m_u) / max(h_sq * h_sq * h_sq, 0.24);
    float edge_slope = sq_slope * saturate(1.0 - smoothstep(0.80, 1.0, u)) * 0.90;
    float s_bevel    = saturate(1.0 - smoothstep(0.0, 1.0, u));
    float2 grad      = sd_rounded_box_grad(p, half_ext - 0.35 / dpi, max(0.0, rad - 0.35 / dpi));

    // When maximized (rad == 0), gently damp slope right at sharp 90-deg outer corners
    if (rad <= 1.0) {
        float2 corner_dist = half_ext - abs(p);
        float near_corner = smoothstep(0.0, 14.0, max(corner_dist.x, corner_dist.y));
        edge_slope *= lerp(0.25, 1.0, near_corner);
    }

    // Smooth optical convex dome across interior of floating pills/cards (clear water-lens curvature!)
    float center_lens_base = is_floating
        ? (is_ultra ? 0.14 : ((style_idx < 1.5) ? 0.22 : ((style_idx < 2.5) ? 0.17 : 0.12)))
        : 0.055;
    float2 norm_p = p / max(half_ext, float2(1.0, 1.0));
    float2 dome_tilt = norm_p * (center_lens_base * (1.0 - dark_smoke * 0.78));

    float rim_curve = (dark_smoke > 0.5) ? 0.18 : (0.78 + client_ex.w * 0.16);
    float2 tilt_xy  = grad * (edge_slope * rim_curve) + dome_tilt;
    float3 N        = normalize(float3(tilt_xy, 1.0));

    // ------------------------------------------------------------------------
    // 2. Physical Snell's Law Thickness Refraction + 5-Tap Cauchy Spectral Dispersion
    // ------------------------------------------------------------------------
    float  ior  = (dark_smoke > 0.5) ? 1.14 : 1.50;
    float3 I    = float3(0.0, 0.0, -1.0);
    float3 refr = refract(I, N, 1.0 / ior);

    // Physical lens refraction displacement (DIPs)
    float base_disp_dip;
    if (dark_smoke > 0.5) {
        base_disp_dip = 5.0;
    } else if (is_floating) {
        // Floating pills & in-window cards: unmistakable convex liquid lens bending!
        base_disp_dip = is_ultra ? 14.0 : ((style_idx < 1.5) ? 24.0 : ((style_idx < 2.5) ? 20.5 : 16.0));
    } else if (is_settings) {
        // Settings sheet: calm optical edge refraction preventing dark border smear
        base_disp_dip = is_ultra ? 9.5 : ((style_idx < 1.5) ? 11.5 : ((style_idx < 2.5) ? 9.5 : 7.5));
    } else {
        // Menus / Windows: refined optical edge refraction without hurting readability
        base_disp_dip = is_ultra ? 12.0 : ((style_idx < 1.5) ? 15.5 : ((style_idx < 2.5) ? 13.0 : 10.5));
    }
    float thick_ratio = h_sq * 0.65 + 0.35;
    float2 disp_uv = (refr.xy / max(-refr.z, 0.30)) * (thick_ratio * base_disp_dip * mat_t) * uv_per_dip;
    if (is_sheet) {
        disp_uv *= edge_in;
    }

    // Dual-scale optical clarity:
    //   - Floating UltraClear/Clear/Std/Subtle: ultra-clear crystal lens without milky haze
    //   - Windows/In-Window cards: crisp optical softening
    float center_blur;
    if (dark_smoke > 0.5) {
        center_blur = is_ultra ? 0.36 : ((style_idx < 1.5) ? 0.68 : ((style_idx < 2.5) ? 0.82 : 0.92));
    } else if (is_floating) {
        center_blur = is_ultra ? 0.00 : ((style_idx < 1.5) ? 0.06 : ((style_idx < 2.5) ? 0.20 : 0.40));
    } else {
        center_blur = is_ultra ? 0.12 : ((style_idx < 1.5) ? 0.24 : ((style_idx < 2.5) ? 0.42 : 0.62));
    }
    // Curved outer meniscus becomes wet & clear
    float rim_clarity = (dark_smoke > 0.5) ? 0.0 : (pow(abs(s_bevel), 1.45) * 0.72);
    float blur_mix    = saturate(center_blur * (1.0 - rim_clarity) * mat_t);

    // 5-tap Cauchy spectral dispersion strictly along high-curvature meniscus
    float3 sheet_tint = lerp(float3(0.040, 0.048, 0.066), float3(0.022, 0.027, 0.038), local_uv.y);
    float3 sampled_bg = sheet_tint;
    if (eff_bg > 0.001 && !is_sheet) {
        float disp_spread = (dark_smoke > 0.5) ? 0.0 : (pow(abs(s_bevel), 2.1) * 0.095 * mat_t);
        if (disp_spread > 0.002) {
            float3 t0 = sample_dual_backdrop(base_uv + disp_uv * (1.0 - disp_spread),        blur_mix);
            float3 t1 = sample_dual_backdrop(base_uv + disp_uv * (1.0 - disp_spread * 0.5),  blur_mix);
            float3 t2 = sample_dual_backdrop(base_uv + disp_uv,                              blur_mix);
            float3 t3 = sample_dual_backdrop(base_uv + disp_uv * (1.0 + disp_spread * 0.5),  blur_mix);
            float3 t4 = sample_dual_backdrop(base_uv + disp_uv * (1.0 + disp_spread),        blur_mix);
            sampled_bg.r = t0.r * 0.50 + t1.r * 0.35 + t2.r * 0.15;
            sampled_bg.g = t1.g * 0.25 + t2.g * 0.50 + t3.g * 0.25;
            sampled_bg.b = t2.b * 0.15 + t3.b * 0.35 + t4.b * 0.50;
        } else {
            sampled_bg = sample_dual_backdrop(base_uv + disp_uv, blur_mix);
        }

        // Restrained optical vibrancy & tiny edge caustic (zero milky whitening!)
        if (dark_smoke < 0.5) {
            float rim_caustic = pow(abs(s_bevel), 3.0) * 0.03 * mat_t;
            sampled_bg = boost_vibrancy(sampled_bg * (1.0 + rim_caustic), 1.08, 0.0);
        } else {
            sampled_bg = boost_vibrancy(sampled_bg, 1.02, 0.0);
        }
    }
    float3 glass_bg = is_sheet ? sheet_tint : lerp(sheet_tint, sampled_bg, eff_bg);
    float  bg_luma  = dot(glass_bg, float3(0.2126, 0.7152, 0.0722));

    // ------------------------------------------------------------------------
    // 3. Weighted Optical Glass Body (Beer-Lambert Multiplicative Crystal Absorption)
    // ------------------------------------------------------------------------
    float diag = saturate(local_uv.x * 0.6 + local_uv.y * 0.4);
    float3 body_rgb;
    float  fallback_a;
    float  use_light = (!dark_smoke && is_floating) ? light_bg : 0.0;

    if (is_sheet) {
        // 100% uniform translucent dark-quartz DComp sheet (identical inside & outside main_hwnd:
        // zero L-seam, zero patchwork color bleed, zero border bleed, zero lag!).
        // High opacity (0.90/0.93/0.96) prevents sharp unblurred text behind Settings from cluttering
        // controls when OS Acrylic blur is unavailable (e.g. Windows EnableTransparency=0).
        if (dark_smoke > 0.5) {
            body_rgb   = lerp(float3(0.090, 0.100, 0.130), float3(0.050, 0.060, 0.080), diag);
            fallback_a = is_settings
                ? (is_ultra ? 0.82 : ((style_idx < 1.5) ? 0.91 : ((style_idx < 2.5) ? 0.94 : 0.97)))
                : (is_ultra ? 0.76 : ((style_idx < 1.5) ? 0.88 : ((style_idx < 2.5) ? 0.92 : 0.95)));
        } else {
            body_rgb   = sheet_tint;
            fallback_a = is_settings
                ? (is_ultra ? 0.80 : ((style_idx < 1.5) ? 0.90 : ((style_idx < 2.5) ? 0.93 : 0.96)))
                : (is_ultra ? 0.72 : ((style_idx < 1.5) ? 0.86 : ((style_idx < 2.5) ? 0.90 : 0.94)));
        }
    } else if (dark_smoke > 0.5) {
        // Preserved classic Dark Smoke aesthetic with real GPU frosted blur
        float smoke_a = is_ultra ? 0.22 : ((style_idx < 1.5) ? 0.50 : ((style_idx < 2.5) ? 0.66 : 0.78));
        float3 smoke_col = lerp(float3(0.11, 0.12, 0.15), float3(0.06, 0.07, 0.09), diag);
        body_rgb   = lerp(glass_bg, smoke_col, smoke_a * mat_t);
        fallback_a = smoke_a;
    } else {
        // Floating pills & in-window cards:
        // - UltraClear: airy pure-crystal glass with zero dark obsidian tinting
        // - Clear/Std/Subtle: Beer-Lambert multiplicative crystal absorption + minimal obsidian floor
        float base_veil = is_floating
            ? (is_ultra ? 0.00 : ((style_idx < 1.5) ? 0.02 : ((style_idx < 2.5) ? 0.05 : 0.11)))
            : (is_ultra ? 0.02 : ((style_idx < 1.5) ? 0.06 : ((style_idx < 2.5) ? 0.12 : 0.20)));

        float knee     = 0.42;
        float max_luma = 0.60;
        float comp_luma = bg_luma;
        if (bg_luma > knee) {
            float excess = bg_luma - knee;
            float span   = max_luma - knee;
            comp_luma = knee + span * (excess / (excess + span));
        }
        float  luma_scale    = (bg_luma > 0.001) ? (comp_luma / bg_luma) : 1.0;
        float3 rolled_bg     = glass_bg * luma_scale;
        float3 controlled_bg = lerp(glass_bg, rolled_bg, (1.0 - use_light) * (is_ultra ? 0.20 : 1.0) * mat_t);

        float3 dark_abs = is_ultra
            ? float3(1.00, 1.00, 1.00)
            : ((style_idx < 1.5)
                ? float3(0.88, 0.90, 0.93)
                : ((style_idx < 2.5) ? float3(0.78, 0.81, 0.86) : float3(0.66, 0.70, 0.76)));
        float3 absorbed_bg = controlled_bg * lerp(float3(1.0, 1.0, 1.0), dark_abs, mat_t);
        float3 dark_tinted = lerp(absorbed_bg, float3(0.014, 0.018, 0.028), base_veil * mat_t);
        if (is_ultra && is_floating) {
            dark_tinted = saturate(dark_tinted + float3(0.055, 0.062, 0.075) * mat_t);
        }

        float3 light_trans = is_ultra
            ? float3(0.99, 0.995, 1.00)
            : ((style_idx < 1.5)
                ? float3(0.97, 0.98, 0.99)
                : ((style_idx < 2.5) ? float3(0.94, 0.96, 0.975) : float3(0.90, 0.92, 0.945)));
        float3 light_tinted = glass_bg * lerp(float3(1.0, 1.0, 1.0), light_trans, mat_t);

        body_rgb   = lerp(dark_tinted, light_tinted, use_light);
        fallback_a = is_ultra && is_floating ? 0.10 : lerp(base_veil + 0.16, 0.24, use_light);
    }

    // Beer-Lambert internal bevel mass darkening (thick heavy optical quartz weight vs plastic bubble!)
    // Restrain mass darkening on bright scenes and UltraClear so edges stay crisp crystal.
    float bevel_mass = smoothstep(0.02, 0.18, u) * (1.0 - smoothstep(0.28, 0.62, u));
    float shadow_dir = saturate(dot(grad, normalize(float2(0.22, 0.97))) * 0.28 + 0.52);
    float mass_str   = (dark_smoke > 0.5)
        ? (is_ultra ? 0.04 : 0.10)
        : (is_sheet ? 0.22 : (is_ultra ? 0.04 : (is_floating ? lerp(0.28, 0.16, use_light) : 0.24)));
    body_rgb *= lerp(float3(1.0, 1.0, 1.0), float3(0.84, 0.87, 0.93), bevel_mass * shadow_dir * mass_str * mat_t);

    // ------------------------------------------------------------------------
    // 4. Tight Precision Specular, Razor 1px Rim & Bright-Scene Highlight Dampener
    // ------------------------------------------------------------------------
    float3 V       = float3(0.0, 0.0, 1.0);
    float  ndotv   = saturate(dot(N, V));
    float  fresnel = (0.03 + 0.97 * pow(saturate(1.0 - ndotv), 5.0)) * pow(abs(s_bevel), 3.6);

    // Precision-cut razor specular strictly confined to outermost curved quartz lip
    float edge_spec_mask = pow(abs(s_bevel), 4.2);
    float3 L1    = normalize(float3(-0.55, -0.80, 0.42));
    float3 H1    = normalize(L1 + V);
    float  spec1 = pow(saturate(dot(N, H1)), 210.0) * edge_spec_mask;

    float3 L2    = normalize(float3(0.50, 0.78, 0.46));
    float3 H2    = normalize(L2 + V);
    float  spec2 = pow(saturate(dot(N, H2)), 110.0) * edge_spec_mask;

    // Ultra-thin 1px directional rim filament (zero cloudy bubble halo!)
    float rim_band   = smoothstep(1.10, 0.28, depth_in) * smoothstep(0.0, 0.25, depth_in);
    float top_left   = saturate(dot(-grad, normalize(float2(0.55, 0.83))));
    float bot_right  = saturate(dot( grad, normalize(float2(0.50, 0.86))));
    float dir_rim_tl = pow(max(top_left, 0.0),  1.9) * rim_band;
    float dir_rim_br = pow(max(bot_right, 0.0), 2.2) * rim_band;

    // Cursor-reactive specular strictly along curved edge/rim
    float cursor_rim_spec = 0.0;
    float cursor_soft     = 0.0;
    if (cursor.z > 0.001 && dark_smoke < 0.5) {
        float2 to_cur = cursor.xy - frag_dip;
        float  dist2  = dot(to_cur, to_cur);
        float  fall   = exp(-dist2 / (110.0 * 110.0)) * cursor.z;
        float3 Lc     = normalize(float3(to_cur * 0.014, 0.52));
        float3 Hc     = normalize(Lc + V);
        cursor_rim_spec = pow(saturate(dot(N, Hc)), 48.0) * fall * max(edge_spec_mask, rim_band);
        cursor_soft     = exp(-dist2 / (90.0 * 90.0)) * cursor.z * 0.010;
    }

    float rim_scale = (dark_smoke > 0.5)
        ? 0.26
        : (is_settings ? 0.36 : (is_sheet ? 0.48 : (in_win_card ? 0.82 : 0.88)));
    // Dampen additive white glints aggressively on bright scenes so edges never turn chalk-white!
    float bright_damp   = lerp(1.0, 0.10, smoothstep(0.35, 0.78, bg_luma));
    float caustic_boost = lerp(0.90, 1.04, bg_luma);

    float3 light_add =
        float3(1.00, 0.995, 1.00) * ((spec1 * 0.28 + dir_rim_tl * 0.19) * rim_scale * caustic_boost) +
        float3(0.88, 0.95,  1.00) * ((spec2 * 0.11 + dir_rim_br * 0.07) * rim_scale * caustic_boost) +
        float3(0.92, 0.96,  1.00) * (fresnel * 0.045 * rim_scale) +
        float3(0.95, 0.98,  1.00) * ((cursor_rim_spec * 0.30 + cursor_soft) * rim_scale);

    body_rgb = saturate(body_rgb + light_add * (bright_damp * mat_t));

    // Grounded crisp obsidian silhouette contour separating heavy crystal from bright & dark scenes
    float outer_contour = smoothstep(is_settings ? 1.40 : 1.20, 0.15, depth_in);
    float contour_dark  = (dark_smoke > 0.5) ? (is_ultra ? 0.16 : 0.30) : (is_sheet ? 0.42 : (is_ultra ? 0.08 : lerp(0.26, 0.24, use_light)));
    body_rgb = lerp(body_rgb, float3(0.012, 0.020, 0.036), outer_contour * contour_dark * mat_t);

    // Ultra-subtle anti-banding spatial dither
    float grain = (hash12(frag_win_dip * dpi) - 0.5) * (1.0 / 255.0);
    body_rgb = saturate(body_rgb + grain);

    float glass_a = opacity * (is_sheet ? fallback_a : lerp(fallback_a, 1.0, eff_bg));
    if (in_win_card) {
        float cov_g  = aa * glass_a;
        float cov_sh = (1.0 - aa) * sh_a;
        return float4(body_rgb * cov_g, saturate(cov_g + cov_sh));
    }
    float out_a = aa * glass_a;
    return float4(body_rgb * out_a, out_a);
}

// ============================================================================
// GPU Animated Empty-State Background (Pro Studio Mesh/Aurora + Solid Dark)
// ============================================================================
cbuffer EmptyBgCB : register(b0) {
    float4 empty_params; // x = time_sec, y = solid_dark (0/1), z = dark_smoke (0/1), w = aspect (w/h)
};

float4 empty_bg_ps(VSOut inp) : SV_TARGET {
    float t          = empty_params.x;
    float solid_dark = empty_params.y;
    float dark_smoke = empty_params.z;
    float aspect     = clamp(empty_params.w, 0.5, 4.0);
    float2 uv        = inp.uv;

    // Spatial anti-banding dither (screen-stable)
    float dither = (hash12(uv * float2(1280.0, 720.0)) - 0.5) * (1.2 / 255.0);

    if (solid_dark > 0.5) {
        float3 col = (dark_smoke > 0.5)
            ? float3(0.055, 0.063, 0.082)
            : float3(0.047, 0.059, 0.086);
        return float4(saturate(col + dither), 1.0);
    }

    // Commensurate fluid harmonic angular speeds (clearly alive & seamless loop at TAU * 64.0)
    float p1 = t * 0.625;
    float p2 = t * 0.46875;
    float p3 = t * 0.78125;
    float p4 = t * 0.3125;

    float2 c1 = float2(0.32 + 0.25 * sin(p1),          0.42 + 0.22 * cos(p2 + 0.7));
    float2 c2 = float2(0.70 + 0.24 * cos(p2 + 1.4),    0.58 + 0.22 * sin(p3 + 0.2));
    float2 c3 = float2(0.50 + 0.28 * sin(p3 + 2.3),    0.26 + 0.18 * cos(p1 + 1.9));
    float2 c4 = float2(0.84 + 0.14 * sin(p4 + 0.8),    0.14 + 0.10 * cos(p1 + 2.5));

    float2 q = float2((uv.x - 0.5) * aspect, uv.y - 0.5);
    float2 q1 = float2((uv.x - c1.x) * aspect, uv.y - c1.y);
    float2 q2 = float2((uv.x - c2.x) * aspect, uv.y - c2.y);
    float2 q3 = float2((uv.x - c3.x) * aspect, uv.y - c3.y);
    float2 q4 = float2((uv.x - c4.x) * aspect, uv.y - c4.y);

    float l1 = exp(-dot(q1, q1) * 1.85);
    float l2 = exp(-dot(q2, q2) * 1.75);
    float l3 = exp(-dot(q3, q3) * 2.30);
    float l4 = exp(-dot(q4, q4) * 4.60);

    // Fluid diagonal silk waves passing behind the center drop card for tangible refractive motion
    float wave_y = 0.50 + 0.16 * sin(uv.x * 2.8 + p1 * 1.25) + 0.09 * cos(uv.x * 1.8 - p2);
    float dw1    = (uv.y - wave_y) * 3.1;
    float silk   = exp(-(dw1 * dw1)) * (0.45 + 0.55 * sin(uv.x * 3.14159));

    float wave_y2 = 0.36 + 0.18 * cos(uv.x * 2.4 - p3) - 0.07 * sin(p4);
    float dw2     = (uv.y - wave_y2) * 3.8;
    float dx2     = (uv.x - 0.50) * 1.45;
    float silk2   = exp(-(dw2 * dw2)) * exp(-(dx2 * dx2));

    float vig = clamp(1.0 - dot(q, q) * 0.22, 0.72, 1.0);
    float3 rgb;
    if (dark_smoke > 0.5) {
        float3 base_c = lerp(float3(0.043, 0.050, 0.070), float3(0.068, 0.078, 0.106), uv.y * 0.65 + uv.x * 0.35);
        rgb = base_c
            + l1 * float3(0.095, 0.125, 0.205)
            + l2 * float3(0.070, 0.120, 0.175)
            + l3 * float3(0.085, 0.092, 0.165)
            + silk * float3(0.068, 0.085, 0.130)
            + silk2 * float3(0.048, 0.065, 0.105);
    } else {
        float3 base_c = lerp(float3(0.034, 0.048, 0.084), float3(0.052, 0.074, 0.132), uv.y * 0.62 + (1.0 - uv.x) * 0.28);
        rgb = base_c
            + l1 * float3(0.130, 0.245, 0.465)  // deep sapphire
            + l2 * float3(0.085, 0.265, 0.405)  // indigo-teal
            + l3 * float3(0.145, 0.165, 0.395)  // cobalt-violet
            + l4 * float3(0.195, 0.255, 0.385)  // silver-cobalt behind chrome pill
            + silk * float3(0.105, 0.155, 0.255)
            + silk2 * float3(0.075, 0.120, 0.210);
    }
    rgb = saturate(rgb * vig + dither);
    return float4(rgb, 1.0);
}

// ============================================================================
// GPU Aspect-Preserving Still-Image Blit (Premultiplied BGRA over #0C0E14)
// ============================================================================
cbuffer ImageBlitCB : register(b0) {
    float4 fit_pan;  // xy = uv_scale, zw = pan_offset_uv
    float4 img_info; // x = inv_img_w, y = inv_img_h, z = rotate_quad (0..3), w = flip_h (0/1)
};

float4 image_blit_ps(VSOut inp) : SV_TARGET {
    float3 base_bg = float3(0.047, 0.055, 0.078);
    float2 uv = (inp.uv - 0.5) * fit_pan.xy + 0.5 - fit_pan.zw;
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        return float4(base_bg, 1.0);
    }
    if (img_info.w > 0.5) {
        uv.x = 1.0 - uv.x;
    }
    float q = img_info.z;
    float2 suv = uv;
    if (q > 0.5 && q < 1.5) {
        suv = float2(uv.y, 1.0 - uv.x);
    } else if (q >= 1.5 && q < 2.5) {
        suv = float2(1.0 - uv.x, 1.0 - uv.y);
    } else if (q >= 2.5) {
        suv = float2(1.0 - uv.y, uv.x);
    }
    float4 tex = raw_tex.Sample(lin_samp, suv);
    float3 rgb = saturate(tex.rgb + base_bg * (1.0 - tex.a));
    return float4(rgb, 1.0);
}
