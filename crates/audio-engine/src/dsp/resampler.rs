//! High-quality pure-Rust `rubato` Sinc resampler with channel mapping and
//! native-rate zero-copy bypass.

use rubato::{
    FastFixedIn, PolynomialDegree, Resampler, SincFixedIn, SincInterpolationParameters,
    SincInterpolationType, WindowFunction,
};

const RESAMPLER_CHUNK_FRAMES: usize = 1024;

enum ResamplerBackend {
    Sinc(Box<SincFixedIn<f32>>),
    Fast(Box<FastFixedIn<f32>>),
}

impl ResamplerBackend {
    fn process_into_buffer<V: AsRef<[f32]>>(
        &mut self,
        input: &[V],
        output: &mut [Vec<f32>],
    ) -> Result<(usize, usize), rubato::ResampleError> {
        match self {
            Self::Sinc(r) => r.process_into_buffer(input, output, None),
            Self::Fast(r) => r.process_into_buffer(input, output, None),
        }
    }

    fn process_partial_into_buffer<V: AsRef<[f32]>>(
        &mut self,
        input: Option<&[V]>,
        output: &mut [Vec<f32>],
    ) -> Result<(usize, usize), rubato::ResampleError> {
        match self {
            Self::Sinc(r) => r.process_partial_into_buffer(input, output, None),
            Self::Fast(r) => r.process_partial_into_buffer(input, output, None),
        }
    }

    fn output_frames_max(&self) -> usize {
        match self {
            Self::Sinc(r) => r.output_frames_max(),
            Self::Fast(r) => r.output_frames_max(),
        }
    }

    fn reset(&mut self) {
        match self {
            Self::Sinc(r) => r.reset(),
            Self::Fast(r) => r.reset(),
        }
    }
}

pub struct AudioResampler {
    in_rate: u32,
    out_rate: u32,
    channels: usize,
    high_quality: bool,
    backend: Option<ResamplerBackend>,
    pending_in: Vec<Vec<f32>>,
    pending_read_pos: usize,
    out_buf: Vec<Vec<f32>>,
}

impl Default for AudioResampler {
    fn default() -> Self {
        Self::new(true)
    }
}

impl AudioResampler {
    pub fn new(high_quality: bool) -> Self {
        Self {
            in_rate: 0,
            out_rate: 0,
            channels: 0,
            high_quality,
            backend: None,
            pending_in: Vec::new(),
            pending_read_pos: 0,
            out_buf: Vec::new(),
        }
    }

    pub fn high_quality(&self) -> bool {
        self.high_quality
    }

    pub fn set_high_quality(&mut self, high_quality: bool) {
        if self.high_quality != high_quality {
            self.high_quality = high_quality;
            self.backend = None;
            self.in_rate = 0;
            self.out_rate = 0;
            self.pending_in.clear();
            self.pending_read_pos = 0;
            self.out_buf.clear();
        }
    }

    pub fn reset(&mut self) {
        if let Some(ref mut backend) = self.backend {
            backend.reset();
        }
        for ch in &mut self.pending_in {
            ch.clear();
        }
        self.pending_read_pos = 0;
    }

