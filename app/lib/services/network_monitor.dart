import 'dart:async';

import '../models/music_models.dart';
import 'engine_client.dart';

/// Observes platform network connectivity (`Wi-Fi` / `Cellular` / `Offline`)
/// and synchronizes changes automatically to [OpenMusicEngineClient.updateNetworkState].
///
/// On Android, reads the initial state and subscribes to live changes emitted
/// by `MainActivity.kt` (`ConnectivityManager.NetworkCallback`) via
/// [SystemAudioController]. Desktop and unit tests can also supply an injectable
/// [stateStream] or push states via [reportNetworkState].
class NetworkStateMonitor {
  NetworkStateMonitor({
    required this.engine,
    this.stateStream,
    AppNetworkState initialState = AppNetworkState.wifi,
  }) : _currentState = initialState;

  final OpenMusicEngineClient engine;
  final Stream<AppNetworkState>? stateStream;

  AppNetworkState _currentState;
  AppNetworkState? _lastSyncedState;
  StreamSubscription<AppNetworkState>? _streamSub;
  bool _started = false;
  bool _disposed = false;

  AppNetworkState get currentState => _currentState;
  bool get isStarted => _started;

  /// Begins listening to native Android connectivity callbacks (and optional
  /// injected [stateStream]) and performs an immediate initial sync to Rust.
  Future<void> start() async {
    if (_started || _disposed) return;
    _started = true;

    engine.systemAudio.addNetworkStateListener(_handleNetworkChange);

    final stream = stateStream;
    if (stream != null) {
      _streamSub = stream.listen(_handleNetworkChange);
    }

    final nativeState = await engine.systemAudio.getNetworkState();
    if (_disposed) return;
    final resolved = nativeState ?? _currentState;
    await reportNetworkState(resolved, forceSync: true);
  }

  void _handleNetworkChange(AppNetworkState next) {
    if (_disposed) return;
    unawaited(reportNetworkState(next));
  }

  /// Reports a connectivity state change and forwards it to the engine.
  Future<void> reportNetworkState(
    AppNetworkState state, {
    bool forceSync = false,
  }) async {
    if (_disposed) return;
    _currentState = state;
    if (!forceSync && _lastSyncedState == state) return;
    _lastSyncedState = state;
    try {
      await engine.updateNetworkState(state);
    } catch (_) {
      // Ignore transient FFI errors during shutdown or headless testing.
    }
  }

  Future<void> dispose() async {
    if (_disposed) return;
    _disposed = true;
    engine.systemAudio.removeNetworkStateListener(_handleNetworkChange);
    await _streamSub?.cancel();
    _streamSub = null;
  }
}
