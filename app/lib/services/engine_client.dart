import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:path/path.dart' as p;
import 'package:path_provider/path_provider.dart';

import '../models/music_models.dart';
import '../src/rust/api.dart' as rust_api;
import '../src/rust/frb_generated.dart';
import 'oauth_bridge.dart';
import 'system_audio_bridge.dart';
import 'youtube_handoff.dart';

export 'system_audio_bridge.dart'
    show
        AndroidAudioNativeBridge,
        AudioFocusSystemAudioController,
        NativeSystemAudioController,
        NoopSystemAudioController,
        SystemAudioController,
        SystemAudioControllerPhase3BExtension;

export 'youtube_handoff.dart'
    show
        YouTubeHandoffChannel,
        YouTubeHandoffResult,
        YouTubeHandoffUrls,
        YouTubeMusicLauncher,
        YouTubePlaybackMode;

abstract class SecureTokenStore {
  Future<String?> read();
  Future<void> write(String value);
}

class RustVaultTokenStore implements SecureTokenStore {
  const RustVaultTokenStore();

  @override
  Future<String?> read() => rust_api.loadTokenVault();

  @override
  Future<void> write(String value) => rust_api.saveTokenVault(payload: value);
}

/// iOS Keychain-backed [SecureTokenStore] that persists encrypted cloud tokens
/// in Apple Keychain (`Security.framework`) and mirrors them to the Rust vault
/// so background 401 token refreshes inside Rust stay consistent across restarts.
class IosKeychainTokenStore implements SecureTokenStore {
  const IosKeychainTokenStore({
    this.account = 'open_music_cloud_tokens_v1',
    this.fallback = const RustVaultTokenStore(),
  });

  final String account;
  final SecureTokenStore fallback;

  @override
  Future<String?> read() async {
    String? keychainValue;
    try {
      keychainValue = await IosNativeBridge.keychainRead(account);
    } catch (_) {
      keychainValue = null;
    }

    String? vaultValue;
    try {
      vaultValue = await fallback.read();
    } catch (_) {
      vaultValue = null;
    }

    // Prefer the Rust vault when non-empty because Rust auto-persists 401
    // refreshed tokens directly into it; sync any fresher vault payload back
    // into iOS Keychain.
    if (vaultValue != null && vaultValue.isNotEmpty) {
      if (vaultValue != keychainValue) {
        try {
          await IosNativeBridge.keychainWrite(account, vaultValue);
        } catch (_) {}
      }
      return vaultValue;
    }

    // Fall back to iOS Keychain (e.g. if app support files were cleared) and
    // restore the local vault.
    if (keychainValue != null && keychainValue.isNotEmpty) {
      try {
        await fallback.write(keychainValue);
      } catch (_) {}
      return keychainValue;
    }
    return null;
  }

  @override
  Future<void> write(String value) async {
    try {
      await IosNativeBridge.keychainWrite(account, value);
    } catch (_) {
      // Keep vault fallback operational if Keychain is unavailable in tests.
    }
    await fallback.write(value);
  }
}

class InMemorySecureTokenStore implements SecureTokenStore {
  String? _value;

  @override
  Future<String?> read() async => _value;

  @override
  Future<void> write(String value) async {
    _value = value;
  }
}

/// Client interface matching `crates/ffi-bridge::OpenMusicApp`.
///
/// Production uses [RustFfiEngineClient]; widget & unit tests use
/// [InMemoryEngineClient] without requiring native audio/DLL binaries.
abstract class OpenMusicEngineClient extends ChangeNotifier {
  List<MusicSource> get sources;
  List<MusicTrack> get tracks;
  List<MusicPlaylist> get playlists;
  List<MusicTrack> playlistTracks(String playlistId);
  PlaybackSnapshot get playback;
  ScanProgressModel? get activeScan;
  bool get isYouTubeEnabled;
  bool get isInitialized;
  YouTubePlaybackMode get youtubePlaybackMode;
  SystemAudioController get systemAudio;
  bool get supportsAudioRoutePicker => systemAudio.supportsRoutePicker;
  Future<bool> showAudioRoutePicker() => systemAudio.showAudioRoutePicker();
  Future<void> refreshSystemAudioState();
  String? artworkPathForHash(String? hash);
  bool isYouTubeTrack(MusicTrack? track);
  Future<void> setYouTubePlaybackMode(YouTubePlaybackMode mode);
  Future<YouTubeHandoffResult> openYouTubeTrackInApp(
    MusicTrack track, {
    String? playlistExternalId,
  });
  Future<YouTubeHandoffResult> openYouTubePlaylistInApp(
    MusicPlaylist playlist,
  );

  List<MusicTrack> searchTracks(String query);
  Future<List<MusicTrack>> searchTracksAsync(String query, {int limit = 200});
  Future<void> refreshAll();
  Future<void> addLocalSource(String name, String rootPath);
  Future<void> addWebDavSource(
    String name,
    String baseUrl, {
    String? username,
    String? password,
  });
  Future<CloudOAuthStart> startCloudOAuth({
    required SourceKind kind,
    required String name,
    required String clientId,
    required String redirectUri,
    String? rootPath,
  });
  Future<void> completeCloudOAuth({
    required String sessionId,
    required String returnedState,
    required String code,
  });
  Future<void> addS3Source({
    required String name,
    required String endpoint,
    required String region,
    required String bucket,
    String? prefix,
    required String accessKeyId,
    required String secretAccessKey,
    bool pathStyle = true,
  });
  Future<void> deleteSource(String sourceId);
  Future<ScanProgressModel> scanSource(String sourceId);

  Future<MusicPlaylist> createPlaylist(String name, {String? description});
  Future<MusicPlaylist> updatePlaylist(
    String playlistId, {
    required String name,
    String? description,
  });
  Future<void> deletePlaylist(String playlistId);
  Future<List<MusicTrack>> loadPlaylistTracks(String playlistId);
  Future<void> addTrackToPlaylist(String playlistId, String trackId);
  Future<int> addTracksToPlaylist(String playlistId, List<String> trackIds);
  Future<void> removeTrackFromPlaylist(String playlistId, int position);
  Future<int> removeTracksFromPlaylist(String playlistId, List<int> positions);
  Future<void> reorderPlaylistTracks(String playlistId, List<String> trackIds);
  Future<MusicPlaylist> importYouTubePlaylist(String urlOrId, {String? name});

  Future<void> playTrack(
    MusicTrack track, {
    List<MusicTrack>? queue,
    String? playlistExternalId,
    PlaybackContext? playbackContext,
  });
  Future<void> setQueue(List<MusicTrack> queueTracks, {int? startIndex});
  Future<void> playNext(MusicTrack track);
  Future<void> enqueueTrack(MusicTrack track);
  Future<void> enqueueTracks(List<MusicTrack> tracks);
  Future<void> removeFromQueue(int index);
  Future<void> clearQueue();
  Future<void> reorderQueue(int oldIndex, int newIndex);
  Future<void> jumpToQueueIndex(int index);
  Future<void> setPlaybackMode({bool? shuffle, QueueRepeatMode? repeatMode});
  Future<void> setPlaybackContext(PlaybackContext context);
  Future<void> persistSessionNow();

  Future<void> setReplayGainConfig(ReplayGainConfig config);
  Future<void> setEqualizerConfig(EqualizerConfig config);
  Future<void> selectEqPreset(String presetId);
  Future<void> saveCustomEqPreset({
    required String id,
    required String name,
    required double preampDb,
    required List<double> bandsDb,
  });
  Future<void> deleteCustomEqPreset(String id);
  Future<void> setPlaybackSpeed(double speed);
  Future<void> setPlaybackSpeedScope(bool perTrack);
  Future<void> setHighQualityResampler(bool enabled);

  Future<void> togglePlayPause();
  Future<void> pause();
  Future<void> resume();
  Future<void> stop();
  Future<void> nextTrack();
  Future<void> previousTrack();
  Future<void> seekMs(int positionMs);
  Future<void> setVolume(double volume);

  // Phase 3B: Ducking, Offline Cache, Adaptive Network Policy & Backup/Restore
  double get duckingGain;
  bool get isDucked => duckingGain < 0.999;
  CacheStatsModel get cacheStats;
  Set<String> get pinnedTrackIds;
  NetworkPolicySnapshotModel get networkPolicy;
  String? get dataDir;

  Future<void> setDuckingGain(double scale);

  Future<CacheStatsModel> refreshCacheStats();
  Future<CacheStatsModel> setCacheQuotaBytes(int bytes);
  Future<CacheStatsModel> clearUnpinnedCache();
  Future<CacheStatsModel> pinTrack(String trackId);
  Future<CacheStatsModel> unpinTrack(String trackId);
  Future<CacheStatsModel> pinTracks(List<String> trackIds);
  Future<CacheStatsModel> unpinTracks(List<String> trackIds);
  Future<List<String>> listPinnedTrackIds();

  Future<NetworkPolicySnapshotModel> refreshNetworkPolicy();
  Future<NetworkPolicySnapshotModel> updateNetworkState(AppNetworkState state);
  Future<NetworkPolicySnapshotModel> setStreamingQualityPolicy(
    StreamingQualityPolicyModel policy,
  );

  Future<String> exportAppBackupJson();
  Future<BackupImportSummaryModel> importAppBackupJson(String payload);
  Future<String> backupConfigToWebdav({
    required String sourceId,
    required String remotePath,
  });
  Future<BackupImportSummaryModel> restoreConfigFromWebdav({
    required String sourceId,
    required String remotePath,
  });
}

// ============================================================================
// Production Rust FFI Client (flutter_rust_bridge v2)
// ============================================================================

class RustFfiEngineClient extends OpenMusicEngineClient {
  RustFfiEngineClient._(
    this._dataDir, {
    SecureTokenStore? tokenStore,
    YouTubeMusicLauncher? youtubeLauncher,
    SystemAudioController? systemAudio,
  })  : _tokenStore = tokenStore ?? defaultTokenStore(),
        _youtubeLauncher = youtubeLauncher ?? YouTubeMusicLauncher(),
        _systemAudio = systemAudio ?? const NativeSystemAudioController();

  static bool _rustLibInitialized = false;

  static SecureTokenStore defaultTokenStore() {
    if (!kIsWeb && Platform.isIOS) {
      return const IosKeychainTokenStore();
    }
    return const RustVaultTokenStore();
  }

  final String _dataDir;
  final SecureTokenStore _tokenStore;
  final YouTubeMusicLauncher _youtubeLauncher;
  final SystemAudioController _systemAudio;
  final List<MusicSource> _sources = [];
  final List<MusicTrack> _tracks = [];
  final List<MusicPlaylist> _playlists = [];
  final Map<String, List<MusicTrack>> _playlistTracks = {};
  final Map<String, String> _artworkPaths = {};

  PlaybackSnapshot _playback = const PlaybackSnapshot();
  ScanProgressModel? _activeScan;
  bool _isYouTubeEnabled = false;
  bool _initialized = false;
  YouTubePlaybackMode _youtubePlaybackMode =
      YouTubePlaybackMode.handoffToYouTubeMusic;
  double _desktopVolumePref = 1.0;
  double _duckingGain = 1.0;
  CacheStatsModel _cacheStats = const CacheStatsModel();
  Set<String> _pinnedTrackIds = <String>{};
  NetworkPolicySnapshotModel _networkPolicy =
      const NetworkPolicySnapshotModel();
  String? _pendingColdStartResumeTrackId;
  int _pendingColdStartResumeMs = 0;
  Timer? _prefsSaveTimer;
  Timer? _eqDebounceTimer;
  Timer? _speedDebounceTimer;
  int _eqUpdateSeq = 0;
  int _speedUpdateSeq = 0;
  StreamSubscription<rust_api.PlaybackEventDto>? _playbackSub;

  static ExternalLibrary? defaultExternalLibrary() {
    if (kIsWeb) return null;
    if (Platform.isWindows) {
      return ExternalLibrary.open('ffi_bridge.dll');
    }
    if (Platform.isIOS) {
      return ExternalLibrary.process(iKnowHowToUseIt: true);
    }
    if (Platform.isMacOS) {
      return ExternalLibrary.open('libffi_bridge.dylib');
    }
    if (Platform.isAndroid || Platform.isLinux) {
      return ExternalLibrary.open('libffi_bridge.so');
    }
    return null;
  }

  static Future<RustFfiEngineClient> create({
    String? dataDir,
    ExternalLibrary? externalLibrary,
    SecureTokenStore? tokenStore,
    YouTubeMusicLauncher? youtubeLauncher,
    SystemAudioController? systemAudio,
  }) async {
    if (!_rustLibInitialized) {
      final lib = externalLibrary ?? defaultExternalLibrary();
      await RustLib.init(externalLibrary: lib);
      _rustLibInitialized = true;
    }

    final resolvedDir = dataDir ??
        p.join((await getApplicationSupportDirectory()).path, 'open_music');
    final client = RustFfiEngineClient._(
      resolvedDir,
      tokenStore: tokenStore,
      youtubeLauncher: youtubeLauncher,
      systemAudio: systemAudio,
    );
    await rust_api.initApp(dataDir: resolvedDir);
    await client._loadUiPrefs();
    await client._initAudioVolumeAndRoute();
    client._isYouTubeEnabled = rust_api.isYoutubeEnabled();
    await client._hydrateTokensFromStorage();
    await client._subscribePlaybackStream();
    await client.refreshAll();
    await client._hydrateDspAndSession();
    client._initialized = true;
    client.notifyListeners();
    return client;
  }

  Future<void> _hydrateDspAndSession() async {
    try {
      final dspSnap = await rust_api.getAudioDspSnapshot();
      _applyDspSnapshot(dspSnap);
    } catch (_) {
      // Keep default DSP snapshot if backend is uninitialized or unavailable.
    }
    try {
      final restored = await rust_api.restorePlaybackSession();
      if (restored != null) {
        final restoredQueue = _mapQueue(restored.queue);
        final restoredCtx = _mapContext(restored.context) ??
            _mapContext(restored.queue.context);
        final restoredTrack = restored.currentTrack != null
            ? _mapTrack(restored.currentTrack!)
            : null;
        final posMs = restored.positionMs.toInt();
        _playback = _playback.copyWith(
          queue: restoredQueue,
          context: restoredCtx,
          clearContext: restoredCtx == null,
          playbackSpeed: restored.speed.clamp(0.5, 2.0),
          currentTrack: restoredTrack,
          clearCurrentTrack: restoredTrack == null,
          state: restoredTrack != null
              ? PlaybackState.paused
              : PlaybackState.idle,
          positionMs: posMs,
          durationMs: restoredTrack?.durationMs ?? _playback.durationMs,
        );
        if (restoredTrack != null) {
          _pendingColdStartResumeTrackId = restoredTrack.id;
          _pendingColdStartResumeMs = posMs;
        }
      }
    } catch (_) {
      // Ignore cold-start restore errors and leave clean idle state.
    }
    try {
      await refreshCacheStats();
    } catch (_) {
      // Keep default cache stats if backend cache store is not initialized yet.
    }
    try {
      await refreshNetworkPolicy();
    } catch (_) {
      // Keep default network policy if backend is unavailable.
    }
  }

