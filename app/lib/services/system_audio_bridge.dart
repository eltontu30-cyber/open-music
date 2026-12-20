import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../models/music_models.dart';
import 'oauth_bridge.dart';

/// Platform bridge abstraction for mobile hardware/system volume sync,
/// headphone/AirPods route detection, native route picker (`AVRoutePickerView`),
/// and OS audio interruption lifecycle hooks.
abstract class SystemAudioController {
  /// True on mobile platforms (iOS / Android) where Rust stays at unity gain
  /// (`1.0`) and the UI volume slider bidirectionally syncs OS media volume.
  bool get usesSystemVolume;

  /// True on iOS where native `AVRoutePickerView` (AirPods / AirPlay sheet)
  /// can be presented directly from the Now Playing page.
  bool get supportsRoutePicker;

  Future<void> configureAudioSession();
  Future<double?> getSystemVolume();
  Future<void> setSystemVolume(double volume);
  Future<AudioRouteInfo?> getAudioRoute();
  Future<bool> showAudioRoutePicker();

  void addVolumeListener(void Function(double volume) listener);
  void removeVolumeListener(void Function(double volume) listener);
  void addRouteListener(
    void Function(AudioRouteInfo route, double? volume) listener,
  );
  void removeRouteListener(
    void Function(AudioRouteInfo route, double? volume) listener,
  );

  void registerLifecycleCallbacks({
    VoidCallback? onInterruptionBegan,
    void Function(bool shouldResume)? onInterruptionEnded,
    VoidCallback? onRouteUnavailable,
    VoidCallback? onMediaServicesReset,
  });

  void clearLifecycleCallbacks();
}

/// Native Android platform channel bridge (`MainActivity.kt`) providing:
/// - `AudioManager.STREAM_MUSIC` bidirectional volume sync
/// - Headphone / Bluetooth / USB DAC output route detection
/// - `ACTION_AUDIO_BECOMING_NOISY` auto-pause callback
class AndroidAudioNativeBridge {
  static const MethodChannel _channel = MethodChannel(
    'dev.openmusic.openMusic/android_native',
  );

  static bool _handlerRegistered = false;
  static VoidCallback? _onAudioRouteUnavailable;
  static final List<void Function(double volume)> _volumeListeners = [];
  static final List<void Function(AudioRouteInfo route, double? volume)>
      _routeListeners = [];

  static bool get isSupported => !kIsWeb && Platform.isAndroid;

  static void _ensureHandlerRegistered() {
    if (_handlerRegistered || !isSupported) return;
    _handlerRegistered = true;
    _channel.setMethodCallHandler((call) async {
      switch (call.method) {
        case 'onAudioRouteUnavailable':
          _onAudioRouteUnavailable?.call();
        case 'onSystemVolumeChanged':
          final raw = call.arguments;
          if (raw is num) {
            final vol = raw.toDouble().clamp(0.0, 1.0);
            for (final listener in List.of(_volumeListeners)) {
              listener(vol);
            }
          }
        case 'onAudioRouteChanged':
          final args = call.arguments;
          if (args is Map) {
            final route = AudioRouteInfo.fromMap(args['route']);
            final rawVol = args['volume'];
            final vol = rawVol is num ? rawVol.toDouble().clamp(0.0, 1.0) : null;
            if (route != null) {
              for (final listener in List.of(_routeListeners)) {
                listener(route, vol);
              }
            }
            if (vol != null) {
              for (final listener in List.of(_volumeListeners)) {
                listener(vol);
              }
            }
          }
      }
    });
  }

  static Future<double?> getSystemVolume() async {
    if (!isSupported) return null;
    _ensureHandlerRegistered();
    try {
      final raw = await _channel.invokeMethod<num>('getSystemVolume');
      return raw?.toDouble().clamp(0.0, 1.0);
    } on MissingPluginException {
      return null;
    }
  }

  static Future<void> setSystemVolume(double volume) async {
    if (!isSupported) return;
    _ensureHandlerRegistered();
    try {
      await _channel.invokeMethod<void>(
        'setSystemVolume',
        <String, Object>{'volume': volume.clamp(0.0, 1.0)},
      );
    } on MissingPluginException {
      // Ignore in headless unit tests.
    }
  }

  static Future<AudioRouteInfo?> getAudioRoute() async {
    if (!isSupported) return null;
    _ensureHandlerRegistered();
    try {
      final raw = await _channel.invokeMethod<Object?>('getAudioRoute');
      return AudioRouteInfo.fromMap(raw);
    } on MissingPluginException {
      return null;
    }
  }

  static void addSystemVolumeListener(void Function(double volume) listener) {
    if (!_volumeListeners.contains(listener)) {
      _volumeListeners.add(listener);
    }
    _ensureHandlerRegistered();
  }

  static void removeSystemVolumeListener(void Function(double volume) listener) {
    _volumeListeners.remove(listener);
  }

  static void addAudioRouteListener(
    void Function(AudioRouteInfo route, double? volume) listener,
  ) {
    if (!_routeListeners.contains(listener)) {
      _routeListeners.add(listener);
    }
    _ensureHandlerRegistered();
  }

  static void removeAudioRouteListener(
    void Function(AudioRouteInfo route, double? volume) listener,
  ) {
    _routeListeners.remove(listener);
  }

