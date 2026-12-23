import 'dart:async';
import 'dart:io';

import 'package:audio_service/audio_service.dart';
import 'package:flutter/foundation.dart';

import '../models/music_models.dart' as models;
import 'engine_client.dart';

/// OS media session & mobile background audio bridge (`audio_service`).
///
/// Forwards OS / Lock Screen / AirPods / Bluetooth headphone transport controls
/// (`play`, `pause`, `stop`, `seek`, `fastForward`, `rewind`, `skipToNext`,
/// `skipToPrevious`) to [OpenMusicEngineClient] and mirrors [PlaybackSnapshot]
/// updates to `playbackState` and `mediaItem`.
///
/// Also coordinates iOS `AVAudioSession` & Android `AudioManager` AudioFocus
/// lifecycle events (transient/permanent focus loss, transient ducking scale
/// 0.25 -> 1.0, and `ACTION_AUDIO_BECOMING_NOISY` route removal).
class OpenMusicAudioHandler extends BaseAudioHandler with SeekHandler {
  OpenMusicAudioHandler(this.engine) {
    engine.addListener(_syncFromEngine);
    _registerSystemLifecycleCallbacks();
    _syncFromEngine();
  }

  final OpenMusicEngineClient engine;
  bool _disposed = false;
  bool _pausedByInterruption = false;
  bool _hasAudioFocus = false;
  bool _requestingAudioFocus = false;

  void _registerSystemLifecycleCallbacks() {
    engine.systemAudio.registerLifecycleCallbacks(
      onInterruptionBegan: _handleInterruptionBegan,
      onInterruptionEnded: _handleInterruptionEnded,
      onRouteUnavailable: _handleRouteUnavailable,
      onMediaServicesReset: _handleMediaServicesReset,
    );
    engine.systemAudio.registerAudioFocusCallbacks(
      onInterruptionBegan: _handleAndroidInterruptionBegan,
      onInterruptionEnded: _handleInterruptionEnded,
      onDuckingChanged: _handleDuckingChanged,
    );
  }

  void _handleInterruptionBegan() {
    if (_disposed) return;
    if (engine.playback.state == models.PlaybackState.playing ||
        engine.playback.state == models.PlaybackState.buffering) {
      _pausedByInterruption = true;
      unawaited(engine.pause());
    }
  }

  void _handleAndroidInterruptionBegan(bool permanent) {
    if (_disposed) return;
    if (permanent) {
      // AUDIOFOCUS_LOSS: pause permanently and do NOT auto-resume later.
      _hasAudioFocus = false;
      _pausedByInterruption = false;
      if (engine.isDucked) {
        unawaited(engine.setDuckingGain(1.0));
      }
      if (engine.playback.state == models.PlaybackState.playing ||
          engine.playback.state == models.PlaybackState.buffering) {
        unawaited(engine.pause());
      }
      return;
    }

    // AUDIOFOCUS_LOSS_TRANSIENT: pause and auto-resume when AUDIOFOCUS_GAIN returns.
    if (engine.playback.state == models.PlaybackState.playing ||
        engine.playback.state == models.PlaybackState.buffering) {
      _pausedByInterruption = true;
      unawaited(engine.pause());
    }
  }

  void _handleInterruptionEnded(bool shouldResume) {
    if (_disposed) return;
    if (engine.isDucked) {
      unawaited(engine.setDuckingGain(1.0));
    }
    final resume = shouldResume && _pausedByInterruption;
    _pausedByInterruption = false;
    if (resume) {
      unawaited(_resumeAfterInterruption());
    }
  }

  void _handleDuckingChanged(bool ducking, double volumeScale) {
    if (_disposed) return;
    final targetScale = ducking ? volumeScale.clamp(0.0, 1.0) : 1.0;
    unawaited(engine.setDuckingGain(targetScale));
  }

  Future<bool> _ensureAudioFocus() async {
    if (_hasAudioFocus) return true;
    if (_requestingAudioFocus) return true;
    _requestingAudioFocus = true;
    try {
      final granted = await engine.systemAudio.requestAudioFocus();
      _hasAudioFocus = granted;
      return granted;
    } finally {
      _requestingAudioFocus = false;
    }
  }

