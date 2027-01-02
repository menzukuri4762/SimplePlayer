use std::time::Instant;

/// Second-order damped harmonic spring for organic Apple-style UI motion.
#[derive(Debug, Clone, Copy)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub stiffness: f32,
    pub damping: f32,
}

impl Spring {
    pub fn new(initial: f32, response_sec: f32, damping_ratio: f32) -> Self {
        let omega = std::f32::consts::TAU / response_sec.max(0.05);
        let stiffness = omega * omega;
        let damping = 2.0 * damping_ratio.clamp(0.3, 1.5) * omega;
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
            stiffness,
            damping,
        }
    }

    pub fn set_target(&mut self, t: f32) {
        self.target = t;
    }

    pub fn snap(&mut self, v: f32) {
        self.value = v;
        self.target = v;
        self.velocity = 0.0;
    }

    pub fn impulse(&mut self, v: f32) {
        self.velocity += v;
    }

    /// Semi-implicit Euler step with sub-stepping for unconditional stability at any frame rate.
    /// Returns `true` if still animating.
    pub fn step(&mut self, dt: f32) -> bool {
        let dt = dt.clamp(0.0, 0.05);
        if dt <= 0.0 {
            return self.is_active();
        }
        let sub_steps = if dt > 0.02 { 2 } else { 1 };
        let h = dt / sub_steps as f32;
        for _ in 0..sub_steps {
            let force = (self.target - self.value) * self.stiffness - self.velocity * self.damping;
            self.velocity += force * h;
            self.value += self.velocity * h;
        }
        if (self.target - self.value).abs() < 0.0012 && self.velocity.abs() < 0.008 {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }

    pub fn is_active(&self) -> bool {
        (self.target - self.value).abs() >= 0.0012 || self.velocity.abs() >= 0.008
    }
}

/// Frame-rate-independent exponential smoothing (ideal for fades, hover glow, track expand).
#[derive(Debug, Clone, Copy)]
pub struct SmoothVal {
    pub value: f32,
    pub target: f32,
    pub speed_in: f32,
    pub speed_out: f32,
}

impl SmoothVal {
    pub fn new(initial: f32, speed_in: f32, speed_out: f32) -> Self {
        Self {
            value: initial,
            target: initial,
            speed_in,
            speed_out,
        }
    }

    pub fn set_target(&mut self, t: f32) {
        self.target = t;
    }

    pub fn snap(&mut self, v: f32) {
        self.value = v;
        self.target = v;
    }

    pub fn step(&mut self, dt: f32) -> bool {
        let dt = dt.clamp(0.0, 0.05);
        let diff = self.target - self.value;
        if diff.abs() < 0.0015 {
            self.value = self.target;
            return false;
        }
        let spd = if diff > 0.0 { self.speed_in } else { self.speed_out };
        let alpha = 1.0 - (-spd * dt).exp();
        self.value += diff * alpha;
        if (self.target - self.value).abs() < 0.0015 {
            self.value = self.target;
            false
        } else {
            true
        }
    }

    pub fn is_active(&self) -> bool {
        (self.target - self.value).abs() >= 0.0015
    }
}

/// Soft asymptotic rubber-band resistance past `[min, max]` (capped at ±0.16).
pub fn rubber_band(x: f32, min: f32, max: f32) -> f32 {
    if x < min {
        let excess = x - min; // negative
        min + (excess / (1.0 + excess.abs() * 2.2)).clamp(-0.16, 0.0)
    } else if x > max {
        let excess = x - max; // positive
        max + (excess / (1.0 + excess.abs() * 2.2)).clamp(0.0, 0.16)
    } else {
        x
    }
}

/// All live 60/120fps UI springs, materialization fades, micro-interactions, and cursor optics.
#[derive(Debug, Clone)]
pub struct UiAnimState {
    pub last_tick: Instant,
    pub elapsed_sec: f32,