    /// Adapt channel layout (`in_ch -> out_ch`) and resample (`in_rate -> out_rate`)
    /// using `rubato` Sinc (high quality) or cubic polynomial (low power).
    /// Bypasses resampling completely when `in_rate == out_rate`.
    pub fn process(
        &mut self,
        input: &[f32],
        in_ch: usize,
        in_rate: u32,
        out_ch: usize,
        out_rate: u32,
    ) -> Vec<f32> {
        if in_ch == 0 || out_ch == 0 || input.is_empty() {
            return Vec::new();
        }
        let in_rate = in_rate.max(1);
        let out_rate = out_rate.max(1);

        // Native sample rate bypass (zero resampling overhead)
        if in_rate == out_rate {
            if self.backend.is_some() {
                self.backend = None;
                self.pending_in.clear();
                self.out_buf.clear();
            }
            self.in_rate = in_rate;
            self.out_rate = out_rate;
            self.channels = out_ch;
            if in_ch == out_ch {
                return input.to_vec();
            }
            return map_channels(input, in_ch, out_ch);
        }

        self.ensure_backend(in_rate, out_rate, out_ch);

        let mapped_storage;
        let aligned = if in_ch == out_ch {
            input
        } else {
            mapped_storage = map_channels(input, in_ch, out_ch);
            &mapped_storage
        };
        let frames = aligned.len() / out_ch;
        for f in 0..frames {
            let base = f * out_ch;
            for c in 0..out_ch {
                self.pending_in[c].push(aligned[base + c]);
            }
        }

        let ratio = (out_rate as f64) / (in_rate as f64);
        let mut interleaved_out =
            Vec::with_capacity(((frames as f64) * ratio).ceil() as usize * out_ch + out_ch * 16);

        let Some(ref mut backend) = self.backend else {
            return aligned.to_vec();
        };

        while self.pending_in[0]
            .len()
            .saturating_sub(self.pending_read_pos)
            >= RESAMPLER_CHUNK_FRAMES
        {
            let start = self.pending_read_pos;
            let end = start + RESAMPLER_CHUNK_FRAMES;
            let chunk_refs: Vec<&[f32]> = self.pending_in.iter().map(|c| &c[start..end]).collect();
            match backend.process_into_buffer(&chunk_refs, &mut self.out_buf) {
                Ok((_, out_frames)) => {
                    for f in 0..out_frames {
                        for ch_out in self.out_buf.iter().take(out_ch) {
                            let s = ch_out[f];
                            interleaved_out.push(if s.is_finite() { s } else { 0.0 });
                        }
                    }
                    self.pending_read_pos = end;
                }
                Err(e) => {
                    tracing::warn!("rubato resample error: {e}");
                    break;
                }
            }
        }

        // Periodically compact consumed prefix without per-chunk O(N) Vec::drain shifting
        if self.pending_read_pos >= RESAMPLER_CHUNK_FRAMES * 4 {
            let remaining = self.pending_in[0]
                .len()
                .saturating_sub(self.pending_read_pos);
            for ch_buf in &mut self.pending_in {
                ch_buf.copy_within(self.pending_read_pos.., 0);
                ch_buf.truncate(remaining);
            }
            self.pending_read_pos = 0;
        }

        interleaved_out
    }

    /// Flush remaining buffered frames at EOF using `process_partial_into_buffer`.
    pub fn flush(&mut self, out_ch: usize) -> Vec<f32> {
        let Some(ref mut backend) = self.backend else {
            return Vec::new();
        };
        if self.pending_in.is_empty()
            || self.pending_in[0].len() <= self.pending_read_pos
            || out_ch == 0
        {
            self.reset();
            return Vec::new();
        }

        let start = self.pending_read_pos;
        let tail_refs: Vec<&[f32]> = self.pending_in.iter().map(|c| &c[start..]).collect();
        let mut interleaved_out = Vec::new();
        if let Ok((_, out_frames)) =
            backend.process_partial_into_buffer(Some(&tail_refs), &mut self.out_buf)
        {
            for f in 0..out_frames {
                for ch_out in self.out_buf.iter().take(out_ch) {
                    let s = ch_out[f];
                    interleaved_out.push(if s.is_finite() { s } else { 0.0 });
                }
            }
        }

        self.reset();
        interleaved_out
    }

    fn ensure_backend(&mut self, in_rate: u32, out_rate: u32, channels: usize) {
        if self.backend.is_some()
            && self.in_rate == in_rate
            && self.out_rate == out_rate
            && self.channels == channels
        {
            return;
        }
        self.pending_read_pos = 0;
        let ratio = (out_rate as f64) / (in_rate as f64);
        let backend = if self.high_quality {
            // 64-tap BlackmanHarris2 Sinc with 128x oversampling + Linear interpolation:
            // >110 dB stopband rejection (transparent for 16/24-bit playback) with ~3-4x faster
            // table init and decode-thread CPU cost on mobile (iOS 44.1kHz -> 48kHz).
            let params = SincInterpolationParameters {
                sinc_len: 64,
                f_cutoff: 0.95,
                oversampling_factor: 128,
                interpolation: SincInterpolationType::Linear,
                window: WindowFunction::BlackmanHarris2,
            };
            SincFixedIn::<f32>::new(ratio, 1.0, params, RESAMPLER_CHUNK_FRAMES, channels)
                .map(|r| ResamplerBackend::Sinc(Box::new(r)))
        } else {
            FastFixedIn::<f32>::new(
                ratio,
                1.0,
                PolynomialDegree::Cubic,
                RESAMPLER_CHUNK_FRAMES,
                channels,
            )
            .map(|r| ResamplerBackend::Fast(Box::new(r)))
        };

        match backend {
            Ok(b) => {
                let max_out = b.output_frames_max().max(RESAMPLER_CHUNK_FRAMES);
                self.pending_in = vec![Vec::with_capacity(RESAMPLER_CHUNK_FRAMES * 2); channels];
                self.out_buf = vec![vec![0.0f32; max_out]; channels];
                self.backend = Some(b);
                self.in_rate = in_rate;
                self.out_rate = out_rate;
                self.channels = channels;
            }
            Err(e) => {
                tracing::error!(
                    "failed to construct rubato resampler ({in_rate}->{out_rate}): {e}"
                );
                self.backend = None;
            }
        }
    }
}

