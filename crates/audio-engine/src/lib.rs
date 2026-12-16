//! Scheme A pure-Rust audio engine.
//!
//! Pipeline:
//! `CachedStreamReader (Read + Seek)` -> `Symphonia` decoder worker thread
//! -> lock-free `ringbuf` PCM buffer -> real-time `cpal` output callback.

use core_model::{AudioCommand, PlaybackEvent, PlaybackState, TrackPlaybackMeta};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use parking_lot::Mutex;
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::HeapRb;
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use stream_cache::CachedStreamReader;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;
use thiserror::Error;
use tokio::sync::broadcast;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("no default audio output device available")]
    NoOutputDevice,
    #[error("probe failed: {0}")]
    Probe(String),
    #[error("no supported audio track found")]
    NoAudioTrack,
    #[error("decoder init failed: {0}")]
    Decoder(String),
    #[error("cpal output error: {0}")]
    Output(String),
}

/// Wrapper implementing `symphonia::core::io::MediaSource` for `CachedStreamReader`.
struct StreamMediaSource {
    inner: CachedStreamReader,
}

impl Read for StreamMediaSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Seek for StreamMediaSource {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

impl MediaSource for StreamMediaSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.inner.byte_len())
    }
}

struct SharedControl {
    paused: AtomicBool,
    stop_flag: AtomicBool,
    /// Pending seek target in milliseconds (`u64::MAX` means no pending seek).
    pending_seek_ms: AtomicU64,
    /// Linear volume stored as f32 bits (0.0..=1.0).
    volume_bits: AtomicU32,
}

impl SharedControl {
    fn new(volume: f32) -> Self {
        Self {
            paused: AtomicBool::new(false),
            stop_flag: AtomicBool::new(false),
            pending_seek_ms: AtomicU64::new(u64::MAX),
            volume_bits: AtomicU32::new(volume.clamp(0.0, 1.0).to_bits()),
        }
    }

    fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Relaxed))
    }

    fn set_volume(&self, v: f32) {
        self.volume_bits
            .store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }
}

struct ActivePlayback {
    control: Arc<SharedControl>,
    worker: Option<JoinHandle<()>>,
}

/// Thread-safe handle to Open Music's Scheme A audio engine.
pub struct AudioEngine {
    active: Mutex<Option<ActivePlayback>>,
    volume: AtomicU32,
    events_tx: broadcast::Sender<PlaybackEvent>,
}

impl AudioEngine {
    pub fn new() -> Self {
        let (events_tx, _) = broadcast::channel(128);
        Self {
            active: Mutex::new(None),
            volume: AtomicU32::new(1.0f32.to_bits()),
            events_tx,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<PlaybackEvent> {
        self.events_tx.subscribe()
    }

    /// Start playing a stream backed by `CachedStreamReader`.
    pub fn play_stream(
        &self,
        reader: CachedStreamReader,
        meta: TrackPlaybackMeta,
    ) -> Result<(), AudioError> {
        self.stop_current();

        let initial_vol = f32::from_bits(self.volume.load(Ordering::Relaxed));
        let control = Arc::new(SharedControl::new(initial_vol));
        let ctrl_worker = control.clone();
        let events_tx = self.events_tx.clone();

        let _ = events_tx.send(PlaybackEvent::TrackChanged(Some(meta.clone())));
        let _ = events_tx.send(PlaybackEvent::StateChanged(PlaybackState::Buffering));

        let worker = thread::Builder::new()
            .name("open-music-decode".into())
            .spawn(move || {
                if let Err(err) = run_playback_loop(reader, meta, ctrl_worker, events_tx.clone()) {
                    tracing::error!("playback error: {err}");
                    let _ = events_tx.send(PlaybackEvent::Error(err.to_string()));
                    let _ = events_tx.send(PlaybackEvent::StateChanged(PlaybackState::Error));
                }
            })
            .map_err(|e| AudioError::Output(e.to_string()))?;

        *self.active.lock() = Some(ActivePlayback {
            control,
            worker: Some(worker),
        });
        Ok(())
    }

    pub fn send_command(&self, cmd: AudioCommand) {
        match cmd {
            AudioCommand::Pause => {
                if let Some(ref active) = *self.active.lock() {
                    active.control.paused.store(true, Ordering::SeqCst);
                    let _ = self
                        .events_tx
                        .send(PlaybackEvent::StateChanged(PlaybackState::Paused));
                }
            }
            AudioCommand::Resume => {
                if let Some(ref active) = *self.active.lock() {
                    active.control.paused.store(false, Ordering::SeqCst);
                    let _ = self
                        .events_tx
                        .send(PlaybackEvent::StateChanged(PlaybackState::Playing));
                }
            }
            AudioCommand::Stop => {
                self.stop_current();
                let _ = self
                    .events_tx
                    .send(PlaybackEvent::StateChanged(PlaybackState::Stopped));
            }
            AudioCommand::SeekMs(ms) => {
                if let Some(ref active) = *self.active.lock() {
                    active.control.pending_seek_ms.store(ms, Ordering::SeqCst);
                }
            }
            AudioCommand::SetVolume(vol) => {
                let clamped = vol.clamp(0.0, 1.0);
                self.volume.store(clamped.to_bits(), Ordering::Relaxed);
                if let Some(ref active) = *self.active.lock() {
                    active.control.set_volume(clamped);
                }
            }
        }
    }

    fn stop_current(&self) {
        let prev = self.active.lock().take();
        if let Some(mut active) = prev {
            active.control.stop_flag.store(true, Ordering::SeqCst);
            if let Some(handle) = active.worker.take() {
                let _ = handle.join();
            }
        }
    }
}

impl Default for AudioEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop_current();
    }
}

