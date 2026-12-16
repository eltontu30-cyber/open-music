import 'package:audio_service/audio_service.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:open_music/models/music_models.dart' as models;
import 'package:open_music/services/audio_handler.dart';
import 'package:open_music/services/engine_client.dart';

void main() {
  test('OpenMusicAudioHandler syncs mediaItem/playbackState and forwards OS controls', () async {
    final engine = InMemoryEngineClient();
    final handler = await initOpenMusicAudioHandler(engine);

    // Initially idle with null mediaItem
    expect(handler.mediaItem.value, isNull);
    expect(handler.playbackState.value.playing, isFalse);
    expect(
      handler.playbackState.value.processingState,
      AudioProcessingState.idle,
    );

    // Play a track with full library queue
    await engine.playTrack(engine.tracks[0], queue: engine.tracks);
    expect(handler.mediaItem.value?.id, engine.tracks[0].id);
    expect(handler.mediaItem.value?.title, engine.tracks[0].title);
    expect(handler.mediaItem.value?.artist, 'Frédéric Chopin');
    expect(handler.playbackState.value.playing, isTrue);
    expect(
      handler.playbackState.value.processingState,
      AudioProcessingState.ready,
    );

    // OS pause -> engine pauses
    await handler.pause();
    expect(engine.playback.state, models.PlaybackState.paused);
    expect(handler.playbackState.value.playing, isFalse);

    // OS play -> engine resumes
    await handler.play();
    expect(engine.playback.state, models.PlaybackState.playing);
    expect(handler.playbackState.value.playing, isTrue);

    // OS seek -> engine seeks
    await handler.seek(const Duration(seconds: 42));
    expect(engine.playback.positionMs, 42000);
    expect(
      handler.playbackState.value.updatePosition,
      const Duration(seconds: 42),
    );

    // OS skipToNext -> engine advances queue
    await handler.skipToNext();
    expect(engine.playback.currentTrack?.id, engine.tracks[1].id);
    expect(handler.mediaItem.value?.title, engine.tracks[1].title);

    // OS skipToPrevious -> engine steps back
    await handler.skipToPrevious();
    expect(engine.playback.currentTrack?.id, engine.tracks[0].id);

    // OS stop -> engine stops
    await handler.stop();
    expect(engine.playback.state, models.PlaybackState.stopped);
    expect(
      handler.playbackState.value.processingState,
      AudioProcessingState.idle,
    );

    await handler.disposeHandler();
  });
}
