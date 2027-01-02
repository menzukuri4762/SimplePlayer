use crate::config::{EqPreset, UiLanguage};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use std::fs;
use std::path::Path;

pub const EQ_MAX_BANDS: usize = 24;
pub const EQ_MAX_GRAPHIC_POINTS: usize = 128;
pub const EQ_MAX_PROFILES: usize = 64;
pub const EQ_MAX_IMPORT_BYTES: u64 = 512 * 1024;

pub const EQ_GEQ_FREQS: [f32; 10] = [
    31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EqFilterType {
    Peaking,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
}

impl Default for EqFilterType {
    fn default() -> Self {
        Self::Peaking
    }
}

impl EqFilterType {
    pub const ALL: &'static [EqFilterType] = &[
        EqFilterType::Peaking,
        EqFilterType::LowShelf,
        EqFilterType::HighShelf,
        EqFilterType::LowPass,
        EqFilterType::HighPass,
    ];

    pub fn short_code(self) -> &'static str {
        match self {
            EqFilterType::Peaking => "PK",
            EqFilterType::LowShelf => "LSC",
            EqFilterType::HighShelf => "HSC",
            EqFilterType::LowPass => "LP",
            EqFilterType::HighPass => "HP",
        }
    }

    pub fn apo_code(self) -> &'static str {
        match self {
            EqFilterType::Peaking => "PK",
            EqFilterType::LowShelf => "LSC",
            EqFilterType::HighShelf => "HSC",
            EqFilterType::LowPass => "LPQ",
            EqFilterType::HighPass => "HPQ",
        }
    }

    pub fn uses_gain(self) -> bool {
        matches!(
            self,
            EqFilterType::Peaking | EqFilterType::LowShelf | EqFilterType::HighShelf
        )
    }

    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (lang, self) {
            (UiLanguage::Japanese, EqFilterType::Peaking) => "ピーキング (PK)",
            (UiLanguage::Japanese, EqFilterType::LowShelf) => "ローシェルフ (LSC)",
            (UiLanguage::Japanese, EqFilterType::HighShelf) => "ハイシェルフ (HSC)",
            (UiLanguage::Japanese, EqFilterType::LowPass) => "ローパス (LP)",
            (UiLanguage::Japanese, EqFilterType::HighPass) => "ハイパス (HP)",
            (UiLanguage::English, EqFilterType::Peaking) => "Peaking (PK)",
            (UiLanguage::English, EqFilterType::LowShelf) => "Low Shelf (LSC)",
            (UiLanguage::English, EqFilterType::HighShelf) => "High Shelf (HSC)",
            (UiLanguage::English, EqFilterType::LowPass) => "Low Pass (LP)",
            (UiLanguage::English, EqFilterType::HighPass) => "High Pass (HP)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub filter_type: EqFilterType,
    pub freq_hz: f32,
    #[serde(default)]
    pub gain_db: f32,
    #[serde(default = "default_q")]
    pub q: f32,
}

fn default_q() -> f32 {
    1.41
}

impl EqBand {
    pub fn peaking(freq_hz: f32, gain_db: f32, q: f32) -> Self {
        Self {
            enabled: true,
            filter_type: EqFilterType::Peaking,
            freq_hz,
            gain_db,
            q,
        }
        .sanitized()
    }

    pub fn sanitized(mut self) -> Self {
        self.freq_hz = if self.freq_hz.is_finite() {
            self.freq_hz.clamp(20.0, 20_000.0)
        } else {
            1000.0
        };
        self.gain_db = if self.gain_db.is_finite() {
            self.gain_db.clamp(-24.0, 24.0)
        } else {
            0.0
        };
        self.q = if self.q.is_finite() {
            self.q.clamp(0.1, 18.0)
        } else {
            1.41
        };
        self
    }

    /// Pre-computes biquad coefficients once for fast multi-frequency curve evaluation.
    pub fn compile(&self, sample_rate: f64) -> Option<CompiledBiquad> {
        if !self.enabled {
            return None;
        }
        let fc = (self.freq_hz as f64).clamp(20.0, (sample_rate * 0.49).max(20.0));
        let q = (self.q as f64).clamp(0.1, 18.0);
        let gain = (self.gain_db as f64).clamp(-24.0, 24.0);
        if self.filter_type.uses_gain() && gain.abs() < 0.001 {
            return None;
        }

        let w0 = 2.0 * PI * fc / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);
        let a_lin = 10.0_f64.powf(gain / 40.0);