    // 1. Floating video/image overlay materialization & vertical slide
    pub overlay_alpha: SmoothVal,
    pub overlay_slide: Spring, // 0.0 = resting visible, 1.0 = shifted slightly off-axis while hidden

    // 2. Toast OSD smooth pop & soft dissolve
    pub toast_alpha: SmoothVal,
    pub toast_scale: Spring,

    // 3. Settings sheet, playlist panel & context menus
    pub settings_alpha: SmoothVal,
    pub settings_scale: Spring,
    pub playlist_alpha: SmoothVal,
    pub playlist_scroll_y: SmoothVal,
    pub info_alpha: SmoothVal,
    pub info_scale: Spring,
    pub info_scroll_y: SmoothVal,
    pub menu_alpha: SmoothVal,
    pub submenu_alpha: SmoothVal,

    // 4. Seek thumbnail preview smooth fade + horizontal glide
    pub thumb_alpha: SmoothVal,
    pub thumb_x: SmoothVal,
    pub thumb_x_seeded: bool,

    // 5. Tactile control micro-animations
    pub seek_hover_t: SmoothVal,
    pub seek_wave_amp: SmoothVal,
    pub seek_wave_phase: f32,
    pub vol_hover_t: SmoothVal,
    pub vol_display: SmoothVal,
    pub press_swell: Spring, // 0.0 idle, -0.55 pressed
    pub play_pulse: Spring,  // elastic pulse on play/pause toggle
    pub art_swipe_x: Spring, // horizontal swipe offset for album art track switch
    pub art_xfade_t: SmoothVal, // 0.0 -> 1.0 album art crossfade on track change
    pub accent_r: SmoothVal,
    pub accent_g: SmoothVal,
    pub accent_b: SmoothVal,
    pub accent_seeded: bool,
    pub seek_ripple_t: SmoothVal,    // 0.0 -> 1.0 edge double-tap / rapid seek ripple
    pub hold_speed_alpha: SmoothVal, // hold-to-2x top badge fade
    pub zoom_anim: Spring,           // smooth zoom (log2 scale, 0.0 = 100%)
    pub pan_x_anim: Spring,          // smooth pan X
    pub pan_y_anim: Spring,          // smooth pan Y

    // 6. Settings sliding glass pill, draggable segments, content crossfade & toggle knobs
    pub settings_tab_pos: Spring, // 0.0..4.0 across 5 tabs
    pub settings_tab_press: SmoothVal,
    pub settings_tab_stretch: SmoothVal,
    pub settings_content_t: SmoothVal,
    pub settings_content_dir: f32,
    pub settings_scroll_y: SmoothVal,
    pub seg_pos: [Spring; 48],
    pub seg_press: [SmoothVal; 48],
    pub toggle_t: [SmoothVal; 48],
    pub toggle_press: [SmoothVal; 48],

    // 6b. Context menu & submenu gliding hover highlight pill
    pub menu_hover_y: Spring,
    pub menu_hover_a: SmoothVal,
    pub menu_hover_seeded: bool,
    pub submenu_hover_y: Spring,
    pub submenu_hover_a: SmoothVal,
    pub submenu_hover_seeded: bool,

    // 7. Continuous adaptive scene luminance (0.0 dark <-> 1.0 bright snow/white sky)
    pub luma_title: SmoothVal,
    pub luma_chrome: SmoothVal,
    pub luma_bottom: SmoothVal,
    pub luma_toast: SmoothVal,

