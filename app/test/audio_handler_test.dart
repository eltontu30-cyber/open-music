import 'package:audio_service/audio_service.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'package:open_music/main.dart';
import 'package:open_music/models/music_models.dart' as models;
import 'package:open_music/services/audio_handler.dart';
import 'package:open_music/services/engine_client.dart';

class _FakeSystemAudioController implements SystemAudioController {
  _FakeSystemAudioController({
    this.usesSystemVolume = true,
    this.supportsRoutePicker = true,
    double initialVolume = 0.65,
    models.AudioRouteInfo? initialRoute,
  })  : _volume = initialVolume,
        _route = initialRoute ??
            const models.AudioRouteInfo(
              name: 'AirPods Pro',
              type: models.AudioRouteType.airpods,
              isExternal: true,
              isBluetooth: true,
              isAirPods: true,
            );

  @override
  final bool usesSystemVolume;

  @override
  final bool supportsRoutePicker;

  double _volume;
  models.AudioRouteInfo? _route;
  int configureSessionCalls = 0;
  int routePickerCalls = 0;
  final List<double> setVolumeCalls = [];
  final List<void Function(double)> _volumeListeners = [];
  final List<void Function(models.AudioRouteInfo, double?)> _routeListeners = [];

  VoidCallback? _onInterruptionBegan;
  void Function(bool)? _onInterruptionEnded;
  VoidCallback? _onRouteUnavailable;
  VoidCallback? _onMediaServicesReset;

  @override
  Future<void> configureAudioSession() async {
    configureSessionCalls++;
  }

  @override
  Future<double?> getSystemVolume() async => _volume;

  @override
  Future<void> setSystemVolume(double volume) async {
    _volume = volume.clamp(0.0, 1.0);
    setVolumeCalls.add(_volume);
  }

  @override
  Future<models.AudioRouteInfo?> getAudioRoute() async => _route;

  @override
  Future<bool> showAudioRoutePicker() async {
    routePickerCalls++;
    return true;
  }

  @override
  void addVolumeListener(void Function(double volume) listener) {
    _volumeListeners.add(listener);
  }

  @override
  void removeVolumeListener(void Function(double volume) listener) {
    _volumeListeners.remove(listener);
  }

  @override
  void addRouteListener(
    void Function(models.AudioRouteInfo route, double? volume) listener,
  ) {
    _routeListeners.add(listener);
  }

  @override
  void removeRouteListener(
    void Function(models.AudioRouteInfo route, double? volume) listener,
  ) {
    _routeListeners.remove(listener);
  }

  @override
  void registerLifecycleCallbacks({
    VoidCallback? onInterruptionBegan,
    void Function(bool shouldResume)? onInterruptionEnded,
    VoidCallback? onRouteUnavailable,
    VoidCallback? onMediaServicesReset,
  }) {
    _onInterruptionBegan = onInterruptionBegan;
    _onInterruptionEnded = onInterruptionEnded;
    _onRouteUnavailable = onRouteUnavailable;
    _onMediaServicesReset = onMediaServicesReset;
  }

  void emitHardwareVolume(double volume) {
    _volume = volume.clamp(0.0, 1.0);
    for (final l in List.of(_volumeListeners)) {
      l(_volume);
    }
  }

  void emitRouteChanged(models.AudioRouteInfo route, {double? volume}) {
    _route = route;
    if (volume != null) {
      _volume = volume.clamp(0.0, 1.0);
    }
    for (final l in List.of(_routeListeners)) {
      l(route, volume);
    }
  }

  void emitInterruptionBegan() => _onInterruptionBegan?.call();
  void emitInterruptionEnded({required bool shouldResume}) =>
      _onInterruptionEnded?.call(shouldResume);
  void emitRouteUnavailable() => _onRouteUnavailable?.call();
  void emitMediaServicesReset() => _onMediaServicesReset?.call();

  bool get hasLifecycleCallbacks =>
      _onInterruptionBegan != null ||
      _onInterruptionEnded != null ||
      _onRouteUnavailable != null ||
      _onMediaServicesReset != null;

