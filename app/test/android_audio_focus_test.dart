import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:open_music/models/music_models.dart' as models;
import 'package:open_music/services/audio_handler.dart';
import 'package:open_music/services/engine_client.dart';
import 'package:open_music/services/network_monitor.dart';

Future<void> _sendNativePlatformCall(String method, [Object? arguments]) async {
  const codec = StandardMethodCodec();
  final ByteData envelope = codec.encodeMethodCall(MethodCall(method, arguments));
  await TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
      .handlePlatformMessage(
    AndroidAudioNativeBridge.channelName,
    envelope,
    (_) {},
  );
  // Flush microtasks/unawaited futures triggered by the handler.
  await Future<void>.delayed(Duration.zero);
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  final List<MethodCall> outgoingCalls = <MethodCall>[];
  String mockNetworkState = 'wifi';
  bool mockFocusGranted = true;

  setUp(() {
    outgoingCalls.clear();
    mockNetworkState = 'wifi';
    mockFocusGranted = true;
    AndroidAudioNativeBridge.resetForTesting();
    AndroidAudioNativeBridge.debugIsSupportedOverride = true;

    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(
      AndroidAudioNativeBridge.channel,
      (MethodCall call) async {
        outgoingCalls.add(call);
        switch (call.method) {
          case 'requestAudioFocus':
            return mockFocusGranted;
          case 'abandonAudioFocus':
            return null;
          case 'getNetworkState':
            return mockNetworkState;
          case 'getSystemVolume':
            return 0.8;
          case 'setSystemVolume':
            return null;
          case 'getAudioRoute':
            return <String, Object>{
              'name': 'Pixel Buds Pro',
              'type': 'bluetooth',
              'isExternal': true,
              'isBluetooth': true,
              'isAirPods': false,
            };
          default:
            return null;
        }
      },
    );
  });

  tearDown(() {
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(AndroidAudioNativeBridge.channel, null);
    AndroidAudioNativeBridge.resetForTesting();
  });

  test(
    'Android AudioFocus handles AUDIOFOCUS_LOSS (permanent pause, no auto-resume), '
    'AUDIOFOCUS_LOSS_TRANSIENT (pause + auto-resume), and '
    'AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK (25% ducking + restore)',
    () async {
      const androidSysAudio = NativeSystemAudioController(
        isIOSOverride: false,
        isAndroidOverride: true,
      );
      final engine = InMemoryEngineClient(systemAudio: androidSysAudio);
      final handler = OpenMusicAudioHandler(engine);

      // 1. Play requests Android AudioFocus
      await handler.play();
      expect(engine.playback.state, models.PlaybackState.playing);
      expect(
        outgoingCalls.where((c) => c.method == 'requestAudioFocus').length,
        greaterThanOrEqualTo(1),
      );
      expect(engine.duckingGain, closeTo(1.0, 1e-6));
      expect(engine.isDucked, isFalse);

      // 2. AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK (navigation prompt) -> 25% ducking without pausing
      await _sendNativePlatformCall('onAudioDuckingChanged', <String, Object>{
        'ducking': true,
        'volumeScale': 0.25,
      });
      expect(engine.playback.state, models.PlaybackState.playing);
      expect(engine.isDucked, isTrue);
      expect(engine.duckingGain, closeTo(0.25, 1e-6));
      expect(engine.softwareEngineVolume, closeTo(0.25, 1e-6));

      // Focus regains -> ducking smoothly restored to 100%
      await _sendNativePlatformCall('onAudioDuckingChanged', <String, Object>{
        'ducking': false,
        'volumeScale': 1.0,
      });
      expect(engine.playback.state, models.PlaybackState.playing);
      expect(engine.isDucked, isFalse);
      expect(engine.duckingGain, closeTo(1.0, 1e-6));
      expect(engine.softwareEngineVolume, closeTo(1.0, 1e-6));

      // 3. AUDIOFOCUS_LOSS_TRANSIENT (incoming phone call) -> pauses and auto-resumes on AUDIOFOCUS_GAIN
      await _sendNativePlatformCall('onAudioInterruptionBegan', <String, Object>{
        'permanent': false,
      });
      expect(engine.playback.state, models.PlaybackState.paused);

      await _sendNativePlatformCall('onAudioInterruptionEnded', <String, Object>{
        'shouldResume': true,
      });
      expect(engine.playback.state, models.PlaybackState.playing);

      // 4. AUDIOFOCUS_LOSS (permanent loss to another music app) -> pauses and does NOT auto-resume
      await _sendNativePlatformCall('onAudioDuckingChanged', <String, Object>{
        'ducking': true,
        'volumeScale': 0.25,
      });
      expect(engine.isDucked, isTrue);

      await _sendNativePlatformCall('onAudioInterruptionBegan', <String, Object>{
        'permanent': true,
      });
      expect(engine.playback.state, models.PlaybackState.paused);
      expect(engine.isDucked, isFalse);
      expect(engine.duckingGain, closeTo(1.0, 1e-6));

      // Even if a stale interruption-ended arrives later, permanent loss MUST NOT auto-resume
      await _sendNativePlatformCall('onAudioInterruptionEnded', <String, Object>{
        'shouldResume': true,
      });
      expect(engine.playback.state, models.PlaybackState.paused);

      // 5. Headphone unplugged (ACTION_AUDIO_BECOMING_NOISY -> onAudioRouteUnavailable) pauses
      await handler.play();
      expect(engine.playback.state, models.PlaybackState.playing);
      await _sendNativePlatformCall('onAudioRouteUnavailable');
      expect(engine.playback.state, models.PlaybackState.paused);

      // 6. Stop abandons Android AudioFocus
      final abandonBefore =
          outgoingCalls.where((c) => c.method == 'abandonAudioFocus').length;
      await handler.stop();
      expect(engine.playback.state, models.PlaybackState.stopped);
      expect(
        outgoingCalls.where((c) => c.method == 'abandonAudioFocus').length,
        greaterThan(abandonBefore),
      );

      await handler.disposeHandler();
    },
  );

  test(
    'Android onNetworkStateChanged via MethodChannel synchronizes to engine.updateNetworkState',
    () async {
      mockNetworkState = 'wifi';
      const androidSysAudio = NativeSystemAudioController(
        isIOSOverride: false,
        isAndroidOverride: true,
      );
      final engine = InMemoryEngineClient(systemAudio: androidSysAudio);
      final monitor = NetworkStateMonitor(engine: engine);

      await monitor.start();
      expect(
        outgoingCalls.where((c) => c.method == 'getNetworkState').length,
        1,
      );
      expect(monitor.currentState, models.AppNetworkState.wifi);
      expect(engine.networkPolicy.networkState, models.AppNetworkState.wifi);

      // Switch Wi-Fi -> Cellular via native Android ConnectivityManager callback
      await _sendNativePlatformCall('onNetworkStateChanged', 'cellular');
      expect(monitor.currentState, models.AppNetworkState.cellular);
      expect(engine.networkPolicy.networkState, models.AppNetworkState.cellular);

      // Switch Cellular -> Offline (map payload format also supported)
      await _sendNativePlatformCall('onNetworkStateChanged', <String, Object>{
        'state': 'offline',
      });
      expect(monitor.currentState, models.AppNetworkState.offline);
      expect(engine.networkPolicy.networkState, models.AppNetworkState.offline);

      // Switch Offline -> Wi-Fi recovery
      await _sendNativePlatformCall('onNetworkStateChanged', 'wifi');
      expect(monitor.currentState, models.AppNetworkState.wifi);
      expect(engine.networkPolicy.networkState, models.AppNetworkState.wifi);

      await monitor.dispose();
    },
  );
}
