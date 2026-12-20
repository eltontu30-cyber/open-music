//! Scheme A pure-Rust audio engine.
//!
//! Pipeline:
//! `CachedStreamReader (Read + Seek)` -> `Symphonia` decoder worker thread
//! -> decode-thread DSP (`Tempo WSOLA` -> `ReplayGain` -> `10-Band EQ + Balance + Soft Limiter` -> `Rubato Sinc`)
//! -> lock-free `ringbuf` PCM buffer -> real-time `cpal` output callback.

pub mod dsp;

pub use dsp::{
    builtin_eq_presets, clamp_speed, compute_eq_magnitude_db, compute_linear_gain, soft_limit,
    AudioDspOptions, DspChain, DspConfigSnapshot, EqPreset, EqualizerConfig, ReplayGainConfig,
    ReplayGainMode, SharedDspState, TrackReplayGain, EQ_BAND_COUNT, EQ_FREQUENCIES_HZ, EQ_MAX_DB,
    EQ_MIN_DB, MAX_PLAYBACK_SPEED, MIN_PLAYBACK_SPEED,
};

use core_model::{AudioCommand, PlaybackEvent, PlaybackState, TrackPlaybackMeta};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use parking_lot::Mutex;
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use stream_cache::CachedStreamReader;
use symphonia::core::audio::{SampleBuffer, SignalSpec};
use symphonia::core::codecs::{CodecParameters, Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;
use thiserror::Error;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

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
    /// Set once the decode worker thread exits (EOF or error) so stale Pause/Resume/Seek
    /// commands do not emit bogus state transitions on a dead worker.
    finished: AtomicBool,
    /// Signals the lock-free `cpal` consumer callback to discard pre-seek buffered PCM samples.
    flush_rb: AtomicBool,
    /// Set when the OS audio stream errors (e.g. AirPods route switch or iOS interruption)
    /// so the decode thread seamlessly rebuilds the `cpal` output stream without stopping playback.
    rebuild_output: AtomicBool,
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
            finished: AtomicBool::new(false),
            flush_rb: AtomicBool::new(false),
            rebuild_output: AtomicBool::new(false),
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
    reader_cancel: CancellationToken,
    cache: Arc<stream_cache::ChunkedStreamCache>,
}

/// Thread-safe handle to Open Music's Scheme A audio engine.
pub struct AudioEngine {
    active: Mutex<Option<ActivePlayback>>,
    volume: AtomicU32,
    dsp: Arc<SharedDspState>,
    events_tx: broadcast::Sender<PlaybackEvent>,
}

impl AudioEngine {
    pub fn new() -> Self {
        let (events_tx, _) = broadcast::channel(128);
        Self {
            active: Mutex::new(None),
            volume: AtomicU32::new(1.0f32.to_bits()),
            dsp: Arc::new(SharedDspState::new()),
            events_tx,
        }
    }

    pub fn set_replay_gain_config(&self, config: ReplayGainConfig) {
        self.dsp.set_replay_gain(config);
    }

    pub fn set_equalizer_config(&self, config: EqualizerConfig) {
        self.dsp.set_equalizer(config);
    }

    pub fn set_playback_speed(&self, speed: f32) {
        self.dsp.set_speed(speed);
    }

    pub fn set_audio_dsp_options(&self, options: AudioDspOptions) {
        self.dsp.set_options(options);
    }

    pub fn get_dsp_config(&self) -> DspConfigSnapshot {
        self.dsp.snapshot()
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
        self.play_stream_from(reader, meta, None)
    }

    /// Start playing a stream, optionally seeking to `start_position_ms` before audio output begins.
    pub fn play_stream_from(
        &self,
        reader: CachedStreamReader,
        meta: TrackPlaybackMeta,
        start_position_ms: Option<u64>,
    ) -> Result<(), AudioError> {
        self.stop_current();

        let initial_vol = f32::from_bits(self.volume.load(Ordering::Relaxed));
        let control = Arc::new(SharedControl::new(initial_vol));
        let reader_cancel = reader.cancel_token();
        let cache = reader.cache().clone();
        let ctrl_worker = control.clone();
        let dsp_worker = self.dsp.clone();
        let events_tx = self.events_tx.clone();

        let _ = events_tx.send(PlaybackEvent::TrackChanged(Some(meta.clone())));
        let _ = events_tx.send(PlaybackEvent::StateChanged(PlaybackState::Buffering));

        thread::Builder::new()
            .name("open-music-decode".into())
            .spawn(move || {
                let res = run_playback_loop(
                    reader,
                    meta,
                    start_position_ms,
                    ctrl_worker.clone(),
                    dsp_worker,
                    events_tx.clone(),
                );
                ctrl_worker.finished.store(true, Ordering::SeqCst);
                if let Err(err) = res {
                    if !ctrl_worker.stop_flag.load(Ordering::SeqCst) {
                        tracing::error!("playback error: {err}");
                        let _ = events_tx.send(PlaybackEvent::Error(err.to_string()));
                        let _ = events_tx.send(PlaybackEvent::StateChanged(PlaybackState::Error));
                    }
                }
            })
            .map_err(|e| AudioError::Output(e.to_string()))?;

        *self.active.lock() = Some(ActivePlayback {
            control,
            reader_cancel,
            cache,
        });
        Ok(())
    }