  @override
  void clearLifecycleCallbacks() {
    _onInterruptionBegan = null;
    _onInterruptionEnded = null;
    _onRouteUnavailable = null;
    _onMediaServicesReset = null;
  }
}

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
    expect(
      handler.playbackState.value.systemActions,
      containsAll({
        MediaAction.play,
        MediaAction.pause,
        MediaAction.playPause,
        MediaAction.seek,
        MediaAction.fastForward,
        MediaAction.rewind,
        MediaAction.skipToNext,
        MediaAction.skipToPrevious,
        MediaAction.setSpeed,
      }),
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

    // OS seek, fastForward (+15s), rewind (-15s)
    await handler.seek(const Duration(seconds: 42));
    expect(engine.playback.positionMs, 42000);
    expect(
      handler.playbackState.value.updatePosition,
      const Duration(seconds: 42),
    );
    await handler.fastForward();
    expect(engine.playback.positionMs, 57000);
    await handler.rewind();
    expect(engine.playback.positionMs, 42000);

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

    // OS speed sync: engine.setPlaybackSpeed -> playbackState.speed, handler.setSpeed -> engine
    expect(handler.playbackState.value.speed, closeTo(1.0, 1e-6));
    await engine.setPlaybackSpeed(1.5);
    expect(handler.playbackState.value.speed, closeTo(1.5, 1e-6));
    await handler.setSpeed(1.25);
    expect(engine.playback.playbackSpeed, closeTo(1.25, 1e-6));
    expect(handler.playbackState.value.speed, closeTo(1.25, 1e-6));

    // AirPods single-squeeze play() while stopped resumes current track
    await handler.play();
    expect(engine.playback.state, models.PlaybackState.playing);

    await handler.disposeHandler();
  });

  test(
    'Plan A mobile volume keeps engine at unity gain 1.0 and bidirectionally syncs AirPods/headphone volume & lifecycle',
    () async {
      final sysAudio = _FakeSystemAudioController(
        usesSystemVolume: true,
        supportsRoutePicker: true,
        initialVolume: 0.65,
      );
      final engine = InMemoryEngineClient(systemAudio: sysAudio);
      await engine.refreshSystemAudioState();
      final handler = await initOpenMusicAudioHandler(engine);

      // Initial state reflects system volume & AirPods route while Rust engine stays at 1.0
      expect(engine.playback.usesSystemVolume, isTrue);
      expect(engine.playback.volume, closeTo(0.65, 1e-6));
      expect(engine.playback.audioRoute?.displayName, 'AirPods Pro');
      expect(engine.playback.audioRoute?.isAirPods, isTrue);
      expect(engine.softwareEngineVolume, 1.0);

      // AirPods stem swipe / headphone volume button updates UI slider without software attenuation
      sysAudio.emitHardwareVolume(0.82);
      expect(engine.playback.volume, closeTo(0.82, 1e-6));
      expect(engine.softwareEngineVolume, 1.0);

      // Dragging in-app slider updates OS/AirPods system volume while keeping engine gain at 1.0
      await engine.setVolume(0.45);
      expect(sysAudio.setVolumeCalls, [0.45]);
      expect(engine.playback.volume, closeTo(0.45, 1e-6));
      expect(engine.softwareEngineVolume, 1.0);

      // Route switch from AirPods to Speaker updates both active route and device-specific volume
      sysAudio.emitRouteChanged(
        const models.AudioRouteInfo(
          name: 'iPhone',
          type: models.AudioRouteType.speaker,
          isExternal: false,
        ),
        volume: 0.30,
      );
      expect(engine.playback.audioRoute?.type, models.AudioRouteType.speaker);
      expect(engine.playback.volume, closeTo(0.30, 1e-6));

      // Phone call / Siri interruption pauses and auto-resumes when shouldResume == true
      await engine.playTrack(engine.tracks[0], queue: engine.tracks);
      expect(engine.playback.state, models.PlaybackState.playing);
      sysAudio.emitInterruptionBegan();
      await Future<void>.delayed(Duration.zero);
      expect(engine.playback.state, models.PlaybackState.paused);

      final callsBeforeResume = sysAudio.configureSessionCalls;
      sysAudio.emitInterruptionEnded(shouldResume: true);
      await Future<void>.delayed(Duration.zero);
      expect(engine.playback.state, models.PlaybackState.playing);
      expect(sysAudio.configureSessionCalls, greaterThan(callsBeforeResume));

      // AirPods removed / disconnected pauses playback and does not spuriously auto-resume
      sysAudio.emitRouteUnavailable();
      await Future<void>.delayed(Duration.zero);
      expect(engine.playback.state, models.PlaybackState.paused);
      sysAudio.emitInterruptionEnded(shouldResume: true);
      await Future<void>.delayed(Duration.zero);
      expect(engine.playback.state, models.PlaybackState.paused);

      // Media services reset re-configures session and refreshes volume
      final callsBeforeReset = sysAudio.configureSessionCalls;
      sysAudio.emitMediaServicesReset();
      await Future<void>.delayed(Duration.zero);
      expect(sysAudio.configureSessionCalls, greaterThan(callsBeforeReset));

      await handler.disposeHandler();
      expect(sysAudio.hasLifecycleCallbacks, isFalse);
    },
  );

  testWidgets(
    'NowPlayingPage displays active AirPods route pill and invokes native iOS route picker on tap',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(393, 852);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      final sysAudio = _FakeSystemAudioController(
        usesSystemVolume: true,
        supportsRoutePicker: true,
        initialVolume: 0.7,
      );
      final engine = InMemoryEngineClient(systemAudio: sysAudio);
      await engine.refreshSystemAudioState();
      await engine.playTrack(engine.tracks[0], queue: engine.tracks);

      await tester.pumpWidget(
        OpenMusicRootApp(engine: engine, initialLocation: '/now-playing'),
      );
      await tester.pumpAndSettle();

      expect(find.text('AirPods Pro'), findsOneWidget);
      await tester.tap(find.text('AirPods Pro'));
      await tester.pumpAndSettle();
      expect(sysAudio.routePickerCalls, 1);

      // Hardware AirPods stem volume change updates the Slider live
      sysAudio.emitHardwareVolume(0.25);
      await tester.pumpAndSettle();
      final sliders = tester.widgetList<Slider>(find.byType(Slider)).toList();
      expect(sliders.last.value, closeTo(0.25, 1e-6));
    },
  );
}