  void _applyDspSnapshot(rust_api.AudioDspSnapshotDto snap) {
    final mappedPresets = snap.presets
        .map(
          (p) => EqPreset(
            id: p.id,
            name: p.name,
            preampDb: p.preampDb,
            bandsDb: p.bandsDb.toList(),
            isBuiltin: p.isBuiltin,
          ),
        )
        .toList();
    _playback = _playback.copyWith(
      playbackSpeed: snap.speed.clamp(0.5, 2.0),
      dsp: AudioDspState(
        replayGain: ReplayGainConfig(
          mode: _mapReplayGainMode(snap.replayGain.mode),
          preampDb: snap.replayGain.preampDb,
          fallbackPreampDb: snap.replayGain.fallbackPreampDb,
          preventClipping: snap.replayGain.preventClipping,
        ),
        equalizer: EqualizerConfig(
          enabled: snap.equalizer.enabled,
          preampDb: snap.equalizer.preampDb,
          bandsDb: snap.equalizer.bandsDb.toList(),
          balance: snap.equalizer.balance,
        ),
        highQualityResampler: snap.options.highQualityResampler,
        gapless: snap.options.gapless,
        crossfadeMs: snap.options.crossfadeMs,
        speedPerTrack: snap.speedPerTrack,
        activePresetId: snap.activePresetId,
        presets: mappedPresets.isEmpty ? EqPreset.builtins : mappedPresets,
      ),
    );
  }

  void _clearColdStartResume() {
    _pendingColdStartResumeTrackId = null;
    _pendingColdStartResumeMs = 0;
  }

  void _handleSystemVolumeChanged(double volume) {
    final clamped = volume.clamp(0.0, 1.0);
    if ((_playback.volume - clamped).abs() < 0.001 &&
        _playback.usesSystemVolume) {
      return;
    }
    _playback = _playback.copyWith(
      volume: clamped,
      usesSystemVolume: true,
    );
    notifyListeners();
  }

  void _handleAudioRouteChanged(AudioRouteInfo route, double? volume) {
    _playback = _playback.copyWith(
      audioRoute: route,
      volume: volume?.clamp(0.0, 1.0) ?? _playback.volume,
      usesSystemVolume: _systemAudio.usesSystemVolume,
    );
    notifyListeners();
  }

  Future<void> _initAudioVolumeAndRoute() async {
    if (_systemAudio.usesSystemVolume) {
      await _systemAudio.configureAudioSession();
      _systemAudio.addVolumeListener(_handleSystemVolumeChanged);
      _systemAudio.addRouteListener(_handleAudioRouteChanged);
      // Plan A (Mobile): Keep Rust PCM output at 1.0 unity gain so hardware/AirPods
      // DAC volume is the sole attenuator (lossless path, no double attenuation).
      await rust_api.sendAudioCommand(
        cmd: const rust_api.AudioCommandDto.setVolume(volume: 1.0),
      );
      await refreshSystemAudioState();
    } else {
      final initialVol = _desktopVolumePref.clamp(0.0, 1.0);
      _playback = _playback.copyWith(
        volume: initialVol,
        usesSystemVolume: false,
      );
      await rust_api.sendAudioCommand(
        cmd: rust_api.AudioCommandDto.setVolume(volume: initialVol),
      );
    }
  }

  @override
  Future<void> refreshSystemAudioState() async {
    if (!_systemAudio.usesSystemVolume) return;
    final sysVol = await _systemAudio.getSystemVolume();
    final route = await _systemAudio.getAudioRoute();
    await rust_api.sendAudioCommand(
      cmd: rust_api.AudioCommandDto.setVolume(volume: 1.0 * _duckingGain),
    );
    _playback = _playback.copyWith(
      usesSystemVolume: true,
      volume: sysVol ?? _playback.volume,
      audioRoute: route ?? _playback.audioRoute,
    );
    notifyListeners();
  }

  Future<void> _subscribePlaybackStream() async {
    await _playbackSub?.cancel();
    _playbackSub = rust_api.subscribePlayback().listen(
      _handlePlaybackEvent,
      onError: (Object err) {
        _playback = _playback.copyWith(
          state: PlaybackState.error,
          lastError: err.toString(),
        );
        notifyListeners();
      },
    );
  }

  void _handlePlaybackEvent(rust_api.PlaybackEventDto event) {
    event.when(
      stateChanged: (state) {
        final mapped = _mapPlaybackState(state);
        _playback = _playback.copyWith(
          state: mapped,
          clearError: state != rust_api.PlaybackStateDto.error,
          clearHandoffNotice: mapped == PlaybackState.playing ||
              mapped == PlaybackState.buffering ||
              mapped == PlaybackState.stopped,
        );
        notifyListeners();
      },
      positionUpdated: (positionMs, durationMs, bufferedBytes, totalBytes) {
        _playback = _playback.copyWith(
          positionMs: positionMs.toInt(),
          durationMs: durationMs?.toInt() ?? _playback.durationMs,
          bufferedBytes: bufferedBytes.toInt(),
          totalBytes: totalBytes?.toInt(),
        );
        notifyListeners();
      },
      trackChanged: (meta) {
        if (meta == null) {
          _playback = _playback.copyWith(
            clearCurrentTrack: true,
            clearHandoffNotice: true,
          );
        } else {
          final existing = _findTrackById(meta.trackId);
          final resolved = existing ??
              MusicTrack(
                id: meta.trackId,
                sourceId: '',
                title: meta.title,
                artist: meta.artist,
                album: meta.album,
                durationMs: meta.durationMs?.toInt(),
                codec: meta.extensionHint?.toUpperCase(),
              );
          _playback = _playback.copyWith(
            currentTrack: resolved,
            positionMs: 0,
            durationMs:
                meta.durationMs?.toInt() ?? resolved.durationMs ?? 0,
            clearError: true,
            clearHandoffNotice: !isYouTubeTrack(resolved),
          );
        }
        notifyListeners();
      },
      trackFinished: (_) {
        // Single-owner queue lives in Rust: Rust automatically advances and
        // emits TrackChanged + QueueUpdated without Flutter triggering nextTrack().
      },
      queueUpdated: (queue) {
        final ctx = _mapContext(queue.context);
        _playback = _playback.copyWith(
          queue: _mapQueue(queue),
          context: ctx,
          clearContext: ctx == null,
        );
        notifyListeners();
      },
      speedChanged: (speed) {
        _playback = _playback.copyWith(playbackSpeed: speed.clamp(0.5, 2.0));
        notifyListeners();
      },
      notice: (code, message) {
        _playback = _playback.copyWith(handoffNotice: message);
        notifyListeners();
      },
      error: (message) {
        _playback = _playback.copyWith(
          state: PlaybackState.error,
          lastError: formatPlaybackError(
            message,
            isYouTube: isYouTubeTrack(_playback.currentTrack),
          ),
          clearHandoffNotice: true,
        );
        notifyListeners();
      },
    );
  }

  @override
  bool isYouTubeTrack(MusicTrack? track) {
    if (track == null) return false;
    for (final src in _sources) {
      if (src.id == track.sourceId) {
        return src.kind == SourceKind.youtube;
      }
    }
    return false;
  }

  String? _resolvePlaylistExternalIdForTrack(
    MusicTrack track, {
    String? explicitPlaylistExternalId,
  }) {
    final explicit = YouTubeHandoffUrls.normalizePlaylistId(
      explicitPlaylistExternalId,
    );
    if (explicit != null) return explicit;

    for (final pl in _playlists) {
      final extId = YouTubeHandoffUrls.normalizePlaylistId(pl.externalId);
      if (extId == null) continue;
      final cachedTracks = _playlistTracks[pl.id];
      if (cachedTracks != null && cachedTracks.any((t) => t.id == track.id)) {
        return extId;
      }
    }
    for (final pl in _playlists) {
      if (pl.sourceId == track.sourceId) {
        final extId = YouTubeHandoffUrls.normalizePlaylistId(pl.externalId);
        if (extId != null) return extId;
      }
    }
    return null;
  }

  File get _uiPrefsFile => File(p.join(_dataDir, 'ui_prefs.json'));

  Future<void> _loadUiPrefs() async {
    try {
      final file = _uiPrefsFile;
      if (!await file.exists()) return;
      final raw = await file.readAsString();
      final decoded = jsonDecode(raw);
      if (decoded is Map<String, dynamic>) {
        _youtubePlaybackMode = YouTubePlaybackMode.fromId(
          decoded['youtube_playback_mode'] as String?,
        );
        final rawVol = decoded['desktop_volume'];
        if (rawVol is num) {
          _desktopVolumePref = rawVol.toDouble().clamp(0.0, 1.0);
        }
      }
    } catch (_) {
      // Keep safe default when preference file is absent or unreadable.
    }
  }

  Future<void> _saveUiPrefs() async {
    try {
      final file = _uiPrefsFile;
      await file.parent.create(recursive: true);
      await file.writeAsString(
        jsonEncode({
          'youtube_playback_mode': _youtubePlaybackMode.id,
          'desktop_volume': _desktopVolumePref,
        }),
      );
    } catch (_) {
      // Ignore non-fatal preference persistence failures.
    }
  }

  void _scheduleSaveUiPrefs() {
    _prefsSaveTimer?.cancel();
    _prefsSaveTimer = Timer(const Duration(milliseconds: 250), () {
      unawaited(_saveUiPrefs());
    });
  }

  static String formatPlaybackError(String raw, {required bool isYouTube}) {
    final lower = raw.toLowerCase();
    if (isYouTube &&
        (lower.contains('403') ||
            lower.contains('forbidden') ||
            lower.contains('login_required') ||
            lower.contains('authentication failed'))) {
      return 'YouTube 限制了该曲目直连音频流 (HTTP 403)，无法在 App 内直接播放；可点击“在 YouTube Music 中打开”使用本机 Premium 播放。';
    }
    return raw;
  }

  MusicTrack? _findTrackById(String id) {
    for (final t in _tracks) {
      if (t.id == id) return t;
    }
    for (final t in _playback.queue.tracks) {
      if (t.id == id) return t;
    }
    return null;
  }

  Future<void> _hydrateTokensFromStorage() async {
    try {
      final raw = await _tokenStore.read();
      if (raw == null || raw.isEmpty) return;
      final list = (jsonDecode(raw) as List<dynamic>)
          .cast<Map<String, dynamic>>()
          .map(
            (item) => rust_api.TokenHydrationEntryDto(
              sourceId: item['source_id'] as String,
              tokenJson: item['token_json'] as String,
            ),
          )
          .toList();
      if (list.isNotEmpty) {
        await rust_api.hydrateSourceTokens(entries: list);
      }
    } catch (_) {
      // Secure token store may be unavailable in headless environments.
    }
  }

  Future<void> _persistTokensToStorage() async {
    try {
      final exported = await rust_api.exportSourceTokens();
      final payload = exported
          .map(
            (e) => {'source_id': e.sourceId, 'token_json': e.tokenJson},
          )
          .toList();
      await _tokenStore.write(jsonEncode(payload));
    } catch (_) {
      // Ignore secure token store unavailability on headless targets.
    }
  }

  @override
  List<MusicSource> get sources => List.unmodifiable(_sources);

  @override
  List<MusicTrack> get tracks => List.unmodifiable(_tracks);

  @override
  List<MusicPlaylist> get playlists => List.unmodifiable(_playlists);

  @override
  List<MusicTrack> playlistTracks(String playlistId) =>
      List.unmodifiable(_playlistTracks[playlistId] ?? const []);

  @override
  PlaybackSnapshot get playback => _playback;

  @override
  ScanProgressModel? get activeScan => _activeScan;

  @override
  bool get isYouTubeEnabled => _isYouTubeEnabled;

  @override
  bool get isInitialized => _initialized;

  @override
  YouTubePlaybackMode get youtubePlaybackMode => _youtubePlaybackMode;

  @override
  SystemAudioController get systemAudio => _systemAudio;

  @override
  Future<void> setYouTubePlaybackMode(YouTubePlaybackMode mode) async {
    if (_youtubePlaybackMode == mode) return;
    _youtubePlaybackMode = mode;
    notifyListeners();
    await _saveUiPrefs();
  }

  Future<void> _pauseLocalAudioForHandoff() async {
    if (_playback.state == PlaybackState.playing ||
        _playback.state == PlaybackState.buffering) {
      try {
        await pause();
      } catch (_) {}
    }
  }

  @override
  Future<YouTubeHandoffResult> openYouTubeTrackInApp(
    MusicTrack track, {
    String? playlistExternalId,
  }) async {
    await _pauseLocalAudioForHandoff();
    final resolvedPlaylistId = _resolvePlaylistExternalIdForTrack(
      track,
      explicitPlaylistExternalId: playlistExternalId,
    );
    final result = await _youtubeLauncher.openTrack(
      videoId: track.remoteKey,
      playlistId: resolvedPlaylistId,
    );
    if (result.launched) {
      _playback = _playback.copyWith(
        state: PlaybackState.paused,
        currentTrack: track,
        positionMs: 0,
        durationMs: track.durationMs ?? 0,
        clearError: true,
        handoffNotice: result.userNotice,
      );
    } else {
      _playback = _playback.copyWith(
        state: PlaybackState.error,
        currentTrack: track,
        lastError: result.userNotice,
        clearHandoffNotice: true,
      );
    }
    notifyListeners();
    return result;
  }

  @override
  Future<YouTubeHandoffResult> openYouTubePlaylistInApp(
    MusicPlaylist playlist,
  ) async {
    final extId = playlist.externalId;
    if (extId == null || extId.trim().isEmpty) {
      return const YouTubeHandoffResult.failure('该歌单不是 YouTube 歌单');
    }
    await _pauseLocalAudioForHandoff();
    final result = await _youtubeLauncher.openPlaylist(extId);
    final plTracks = playlistTracks(playlist.id);
    if (result.launched) {
      _playback = _playback.copyWith(
        state: PlaybackState.paused,
        currentTrack: plTracks.isNotEmpty ? plTracks.first : _playback.currentTrack,
        positionMs: 0,
        durationMs: plTracks.isNotEmpty
            ? (plTracks.first.durationMs ?? 0)
            : _playback.durationMs,
        clearError: true,
        handoffNotice: '${result.userNotice}（${playlist.name}）',
      );
    } else {
      _playback = _playback.copyWith(
        state: PlaybackState.error,
        lastError: result.userNotice,
        clearHandoffNotice: true,
      );
    }
    notifyListeners();
    return result;
  }

  @override
  String? artworkPathForHash(String? hash) {
    if (hash == null || hash.isEmpty) return null;
    final cached = _artworkPaths[hash];
    if (cached != null) return cached;
    unawaited(_resolveArtworkAsync(hash));
    return null;
  }

  Future<void> _resolveArtworkAsync(String hash) async {
    final path = await rust_api.artworkFilePath(artworkHash: hash);
    if (path != null && path.isNotEmpty && _artworkPaths[hash] != path) {
      _artworkPaths[hash] = path;
      notifyListeners();
    }
  }

  @override
  List<MusicTrack> searchTracks(String query) {
    final q = query.trim().toLowerCase();
    if (q.isEmpty) return tracks;
    return _tracks.where((t) {
      return t.title.toLowerCase().contains(q) ||
          (t.artist?.toLowerCase().contains(q) ?? false) ||
          (t.album?.toLowerCase().contains(q) ?? false) ||
          (t.genre?.toLowerCase().contains(q) ?? false);
    }).toList();
  }

  @override
  Future<List<MusicTrack>> searchTracksAsync(
    String query, {
    int limit = 200,
  }) async {
    final trimmed = query.trim();
    if (trimmed.isEmpty) {
      return tracks;
    }
    final dtos = await rust_api.searchTracks(query: trimmed, limit: limit);
    final results = dtos.map(_mapTrack).toList();
    final seenHashes = <String>{};
    for (final track in results) {
      final hash = track.artworkHash;
      if (hash != null &&
          hash.isNotEmpty &&
          !_artworkPaths.containsKey(hash) &&
          seenHashes.add(hash)) {
        unawaited(_resolveArtworkAsync(hash));
      }
    }
    return results;
  }