  Future<void> _abandonAudioFocus() async {
    _hasAudioFocus = false;
    if (engine.isDucked) {
      await engine.setDuckingGain(1.0);
    }
    await engine.systemAudio.abandonAudioFocus();
  }

  Future<void> _resumeAfterInterruption() async {
    await engine.systemAudio.configureAudioSession();
    final granted = await _ensureAudioFocus();
    if (!granted || _disposed) return;
    if (engine.isDucked) {
      await engine.setDuckingGain(1.0);
    }
    if (!_disposed && engine.playback.state == models.PlaybackState.paused) {
      await engine.resume();
    }
  }

  void _handleRouteUnavailable() {
    if (_disposed) return;
    _pausedByInterruption = false;
    if (engine.playback.state == models.PlaybackState.playing ||
        engine.playback.state == models.PlaybackState.buffering) {
      unawaited(engine.pause());
    }
  }

  void _handleMediaServicesReset() {
    if (_disposed) return;
    unawaited(() async {
      await engine.systemAudio.configureAudioSession();
      await engine.refreshSystemAudioState();
    }());
  }

  void _syncFromEngine() {
    if (_disposed) return;
    final snap = engine.playback;
    final track = snap.currentTrack;

    if (snap.state == models.PlaybackState.playing ||
        snap.state == models.PlaybackState.buffering) {
      if (!_hasAudioFocus) {
        unawaited(_ensureAudioFocus());
      }
    } else if (snap.state == models.PlaybackState.stopped ||
        snap.state == models.PlaybackState.idle) {
      if (_hasAudioFocus) {
        unawaited(_abandonAudioFocus());
      }
    }

    if (track != null) {
      final artPath = engine.artworkPathForHash(track.artworkHash);
      mediaItem.add(
        MediaItem(
          id: track.id,
          title: track.title,
          artist: track.artist ?? 'Unknown Artist',
          album: track.album ?? 'Single',
          duration: snap.durationMs > 0
              ? Duration(milliseconds: snap.durationMs)
              : (track.durationMs != null
                  ? Duration(milliseconds: track.durationMs!)
                  : null),
          artUri: artPath != null ? Uri.file(artPath) : null,
          extras: {
            'quality': track.audioQualityLabel,
            if (track.codec != null) 'codec': track.codec,
            if (track.sampleRate != null) 'sampleRate': track.sampleRate,
            if (track.bitDepth != null) 'bitDepth': track.bitDepth,
          },
        ),
      );
    } else {
      mediaItem.add(null);
    }

    final isPlaying = snap.state == models.PlaybackState.playing;
    playbackState.add(
      PlaybackState(
        controls: [
          MediaControl.skipToPrevious,
          if (isPlaying) MediaControl.pause else MediaControl.play,
          MediaControl.skipToNext,
          MediaControl.stop,
        ],
        systemActions: const {
          MediaAction.play,
          MediaAction.pause,
          MediaAction.playPause,
          MediaAction.stop,
          MediaAction.seek,
          MediaAction.seekForward,
          MediaAction.seekBackward,
          MediaAction.fastForward,
          MediaAction.rewind,
          MediaAction.skipToNext,
          MediaAction.skipToPrevious,
          MediaAction.setSpeed,
        },
        androidCompactActionIndices: const [0, 1, 2],
        processingState: _mapProcessingState(snap.state),
        playing: isPlaying,
        updatePosition: Duration(milliseconds: snap.positionMs),
        bufferedPosition: _estimateBufferedPosition(snap),
        speed: snap.playbackSpeed,
      ),
    );
  }

  Duration _estimateBufferedPosition(models.PlaybackSnapshot snap) {
    if (snap.durationMs <= 0) return Duration.zero;
    final total = snap.totalBytes;
    if (total == null || total <= 0) return Duration.zero;
    final ratio = (snap.bufferedBytes / total).clamp(0.0, 1.0);
    return Duration(milliseconds: (snap.durationMs * ratio).round());
  }