        let (b0, b1, b2, a0, a1, a2) = match self.filter_type {
            EqFilterType::Peaking => (
                1.0 + alpha * a_lin,
                -2.0 * cos_w0,
                1.0 - alpha * a_lin,
                1.0 + alpha / a_lin,
                -2.0 * cos_w0,
                1.0 - alpha / a_lin,
            ),
            EqFilterType::LowShelf => {
                let s = 2.0 * a_lin.sqrt() * alpha;
                (
                    a_lin * ((a_lin + 1.0) - (a_lin - 1.0) * cos_w0 + s),
                    2.0 * a_lin * ((a_lin - 1.0) - (a_lin + 1.0) * cos_w0),
                    a_lin * ((a_lin + 1.0) - (a_lin - 1.0) * cos_w0 - s),
                    (a_lin + 1.0) + (a_lin - 1.0) * cos_w0 + s,
                    -2.0 * ((a_lin - 1.0) + (a_lin + 1.0) * cos_w0),
                    (a_lin + 1.0) + (a_lin - 1.0) * cos_w0 - s,
                )
            }
            EqFilterType::HighShelf => {
                let s = 2.0 * a_lin.sqrt() * alpha;
                (
                    a_lin * ((a_lin + 1.0) + (a_lin - 1.0) * cos_w0 + s),
                    -2.0 * a_lin * ((a_lin - 1.0) + (a_lin + 1.0) * cos_w0),
                    a_lin * ((a_lin + 1.0) + (a_lin - 1.0) * cos_w0 - s),
                    (a_lin + 1.0) - (a_lin - 1.0) * cos_w0 + s,
                    2.0 * ((a_lin - 1.0) - (a_lin + 1.0) * cos_w0),
                    (a_lin + 1.0) - (a_lin - 1.0) * cos_w0 - s,
                )
            }
            EqFilterType::LowPass => (
                (1.0 - cos_w0) * 0.5,
                1.0 - cos_w0,
                (1.0 - cos_w0) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            ),
            EqFilterType::HighPass => (
                (1.0 + cos_w0) * 0.5,
                -(1.0 + cos_w0),
                (1.0 + cos_w0) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            ),
        };
        Some(CompiledBiquad { b0, b1, b2, a0, a1, a2 })
    }

    /// Evaluates biquad magnitude response in dB at `freq_hz` (Audio EQ Cookbook).
    #[cfg(test)]
    pub fn response_db(&self, freq_hz: f64, sample_rate: f64) -> f64 {
        let Some(c) = self.compile(sample_rate) else {
            return 0.0;
        };
        let w = 2.0 * PI * freq_hz.clamp(1.0, sample_rate * 0.499) / sample_rate;
        c.response_db_at_omega(w.cos(), -w.sin(), (2.0 * w).cos(), -(2.0 * w).sin())
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CompiledBiquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a0: f64,
    a1: f64,
    a2: f64,
}