    pub fn send_command(&self, cmd: AudioCommand) {
        match cmd {
            AudioCommand::Pause => {
                if let Some(ref active) = *self.active.lock() {
                    if !active.control.finished.load(Ordering::SeqCst)
                        && !active.control.stop_flag.load(Ordering::SeqCst)
                    {
                        active.control.paused.store(true, Ordering::SeqCst);
                        let _ = self
                            .events_tx
                            .send(PlaybackEvent::StateChanged(PlaybackState::Paused));
                    }
                }
            }
            AudioCommand::Resume => {
                if let Some(ref active) = *self.active.lock() {
                    if !active.control.finished.load(Ordering::SeqCst)
                        && !active.control.stop_flag.load(Ordering::SeqCst)
                    {
                        active.control.paused.store(false, Ordering::SeqCst);
                        let _ = self
                            .events_tx
                            .send(PlaybackEvent::StateChanged(PlaybackState::Playing));
                    }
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
                    if !active.control.finished.load(Ordering::SeqCst)
                        && !active.control.stop_flag.load(Ordering::SeqCst)
                    {
                        active.control.pending_seek_ms.store(ms, Ordering::SeqCst);
                    }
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
        if let Some(active) = prev {
            active.control.stop_flag.store(true, Ordering::SeqCst);
            active.reader_cancel.cancel();
            active.cache.cancel_prefetch();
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

/// Select the first decodable audio track in a container (skipping video tracks and
/// unsupported audio codecs such as AC-3/Opus in multi-track MP4/MOV files).
fn select_audio_track_and_decoder(
    format: &dyn FormatReader,
) -> Result<(u32, CodecParameters, Box<dyn Decoder>), AudioError> {
    let codecs = symphonia::default::get_codecs();
    let tracks = format.tracks();
    let mut last_decoder_err: Option<String> = None;

    for pass in 0..2 {
        for track in tracks {
            if track.codec_params.codec == CODEC_TYPE_NULL {
                continue;
            }
            let looks_like_audio =
                track.codec_params.sample_rate.is_some() || track.codec_params.channels.is_some();
            if (pass == 0 && !looks_like_audio) || (pass == 1 && looks_like_audio) {
                continue;
            }
            match codecs.make(&track.codec_params, &DecoderOptions::default()) {
                Ok(decoder) => return Ok((track.id, track.codec_params.clone(), decoder)),
                Err(e) => last_decoder_err = Some(e.to_string()),
            }
        }
    }

    match last_decoder_err {
        Some(err) => Err(AudioError::Decoder(err)),
        None => Err(AudioError::NoAudioTrack),
    }
}

fn calc_duration_ms(
    codec_params: &CodecParameters,
    src_sample_rate: u32,
    fallback: Option<u64>,
) -> Option<u64> {
    codec_params
        .n_frames
        .and_then(|frames| {
            if let Some(tb) = codec_params.time_base {
                let t = tb.calc_time(frames);
                let ms = t.seconds * 1000 + (t.frac * 1000.0) as u64;
                if ms > 0 {
                    return Some(ms);
                }
            }
            let ms = (frames * 1000) / (src_sample_rate.max(1) as u64);
            if ms > 0 {
                Some(ms)
            } else {
                None
            }
        })
        .or(fallback)
}

fn build_typed_output_stream<T>(
    device: &cpal::Device,
    stream_cfg: &cpal::StreamConfig,
    mut cons: HeapCons<f32>,
    control: &Arc<SharedControl>,
) -> Result<cpal::Stream, AudioError>
where
    T: Sample + SizedSample + FromSample<f32>,
{
    let cb_control = control.clone();
    let err_control = control.clone();
    device
        .build_output_stream(
            stream_cfg,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                if cb_control.flush_rb.swap(false, Ordering::Acquire) {
                    cons.clear();
                }
                if cb_control.paused.load(Ordering::Relaxed)
                    || cb_control.stop_flag.load(Ordering::Relaxed)
                {
                    data.fill(T::EQUILIBRIUM);
                    return;
                }
                let vol = cb_control.volume();
                // Unity-gain fast path (1.0 on mobile so hardware/AirPods volume is sole attenuator)
                if (vol - 1.0).abs() < 1e-6 {
                    for sample in data.iter_mut() {
                        let s = cons.try_pop().unwrap_or(0.0).clamp(-1.0, 1.0);
                        *sample = T::from_sample(s);
                    }
                } else {
                    for sample in data.iter_mut() {
                        let s = (cons.try_pop().unwrap_or(0.0) * vol).clamp(-1.0, 1.0);
                        *sample = T::from_sample(s);
                    }
                }
            },
            move |err| {
                tracing::warn!("cpal output stream error (scheduling rebuild): {err}");
                err_control.rebuild_output.store(true, Ordering::SeqCst);
            },
            None,
        )
        .map_err(|e| AudioError::Output(e.to_string()))
}

fn open_output_stream_with_format(
    device: &cpal::Device,
    sample_format: SampleFormat,
    stream_cfg: &cpal::StreamConfig,
    control: &Arc<SharedControl>,
) -> Result<(cpal::Stream, u32, usize, HeapProd<f32>), AudioError> {
    let out_sample_rate = stream_cfg.sample_rate.0;
    let out_channels = stream_cfg.channels as usize;

    // Lock-free PCM ring buffer (~400ms of audio at output sample rate)
    let rb_capacity = ((out_sample_rate as usize) * out_channels * 2) / 5;
    let rb = HeapRb::<f32>::new(rb_capacity.max(8192));
    let (prod, cons) = rb.split();
    control.flush_rb.store(false, Ordering::Release);

    let stream = match sample_format {
        SampleFormat::F32 => build_typed_output_stream::<f32>(device, stream_cfg, cons, control)?,
        SampleFormat::I16 => build_typed_output_stream::<i16>(device, stream_cfg, cons, control)?,
        SampleFormat::U16 => build_typed_output_stream::<u16>(device, stream_cfg, cons, control)?,
        SampleFormat::I32 => build_typed_output_stream::<i32>(device, stream_cfg, cons, control)?,
        SampleFormat::U32 => build_typed_output_stream::<u32>(device, stream_cfg, cons, control)?,
        SampleFormat::I8 => build_typed_output_stream::<i8>(device, stream_cfg, cons, control)?,
        SampleFormat::U8 => build_typed_output_stream::<u8>(device, stream_cfg, cons, control)?,
        SampleFormat::F64 => build_typed_output_stream::<f64>(device, stream_cfg, cons, control)?,
        _ => build_typed_output_stream::<f32>(device, stream_cfg, cons, control)?,
    };

    Ok((stream, out_sample_rate, out_channels, prod))
}

/// Open the OS default `cpal` output stream and lock-free PCM ring buffer.
/// Prefers `preferred_sample_rate` when supported by the output device (e.g. desktop / USB DAC).
fn open_output_stream(
    control: &Arc<SharedControl>,
    preferred_sample_rate: Option<u32>,
) -> Result<(cpal::Stream, u32, usize, HeapProd<f32>), AudioError> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or(AudioError::NoOutputDevice)?;
    let default_cfg = device
        .default_output_config()
        .map_err(|e| AudioError::Output(e.to_string()))?;

    let sample_format = default_cfg.sample_format();
    let default_stream_cfg: cpal::StreamConfig = default_cfg.into();

    if let Some(target_sr) = preferred_sample_rate {
        if target_sr > 0 && target_sr != default_stream_cfg.sample_rate.0 {
            let target_rate = cpal::SampleRate(target_sr);
            let supports_native = device
                .supported_output_configs()
                .ok()
                .map(|mut ranges| {
                    ranges.any(|r| {
                        r.channels() == default_stream_cfg.channels
                            && r.sample_format() == sample_format
                            && r.min_sample_rate() <= target_rate
                            && r.max_sample_rate() >= target_rate
                    })
                })
                .unwrap_or(false);
            if supports_native {
                let mut native_cfg = default_stream_cfg.clone();
                native_cfg.sample_rate = target_rate;
                if let Ok(opened) =
                    open_output_stream_with_format(&device, sample_format, &native_cfg, control)
                {
                    return Ok(opened);
                }
            }
        }
    }

    open_output_stream_with_format(&device, sample_format, &default_stream_cfg, control)
}

fn default_output_format() -> Option<(u32, usize)> {
    let host = cpal::default_host();
    let device = host.default_output_device()?;
    let cfg = device.default_output_config().ok()?;
    Some((cfg.sample_rate().0, cfg.channels() as usize))
}

/// Probe and decode an audio stream via Symphonia, processing through the decode-thread
/// DSP chain before streaming PCM to the OS audio device via `cpal`.
fn run_playback_loop(
    reader: CachedStreamReader,
    meta: TrackPlaybackMeta,
    start_position_ms: Option<u64>,
    control: Arc<SharedControl>,
    dsp: Arc<SharedDspState>,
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
    let (track_id, codec_params, mut decoder) = select_audio_track_and_decoder(format.as_ref())?;
    let src_sample_rate = codec_params.sample_rate.unwrap_or(44_100);
    let src_channels = codec_params.channels.map(|c| c.count()).unwrap_or(2);
    let time_base = codec_params.time_base;
    let duration_ms = calc_duration_ms(&codec_params, src_sample_rate, meta.duration_ms);

    let track_rg = TrackReplayGain {
        track_gain_db: meta.rg_track_gain_db,
        track_peak: meta.rg_track_peak,
        album_gain_db: meta.rg_album_gain_db,
        album_peak: meta.rg_album_peak,
    };
    let dsp_ver = dsp.version();
    let dsp_snap = dsp.snapshot();
    let mut dsp_chain = DspChain::new(track_rg, &dsp_snap, dsp_ver);

    let mut last_event_ms: u64 = u64::MAX;
    let mut decoded_frames_acc: u64 = 0;

    if let Some(initial_ms) = start_position_ms.filter(|&ms| ms > 0) {
        let secs = initial_ms / 1000;
        let frac = (initial_ms % 1000) as f64 / 1000.0;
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
                .unwrap_or(initial_ms);
            decoded_frames_acc = (pos_ms.saturating_mul(src_sample_rate.max(1) as u64)) / 1000;
            last_event_ms = pos_ms;
            let _ = events_tx.send(PlaybackEvent::PositionUpdated {
                position_ms: pos_ms,
                duration_ms,
                buffered_bytes: cache_ref.cached_bytes(),
                total_bytes: Some(total_bytes),
            });
        }
    }

    if control.stop_flag.load(Ordering::SeqCst) {
        return Ok(());
    }

    let (mut stream, mut out_sample_rate, mut out_channels, mut prod) =
        open_output_stream(&control, Some(src_sample_rate))?;

    if control.stop_flag.load(Ordering::SeqCst) {
        drop(stream);
        return Ok(());
    }

    stream
        .play()
        .map_err(|e| AudioError::Output(e.to_string()))?;
    if !control.stop_flag.load(Ordering::SeqCst) {
        let _ = events_tx.send(PlaybackEvent::StateChanged(PlaybackState::Playing));
    }

    let mut sample_buf: Option<(SignalSpec, SampleBuffer<f32>)> = None;
    let mut stream_paused = false;

    while !control.stop_flag.load(Ordering::Relaxed) {
        // Rebuild output stream cleanly if route changed / CoreAudio interrupted
        if control.rebuild_output.swap(false, Ordering::SeqCst) {
            drop(stream);
            match open_output_stream(&control, Some(src_sample_rate)) {
                Ok((new_stream, new_rate, new_ch, new_prod)) => {
                    stream = new_stream;
                    out_sample_rate = new_rate;
                    out_channels = new_ch;
                    prod = new_prod;
                    if control.paused.load(Ordering::Relaxed) {
                        stream_paused = true;
                    } else if let Err(e) = stream.play() {
                        return Err(AudioError::Output(e.to_string()));
                    } else {
                        stream_paused = false;
                    }
                }
                Err(e) => return Err(e),
            }
        }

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
                dsp_chain.reset();
                control.flush_rb.store(true, Ordering::Release);
                let pos_ms = time_base
                    .map(|tb| {
                        let t = tb.calc_time(seeked.actual_ts);
                        t.seconds * 1000 + (t.frac * 1000.0) as u64
                    })
                    .unwrap_or(seek_target);
                decoded_frames_acc = (pos_ms.saturating_mul(src_sample_rate.max(1) as u64)) / 1000;
                last_event_ms = pos_ms;
                let _ = events_tx.send(PlaybackEvent::PositionUpdated {
                    position_ms: pos_ms,
                    duration_ms,
                    buffered_bytes: cache_ref.cached_bytes(),
                    total_bytes: Some(total_bytes),
                });
            }
        }

        if control.paused.load(Ordering::Relaxed) {
            if !stream_paused {
                let _ = stream.pause();
                stream_paused = true;
            }
            thread::sleep(Duration::from_millis(20));
            continue;
        } else if stream_paused {
            // Check whether hardware sample rate/channels changed while paused (e.g. speaker <-> AirPods)
            let format_changed = default_output_format()
                .map(|(sr, ch)| sr != out_sample_rate || ch != out_channels)
                .unwrap_or(false);
            if format_changed || stream.play().is_err() {
                control.rebuild_output.store(true, Ordering::SeqCst);
                continue;
            }
            stream_paused = false;
        }

        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(ref e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                let tail = dsp_chain.flush(out_channels, out_sample_rate);
                let mut offset = 0;
                while offset < tail.len() && !control.stop_flag.load(Ordering::Relaxed) {
                    let pushed = prod.push_slice(&tail[offset..]);
                    offset += pushed;
                    if offset < tail.len() {
                        thread::sleep(Duration::from_millis(5));
                    }
                }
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
                dsp_chain.reset();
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

        // Emit throttled position updates (~250ms), falling back to decoded frame count if time_base is absent
        let actual_rate_for_pos = if decoded.spec().rate > 0 {
            decoded.spec().rate
        } else {
            src_sample_rate
        };
        let pos_ms = if let Some(tb) = time_base {
            let t = tb.calc_time(packet.ts());
            t.seconds * 1000 + (t.frac * 1000.0) as u64
        } else {
            (decoded_frames_acc * 1000) / (actual_rate_for_pos.max(1) as u64)
        };
        decoded_frames_acc = decoded_frames_acc.saturating_add(decoded.frames() as u64);
        if last_event_ms == u64::MAX || pos_ms.abs_diff(last_event_ms) >= 250 {
            last_event_ms = pos_ms;
            let _ = events_tx.send(PlaybackEvent::PositionUpdated {
                position_ms: pos_ms,
                duration_ms,
                buffered_bytes: cache_ref.cached_bytes(),
                total_bytes: Some(total_bytes),
            });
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
        let needed_samples = decoded.capacity() * actual_channels.max(1);
        let needs_rebuild = match &sample_buf {
            None => true,
            Some((prev_spec, buf)) => *prev_spec != spec || buf.capacity() < needed_samples,
        };
        if needs_rebuild {
            sample_buf = Some((
                spec,
                SampleBuffer::<f32>::new(decoded.capacity() as u64, spec),
            ));
        }
        let (_, buf) = sample_buf.as_mut().unwrap();
        buf.copy_interleaved_ref(decoded);
        let samples = buf.samples();

        // Decode-thread DSP chain: Tempo (WSOLA) -> ReplayGain -> EQ + Balance + Soft Limiter -> Rubato Sinc
        let adapted = dsp_chain.process(
            samples,
            actual_channels,
            actual_sample_rate,
            out_channels,
            out_sample_rate,
            &dsp,
        );

        let mut offset = 0;
        while offset < adapted.len() && !control.stop_flag.load(Ordering::Relaxed) {
            if control.rebuild_output.load(Ordering::Relaxed)
                || control.pending_seek_ms.load(Ordering::Relaxed) != u64::MAX
            {
                break;
            }
            if control.paused.load(Ordering::Relaxed) {
                if !stream_paused {
                    let _ = stream.pause();
                    stream_paused = true;
                }
                thread::sleep(Duration::from_millis(20));
                continue;
            } else if stream_paused {
                let format_changed = default_output_format()
                    .map(|(sr, ch)| sr != out_sample_rate || ch != out_channels)
                    .unwrap_or(false);
                if format_changed || stream.play().is_err() {
                    control.rebuild_output.store(true, Ordering::SeqCst);
                    break;
                }
                stream_paused = false;
            }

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

/// Linear resampling baseline retained strictly for test comparison against `dsp::AudioResampler` (rubato Sinc).
#[cfg(test)]
fn linear_resample_baseline(
    input: &[f32],
    in_ch: usize,
    in_rate: u32,
    out_ch: usize,
    out_rate: u32,
) -> Vec<f32> {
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
    let (track_id, codec_params, mut decoder) = select_audio_track_and_decoder(format.as_ref())?;
    let mut sr = codec_params.sample_rate.unwrap_or(0);
    let mut ch = codec_params.channels.map(|c| c.count()).unwrap_or(0);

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

    fn mp4_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
        out.extend_from_slice(fourcc);
        out.extend_from_slice(payload);
        out
    }

    fn mp4_full_box(fourcc: &[u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
        let mut body = Vec::with_capacity(4 + payload.len());
        body.push(version);
        body.extend_from_slice(&flags.to_be_bytes()[1..4]);
        body.extend_from_slice(payload);
        mp4_box(fourcc, &body)
    }

    /// Build a spec-compliant multi-track ISO-BMFF `.mp4` containing:
    /// - Track 1: H.264 video track (`vide` / `avc1`) placed FIRST
    /// - Track 2: AAC-LC 44.1 kHz stereo audio track (`soun` / `mp4a`) with `audio_frames` decodable silent frames
    ///
    /// Placed in non-faststart layout (`ftyp` + `mdat` + `moov`) when `moov_at_end` is true.
    fn build_multitrack_aac_mp4(audio_frames: u32, moov_at_end: bool) -> Vec<u8> {
        // 7-byte valid AAC-LC 44.1 kHz stereo silent raw_data_block (1024 PCM samples/frame)
        const AAC_SILENT_FRAME: [u8; 7] = [0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0E];
        let video_sample = [0x00u8, 0x00, 0x00, 0x02, 0x09, 0x10];

        let mut ftyp_payload = Vec::new();
        ftyp_payload.extend_from_slice(b"isom");
        ftyp_payload.extend_from_slice(&0x0000_0200u32.to_be_bytes());
        ftyp_payload.extend_from_slice(b"isomiso2mp41");
        let ftyp = mp4_box(b"ftyp", &ftyp_payload);

        let mut mdat_payload = Vec::new();
        mdat_payload.extend_from_slice(&video_sample);
        let audio_rel_offset = mdat_payload.len() as u32;
        for _ in 0..audio_frames {
            mdat_payload.extend_from_slice(&AAC_SILENT_FRAME);
        }
        let mdat = mp4_box(b"mdat", &mdat_payload);

        let build_moov = |mdat_data_start: u32| -> Vec<u8> {
            let sample_rate: u32 = 44_100;
            let total_audio_samples = audio_frames * 1024;
            let duration_ms = (total_audio_samples * 1000) / sample_rate;

            // mvhd
            let mut mvhd_p = Vec::new();
            mvhd_p.extend_from_slice(&0u32.to_be_bytes()); // creation
            mvhd_p.extend_from_slice(&0u32.to_be_bytes()); // mod
            mvhd_p.extend_from_slice(&1000u32.to_be_bytes()); // timescale
            mvhd_p.extend_from_slice(&duration_ms.to_be_bytes()); // duration
            mvhd_p.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate
            mvhd_p.extend_from_slice(&0x0100u16.to_be_bytes()); // volume
            mvhd_p.extend_from_slice(&[0u8; 10]); // reserved
            for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
                mvhd_p.extend_from_slice(&v.to_be_bytes());
            }
            mvhd_p.extend_from_slice(&[0u8; 24]); // pre_defined
            mvhd_p.extend_from_slice(&3u32.to_be_bytes()); // next_track_id
            let mvhd = mp4_full_box(b"mvhd", 0, 0, &mvhd_p);

            // Helper for dinf
            let url_box = mp4_full_box(b"url ", 0, 1, &[]);
            let mut dref_p = Vec::new();
            dref_p.extend_from_slice(&1u32.to_be_bytes());
            dref_p.extend_from_slice(&url_box);
            let dinf = mp4_box(b"dinf", &mp4_full_box(b"dref", 0, 0, &dref_p));

            // Track 1: Video (vide / avc1)
            let mut v_tkhd_p = Vec::new();
            v_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
            v_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
            v_tkhd_p.extend_from_slice(&1u32.to_be_bytes()); // track_id = 1
            v_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
            v_tkhd_p.extend_from_slice(&duration_ms.to_be_bytes());
            v_tkhd_p.extend_from_slice(&[0u8; 8]);
            v_tkhd_p.extend_from_slice(&0u16.to_be_bytes()); // layer
            v_tkhd_p.extend_from_slice(&0u16.to_be_bytes()); // alt_group
            v_tkhd_p.extend_from_slice(&0u16.to_be_bytes()); // volume (0 for video)
            v_tkhd_p.extend_from_slice(&0u16.to_be_bytes());
            for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
                v_tkhd_p.extend_from_slice(&v.to_be_bytes());
            }
            v_tkhd_p.extend_from_slice(&(1280u32 << 16).to_be_bytes());
            v_tkhd_p.extend_from_slice(&(720u32 << 16).to_be_bytes());
            let v_tkhd = mp4_full_box(b"tkhd", 0, 3, &v_tkhd_p);

            let mut v_mdhd_p = Vec::new();
            v_mdhd_p.extend_from_slice(&0u32.to_be_bytes());
            v_mdhd_p.extend_from_slice(&0u32.to_be_bytes());
            v_mdhd_p.extend_from_slice(&30u32.to_be_bytes());
            v_mdhd_p.extend_from_slice(&30u32.to_be_bytes());
            v_mdhd_p.extend_from_slice(&0x55C4u16.to_be_bytes());
            v_mdhd_p.extend_from_slice(&0u16.to_be_bytes());
            let v_mdhd = mp4_full_box(b"mdhd", 0, 0, &v_mdhd_p);

            let mut v_hdlr_p = Vec::new();
            v_hdlr_p.extend_from_slice(&0u32.to_be_bytes());
            v_hdlr_p.extend_from_slice(b"vide");
            v_hdlr_p.extend_from_slice(&[0u8; 12]);
            v_hdlr_p.extend_from_slice(b"VideoHandler\0");
            let v_hdlr = mp4_full_box(b"hdlr", 0, 0, &v_hdlr_p);

            let vmhd = mp4_full_box(b"vmhd", 0, 1, &[0u8; 8]);

            let mut avc1_p = Vec::new();
            avc1_p.extend_from_slice(&[0u8; 6]);
            avc1_p.extend_from_slice(&1u16.to_be_bytes());
            avc1_p.extend_from_slice(&[0u8; 16]);
            avc1_p.extend_from_slice(&1280u16.to_be_bytes());
            avc1_p.extend_from_slice(&720u16.to_be_bytes());
            avc1_p.extend_from_slice(&0x0048_0000u32.to_be_bytes());
            avc1_p.extend_from_slice(&0x0048_0000u32.to_be_bytes());
            avc1_p.extend_from_slice(&0u32.to_be_bytes());
            avc1_p.extend_from_slice(&1u16.to_be_bytes());
            avc1_p.extend_from_slice(&[0u8; 32]);
            avc1_p.extend_from_slice(&0x0018u16.to_be_bytes());
            avc1_p.extend_from_slice(&0xFFFFu16.to_be_bytes());
            let avc1 = mp4_box(b"avc1", &avc1_p);

            let mut v_stsd_p = Vec::new();
            v_stsd_p.extend_from_slice(&1u32.to_be_bytes());
            v_stsd_p.extend_from_slice(&avc1);
            let v_stsd = mp4_full_box(b"stsd", 0, 0, &v_stsd_p);
            let v_stts = mp4_full_box(
                b"stts",
                0,
                0,
                &[1u32.to_be_bytes(), 1u32.to_be_bytes(), 30u32.to_be_bytes()].concat(),
            );
            let v_stsc = mp4_full_box(
                b"stsc",
                0,
                0,
                &[
                    1u32.to_be_bytes(),
                    1u32.to_be_bytes(),
                    1u32.to_be_bytes(),
                    1u32.to_be_bytes(),
                ]
                .concat(),
            );
            let v_stsz = mp4_full_box(
                b"stsz",
                0,
                0,
                &[
                    (video_sample.len() as u32).to_be_bytes(),
                    1u32.to_be_bytes(),
                ]
                .concat(),
            );
            let v_stco = mp4_full_box(
                b"stco",
                0,
                0,
                &[1u32.to_be_bytes(), mdat_data_start.to_be_bytes()].concat(),
            );
            let v_stbl = mp4_box(b"stbl", &[v_stsd, v_stts, v_stsc, v_stsz, v_stco].concat());
            let v_minf = mp4_box(b"minf", &[vmhd, dinf.clone(), v_stbl].concat());
            let v_mdia = mp4_box(b"mdia", &[v_mdhd, v_hdlr, v_minf].concat());
            let v_trak = mp4_box(b"trak", &[v_tkhd, v_mdia].concat());

            // Track 2: Audio (soun / mp4a AAC-LC 44.1 kHz stereo)
            let mut a_tkhd_p = Vec::new();
            a_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
            a_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
            a_tkhd_p.extend_from_slice(&2u32.to_be_bytes()); // track_id = 2
            a_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
            a_tkhd_p.extend_from_slice(&duration_ms.to_be_bytes());
            a_tkhd_p.extend_from_slice(&[0u8; 8]);
            a_tkhd_p.extend_from_slice(&0u16.to_be_bytes());
            a_tkhd_p.extend_from_slice(&0u16.to_be_bytes());
            a_tkhd_p.extend_from_slice(&0x0100u16.to_be_bytes()); // volume = 1.0
            a_tkhd_p.extend_from_slice(&0u16.to_be_bytes());
            for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
                a_tkhd_p.extend_from_slice(&v.to_be_bytes());
            }
            a_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
            a_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
            let a_tkhd = mp4_full_box(b"tkhd", 0, 3, &a_tkhd_p);

            let mut a_mdhd_p = Vec::new();
            a_mdhd_p.extend_from_slice(&0u32.to_be_bytes());
            a_mdhd_p.extend_from_slice(&0u32.to_be_bytes());
            a_mdhd_p.extend_from_slice(&sample_rate.to_be_bytes());
            a_mdhd_p.extend_from_slice(&total_audio_samples.to_be_bytes());
            a_mdhd_p.extend_from_slice(&0x55C4u16.to_be_bytes());
            a_mdhd_p.extend_from_slice(&0u16.to_be_bytes());
            let a_mdhd = mp4_full_box(b"mdhd", 0, 0, &a_mdhd_p);

            let mut a_hdlr_p = Vec::new();
            a_hdlr_p.extend_from_slice(&0u32.to_be_bytes());
            a_hdlr_p.extend_from_slice(b"soun");
            a_hdlr_p.extend_from_slice(&[0u8; 12]);
            a_hdlr_p.extend_from_slice(b"SoundHandler\0");
            let a_hdlr = mp4_full_box(b"hdlr", 0, 0, &a_hdlr_p);

            let smhd = mp4_full_box(b"smhd", 0, 0, &[0u8; 4]);

            // esds box with AAC-LC 44.1 kHz stereo AudioSpecificConfig (0x12, 0x10)
            let esds_payload: [u8; 27] = [
                0x03, 0x19, 0x00, 0x02, 0x00, // ES_Descriptor (len 25, id=2)
                0x04, 0x11, 0x40, 0x15, 0x00, 0x00, 0x00, // DecoderConfig (AAC)
                0x00, 0x01, 0xF4, 0x00, // maxBitrate = 128000
                0x00, 0x01, 0xF4, 0x00, // avgBitrate = 128000
                0x05, 0x02, 0x12, 0x10, // DecoderSpecificInfo: AAC-LC 44.1kHz stereo
                0x06, 0x01, 0x02, // SLConfigDescriptor
            ];
            let esds = mp4_full_box(b"esds", 0, 0, &esds_payload);

            let mut mp4a_p = Vec::new();
            mp4a_p.extend_from_slice(&[0u8; 6]);
            mp4a_p.extend_from_slice(&1u16.to_be_bytes()); // data_ref_index
            mp4a_p.extend_from_slice(&[0u8; 8]);
            mp4a_p.extend_from_slice(&2u16.to_be_bytes()); // channels = 2
            mp4a_p.extend_from_slice(&16u16.to_be_bytes()); // sample_size = 16
            mp4a_p.extend_from_slice(&0u16.to_be_bytes());
            mp4a_p.extend_from_slice(&0u16.to_be_bytes());
            mp4a_p.extend_from_slice(&(sample_rate << 16).to_be_bytes());
            mp4a_p.extend_from_slice(&esds);
            let mp4a = mp4_box(b"mp4a", &mp4a_p);

            let mut a_stsd_p = Vec::new();
            a_stsd_p.extend_from_slice(&1u32.to_be_bytes());
            a_stsd_p.extend_from_slice(&mp4a);
            let a_stsd = mp4_full_box(b"stsd", 0, 0, &a_stsd_p);
            let a_stts = mp4_full_box(
                b"stts",
                0,
                0,
                &[
                    1u32.to_be_bytes(),
                    audio_frames.to_be_bytes(),
                    1024u32.to_be_bytes(),
                ]
                .concat(),
            );
            let a_stsc = mp4_full_box(
                b"stsc",
                0,
                0,
                &[
                    1u32.to_be_bytes(),
                    1u32.to_be_bytes(),
                    audio_frames.to_be_bytes(),
                    1u32.to_be_bytes(),
                ]
                .concat(),
            );
            let a_stsz = mp4_full_box(
                b"stsz",
                0,
                0,
                &[
                    (AAC_SILENT_FRAME.len() as u32).to_be_bytes(),
                    audio_frames.to_be_bytes(),
                ]
                .concat(),
            );
            let audio_abs_offset = mdat_data_start + audio_rel_offset;
            let a_stco = mp4_full_box(
                b"stco",
                0,
                0,
                &[1u32.to_be_bytes(), audio_abs_offset.to_be_bytes()].concat(),
            );
            let a_stbl = mp4_box(b"stbl", &[a_stsd, a_stts, a_stsc, a_stsz, a_stco].concat());
            let a_minf = mp4_box(b"minf", &[smhd, dinf, a_stbl].concat());
            let a_mdia = mp4_box(b"mdia", &[a_mdhd, a_hdlr, a_minf].concat());
            let a_trak = mp4_box(b"trak", &[a_tkhd, a_mdia].concat());

            mp4_box(b"moov", &[mvhd, v_trak, a_trak].concat())
        };

        if moov_at_end {
            let mdat_data_start = (ftyp.len() + 8) as u32;
            let moov = build_moov(mdat_data_start);
            [ftyp, mdat, moov].concat()
        } else {
            let dummy_moov = build_moov(0);
            let mdat_data_start = (ftyp.len() + dummy_moov.len() + 8) as u32;
            let moov = build_moov(mdat_data_start);
            [ftyp, moov, mdat].concat()
        }
    }

    #[tokio::test]
    async fn test_symphonia_decodes_audio_from_multitrack_mp4_video() {
        let dir = tempdir().unwrap();
        // Test non-faststart MP4 (moov at EOF) with video track first + AAC audio track second
        let mp4 = build_multitrack_aac_mp4(4, true);
        std::fs::write(dir.path().join("concert.mp4"), &mp4).unwrap();

        let src = Arc::new(LocalSource::new(SourceId::new(), dir.path()));
        let cache = ChunkedStreamCache::open(
            src,
            "/concert.mp4".into(),
            mp4.len() as u64,
            dir.path().join("concert.cache"),
            DEFAULT_CHUNK_SIZE,
            2,
        )
        .unwrap();

        let rt = Handle::current();
        let (sr, ch, frames) = tokio::task::spawn_blocking(move || {
            let reader = CachedStreamReader::new(cache, rt);
            decode_stream_summary(reader, Some("mp4")).unwrap()
        })
        .await
        .unwrap();

        assert_eq!(sr, 44_100);
        assert_eq!(ch, 2);
        assert_eq!(frames, 4 * 1024);
    }

    // ========================================================================
    // Phase 3A DSP Unit Tests
    // ========================================================================

    fn rms_channel(
        interleaved: &[f32],
        channels: usize,
        target_ch: usize,
        skip_frames: usize,
    ) -> f32 {
        let frames = interleaved.len() / channels;
        let start = skip_frames.min(frames);
        let count = frames.saturating_sub(start);
        if count == 0 {
            return 0.0;
        }
        let sum_sq: f64 = (start..frames)
            .map(|f| {
                let s = interleaved[f * channels + target_ch] as f64;
                s * s
            })
            .sum();
        (sum_sq / count as f64).sqrt() as f32
    }

    fn goertzel_mag(mono: &[f32], sample_rate: f32, target_hz: f32) -> f32 {
        let n = mono.len();
        if n == 0 {
            return 0.0;
        }
        let k = (target_hz * n as f32 / sample_rate).round();
        let omega = std::f32::consts::TAU * k / n as f32;
        let coeff = 2.0 * omega.cos();
        let mut s_prev = 0.0f64;
        let mut s_prev2 = 0.0f64;
        let coeff_d = coeff as f64;
        for &x in mono {
            let s = x as f64 + coeff_d * s_prev - s_prev2;
            s_prev2 = s_prev;
            s_prev = s;
        }
        let power = (s_prev2 * s_prev2 + s_prev * s_prev - coeff_d * s_prev * s_prev2).max(0.0);
        (power.sqrt() / (n as f64)) as f32
    }

    #[test]
    fn test_replay_gain_modes_fallback_and_anti_clipping() {
        let track_with_tags = TrackReplayGain {
            track_gain_db: Some(-6.0),
            track_peak: Some(0.8),
            album_gain_db: Some(-3.0),
            album_peak: Some(0.9),
        };

        assert!(
            (compute_linear_gain(&ReplayGainConfig::default(), &track_with_tags) - 1.0).abs()
                < 1e-6
        );

        let track_cfg = ReplayGainConfig {
            mode: ReplayGainMode::Track,
            preamp_db: 0.0,
            fallback_preamp_db: -4.0,
            prevent_clipping: true,
        };
        let g_track = compute_linear_gain(&track_cfg, &track_with_tags);
        assert!((g_track - 10.0_f32.powf(-6.0 / 20.0)).abs() < 1e-4);

        let album_cfg = ReplayGainConfig {
            mode: ReplayGainMode::Album,
            ..track_cfg.clone()
        };
        let g_album = compute_linear_gain(&album_cfg, &track_with_tags);
        assert!((g_album - 10.0_f32.powf(-3.0 / 20.0)).abs() < 1e-4);

        let untagged = TrackReplayGain::default();
        let g_fallback = compute_linear_gain(&track_cfg, &untagged);
        assert!((g_fallback - 10.0_f32.powf(-4.0 / 20.0)).abs() < 1e-4);

        let hot_track = TrackReplayGain {
            track_gain_db: Some(10.0),
            track_peak: Some(0.9),
            album_gain_db: None,
            album_peak: None,
        };
        let g_capped = compute_linear_gain(&track_cfg, &hot_track);
        assert!(g_capped <= 1.0 / 0.9 + 1e-6, "got {g_capped}");
        assert!((g_capped - 1.0 / 0.9).abs() < 1e-4);

        let noclip_cfg = ReplayGainConfig {
            prevent_clipping: false,
            ..track_cfg
        };
        assert!(compute_linear_gain(&noclip_cfg, &hot_track) > 3.0);
    }

    #[test]
    fn test_eq_frequency_response_and_nyquist_guard() {
        let sr = 48_000u32;
        let frames = 16_384usize;
        let sine_1k: Vec<f32> = (0..frames)
            .flat_map(|i| {
                let s = ((i as f32 / sr as f32) * 1000.0 * std::f32::consts::TAU).sin() * 0.25;
                [s, s]
            })
            .collect();
        let input_rms = rms_channel(&sine_1k, 2, 0, 2048);

        let mut boost_cfg = EqualizerConfig {
            enabled: true,
            ..Default::default()
        };
        boost_cfg.bands_db[5] = 6.0;
        let mut eq = dsp::EqualizerProcessor::new();
        eq.apply_config_immediate(&boost_cfg, sr, 2);
        let mut buf = sine_1k.clone();
        eq.process_in_place(&mut buf, sr, 2);
        let boost_db = 20.0 * (rms_channel(&buf, 2, 0, 2048) / input_rms).log10();
        assert!(
            (boost_db - 6.0).abs() < 0.5,
            "expected +6 dB at 1kHz, got {boost_db:.2} dB"
        );

        boost_cfg.bands_db[5] = -6.0;
        eq.apply_config_immediate(&boost_cfg, sr, 2);
        let mut buf_cut = sine_1k;
        eq.process_in_place(&mut buf_cut, sr, 2);
        let cut_db = 20.0 * (rms_channel(&buf_cut, 2, 0, 2048) / input_rms).log10();
        assert!(
            (cut_db - (-6.0)).abs() < 0.5,
            "expected -6 dB at 1kHz, got {cut_db:.2} dB"
        );

        let mut shelf_cfg = EqualizerConfig {
            enabled: true,
            ..Default::default()
        };
        shelf_cfg.bands_db[0] = 6.0;
        shelf_cfg.bands_db[9] = -6.0;
        assert!(compute_eq_magnitude_db(&shelf_cfg, sr, 20.0) > 4.0);
        assert!(compute_eq_magnitude_db(&shelf_cfg, sr, 18_000.0) < -3.0);

        assert!(compute_eq_magnitude_db(&shelf_cfg, 32_000, 15_000.0).abs() < 0.25);
        assert_eq!(builtin_eq_presets().len(), 7);
    }

    #[test]
    fn test_channel_balance_stereo_and_mono_bypass() {
        let sr = 48_000u32;
        let frames = 2048usize;
        let stereo: Vec<f32> = (0..frames)
            .flat_map(|i| {
                let s = ((i as f32 / sr as f32) * 440.0 * std::f32::consts::TAU).sin() * 0.5;
                [s, s]
            })
            .collect();

        let mut eq = dsp::EqualizerProcessor::new();
        eq.apply_config_immediate(
            &EqualizerConfig {
                enabled: false,
                preamp_db: 0.0,
                bands_db: [0.0; EQ_BAND_COUNT],
                balance: -1.0,
            },
            sr,
            2,
        );
        let mut left_buf = stereo.clone();
        eq.process_in_place(&mut left_buf, sr, 2);
        assert!(rms_channel(&left_buf, 2, 0, 0) > 0.3);
        assert!(rms_channel(&left_buf, 2, 1, 0) < 1e-6);

        eq.apply_config_immediate(
            &EqualizerConfig {
                enabled: false,
                preamp_db: 0.0,
                bands_db: [0.0; EQ_BAND_COUNT],
                balance: 1.0,
            },
            sr,
            2,
        );
        let mut right_buf = stereo;
        eq.process_in_place(&mut right_buf, sr, 2);
        assert!(rms_channel(&right_buf, 2, 0, 0) < 1e-6);
        assert!(rms_channel(&right_buf, 2, 1, 0) > 0.3);

        let mono: Vec<f32> = (0..frames)
            .map(|i| ((i as f32 / sr as f32) * 440.0 * std::f32::consts::TAU).sin() * 0.5)
            .collect();
        let mono_rms_in = rms_channel(&mono, 1, 0, 0);
        eq.apply_config_immediate(
            &EqualizerConfig {
                enabled: false,
                preamp_db: 0.0,
                bands_db: [0.0; EQ_BAND_COUNT],
                balance: -1.0,
            },
            sr,
            1,
        );
        let mut mono_buf = mono;
        eq.process_in_place(&mut mono_buf, sr, 1);
        let mono_rms_out = rms_channel(&mono_buf, 1, 0, 0);
        assert!((mono_rms_out - mono_rms_in).abs() < 1e-5);
    }

    #[test]
    fn test_eq_soft_limiter_never_exceeds_unity_and_hot_updates_are_click_free() {
        let sr = 48_000u32;
        let frames = 8192usize;

        let extreme = EqualizerConfig {
            enabled: true,
            preamp_db: 12.0,
            bands_db: [12.0; EQ_BAND_COUNT],
            balance: 0.0,
        };
        let mut eq = dsp::EqualizerProcessor::new();
        eq.apply_config_immediate(&extreme, sr, 2);
        let mut signal: Vec<f32> = (0..frames)
            .flat_map(|i| {
                let t = i as f32 / sr as f32;
                let s = ((t * 60.0 * std::f32::consts::TAU).sin()
                    + (t * 1000.0 * std::f32::consts::TAU).sin()
                    + (t * 8000.0 * std::f32::consts::TAU).sin())
                    / 2.0;
                [s, -s]
            })
            .collect();
        eq.process_in_place(&mut signal, sr, 2);
        for &s in &signal {
            assert!(s.is_finite(), "non-finite sample after EQ + soft limiter");
            assert!(s.abs() <= 1.0, "clipping detected: |{s}| > 1.0");
        }
        assert!(soft_limit(f32::NAN) == 0.0);
        assert!(soft_limit(100.0) <= 1.0);
        assert!(soft_limit(-100.0) >= -1.0);
        assert!((soft_limit(0.5) - 0.5).abs() < 1e-7);

        let shared = SharedDspState::new();
        let mut chain = DspChain::new(
            TrackReplayGain::default(),
            &shared.snapshot(),
            shared.version(),
        );
        let block = 1024usize;
        let mut prev_l = 0.0f32;
        let mut max_delta = 0.0f32;
        for blk in 0..8usize {
            if blk == 2 {
                shared.set_equalizer(EqualizerConfig {
                    enabled: true,
                    preamp_db: 0.0,
                    bands_db: [6.0, 4.0, 2.0, 0.0, 0.0, 3.0, 4.0, 2.0, 5.0, 6.0],
                    balance: 0.4,
                });
            }
            if blk == 5 {
                shared.set_equalizer(EqualizerConfig {
                    enabled: true,
                    preamp_db: -2.0,
                    bands_db: [-6.0, -3.0, 0.0, 2.0, 4.0, 2.0, 0.0, -2.0, -4.0, -6.0],
                    balance: -0.5,
                });
            }
            let input: Vec<f32> = (0..block)
                .flat_map(|i| {
                    let n = blk * block + i;
                    let s = ((n as f32 / sr as f32) * 440.0 * std::f32::consts::TAU).sin() * 0.4;
                    [s, s]
                })
                .collect();
            let out = chain.process(&input, 2, sr, 2, sr, &shared);
            for (i, frame) in out.as_chunks::<2>().0.iter().enumerate() {
                assert!(frame[0].is_finite() && frame[0].abs() <= 1.0);
                if blk > 0 || i > 0 {
                    let d = (frame[0] - prev_l).abs();
                    if d > max_delta {
                        max_delta = d;
                    }
                }
                prev_l = frame[0];
            }
        }
        assert!(
            max_delta < 0.25,
            "unexpected discontinuity/pop during EQ hot update: max_delta={max_delta}"
        );
    }

    #[test]
    fn test_tempo_1x_bit_exact_bypass_and_pitch_preserving_time_stretch() {
        let sr = 48_000u32;
        let frames = 48_000usize;
        let input: Vec<f32> = (0..frames)
            .flat_map(|i| {
                let s = ((i as f32 / sr as f32) * 440.0 * std::f32::consts::TAU).sin() * 0.5;
                [s, s]
            })
            .collect();

        let shared = SharedDspState::new();
        let mut chain = DspChain::new(
            TrackReplayGain::default(),
            &shared.snapshot(),
            shared.version(),
        );
        let pass = chain.process(&input, 2, sr, 2, sr, &shared);
        assert_eq!(pass.len(), input.len());
        for (a, b) in pass.iter().zip(input.iter()) {
            assert_eq!(a.to_bits(), b.to_bits(), "1.0x bypass modified PCM sample");
        }

        for speed in [1.5f32, 0.5f32] {
            let mut tempo = dsp::TempoProcessor::new(speed);
            let mut out = tempo.process(&input, sr, 2);
            out.extend_from_slice(&tempo.flush(sr, 2));
            let out_frames = out.len() / 2;
            let expected = (frames as f32 / speed) as usize;
            let rel_err = (out_frames as f32 - expected as f32).abs() / expected as f32;
            assert!(
                rel_err < 0.08,
                "speed={speed}: expected ~{expected} frames, got {out_frames} (rel_err={rel_err:.3})"
            );

            let mono: Vec<f32> = out.as_chunks::<2>().0.iter().map(|f| f[0]).collect();
            let mag_440 = goertzel_mag(&mono, sr as f32, 440.0);
            let mag_shifted = goertzel_mag(&mono, sr as f32, 440.0 * speed);
            assert!(
                mag_440 > mag_shifted * 8.0,
                "speed={speed}: pitch shifted! mag_440={mag_440:.4}, mag_{:.0}={mag_shifted:.4}",
                440.0 * speed
            );
        }
    }

    #[test]
    fn test_rubato_sinc_bypass_and_anti_aliasing_vs_linear() {
        let frames = 16_384usize;

        let mut rs = dsp::AudioResampler::new(true);
        let input_48k: Vec<f32> = (0..2048)
            .flat_map(|i| {
                let s = ((i as f32 / 48_000.0) * 1000.0 * std::f32::consts::TAU).sin() * 0.5;
                [s, s]
            })
            .collect();
        let bypassed = rs.process(&input_48k, 2, 48_000, 2, 48_000);
        assert_eq!(bypassed.len(), input_48k.len());
        for (a, b) in bypassed.iter().zip(input_48k.iter()) {
            assert_eq!(a.to_bits(), b.to_bits());
        }

        let ultra_96k: Vec<f32> = (0..frames)
            .flat_map(|i| {
                let s = ((i as f32 / 96_000.0) * 30_000.0 * std::f32::consts::TAU).sin() * 0.8;
                [s, s]
            })
            .collect();

        let linear_out = linear_resample_baseline(&ultra_96k, 2, 96_000, 2, 48_000);
        let linear_mono: Vec<f32> = linear_out.as_chunks::<2>().0.iter().map(|f| f[0]).collect();
        let linear_alias_rms = rms_channel(&linear_mono, 1, 0, 1024);

        let mut sinc_rs = dsp::AudioResampler::new(true);
        let mut sinc_out = sinc_rs.process(&ultra_96k, 2, 96_000, 2, 48_000);
        sinc_out.extend_from_slice(&sinc_rs.flush(2));
        for &s in &sinc_out {
            assert!(s.is_finite() && s.abs() <= 1.0);
        }
        let sinc_mono: Vec<f32> = sinc_out.as_chunks::<2>().0.iter().map(|f| f[0]).collect();
        let sinc_alias_rms = rms_channel(&sinc_mono, 1, 0, 1024);
        let rejection_db =
            20.0 * ((linear_alias_rms.max(1e-9)) / (sinc_alias_rms.max(1e-9))).log10();
        assert!(
            rejection_db > 50.0,
            "expected rubato Sinc to strongly reject 30kHz alias vs linear: linear={linear_alias_rms:.5}, sinc={sinc_alias_rms:.5}, diff={rejection_db:.1} dB"
        );

        let tone_44k: Vec<f32> = (0..frames)
            .flat_map(|i| {
                let s = ((i as f32 / 44_100.0) * 1000.0 * std::f32::consts::TAU).sin() * 0.5;
                [s, s]
            })
            .collect();
        let mut rs_up = dsp::AudioResampler::new(true);
        let mut up_out = rs_up.process(&tone_44k, 2, 44_100, 2, 48_000);
        up_out.extend_from_slice(&rs_up.flush(2));
        let expected_frames = (frames as f64 * 48_000.0 / 44_100.0) as usize;
        let out_frames = up_out.len() / 2;
        assert!(
            (out_frames as i64 - expected_frames as i64).abs() < 2048,
            "unexpected frame count: {out_frames} vs {expected_frames}"
        );
        let up_mono: Vec<f32> = up_out.as_chunks::<2>().0.iter().map(|f| f[0]).collect();
        assert!(goertzel_mag(&up_mono[512..up_mono.len() - 512], 48_000.0, 1000.0) > 0.2);
    }
}