  AudioProcessingState _mapProcessingState(models.PlaybackState state) {
    switch (state) {
      case models.PlaybackState.idle:
      case models.PlaybackState.stopped:
        return AudioProcessingState.idle;
      case models.PlaybackState.buffering:
        return AudioProcessingState.buffering;
      case models.PlaybackState.playing:
      case models.PlaybackState.paused:
        return AudioProcessingState.ready;
      case models.PlaybackState.error:
        return AudioProcessingState.error;
    }
  }

  @override
  Future<void> play() async {
    _pausedByInterruption = false;
    await engine.systemAudio.configureAudioSession();
    final granted = await _ensureAudioFocus();
    if (!granted) return;
    if (engine.isDucked) {
      await engine.setDuckingGain(1.0);
    }

    final snap = engine.playback;
    if (snap.state == models.PlaybackState.playing) return;

    if (snap.state == models.PlaybackState.paused) {
      await engine.resume();
      return;
    }
    if (snap.currentTrack != null) {
      await engine.playTrack(
        snap.currentTrack!,
        playbackContext: snap.context,
      );
      return;
    }
    if (engine.tracks.isNotEmpty) {
      await engine.playTrack(engine.tracks.first, queue: engine.tracks);
    }
  }

  @override
  Future<void> pause() async {
    _pausedByInterruption = false;
    if (engine.playback.state == models.PlaybackState.playing ||
        engine.playback.state == models.PlaybackState.buffering) {
      await engine.pause();
    }
  }

  @override
  Future<void> stop() async {
    _pausedByInterruption = false;
    await engine.stop();
    await _abandonAudioFocus();
    await super.stop();
  }

  @override
  Future<void> seek(Duration position) async {
    await engine.seekMs(position.inMilliseconds);
  }

  @override
  Future<void> fastForward() async {
    final snap = engine.playback;
    final maxMs = snap.durationMs > 0 ? snap.durationMs : snap.positionMs + 15000;
    final target = (snap.positionMs + 15000).clamp(0, maxMs);
    await engine.seekMs(target);
  }

  @override
  Future<void> rewind() async {
    final target = (engine.playback.positionMs - 15000).clamp(0, 1 << 30);
    await engine.seekMs(target);
  }

  @override
  Future<void> skipToNext() async {
    _pausedByInterruption = false;
    await engine.systemAudio.configureAudioSession();
    final granted = await _ensureAudioFocus();
    if (!granted) return;
    await engine.nextTrack();
  }

  @override
  Future<void> skipToPrevious() async {
    _pausedByInterruption = false;
    await engine.systemAudio.configureAudioSession();
    final granted = await _ensureAudioFocus();
    if (!granted) return;
    await engine.previousTrack();
  }

  @override
  Future<void> setSpeed(double speed) async {
    await engine.setPlaybackSpeed(speed);
  }

  Future<void> disposeHandler() async {
    _disposed = true;
    if (_hasAudioFocus || engine.isDucked) {
      await _abandonAudioFocus();
    }
    engine.systemAudio.clearAudioFocusCallbacks();
    engine.systemAudio.clearLifecycleCallbacks();
    engine.removeListener(_syncFromEngine);
  }
}

/// Initializes `AudioService` on supported OS platforms (Android, iOS, macOS)
/// and gracefully falls back to an unattached [OpenMusicAudioHandler] on
/// Windows / Linux / headless test environments.
Future<OpenMusicAudioHandler> initOpenMusicAudioHandler(
  OpenMusicEngineClient engine,
) async {
  await engine.systemAudio.configureAudioSession();

  final supportedPlatform = !kIsWeb &&
      (Platform.isAndroid || Platform.isIOS || Platform.isMacOS);
  if (supportedPlatform) {
    try {
      return await AudioService.init(
        builder: () => OpenMusicAudioHandler(engine),
        config: const AudioServiceConfig(
          androidNotificationChannelId: 'com.openmusic.player.audio',
          androidNotificationChannelName: 'Open Music Playback',
          androidNotificationOngoing: true,
        ),
      );
    } catch (_) {
      // Fallback safely if OS media session binding fails in tests or desktop.
    }
  }
  return OpenMusicAudioHandler(engine);
}