    // 8. Cursor-reactive specular highlight per active surface (DIP coordinates)
    pub cur_main: (f32, f32),
    pub cur_main_a: SmoothVal,
    pub cur_title: (f32, f32),
    pub cur_title_a: SmoothVal,
    pub cur_chrome: (f32, f32),
    pub cur_chrome_a: SmoothVal,
    pub cur_bottom: (f32, f32),
    pub cur_bottom_a: SmoothVal,
    pub cur_menu: (f32, f32),
    pub cur_menu_a: SmoothVal,
    pub cur_submenu: (f32, f32),
    pub cur_submenu_a: SmoothVal,
    pub cur_settings: (f32, f32),
    pub cur_settings_a: SmoothVal,
    pub cur_playlist: (f32, f32),
    pub cur_playlist_a: SmoothVal,
    pub cur_info: (f32, f32),
    pub cur_info_a: SmoothVal,
}

impl Default for UiAnimState {
    fn default() -> Self {
        Self {
            last_tick: Instant::now(),
            elapsed_sec: 0.0,
            overlay_alpha: SmoothVal::new(1.0, 12.0, 7.5),
            overlay_slide: Spring::new(0.0, 0.30, 0.90),
            toast_alpha: SmoothVal::new(0.0, 18.0, 9.5),
            toast_scale: Spring::new(0.94, 0.22, 0.78),
            settings_alpha: SmoothVal::new(0.0, 14.0, 11.0),
            settings_scale: Spring::new(0.95, 0.28, 0.88),
            playlist_alpha: SmoothVal::new(0.0, 18.0, 14.0),
            playlist_scroll_y: SmoothVal::new(0.0, 22.0, 22.0),
            info_alpha: SmoothVal::new(0.0, 16.0, 12.0),
            info_scale: Spring::new(0.95, 0.26, 0.88),
            info_scroll_y: SmoothVal::new(0.0, 22.0, 22.0),
            menu_alpha: SmoothVal::new(0.0, 22.0, 18.0),
            submenu_alpha: SmoothVal::new(0.0, 22.0, 18.0),
            thumb_alpha: SmoothVal::new(0.0, 18.0, 14.0),
            thumb_x: SmoothVal::new(0.0, 24.0, 24.0),
            thumb_x_seeded: false,
            seek_hover_t: SmoothVal::new(0.0, 18.0, 12.0),
            seek_wave_amp: SmoothVal::new(0.0, 10.0, 8.0),
            seek_wave_phase: 0.0,
            vol_hover_t: SmoothVal::new(0.0, 18.0, 12.0),
            vol_display: SmoothVal::new(80.0, 20.0, 20.0),
            press_swell: Spring::new(0.0, 0.16, 0.74),
            play_pulse: Spring::new(0.0, 0.22, 0.65),
            art_swipe_x: Spring::new(0.0, 0.24, 0.82),
            art_xfade_t: SmoothVal::new(1.0, 10.5, 10.5),
            accent_r: SmoothVal::new(0.26, 9.0, 9.0),
            accent_g: SmoothVal::new(0.62, 9.0, 9.0),
            accent_b: SmoothVal::new(1.0, 9.0, 9.0),
            accent_seeded: false,
            seek_ripple_t: SmoothVal::new(1.0, 4.6, 4.6),
            hold_speed_alpha: SmoothVal::new(0.0, 18.0, 12.0),
            zoom_anim: Spring::new(0.0, 0.18, 0.92),
            pan_x_anim: Spring::new(0.0, 0.18, 0.92),
            pan_y_anim: Spring::new(0.0, 0.18, 0.92),
            settings_tab_pos: Spring::new(0.0, 0.28, 0.84),
            settings_tab_press: SmoothVal::new(0.0, 22.0, 14.0),
            settings_tab_stretch: SmoothVal::new(0.0, 24.0, 12.0),
            settings_content_t: SmoothVal::new(1.0, 14.0, 14.0),
            settings_content_dir: 1.0,
            settings_scroll_y: SmoothVal::new(0.0, 20.0, 20.0),
            seg_pos: [Spring::new(0.0, 0.26, 0.84); 48],
            seg_press: [SmoothVal::new(0.0, 22.0, 14.0); 48],
            toggle_t: [SmoothVal::new(0.0, 18.0, 18.0); 48],
            toggle_press: [SmoothVal::new(0.0, 24.0, 14.0); 48],
            menu_hover_y: Spring::new(0.0, 0.16, 0.86),
            menu_hover_a: SmoothVal::new(0.0, 20.0, 14.0),
            menu_hover_seeded: false,
            submenu_hover_y: Spring::new(0.0, 0.16, 0.86),
            submenu_hover_a: SmoothVal::new(0.0, 20.0, 14.0),
            submenu_hover_seeded: false,
            luma_title: SmoothVal::new(0.0, 8.5, 7.5),
            luma_chrome: SmoothVal::new(0.0, 8.5, 7.5),
            luma_bottom: SmoothVal::new(0.0, 8.5, 7.5),
            luma_toast: SmoothVal::new(0.0, 8.5, 7.5),
            cur_main: (0.0, 0.0),
            cur_main_a: SmoothVal::new(0.0, 14.0, 8.0),
            cur_title: (0.0, 0.0),
            cur_title_a: SmoothVal::new(0.0, 14.0, 8.0),
            cur_chrome: (0.0, 0.0),
            cur_chrome_a: SmoothVal::new(0.0, 14.0, 8.0),
            cur_bottom: (0.0, 0.0),
            cur_bottom_a: SmoothVal::new(0.0, 14.0, 8.0),
            cur_menu: (0.0, 0.0),
            cur_menu_a: SmoothVal::new(0.0, 16.0, 10.0),
            cur_submenu: (0.0, 0.0),
            cur_submenu_a: SmoothVal::new(0.0, 16.0, 10.0),
            cur_settings: (0.0, 0.0),
            cur_settings_a: SmoothVal::new(0.0, 14.0, 8.0),
            cur_playlist: (0.0, 0.0),
            cur_playlist_a: SmoothVal::new(0.0, 14.0, 8.0),
            cur_info: (0.0, 0.0),
            cur_info_a: SmoothVal::new(0.0, 14.0, 8.0),
        }
    }
}

