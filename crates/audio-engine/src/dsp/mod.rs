//! Decode-thread DSP chain (Scheme A compliant — zero DSP on the `cpal` callback thread).
//!
//! Processing order:
//! `Symphonia PCM` -> `Tempo (WSOLA)` -> `ReplayGain` -> `10-Band Biquad EQ + L/R Balance + Soft Limiter`
//! -> `Rubato Sinc Resampler` -> lock-free `RingBuffer` -> `cpal`.

pub mod eq;
pub mod replay_gain;
pub mod resampler;
pub mod tempo;

pub use eq::{
    builtin_eq_presets, compute_eq_magnitude_db, soft_limit, EqPreset, EqualizerConfig,
    EqualizerProcessor, EQ_BAND_COUNT, EQ_FREQUENCIES_HZ, EQ_MAX_DB, EQ_MIN_DB, EQ_PEAKING_Q,
};
pub use replay_gain::{
    compute_linear_gain, ReplayGainConfig, ReplayGainMode, ReplayGainProcessor, TrackReplayGain,
};
pub use resampler::{map_channels, AudioResampler};
pub use tempo::{clamp_speed, TempoProcessor, MAX_PLAYBACK_SPEED, MIN_PLAYBACK_SPEED};

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDspOptions {
    pub gapless: bool,
    pub crossfade_ms: u32,
    pub high_quality_resampler: bool,
}