pub fn map_channels(input: &[f32], in_ch: usize, out_ch: usize) -> Vec<f32> {
    if in_ch == 0 || out_ch == 0 || input.is_empty() {
        return Vec::new();
    }
    if in_ch == out_ch {
        return input.to_vec();
    }
    let frames = input.len() / in_ch;
    let mut out = Vec::with_capacity(frames * out_ch);
    const INV_SQRT2: f32 = std::f32::consts::FRAC_1_SQRT_2;

    if in_ch == 1 && out_ch >= 2 {
        for &s in input.iter().take(frames) {
            out.push(s);
            out.push(s);
            out.extend(std::iter::repeat_n(0.0, out_ch - 2));
        }
        return out;
    }

    if out_ch == 1 && in_ch >= 2 {
        let scale = 1.0 / (in_ch as f32);
        for f in 0..frames {
            let base = f * in_ch;
            if in_ch == 2 {
                out.push(0.5 * (input[base] + input[base + 1]));
            } else {
                let mut sum = 0.0f32;
                let mut count = 0.0f32;
                for c in 0..in_ch {
                    if in_ch >= 6 && c == 3 {
                        continue; // Exclude LFE from mono fold-down
                    }
                    sum += input[base + c];
                    count += 1.0;
                }
                let norm = if count > 0.0 { 1.0 / count } else { scale };
                out.push(sum * norm);
            }
        }
        return out;
    }

    if out_ch == 2 && in_ch >= 3 {
        for f in 0..frames {
            let base = f * in_ch;
            let fl = input[base];
            let fr = input[base + 1];
            let (l, r) = match in_ch {
                3 => {
                    // FL, FR, FC
                    let fc = input[base + 2];
                    (
                        (fl + INV_SQRT2 * fc) * 0.5858,
                        (fr + INV_SQRT2 * fc) * 0.5858,
                    )
                }
                4 => {
                    // FL, FR, BL, BR
                    let bl = input[base + 2];
                    let br = input[base + 3];
                    (
                        (fl + INV_SQRT2 * bl) * 0.5858,
                        (fr + INV_SQRT2 * br) * 0.5858,
                    )
                }
                5 => {
                    // FL, FR, FC, BL, BR
                    let fc = input[base + 2];
                    let bl = input[base + 3];
                    let br = input[base + 4];
                    (
                        (fl + INV_SQRT2 * fc + INV_SQRT2 * bl) * 0.4142,
                        (fr + INV_SQRT2 * fc + INV_SQRT2 * br) * 0.4142,
                    )
                }
                6 => {
                    // 5.1: FL, FR, FC, LFE, BL, BR
                    let fc = input[base + 2];
                    let bl = input[base + 4];
                    let br = input[base + 5];
                    (
                        (fl + INV_SQRT2 * fc + INV_SQRT2 * bl) * 0.4142,
                        (fr + INV_SQRT2 * fc + INV_SQRT2 * br) * 0.4142,
                    )
                }
                7 => {
                    // 6.1: FL, FR, FC, LFE, BL, BR, BC
                    let fc = input[base + 2];
                    let bl = input[base + 4];
                    let br = input[base + 5];
                    let bc = input[base + 6];
                    (
                        (fl + INV_SQRT2 * fc + 0.5 * bl + 0.5 * bc) * 0.37,
                        (fr + INV_SQRT2 * fc + 0.5 * br + 0.5 * bc) * 0.37,
                    )
                }
                _ => {
                    // 7.1+: FL, FR, FC, LFE, BL, BR, SL, SR
                    let fc = input[base + 2];
                    let bl = input[base + 4];
                    let br = input[base + 5];
                    let sl = input[base + 6];
                    let sr = input[base + 7];
                    (
                        (fl + INV_SQRT2 * fc + 0.5 * bl + 0.5 * sl) * 0.37,
                        (fr + INV_SQRT2 * fc + 0.5 * br + 0.5 * sr) * 0.37,
                    )
                }
            };
            out.push(l);
            out.push(r);
        }
        return out;
    }

    for f in 0..frames {
        let base = f * in_ch;
        for c in 0..out_ch {
            out.push(if c < in_ch { input[base + c] } else { 0.0 });
        }
    }
    out
}