impl UiAnimState {
    /// Advances all active springs and smoothers by wall-clock `dt` (clamped <= 50ms).
    /// Returns `true` if any visual value changed or is still in motion.
    pub fn tick(&mut self) -> bool {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32().clamp(0.001, 0.05);
        self.last_tick = now;
        self.elapsed_sec = (self.elapsed_sec + dt) % 3600.0;

        let mut active = false;
        active |= self.overlay_alpha.step(dt);
        active |= self.overlay_slide.step(dt);
        active |= self.toast_alpha.step(dt);
        active |= self.toast_scale.step(dt);
        active |= self.settings_alpha.step(dt);
        active |= self.settings_scale.step(dt);
        active |= self.playlist_alpha.step(dt);
        active |= self.playlist_scroll_y.step(dt);
        active |= self.info_alpha.step(dt);
        active |= self.info_scale.step(dt);
        active |= self.info_scroll_y.step(dt);
        active |= self.menu_alpha.step(dt);
        active |= self.submenu_alpha.step(dt);
        active |= self.thumb_alpha.step(dt);
        active |= self.thumb_x.step(dt);
        active |= self.seek_hover_t.step(dt);
        active |= self.seek_wave_amp.step(dt);
        if self.seek_wave_amp.value > 0.01 {
            self.seek_wave_phase = (self.seek_wave_phase + dt * 4.4) % std::f32::consts::TAU;
        }
        active |= self.vol_hover_t.step(dt);
        active |= self.vol_display.step(dt);
        active |= self.press_swell.step(dt);
        active |= self.play_pulse.step(dt);
        active |= self.art_swipe_x.step(dt);
        active |= self.art_xfade_t.step(dt);
        active |= self.accent_r.step(dt);
        active |= self.accent_g.step(dt);
        active |= self.accent_b.step(dt);
        active |= self.seek_ripple_t.step(dt);
        active |= self.hold_speed_alpha.step(dt);
        active |= self.zoom_anim.step(dt);
        active |= self.pan_x_anim.step(dt);
        active |= self.pan_y_anim.step(dt);
        active |= self.settings_tab_pos.step(dt);
        active |= self.settings_tab_press.step(dt);
        active |= self.settings_tab_stretch.step(dt);
        active |= self.settings_content_t.step(dt);
        active |= self.settings_scroll_y.step(dt);
        for s in &mut self.seg_pos {
            active |= s.step(dt);
        }
        for p in &mut self.seg_press {
            active |= p.step(dt);
        }
        for t in &mut self.toggle_t {
            active |= t.step(dt);
        }
        for p in &mut self.toggle_press {
            active |= p.step(dt);
        }
        active |= self.menu_hover_y.step(dt);
        active |= self.menu_hover_a.step(dt);
        active |= self.submenu_hover_y.step(dt);
        active |= self.submenu_hover_a.step(dt);
        active |= self.luma_title.step(dt);
        active |= self.luma_chrome.step(dt);
        active |= self.luma_bottom.step(dt);
        active |= self.luma_toast.step(dt);
        active |= self.cur_main_a.step(dt);
        active |= self.cur_title_a.step(dt);
        active |= self.cur_chrome_a.step(dt);
        active |= self.cur_bottom_a.step(dt);
        active |= self.cur_menu_a.step(dt);
        active |= self.cur_submenu_a.step(dt);
        active |= self.cur_settings_a.step(dt);
        active |= self.cur_playlist_a.step(dt);
        active |= self.cur_info_a.step(dt);
        active
    }