  static const int _trackPageSize = 2000;

  @override
  Future<void> refreshAll() async {
    final srcs = await rust_api.listSources();
    final allTracks = <MusicTrack>[];
    var offset = 0;
    while (true) {
      final page = await rust_api.listTracks(
        limit: _trackPageSize,
        offset: offset,
      );
      if (page.isEmpty) break;
      allTracks.addAll(page.map(_mapTrack));
      if (page.length < _trackPageSize) break;
      offset += page.length;
    }
    final pls = await rust_api.listPlaylists();
    final queue = await rust_api.getQueueSnapshot();

    _sources
      ..clear()
      ..addAll(srcs.map(_mapSource));
    _tracks
      ..clear()
      ..addAll(allTracks);
    _playlists
      ..clear()
      ..addAll(pls.map(_mapPlaylist));
    final ctx = _mapContext(queue.context);
    _playback = _playback.copyWith(
      queue: _mapQueue(queue),
      context: ctx,
      clearContext: ctx == null,
    );
    notifyListeners();
  }

  @override
  Future<void> addLocalSource(String name, String rootPath) async {
    final src = await rust_api.addLocalSource(name: name, rootPath: rootPath);
    await refreshAll();
    await scanSource(src.id);
  }

  @override
  Future<void> addWebDavSource(
    String name,
    String baseUrl, {
    String? username,
    String? password,
  }) async {
    final src = await rust_api.addWebdavSource(
      name: name,
      baseUrl: baseUrl,
      username: username,
      password: password,
    );
    await refreshAll();
    await scanSource(src.id);
  }

  @override
  Future<CloudOAuthStart> startCloudOAuth({
    required SourceKind kind,
    required String name,
    required String clientId,
    required String redirectUri,
    String? rootPath,
  }) async {
    final res = await rust_api.startCloudOauth(
      kind: _toSourceKindDto(kind),
      name: name,
      clientId: clientId,
      redirectUri: redirectUri,
      rootPath: rootPath,
    );
    return CloudOAuthStart(
      sessionId: res.sessionId,
      authorizeUrl: res.authorizeUrl,
      state: res.state,
    );
  }

  @override
  Future<void> completeCloudOAuth({
    required String sessionId,
    required String returnedState,
    required String code,
  }) async {
    await rust_api.completeCloudOauth(
      sessionId: sessionId,
      returnedState: returnedState,
      code: code,
    );
    await _persistTokensToStorage();
    await refreshAll();
  }

  @override
  Future<void> addS3Source({
    required String name,
    required String endpoint,
    required String region,
    required String bucket,
    String? prefix,
    required String accessKeyId,
    required String secretAccessKey,
    bool pathStyle = true,
  }) async {
    await rust_api.addS3Source(
      name: name,
      endpoint: endpoint,
      region: region,
      bucket: bucket,
      prefix: prefix,
      accessKeyId: accessKeyId,
      secretAccessKey: secretAccessKey,
      pathStyle: pathStyle,
    );
    await _persistTokensToStorage();
    await refreshAll();
  }

  @override
  Future<void> deleteSource(String sourceId) async {
    await rust_api.deleteSource(sourceId: sourceId);
    await _persistTokensToStorage();
    await refreshAll();
  }

  @override
  Future<ScanProgressModel> scanSource(String sourceId) async {
    ScanProgressModel latest = ScanProgressModel(sourceId: sourceId);
    _activeScan = latest;
    notifyListeners();

    await for (final dto in rust_api.scanSource(sourceId: sourceId)) {
      latest = ScanProgressModel(
        sourceId: dto.sourceId,
        scannedFiles: dto.scannedFiles.toInt(),
        updatedTracks: dto.updatedTracks.toInt(),
        skippedFiles: dto.skippedFiles.toInt(),
        failedFiles: dto.failedFiles.toInt(),
        currentPath: dto.currentPath,
        isDone: dto.isDone,
      );
      _activeScan = latest;
      notifyListeners();
    }

    _activeScan = latest;
    if (latest.updatedTracks > 0) {
      await refreshAll();
    } else {
      final srcs = await rust_api.listSources();
      _sources
        ..clear()
        ..addAll(srcs.map(_mapSource));
      notifyListeners();
    }
    return latest;
  }

  @override
  Future<MusicPlaylist> createPlaylist(String name, {String? description}) async {
    final dto = await rust_api.createPlaylist(name: name, description: description);
    await refreshAll();
    return _mapPlaylist(dto);
  }

  @override
  Future<void> deletePlaylist(String playlistId) async {
    await rust_api.deletePlaylist(playlistId: playlistId);
    _playlistTracks.remove(playlistId);
    await refreshAll();
  }

  @override
  Future<MusicPlaylist> updatePlaylist(
    String playlistId, {
    required String name,
    String? description,
  }) async {
    final dto = await rust_api.updatePlaylist(
      playlistId: playlistId,
      name: name,
      description: description,
    );
    await refreshAll();
    return _mapPlaylist(dto);
  }

  @override
  Future<List<MusicTrack>> loadPlaylistTracks(String playlistId) async {
    final dtos = await rust_api.listPlaylistTracks(playlistId: playlistId);
    final mapped = dtos.map(_mapTrack).toList();
    _playlistTracks[playlistId] = mapped;
    notifyListeners();
    return mapped;
  }

  @override
  Future<void> addTrackToPlaylist(String playlistId, String trackId) async {
    await rust_api.addTrackToPlaylist(playlistId: playlistId, trackId: trackId);
    await loadPlaylistTracks(playlistId);
  }

  @override
  Future<int> addTracksToPlaylist(
    String playlistId,
    List<String> trackIds,
  ) async {
    if (trackIds.isEmpty) return 0;
    final added = await rust_api.addTracksToPlaylist(
      playlistId: playlistId,
      trackIds: trackIds,
    );
    await loadPlaylistTracks(playlistId);
    return added;
  }

  @override
  Future<void> removeTrackFromPlaylist(String playlistId, int position) async {
    await rust_api.removeTrackFromPlaylist(
      playlistId: playlistId,
      position: position,
    );
    await loadPlaylistTracks(playlistId);
  }

  @override
  Future<int> removeTracksFromPlaylist(
    String playlistId,
    List<int> positions,
  ) async {
    if (positions.isEmpty) return 0;
    final removed = await rust_api.removeTracksFromPlaylist(
      playlistId: playlistId,
      positions: Int64List.fromList(positions),
    );
    await loadPlaylistTracks(playlistId);
    return removed;
  }

  @override
  Future<void> reorderPlaylistTracks(
    String playlistId,
    List<String> trackIds,
  ) async {
    await rust_api.reorderPlaylistTracks(
      playlistId: playlistId,
      trackIds: trackIds,
    );
    await loadPlaylistTracks(playlistId);
  }

  @override
  Future<MusicPlaylist> importYouTubePlaylist(
    String urlOrId, {
    String? name,
  }) async {
    final dto = await rust_api.importYoutubePlaylist(urlOrId: urlOrId, name: name);
    await refreshAll();
    await loadPlaylistTracks(dto.id);
    return _mapPlaylist(dto);
  }

  bool _queueIdsMatch(List<MusicTrack> a, List<MusicTrack> b) {
    if (a.length != b.length) return false;
    for (var i = 0; i < a.length; i++) {
      if (a[i].id != b[i].id) return false;
    }
    return true;
  }

  @override
  Future<void> playTrack(
    MusicTrack track, {
    List<MusicTrack>? queue,
    String? playlistExternalId,
    PlaybackContext? playbackContext,
  }) async {
    _clearColdStartResume();
    if (playbackContext != null) {
      final cur = _playback.context;
      if (cur == null ||
          cur.type != playbackContext.type ||
          cur.id != playbackContext.id ||
          cur.label != playbackContext.label) {
        await setPlaybackContext(playbackContext);
      }
    } else if (queue != null && queue.isNotEmpty && _playback.context != null) {
      final snap = await rust_api.setPlaybackContext(
        contextType: '',
        contextId: '',
        contextLabel: '',
      );
      _playback = _playback.copyWith(
        queue: _mapQueue(snap),
        clearContext: true,
      );
      notifyListeners();
    }
    if (queue != null && queue.isNotEmpty) {
      final idx = queue.indexWhere((t) => t.id == track.id);
      final targetIdx = idx >= 0 ? idx : 0;
      if (!_queueIdsMatch(_playback.queue.tracks, queue)) {
        await setQueue(
          queue,
          startIndex: targetIdx,
        );
      }
    }
    if (isYouTubeTrack(track) &&
        _youtubePlaybackMode == YouTubePlaybackMode.handoffToYouTubeMusic) {
      await openYouTubeTrackInApp(
        track,
        playlistExternalId: playlistExternalId,
      );
      return;
    }
    _playback = _playback.copyWith(clearHandoffNotice: true);
    try {
      await rust_api.playTrack(trackId: track.id);
    } catch (e) {
      _playback = _playback.copyWith(
        state: PlaybackState.error,
        currentTrack: track,
        lastError: formatPlaybackError(
          e.toString(),
          isYouTube: isYouTubeTrack(track),
        ),
        clearHandoffNotice: true,
      );
      notifyListeners();
    }
  }

  @override
  Future<void> setQueue(List<MusicTrack> queueTracks, {int? startIndex}) async {
    final snap = await rust_api.setQueue(
      trackIds: queueTracks.map((t) => t.id).toList(),
      startIndex: startIndex,
    );
    final ctx = _mapContext(snap.context);
    _playback = _playback.copyWith(
      queue: _mapQueue(snap),
      context: ctx,
      clearContext: ctx == null,
    );
    notifyListeners();
  }

  @override
  Future<void> playNext(MusicTrack track) async {
    final snap = await rust_api.playNext(trackId: track.id);
    final ctx = _mapContext(snap.context);
    _playback = _playback.copyWith(
      queue: _mapQueue(snap),
      context: ctx,
      clearContext: ctx == null,
    );
    notifyListeners();
  }

  @override
  Future<void> enqueueTrack(MusicTrack track) => enqueueTracks([track]);

  @override
  Future<void> enqueueTracks(List<MusicTrack> tracks) async {
    if (tracks.isEmpty) return;
    final snap = await rust_api.enqueueTracks(
      trackIds: tracks.map((t) => t.id).toList(),
    );
    final ctx = _mapContext(snap.context);
    _playback = _playback.copyWith(
      queue: _mapQueue(snap),
      context: ctx,
      clearContext: ctx == null,
    );
    notifyListeners();
  }

  @override
  Future<void> removeFromQueue(int index) async {
    final current = _playback.queue.tracks;
    if (index < 0 || index >= current.length) return;
    final oldCurIdx = _playback.queue.currentIndex;
    final removedWasCurrent = oldCurIdx != null && index == oldCurIdx;
    final wasActivePlayback = _playback.state == PlaybackState.playing ||
        _playback.state == PlaybackState.buffering;

    final snap = await rust_api.removeQueueItem(index: index);
    final nextQueue = _mapQueue(snap);
    final nextCtx = _mapContext(snap.context);

    if (nextQueue.tracks.isEmpty) {
      _clearColdStartResume();
      _playback = _playback.copyWith(
        state: PlaybackState.idle,
        clearCurrentTrack: true,
        clearContext: true,
        positionMs: 0,
        durationMs: 0,
        bufferedBytes: 0,
        clearError: true,
        clearHandoffNotice: true,
        queue: nextQueue,
      );
      notifyListeners();
      return;
    }

    if (removedWasCurrent) {
      final replacementIdx =
          (nextQueue.currentIndex ?? 0).clamp(0, nextQueue.tracks.length - 1);
      final replacement = nextQueue.tracks[replacementIdx];
      if (!wasActivePlayback) {
        _pendingColdStartResumeTrackId = replacement.id;
        _pendingColdStartResumeMs = 0;
        _playback = _playback.copyWith(
          state: PlaybackState.paused,
          currentTrack: replacement,
          positionMs: 0,
          durationMs: replacement.durationMs ?? 0,
          bufferedBytes: 0,
          clearError: true,
          clearHandoffNotice: true,
          queue: nextQueue,
          context: nextCtx,
          clearContext: nextCtx == null,
        );
      } else {
        _clearColdStartResume();
        _playback = _playback.copyWith(
          queue: nextQueue,
          context: nextCtx,
          clearContext: nextCtx == null,
        );
      }
      notifyListeners();
      return;
    }

    _playback = _playback.copyWith(
      queue: nextQueue,
      context: nextCtx,
      clearContext: nextCtx == null,
    );
    notifyListeners();
  }

  @override
  Future<void> clearQueue() async {
    _clearColdStartResume();
    final snap = await rust_api.clearQueue();
    _playback = _playback.copyWith(
      state: PlaybackState.idle,
      clearCurrentTrack: true,
      clearContext: true,
      positionMs: 0,
      durationMs: 0,
      bufferedBytes: 0,
      clearError: true,
      clearHandoffNotice: true,
      queue: _mapQueue(snap),
    );
    notifyListeners();
  }

  @override
  Future<void> setPlaybackContext(PlaybackContext context) async {
    final snap = await rust_api.setPlaybackContext(
      contextType: context.type,
      contextId: context.id,
      contextLabel: context.label,
    );
    final ctx = _mapContext(snap.context);
    _playback = _playback.copyWith(
      queue: _mapQueue(snap),
      context: ctx,
      clearContext: ctx == null,
    );
    notifyListeners();
  }

  @override
  Future<void> persistSessionNow() async {
    try {
      await rust_api.persistPlaybackSession(
        positionMs: BigInt.from(_playback.positionMs),
      );
    } catch (_) {
      // Ignore non-fatal persistence errors during lifecycle transitions.
    }
  }

  @override
  Future<void> setReplayGainConfig(ReplayGainConfig config) async {
    await rust_api.setReplayGainConfig(
      mode: _toReplayGainModeDto(config.mode),
      preampDb: config.preampDb,
      fallbackPreampDb: config.fallbackPreampDb,
      preventClipping: config.preventClipping,
    );
    _playback = _playback.copyWith(
      dsp: _playback.dsp.copyWith(replayGain: config),
    );
    notifyListeners();
  }

  @override
  Future<void> setEqualizerConfig(EqualizerConfig config) async {
    final normalizedBands = List<double>.generate(
      EqualizerConfig.frequenciesHz.length,
      (i) => (i < config.bandsDb.length ? config.bandsDb[i] : 0.0)
          .clamp(-12.0, 12.0),
    );
    final sanitized = config.copyWith(
      preampDb: config.preampDb.isFinite ? config.preampDb.clamp(-12.0, 12.0) : 0.0,
      bandsDb: normalizedBands,
      balance: config.balance.isFinite ? config.balance.clamp(-1.0, 1.0) : 0.0,
    );
    _playback = _playback.copyWith(
      dsp: _playback.dsp.copyWith(equalizer: sanitized),
    );
    notifyListeners();

    final seq = ++_eqUpdateSeq;
    _eqDebounceTimer?.cancel();
    final completer = Completer<void>();
    _eqDebounceTimer = Timer(const Duration(milliseconds: 35), () async {
      try {
        await rust_api.setEqualizerConfig(
          enabled: sanitized.enabled,
          preampDb: sanitized.preampDb,
          bandsDb: sanitized.bandsDb,
          balance: sanitized.balance,
        );
        final snap = await rust_api.getAudioDspSnapshot();
        if (seq == _eqUpdateSeq) {
          _applyDspSnapshot(snap);
          notifyListeners();
        }
      } catch (_) {
        // Ignore transient errors while dragging sliders rapidly.
      } finally {
        if (!completer.isCompleted) completer.complete();
      }
    });
    return completer.future;
  }

