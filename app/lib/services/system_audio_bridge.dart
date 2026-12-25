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

/// Phase 3B extension contract for Android AudioFocus, transient ducking, and
/// native network connectivity observation.
///
/// Implemented by [NativeSystemAudioController] and [NoopSystemAudioController],
/// and surfaced on any [SystemAudioController] via
/// [SystemAudioControllerPhase3BExtension] without breaking legacy test doubles.
abstract class AudioFocusSystemAudioController implements SystemAudioController {
  Future<bool> requestAudioFocus();
  Future<void> abandonAudioFocus();
  Future<AppNetworkState?> getNetworkState();
  void addNetworkStateListener(void Function(AppNetworkState state) listener);
  void removeNetworkStateListener(void Function(AppNetworkState state) listener);

  void registerAudioFocusCallbacks({
    void Function(bool permanent)? onInterruptionBegan,
    void Function(bool shouldResume)? onInterruptionEnded,
    void Function(bool ducking, double volumeScale)? onDuckingChanged,
  });

  void clearAudioFocusCallbacks();
}

extension SystemAudioControllerPhase3BExtension on SystemAudioController {
  Future<bool> requestAudioFocus() {
    final self = this;
    if (self is AudioFocusSystemAudioController) {
      return self.requestAudioFocus();
    }
    return Future<bool>.value(true);
  }

  Future<void> abandonAudioFocus() {
    final self = this;
    if (self is AudioFocusSystemAudioController) {
      return self.abandonAudioFocus();
    }
    return Future<void>.value();
  }

  Future<AppNetworkState?> getNetworkState() {
    final self = this;
    if (self is AudioFocusSystemAudioController) {
      return self.getNetworkState();
    }
    return Future<AppNetworkState?>.value(null);
  }

  void addNetworkStateListener(void Function(AppNetworkState state) listener) {
    final self = this;
    if (self is AudioFocusSystemAudioController) {
      self.addNetworkStateListener(listener);
    }
  }

  void removeNetworkStateListener(
    void Function(AppNetworkState state) listener,
  ) {
    final self = this;
    if (self is AudioFocusSystemAudioController) {
      self.removeNetworkStateListener(listener);
    }
  }

  void registerAudioFocusCallbacks({
    void Function(bool permanent)? onInterruptionBegan,
    void Function(bool shouldResume)? onInterruptionEnded,
    void Function(bool ducking, double volumeScale)? onDuckingChanged,
  }) {
    final self = this;
    if (self is AudioFocusSystemAudioController) {
      self.registerAudioFocusCallbacks(
        onInterruptionBegan: onInterruptionBegan,
        onInterruptionEnded: onInterruptionEnded,
        onDuckingChanged: onDuckingChanged,
      );
    }
  }

  void clearAudioFocusCallbacks() {
    final self = this;
    if (self is AudioFocusSystemAudioController) {
      self.clearAudioFocusCallbacks();
    }
  }
}

/// Native Android platform channel bridge (`MainActivity.kt`) providing:
/// - `AudioManager.STREAM_MUSIC` bidirectional volume sync
/// - Headphone / Bluetooth / USB DAC output route detection
/// - `ACTION_AUDIO_BECOMING_NOISY` auto-pause callback
/// - `AudioManager.requestAudioFocus` / `abandonAudioFocus` + transient ducking
/// - `ConnectivityManager.NetworkCallback` Wi-Fi / Cellular / Offline monitoring
class AndroidAudioNativeBridge {
  static const String channelName = 'dev.openmusic.openMusic/android_native';
  static const MethodChannel channel = MethodChannel(channelName);

  @visibleForTesting
  static bool? debugIsSupportedOverride;

  static bool _handlerRegistered = false;
  static VoidCallback? _onAudioInterruptionBegan;
  static void Function(bool permanent)? _onAudioInterruptionBeganWithPermanent;
  static void Function(bool shouldResume)? _onAudioInterruptionEnded;
  static VoidCallback? _onAudioRouteUnavailable;
  static void Function(bool ducking, double volumeScale)? _onAudioDuckingChanged;

  static final List<void Function(double volume)> _volumeListeners = [];
  static final List<void Function(AudioRouteInfo route, double? volume)>
      _routeListeners = [];
  static final List<void Function(AppNetworkState state)> _networkListeners = [];

  static bool get isSupported =>
      debugIsSupportedOverride ?? (!kIsWeb && Platform.isAndroid);