    pub fn is_main_animating(&self) -> bool {
        self.overlay_alpha.is_active()
            || self.overlay_slide.is_active()
            || self.toast_alpha.is_active()
            || self.toast_scale.is_active()
            || self.thumb_alpha.is_active()
            || self.thumb_x.is_active()
            || self.seek_hover_t.is_active()
            || self.seek_wave_amp.is_active()
            || self.vol_hover_t.is_active()
            || self.vol_display.is_active()
            || self.press_swell.is_active()
            || self.play_pulse.is_active()
            || self.art_swipe_x.is_active()
            || self.art_xfade_t.is_active()
            || self.accent_r.is_active()
            || self.accent_g.is_active()
            || self.accent_b.is_active()
            || self.seek_ripple_t.is_active()
            || self.hold_speed_alpha.is_active()
            || self.zoom_anim.is_active()
            || self.pan_x_anim.is_active()
            || self.pan_y_anim.is_active()
            || self.luma_title.is_active()
            || self.luma_chrome.is_active()
            || self.luma_bottom.is_active()
            || self.luma_toast.is_active()
            || self.cur_main_a.is_active()
            || self.cur_title_a.is_active()
            || self.cur_chrome_a.is_active()
            || self.cur_bottom_a.is_active()
    }

    pub fn is_settings_animating(&self) -> bool {
        self.settings_alpha.is_active()
            || self.settings_scale.is_active()
            || self.settings_tab_pos.is_active()
            || self.settings_tab_press.is_active()
            || self.settings_tab_stretch.is_active()
            || self.settings_content_t.is_active()
            || self.settings_scroll_y.is_active()
            || self.seg_pos.iter().any(|s| s.is_active())
            || self.seg_press.iter().any(|p| p.is_active())
            || self.toggle_t.iter().any(|t| t.is_active())
            || self.toggle_press.iter().any(|p| p.is_active())
            || self.cur_settings_a.is_active()
    }

    pub fn is_playlist_animating(&self) -> bool {
        self.playlist_alpha.is_active()
            || self.playlist_scroll_y.is_active()
            || self.cur_playlist_a.is_active()
    }

    pub fn is_info_animating(&self) -> bool {
        self.info_alpha.is_active()
            || self.info_scale.is_active()
            || self.info_scroll_y.is_active()
            || self.cur_info_a.is_active()
    }