  @override
  Future<void> selectEqPreset(String presetId) async {
    _eqDebounceTimer?.cancel();
    final seq = ++_eqUpdateSeq;
    final snap = await rust_api.selectEqPreset(presetId: presetId);
    if (seq == _eqUpdateSeq) {
      _applyDspSnapshot(snap);
      notifyListeners();
    }
  }

  @override
  Future<void> saveCustomEqPreset({
    required String id,
    required String name,
    required double preampDb,
    required List<double> bandsDb,
  }) async {
    await rust_api.saveCustomEqPreset(
      id: id,
      name: name,
      preampDb: preampDb,
      bandsDb: bandsDb,
    );
    final seq = ++_eqUpdateSeq;
    final snap = await rust_api.getAudioDspSnapshot();
    if (seq == _eqUpdateSeq) {
      _applyDspSnapshot(snap);
      notifyListeners();
    }
  }

  @override
  Future<void> deleteCustomEqPreset(String id) async {
    await rust_api.deleteCustomEqPreset(id: id);
    final seq = ++_eqUpdateSeq;
    final snap = await rust_api.getAudioDspSnapshot();
    if (seq == _eqUpdateSeq) {
      _applyDspSnapshot(snap);
      notifyListeners();
    }
  }

  @override
  Future<void> setPlaybackSpeed(double speed) async {
    final optimistic = speed.isFinite ? speed.clamp(0.5, 2.0) : 1.0;
    _playback = _playback.copyWith(playbackSpeed: optimistic);
    notifyListeners();

    final seq = ++_speedUpdateSeq;
    _speedDebounceTimer?.cancel();
    final completer = Completer<void>();
    _speedDebounceTimer = Timer(const Duration(milliseconds: 35), () async {
      try {
        final clamped = await rust_api.setPlaybackSpeed(speed: optimistic);
        if (seq == _speedUpdateSeq) {
          _playback = _playback.copyWith(playbackSpeed: clamped.clamp(0.5, 2.0));
          notifyListeners();
        }
      } finally {
        if (!completer.isCompleted) completer.complete();
      }
    });
    return completer.future;
  }

  @override
  Future<void> setPlaybackSpeedScope(bool perTrack) async {
    await rust_api.setPlaybackSpeedScope(perTrack: perTrack);
    _playback = _playback.copyWith(
      dsp: _playback.dsp.copyWith(speedPerTrack: perTrack),
    );
    notifyListeners();
  }

  @override
  Future<void> setHighQualityResampler(bool enabled) async {
    await rust_api.setAudioDspOptions(
      gapless: _playback.dsp.gapless,
      crossfadeMs: _playback.dsp.crossfadeMs,
      highQualityResampler: enabled,
    );
    _playback = _playback.copyWith(
      dsp: _playback.dsp.copyWith(highQualityResampler: enabled),
    );
    notifyListeners();
  }

  @override
  Future<void> reorderQueue(int oldIndex, int newIndex) async {
    final current = List<MusicTrack>.from(_playback.queue.tracks);
    if (oldIndex < 0 || oldIndex >= current.length) return;
    final activeId = _playback.queue.currentIndex != null &&
            _playback.queue.currentIndex! < current.length
        ? current[_playback.queue.currentIndex!].id
        : null;
    final moved = current.removeAt(oldIndex);
    final target = newIndex.clamp(0, current.length);
    current.insert(target, moved);
    final nextActiveIdx =
        activeId == null ? null : current.indexWhere((t) => t.id == activeId);
    await setQueue(
      current,
      startIndex: nextActiveIdx != null && nextActiveIdx >= 0 ? nextActiveIdx : null,
    );
  }

  @override
  Future<void> jumpToQueueIndex(int index) async {
    _clearColdStartResume();
    final qTracks = _playback.queue.tracks;
    if (index < 0 || index >= qTracks.length) return;
    await setQueue(qTracks, startIndex: index);
    final target = qTracks[index];
    if (isYouTubeTrack(target) &&
        _youtubePlaybackMode == YouTubePlaybackMode.handoffToYouTubeMusic) {
      await openYouTubeTrackInApp(target);
      return;
    }
    _playback = _playback.copyWith(clearHandoffNotice: true);
    try {
      await rust_api.playTrack(trackId: target.id);
    } catch (e) {
      _playback = _playback.copyWith(
        state: PlaybackState.error,
        currentTrack: target,
        lastError: formatPlaybackError(
          e.toString(),
          isYouTube: isYouTubeTrack(target),
        ),
        clearHandoffNotice: true,
      );
      notifyListeners();
    }
  }

  @override
  Future<void> setPlaybackMode({bool? shuffle, QueueRepeatMode? repeatMode}) async {
    final snap = await rust_api.setPlaybackMode(
      shuffle: shuffle ?? _playback.queue.shuffle,
      repeatMode: _toRepeatModeDto(repeatMode ?? _playback.queue.repeatMode),
    );
    _playback = _playback.copyWith(queue: _mapQueue(snap));
    notifyListeners();
  }

  @override
  Future<void> togglePlayPause() async {
    final current = _playback.currentTrack;
    if (current == null) {
      if (_playback.queue.tracks.isNotEmpty) {
        final idx = (_playback.queue.currentIndex ?? 0)
            .clamp(0, _playback.queue.tracks.length - 1);
        await jumpToQueueIndex(idx);
      }
      return;
    }
    if (isYouTubeTrack(current) &&
        _youtubePlaybackMode == YouTubePlaybackMode.handoffToYouTubeMusic) {
      await openYouTubeTrackInApp(current);
      return;
    }
    if (_playback.state == PlaybackState.playing ||
        _playback.state == PlaybackState.buffering) {
      await pause();
    } else if (_playback.state == PlaybackState.paused) {
      await resume();
    } else {
      await playTrack(current);
    }
  }

  @override
  Future<void> pause() async {
    await rust_api.sendAudioCommand(cmd: const rust_api.AudioCommandDto.pause());
  }

  @override
  Future<void> resume() async {
    final current = _playback.currentTrack;
    if (current != null && _pendingColdStartResumeTrackId == current.id) {
      final resumeMs = _pendingColdStartResumeMs;
      _clearColdStartResume();
      _playback = _playback.copyWith(clearHandoffNotice: true);
      try {
        await rust_api.playTrackFromPosition(
          trackId: current.id,
          startPositionMs: BigInt.from(resumeMs),
        );
      } catch (e) {
        _playback = _playback.copyWith(
          state: PlaybackState.error,
          currentTrack: current,
          lastError: formatPlaybackError(
            e.toString(),
            isYouTube: isYouTubeTrack(current),
          ),
          clearHandoffNotice: true,
        );
        notifyListeners();
      }
      return;
    }
    await rust_api.sendAudioCommand(cmd: const rust_api.AudioCommandDto.resume());
  }

  @override
  Future<void> stop() async {
    _clearColdStartResume();
    await rust_api.sendAudioCommand(cmd: const rust_api.AudioCommandDto.stop());
  }

  @override
  Future<void> nextTrack() async {
    _clearColdStartResume();
    final q = _playback.queue;
    if (_youtubePlaybackMode == YouTubePlaybackMode.handoffToYouTubeMusic &&
        !q.shuffle &&
        q.tracks.isNotEmpty) {
      final cur = q.currentIndex ?? 0;
      final nextIdx = cur + 1 < q.tracks.length
          ? cur + 1
          : (q.repeatMode != QueueRepeatMode.off ? 0 : null);
      if (nextIdx != null && isYouTubeTrack(q.tracks[nextIdx])) {
        await jumpToQueueIndex(nextIdx);
        return;
      }
    }
    try {
      await rust_api.nextTrack();
    } catch (e) {
      _playback = _playback.copyWith(
        state: PlaybackState.error,
        lastError: formatPlaybackError(
          e.toString(),
          isYouTube: isYouTubeTrack(_playback.currentTrack),
        ),
        clearHandoffNotice: true,
      );
      notifyListeners();
    }
  }

  @override
  Future<void> previousTrack() async {
    _clearColdStartResume();
    final q = _playback.queue;
    if (_youtubePlaybackMode == YouTubePlaybackMode.handoffToYouTubeMusic &&
        !q.shuffle &&
        q.tracks.isNotEmpty) {
      final cur = q.currentIndex ?? 0;
      final prevIdx = cur > 0
          ? cur - 1
          : (q.repeatMode == QueueRepeatMode.all ? q.tracks.length - 1 : 0);
      if (isYouTubeTrack(q.tracks[prevIdx])) {
        await jumpToQueueIndex(prevIdx);
        return;
      }
    }
    try {
      await rust_api.previousTrack();
    } catch (e) {
      _playback = _playback.copyWith(
        state: PlaybackState.error,
        lastError: formatPlaybackError(
          e.toString(),
          isYouTube: isYouTubeTrack(_playback.currentTrack),
        ),
        clearHandoffNotice: true,
      );
      notifyListeners();
    }
  }

  @override
  Future<void> seekMs(int positionMs) async {
    if (_pendingColdStartResumeTrackId != null) {
      _pendingColdStartResumeMs = positionMs;
      _playback = _playback.copyWith(positionMs: positionMs);
      notifyListeners();
    }
    await rust_api.sendAudioCommand(
      cmd: rust_api.AudioCommandDto.seekMs(positionMs: BigInt.from(positionMs)),
    );
  }

  @override
  Future<void> setVolume(double volume) async {
    final clamped = volume.clamp(0.0, 1.0);
    _playback = _playback.copyWith(volume: clamped);
    notifyListeners();
    if (_systemAudio.usesSystemVolume) {
      await _systemAudio.setSystemVolume(clamped);
    } else {
      _desktopVolumePref = clamped;
      await rust_api.sendAudioCommand(
        cmd: rust_api.AudioCommandDto.setVolume(
          volume: clamped * _duckingGain,
        ),
      );
      _scheduleSaveUiPrefs();
    }
  }

  @override
  double get duckingGain => _duckingGain;

  @override
  CacheStatsModel get cacheStats => _cacheStats;

  @override
  Set<String> get pinnedTrackIds => Set.unmodifiable(_pinnedTrackIds);

  @override
  NetworkPolicySnapshotModel get networkPolicy => _networkPolicy;

  @override
  String? get dataDir => _dataDir;

  @override
  Future<void> setDuckingGain(double scale) async {
    final clamped = scale.isFinite ? scale.clamp(0.0, 1.0) : 1.0;
    if ((_duckingGain - clamped).abs() < 1e-4) return;
    _duckingGain = clamped;
    final baseGain = _systemAudio.usesSystemVolume ? 1.0 : _desktopVolumePref;
    await rust_api.sendAudioCommand(
      cmd: rust_api.AudioCommandDto.setVolume(
        volume: (baseGain * _duckingGain).clamp(0.0, 1.0),
      ),
    );
    notifyListeners();
  }

  @override
  Future<CacheStatsModel> refreshCacheStats() async {
    final dto = await rust_api.getCacheStats();
    final pinned = await rust_api.listPinnedTrackIds();
    _cacheStats = _mapCacheStats(dto);
    _pinnedTrackIds = pinned.toSet();
    notifyListeners();
    return _cacheStats;
  }

  @override
  Future<CacheStatsModel> setCacheQuotaBytes(int bytes) async {
    final safeBytes = bytes.clamp(
      CacheStatsModel.minQuotaBytes,
      CacheStatsModel.maxQuotaBytes,
    );
    final dto = await rust_api.setCacheQuotaBytes(
      bytes: BigInt.from(safeBytes),
    );
    _cacheStats = _mapCacheStats(dto);
    notifyListeners();
    return _cacheStats;
  }

  @override
  Future<CacheStatsModel> clearUnpinnedCache() async {
    final dto = await rust_api.clearUnpinnedCache();
    _cacheStats = _mapCacheStats(dto);
    notifyListeners();
    return _cacheStats;
  }

  @override
  Future<CacheStatsModel> pinTrack(String trackId) async {
    final dto = await rust_api.pinTrack(trackId: trackId);
    final pinned = await rust_api.listPinnedTrackIds();
    _cacheStats = _mapCacheStats(dto);
    _pinnedTrackIds = pinned.toSet();
    notifyListeners();
    return _cacheStats;
  }

  @override
  Future<CacheStatsModel> unpinTrack(String trackId) async {
    final dto = await rust_api.unpinTrack(trackId: trackId);
    final pinned = await rust_api.listPinnedTrackIds();
    _cacheStats = _mapCacheStats(dto);
    _pinnedTrackIds = pinned.toSet();
    notifyListeners();
    return _cacheStats;
  }

  @override
  Future<CacheStatsModel> pinTracks(List<String> trackIds) async {
    final dto = await rust_api.pinTracks(trackIds: trackIds);
    final pinned = await rust_api.listPinnedTrackIds();
    _cacheStats = _mapCacheStats(dto);
    _pinnedTrackIds = pinned.toSet();
    notifyListeners();
    return _cacheStats;
  }

  @override
  Future<CacheStatsModel> unpinTracks(List<String> trackIds) async {
    final dto = await rust_api.unpinTracks(trackIds: trackIds);
    final pinned = await rust_api.listPinnedTrackIds();
    _cacheStats = _mapCacheStats(dto);
    _pinnedTrackIds = pinned.toSet();
    notifyListeners();
    return _cacheStats;
  }

  @override
  Future<List<String>> listPinnedTrackIds() async {
    final pinned = await rust_api.listPinnedTrackIds();
    _pinnedTrackIds = pinned.toSet();
    notifyListeners();
    return List.unmodifiable(pinned);
  }

  @override
  Future<NetworkPolicySnapshotModel> refreshNetworkPolicy() async {
    final dto = await rust_api.getNetworkPolicySnapshot();
    _networkPolicy = _mapNetworkPolicySnapshot(dto);
    notifyListeners();
    return _networkPolicy;
  }

  @override
  Future<NetworkPolicySnapshotModel> updateNetworkState(
    AppNetworkState state,
  ) async {
    final dto = await rust_api.updateNetworkState(
      state: _toNetworkStateDto(state),
    );
    _networkPolicy = _mapNetworkPolicySnapshot(dto);
    notifyListeners();
    return _networkPolicy;
  }

  @override
  Future<NetworkPolicySnapshotModel> setStreamingQualityPolicy(
    StreamingQualityPolicyModel policy,
  ) async {
    final dto = await rust_api.setStreamingQualityPolicy(
      wifiQuality: _toQualityTierDto(policy.wifiQuality),
      cellularQuality: _toQualityTierDto(policy.cellularQuality),
      wifiOnlyPrefetch: policy.wifiOnlyPrefetch,
      wifiOnlyMetadataScan: policy.wifiOnlyMetadataScan,
      cellularHiresWarningMb: policy.cellularHiresWarningMb,
      preferOfflineCache: policy.preferOfflineCache,
    );
    _networkPolicy = _mapNetworkPolicySnapshot(dto);
    notifyListeners();
    return _networkPolicy;
  }

  @override
  Future<String> exportAppBackupJson() => rust_api.exportAppBackupJson();

