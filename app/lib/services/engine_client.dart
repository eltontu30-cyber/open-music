import 'package:flutter/foundation.dart';

import '../models/music_models.dart';

/// Client interface matching `crates/ffi-bridge::OpenMusicApp`.
///
/// Phase 2 `worker-ui` replaces `InMemoryEngineClient` with the generated
/// `flutter_rust_bridge` implementation without changing UI widgets.
abstract class OpenMusicEngineClient extends ChangeNotifier {
  List<MusicSource> get sources;
  List<MusicTrack> get tracks;
  PlaybackSnapshot get playback;

  List<MusicTrack> searchTracks(String query);
  Future<void> addLocalSource(String name, String rootPath);
  Future<void> addWebDavSource(String name, String baseUrl);
  Future<void> playTrack(MusicTrack track);
  Future<void> togglePlayPause();
  Future<void> seekMs(int positionMs);
  Future<void> setVolume(double volume);
}

class InMemoryEngineClient extends OpenMusicEngineClient {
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
      title: 'Nocturne in E-flat major, Op. 9 No. 2',
      artist: 'Frédéric Chopin',
      album: 'Complete Nocturnes',
      durationMs: 274000,
      codec: 'FLAC',
      sampleRate: 96000,
      bitDepth: 24,
    ),
    const MusicTrack(
      id: 'trk-2',
      sourceId: 'src-webdav-demo',
      title: 'Echoes (Live Studio Master)',
      artist: 'Pink Floyd',
      album: 'Meddle',
      durationMs: 1412000,
      codec: 'FLAC',
      sampleRate: 192000,
      bitDepth: 24,
    ),
    const MusicTrack(
      id: 'trk-3',
      sourceId: 'src-local-demo',
      title: 'Take Five',
      artist: 'The Dave Brubeck Quartet',
      album: 'Time Out',
      durationMs: 324000,
      codec: 'ALAC',
      sampleRate: 44100,
      bitDepth: 16,
    ),
  ];

  PlaybackSnapshot _playback = const PlaybackSnapshot();

  @override
  List<MusicSource> get sources => List.unmodifiable(_sources);

  @override
  List<MusicTrack> get tracks => List.unmodifiable(_tracks);

  @override
  PlaybackSnapshot get playback => _playback;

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
  Future<void> addWebDavSource(String name, String baseUrl) async {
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
  Future<void> playTrack(MusicTrack track) async {
    _playback = _playback.copyWith(
      state: PlaybackState.playing,
      currentTrack: track,
      positionMs: 0,
      durationMs: track.durationMs ?? 0,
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