    pub fn is_menu_animating(&self) -> bool {
        self.menu_alpha.is_active()
            || self.submenu_alpha.is_active()
            || self.menu_hover_y.is_active()
            || self.menu_hover_a.is_active()
            || self.submenu_hover_y.is_active()
            || self.submenu_hover_a.is_active()
            || self.cur_menu_a.is_active()
            || self.cur_submenu_a.is_active()
    }

    pub fn is_animating(&self) -> bool {
        self.is_main_animating()
            || self.is_settings_animating()
            || self.is_playlist_animating()
            || self.is_info_animating()
            || self.is_menu_animating()
    }

    /// Snaps all segmented control pill positions to current config (called when Settings opens).
    pub fn seed_segments(&mut self, indices: &[f32]) {
        for (i, &idx) in indices.iter().enumerate().take(self.seg_pos.len()) {
            self.seg_pos[i].snap(idx);
        }
    }

    /// Snaps all toggle switch positions to current config (called when Settings opens).
    pub fn seed_toggles(&mut self, values: &[bool]) {
        for (i, &b) in values.iter().enumerate().take(self.toggle_t.len()) {
            self.toggle_t[i].snap(if b { 1.0 } else { 0.0 });
        }
    }

    pub fn set_toggle_target(&mut self, idx: usize, on: bool) {
        if idx < self.toggle_t.len() {
            self.toggle_t[idx].set_target(if on { 1.0 } else { 0.0 });
        }
    }

    pub fn toggle_value(&self, idx: usize, fallback: bool) -> f32 {
        if idx < self.toggle_t.len() {
            self.toggle_t[idx].value
        } else if fallback {
            1.0
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_converges_smoothly_without_divergence() {
        let mut s = Spring::new(0.0, 0.24, 0.82);
        s.set_target(1.0);
        let mut steps = 0;
        while s.step(1.0 / 60.0) && steps < 240 {
            assert!(s.value.is_finite());
            assert!(s.value >= -0.05 && s.value <= 1.25);
            steps += 1;
        }
        assert!(!s.is_active(), "Spring must settle within 4s (took {} steps)", steps);
        assert!((s.value - 1.0).abs() < 1e-4);
    }

    #[test]
    fn smooth_val_converges_and_clamps_large_dt() {
        let mut v = SmoothVal::new(0.0, 14.0, 8.5);
        v.set_target(1.0);
        assert!(v.step(5.0)); // clamped to 0.05s
        assert!(v.value > 0.3 && v.value < 0.7);
        for _ in 0..80 {
            v.step(1.0 / 60.0);
        }
        assert!(!v.is_active());
        assert_eq!(v.value, 1.0);
    }

    #[test]
    fn rubber_band_clamps_and_stays_monotonic() {
        assert_eq!(rubber_band(1.5, 0.0, 3.0), 1.5);
        assert!(rubber_band(-0.2, 0.0, 3.0) < 0.0 && rubber_band(-0.2, 0.0, 3.0) > -0.16);
        assert!(rubber_band(-5.0, 0.0, 3.0) >= -0.16);
        assert!(rubber_band(3.2, 0.0, 3.0) > 3.0 && rubber_band(3.2, 0.0, 3.0) < 3.16);
        assert!(rubber_band(10.0, 0.0, 3.0) <= 3.16);
    }

    #[test]
    fn spring_momentum_overshoots_gently_and_settles() {
        let mut s = Spring::new(0.0, 0.28, 0.84);
        s.set_target(1.0);
        s.impulse(6.0);
        let mut max_v = 0.0f32;
        for _ in 0..240 {
            s.step(1.0 / 120.0);
            max_v = max_v.max(s.value);
            assert!(s.value.is_finite());
        }
        assert!(max_v > 0.99 && max_v < 1.35, "max_v={}", max_v);
        assert!(!s.is_active());
    }
}