  @override
  Future<BackupImportSummaryModel> importAppBackupJson(String payload) async {
    final dto = await rust_api.importAppBackupJson(payload: payload);
    await _refreshAfterBackupImport();
    return _mapBackupSummary(dto);
  }

  @override
  Future<String> backupConfigToWebdav({
    required String sourceId,
    required String remotePath,
  }) =>
      rust_api.backupConfigToWebdav(
        sourceId: sourceId,
        remotePath: remotePath,
      );

  @override
  Future<BackupImportSummaryModel> restoreConfigFromWebdav({
    required String sourceId,
    required String remotePath,
  }) async {
    final dto = await rust_api.restoreConfigFromWebdav(
      sourceId: sourceId,
      remotePath: remotePath,
    );
    await _refreshAfterBackupImport();
    return _mapBackupSummary(dto);
  }

  Future<void> _refreshAfterBackupImport() async {
    try {
      await refreshAll();
    } catch (_) {}
    try {
      final dspSnap = await rust_api.getAudioDspSnapshot();
      _applyDspSnapshot(dspSnap);
    } catch (_) {}
    try {
      await refreshNetworkPolicy();
    } catch (_) {}
    try {
      await refreshCacheStats();
    } catch (_) {}
    notifyListeners();
  }

  @override
  void dispose() {
    _prefsSaveTimer?.cancel();
    _eqDebounceTimer?.cancel();
    _speedDebounceTimer?.cancel();
    if (_systemAudio.usesSystemVolume) {
      _systemAudio.removeVolumeListener(_handleSystemVolumeChanged);
      _systemAudio.removeRouteListener(_handleAudioRouteChanged);
    }
    unawaited(_playbackSub?.cancel());
    super.dispose();
  }

  static MusicSource _mapSource(rust_api.SourceDto dto) {
    return MusicSource(
      id: dto.id,
      kind: _mapSourceKind(dto.kind),
      name: dto.name,
      endpoint: dto.endpoint,
      trackCount: dto.trackCount.toInt(),
      createdAtMs: dto.createdAtMs,
      lastSyncedAtMs: dto.lastSyncedAtMs,
    );
  }

  static MusicTrack _mapTrack(rust_api.TrackDto dto) {
    return MusicTrack(
      id: dto.id,
      sourceId: dto.sourceId,
      remoteKey: dto.remoteKey,
      title: dto.title,
      artist: dto.artist,
      album: dto.album,
      albumArtist: dto.albumArtist,
      trackNumber: dto.trackNumber,
      discNumber: dto.discNumber,
      year: dto.year,
      genre: dto.genre,
      durationMs: dto.durationMs?.toInt(),
      codec: dto.codec,
      sampleRate: dto.sampleRate,
      bitDepth: dto.bitDepth,
      channels: dto.channels,
      bitrateKbps: dto.bitrateKbps,
      artworkHash: dto.artworkHash,
      rgTrackGainDb: dto.rgTrackGainDb,
      rgTrackPeak: dto.rgTrackPeak,
      rgAlbumGainDb: dto.rgAlbumGainDb,
      rgAlbumPeak: dto.rgAlbumPeak,
    );
  }

  static MusicPlaylist _mapPlaylist(rust_api.PlaylistDto dto) {
    return MusicPlaylist(
      id: dto.id,
      name: dto.name,
      description: dto.description,
      sourceId: dto.sourceId,
      externalId: dto.externalId,
      artworkHash: dto.artworkHash,
      createdAtMs: dto.createdAtMs,
      updatedAtMs: dto.updatedAtMs,
    );
  }

  static QueueSnapshot _mapQueue(rust_api.QueueSnapshotDto dto) {
    return QueueSnapshot(
      tracks: dto.tracks.map(_mapTrack).toList(),
      currentIndex: dto.currentIndex,
      shuffle: dto.shuffle,
      repeatMode: _mapRepeatMode(dto.repeatMode),
    );
  }

  static SourceKind _mapSourceKind(rust_api.SourceKindDto k) {
    switch (k) {
      case rust_api.SourceKindDto.local:
        return SourceKind.local;
      case rust_api.SourceKindDto.webDav:
        return SourceKind.webdav;
      case rust_api.SourceKindDto.googleDrive:
        return SourceKind.googleDrive;
      case rust_api.SourceKindDto.oneDrive:
        return SourceKind.oneDrive;
      case rust_api.SourceKindDto.dropbox:
        return SourceKind.dropbox;
      case rust_api.SourceKindDto.s3:
        return SourceKind.s3;
      case rust_api.SourceKindDto.youTube:
        return SourceKind.youtube;
    }
  }

  static rust_api.SourceKindDto _toSourceKindDto(SourceKind k) {
    switch (k) {
      case SourceKind.local:
        return rust_api.SourceKindDto.local;
      case SourceKind.webdav:
        return rust_api.SourceKindDto.webDav;
      case SourceKind.googleDrive:
        return rust_api.SourceKindDto.googleDrive;
      case SourceKind.oneDrive:
        return rust_api.SourceKindDto.oneDrive;
      case SourceKind.dropbox:
        return rust_api.SourceKindDto.dropbox;
      case SourceKind.s3:
        return rust_api.SourceKindDto.s3;
      case SourceKind.youtube:
        return rust_api.SourceKindDto.youTube;
    }
  }

  static PlaybackState _mapPlaybackState(rust_api.PlaybackStateDto s) {
    switch (s) {
      case rust_api.PlaybackStateDto.idle:
        return PlaybackState.idle;
      case rust_api.PlaybackStateDto.buffering:
        return PlaybackState.buffering;
      case rust_api.PlaybackStateDto.playing:
        return PlaybackState.playing;
      case rust_api.PlaybackStateDto.paused:
        return PlaybackState.paused;
      case rust_api.PlaybackStateDto.stopped:
        return PlaybackState.stopped;
      case rust_api.PlaybackStateDto.error:
        return PlaybackState.error;
    }
  }

  static QueueRepeatMode _mapRepeatMode(rust_api.RepeatModeDto r) {
    switch (r) {
      case rust_api.RepeatModeDto.off:
        return QueueRepeatMode.off;
      case rust_api.RepeatModeDto.all:
        return QueueRepeatMode.all;
      case rust_api.RepeatModeDto.one:
        return QueueRepeatMode.one;
    }
  }

  static PlaybackContext? _mapContext(rust_api.PlaybackContextDto? dto) {
    if (dto == null ||
        dto.contextType.trim().isEmpty ||
        dto.contextId.trim().isEmpty) {
      return null;
    }
    return PlaybackContext(
      type: dto.contextType,
      id: dto.contextId,
      label: dto.contextLabel,
    );
  }

  static ReplayGainMode _mapReplayGainMode(rust_api.ReplayGainModeDto mode) {
    switch (mode) {
      case rust_api.ReplayGainModeDto.off:
        return ReplayGainMode.off;
      case rust_api.ReplayGainModeDto.track:
        return ReplayGainMode.track;
      case rust_api.ReplayGainModeDto.album:
        return ReplayGainMode.album;
    }
  }

  static rust_api.ReplayGainModeDto _toReplayGainModeDto(ReplayGainMode mode) {
    switch (mode) {
      case ReplayGainMode.off:
        return rust_api.ReplayGainModeDto.off;
      case ReplayGainMode.track:
        return rust_api.ReplayGainModeDto.track;
      case ReplayGainMode.album:
        return rust_api.ReplayGainModeDto.album;
    }
  }

  static rust_api.RepeatModeDto _toRepeatModeDto(QueueRepeatMode r) {
    switch (r) {
      case QueueRepeatMode.off:
        return rust_api.RepeatModeDto.off;
      case QueueRepeatMode.all:
        return rust_api.RepeatModeDto.all;
      case QueueRepeatMode.one:
        return rust_api.RepeatModeDto.one;
    }
  }

  static CacheStatsModel _mapCacheStats(rust_api.CacheStatsDto dto) {
    return CacheStatsModel(
      unpinnedBytes: dto.unpinnedBytes.toInt(),
      pinnedBytes: dto.pinnedBytes.toInt(),
      totalBytes: dto.totalBytes.toInt(),
      quotaBytes: dto.quotaBytes.toInt(),
      unpinnedTrackCount: dto.unpinnedTrackCount.toInt(),
      pinnedTrackCount: dto.pinnedTrackCount.toInt(),
    );
  }

  static AppNetworkState _mapNetworkState(rust_api.NetworkStateDto s) {
    switch (s) {
      case rust_api.NetworkStateDto.wifi:
        return AppNetworkState.wifi;
      case rust_api.NetworkStateDto.cellular:
        return AppNetworkState.cellular;
      case rust_api.NetworkStateDto.offline:
        return AppNetworkState.offline;
    }
  }

  static rust_api.NetworkStateDto _toNetworkStateDto(AppNetworkState s) {
    switch (s) {
      case AppNetworkState.wifi:
        return rust_api.NetworkStateDto.wifi;
      case AppNetworkState.cellular:
        return rust_api.NetworkStateDto.cellular;
      case AppNetworkState.offline:
        return rust_api.NetworkStateDto.offline;
    }
  }

  static QualityTier _mapQualityTier(rust_api.QualityTierDto q) {
    switch (q) {
      case rust_api.QualityTierDto.auto:
        return QualityTier.auto;
      case rust_api.QualityTierDto.lossless:
        return QualityTier.lossless;
      case rust_api.QualityTierDto.high:
        return QualityTier.high;
      case rust_api.QualityTierDto.standard:
        return QualityTier.standard;
      case rust_api.QualityTierDto.low:
        return QualityTier.low;
    }
  }

  static rust_api.QualityTierDto _toQualityTierDto(QualityTier q) {
    switch (q) {
      case QualityTier.auto:
        return rust_api.QualityTierDto.auto;
      case QualityTier.lossless:
        return rust_api.QualityTierDto.lossless;
      case QualityTier.high:
        return rust_api.QualityTierDto.high;
      case QualityTier.standard:
        return rust_api.QualityTierDto.standard;
      case QualityTier.low:
        return rust_api.QualityTierDto.low;
    }
  }

  static NetworkPolicySnapshotModel _mapNetworkPolicySnapshot(
    rust_api.NetworkPolicySnapshotDto dto,
  ) {
    return NetworkPolicySnapshotModel(
      networkState: _mapNetworkState(dto.networkState),
      ewmaThroughputKbps: dto.ewmaThroughputKbps.toInt(),
      effectiveQuality: _mapQualityTier(dto.effectiveQuality),
      recommendedPrefetchChunks: dto.recommendedPrefetchChunks,
      policy: StreamingQualityPolicyModel(
        wifiQuality: _mapQualityTier(dto.policy.wifiQuality),
        cellularQuality: _mapQualityTier(dto.policy.cellularQuality),
        wifiOnlyPrefetch: dto.policy.wifiOnlyPrefetch,
        wifiOnlyMetadataScan: dto.policy.wifiOnlyMetadataScan,
        cellularHiresWarningMb: dto.policy.cellularHiresWarningMb,
        preferOfflineCache: dto.policy.preferOfflineCache,
      ),
    );
  }

  static BackupImportSummaryModel _mapBackupSummary(
    rust_api.BackupImportSummaryDto dto,
  ) {
    return BackupImportSummaryModel(
      settingsRestored: dto.settingsRestored,
      playlistsRestored: dto.playlistsRestored,
      sourcesRestored: dto.sourcesRestored,
      skippedSensitiveFields: dto.skippedSensitiveFields,
    );
  }
}

// ============================================================================
// Headless In-Memory Test Double (No DLL / No cpal required in `flutter test`)
// ============================================================================

class InMemoryEngineClient extends OpenMusicEngineClient {
  InMemoryEngineClient({
    this.youtubeEnabled = true,
    YouTubeMusicLauncher? youtubeLauncher,
    YouTubePlaybackMode initialYouTubeMode =
        YouTubePlaybackMode.handoffToYouTubeMusic,
    SystemAudioController? systemAudio,
  })  : _youtubeLauncher = youtubeLauncher ??
            YouTubeMusicLauncher(
              launchDelegate: (uri, mode) async => true,
              isIOSOverride: () => false,
            ),
        _youtubePlaybackMode = initialYouTubeMode,
        _systemAudio = systemAudio ?? const NoopSystemAudioController() {
    if (_systemAudio.usesSystemVolume) {
      _playback = _playback.copyWith(usesSystemVolume: true);
      _systemAudio.addVolumeListener(_onSystemVolumeChanged);
      _systemAudio.addRouteListener(_onAudioRouteChanged);
      unawaited(refreshSystemAudioState());
    }
  }

  final bool youtubeEnabled;
  final YouTubeMusicLauncher _youtubeLauncher;
  final SystemAudioController _systemAudio;
  YouTubePlaybackMode _youtubePlaybackMode;
  double _softwareEngineVolume = 1.0;
  double _duckingGain = 1.0;

  /// Mirrors the Rust PCM software gain (`1.0` on mobile Plan A; tracks slider on desktop,
  /// scaled by [duckingGain] during transient Android audio ducking).
  double get softwareEngineVolume => _softwareEngineVolume;

  @override
  double get duckingGain => _duckingGain;

  @override
  String? get dataDir => null;

  void _onSystemVolumeChanged(double volume) {
    _playback = _playback.copyWith(
      volume: volume.clamp(0.0, 1.0),
      usesSystemVolume: true,
    );
    notifyListeners();
  }

  void _onAudioRouteChanged(AudioRouteInfo route, double? volume) {
    _playback = _playback.copyWith(
      audioRoute: route,
      volume: volume?.clamp(0.0, 1.0) ?? _playback.volume,
      usesSystemVolume: _systemAudio.usesSystemVolume,
    );
    notifyListeners();
  }

  @override
  SystemAudioController get systemAudio => _systemAudio;

  @override
  Future<void> refreshSystemAudioState() async {
    if (!_systemAudio.usesSystemVolume) return;
    _softwareEngineVolume = 1.0 * _duckingGain;
    final sysVol = await _systemAudio.getSystemVolume();
    final route = await _systemAudio.getAudioRoute();
    _playback = _playback.copyWith(
      usesSystemVolume: true,
      volume: sysVol ?? _playback.volume,
      audioRoute: route ?? _playback.audioRoute,
    );
    notifyListeners();
  }

  final List<MusicSource> _sources = [
    const MusicSource(
      id: 'src-local-demo',
      kind: SourceKind.local,
      name: 'Local Hi-Res Library',
      endpoint: '/Music/FLAC',
      trackCount: 2,
    ),
    const MusicSource(
      id: 'src-webdav-demo',
      kind: SourceKind.webdav,
      name: 'Home NAS (WebDAV)',
      endpoint: 'https://nas.local/dav/music',
      trackCount: 1,
    ),
  ];

  final List<MusicTrack> _tracks = [
    const MusicTrack(
      id: 'trk-1',
      sourceId: 'src-local-demo',
      remoteKey: '/Music/FLAC/01_nocturne.flac',
      title: 'Nocturne in E-flat major, Op. 9 No. 2',
      artist: 'Frédéric Chopin',
      album: 'Complete Nocturnes',
      trackNumber: 1,
      durationMs: 274000,
      codec: 'FLAC',
      sampleRate: 96000,
      bitDepth: 24,
      channels: 2,
      bitrateKbps: 2850,
    ),
    const MusicTrack(
      id: 'trk-2',
      sourceId: 'src-webdav-demo',
      remoteKey: '/music/echoes.flac',
      title: 'Echoes (Live Studio Master)',
      artist: 'Pink Floyd',
      album: 'Meddle',
      trackNumber: 6,
      durationMs: 1412000,
      codec: 'FLAC',
      sampleRate: 192000,
      bitDepth: 24,
      channels: 2,
      bitrateKbps: 5120,
    ),
    const MusicTrack(
      id: 'trk-3',
      sourceId: 'src-local-demo',
      remoteKey: '/Music/FLAC/take_five.m4a',
      title: 'Take Five',
      artist: 'The Dave Brubeck Quartet',
      album: 'Time Out',
      trackNumber: 3,
      durationMs: 324000,
      codec: 'ALAC',
      sampleRate: 44100,
      bitDepth: 16,
      channels: 2,
      bitrateKbps: 910,
    ),
  ];