/// Probe and decode an audio stream via Symphonia, streaming PCM to the OS audio device via `cpal`.
fn run_playback_loop(
    reader: CachedStreamReader,
    meta: TrackPlaybackMeta,
    control: Arc<SharedControl>,
    events_tx: broadcast::Sender<PlaybackEvent>,
) -> Result<(), AudioError> {
    let cache_ref = reader.cache().clone();
    let total_bytes = reader.byte_len();

    let mut hint = Hint::new();
    if let Some(ref ext) = meta.extension_hint {
        hint.with_extension(ext);
    }

    let mss = MediaSourceStream::new(
        Box::new(StreamMediaSource { inner: reader }),
        Default::default(),
    );
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| AudioError::Probe(e.to_string()))?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or(AudioError::NoAudioTrack)?;

    let track_id = track.id;
    let codec_params = track.codec_params.clone();
    let src_sample_rate = codec_params.sample_rate.unwrap_or(44_100);
    let src_channels = codec_params.channels.map(|c| c.count()).unwrap_or(2);
    let time_base = codec_params.time_base;
    let duration_ms = codec_params
        .n_frames
        .map(|frames| (frames * 1000) / (src_sample_rate.max(1) as u64))
        .or(meta.duration_ms);

    let mut decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|e| AudioError::Decoder(e.to_string()))?;

    // Open cpal default output device
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or(AudioError::NoOutputDevice)?;
    let default_cfg = device
        .default_output_config()
        .map_err(|e| AudioError::Output(e.to_string()))?;

    let out_sample_rate = default_cfg.sample_rate().0;
    let out_channels = default_cfg.channels() as usize;

    // Lock-free PCM ring buffer (~400ms of audio at output sample rate)
    let rb_capacity = ((out_sample_rate as usize) * out_channels * 2) / 5;
    let rb = HeapRb::<f32>::new(rb_capacity.max(8192));
    let (mut prod, mut cons) = rb.split();

    let cb_control = control.clone();
    let stream_cfg: cpal::StreamConfig = default_cfg.into();
    let stream = device
        .build_output_stream(
            &stream_cfg,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                if cb_control.paused.load(Ordering::Relaxed)
                    || cb_control.stop_flag.load(Ordering::Relaxed)
                {
                    data.fill(0.0);
                    return;
                }
                let vol = cb_control.volume();
                for sample in data.iter_mut() {
                    *sample = cons.try_pop().unwrap_or(0.0) * vol;
                }
            },
            |err| tracing::error!("cpal output stream error: {err}"),
            None,
        )
        .map_err(|e| AudioError::Output(e.to_string()))?;

    stream
        .play()
        .map_err(|e| AudioError::Output(e.to_string()))?;
    let _ = events_tx.send(PlaybackEvent::StateChanged(PlaybackState::Playing));

    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut last_event_ms: u64 = 0;

    while !control.stop_flag.load(Ordering::Relaxed) {
        // Handle pending seek
        let seek_target = control.pending_seek_ms.swap(u64::MAX, Ordering::SeqCst);
        if seek_target != u64::MAX {
            let secs = seek_target / 1000;
            let frac = (seek_target % 1000) as f64 / 1000.0;
            if let Ok(seeked) = format.seek(
                SeekMode::Coarse,
                SeekTo::Time {
                    time: Time::new(secs, frac),
                    track_id: Some(track_id),
                },
            ) {
                decoder.reset();
                let pos_ms = time_base
                    .map(|tb| {
                        let t = tb.calc_time(seeked.actual_ts);
                        t.seconds * 1000 + (t.frac * 1000.0) as u64
                    })
                    .unwrap_or(seek_target);
                let _ = events_tx.send(PlaybackEvent::PositionUpdated {
                    position_ms: pos_ms,
                    duration_ms,
                    buffered_bytes: cache_ref.cached_bytes(),
                    total_bytes: Some(total_bytes),
                });
            }
        }

        if control.paused.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(20));
            continue;
        }

        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(ref e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                // Drain remaining ring buffer samples before signaling TrackFinished
                while !control.stop_flag.load(Ordering::Relaxed) && prod.occupied_len() > 0 {
                    thread::sleep(Duration::from_millis(15));
                }
                if !control.stop_flag.load(Ordering::Relaxed) {
                    let _ = events_tx.send(PlaybackEvent::TrackFinished(meta.track_id.clone()));
                    let _ = events_tx.send(PlaybackEvent::StateChanged(PlaybackState::Idle));
                }
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => return Err(AudioError::Decoder(e.to_string())),
        };

        if packet.track_id() != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => return Err(AudioError::Decoder(e.to_string())),
        };

        // Emit throttled position updates (~250ms)
        if let Some(tb) = time_base {
            let t = tb.calc_time(packet.ts());
            let pos_ms = t.seconds * 1000 + (t.frac * 1000.0) as u64;
            if pos_ms.abs_diff(last_event_ms) >= 250 {
                last_event_ms = pos_ms;
                let _ = events_tx.send(PlaybackEvent::PositionUpdated {
                    position_ms: pos_ms,
                    duration_ms,
                    buffered_bytes: cache_ref.cached_bytes(),
                    total_bytes: Some(total_bytes),
                });
            }
        }

        let spec = *decoded.spec();
        let actual_channels = if spec.channels.count() > 0 {
            spec.channels.count()
        } else {
            src_channels
        };
        let actual_sample_rate = if spec.rate > 0 {
            spec.rate
        } else {
            src_sample_rate
        };
        let buf = sample_buf
            .get_or_insert_with(|| SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
        buf.copy_interleaved_ref(decoded);
        let samples = buf.samples();

        // Channel adapt + simple linear rate adapt when source rate != device rate
        let adapted = adapt_pcm(
            samples,
            actual_channels,
            actual_sample_rate,
            out_channels,
            out_sample_rate,
        );

        let mut offset = 0;
        while offset < adapted.len() && !control.stop_flag.load(Ordering::Relaxed) {
            let pushed = prod.push_slice(&adapted[offset..]);
            offset += pushed;
            if offset < adapted.len() {
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    drop(stream);
    Ok(())
}

/// Lightweight channel mapping and linear resampling for Phase 1 baseline.
/// Phase 3 can swap in `rubato` sinc resampling for audiophile-grade SRC.
fn adapt_pcm(input: &[f32], in_ch: usize, in_rate: u32, out_ch: usize, out_rate: u32) -> Vec<f32> {
    if in_ch == 0 || out_ch == 0 || input.is_empty() {
        return Vec::new();
    }
    let in_frames = input.len() / in_ch;
    if in_ch == out_ch && in_rate == out_rate {
        return input.to_vec();
    }

    let ratio = (out_rate as f64) / (in_rate.max(1) as f64);
    let out_frames = ((in_frames as f64) * ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_frames * out_ch);

    for of in 0..out_frames {
        let src_pos = (of as f64) / ratio;
        let idx0 = (src_pos.floor() as usize).min(in_frames.saturating_sub(1));
        let idx1 = (idx0 + 1).min(in_frames.saturating_sub(1));
        let frac = (src_pos - idx0 as f64) as f32;

        for ch in 0..out_ch {
            let src_ch = ch.min(in_ch - 1);
            let s0 = input[idx0 * in_ch + src_ch];
            let s1 = input[idx1 * in_ch + src_ch];
            out.push(s0 + (s1 - s0) * frac);
        }
    }
    out
}

/// Headless verification helper: probe & decode an audio stream via `CachedStreamReader`
/// without requiring physical speaker hardware.
pub fn decode_stream_summary(
    reader: CachedStreamReader,
    extension_hint: Option<&str>,
) -> Result<(u32, usize, u64), AudioError> {
    let mut hint = Hint::new();
    if let Some(ext) = extension_hint {
        hint.with_extension(ext);
    }
    let mss = MediaSourceStream::new(
        Box::new(StreamMediaSource { inner: reader }),
        Default::default(),
    );
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| AudioError::Probe(e.to_string()))?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or(AudioError::NoAudioTrack)?;
    let track_id = track.id;
    let mut sr = track.codec_params.sample_rate.unwrap_or(0);
    let mut ch = track.codec_params.channels.map(|c| c.count()).unwrap_or(0);
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| AudioError::Decoder(e.to_string()))?;

    let mut total_frames: u64 = 0;
    loop {
        match format.next_packet() {
            Ok(packet) => {
                if packet.track_id() != track_id {
                    continue;
                }
                if let Ok(decoded) = decoder.decode(&packet) {
                    if sr == 0 {
                        sr = decoded.spec().rate;
                    }
                    if ch == 0 {
                        ch = decoded.spec().channels.count();
                    }
                    total_frames += decoded.frames() as u64;
                }
            }
            Err(SymphoniaError::IoError(ref e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(e) => return Err(AudioError::Decoder(e.to_string())),
        }
    }
    Ok((sr, ch, total_frames))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_model::SourceId;
    use source_local::LocalSource;
    use stream_cache::{ChunkedStreamCache, DEFAULT_CHUNK_SIZE};
    use tempfile::tempdir;
    use tokio::runtime::Handle;

    fn build_wav_bytes(sample_rate: u32, seconds: f32) -> Vec<u8> {
        let channels: u16 = 2;
        let bits: u16 = 16;
        let frames = (sample_rate as f32 * seconds) as usize;
        let data_size = (frames * channels as usize * 2) as u32;
        let mut out = Vec::with_capacity(44 + data_size as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_size).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_size.to_le_bytes());
        for i in 0..frames {
            let v = (((i as f32 / sample_rate as f32) * 440.0 * std::f32::consts::TAU).sin()
                * 10_000.0) as i16;
            out.extend_from_slice(&v.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    #[tokio::test]
    async fn test_symphonia_decodes_via_chunked_stream_cache() {
        let dir = tempdir().unwrap();
        let wav = build_wav_bytes(48_000, 0.25);
        std::fs::write(dir.path().join("tone.wav"), &wav).unwrap();

        let src = Arc::new(LocalSource::new(SourceId::new(), dir.path()));
        let cache = ChunkedStreamCache::open(
            src,
            "/tone.wav".into(),
            wav.len() as u64,
            dir.path().join("tone.cache"),
            DEFAULT_CHUNK_SIZE,
            2,
        )
        .unwrap();

        let rt = Handle::current();
        let (sr, ch, frames) = tokio::task::spawn_blocking(move || {
            let reader = CachedStreamReader::new(cache, rt);
            decode_stream_summary(reader, Some("wav")).unwrap()
        })
        .await
        .unwrap();

        assert_eq!(sr, 48_000);
        assert_eq!(ch, 2);
        assert_eq!(frames, 12_000);
    }
}
