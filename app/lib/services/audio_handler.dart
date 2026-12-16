import 'dart:async';
import 'dart:io';

import 'package:audio_service/audio_service.dart';
import 'package:flutter/foundation.dart';

import '../models/music_models.dart' as models;
import 'engine_client.dart';
import 'oauth_bridge.dart';

/// OS media session & mobile background audio bridge (`audio_service`).
///
/// Forwards OS transport controls (`play`, `pause`, `stop`, `seek`,
/// `skipToNext`, `skipToPrevious`) to [OpenMusicEngineClient] and mirrors
/// [PlaybackSnapshot] updates to `playbackState` and `mediaItem`.
class OpenMusicAudioHandler extends BaseAudioHandler with SeekHandler {
  OpenMusicAudioHandler(this.engine) {
    engine.addListener(_syncFromEngine);
    _syncFromEngine();
  }

  final OpenMusicEngineClient engine;
  bool _disposed = false;

  void _syncFromEngine() {
    if (_disposed) return;
    final snap = engine.playback;
    final track = snap.currentTrack;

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
          MediaAction.seek,
          MediaAction.seekForward,
          MediaAction.seekBackward,
          MediaAction.skipToNext,
          MediaAction.skipToPrevious,
        },
        androidCompactActionIndices: const [0, 1, 2],
        processingState: _mapProcessingState(snap.state),
        playing: isPlaying,
        updatePosition: Duration(milliseconds: snap.positionMs),
        bufferedPosition: _estimateBufferedPosition(snap),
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
    if (engine.playback.state != models.PlaybackState.playing) {
      await engine.resume();
    }
  }

  @override
  Future<void> pause() async {
    if (engine.playback.state == models.PlaybackState.playing) {
      await engine.pause();
    }
  }

  @override
  Future<void> stop() async {
    await engine.stop();
    await super.stop();
  }

  @override
  Future<void> seek(Duration position) async {
    await engine.seekMs(position.inMilliseconds);
  }

  @override
  Future<void> skipToNext() async {
    await engine.nextTrack();
  }

  @override
  Future<void> skipToPrevious() async {
    await engine.previousTrack();
  }

  Future<void> disposeHandler() async {
    _disposed = true;
    engine.removeListener(_syncFromEngine);
  }
}

/// Initializes `AudioService` on supported OS platforms (Android, iOS, macOS)
/// and gracefully falls back to an unattached [OpenMusicAudioHandler] on
/// Windows / Linux / headless test environments.
Future<OpenMusicAudioHandler> initOpenMusicAudioHandler(
  OpenMusicEngineClient engine,
) async {
  if (!kIsWeb && Platform.isIOS) {
    await IosNativeBridge.configureAudioSession();
    IosNativeBridge.registerAudioLifecycleCallbacks(
      onInterruptionBegan: () {
        if (engine.playback.state == models.PlaybackState.playing) {
          unawaited(engine.pause());
        }
      },
      onRouteUnavailable: () {
        if (engine.playback.state == models.PlaybackState.playing) {
          unawaited(engine.pause());
        }
      },
    );
  }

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