  final List<MusicPlaylist> _playlists = [
    const MusicPlaylist(
      id: 'pl-demo-1',
      name: 'Late Night Lossless',
      description: '24-bit studio masters',
    ),
  ];

  final Map<String, List<MusicTrack>> _playlistTracks = {};
  final Map<String, CloudOAuthStart> _pendingOAuth = {};
  final List<EqPreset> _presets = List<EqPreset>.from(EqPreset.builtins);
  final Set<String> _pinnedTrackIds = {'trk-1'};
  final Map<String, String> _webdavBackups = {};
  CacheStatsModel _cacheStats = const CacheStatsModel(
    unpinnedBytes: 320 * 1024 * 1024,
    pinnedBytes: 128 * 1024 * 1024,
    totalBytes: 448 * 1024 * 1024,
    quotaBytes: CacheStatsModel.defaultQuotaBytes,
    unpinnedTrackCount: 2,
    pinnedTrackCount: 1,
  );
  NetworkPolicySnapshotModel _networkPolicy = const NetworkPolicySnapshotModel(
    networkState: AppNetworkState.wifi,
    ewmaThroughputKbps: 24500,
    effectiveQuality: QualityTier.lossless,
    recommendedPrefetchChunks: 3,
    policy: StreamingQualityPolicyModel(),
  );
  int persistSessionCalls = 0;
  PlaybackSnapshot _playback = const PlaybackSnapshot();
  ScanProgressModel? _activeScan;

  @override
  CacheStatsModel get cacheStats => _cacheStats;

  @override
  Set<String> get pinnedTrackIds => Set.unmodifiable(_pinnedTrackIds);

  @override
  NetworkPolicySnapshotModel get networkPolicy => _networkPolicy;

  @override
  List<MusicSource> get sources => List.unmodifiable(_sources);

  @override
  List<MusicTrack> get tracks => List.unmodifiable(_tracks);

  @override
  List<MusicPlaylist> get playlists => List.unmodifiable(_playlists);

  @override
  List<MusicTrack> playlistTracks(String playlistId) {
    if (!_playlistTracks.containsKey(playlistId) && playlistId == 'pl-demo-1') {
      return List.unmodifiable([_tracks[0], _tracks[1]]);
    }
    return List.unmodifiable(_playlistTracks[playlistId] ?? const []);
  }

  @override
  PlaybackSnapshot get playback => _playback;

  @override
  ScanProgressModel? get activeScan => _activeScan;

  @override
  bool get isYouTubeEnabled => youtubeEnabled;

  @override
  bool get isInitialized => true;

  @override
  YouTubePlaybackMode get youtubePlaybackMode => _youtubePlaybackMode;

  @override
  bool isYouTubeTrack(MusicTrack? track) {
    if (track == null) return false;
    for (final src in _sources) {
      if (src.id == track.sourceId) {
        return src.kind == SourceKind.youtube;
      }
    }
    return false;
  }

  @override
  Future<void> setYouTubePlaybackMode(YouTubePlaybackMode mode) async {
    _youtubePlaybackMode = mode;
    notifyListeners();
  }

  String? _resolvePlaylistExternalIdForTrack(
    MusicTrack track, {
    String? explicitPlaylistExternalId,
  }) {
    final explicit = YouTubeHandoffUrls.normalizePlaylistId(
      explicitPlaylistExternalId,
    );
    if (explicit != null) return explicit;
    for (final pl in _playlists) {
      final extId = YouTubeHandoffUrls.normalizePlaylistId(pl.externalId);
      if (extId == null) continue;
      final cached = _playlistTracks[pl.id];
      if (cached != null && cached.any((t) => t.id == track.id)) {
        return extId;
      }
    }
    for (final pl in _playlists) {
      if (pl.sourceId == track.sourceId) {
        final extId = YouTubeHandoffUrls.normalizePlaylistId(pl.externalId);
        if (extId != null) return extId;
      }
    }
    return null;
  }

  @override
  Future<YouTubeHandoffResult> openYouTubeTrackInApp(
    MusicTrack track, {
    String? playlistExternalId,
  }) async {
    final resolvedPlaylistId = _resolvePlaylistExternalIdForTrack(
      track,
      explicitPlaylistExternalId: playlistExternalId,
    );
    final result = await _youtubeLauncher.openTrack(
      videoId: track.remoteKey,
      playlistId: resolvedPlaylistId,
    );
    if (result.launched) {
      _playback = _playback.copyWith(
        state: PlaybackState.paused,
        currentTrack: track,
        positionMs: 0,
        durationMs: track.durationMs ?? 0,
        clearError: true,
        handoffNotice: result.userNotice,
      );
    } else {
      _playback = _playback.copyWith(
        state: PlaybackState.error,
        currentTrack: track,
        lastError: result.userNotice,
        clearHandoffNotice: true,
      );
    }
    notifyListeners();
    return result;
  }

  @override
  Future<YouTubeHandoffResult> openYouTubePlaylistInApp(
    MusicPlaylist playlist,
  ) async {
    final extId = playlist.externalId;
    if (extId == null || extId.trim().isEmpty) {
      return const YouTubeHandoffResult.failure('该歌单不是 YouTube 歌单');
    }
    final result = await _youtubeLauncher.openPlaylist(extId);
    final plTracks = playlistTracks(playlist.id);
    if (result.launched) {
      _playback = _playback.copyWith(
        state: PlaybackState.paused,
        currentTrack: plTracks.isNotEmpty ? plTracks.first : _playback.currentTrack,
        positionMs: 0,
        durationMs: plTracks.isNotEmpty
            ? (plTracks.first.durationMs ?? 0)
            : _playback.durationMs,
        clearError: true,
        handoffNotice: '${result.userNotice}（${playlist.name}）',
      );
    } else {
      _playback = _playback.copyWith(
        state: PlaybackState.error,
        lastError: result.userNotice,
        clearHandoffNotice: true,
      );
    }
    notifyListeners();
    return result;
  }

  @override
  String? artworkPathForHash(String? hash) => null;

  @override
  List<MusicTrack> searchTracks(String query) {
    final q = query.trim().toLowerCase();
    if (q.isEmpty) return tracks;
    return _tracks.where((t) {
      return t.title.toLowerCase().contains(q) ||
          (t.artist?.toLowerCase().contains(q) ?? false) ||
          (t.album?.toLowerCase().contains(q) ?? false);
    }).toList();
  }

  @override
  Future<List<MusicTrack>> searchTracksAsync(
    String query, {
    int limit = 200,
  }) {
    final results = searchTracks(query);
    if (limit >= 0 && results.length > limit) {
      return Future.value(results.sublist(0, limit));
    }
    return Future.value(results);
  }

  @override
  Future<void> refreshAll() async {
    notifyListeners();
  }

  @override
  Future<void> addLocalSource(String name, String rootPath) async {
    _sources.add(
      MusicSource(
        id: 'src-local-${_sources.length + 1}',
        kind: SourceKind.local,
        name: name,
        endpoint: rootPath,
      ),
    );
    notifyListeners();
  }

  @override
  Future<void> addWebDavSource(
    String name,
    String baseUrl, {
    String? username,
    String? password,
  }) async {
    _sources.add(
      MusicSource(
        id: 'src-webdav-${_sources.length + 1}',
        kind: SourceKind.webdav,
        name: name,
        endpoint: baseUrl,
      ),
    );
    notifyListeners();
  }

  @override
  Future<CloudOAuthStart> startCloudOAuth({
    required SourceKind kind,
    required String name,
    required String clientId,
    required String redirectUri,
    String? rootPath,
  }) async {
    final session = CloudOAuthStart(
      sessionId: 'pkce-${_pendingOAuth.length + 1}',
      authorizeUrl:
          'https://auth.example.com/authorize?client_id=$clientId&redirect_uri=$redirectUri&state=demo-state',
      state: 'demo-state',
    );
    _pendingOAuth[session.sessionId] = session;
    return session;
  }

  @override
  Future<void> completeCloudOAuth({
    required String sessionId,
    required String returnedState,
    required String code,
  }) async {
    final pending = _pendingOAuth.remove(sessionId);
    if (pending == null || pending.state != returnedState || code.isEmpty) {
      throw StateError('Invalid OAuth PKCE state or code');
    }
    _sources.add(
      MusicSource(
        id: 'src-cloud-${_sources.length + 1}',
        kind: SourceKind.googleDrive,
        name: 'Cloud Drive ${_sources.length + 1}',
        endpoint: 'OAuth2 PKCE',
      ),
    );
    notifyListeners();
  }

  @override
  Future<void> addS3Source({
    required String name,
    required String endpoint,
    required String region,
    required String bucket,
    String? prefix,
    required String accessKeyId,
    required String secretAccessKey,
    bool pathStyle = true,
  }) async {
    _sources.add(
      MusicSource(
        id: 'src-s3-${_sources.length + 1}',
        kind: SourceKind.s3,
        name: name,
        endpoint: '$endpoint/$bucket',
      ),
    );
    notifyListeners();
  }

  @override
  Future<void> deleteSource(String sourceId) async {
    _sources.removeWhere((s) => s.id == sourceId);
    _tracks.removeWhere((t) => t.sourceId == sourceId);
    for (final list in _playlistTracks.values) {
      list.removeWhere((t) => t.sourceId == sourceId);
    }

    final activeTrack = _playback.currentTrack;
    final activeDeleted =
        activeTrack != null && activeTrack.sourceId == sourceId;
    final remainingQueue = _playback.queue.tracks
        .where((t) => t.sourceId != sourceId)
        .toList();
    int? nextIdx;
    if (!activeDeleted && activeTrack != null && remainingQueue.isNotEmpty) {
      final found = remainingQueue.indexWhere((t) => t.id == activeTrack.id);
      nextIdx = found >= 0 ? found : null;
    }
    _playback = _playback.copyWith(
      state: activeDeleted ? PlaybackState.idle : _playback.state,
      clearCurrentTrack: activeDeleted,
      positionMs: activeDeleted ? 0 : _playback.positionMs,
      durationMs: activeDeleted ? 0 : _playback.durationMs,
      bufferedBytes: activeDeleted ? 0 : _playback.bufferedBytes,
      clearHandoffNotice: activeDeleted,
      queue: _playback.queue.copyWith(
        tracks: remainingQueue,
        currentIndex: nextIdx,
        clearCurrentIndex: nextIdx == null,
      ),
    );
    notifyListeners();
  }

  @override
  Future<ScanProgressModel> scanSource(String sourceId) async {
    final count = _tracks.where((t) => t.sourceId == sourceId).length;
    _activeScan = ScanProgressModel(
      sourceId: sourceId,
      scannedFiles: count,
      updatedTracks: count,
      isDone: false,
    );
    notifyListeners();

    final done = ScanProgressModel(
      sourceId: sourceId,
      scannedFiles: count,
      updatedTracks: count,
      isDone: true,
    );
    _activeScan = done;
    notifyListeners();
    return done;
  }

  @override
  Future<MusicPlaylist> createPlaylist(String name, {String? description}) async {
    final pl = MusicPlaylist(
      id: 'pl-${_playlists.length + 1}',
      name: name,
      description: description,
    );
    _playlists.insert(0, pl);
    _playlistTracks[pl.id] = [];
    notifyListeners();
    return pl;
  }

  @override
  Future<void> deletePlaylist(String playlistId) async {
    _playlists.removeWhere((p) => p.id == playlistId);
    _playlistTracks.remove(playlistId);
    notifyListeners();
  }

  @override
  Future<MusicPlaylist> updatePlaylist(
    String playlistId, {
    required String name,
    String? description,
  }) async {
    final trimmed = name.trim();
    if (trimmed.isEmpty) {
      throw ArgumentError('Playlist name cannot be empty');
    }
    final cleanedDesc = description?.trim();
    final idx = _playlists.indexWhere((p) => p.id == playlistId);
    if (idx < 0) {
      throw StateError('Playlist $playlistId not found');
    }
    final prev = _playlists[idx];
    final updated = MusicPlaylist(
      id: prev.id,
      name: trimmed,
      description:
          cleanedDesc == null || cleanedDesc.isEmpty ? null : cleanedDesc,
      sourceId: prev.sourceId,
      externalId: prev.externalId,
      artworkHash: prev.artworkHash,
    );
    _playlists[idx] = updated;
    notifyListeners();
    return updated;
  }

  @override
  Future<List<MusicTrack>> loadPlaylistTracks(String playlistId) async {
    return playlistTracks(playlistId);
  }

  @override
  Future<void> addTrackToPlaylist(String playlistId, String trackId) async {
    final list = _playlistTracks.putIfAbsent(
      playlistId,
      () => List<MusicTrack>.from(playlistTracks(playlistId)),
    );
    final track = _tracks.firstWhere((t) => t.id == trackId);
    list.add(track);
    notifyListeners();
  }

  @override
  Future<int> addTracksToPlaylist(
    String playlistId,
    List<String> trackIds,
  ) async {
    if (trackIds.isEmpty) return 0;
    final list = _playlistTracks.putIfAbsent(
      playlistId,
      () => List<MusicTrack>.from(playlistTracks(playlistId)),
    );
    final existing = list.map((t) => t.id).toSet();
    final tracksById = {for (final t in _tracks) t.id: t};
    var added = 0;
    for (final trackId in trackIds) {
      final track = tracksById[trackId];
      if (track != null && existing.add(trackId)) {
        list.add(track);
        added++;
      }
    }
    if (added > 0) {
      notifyListeners();
    }
    return added;
  }

  @override
  Future<void> removeTrackFromPlaylist(String playlistId, int position) async {
    final list = _playlistTracks.putIfAbsent(
      playlistId,
      () => List<MusicTrack>.from(playlistTracks(playlistId)),
    );
    if (position >= 0 && position < list.length) {
      list.removeAt(position);
      notifyListeners();
    }
  }

  @override
  Future<int> removeTracksFromPlaylist(
    String playlistId,
    List<int> positions,
  ) async {
    if (positions.isEmpty) return 0;
    final list = _playlistTracks.putIfAbsent(
      playlistId,
      () => List<MusicTrack>.from(playlistTracks(playlistId)),
    );
    final removeSet = positions.toSet();
    var removed = 0;
    final kept = <MusicTrack>[];
    for (var i = 0; i < list.length; i++) {
      if (removeSet.contains(i)) {
        removed++;
      } else {
        kept.add(list[i]);
      }
    }
    if (removed > 0) {
      _playlistTracks[playlistId] = kept;
      notifyListeners();
    }
    return removed;
  }

  @override
  Future<void> reorderPlaylistTracks(
    String playlistId,
    List<String> trackIds,
  ) async {
    final current = playlistTracks(playlistId);
    final byId = {
      for (final t in _tracks) t.id: t,
      for (final t in current) t.id: t,
    };
    _playlistTracks[playlistId] = [
      for (final id in trackIds)
        if (byId[id] != null) byId[id]!,
    ];
    notifyListeners();
  }