impl Default for AudioDspOptions {
    fn default() -> Self {
        Self {
            gapless: false,
            crossfade_ms: 0,
            high_quality_resampler: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DspConfigSnapshot {
    pub replay_gain: ReplayGainConfig,
    pub equalizer: EqualizerConfig,
    pub speed: f32,
    pub options: AudioDspOptions,
}

impl Default for DspConfigSnapshot {
    fn default() -> Self {
        Self {
            replay_gain: ReplayGainConfig::default(),
            equalizer: EqualizerConfig::default(),
            speed: 1.0,
            options: AudioDspOptions::default(),
        }
    }
}

/// Lock-free version-gated DSP parameter mailbox shared between UI/FFI callers
/// and the audio decode worker thread (never touched on the `cpal` RT callback).
pub struct SharedDspState {
    version: AtomicU64,
    config: RwLock<DspConfigSnapshot>,
}

impl Default for SharedDspState {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedDspState {
    pub fn new() -> Self {
        Self {
            version: AtomicU64::new(1),
            config: RwLock::new(DspConfigSnapshot::default()),
        }
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    pub fn snapshot(&self) -> DspConfigSnapshot {
        self.config.read().clone()
    }

    pub fn snapshot_if_changed(&self, last_version: &mut u64) -> Option<DspConfigSnapshot> {
        let cur = self.version.load(Ordering::Acquire);
        if cur == *last_version {
            return None;
        }
        let snap = self.config.read().clone();
        *last_version = cur;
        Some(snap)
    }

    pub fn set_replay_gain(&self, rg: ReplayGainConfig) {
        self.config.write().replay_gain = rg.sanitized();
        self.version.fetch_add(1, Ordering::Release);
    }

    pub fn set_equalizer(&self, eq: EqualizerConfig) {
        self.config.write().equalizer = eq.sanitized();
        self.version.fetch_add(1, Ordering::Release);
    }

    pub fn set_speed(&self, speed: f32) {
        self.config.write().speed = clamp_speed(speed);
        self.version.fetch_add(1, Ordering::Release);
    }

    pub fn set_options(&self, options: AudioDspOptions) {
        self.config.write().options = options;
        self.version.fetch_add(1, Ordering::Release);
    }
}

/// Full decode-thread DSP pipeline instance owned exclusively by one decode loop.
pub struct DspChain {
    pub tempo: TempoProcessor,
    pub replay_gain: ReplayGainProcessor,
    pub equalizer: EqualizerProcessor,
    pub resampler: AudioResampler,
    track_rg: TrackReplayGain,
    rg_config: ReplayGainConfig,
    last_version: u64,
    last_in_rate: u32,
    last_work_ch: usize,
}

impl DspChain {
    pub fn new(track_rg: TrackReplayGain, initial: &DspConfigSnapshot, version: u64) -> Self {
        let mut rg_proc = ReplayGainProcessor::new();
        rg_proc.set_target_immediate(compute_linear_gain(&initial.replay_gain, &track_rg));

        let mut eq_proc = EqualizerProcessor::new();
        eq_proc.apply_config_immediate(&initial.equalizer, 48_000, 2);

        Self {
            tempo: TempoProcessor::new(initial.speed),
            replay_gain: rg_proc,
            equalizer: eq_proc,
            resampler: AudioResampler::new(initial.options.high_quality_resampler),
            track_rg,
            rg_config: initial.replay_gain.clone(),
            last_version: version,
            last_in_rate: 48_000,
            last_work_ch: 2,
        }
    }

    pub fn sync_config(&mut self, shared: &SharedDspState, in_rate: u32, eq_ch: usize) {
        if let Some(cfg) = shared.snapshot_if_changed(&mut self.last_version) {
            self.tempo.set_speed(cfg.speed);
            self.rg_config = cfg.replay_gain;
            let target_rg = compute_linear_gain(&self.rg_config, &self.track_rg);
            self.replay_gain.set_target_smoothed(target_rg, in_rate);
            self.equalizer.update_config(&cfg.equalizer, in_rate, eq_ch);
            self.resampler
                .set_high_quality(cfg.options.high_quality_resampler);
        }
    }

    /// Process decoded interleaved `f32` PCM frames.
    ///
    /// Performs an exact bit-for-bit passthrough copy when speed is `1.0x`, ReplayGain
    /// is bypassed at unity, EQ/balance are bypassed, and sample rate & channel count match.
    pub fn process(
        &mut self,
        input: &[f32],
        in_ch: usize,
        in_rate: u32,
        out_ch: usize,
        out_rate: u32,
        shared: &SharedDspState,
    ) -> Vec<f32> {
        if in_ch == 0 || out_ch == 0 || input.is_empty() {
            return Vec::new();
        }
        let in_rate = in_rate.max(1);
        let out_rate = out_rate.max(1);
        self.last_in_rate = in_rate;

        self.sync_config(shared, in_rate, out_ch);

        // Zero-modification pure passthrough fast path
        if self.tempo.is_bypass()
            && self.replay_gain.is_unity_bypass()
            && self.equalizer.is_bypass()
            && in_ch == out_ch
            && in_rate == out_rate
        {
            self.last_work_ch = in_ch;
            return input.to_vec();
        }

        // Downmix early when in_ch > out_ch so tempo/EQ/resampler operate on output topology
        let downmixed;
        let (stage_in, work_ch) = if in_ch > out_ch {
            downmixed = map_channels(input, in_ch, out_ch);
            (downmixed.as_slice(), out_ch)
        } else {
            (input, in_ch)
        };
        self.last_work_ch = work_ch;

        // 1. Time-stretching (exact bypass at 1.0x)
        let mut buf = self.tempo.process(stage_in, in_rate, work_ch);
        if buf.is_empty() {
            return buf;
        }

        // 2. ReplayGain / loudness normalization
        self.replay_gain.process_in_place(&mut buf, work_ch);

        // Upmix (e.g. mono 1ch -> stereo 2ch headphones) before EQ/balance so L/R balance applies
        if work_ch != out_ch {
            buf = map_channels(&buf, work_ch, out_ch);
        }

        // 3. 10-band Biquad EQ + L/R Balance + Preamp (soft limiter applied once at chain end)
        self.equalizer
            .process_in_place_unlimited(&mut buf, in_rate, out_ch);

        // 4. Rubato Sinc resampling (native-rate bypass)
        let mut out = self
            .resampler
            .process(&buf, out_ch, in_rate, out_ch, out_rate);

        // Single unconditional final soft limiter across every non-bypass DSP stage
        for s in &mut out {
            *s = soft_limit(*s);
        }
        out
    }

    pub fn flush(&mut self, out_ch: usize, out_rate: u32) -> Vec<f32> {
        let mut out = Vec::new();
        let mut tempo_tail = self.tempo.flush(self.last_in_rate, self.last_work_ch);
        if !tempo_tail.is_empty() {
            self.replay_gain
                .process_in_place(&mut tempo_tail, self.last_work_ch);
            if self.last_work_ch != out_ch {
                tempo_tail = map_channels(&tempo_tail, self.last_work_ch, out_ch);
            }
            self.equalizer
                .process_in_place_unlimited(&mut tempo_tail, self.last_in_rate, out_ch);
            let resampled =
                self.resampler
                    .process(&tempo_tail, out_ch, self.last_in_rate, out_ch, out_rate);
            out.extend_from_slice(&resampled);
        }
        let rs_tail = self.resampler.flush(out_ch);
        out.extend_from_slice(&rs_tail);
        for s in &mut out {
            *s = soft_limit(*s);
        }
        out
    }

    pub fn reset(&mut self) {
        self.tempo.reset();
        self.equalizer.reset();
        self.resampler.reset();
    }
}
