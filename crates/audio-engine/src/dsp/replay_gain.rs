//! ReplayGain / Loudness Normalization processor with anti-clipping peak cap
//! and smooth click-free linear gain ramping.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ReplayGainMode {
    #[default]
    Off,
    Track,
    Album,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayGainConfig {
    pub mode: ReplayGainMode,
    pub preamp_db: f32,
    pub fallback_preamp_db: f32,
    pub prevent_clipping: bool,
}

impl Default for ReplayGainConfig {
    fn default() -> Self {
        Self {
            mode: ReplayGainMode::Off,
            preamp_db: 0.0,
            fallback_preamp_db: -4.0,
            prevent_clipping: true,
        }
    }
}

impl ReplayGainConfig {
    pub fn sanitized(&self) -> Self {
        let preamp_db = if self.preamp_db.is_finite() {
            self.preamp_db.clamp(-24.0, 24.0)
        } else {
            0.0
        };
        let fallback_preamp_db = if self.fallback_preamp_db.is_finite() {
            self.fallback_preamp_db.clamp(-24.0, 24.0)
        } else {
            -4.0
        };
        Self {
            mode: self.mode,
            preamp_db,
            fallback_preamp_db,
            prevent_clipping: self.prevent_clipping,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TrackReplayGain {
    pub track_gain_db: Option<f32>,
    pub track_peak: Option<f32>,
    pub album_gain_db: Option<f32>,
    pub album_peak: Option<f32>,
}

/// Compute target linear gain for a track under `config`.
///
/// - `Off` always returns `1.0`.
/// - `Track` prefers track gain/peak, falling back to album gain/peak.
/// - `Album` prefers album gain/peak, falling back to track gain/peak.
/// - Missing loudness tags fall back to `config.fallback_preamp_db`.
/// - When `prevent_clipping` is enabled and `peak > 0.0`, caps gain to `1.0 / peak`.
pub fn compute_linear_gain(config: &ReplayGainConfig, track: &TrackReplayGain) -> f32 {
    let cfg = config.sanitized();
    if cfg.mode == ReplayGainMode::Off {
        return 1.0;
    }

    let (gain_opt, peak_opt) = match cfg.mode {
        ReplayGainMode::Off => unreachable!(),
        ReplayGainMode::Track => (
            track.track_gain_db.or(track.album_gain_db),
            track.track_peak.or(track.album_peak),
        ),
        ReplayGainMode::Album => (
            track.album_gain_db.or(track.track_gain_db),
            track.album_peak.or(track.track_peak),
        ),
    };

    let db = match gain_opt.filter(|v| v.is_finite()) {
        Some(g) => (g + cfg.preamp_db).clamp(-60.0, 24.0),
        None => cfg.fallback_preamp_db.clamp(-60.0, 24.0),
    };

    let mut linear = 10.0_f32.powf(db / 20.0);
    if !linear.is_finite() || linear < 0.0 {
        return 1.0;
    }

    if cfg.prevent_clipping {
        if let Some(peak) = peak_opt.filter(|v| v.is_finite() && *v > 0.0 && *v <= 16.0) {
            linear = linear.min(1.0 / peak);
        }
    }

    linear
}

/// Stateful ReplayGain gain processor with ~10 ms linear ramping for click-free updates.
pub struct ReplayGainProcessor {
    current_gain: f32,
    target_gain: f32,
    ramp_step: f32,
    ramp_remaining: usize,
}

impl Default for ReplayGainProcessor {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplayGainProcessor {
    pub fn new() -> Self {
        Self {
            current_gain: 1.0,
            target_gain: 1.0,
            ramp_step: 0.0,
            ramp_remaining: 0,
        }
    }

    pub fn current_gain(&self) -> f32 {
        self.current_gain
    }

    pub fn target_gain(&self) -> f32 {
        self.target_gain
    }

    pub fn is_unity_bypass(&self) -> bool {
        self.ramp_remaining == 0 && (self.current_gain - 1.0).abs() < 1e-6
    }

    pub fn set_target_immediate(&mut self, gain: f32) {
        let g = if gain.is_finite() && gain >= 0.0 {
            gain
        } else {
            1.0
        };
        self.current_gain = g;
        self.target_gain = g;
        self.ramp_step = 0.0;
        self.ramp_remaining = 0;
    }

    pub fn set_target_smoothed(&mut self, gain: f32, sample_rate: u32) {
        let g = if gain.is_finite() && gain >= 0.0 {
            gain
        } else {
            1.0
        };
        if (g - self.target_gain).abs() < 1e-6 && self.ramp_remaining == 0 {
            return;
        }
        self.target_gain = g;
        let ramp_frames = (sample_rate / 100).max(64) as usize;
        self.ramp_remaining = ramp_frames;
        self.ramp_step = (self.target_gain - self.current_gain) / (ramp_frames as f32);
    }

    pub fn process_in_place(&mut self, samples: &mut [f32], channels: usize) {
        if channels == 0 || samples.is_empty() || self.is_unity_bypass() {
            return;
        }
        let frames = samples.len() / channels;
        for f in 0..frames {
            let gain = if self.ramp_remaining > 0 {
                self.ramp_remaining -= 1;
                if self.ramp_remaining == 0 {
                    self.current_gain = self.target_gain;
                } else {
                    self.current_gain += self.ramp_step;
                }
                self.current_gain
            } else {
                self.current_gain
            };

            let base = f * channels;
            for ch in 0..channels {
                samples[base + ch] *= gain;
            }
        }
    }
}