  @override
  Future<MusicPlaylist> importYouTubePlaylist(
    String urlOrId, {
    String? name,
  }) async {
    if (!youtubeEnabled) {
      throw StateError('YouTube source feature is disabled');
    }
    final normalizedId =
        YouTubeHandoffUrls.normalizePlaylistId(urlOrId) ?? urlOrId.trim();
    final sourceId = 'src-yt-${_sources.length + 1}';
    final resolvedName =
        (name != null && name.isNotEmpty) ? name : 'YouTube Playlist';
    _sources.add(
      MusicSource(
        id: sourceId,
        kind: SourceKind.youtube,
        name: resolvedName,
        endpoint: 'https://www.youtube.com/playlist?list=$normalizedId',
        trackCount: 1,
      ),
    );
    final demoTrack = MusicTrack(
      id: 'trk-yt-${_tracks.length + 1}',
      sourceId: sourceId,
      remoteKey: 'dQw4w9WgXcQ',
      title: '$resolvedName — Track 1',
      artist: 'YouTube Music',
      album: resolvedName,
      durationMs: 213000,
      codec: 'AAC',
    );
    _tracks.add(demoTrack);
    final pl = MusicPlaylist(
      id: 'pl-yt-${_playlists.length + 1}',
      name: resolvedName,
      sourceId: sourceId,
      externalId: normalizedId,
    );
    _playlists.insert(0, pl);
    _playlistTracks[pl.id] = [demoTrack];
    notifyListeners();
    return pl;
  }

  @override
  Future<void> playTrack(
    MusicTrack track, {
    List<MusicTrack>? queue,
    String? playlistExternalId,
    PlaybackContext? playbackContext,
  }) async {
    QueueSnapshot nextQueue = _playback.queue;
    if (queue != null && queue.isNotEmpty) {
      final idx = queue.indexWhere((t) => t.id == track.id);
      nextQueue = nextQueue.copyWith(
        tracks: List<MusicTrack>.from(queue),
        currentIndex: idx >= 0 ? idx : 0,
      );
    } else {
      final existingIdx =
          nextQueue.tracks.indexWhere((t) => t.id == track.id);
      if (existingIdx >= 0) {
        nextQueue = nextQueue.copyWith(currentIndex: existingIdx);
      } else {
        nextQueue = nextQueue.copyWith(tracks: [track], currentIndex: 0);
      }
    }

    final prevTrackId = _playback.currentTrack?.id;
    final clearStaleCtx =
        playbackContext == null && queue != null && queue.isNotEmpty;
    final nextContext =
        clearStaleCtx ? null : (playbackContext ?? _playback.context);
    final nextSpeed = (_playback.dsp.speedPerTrack && prevTrackId != track.id)
        ? 1.0
        : _playback.playbackSpeed;

    if (isYouTubeTrack(track) &&
        _youtubePlaybackMode == YouTubePlaybackMode.handoffToYouTubeMusic) {
      _playback = _playback.copyWith(
        queue: nextQueue,
        context: nextContext,
        clearContext: clearStaleCtx,
        playbackSpeed: nextSpeed,
      );
      await openYouTubeTrackInApp(
        track,
        playlistExternalId: playlistExternalId,
      );
      return;
    }

    _playback = _playback.copyWith(
      state: PlaybackState.playing,
      currentTrack: track,
      positionMs: 0,
      durationMs: track.durationMs ?? 0,
      bufferedBytes: 1024 * 512,
      totalBytes: 1024 * 1024,
      playbackSpeed: nextSpeed,
      queue: nextQueue,
      context: nextContext,
      clearContext: clearStaleCtx,
      clearError: true,
      clearHandoffNotice: true,
    );
    notifyListeners();
  }

  @override
  Future<void> setQueue(List<MusicTrack> queueTracks, {int? startIndex}) async {
    final clampedIdx = queueTracks.isEmpty
        ? null
        : startIndex?.clamp(0, queueTracks.length - 1);
    _playback = _playback.copyWith(
      queue: _playback.queue.copyWith(
        tracks: List<MusicTrack>.from(queueTracks),
        currentIndex: clampedIdx,
        clearCurrentIndex: clampedIdx == null,
      ),
    );
    notifyListeners();
  }

  @override
  Future<void> playNext(MusicTrack track) async {
    final list = List<MusicTrack>.from(_playback.queue.tracks);
    final cur = _playback.queue.currentIndex;
    final insertIdx = cur != null ? (cur + 1).clamp(0, list.length) : 0;
    list.insert(insertIdx, track);
    final nextCur = (cur == null && list.length == 1) ? 0 : cur;
    await setQueue(list, startIndex: nextCur);
  }

  @override
  Future<void> enqueueTrack(MusicTrack track) => enqueueTracks([track]);

  @override
  Future<void> enqueueTracks(List<MusicTrack> tracks) async {
    if (tracks.isEmpty) return;
    final list = List<MusicTrack>.from(_playback.queue.tracks);
    final wasEmpty = list.isEmpty;
    list.addAll(tracks);
    final nextCur = wasEmpty ? 0 : _playback.queue.currentIndex;
    await setQueue(list, startIndex: nextCur);
  }

  @override
  Future<void> clearQueue() async {
    _playback = _playback.copyWith(
      state: PlaybackState.idle,
      clearCurrentTrack: true,
      clearContext: true,
      positionMs: 0,
      durationMs: 0,
      bufferedBytes: 0,
      clearError: true,
      clearHandoffNotice: true,
      queue: _playback.queue.copyWith(
        tracks: const [],
        clearCurrentIndex: true,
      ),
    );
    notifyListeners();
  }

  @override
  Future<void> setPlaybackContext(PlaybackContext context) async {
    _playback = _playback.copyWith(context: context);
    notifyListeners();
  }

  @override
  Future<void> persistSessionNow() async {
    persistSessionCalls += 1;
  }

  @override
  Future<void> setReplayGainConfig(ReplayGainConfig config) async {
    _playback = _playback.copyWith(
      dsp: _playback.dsp.copyWith(replayGain: config),
    );
    notifyListeners();
  }

  @override
  Future<void> setEqualizerConfig(EqualizerConfig config) async {
    final normalizedBands = List<double>.generate(
      EqualizerConfig.frequenciesHz.length,
      (i) => (i < config.bandsDb.length ? config.bandsDb[i] : 0.0)
          .clamp(-12.0, 12.0),
    );
    final nextEq = config.copyWith(
      preampDb: config.preampDb.clamp(-12.0, 12.0),
      bandsDb: normalizedBands,
      balance: config.balance.clamp(-1.0, 1.0),
    );
    String? matchedPresetId;
    for (final p in _presets) {
      if ((p.preampDb - nextEq.preampDb).abs() < 1e-3 &&
          p.bandsDb.length == nextEq.bandsDb.length &&
          List<int>.generate(p.bandsDb.length, (i) => i).every(
            (i) => (p.bandsDb[i] - nextEq.bandsDb[i]).abs() < 1e-3,
          )) {
        matchedPresetId = p.id;
        break;
      }
    }
    _playback = _playback.copyWith(
      dsp: _playback.dsp.copyWith(
        equalizer: nextEq,
        activePresetId: matchedPresetId,
        clearActivePreset: matchedPresetId == null,
        presets: List<EqPreset>.unmodifiable(_presets),
      ),
    );
    notifyListeners();
  }

  @override
  Future<void> selectEqPreset(String presetId) async {
    final preset = _presets.firstWhere(
      (p) => p.id == presetId,
      orElse: () => EqPreset.builtins.first,
    );
    _playback = _playback.copyWith(
      dsp: _playback.dsp.copyWith(
        equalizer: _playback.dsp.equalizer.copyWith(
          enabled: true,
          preampDb: preset.preampDb,
          bandsDb: List<double>.from(preset.bandsDb),
        ),
        activePresetId: preset.id,
        presets: List<EqPreset>.unmodifiable(_presets),
      ),
    );
    notifyListeners();
  }

  @override
  Future<void> saveCustomEqPreset({
    required String id,
    required String name,
    required double preampDb,
    required List<double> bandsDb,
  }) async {
    final cleanId = id.trim();
    final cleanName = name.trim();
    if (cleanId.isEmpty || cleanName.isEmpty) return;
    final preset = EqPreset(
      id: cleanId,
      name: cleanName,
      preampDb: preampDb.clamp(-12.0, 12.0),
      bandsDb: List<double>.generate(
        EqualizerConfig.frequenciesHz.length,
        (i) => (i < bandsDb.length ? bandsDb[i] : 0.0).clamp(-12.0, 12.0),
      ),
      isBuiltin: false,
    );
    final existingIdx = _presets.indexWhere((p) => p.id == cleanId);
    if (existingIdx >= 0) {
      if (!_presets[existingIdx].isBuiltin) {
        _presets[existingIdx] = preset;
      }
    } else {
      _presets.add(preset);
    }
    _playback = _playback.copyWith(
      dsp: _playback.dsp.copyWith(
        presets: List<EqPreset>.unmodifiable(_presets),
      ),
    );
    notifyListeners();
  }

  @override
  Future<void> deleteCustomEqPreset(String id) async {
    _presets.removeWhere((p) => !p.isBuiltin && p.id == id);
    final clearActive = _playback.dsp.activePresetId == id;
    _playback = _playback.copyWith(
      dsp: _playback.dsp.copyWith(
        clearActivePreset: clearActive,
        presets: List<EqPreset>.unmodifiable(_presets),
      ),
    );
    notifyListeners();
  }

  @override
  Future<void> setPlaybackSpeed(double speed) async {
    final clamped = speed.isFinite ? speed.clamp(0.5, 2.0) : 1.0;
    _playback = _playback.copyWith(playbackSpeed: clamped);
    notifyListeners();
  }

  @override
  Future<void> setPlaybackSpeedScope(bool perTrack) async {
    _playback = _playback.copyWith(
      dsp: _playback.dsp.copyWith(speedPerTrack: perTrack),
    );
    notifyListeners();
  }

  @override
  Future<void> setHighQualityResampler(bool enabled) async {
    _playback = _playback.copyWith(
      dsp: _playback.dsp.copyWith(highQualityResampler: enabled),
    );
    notifyListeners();
  }

  @override
  Future<void> removeFromQueue(int index) async {
    final list = List<MusicTrack>.from(_playback.queue.tracks);
    if (index < 0 || index >= list.length) return;
    final oldCur = _playback.queue.currentIndex;
    final removedWasCurrent = oldCur != null && index == oldCur;
    final wasActivePlayback = _playback.state == PlaybackState.playing ||
        _playback.state == PlaybackState.buffering;

    list.removeAt(index);

    if (list.isEmpty) {
      await setQueue(const [], startIndex: null);
      if (_playback.currentTrack != null ||
          _playback.state != PlaybackState.idle) {
        _playback = _playback.copyWith(
          state: PlaybackState.idle,
          clearCurrentTrack: true,
          positionMs: 0,
          durationMs: 0,
          bufferedBytes: 0,
          clearError: true,
          clearHandoffNotice: true,
        );
        notifyListeners();
      }
      return;
    }

    if (removedWasCurrent) {
      final nextIdx = index < list.length ? index : list.length - 1;
      await setQueue(list, startIndex: nextIdx);
      if (wasActivePlayback) {
        await jumpToQueueIndex(nextIdx);
      } else {
        final replacement = list[nextIdx];
        _playback = _playback.copyWith(
          state: PlaybackState.paused,
          currentTrack: replacement,
          positionMs: 0,
          durationMs: replacement.durationMs ?? 0,
          bufferedBytes: 0,
          clearError: true,
          clearHandoffNotice: true,
        );
        notifyListeners();
      }
      return;
    }

    var cur = oldCur;
    if (cur != null) {
      if (index < cur) {
        cur -= 1;
      } else if (cur >= list.length) {
        cur = list.length - 1;
      }
    }
    await setQueue(list, startIndex: cur);
  }

  @override
  Future<void> reorderQueue(int oldIndex, int newIndex) async {
    final list = List<MusicTrack>.from(_playback.queue.tracks);
    if (oldIndex < 0 || oldIndex >= list.length) return;
    final activeId = _playback.queue.currentIndex != null &&
            _playback.queue.currentIndex! < list.length
        ? list[_playback.queue.currentIndex!].id
        : null;
    final moved = list.removeAt(oldIndex);
    final target = newIndex.clamp(0, list.length);
    list.insert(target, moved);
    final nextIdx =
        activeId == null ? null : list.indexWhere((t) => t.id == activeId);
    await setQueue(
      list,
      startIndex: nextIdx != null && nextIdx >= 0 ? nextIdx : null,
    );
  }

  @override
  Future<void> jumpToQueueIndex(int index) async {
    final list = _playback.queue.tracks;
    if (index < 0 || index >= list.length) return;
    await playTrack(list[index], queue: list);
  }

  @override
  Future<void> setPlaybackMode({bool? shuffle, QueueRepeatMode? repeatMode}) async {
    _playback = _playback.copyWith(
      queue: _playback.queue.copyWith(
        shuffle: shuffle ?? _playback.queue.shuffle,
        repeatMode: repeatMode ?? _playback.queue.repeatMode,
      ),
    );
    notifyListeners();
  }

  @override
  Future<void> togglePlayPause() async {
    final current = _playback.currentTrack;
    if (current == null) {
      if (_playback.queue.tracks.isNotEmpty) {
        final idx = (_playback.queue.currentIndex ?? 0)
            .clamp(0, _playback.queue.tracks.length - 1);
        await jumpToQueueIndex(idx);
      }
      return;
    }
    if (isYouTubeTrack(current) &&
        _youtubePlaybackMode == YouTubePlaybackMode.handoffToYouTubeMusic) {
      await openYouTubeTrackInApp(current);
      return;
    }
    if (_playback.state == PlaybackState.playing ||
        _playback.state == PlaybackState.buffering) {
      await pause();
    } else if (_playback.state == PlaybackState.paused) {
      await resume();
    } else {
      await playTrack(current);
    }
  }

  @override
  Future<void> pause() async {
    if (_playback.currentTrack == null) return;
    _playback = _playback.copyWith(state: PlaybackState.paused);
    notifyListeners();
  }

  @override
  Future<void> resume() async {
    if (_playback.currentTrack == null) return;
    _playback = _playback.copyWith(state: PlaybackState.playing);
    notifyListeners();
  }

  @override
  Future<void> stop() async {
    _playback = _playback.copyWith(state: PlaybackState.stopped, positionMs: 0);
    notifyListeners();
  }

  @override
  Future<void> nextTrack() async {
    final q = _playback.queue;
    if (q.tracks.isEmpty) return;
    final cur = q.currentIndex ?? 0;
    final nextIdx = cur + 1 < q.tracks.length
        ? cur + 1
        : (q.repeatMode != QueueRepeatMode.off ? 0 : null);
    if (nextIdx == null) return;
    await playTrack(q.tracks[nextIdx], queue: q.tracks);
  }

  @override
  Future<void> previousTrack() async {
    final q = _playback.queue;
    if (q.tracks.isEmpty) return;
    final cur = q.currentIndex ?? 0;
    final prevIdx = cur > 0
        ? cur - 1
        : (q.repeatMode == QueueRepeatMode.all ? q.tracks.length - 1 : 0);
    await playTrack(q.tracks[prevIdx], queue: q.tracks);
  }

  @override
  Future<void> seekMs(int positionMs) async {
    _playback = _playback.copyWith(positionMs: positionMs);
    notifyListeners();
  }

