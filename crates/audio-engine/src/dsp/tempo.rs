//! Pure-Rust WSOLA (Waveform Similarity Overlap-Add) time-stretching processor.
//!
//! Preserves pitch across `0.5x..=2.0x` playback speeds and performs an exact
//! zero-modification bypass when `(speed - 1.0).abs() < 1e-4`.

use std::f32::consts::TAU;

pub const MIN_PLAYBACK_SPEED: f32 = 0.5;
pub const MAX_PLAYBACK_SPEED: f32 = 2.0;

pub struct TempoProcessor {
    speed: f32,
    sample_rate: u32,
    channels: usize,
    window_frames: usize,
    hop_syn: usize,
    search_delta: usize,
    corr_stride: usize,
    hann: Vec<f32>,
    input_buf: Vec<f32>,
    prev_tail: Vec<f32>,
    natural_ref: Vec<f32>,
    analysis_pos: f64,
    primed: bool,
}

impl Default for TempoProcessor {
    fn default() -> Self {
        Self::new(1.0)
    }
}

impl TempoProcessor {
    pub fn new(speed: f32) -> Self {
        let mut p = Self {
            speed: clamp_speed(speed),
            sample_rate: 48_000,
            channels: 2,
            window_frames: 0,
            hop_syn: 0,
            search_delta: 0,
            corr_stride: 1,
            hann: Vec::new(),
            input_buf: Vec::new(),
            prev_tail: Vec::new(),
            natural_ref: Vec::new(),
            analysis_pos: 0.0,
            primed: false,
        };
        p.reconfigure_geometry(48_000, 2);
        p
    }

    pub fn speed(&self) -> f32 {
        self.speed
    }

    pub fn is_bypass(&self) -> bool {
        (self.speed - 1.0).abs() < 1e-4
    }

    pub fn set_speed(&mut self, speed: f32) {
        self.speed = clamp_speed(speed);
    }

    pub fn buffered_source_frames(&self) -> usize {
        if self.channels == 0 {
            return 0;
        }
        let total = self.input_buf.len() / self.channels;
        if self.primed {
            total.saturating_sub(self.analysis_pos.floor().max(0.0) as usize)
        } else {
            total
        }
    }

    pub fn reset(&mut self) {
        self.input_buf.clear();
        self.prev_tail.fill(0.0);
        self.natural_ref.fill(0.0);
        self.analysis_pos = 0.0;
        self.primed = false;
    }

    fn reconfigure_geometry(&mut self, sample_rate: u32, channels: usize) {
        let sr = sample_rate.max(1);
        let ch = channels.max(1);
        if self.window_frames > 0 && self.sample_rate == sr && self.channels == ch {
            return;
        }
        self.sample_rate = sr;
        self.channels = ch;

        let mut win = ((sr as usize) * 40) / 1000;
        win = win.clamp(512, 8192);
        if !win.is_multiple_of(2) {
            win += 1;
        }
        let hop = win / 2;
        let delta = (((sr as usize) * 12) / 1000).clamp(64, hop);

        // Periodic Hann window guarantees hann[i] + hann[i + hop] == 1.0
        let hann: Vec<f32> = (0..win)
            .map(|i| 0.5 * (1.0 - (TAU * (i as f32) / (win as f32)).cos()))
            .collect();

        self.window_frames = win;
        self.hop_syn = hop;
        self.search_delta = delta;
        self.corr_stride = (sr / 24_000).max(1) as usize;
        self.hann = hann;
        self.prev_tail = vec![0.0; hop * ch];
        self.natural_ref = vec![0.0; hop * ch];
        self.input_buf.clear();
        self.analysis_pos = 0.0;
        self.primed = false;
    }

    /// Process interleaved PCM frames.
    ///
    /// Returns the input samples **bit-for-bit untouched** when `is_bypass()` is true
    /// and no buffered state remains.
    pub fn process(&mut self, input: &[f32], sample_rate: u32, channels: usize) -> Vec<f32> {
        if channels == 0 || input.is_empty() {
            return Vec::new();
        }
        if self.is_bypass() && self.input_buf.is_empty() && !self.primed {
            return input.to_vec();
        }

        self.reconfigure_geometry(sample_rate, channels);
        self.input_buf.extend_from_slice(input);

        if self.is_bypass() {
            return self.flush(sample_rate, channels);
        }

        let mut out =
            Vec::with_capacity(((input.len() as f64) / (self.speed as f64)) as usize + 64);
        self.synthesize_available(&mut out);
        out
    }

