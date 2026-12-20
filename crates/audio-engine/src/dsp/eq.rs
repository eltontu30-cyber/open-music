//! 10-band ISO Biquad Parametric Equalizer + L/R Channel Balance + Soft Limiter.
//!
//! Pure Rust, zero C dependencies, click-free coefficient interpolation on atomic
//! version updates, and guaranteed `|sample| <= 1.0` after soft limiting.

use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

pub const EQ_BAND_COUNT: usize = 10;
pub const EQ_FREQUENCIES_HZ: [f32; EQ_BAND_COUNT] = [
    32.0, 64.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];
pub const EQ_MIN_DB: f32 = -12.0;
pub const EQ_MAX_DB: f32 = 12.0;
pub const EQ_PEAKING_Q: f64 = 1.41;
pub const EQ_SHELF_SLOPE: f64 = 1.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EqualizerConfig {
    pub enabled: bool,
    pub preamp_db: f32,
    pub bands_db: [f32; EQ_BAND_COUNT],
    /// Stereo balance: `-1.0` (full left) to `+1.0` (full right), `0.0` (center).
    /// Automatically bypassed for mono streams (`channels <= 1`).
    pub balance: f32,
}

impl Default for EqualizerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            preamp_db: 0.0,
            bands_db: [0.0; EQ_BAND_COUNT],
            balance: 0.0,
        }
    }
}