  @override
  Future<void> setVolume(double volume) async {
    final clamped = volume.clamp(0.0, 1.0);
    _playback = _playback.copyWith(volume: clamped);
    notifyListeners();
    if (_systemAudio.usesSystemVolume) {
      _softwareEngineVolume = 1.0 * _duckingGain;
      await _systemAudio.setSystemVolume(clamped);
    } else {
      _softwareEngineVolume = clamped * _duckingGain;
    }
  }

  @override
  Future<void> setDuckingGain(double scale) async {
    final clamped = scale.isFinite ? scale.clamp(0.0, 1.0) : 1.0;
    _duckingGain = clamped;
    final baseGain = _systemAudio.usesSystemVolume ? 1.0 : _playback.volume;
    _softwareEngineVolume = (baseGain * _duckingGain).clamp(0.0, 1.0);
    notifyListeners();
  }

  static const int _simulatedBytesPerPinnedTrack = 128 * 1024 * 1024;

  void _recalculateCacheStats({
    int? unpinnedBytes,
    int? unpinnedTrackCount,
    int? quotaBytes,
  }) {
    final nextQuota = (quotaBytes ?? _cacheStats.quotaBytes).clamp(
      CacheStatsModel.minQuotaBytes,
      CacheStatsModel.maxQuotaBytes,
    );
    var nextUnpinnedBytes = unpinnedBytes ?? _cacheStats.unpinnedBytes;
    var nextUnpinnedCount =
        unpinnedTrackCount ?? _cacheStats.unpinnedTrackCount;
    if (nextUnpinnedBytes > nextQuota) {
      nextUnpinnedBytes = nextQuota;
    }
    final nextPinnedBytes =
        _pinnedTrackIds.length * _simulatedBytesPerPinnedTrack;
    _cacheStats = CacheStatsModel(
      unpinnedBytes: nextUnpinnedBytes,
      pinnedBytes: nextPinnedBytes,
      totalBytes: nextUnpinnedBytes + nextPinnedBytes,
      quotaBytes: nextQuota,
      unpinnedTrackCount: nextUnpinnedCount,
      pinnedTrackCount: _pinnedTrackIds.length,
    );
  }

  @override
  Future<CacheStatsModel> refreshCacheStats() async {
    _recalculateCacheStats();
    notifyListeners();
    return _cacheStats;
  }

  @override
  Future<CacheStatsModel> setCacheQuotaBytes(int bytes) async {
    _recalculateCacheStats(quotaBytes: bytes);
    notifyListeners();
    return _cacheStats;
  }

  @override
  Future<CacheStatsModel> clearUnpinnedCache() async {
    _recalculateCacheStats(unpinnedBytes: 0, unpinnedTrackCount: 0);
    notifyListeners();
    return _cacheStats;
  }

  @override
  Future<CacheStatsModel> pinTrack(String trackId) async {
    _pinnedTrackIds.add(trackId);
    _recalculateCacheStats();
    notifyListeners();
    return _cacheStats;
  }

  @override
  Future<CacheStatsModel> unpinTrack(String trackId) async {
    _pinnedTrackIds.remove(trackId);
    _recalculateCacheStats();
    notifyListeners();
    return _cacheStats;
  }

  @override
  Future<CacheStatsModel> pinTracks(List<String> trackIds) async {
    _pinnedTrackIds.addAll(trackIds);
    _recalculateCacheStats();
    notifyListeners();
    return _cacheStats;
  }

  @override
  Future<CacheStatsModel> unpinTracks(List<String> trackIds) async {
    _pinnedTrackIds.removeAll(trackIds);
    _recalculateCacheStats();
    notifyListeners();
    return _cacheStats;
  }

  @override
  Future<List<String>> listPinnedTrackIds() async =>
      List.unmodifiable(_pinnedTrackIds);

  NetworkPolicySnapshotModel _computeNetworkSnapshot({
    required AppNetworkState state,
    required StreamingQualityPolicyModel policy,
  }) {
    final ewma = switch (state) {
      AppNetworkState.wifi => 24500,
      AppNetworkState.cellular => 3200,
      AppNetworkState.offline => 0,
    };
    final effective = switch (state) {
      AppNetworkState.wifi =>
        policy.wifiQuality == QualityTier.auto
            ? QualityTier.lossless
            : policy.wifiQuality,
      AppNetworkState.cellular =>
        policy.cellularQuality == QualityTier.auto
            ? QualityTier.standard
            : policy.cellularQuality,
      AppNetworkState.offline => QualityTier.low,
    };
    final prefetch = switch (state) {
      AppNetworkState.wifi => 3,
      AppNetworkState.cellular => policy.wifiOnlyPrefetch ? 0 : 1,
      AppNetworkState.offline => 0,
    };
    return NetworkPolicySnapshotModel(
      networkState: state,
      ewmaThroughputKbps: ewma,
      effectiveQuality: effective,
      recommendedPrefetchChunks: prefetch,
      policy: policy,
    );
  }

  @override
  Future<NetworkPolicySnapshotModel> refreshNetworkPolicy() async {
    notifyListeners();
    return _networkPolicy;
  }

  @override
  Future<NetworkPolicySnapshotModel> updateNetworkState(
    AppNetworkState state,
  ) async {
    _networkPolicy = _computeNetworkSnapshot(
      state: state,
      policy: _networkPolicy.policy,
    );
    notifyListeners();
    return _networkPolicy;
  }

  @override
  Future<NetworkPolicySnapshotModel> setStreamingQualityPolicy(
    StreamingQualityPolicyModel policy,
  ) async {
    _networkPolicy = _computeNetworkSnapshot(
      state: _networkPolicy.networkState,
      policy: policy,
    );
    notifyListeners();
    return _networkPolicy;
  }

  @override
  Future<String> exportAppBackupJson() async {
    final dsp = _playback.dsp;
    final policy = _networkPolicy.policy;
    final payload = <String, dynamic>{
      'version': 1,
      'exported_at_ms': DateTime.now().millisecondsSinceEpoch,
      'settings': {
        'replay_gain': {
          'mode': dsp.replayGain.mode.name,
          'preamp_db': dsp.replayGain.preampDb,
          'fallback_preamp_db': dsp.replayGain.fallbackPreampDb,
          'prevent_clipping': dsp.replayGain.preventClipping,
        },
        'equalizer': {
          'enabled': dsp.equalizer.enabled,
          'preamp_db': dsp.equalizer.preampDb,
          'bands_db': dsp.equalizer.bandsDb,
          'balance': dsp.equalizer.balance,
          'active_preset_id': dsp.activePresetId,
        },
        'custom_eq_presets': _presets
            .where((p) => !p.isBuiltin)
            .map(
              (p) => {
                'id': p.id,
                'name': p.name,
                'preamp_db': p.preampDb,
                'bands_db': p.bandsDb,
              },
            )
            .toList(),
        'playback_speed': _playback.playbackSpeed,
        'speed_per_track': dsp.speedPerTrack,
        'high_quality_resampler': dsp.highQualityResampler,
        'cache_quota_bytes': _cacheStats.quotaBytes,
        'streaming_policy': {
          'wifi_quality': policy.wifiQuality.id,
          'cellular_quality': policy.cellularQuality.id,
          'wifi_only_prefetch': policy.wifiOnlyPrefetch,
          'wifi_only_metadata_scan': policy.wifiOnlyMetadataScan,
          'cellular_hires_warning_mb': policy.cellularHiresWarningMb,
          'prefer_offline_cache': policy.preferOfflineCache,
        },
      },
      'playlists': _playlists
          .map(
            (pl) => {
              'id': pl.id,
              'name': pl.name,
              'description': pl.description,
              'track_ids': playlistTracks(pl.id).map((t) => t.id).toList(),
            },
          )
          .toList(),
      // Intentionally excludes plaintext credentials (passwords / S3 secrets / OAuth tokens).
      'sources': _sources
          .map(
            (s) => {
              'id': s.id,
              'kind': s.kind.name,
              'name': s.name,
              'endpoint': s.endpoint,
            },
          )
          .toList(),
    };
    return const JsonEncoder.withIndent('  ').convert(payload);
  }

  @override
  Future<BackupImportSummaryModel> importAppBackupJson(String payload) async {
    final decoded = jsonDecode(payload);
    if (decoded is! Map<String, dynamic>) {
      throw const FormatException('备份文件不是有效的 JSON 对象');
    }

    int settingsRestored = 0;
    int playlistsRestored = 0;
    int sourcesRestored = 0;
    int skippedSensitive = 0;

    const sensitiveKeys = {
      'password',
      'secret',
      'secret_access_key',
      'access_key_id',
      'access_token',
      'refresh_token',
      'client_secret',
      'token',
    };

    void countSensitive(Object? node) {
      if (node is Map) {
        for (final entry in node.entries) {
          final k = entry.key.toString().toLowerCase();
          if (sensitiveKeys.contains(k)) {
            skippedSensitive += 1;
          } else {
            countSensitive(entry.value);
          }
        }
      } else if (node is List) {
        for (final item in node) {
          countSensitive(item);
        }
      }
    }

    countSensitive(decoded);

    final settings = decoded['settings'];
    if (settings is Map<String, dynamic>) {
      final rg = settings['replay_gain'];
      if (rg is Map<String, dynamic>) {
        final modeStr = rg['mode'] as String? ?? 'off';
        final mode = ReplayGainMode.values.firstWhere(
          (m) => m.name == modeStr,
          orElse: () => ReplayGainMode.off,
        );
        await setReplayGainConfig(
          ReplayGainConfig(
            mode: mode,
            preampDb: (rg['preamp_db'] as num?)?.toDouble() ?? 0.0,
            fallbackPreampDb:
                (rg['fallback_preamp_db'] as num?)?.toDouble() ?? -4.0,
            preventClipping: rg['prevent_clipping'] != false,
          ),
        );
        settingsRestored += 1;
      }

      final customPresets = settings['custom_eq_presets'];
      if (customPresets is List) {
        for (final item in customPresets) {
          if (item is Map<String, dynamic>) {
            final id = item['id'] as String?;
            final name = item['name'] as String?;
            final rawBands = item['bands_db'];
            if (id != null && name != null && rawBands is List) {
              await saveCustomEqPreset(
                id: id,
                name: name,
                preampDb: (item['preamp_db'] as num?)?.toDouble() ?? 0.0,
                bandsDb: rawBands.map((e) => (e as num).toDouble()).toList(),
              );
            }
          }
        }
      }

      final eq = settings['equalizer'];
      if (eq is Map<String, dynamic>) {
        final rawBands = eq['bands_db'];
        final bands = rawBands is List
            ? rawBands.map((e) => (e as num).toDouble()).toList()
            : const <double>[0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        await setEqualizerConfig(
          EqualizerConfig(
            enabled: eq['enabled'] == true,
            preampDb: (eq['preamp_db'] as num?)?.toDouble() ?? 0.0,
            bandsDb: bands,
            balance: (eq['balance'] as num?)?.toDouble() ?? 0.0,
          ),
        );
        settingsRestored += 1;
      }

      final speed = settings['playback_speed'];
      if (speed is num) {
        await setPlaybackSpeed(speed.toDouble());
        settingsRestored += 1;
      }
      if (settings['speed_per_track'] is bool) {
        await setPlaybackSpeedScope(settings['speed_per_track'] as bool);
        settingsRestored += 1;
      }
      if (settings['high_quality_resampler'] is bool) {
        await setHighQualityResampler(
          settings['high_quality_resampler'] as bool,
        );
        settingsRestored += 1;
      }
      if (settings['cache_quota_bytes'] is num) {
        await setCacheQuotaBytes((settings['cache_quota_bytes'] as num).toInt());
        settingsRestored += 1;
      }
      final sp = settings['streaming_policy'];
      if (sp is Map<String, dynamic>) {
        await setStreamingQualityPolicy(
          StreamingQualityPolicyModel(
            wifiQuality: QualityTier.fromId(sp['wifi_quality'] as String?),
            cellularQuality:
                QualityTier.fromId(sp['cellular_quality'] as String?),
            wifiOnlyPrefetch: sp['wifi_only_prefetch'] != false,
            wifiOnlyMetadataScan: sp['wifi_only_metadata_scan'] != false,
            cellularHiresWarningMb:
                (sp['cellular_hires_warning_mb'] as num?)?.toInt() ?? 50,
            preferOfflineCache: sp['prefer_offline_cache'] != false,
          ),
        );
        settingsRestored += 1;
      }
    }

    final rawPlaylists = decoded['playlists'];
    if (rawPlaylists is List) {
      for (final item in rawPlaylists) {
        if (item is Map<String, dynamic>) {
          final id = item['id'] as String?;
          final name = item['name'] as String?;
          if (id != null && name != null && name.trim().isNotEmpty) {
            final exists = _playlists.any((p) => p.id == id);
            if (!exists) {
              _playlists.add(
                MusicPlaylist(
                  id: id,
                  name: name,
                  description: item['description'] as String?,
                ),
              );
            }
            playlistsRestored += 1;
          }
        }
      }
    }

    final rawSources = decoded['sources'];
    if (rawSources is List) {
      for (final item in rawSources) {
        if (item is Map<String, dynamic>) {
          final id = item['id'] as String?;
          final name = item['name'] as String?;
          final endpoint = item['endpoint'] as String? ?? '';
          final kindStr = item['kind'] as String? ?? 'local';
          if (id != null && name != null && name.trim().isNotEmpty) {
            final exists = _sources.any((s) => s.id == id);
            if (!exists) {
              final kind = SourceKind.values.firstWhere(
                (k) => k.name == kindStr,
                orElse: () => SourceKind.local,
              );
              _sources.add(
                MusicSource(
                  id: id,
                  kind: kind,
                  name: name,
                  endpoint: endpoint,
                ),
              );
            }
            sourcesRestored += 1;
          }
        }
      }
    }

    notifyListeners();
    return BackupImportSummaryModel(
      settingsRestored: settingsRestored,
      playlistsRestored: playlistsRestored,
      sourcesRestored: sourcesRestored,
      skippedSensitiveFields: skippedSensitive,
    );
  }

  @override
  Future<String> backupConfigToWebdav({
    required String sourceId,
    required String remotePath,
  }) async {
    final matching = _sources.where(
      (s) => s.id == sourceId && s.kind == SourceKind.webdav,
    );
    if (matching.isEmpty) {
      throw StateError('未找到指定的 WebDAV 音源 ($sourceId)');
    }
    final cleanPath =
        remotePath.trim().isEmpty ? '/open-music-backup.json' : remotePath.trim();
    final jsonPayload = await exportAppBackupJson();
    _webdavBackups['$sourceId::$cleanPath'] = jsonPayload;
    return cleanPath;
  }

  @override
  Future<BackupImportSummaryModel> restoreConfigFromWebdav({
    required String sourceId,
    required String remotePath,
  }) async {
    final cleanPath =
        remotePath.trim().isEmpty ? '/open-music-backup.json' : remotePath.trim();
    final payload = _webdavBackups['$sourceId::$cleanPath'];
    if (payload == null) {
      throw StateError('WebDAV 路径 $cleanPath 上未找到备份文件');
    }
    return importAppBackupJson(payload);
  }

  @override
  void dispose() {
    if (_systemAudio.usesSystemVolume) {
      _systemAudio.removeVolumeListener(_onSystemVolumeChanged);
      _systemAudio.removeRouteListener(_onAudioRouteChanged);
    }
    super.dispose();
  }
}