impl CompiledBiquad {
    #[inline]
    pub fn response_db_at_omega(&self, cw1: f64, sw1: f64, cw2: f64, sw2: f64) -> f64 {
        let num_re = self.b0 + self.b1 * cw1 + self.b2 * cw2;
        let num_im = self.b1 * sw1 + self.b2 * sw2;
        let den_re = self.a0 + self.a1 * cw1 + self.a2 * cw2;
        let den_im = self.a1 * sw1 + self.a2 * sw2;
        let num_mag2 = num_re * num_re + num_im * num_im;
        let den_mag2 = (den_re * den_re + den_im * den_im).max(1e-24);
        let mag2 = (num_mag2 / den_mag2).max(1e-12);
        10.0 * mag2.log10()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphicEqPoint {
    pub freq_hz: f32,
    pub gain_db: f32,
}

impl GraphicEqPoint {
    pub fn sanitized(mut self) -> Self {
        self.freq_hz = if self.freq_hz.is_finite() {
            self.freq_hz.clamp(20.0, 20_000.0)
        } else {
            1000.0
        };
        self.gain_db = if self.gain_db.is_finite() {
            self.gain_db.clamp(-24.0, 24.0)
        } else {
            0.0
        };
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EqProfile {
    pub name: String,
    #[serde(default)]
    pub preamp_db: f32,
    #[serde(default = "default_true")]
    pub auto_preamp: bool,
    #[serde(default)]
    pub bands: Vec<EqBand>,
    #[serde(default)]
    pub graphic_points: Vec<GraphicEqPoint>,
}

impl Default for EqProfile {
    fn default() -> Self {
        Self::default_10band()
    }
}

impl EqProfile {
    pub fn default_10band() -> Self {
        Self {
            name: "Custom".into(),
            preamp_db: 0.0,
            auto_preamp: true,
            bands: EQ_GEQ_FREQS
                .iter()
                .map(|&f| EqBand::peaking(f, 0.0, 1.41))
                .collect(),
            graphic_points: Vec::new(),
        }
    }

    pub fn from_preset(preset: EqPreset) -> Self {
        let mut p = Self::default_10band();
        p.name = preset.label(UiLanguage::English).to_string();
        match preset {
            EqPreset::Flat => {}
            EqPreset::BassBoost => {
                p.bands = vec![
                    EqBand::peaking(60.0, 5.0, 1.2),
                    EqBand::peaking(150.0, 3.0, 1.3),
                    EqBand::peaking(320.0, 1.0, 1.4),
                ];
            }
            EqPreset::Vocal => {
                p.bands = vec![
                    EqBand::peaking(220.0, -1.5, 1.4),
                    EqBand::peaking(1000.0, 2.5, 1.3),
                    EqBand::peaking(3000.0, 3.5, 1.4),
                    EqBand::peaking(6000.0, 1.5, 1.5),
                ];
            }
            EqPreset::Treble => {
                p.bands = vec![
                    EqBand::peaking(3500.0, 2.5, 1.4),
                    EqBand::peaking(8000.0, 4.0, 1.3),
                    EqBand::peaking(14000.0, 3.0, 1.2),
                ];
            }
            EqPreset::Rock => {
                p.bands = vec![
                    EqBand::peaking(60.0, 4.0, 1.2),
                    EqBand::peaking(170.0, 2.5, 1.3),
                    EqBand::peaking(1000.0, -1.5, 1.3),
                    EqBand::peaking(4000.0, 2.5, 1.4),
                    EqBand::peaking(10000.0, 3.5, 1.3),
                ];
            }
            EqPreset::Classical => {
                p.bands = vec![
                    EqBand::peaking(60.0, 2.0, 1.2),
                    EqBand::peaking(250.0, 1.0, 1.3),
                    EqBand::peaking(3000.0, -1.0, 1.4),
                    EqBand::peaking(8000.0, 2.0, 1.3),
                    EqBand::peaking(14000.0, 3.0, 1.2),
                ];
            }
            EqPreset::Night => {
                p.bands = vec![
                    EqBand::peaking(60.0, -4.5, 1.1),
                    EqBand::peaking(170.0, -2.0, 1.3),
                    EqBand::peaking(2000.0, 3.0, 1.4),
                    EqBand::peaking(4000.0, 2.0, 1.4),
                ];
            }
        }
        p.sanitize();
        p
    }

    pub fn sanitize(&mut self) {
        let trimmed = self.name.trim();
        let clean_name: String = trimmed
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        self.name = if clean_name.is_empty() {
            "Custom".into()
        } else {
            clean_name
        };
        self.preamp_db = if self.preamp_db.is_finite() {
            self.preamp_db.clamp(-24.0, 24.0)
        } else {
            0.0
        };
        if self.bands.len() > EQ_MAX_BANDS {
            self.bands.truncate(EQ_MAX_BANDS);
        }
        for b in &mut self.bands {
            *b = b.clone().sanitized();
        }
        if self.graphic_points.len() > EQ_MAX_GRAPHIC_POINTS {
            self.graphic_points.truncate(EQ_MAX_GRAPHIC_POINTS);
        }
        for pt in &mut self.graphic_points {
            *pt = pt.clone().sanitized();
        }
        self.graphic_points.sort_by(|a, b| {
            a.freq_hz
                .partial_cmp(&b.freq_hz)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        // Deduplicate near-identical frequencies so firequalizer gain_entry stays strictly monotonic
        let mut dedup: Vec<GraphicEqPoint> = Vec::with_capacity(self.graphic_points.len());
        for pt in self.graphic_points.drain(..) {
            if let Some(last) = dedup.last_mut() {
                if (pt.freq_hz - last.freq_hz).abs() < 0.5 {
                    last.gain_db = pt.gain_db;
                    continue;
                }
            }
            dedup.push(pt);
        }
        self.graphic_points = dedup;
    }

    /// Returns index of the band matching standard 10-band GEQ slot `slot` (0..10), creating it if needed.
    pub fn find_geq_band_idx(&self, slot: usize) -> Option<usize> {
        let target = *EQ_GEQ_FREQS.get(slot)?;
        self.bands.iter().position(|b| {
            b.filter_type == EqFilterType::Peaking
                && (b.freq_hz - target).abs() <= (target * 0.08).max(2.0)
        })
    }

    pub fn geq_band_gain(&self, slot: usize) -> f32 {
        if let Some(idx) = self.find_geq_band_idx(slot) {
            let b = &self.bands[idx];
            if b.enabled {
                b.gain_db
            } else {
                0.0
            }
        } else {
            0.0
        }
    }

    pub fn set_geq_band_gain(&mut self, slot: usize, gain_db: f32) {
        let Some(&target_freq) = EQ_GEQ_FREQS.get(slot) else {
            return;
        };
        let g = if gain_db.is_finite() {
            gain_db.clamp(-18.0, 18.0)
        } else {
            0.0
        };
        if let Some(idx) = self.find_geq_band_idx(slot) {
            self.bands[idx].enabled = true;
            self.bands[idx].gain_db = g;
        } else if self.bands.len() < EQ_MAX_BANDS {
            self.bands.push(EqBand::peaking(target_freq, g, 1.41));
        }
    }

    pub fn reset_flat(&mut self) {
        self.name = "Custom".into();
        self.preamp_db = 0.0;
        self.graphic_points.clear();
        self.bands = EQ_GEQ_FREQS
            .iter()
            .map(|&f| EqBand::peaking(f, 0.0, 1.41))
            .collect();
    }

    pub fn graphic_response_db(&self, freq_hz: f64) -> f64 {
        if self.graphic_points.is_empty() {
            return 0.0;
        }
        if self.graphic_points.len() == 1 {
            return self.graphic_points[0].gain_db as f64;
        }
        let first = &self.graphic_points[0];
        if freq_hz <= first.freq_hz as f64 {
            return first.gain_db as f64;
        }
        let last = self.graphic_points.last().unwrap();
        if freq_hz >= last.freq_hz as f64 {
            return last.gain_db as f64;
        }
        let lf = freq_hz.ln();
        for win in self.graphic_points.windows(2) {
            let f0 = win[0].freq_hz as f64;
            let f1 = win[1].freq_hz as f64;
            if freq_hz >= f0 && freq_hz <= f1 {
                let denom = (f1.ln() - f0.ln()).max(1e-9);
                let t = ((lf - f0.ln()) / denom).clamp(0.0, 1.0);
                return win[0].gain_db as f64 * (1.0 - t) + win[1].gain_db as f64 * t;
            }
        }
        0.0
    }

    pub fn compile_biquads(&self, sample_rate: f64) -> Vec<CompiledBiquad> {
        self.bands
            .iter()
            .filter_map(|b| b.compile(sample_rate))
            .collect()
    }

    #[inline]
    fn eval_compiled_filters_db(&self, compiled: &[CompiledBiquad], freq_hz: f64, sample_rate: f64) -> f64 {
        let mut sum = self.graphic_response_db(freq_hz);
        if !compiled.is_empty() {
            let w = 2.0 * PI * freq_hz.clamp(1.0, sample_rate * 0.499) / sample_rate;
            let cw1 = w.cos();
            let sw1 = -w.sin();
            let cw2 = (2.0 * w).cos();
            let sw2 = -(2.0 * w).sin();
            for c in compiled {
                sum += c.response_db_at_omega(cw1, sw1, cw2, sw2);
            }
        }
        sum
    }

    /// Evaluates un-preamped filter curve magnitude in dB at `freq_hz`.
    #[cfg(test)]
    pub fn evaluate_filters_only_db(&self, freq_hz: f64, sample_rate: f64) -> f64 {
        let mut sum = self.graphic_response_db(freq_hz);
        for b in &self.bands {
            sum += b.response_db(freq_hz, sample_rate);
        }
        sum
    }

    /// Batch-evaluates the complete EQ response (filters + effective preamp) across `freqs`
    /// using pre-compiled biquad coefficients (avoids recomputing trig/pow per point).
    pub fn evaluate_curve_db(&self, freqs: &[f64], sample_rate: f64) -> (f32, Vec<f64>) {
        let compiled = self.compile_biquads(sample_rate);
        let preamp = self.effective_preamp_with_compiled(&compiled, sample_rate);
        let preamp_f64 = preamp as f64;
        let mut out = Vec::with_capacity(freqs.len());
        for &f in freqs {
            out.push(self.eval_compiled_filters_db(&compiled, f, sample_rate) + preamp_f64);
        }
        (preamp, out)
    }

    fn effective_preamp_with_compiled(&self, compiled: &[CompiledBiquad], sample_rate: f64) -> f32 {
        if !self.auto_preamp {
            return if self.preamp_db.is_finite() {
                self.preamp_db.clamp(-24.0, 24.0)
            } else {
                0.0
            };
        }
        let mut max_boost = 0.0_f64;
        let lo = 20.0_f64.ln();
        let hi = 20_000.0_f64.ln();
        let steps = 128usize;
        for i in 0..=steps {
            let frac = i as f64 / steps as f64;
            let f = (lo + (hi - lo) * frac).exp();
            let db = self.eval_compiled_filters_db(compiled, f, sample_rate);
            if db.is_finite() && db > max_boost {
                max_boost = db;
            }
        }
        // Also evaluate exact center frequencies of every active band & graphic point (catches high-Q narrow peaks)
        for b in &self.bands {
            if b.enabled && b.freq_hz.is_finite() {
                let db = self.eval_compiled_filters_db(compiled, b.freq_hz as f64, sample_rate);
                if db.is_finite() && db > max_boost {
                    max_boost = db;
                }
            }
        }
        for pt in &self.graphic_points {
            if pt.freq_hz.is_finite() {
                let db = self.eval_compiled_filters_db(compiled, pt.freq_hz as f64, sample_rate);
                if db.is_finite() && db > max_boost {
                    max_boost = db;
                }
            }
        }
        if max_boost > 0.05 {
            (-(max_boost as f32)).clamp(-24.0, 0.0)
        } else {
            0.0
        }
    }

    /// Computes effective preamp in dB. When `auto_preamp` is true, automatically attenuates by
    /// the worst-case positive boost peak across 20 Hz..20 kHz to prevent digital clipping.
    pub fn effective_preamp_db(&self) -> f32 {
        if !self.auto_preamp {
            return if self.preamp_db.is_finite() {
                self.preamp_db.clamp(-24.0, 24.0)
            } else {
                0.0
            };
        }
        let compiled = self.compile_biquads(48_000.0);
        self.effective_preamp_with_compiled(&compiled, 48_000.0)
    }

    /// Evaluates total frequency response (filters + effective preamp) in dB at `freq_hz`.
    #[cfg(test)]
    pub fn evaluate_response_db(&self, freq_hz: f64, sample_rate: f64) -> f64 {
        self.evaluate_filters_only_db(freq_hz, sample_rate) + self.effective_preamp_db() as f64
    }

    pub fn is_effectively_flat(&self) -> bool {
        let has_active_band = self.bands.iter().any(|b| {
            b.enabled
                && (!b.filter_type.uses_gain() || b.gain_db.abs() >= 0.05)
        });
        let has_graphic = self.graphic_points.iter().any(|p| p.gain_db.abs() >= 0.05);
        let has_preamp = self.effective_preamp_db().abs() >= 0.05;
        !has_active_band && !has_graphic && !has_preamp
    }

    /// Compiles this profile into a validated FFmpeg `lavfi` audio filter graph string.
    /// Returns `None` if effectively flat (zero processing overhead).
    pub fn to_lavfi_graph(&self) -> Option<String> {
        if self.is_effectively_flat() {
            return None;
        }
        let mut parts: Vec<String> = Vec::new();
        let preamp = self.effective_preamp_db();
        if preamp.abs() >= 0.05 {
            parts.push(format!("volume={:.2}dB", preamp));
        }

        if self.graphic_points.iter().any(|p| p.gain_db.abs() >= 0.05) {
            let mut sorted = self.graphic_points.clone();
            sorted.sort_by(|a, b| {
                a.freq_hz
                    .partial_cmp(&b.freq_hz)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let entries: Vec<String> = sorted
                .into_iter()
                .take(EQ_MAX_GRAPHIC_POINTS)
                .map(|p| p.sanitized())
                .map(|p| format!("entry({:.1},{:.2})", p.freq_hz, p.gain_db))
                .collect();
            if !entries.is_empty() {
                parts.push(format!("firequalizer=gain_entry='{}'", entries.join(";")));
            }
        }

        for raw_b in self.bands.iter().take(EQ_MAX_BANDS) {
            let b = raw_b.clone().sanitized();
            if !b.enabled {
                continue;
            }
            if b.filter_type.uses_gain() && b.gain_db.abs() < 0.05 {
                continue;
            }
            let spec = match b.filter_type {
                EqFilterType::Peaking => format!(
                    "equalizer=f={:.1}:t=q:w={:.3}:g={:.2}",
                    b.freq_hz, b.q, b.gain_db
                ),
                EqFilterType::LowShelf => format!(
                    "lowshelf=f={:.1}:t=q:w={:.3}:g={:.2}",
                    b.freq_hz, b.q, b.gain_db
                ),
                EqFilterType::HighShelf => format!(
                    "highshelf=f={:.1}:t=q:w={:.3}:g={:.2}",
                    b.freq_hz, b.q, b.gain_db
                ),
                EqFilterType::LowPass => format!("lowpass=f={:.1}:t=q:w={:.3}", b.freq_hz, b.q),
                EqFilterType::HighPass => format!("highpass=f={:.1}:t=q:w={:.3}", b.freq_hz, b.q),
            };
            parts.push(spec);
        }

        if parts.is_empty() {
            None
        } else {
            Some(parts.join(","))
        }
    }

    /// Exports this profile in Equalizer APO / AutoEq `.txt` format.
    pub fn export_equalizer_apo(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("# SimplePlayer EQ Profile: {}\n", self.name));
        out.push_str(&format!("Preamp: {:.2} dB\n", self.effective_preamp_db()));
        if !self.graphic_points.is_empty() {
            let pts: Vec<String> = self
                .graphic_points
                .iter()
                .map(|p| format!("{:.1} {:.2}", p.freq_hz, p.gain_db))
                .collect();
            out.push_str(&format!("GraphicEQ: {}\n", pts.join("; ")));
        }
        for (i, b) in self.bands.iter().enumerate() {
            let st = if b.enabled { "ON" } else { "OFF" };
            if b.filter_type.uses_gain() {
                out.push_str(&format!(
                    "Filter {}: {} {} Fc {:.1} Hz Gain {:.2} dB Q {:.3}\n",
                    i + 1,
                    st,
                    b.filter_type.apo_code(),
                    b.freq_hz,
                    b.gain_db,
                    b.q
                ));
            } else {
                out.push_str(&format!(
                    "Filter {}: {} {} Fc {:.1} Hz Q {:.3}\n",
                    i + 1,
                    st,
                    b.filter_type.apo_code(),
                    b.freq_hz,
                    b.q
                ));
            }
        }
        out
    }

    pub fn export_to_path(&self, path: &Path) -> Result<(), String> {
        let is_json = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("json"))
            .unwrap_or(false);
        let content = if is_json {
            serde_json::to_string_pretty(self).map_err(|e| e.to_string())?
        } else {
            self.export_equalizer_apo()
        };
        fs::write(path, content).map_err(|e| e.to_string())
    }
}

/// Parses Equalizer APO / AutoEq (`.txt`: ParametricEQ or GraphicEQ) or SimplePlayer JSON (`.json`).
pub fn parse_eq_profile_text(text: &str, default_name: &str) -> Result<Vec<EqProfile>, String> {
    let clean = text.trim_start_matches('\u{FEFF}').trim();
    if clean.is_empty() {
        return Err("Empty EQ profile file".into());
    }

    // 1. JSON format (single EqProfile or Vec<EqProfile>)
    if clean.starts_with('{') || clean.starts_with('[') {
        if let Ok(mut single) = serde_json::from_str::<EqProfile>(clean) {
            single.sanitize();
            return Ok(vec![single]);
        }
        if let Ok(mut list) = serde_json::from_str::<Vec<EqProfile>>(clean) {
            if list.is_empty() {
                return Err("JSON EQ profile list is empty".into());
            }
            for p in &mut list {
                p.sanitize();
            }
            return Ok(list);
        }
    }

    // 2. Equalizer APO / AutoEq text format
    let mut preamp: Option<f32> = None;
    let mut bands: Vec<EqBand> = Vec::new();
    let mut graphic_points: Vec<GraphicEqPoint> = Vec::new();

    for raw_line in clean.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let low = line.to_ascii_lowercase();
        if low.starts_with("preamp:") {
            let rest = line[7..].trim();
            if let Some(val) = parse_leading_f32(rest) {
                preamp = Some(val.clamp(-24.0, 24.0));
            }
            continue;
        }
        if low.starts_with("graphiceq:") {
            let rest = line[10..].trim();
            for pair in rest.split(';') {
                let mut nums = pair
                    .split_whitespace()
                    .filter_map(|t| t.parse::<f32>().ok());
                if let (Some(f), Some(g)) = (nums.next(), nums.next()) {
                    if f.is_finite() && g.is_finite() && graphic_points.len() < EQ_MAX_GRAPHIC_POINTS
                    {
                        graphic_points.push(
                            GraphicEqPoint {
                                freq_hz: f,
                                gain_db: g,
                            }
                            .sanitized(),
                        );
                    }
                }
            }
            continue;
        }
        if low.starts_with("filter") {
            if let Some(colon) = line.find(':') {
                let body = line[colon + 1..].trim();
                if let Some(band) = parse_apo_filter_body(body) {
                    if bands.len() < EQ_MAX_BANDS {
                        bands.push(band);
                    }
                }
            }
        }
    }

    if bands.is_empty() && graphic_points.is_empty() && preamp.is_none() {
        return Err("Unrecognized EQ profile format (expected Equalizer APO / AutoEq .txt or .json)".into());
    }

    let mut profile = EqProfile {
        name: default_name.to_string(),
        preamp_db: preamp.unwrap_or(0.0),
        auto_preamp: preamp.is_none(),
        bands,
        graphic_points,
    };
    profile.sanitize();
    Ok(vec![profile])
}

fn parse_leading_f32(s: &str) -> Option<f32> {
    let tok = s.split_whitespace().next()?;
    let low = tok.to_ascii_lowercase();
    let trimmed = if let Some(prefix) = low.strip_suffix("khz") {
        &tok[..prefix.len()]
    } else if let Some(prefix) = low.strip_suffix("hz") {
        &tok[..prefix.len()]
    } else if let Some(prefix) = low.strip_suffix("db") {
        &tok[..prefix.len()]
    } else {
        tok
    };
    trimmed.parse::<f32>().ok().filter(|v| v.is_finite())
}

fn parse_apo_filter_body(body: &str) -> Option<EqBand> {
    let tokens: Vec<&str> = body.split_whitespace().collect();
    if tokens.len() < 3 {
        return None;
    }
    let mut i = 0usize;
    let enabled = if tokens[i].eq_ignore_ascii_case("ON") {
        i += 1;
        true
    } else if tokens[i].eq_ignore_ascii_case("OFF") {
        i += 1;
        false
    } else {
        true
    };
    if i >= tokens.len() {
        return None;
    }
    let ftype_tok = tokens[i].to_ascii_uppercase();
    let filter_type = match ftype_tok.as_str() {
        "PK" | "PEQ" | "PEAKING" => EqFilterType::Peaking,
        "LSC" | "LS" | "LOWSHELF" => EqFilterType::LowShelf,
        "HSC" | "HS" | "HIGHSHELF" => EqFilterType::HighShelf,
        "LP" | "LPQ" | "LOWPASS" => EqFilterType::LowPass,
        "HP" | "HPQ" | "HIGHPASS" => EqFilterType::HighPass,
        "NONE" => return None,
        _ => return None,
    };
    i += 1;

    let mut freq_hz: Option<f32> = None;
    let mut gain_db: f32 = 0.0;
    let mut q: f32 = 0.707;

    while i < tokens.len() {
        let key = tokens[i].to_ascii_uppercase();
        if key == "FC" && i + 1 < tokens.len() {
            if let Some(mut v) = parse_leading_f32(tokens[i + 1]) {
                let is_khz = tokens[i + 1].to_ascii_lowercase().ends_with("khz")
                    || (i + 2 < tokens.len() && tokens[i + 2].eq_ignore_ascii_case("khz"));
                if is_khz {
                    v *= 1000.0;
                }
                freq_hz = Some(v);
            }
            i += 2;
        } else if key == "GAIN" && i + 1 < tokens.len() {
            if let Some(v) = parse_leading_f32(tokens[i + 1]) {
                gain_db = v;
            }
            i += 2;
        } else if key == "Q" && i + 1 < tokens.len() {
            if let Some(v) = parse_leading_f32(tokens[i + 1]) {
                q = v;
            }
            i += 2;
        } else {
            i += 1;
        }
    }

    let f = freq_hz?;
    Some(
        EqBand {
            enabled,
            filter_type,
            freq_hz: f,
            gain_db,
            q,
        }
        .sanitized(),
    )
}

pub fn import_profiles_from_path(path: &Path) -> Result<Vec<EqProfile>, String> {
    let meta = fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() == 0 {
        return Err("Invalid or empty file".into());
    }
    if meta.len() > EQ_MAX_IMPORT_BYTES {
        return Err(format!(
            "EQ profile file too large (max {} KB)",
            EQ_MAX_IMPORT_BYTES / 1024
        ));
    }
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Imported EQ");
    parse_eq_profile_text(&text, stem)
}

/// Logarithmic mapping 20 Hz .. 20,000 Hz <-> 0.0 .. 1.0
pub fn freq_to_norm(freq_hz: f32) -> f32 {
    let lo = 20.0_f32.ln();
    let hi = 20_000.0_f32.ln();
    ((freq_hz.clamp(20.0, 20_000.0).ln() - lo) / (hi - lo)).clamp(0.0, 1.0)
}

pub fn norm_to_freq(norm: f32) -> f32 {
    let lo = 20.0_f32.ln();
    let hi = 20_000.0_f32.ln();
    let raw = (lo + (hi - lo) * norm.clamp(0.0, 1.0)).exp();
    if raw < 100.0 {
        raw.round()
    } else if raw < 1000.0 {
        (raw / 5.0).round() * 5.0
    } else {
        (raw / 50.0).round() * 50.0
    }
}

/// Logarithmic mapping Q 0.10 .. 18.0 <-> 0.0 .. 1.0
pub fn q_to_norm(q: f32) -> f32 {
    let lo = 0.10_f32.ln();
    let hi = 18.0_f32.ln();
    ((q.clamp(0.10, 18.0).ln() - lo) / (hi - lo)).clamp(0.0, 1.0)
}

pub fn norm_to_q(norm: f32) -> f32 {
    let lo = 0.10_f32.ln();
    let hi = 18.0_f32.ln();
    let raw = (lo + (hi - lo) * norm.clamp(0.0, 1.0)).exp();
    (raw * 100.0).round() / 100.0
}

pub fn format_freq_hz(freq_hz: f32) -> String {
    if freq_hz >= 1000.0 {
        let k = freq_hz / 1000.0;
        if (k - k.round()).abs() < 0.04 {
            format!("{:.0}k", k)
        } else {
            format!("{:.1}k", k)
        }
    } else {
        format!("{:.0}", freq_hz)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_autoeq_parametric_and_generates_lavfi() {
        let sample = "\
# AutoEq target
Preamp: -6.3 dB
Filter 1: ON LSC Fc 105 Hz Gain 6.5 dB Q 0.70
Filter 2: ON PK Fc 125 Hz Gain -2.7 dB Q 0.55
Filter 3: OFF PK Fc 500 Hz Gain 4.0 dB Q 1.00
Filter 4: ON HSC Fc 8.0 kHz Gain 3.3 dB Q 0.70
Filter 5: ON HPQ Fc 25 Hz Q 0.707
";
        let list = parse_eq_profile_text(sample, "HD600").unwrap();
        assert_eq!(list.len(), 1);
        let p = &list[0];
        assert_eq!(p.name, "HD600");
        assert!(!p.auto_preamp);
        assert!((p.preamp_db - (-6.3)).abs() < 0.01);
        assert_eq!(p.bands.len(), 5);
        assert_eq!(p.bands[0].filter_type, EqFilterType::LowShelf);
        assert!((p.bands[0].freq_hz - 105.0).abs() < 0.01);
        assert!(!p.bands[2].enabled);
        assert!((p.bands[3].freq_hz - 8000.0).abs() < 0.01);
        assert_eq!(p.bands[4].filter_type, EqFilterType::HighPass);

        let graph = p.to_lavfi_graph().unwrap();
        assert!(graph.starts_with("volume=-6.30dB,"));
        assert!(graph.contains("lowshelf=f=105.0:t=q:w=0.700:g=6.50"));
        assert!(graph.contains("equalizer=f=125.0:t=q:w=0.550:g=-2.70"));
        assert!(!graph.contains("f=500.0")); // disabled band omitted
        assert!(graph.contains("highshelf=f=8000.0:t=q:w=0.700:g=3.30"));
        assert!(graph.contains("highpass=f=25.0:t=q:w=0.707"));

        // Export -> re-parse roundtrip
        let exported = p.export_equalizer_apo();
        let reparsed = parse_eq_profile_text(&exported, "Roundtrip").unwrap();
        assert_eq!(reparsed[0].bands.len(), 5);
        assert!((reparsed[0].bands[0].gain_db - 6.5).abs() < 0.05);
    }

    #[test]
    fn parses_autoeq_graphiceq_and_auto_preamp() {
        let sample = "GraphicEQ: 20 -0.5; 63 3.0; 250 1.0; 1000 0.0; 4000 4.5; 16000 1.2\n";
        let list = parse_eq_profile_text(sample, "IEM Graphic").unwrap();
        let p = &list[0];
        assert!(p.auto_preamp);
        assert_eq!(p.graphic_points.len(), 6);
        let pre = p.effective_preamp_db();
        assert!(pre <= -4.4 && pre >= -4.6, "auto preamp should offset +4.5 dB peak: {}", pre);

        let graph = p.to_lavfi_graph().unwrap();
        assert!(graph.contains("firequalizer=gain_entry='"));
        assert!(graph.contains("entry(4000.0,4.50)"));
    }

    #[test]
    fn biquad_response_accuracy_and_flat_bypass() {
        let flat = EqProfile::default_10band();
        assert!(flat.is_effectively_flat());
        assert!(flat.to_lavfi_graph().is_none());
        assert!(flat.evaluate_response_db(1000.0, 48_000.0).abs() < 1e-6);

        let mut boost = EqProfile::default_10band();
        boost.auto_preamp = false;
        boost.set_geq_band_gain(5, 6.0); // 1000 Hz +6 dB
        let at_1k = boost.evaluate_response_db(1000.0, 48_000.0);
        assert!((at_1k - 6.0).abs() < 0.15, "1kHz peaking +6dB expected ~6.0, got {}", at_1k);
        let at_31 = boost.evaluate_response_db(31.0, 48_000.0);
        assert!(at_31.abs() < 0.25, "far-away 31Hz should be near 0 dB, got {}", at_31);

        boost.auto_preamp = true;
        let pre = boost.effective_preamp_db();
        assert!((pre - (-6.0)).abs() < 0.2, "auto preamp should be ~-6dB, got {}", pre);
    }

    #[test]
    fn json_roundtrip_and_malformed_input_safety() {
        let mut p = EqProfile::from_preset(EqPreset::Rock);
        p.name = "My\nRock\0Profile".into();
        p.bands.push(EqBand {
            enabled: true,
            filter_type: EqFilterType::Peaking,
            freq_hz: f32::NAN,
            gain_db: 999.0,
            q: -5.0,
        });
        p.sanitize();
        assert!(!p.name.contains('\n') && !p.name.contains('\0'));
        let last = p.bands.last().unwrap();
        assert!(last.freq_hz.is_finite());
        assert_eq!(last.gain_db, 24.0);
        assert_eq!(last.q, 0.1);

        let json = serde_json::to_string(&p).unwrap();
        let parsed = parse_eq_profile_text(&json, "fallback").unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].bands.len(), p.bands.len());

        assert!(parse_eq_profile_text("totally random garbage text", "x").is_err());

        // Compact Equalizer APO syntax (no space before kHz/HZ, 3-token LP line) & reset_flat name clear
        let compact = "Filter 1: ON PK Fc 8.0kHz Gain 3.0dB Q 18.0\nFilter 2: LP Fc 18000HZ\n";
        let mut parsed_c = parse_eq_profile_text(compact, "Compact").unwrap().remove(0);
        assert_eq!(parsed_c.bands.len(), 2);
        assert!((parsed_c.bands[0].freq_hz - 8000.0).abs() < 0.1);
        assert_eq!(parsed_c.bands[0].q, 18.0);
        assert!((parsed_c.bands[1].freq_hz - 18000.0).abs() < 0.1);
        // High-Q narrow peak at 8 kHz must be caught by exact band center check in effective_preamp_db
        assert!(parsed_c.effective_preamp_db() <= -2.7);
        parsed_c.reset_flat();
        assert_eq!(parsed_c.name, "Custom");
    }

    #[test]
    fn compiled_batch_curve_matches_reference_and_is_fast() {
        let mut prof = EqProfile::default_10band();
        prof.auto_preamp = true;
        prof.bands = (0..EQ_MAX_BANDS)
            .map(|i| {
                let f = 30.0 * (1.30_f32).powi(i as i32);
                let g = if i % 2 == 0 { 3.5 } else { -2.0 };
                EqBand::peaking(f.min(18_000.0), g, 2.2)
            })
            .collect();
        let lo = 20.0_f64.ln();
        let hi = 20_000.0_f64.ln();
        let freqs: Vec<f64> = (0..=96)
            .map(|i| (lo + (hi - lo) * (i as f64 / 96.0)).exp())
            .collect();

        let (pre_batch, curve_batch) = prof.evaluate_curve_db(&freqs, 48_000.0);
        let pre_ref = prof.effective_preamp_db();
        assert!((pre_batch - pre_ref).abs() < 1e-5);
        for (&f, &db_b) in freqs.iter().zip(curve_batch.iter()) {
            let db_r = prof.evaluate_response_db(f, 48_000.0);
            assert!((db_b - db_r).abs() < 1e-6, "mismatch at {}Hz: {} vs {}", f, db_b, db_r);
        }

        // Benchmark: 100 frames of 24-band PEQ (97 curve pts + auto-preamp)
        let t0 = std::time::Instant::now();
        let mut sink = 0.0_f64;
        for _ in 0..100 {
            let (_, c) = prof.evaluate_curve_db(&freqs, 48_000.0);
            sink += c[48];
        }
        let batch_us = t0.elapsed().as_micros() as f64 / 100.0;
        assert!(sink.is_finite());
        // Even in unoptimized debug build, compiled batch must be well under 5 ms/frame
        assert!(batch_us < 5_000.0, "compiled 24-band curve too slow: {:.1} us/frame", batch_us);
    }
}
