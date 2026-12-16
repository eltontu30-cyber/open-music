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
  String? artworkPathForHash(String? hash);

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
  Future<void> deletePlaylist(String playlistId);
  Future<List<MusicTrack>> loadPlaylistTracks(String playlistId);
  Future<void> addTrackToPlaylist(String playlistId, String trackId);
  Future<void> removeTrackFromPlaylist(String playlistId, int position);
  Future<MusicPlaylist> importYouTubePlaylist(String urlOrId, {String? name});

  Future<void> playTrack(MusicTrack track, {List<MusicTrack>? queue});
  Future<void> setQueue(List<MusicTrack> queueTracks, {int? startIndex});
  Future<void> removeFromQueue(int index);
  Future<void> reorderQueue(int oldIndex, int newIndex);
  Future<void> jumpToQueueIndex(int index);
  Future<void> setPlaybackMode({bool? shuffle, QueueRepeatMode? repeatMode});

  Future<void> togglePlayPause();
  Future<void> pause();
  Future<void> resume();
  Future<void> stop();
  Future<void> nextTrack();
  Future<void> previousTrack();
  Future<void> seekMs(int positionMs);
  Future<void> setVolume(double volume);
}

// ============================================================================
// Production Rust FFI Client (flutter_rust_bridge v2)
// ============================================================================

class RustFfiEngineClient extends OpenMusicEngineClient {
  RustFfiEngineClient._({
    SecureTokenStore? tokenStore,
  }) : _tokenStore = tokenStore ?? defaultTokenStore();

  static bool _rustLibInitialized = false;

  static SecureTokenStore defaultTokenStore() {
    if (!kIsWeb && Platform.isIOS) {
      return const IosKeychainTokenStore();
    }
    return const RustVaultTokenStore();
  }

  final SecureTokenStore _tokenStore;
  final List<MusicSource> _sources = [];
  final List<MusicTrack> _tracks = [];
  final List<MusicPlaylist> _playlists = [];
  final Map<String, List<MusicTrack>> _playlistTracks = {};
  final Map<String, String> _artworkPaths = {};