  @visibleForTesting
  static void resetForTesting() {
    _handlerRegistered = false;
    _onAudioInterruptionBegan = null;
    _onAudioInterruptionBeganWithPermanent = null;
    _onAudioInterruptionEnded = null;
    _onAudioRouteUnavailable = null;
    _onAudioDuckingChanged = null;
    _volumeListeners.clear();
    _routeListeners.clear();
    _networkListeners.clear();
    debugIsSupportedOverride = null;
    channel.setMethodCallHandler(null);
  }

  static void _ensureHandlerRegistered() {
    if (_handlerRegistered || !isSupported) return;
    _handlerRegistered = true;
    channel.setMethodCallHandler(_handleMethodCall);
  }

  @visibleForTesting
  static Future<dynamic> handleMethodCallForTesting(MethodCall call) =>
      _handleMethodCall(call);

  static Future<dynamic> _handleMethodCall(MethodCall call) async {
    switch (call.method) {
      case 'onAudioInterruptionBegan':
        final args = call.arguments;
        final permanent = args is Map && args['permanent'] == true;
        if (_onAudioInterruptionBeganWithPermanent != null) {
          _onAudioInterruptionBeganWithPermanent!(permanent);
        } else {
          _onAudioInterruptionBegan?.call();
        }
      case 'onAudioInterruptionEnded':
        final args = call.arguments;
        final shouldResume = args is Map && args['shouldResume'] == true;
        _onAudioInterruptionEnded?.call(shouldResume);
      case 'onAudioDuckingChanged':
        final args = call.arguments;
        final ducking = args is Map && args['ducking'] == true;
        final rawScale = args is Map ? args['volumeScale'] : null;
        final scale = rawScale is num
            ? rawScale.toDouble().clamp(0.0, 1.0)
            : (ducking ? 0.25 : 1.0);
        _onAudioDuckingChanged?.call(ducking, scale);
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
      case 'onNetworkStateChanged':
        final raw = call.arguments;
        final stateStr = raw is String
            ? raw
            : (raw is Map ? raw['state'] as String? : null);
        final parsed = AppNetworkState.tryFromId(stateStr);
        if (parsed != null) {
          for (final listener in List.of(_networkListeners)) {
            listener(parsed);
          }
        }
    }
    return null;
  }

  static Future<bool> requestAudioFocus() async {
    if (!isSupported) return true;
    _ensureHandlerRegistered();
    try {
      final granted = await channel.invokeMethod<bool>('requestAudioFocus');
      return granted ?? true;
    } on MissingPluginException {
      return true;
    }
  }

  static Future<void> abandonAudioFocus() async {
    if (!isSupported) return;
    _ensureHandlerRegistered();
    try {
      await channel.invokeMethod<void>('abandonAudioFocus');
    } on MissingPluginException {
      // Ignore in headless unit tests.
    }
  }

  static Future<AppNetworkState?> getNetworkState() async {
    if (!isSupported) return null;
    _ensureHandlerRegistered();
    try {
      final raw = await channel.invokeMethod<String>('getNetworkState');
      return AppNetworkState.tryFromId(raw);
    } on MissingPluginException {
      return null;
    }
  }

  static void addNetworkStateListener(
    void Function(AppNetworkState state) listener,
  ) {
    if (!_networkListeners.contains(listener)) {
      _networkListeners.add(listener);
    }
    _ensureHandlerRegistered();
  }

  static void removeNetworkStateListener(
    void Function(AppNetworkState state) listener,
  ) {
    _networkListeners.remove(listener);
  }

  static Future<double?> getSystemVolume() async {
    if (!isSupported) return null;
    _ensureHandlerRegistered();
    try {
      final raw = await channel.invokeMethod<num>('getSystemVolume');
      return raw?.toDouble().clamp(0.0, 1.0);
    } on MissingPluginException {
      return null;
    }
  }