    /// Flush remaining tail samples at EOF and reset internal buffers.
    pub fn flush(&mut self, sample_rate: u32, channels: usize) -> Vec<f32> {
        if channels == 0 {
            return Vec::new();
        }
        if !self.primed && self.input_buf.is_empty() {
            return Vec::new();
        }
        self.reconfigure_geometry(sample_rate, channels);
        let ch = self.channels;
        let hop = self.hop_syn;
        let mut out = Vec::new();

        if self.primed {
            // Emit a phase-aligned crossfade tail and preserve any unconsumed trailing frames
            let avail_frames = self.input_buf.len() / ch;
            let nominal = (self.analysis_pos.round().max(0.0) as usize).min(avail_frames);
            let best_pos = if nominal
                .saturating_add(self.search_delta)
                .saturating_add(self.window_frames)
                <= avail_frames
            {
                let min_pos = nominal.saturating_sub(self.search_delta);
                let max_pos = nominal + self.search_delta;
                find_best_overlap(
                    &self.input_buf,
                    &self.natural_ref,
                    ch,
                    hop,
                    min_pos,
                    max_pos,
                    nominal,
                    self.corr_stride,
                )
            } else {
                nominal
            };
            let rem = avail_frames.saturating_sub(best_pos);
            let blend_frames = rem.min(hop);
            for i in 0..blend_frames {
                let w = self.hann[i];
                for c in 0..ch {
                    out.push(
                        self.prev_tail[i * ch + c] + self.input_buf[(best_pos + i) * ch + c] * w,
                    );
                }
            }
            if blend_frames < hop {
                for i in blend_frames..hop {
                    for c in 0..ch {
                        out.push(self.prev_tail[i * ch + c]);
                    }
                }
            }
            let tail_start = best_pos + blend_frames;
            if tail_start < avail_frames {
                out.extend_from_slice(&self.input_buf[tail_start * ch..avail_frames * ch]);
            }
        } else if !self.input_buf.is_empty() {
            out.extend_from_slice(&self.input_buf);
        }

        self.reset();
        out
    }

    fn synthesize_available(&mut self, out: &mut Vec<f32>) {
        let ch = self.channels;
        let win = self.window_frames;
        let hop = self.hop_syn;
        let delta = self.search_delta;
        let stride = self.corr_stride;

        // Prime first grain directly to preserve transient onset with zero fade-in loss
        if !self.primed {
            let avail = self.input_buf.len() / ch;
            if avail < win {
                return;
            }
            out.extend_from_slice(&self.input_buf[..hop * ch]);
            for i in 0..hop {
                let w_tail = self.hann[hop + i];
                for c in 0..ch {
                    let s = self.input_buf[(hop + i) * ch + c];
                    self.prev_tail[i * ch + c] = s * w_tail;
                    self.natural_ref[i * ch + c] = s;
                }
            }
            self.analysis_pos = (hop as f64) * (self.speed as f64);
            self.primed = true;
        }

        loop {
            let avail = self.input_buf.len() / ch;
            let nominal = self.analysis_pos.round().max(0.0) as usize;
            let max_needed = nominal.saturating_add(delta).saturating_add(win);
            if max_needed > avail {
                break;
            }

            let min_pos = nominal.saturating_sub(delta);
            let max_pos = nominal + delta;
            let best_pos = find_best_overlap(
                &self.input_buf,
                &self.natural_ref,
                ch,
                hop,
                min_pos,
                max_pos,
                nominal,
                stride,
            );

            // Overlap-add first half with previous grain's tail
            for i in 0..hop {
                let w_head = self.hann[i];
                for c in 0..ch {
                    let s = self.input_buf[(best_pos + i) * ch + c];
                    out.push(self.prev_tail[i * ch + c] + s * w_head);
                }
            }

            // Store second half windowed into prev_tail and raw into natural_ref
            for i in 0..hop {
                let w_tail = self.hann[hop + i];
                for c in 0..ch {
                    let s = self.input_buf[(best_pos + hop + i) * ch + c];
                    self.prev_tail[i * ch + c] = s * w_tail;
                }
            }

            let ref_start = (best_pos + hop).min(avail.saturating_sub(hop));
            self.natural_ref
                .copy_from_slice(&self.input_buf[ref_start * ch..(ref_start + hop) * ch]);

            self.analysis_pos += (hop as f64) * (self.speed as f64);

            // Compact consumed prefix so memory stays bounded on long tracks
            let safe_keep_from = (self.analysis_pos.floor() as usize).saturating_sub(delta + 2);
            if safe_keep_from >= win {
                self.input_buf.drain(0..safe_keep_from * ch);
                self.analysis_pos -= safe_keep_from as f64;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn find_best_overlap(
    input_buf: &[f32],
    natural_ref: &[f32],
    channels: usize,
    hop: usize,
    min_pos: usize,
    max_pos: usize,
    nominal: usize,
    stride: usize,
) -> usize {
    let mut best_pos = nominal;
    let mut best_score = f32::NEG_INFINITY;

    let mut pos = min_pos;
    while pos <= max_pos {
        let mut num = 0.0f32;
        let mut energy_cand = 0.0f32;
        let mut energy_ref = 0.0f32;

        let mut i = 0;
        while i < hop {
            let mut ref_mono = 0.0f32;
            let mut cand_mono = 0.0f32;
            let ref_base = i * channels;
            let cand_base = (pos + i) * channels;
            for c in 0..channels {
                ref_mono += natural_ref[ref_base + c];
                cand_mono += input_buf[cand_base + c];
            }
            num += ref_mono * cand_mono;
            energy_cand += cand_mono * cand_mono;
            energy_ref += ref_mono * ref_mono;
            i += stride;
        }

        let denom = (energy_cand * energy_ref).sqrt();
        let score = if denom > 1e-8 {
            num / denom
        } else if pos == nominal {
            0.0
        } else {
            -1.0
        };

        if score > best_score {
            best_score = score;
            best_pos = pos;
        }
        pos += 1;
    }

    best_pos
}

pub fn clamp_speed(speed: f32) -> f32 {
    if !speed.is_finite() {
        return 1.0;
    }
    speed.clamp(MIN_PLAYBACK_SPEED, MAX_PLAYBACK_SPEED)
}