  PlaybackSnapshot _playback = const PlaybackSnapshot();
  ScanProgressModel? _activeScan;
  bool _isYouTubeEnabled = false;
  bool _initialized = false;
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
  }) async {
    if (!_rustLibInitialized) {
      final lib = externalLibrary ?? defaultExternalLibrary();
      await RustLib.init(externalLibrary: lib);
      _rustLibInitialized = true;
    }

    final client = RustFfiEngineClient._(tokenStore: tokenStore);
    final resolvedDir = dataDir ??
        p.join((await getApplicationSupportDirectory()).path, 'open_music');
    await rust_api.initApp(dataDir: resolvedDir);
    client._isYouTubeEnabled = rust_api.isYoutubeEnabled();
    await client._hydrateTokensFromStorage();
    await client._subscribePlaybackStream();
    await client.refreshAll();
    client._initialized = true;
    client.notifyListeners();
    return client;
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
        _playback = _playback.copyWith(
          state: _mapPlaybackState(state),
          clearError: state != rust_api.PlaybackStateDto.error,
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
          _playback = _playback.copyWith(clearCurrentTrack: true);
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
          );
        }
        notifyListeners();
      },
      trackFinished: (_) {
        // Single-owner queue lives in Rust: Rust automatically advances and
        // emits TrackChanged + QueueUpdated without Flutter triggering nextTrack().
      },
      queueUpdated: (queue) {
        _playback = _playback.copyWith(queue: _mapQueue(queue));
        notifyListeners();
      },
      error: (message) {
        _playback = _playback.copyWith(
          state: PlaybackState.error,
          lastError: formatPlaybackError(message, isYouTube: _isYouTubeTrack(_playback.currentTrack)),
        );
        notifyListeners();
      },
    );
  }

  bool _isYouTubeTrack(MusicTrack? track) {
    if (track == null) return false;
    for (final src in _sources) {
      if (src.id == track.sourceId) {
        return src.kind == SourceKind.youtube;
      }
    }
    return false;
  }

  static String formatPlaybackError(String raw, {required bool isYouTube}) {
    final lower = raw.toLowerCase();
    if (isYouTube &&
        (lower.contains('403') ||
            lower.contains('forbidden') ||
            lower.contains('login_required') ||
            lower.contains('authentication failed'))) {
      return 'YouTube 限制了该曲目直连音频流 (HTTP 403)，无法在 App 内直接播放；未受限曲目或云盘/本地音源可正常播放。';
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

  @override
  Future<void> refreshAll() async {
    final srcs = await rust_api.listSources();
    final trks = await rust_api.listTracks(limit: 5000, offset: 0);
    final pls = await rust_api.listPlaylists();
    final queue = await rust_api.getQueueSnapshot();

    _sources
      ..clear()
      ..addAll(srcs.map(_mapSource));
    _tracks
      ..clear()
      ..addAll(trks.map(_mapTrack));
    _playlists
      ..clear()
      ..addAll(pls.map(_mapPlaylist));
    _playback = _playback.copyWith(queue: _mapQueue(queue));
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
    await refreshAll();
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
  Future<void> removeTrackFromPlaylist(String playlistId, int position) async {
    await rust_api.removeTrackFromPlaylist(
      playlistId: playlistId,
      position: position,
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

  @override
  Future<void> playTrack(MusicTrack track, {List<MusicTrack>? queue}) async {
    if (queue != null && queue.isNotEmpty) {
      final idx = queue.indexWhere((t) => t.id == track.id);
      await rust_api.setQueue(
        trackIds: queue.map((t) => t.id).toList(),
        startIndex: idx >= 0 ? idx : 0,
      );
    }
    try {
      await rust_api.playTrack(trackId: track.id);
    } catch (e) {
      _playback = _playback.copyWith(
        state: PlaybackState.error,
        currentTrack: track,
        lastError: formatPlaybackError(
          e.toString(),
          isYouTube: _isYouTubeTrack(track),
        ),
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
    _playback = _playback.copyWith(queue: _mapQueue(snap));
    notifyListeners();
  }

  @override
  Future<void> removeFromQueue(int index) async {
    final current = List<MusicTrack>.from(_playback.queue.tracks);
    if (index < 0 || index >= current.length) return;
    current.removeAt(index);
    var curIdx = _playback.queue.currentIndex;
    if (current.isEmpty) {
      curIdx = null;
    } else if (curIdx != null) {
      if (index < curIdx) {
        curIdx -= 1;
      } else if (curIdx >= current.length) {
        curIdx = current.length - 1;
      }
    }
    await setQueue(current, startIndex: curIdx);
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
    final qTracks = _playback.queue.tracks;
    if (index < 0 || index >= qTracks.length) return;
    await setQueue(qTracks, startIndex: index);
    final target = qTracks[index];
    try {
      await rust_api.playTrack(trackId: target.id);
    } catch (e) {
      _playback = _playback.copyWith(
        state: PlaybackState.error,
        currentTrack: target,
        lastError: formatPlaybackError(
          e.toString(),
          isYouTube: _isYouTubeTrack(target),
        ),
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
    if (_playback.currentTrack == null) return;
    if (_playback.state == PlaybackState.playing) {
      await pause();
    } else {
      await resume();
    }
  }

  @override
  Future<void> pause() async {
    await rust_api.sendAudioCommand(cmd: const rust_api.AudioCommandDto.pause());
  }

  @override
  Future<void> resume() async {
    await rust_api.sendAudioCommand(cmd: const rust_api.AudioCommandDto.resume());
  }

  @override
  Future<void> stop() async {
    await rust_api.sendAudioCommand(cmd: const rust_api.AudioCommandDto.stop());
  }

  @override
  Future<void> nextTrack() async {
    try {
      await rust_api.nextTrack();
    } catch (e) {
      _playback = _playback.copyWith(
        state: PlaybackState.error,
        lastError: formatPlaybackError(
          e.toString(),
          isYouTube: _isYouTubeTrack(_playback.currentTrack),
        ),
      );
      notifyListeners();
    }
  }

  @override
  Future<void> previousTrack() async {
    try {
      await rust_api.previousTrack();
    } catch (e) {
      _playback = _playback.copyWith(
        state: PlaybackState.error,
        lastError: formatPlaybackError(
          e.toString(),
          isYouTube: _isYouTubeTrack(_playback.currentTrack),
        ),
      );
      notifyListeners();
    }
  }

  @override
  Future<void> seekMs(int positionMs) async {
    await rust_api.sendAudioCommand(
      cmd: rust_api.AudioCommandDto.seekMs(positionMs: BigInt.from(positionMs)),
    );
  }

  @override
  Future<void> setVolume(double volume) async {
    final clamped = volume.clamp(0.0, 1.0);
    _playback = _playback.copyWith(volume: clamped);
    notifyListeners();
    await rust_api.sendAudioCommand(
      cmd: rust_api.AudioCommandDto.setVolume(volume: clamped),
    );
  }

  @override
  void dispose() {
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
}

// ============================================================================
// Headless In-Memory Test Double (No DLL / No cpal required in `flutter test`)
// ============================================================================

class InMemoryEngineClient extends OpenMusicEngineClient {
  InMemoryEngineClient({this.youtubeEnabled = true});

  final bool youtubeEnabled;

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
  PlaybackSnapshot _playback = const PlaybackSnapshot();
  ScanProgressModel? _activeScan;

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
  Future<MusicPlaylist> importYouTubePlaylist(
    String urlOrId, {
    String? name,
  }) async {
    if (!youtubeEnabled) {
      throw StateError('YouTube source feature is disabled');
    }
    final pl = MusicPlaylist(
      id: 'pl-yt-${_playlists.length + 1}',
      name: (name != null && name.isNotEmpty) ? name : 'YouTube Playlist',
      externalId: urlOrId,
    );
    _playlists.insert(0, pl);
    _playlistTracks[pl.id] = [];
    notifyListeners();
    return pl;
  }

  @override
  Future<void> playTrack(MusicTrack track, {List<MusicTrack>? queue}) async {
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

    _playback = _playback.copyWith(
      state: PlaybackState.playing,
      currentTrack: track,
      positionMs: 0,
      durationMs: track.durationMs ?? 0,
      bufferedBytes: 1024 * 512,
      totalBytes: 1024 * 1024,
      queue: nextQueue,
      clearError: true,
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
  Future<void> removeFromQueue(int index) async {
    final list = List<MusicTrack>.from(_playback.queue.tracks);
    if (index < 0 || index >= list.length) return;
    list.removeAt(index);
    var cur = _playback.queue.currentIndex;
    if (list.isEmpty) {
      cur = null;
    } else if (cur != null) {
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
    if (_playback.currentTrack == null) return;
    final next = _playback.state == PlaybackState.playing
        ? PlaybackState.paused
        : PlaybackState.playing;
    _playback = _playback.copyWith(state: next);
    notifyListeners();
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
    _playback = _playback.copyWith(volume: volume.clamp(0.0, 1.0));
    notifyListeners();
  }
}