  static Future<void> setSystemVolume(double volume) async {
    if (!isSupported) return;
    _ensureHandlerRegistered();
    try {
      await channel.invokeMethod<void>(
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
      final raw = await channel.invokeMethod<Object?>('getAudioRoute');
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
    VoidCallback? onInterruptionBegan,
    void Function(bool permanent)? onInterruptionBeganWithPermanent,
    void Function(bool shouldResume)? onInterruptionEnded,
    VoidCallback? onRouteUnavailable,
    void Function(bool ducking, double volumeScale)? onDuckingChanged,
  }) {
    if (onInterruptionBegan != null) {
      _onAudioInterruptionBegan = onInterruptionBegan;
    }
    if (onInterruptionBeganWithPermanent != null) {
      _onAudioInterruptionBeganWithPermanent = onInterruptionBeganWithPermanent;
    }
    if (onInterruptionEnded != null) {
      _onAudioInterruptionEnded = onInterruptionEnded;
    }
    if (onRouteUnavailable != null) {
      _onAudioRouteUnavailable = onRouteUnavailable;
    }
    if (onDuckingChanged != null) {
      _onAudioDuckingChanged = onDuckingChanged;
    }
    _ensureHandlerRegistered();
  }

  static void clearLifecycleCallbacks() {
    _onAudioInterruptionBegan = null;
    _onAudioInterruptionBeganWithPermanent = null;
    _onAudioInterruptionEnded = null;
    _onAudioRouteUnavailable = null;
    _onAudioDuckingChanged = null;
  }
}

/// Production [SystemAudioController] automatically targeting iOS, Android,
/// or desktop (no-op software volume mode).
class NativeSystemAudioController implements AudioFocusSystemAudioController {
  const NativeSystemAudioController({
    this.isIOSOverride,
    this.isAndroidOverride,
  });

  final bool? isIOSOverride;
  final bool? isAndroidOverride;

  bool get _isIOS => isIOSOverride ?? (!kIsWeb && Platform.isIOS);
  bool get _isAndroid => isAndroidOverride ?? (!kIsWeb && Platform.isAndroid);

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
  Future<bool> requestAudioFocus() async {
    if (_isAndroid) {
      return AndroidAudioNativeBridge.requestAudioFocus();
    }
    return true;
  }

  @override
  Future<void> abandonAudioFocus() async {
    if (_isAndroid) {
      await AndroidAudioNativeBridge.abandonAudioFocus();
    }
  }

  @override
  Future<AppNetworkState?> getNetworkState() async {
    if (_isIOS) {
      return IosNativeBridge.getNetworkState();
    }
    if (_isAndroid) {
      return AndroidAudioNativeBridge.getNetworkState();
    }
    return null;
  }

  @override
  void addNetworkStateListener(void Function(AppNetworkState state) listener) {
    if (_isIOS) {
      IosNativeBridge.addNetworkStateListener(listener);
    } else if (_isAndroid) {
      AndroidAudioNativeBridge.addNetworkStateListener(listener);
    }
  }

  @override
  void removeNetworkStateListener(
    void Function(AppNetworkState state) listener,
  ) {
    if (_isIOS) {
      IosNativeBridge.removeNetworkStateListener(listener);
    } else if (_isAndroid) {
      AndroidAudioNativeBridge.removeNetworkStateListener(listener);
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
        onInterruptionBegan: onInterruptionBegan,
        onInterruptionEnded: onInterruptionEnded,
        onRouteUnavailable: onRouteUnavailable,
      );
    }
  }

  @override
  void registerAudioFocusCallbacks({
    void Function(bool permanent)? onInterruptionBegan,
    void Function(bool shouldResume)? onInterruptionEnded,
    void Function(bool ducking, double volumeScale)? onDuckingChanged,
  }) {
    if (_isAndroid) {
      AndroidAudioNativeBridge.registerLifecycleCallbacks(
        onInterruptionBeganWithPermanent: onInterruptionBegan,
        onInterruptionEnded: onInterruptionEnded,
        onDuckingChanged: onDuckingChanged,
      );
    }
  }

  @override
  void clearAudioFocusCallbacks() {
    if (_isAndroid) {
      AndroidAudioNativeBridge.clearLifecycleCallbacks();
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
class NoopSystemAudioController implements AudioFocusSystemAudioController {
  const NoopSystemAudioController();

  @override
  bool get usesSystemVolume => false;

  @override
  bool get supportsRoutePicker => false;

  @override
  Future<void> configureAudioSession() async {}

  @override
  Future<bool> requestAudioFocus() async => true;

  @override
  Future<void> abandonAudioFocus() async {}

  @override
  Future<AppNetworkState?> getNetworkState() async => null;

  @override
  void addNetworkStateListener(void Function(AppNetworkState state) listener) {}

  @override
  void removeNetworkStateListener(
    void Function(AppNetworkState state) listener,
  ) {}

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
  void registerAudioFocusCallbacks({
    void Function(bool permanent)? onInterruptionBegan,
    void Function(bool shouldResume)? onInterruptionEnded,
    void Function(bool ducking, double volumeScale)? onDuckingChanged,
  }) {}

  @override
  void clearAudioFocusCallbacks() {}

  @override
  void clearLifecycleCallbacks() {}
}