  static void registerLifecycleCallbacks({
    VoidCallback? onRouteUnavailable,
  }) {
    if (onRouteUnavailable != null) {
      _onAudioRouteUnavailable = onRouteUnavailable;
    }
    _ensureHandlerRegistered();
  }

  static void clearLifecycleCallbacks() {
    _onAudioRouteUnavailable = null;
  }
}

/// Production [SystemAudioController] automatically targeting iOS, Android,
/// or desktop (no-op software volume mode).
class NativeSystemAudioController implements SystemAudioController {
  const NativeSystemAudioController();

  bool get _isIOS => !kIsWeb && Platform.isIOS;
  bool get _isAndroid => !kIsWeb && Platform.isAndroid;

  @override
  bool get usesSystemVolume => _isIOS || _isAndroid;

  @override
  bool get supportsRoutePicker => _isIOS;

  @override
  Future<void> configureAudioSession() async {
    if (_isIOS) {
      await IosNativeBridge.configureAudioSession();
    }
  }

  @override
  Future<double?> getSystemVolume() async {
    if (_isIOS) return IosNativeBridge.getSystemVolume();
    if (_isAndroid) return AndroidAudioNativeBridge.getSystemVolume();
    return null;
  }

  @override
  Future<void> setSystemVolume(double volume) async {
    if (_isIOS) {
      await IosNativeBridge.setSystemVolume(volume);
    } else if (_isAndroid) {
      await AndroidAudioNativeBridge.setSystemVolume(volume);
    }
  }

  @override
  Future<AudioRouteInfo?> getAudioRoute() async {
    if (_isIOS) return IosNativeBridge.getAudioRoute();
    if (_isAndroid) return AndroidAudioNativeBridge.getAudioRoute();
    return null;
  }

  @override
  Future<bool> showAudioRoutePicker() async {
    if (_isIOS) return IosNativeBridge.showAudioRoutePicker();
    return false;
  }

  @override
  void addVolumeListener(void Function(double volume) listener) {
    if (_isIOS) {
      IosNativeBridge.addSystemVolumeListener(listener);
    } else if (_isAndroid) {
      AndroidAudioNativeBridge.addSystemVolumeListener(listener);
    }
  }

  @override
  void removeVolumeListener(void Function(double volume) listener) {
    if (_isIOS) {
      IosNativeBridge.removeSystemVolumeListener(listener);
    } else if (_isAndroid) {
      AndroidAudioNativeBridge.removeSystemVolumeListener(listener);
    }
  }

  @override
  void addRouteListener(
    void Function(AudioRouteInfo route, double? volume) listener,
  ) {
    if (_isIOS) {
      IosNativeBridge.addAudioRouteListener(listener);
    } else if (_isAndroid) {
      AndroidAudioNativeBridge.addAudioRouteListener(listener);
    }
  }

  @override
  void removeRouteListener(
    void Function(AudioRouteInfo route, double? volume) listener,
  ) {
    if (_isIOS) {
      IosNativeBridge.removeAudioRouteListener(listener);
    } else if (_isAndroid) {
      AndroidAudioNativeBridge.removeAudioRouteListener(listener);
    }
  }

  @override
  void registerLifecycleCallbacks({
    VoidCallback? onInterruptionBegan,
    void Function(bool shouldResume)? onInterruptionEnded,
    VoidCallback? onRouteUnavailable,
    VoidCallback? onMediaServicesReset,
  }) {
    if (_isIOS) {
      IosNativeBridge.registerAudioLifecycleCallbacks(
        onInterruptionBegan: onInterruptionBegan,
        onInterruptionEnded: onInterruptionEnded,
        onRouteUnavailable: onRouteUnavailable,
        onMediaServicesReset: onMediaServicesReset,
      );
    } else if (_isAndroid) {
      AndroidAudioNativeBridge.registerLifecycleCallbacks(
        onRouteUnavailable: onRouteUnavailable,
      );
    }
  }

  @override
  void clearLifecycleCallbacks() {
    if (_isIOS) {
      IosNativeBridge.clearAudioLifecycleCallbacks();
    } else if (_isAndroid) {
      AndroidAudioNativeBridge.clearLifecycleCallbacks();
    }
  }
}

/// Desktop / default headless [SystemAudioController] (software volume mode).
class NoopSystemAudioController implements SystemAudioController {
  const NoopSystemAudioController();

  @override
  bool get usesSystemVolume => false;

  @override
  bool get supportsRoutePicker => false;

  @override
  Future<void> configureAudioSession() async {}

  @override
  Future<double?> getSystemVolume() async => null;

  @override
  Future<void> setSystemVolume(double volume) async {}

  @override
  Future<AudioRouteInfo?> getAudioRoute() async => null;

  @override
  Future<bool> showAudioRoutePicker() async => false;

  @override
  void addVolumeListener(void Function(double volume) listener) {}

  @override
  void removeVolumeListener(void Function(double volume) listener) {}

  @override
  void addRouteListener(
    void Function(AudioRouteInfo route, double? volume) listener,
  ) {}

  @override
  void removeRouteListener(
    void Function(AudioRouteInfo route, double? volume) listener,
  ) {}

  @override
  void registerLifecycleCallbacks({
    VoidCallback? onInterruptionBegan,
    void Function(bool shouldResume)? onInterruptionEnded,
    VoidCallback? onRouteUnavailable,
    VoidCallback? onMediaServicesReset,
  }) {}

  @override
  void clearLifecycleCallbacks() {}
}