impl EqualizerConfig {
    pub fn sanitized(&self) -> Self {
        let mut bands = [0.0f32; EQ_BAND_COUNT];
        for (dst, &src) in bands.iter_mut().zip(self.bands_db.iter()) {
            *dst = if src.is_finite() {
                src.clamp(EQ_MIN_DB, EQ_MAX_DB)
            } else {
                0.0
            };
        }
        let preamp_db = if self.preamp_db.is_finite() {
            self.preamp_db.clamp(EQ_MIN_DB, EQ_MAX_DB)
        } else {
            0.0
        };
        let balance = if self.balance.is_finite() {
            self.balance.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        Self {
            enabled: self.enabled,
            preamp_db,
            bands_db: bands,
            balance,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EqPreset {
    pub id: String,
    pub name: String,
    pub preamp_db: f32,
    pub bands_db: [f32; EQ_BAND_COUNT],
    pub is_builtin: bool,
}

pub fn builtin_eq_presets() -> Vec<EqPreset> {
    vec![
        EqPreset {
            id: "flat".into(),
            name: "平坦".into(),
            preamp_db: 0.0,
            bands_db: [0.0; EQ_BAND_COUNT],
            is_builtin: true,
        },
        EqPreset {
            id: "bass_boost".into(),
            name: "低音增强".into(),
            preamp_db: -2.0,
            bands_db: [5.5, 4.5, 3.0, 1.5, 0.0, 0.0, 0.0, 0.5, 1.0, 1.0],
            is_builtin: true,
        },
        EqPreset {
            id: "vocal".into(),
            name: "人声突出".into(),
            preamp_db: -1.5,
            bands_db: [-2.0, -1.5, -0.5, 1.0, 3.0, 4.0, 3.5, 2.0, 0.5, -0.5],
            is_builtin: true,
        },
        EqPreset {
            id: "pop".into(),
            name: "流行".into(),
            preamp_db: -1.5,
            bands_db: [-1.0, 1.5, 3.0, 3.5, 2.0, 0.0, -1.0, -0.5, 1.5, 2.5],
            is_builtin: true,
        },
        EqPreset {
            id: "rock".into(),
            name: "摇滚".into(),
            preamp_db: -2.0,
            bands_db: [4.0, 3.0, 1.5, -0.5, -1.5, 0.5, 2.5, 3.5, 4.0, 3.5],
            is_builtin: true,
        },
        EqPreset {
            id: "classical".into(),
            name: "古典".into(),
            preamp_db: -1.5,
            bands_db: [3.5, 2.5, 1.5, 0.5, -1.0, -1.0, 0.0, 1.5, 2.5, 3.5],
            is_builtin: true,
        },
        EqPreset {
            id: "late_night".into(),
            name: "深夜模式".into(),
            preamp_db: -1.0,
            bands_db: [-3.0, -2.0, 0.5, 2.0, 2.5, 2.0, 1.0, 0.0, -1.5, -2.5],
            is_builtin: true,
        },
    ]
}

/// Normalized biquad coefficients (`a0` normalized to `1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiquadCoeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl BiquadCoeffs {
    pub const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    fn normalize(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        if !a0.is_finite() || a0.abs() < 1e-12 {
            return Self::IDENTITY;
        }
        let inv = 1.0 / a0;
        let out = Self {
            b0: b0 * inv,
            b1: b1 * inv,
            b2: b2 * inv,
            a1: a1 * inv,
            a2: a2 * inv,
        };
        if out.b0.is_finite()
            && out.b1.is_finite()
            && out.b2.is_finite()
            && out.a1.is_finite()
            && out.a2.is_finite()
        {
            out
        } else {
            Self::IDENTITY
        }
    }

    pub fn peaking(sample_rate: f64, freq_hz: f64, q: f64, gain_db: f64) -> Self {
        if gain_db.abs() < 1e-4 || freq_hz <= 0.0 || freq_hz >= 0.49 * sample_rate {
            return Self::IDENTITY;
        }
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / sample_rate;
        let (sin_w0, cos_w0) = w0.sin_cos();
        let alpha = sin_w0 / (2.0 * q);

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;
        Self::normalize(b0, b1, b2, a0, a1, a2)
    }

    pub fn low_shelf(sample_rate: f64, freq_hz: f64, slope: f64, gain_db: f64) -> Self {
        if gain_db.abs() < 1e-4 || freq_hz <= 0.0 || freq_hz >= 0.49 * sample_rate {
            return Self::IDENTITY;
        }
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / sample_rate;
        let (sin_w0, cos_w0) = w0.sin_cos();
        let shelf_term = ((a + 1.0 / a) * (1.0 / slope - 1.0) + 2.0).max(0.0);
        let alpha = (sin_w0 / 2.0) * shelf_term.sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha;
        Self::normalize(b0, b1, b2, a0, a1, a2)
    }

    pub fn high_shelf(sample_rate: f64, freq_hz: f64, slope: f64, gain_db: f64) -> Self {
        if gain_db.abs() < 1e-4 || freq_hz <= 0.0 || freq_hz >= 0.49 * sample_rate {
            return Self::IDENTITY;
        }
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / sample_rate;
        let (sin_w0, cos_w0) = w0.sin_cos();
        let shelf_term = ((a + 1.0 / a) * (1.0 / slope - 1.0) + 2.0).max(0.0);
        let alpha = (sin_w0 / 2.0) * shelf_term.sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;
        Self::normalize(b0, b1, b2, a0, a1, a2)
    }

    fn magnitude_squared(&self, omega: f64) -> f64 {
        let cos1 = omega.cos();
        let sin1 = omega.sin();
        let cos2 = (2.0 * omega).cos();
        let sin2 = (2.0 * omega).sin();

        let num_re = self.b0 + self.b1 * cos1 + self.b2 * cos2;
        let num_im = -(self.b1 * sin1 + self.b2 * sin2);
        let den_re = 1.0 + self.a1 * cos1 + self.a2 * cos2;
        let den_im = -(self.a1 * sin1 + self.a2 * sin2);

        let num = num_re * num_re + num_im * num_im;
        let den = (den_re * den_re + den_im * den_im).max(1e-24);
        num / den
    }
}

fn design_bands(config: &EqualizerConfig, sample_rate: u32) -> [BiquadCoeffs; EQ_BAND_COUNT] {
    if !config.enabled || sample_rate == 0 {
        return [BiquadCoeffs::IDENTITY; EQ_BAND_COUNT];
    }
    let sr = sample_rate as f64;
    let mut coeffs = [BiquadCoeffs::IDENTITY; EQ_BAND_COUNT];
    for (i, &freq) in EQ_FREQUENCIES_HZ.iter().enumerate() {
        let gain_db = config.bands_db[i] as f64;
        coeffs[i] = if i == 0 {
            BiquadCoeffs::low_shelf(sr, freq as f64, EQ_SHELF_SLOPE, gain_db)
        } else if i == EQ_BAND_COUNT - 1 {
            BiquadCoeffs::high_shelf(sr, freq as f64, EQ_SHELF_SLOPE, gain_db)
        } else {
            BiquadCoeffs::peaking(sr, freq as f64, EQ_PEAKING_Q, gain_db)
        };
    }
    coeffs
}

/// Evaluate exact combined magnitude response (in dB) of the 10-band EQ + preamp at `freq_hz`.
pub fn compute_eq_magnitude_db(config: &EqualizerConfig, sample_rate: u32, freq_hz: f32) -> f32 {
    let cfg = config.sanitized();
    if !cfg.enabled || sample_rate == 0 || freq_hz <= 0.0 {
        return 0.0;
    }
    let coeffs = design_bands(&cfg, sample_rate);
    let omega = 2.0 * PI * (freq_hz as f64) / (sample_rate as f64);
    let mut mag_sq = 1.0_f64;
    for c in &coeffs {
        mag_sq *= c.magnitude_squared(omega);
    }
    (10.0 * mag_sq.max(1e-24).log10() + cfg.preamp_db as f64) as f32
}

/// Smooth soft-knee limiter guaranteeing `|out| <= 1.0` for every input `f32`.
///
/// Exact identity for `|x| <= 0.95`; smooth C1 `tanh` compression above `0.95`.
#[inline]
pub fn soft_limit(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    const THRESH: f32 = 0.95;
    const KNEE: f32 = 1.0 - THRESH; // 0.05
    let ax = x.abs();
    if ax <= THRESH {
        return x;
    }
    let excess = (ax - THRESH) / KNEE;
    let compressed = (THRESH + KNEE * excess.tanh()).min(1.0);
    compressed.copysign(x)
}

#[derive(Debug, Clone, Copy, Default)]
struct BiquadState {
    z1: f64,
    z2: f64,
}

impl BiquadState {
    #[inline]
    fn tick(&mut self, x: f64, c: &BiquadCoeffs) -> f64 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }
}

fn balance_gains(balance: f32) -> (f64, f64) {
    let b = balance.clamp(-1.0, 1.0) as f64;
    let left = if b > 0.0 { 1.0 - b } else { 1.0 };
    let right = if b < 0.0 { 1.0 + b } else { 1.0 };
    (left, right)
}

/// Stateful 10-band EQ + L/R channel balance + preamp + soft limiter processor.
pub struct EqualizerProcessor {
    config: EqualizerConfig,
    sample_rate: u32,
    channels: usize,
    cur_coeffs: [BiquadCoeffs; EQ_BAND_COUNT],
    target_coeffs: [BiquadCoeffs; EQ_BAND_COUNT],
    coeff_steps: [BiquadCoeffs; EQ_BAND_COUNT],
    cur_preamp: f64,
    target_preamp: f64,
    preamp_step: f64,
    cur_bal_l: f64,
    cur_bal_r: f64,
    target_bal_l: f64,
    target_bal_r: f64,
    bal_l_step: f64,
    bal_r_step: f64,
    ramp_remaining: usize,
    /// Delay states indexed as `states[ch][band]`.
    states: Vec<[BiquadState; EQ_BAND_COUNT]>,
}

impl Default for EqualizerProcessor {
    fn default() -> Self {
        Self::new()
    }
}

impl EqualizerProcessor {
    pub fn new() -> Self {
        Self {
            config: EqualizerConfig::default(),
            sample_rate: 48_000,
            channels: 2,
            cur_coeffs: [BiquadCoeffs::IDENTITY; EQ_BAND_COUNT],
            target_coeffs: [BiquadCoeffs::IDENTITY; EQ_BAND_COUNT],
            coeff_steps: [BiquadCoeffs {
                b0: 0.0,
                b1: 0.0,
                b2: 0.0,
                a1: 0.0,
                a2: 0.0,
            }; EQ_BAND_COUNT],
            cur_preamp: 1.0,
            target_preamp: 1.0,
            preamp_step: 0.0,
            cur_bal_l: 1.0,
            cur_bal_r: 1.0,
            target_bal_l: 1.0,
            target_bal_r: 1.0,
            bal_l_step: 0.0,
            bal_r_step: 0.0,
            ramp_remaining: 0,
            states: vec![[BiquadState::default(); EQ_BAND_COUNT]; 2],
        }
    }

    pub fn config(&self) -> &EqualizerConfig {
        &self.config
    }

    pub fn is_bypass(&self) -> bool {
        self.ramp_remaining == 0 && !self.config.enabled && self.config.balance.abs() < 1e-6
    }

    pub fn ensure_format(&mut self, sample_rate: u32, channels: usize) {
        let rate = sample_rate.max(1);
        let ch = channels.max(1);
        if self.sample_rate != rate || self.channels != ch {
            self.sample_rate = rate;
            self.channels = ch;
            self.states = vec![[BiquadState::default(); EQ_BAND_COUNT]; ch];
            let coeffs = design_bands(&self.config, rate);
            self.cur_coeffs = coeffs;
            self.target_coeffs = coeffs;
            let (l, r) = if ch >= 2 {
                balance_gains(self.config.balance)
            } else {
                (1.0, 1.0)
            };
            self.cur_bal_l = l;
            self.cur_bal_r = r;
            self.target_bal_l = l;
            self.target_bal_r = r;
            let p = if self.config.enabled {
                10.0_f64.powf(self.config.preamp_db as f64 / 20.0)
            } else {
                1.0
            };
            self.cur_preamp = p;
            self.target_preamp = p;
            self.ramp_remaining = 0;
        }
    }

    /// Update EQ & balance smoothly over ~10 ms to avoid audible clicks/pops.
    pub fn update_config(&mut self, config: &EqualizerConfig, sample_rate: u32, channels: usize) {
        let cfg = config.sanitized();
        self.ensure_format(sample_rate, channels);

        let next_coeffs = design_bands(&cfg, self.sample_rate);
        let next_preamp = if cfg.enabled {
            10.0_f64.powf(cfg.preamp_db as f64 / 20.0)
        } else {
            1.0
        };
        let (next_l, next_r) = if self.channels >= 2 {
            balance_gains(cfg.balance)
        } else {
            (1.0, 1.0)
        };

        let ramp_frames = (self.sample_rate / 100).max(64) as usize;
        let inv = 1.0 / (ramp_frames as f64);

        for i in 0..EQ_BAND_COUNT {
            self.coeff_steps[i] = BiquadCoeffs {
                b0: (next_coeffs[i].b0 - self.cur_coeffs[i].b0) * inv,
                b1: (next_coeffs[i].b1 - self.cur_coeffs[i].b1) * inv,
                b2: (next_coeffs[i].b2 - self.cur_coeffs[i].b2) * inv,
                a1: (next_coeffs[i].a1 - self.cur_coeffs[i].a1) * inv,
                a2: (next_coeffs[i].a2 - self.cur_coeffs[i].a2) * inv,
            };
        }
        self.preamp_step = (next_preamp - self.cur_preamp) * inv;
        self.bal_l_step = (next_l - self.cur_bal_l) * inv;
        self.bal_r_step = (next_r - self.cur_bal_r) * inv;

        self.target_coeffs = next_coeffs;
        self.target_preamp = next_preamp;
        self.target_bal_l = next_l;
        self.target_bal_r = next_r;
        self.ramp_remaining = ramp_frames;
        self.config = cfg;
    }

    /// Snap coefficients and gains immediately (used in unit tests or right after reset).
    pub fn apply_config_immediate(
        &mut self,
        config: &EqualizerConfig,
        sample_rate: u32,
        channels: usize,
    ) {
        let cfg = config.sanitized();
        self.ensure_format(sample_rate, channels);
        let next_coeffs = design_bands(&cfg, self.sample_rate);
        let next_preamp = if cfg.enabled {
            10.0_f64.powf(cfg.preamp_db as f64 / 20.0)
        } else {
            1.0
        };
        let (next_l, next_r) = if self.channels >= 2 {
            balance_gains(cfg.balance)
        } else {
            (1.0, 1.0)
        };
        self.cur_coeffs = next_coeffs;
        self.target_coeffs = next_coeffs;
        self.cur_preamp = next_preamp;
        self.target_preamp = next_preamp;
        self.cur_bal_l = next_l;
        self.cur_bal_r = next_r;
        self.target_bal_l = next_l;
        self.target_bal_r = next_r;
        self.ramp_remaining = 0;
        self.config = cfg;
    }

    pub fn reset(&mut self) {
        for ch_states in &mut self.states {
            for band in ch_states.iter_mut() {
                *band = BiquadState::default();
            }
        }
        self.cur_coeffs = self.target_coeffs;
        self.cur_preamp = self.target_preamp;
        self.cur_bal_l = self.target_bal_l;
        self.cur_bal_r = self.target_bal_r;
        self.ramp_remaining = 0;
    }

    pub fn process_in_place(&mut self, samples: &mut [f32], sample_rate: u32, channels: usize) {
        self.process_in_place_inner(samples, sample_rate, channels, true);
    }

    pub(crate) fn process_in_place_unlimited(
        &mut self,
        samples: &mut [f32],
        sample_rate: u32,
        channels: usize,
    ) {
        self.process_in_place_inner(samples, sample_rate, channels, false);
    }

    fn process_in_place_inner(
        &mut self,
        samples: &mut [f32],
        sample_rate: u32,
        channels: usize,
        apply_soft_limit: bool,
    ) {
        if channels == 0 || samples.is_empty() {
            return;
        }
        self.ensure_format(sample_rate, channels);
        if self.is_bypass() {
            return;
        }

        let frames = samples.len() / channels;
        let is_stereo_or_more = channels >= 2;

        for f in 0..frames {
            if self.ramp_remaining > 0 {
                self.ramp_remaining -= 1;
                if self.ramp_remaining == 0 {
                    self.cur_coeffs = self.target_coeffs;
                    self.cur_preamp = self.target_preamp;
                    self.cur_bal_l = self.target_bal_l;
                    self.cur_bal_r = self.target_bal_r;
                    if !self.config.enabled {
                        for ch_states in &mut self.states {
                            ch_states.fill(BiquadState::default());
                        }
                    }
                } else {
                    for i in 0..EQ_BAND_COUNT {
                        self.cur_coeffs[i].b0 += self.coeff_steps[i].b0;
                        self.cur_coeffs[i].b1 += self.coeff_steps[i].b1;
                        self.cur_coeffs[i].b2 += self.coeff_steps[i].b2;
                        self.cur_coeffs[i].a1 += self.coeff_steps[i].a1;
                        self.cur_coeffs[i].a2 += self.coeff_steps[i].a2;
                    }
                    self.cur_preamp += self.preamp_step;
                    self.cur_bal_l += self.bal_l_step;
                    self.cur_bal_r += self.bal_r_step;
                }
            }

            let run_eq = self.config.enabled || self.ramp_remaining > 0;
            let base = f * channels;
            for ch in 0..channels {
                let mut x = samples[base + ch] as f64;
                if !x.is_finite() {
                    x = 0.0;
                }
                if run_eq {
                    let ch_states = &mut self.states[ch];
                    for band in 0..EQ_BAND_COUNT {
                        x = ch_states[band].tick(x, &self.cur_coeffs[band]);
                    }
                    x *= self.cur_preamp;
                }
                if is_stereo_or_more {
                    let bal = if ch == 0 {
                        self.cur_bal_l
                    } else if ch == 1 {
                        self.cur_bal_r
                    } else if channels == 4 {
                        if ch == 2 {
                            self.cur_bal_l
                        } else {
                            self.cur_bal_r
                        }
                    } else if channels >= 6 {
                        if ch == 4 || (channels >= 8 && ch == 6) {
                            self.cur_bal_l
                        } else if ch == 5 || (channels >= 8 && ch == 7) {
                            self.cur_bal_r
                        } else {
                            1.0
                        }
                    } else {
                        1.0
                    };
                    x *= bal;
                }
                let out_s = x as f32;
                samples[base + ch] = if apply_soft_limit {
                    soft_limit(out_s)
                } else if out_s.is_finite() {
                    out_s
                } else {
                    0.0
                };
            }
        }
    }
}
