// Dart domain models mirroring `crates/core-model` frozen contracts and
// `crates/ffi-bridge` FRB v2 DTOs.

enum SourceKind {
  local('Local'),
  webdav('WebDAV'),
  googleDrive('Google Drive'),
  oneDrive('OneDrive'),
  dropbox('Dropbox'),
  s3('S3'),
  youtube('YouTube');

  const SourceKind(this.label);
  final String label;
}

class MusicSource {
  const MusicSource({
    required this.id,
    required this.kind,
    required this.name,
    required this.endpoint,
    this.trackCount = 0,
    this.createdAtMs = 0,
    this.lastSyncedAtMs,
  });

  final String id;
  final SourceKind kind;
  final String name;
  final String endpoint;
  final int trackCount;
  final int createdAtMs;
  final int? lastSyncedAtMs;
}

class MusicTrack {
  const MusicTrack({
    required this.id,
    required this.sourceId,
    this.remoteKey = '',
    required this.title,
    this.artist,
    this.album,
    this.albumArtist,
    this.trackNumber,
    this.discNumber,
    this.year,
    this.genre,
    this.durationMs,
    this.codec,
    this.sampleRate,
    this.bitDepth,
    this.channels,
    this.bitrateKbps,
    this.artworkHash,
  });

  final String id;
  final String sourceId;
  final String remoteKey;
  final String title;
  final String? artist;
  final String? album;
  final String? albumArtist;
  final int? trackNumber;
  final int? discNumber;
  final int? year;
  final String? genre;
  final int? durationMs;
  final String? codec;
  final int? sampleRate;
  final int? bitDepth;
  final int? channels;
  final int? bitrateKbps;
  final String? artworkHash;

  String get audioQualityLabel {
    final parts = <String>[];
    if (codec != null && codec!.isNotEmpty) parts.add(codec!);
    if (bitDepth != null) parts.add('$bitDepth-bit');
    if (sampleRate != null) {
      final khz = sampleRate! / 1000.0;
      parts.add(
        khz == khz.roundToDouble()
            ? '${khz.toInt()} kHz'
            : '${khz.toStringAsFixed(1)} kHz',
      );
    }
    return parts.isEmpty ? 'AUDIO' : parts.join(' · ');
  }
}

class MusicPlaylist {
  const MusicPlaylist({
    required this.id,
    required this.name,
    this.description,
    this.sourceId,
    this.externalId,
    this.artworkHash,
    this.createdAtMs = 0,
    this.updatedAtMs = 0,
  });

  final String id;
  final String name;
  final String? description;
  final String? sourceId;
  final String? externalId;
  final String? artworkHash;
  final int createdAtMs;
  final int updatedAtMs;
}

class ScanProgressModel {
  const ScanProgressModel({
    required this.sourceId,
    this.scannedFiles = 0,
    this.updatedTracks = 0,
    this.skippedFiles = 0,
    this.failedFiles = 0,
    this.currentPath,
    this.isDone = false,
  });

  final String sourceId;
  final int scannedFiles;
  final int updatedTracks;
  final int skippedFiles;
  final int failedFiles;
  final String? currentPath;
  final bool isDone;
}

enum QueueRepeatMode {
  off('Off'),
  all('All'),
  one('One');

  const QueueRepeatMode(this.label);
  final String label;
}

class QueueSnapshot {
  const QueueSnapshot({
    this.tracks = const [],
    this.currentIndex,
    this.shuffle = false,
    this.repeatMode = QueueRepeatMode.off,
  });

  final List<MusicTrack> tracks;
  final int? currentIndex;
  final bool shuffle;
  final QueueRepeatMode repeatMode;

  QueueSnapshot copyWith({
    List<MusicTrack>? tracks,
    int? currentIndex,
    bool clearCurrentIndex = false,
    bool? shuffle,
    QueueRepeatMode? repeatMode,
  }) {
    return QueueSnapshot(
      tracks: tracks ?? this.tracks,
      currentIndex: clearCurrentIndex ? null : (currentIndex ?? this.currentIndex),
      shuffle: shuffle ?? this.shuffle,
      repeatMode: repeatMode ?? this.repeatMode,
    );
  }
}

class CloudOAuthStart {
  const CloudOAuthStart({
    required this.sessionId,
    required this.authorizeUrl,
    required this.state,
  });

  final String sessionId;
  final String authorizeUrl;
  final String state;
}

enum PlaybackState { idle, buffering, playing, paused, stopped, error }

class PlaybackSnapshot {
  const PlaybackSnapshot({
    this.state = PlaybackState.idle,
    this.currentTrack,
    this.positionMs = 0,
    this.durationMs = 0,
    this.bufferedBytes = 0,
    this.totalBytes,
    this.volume = 0.85,
    this.queue = const QueueSnapshot(),
    this.lastError,
    this.handoffNotice,
  });

  final PlaybackState state;
  final MusicTrack? currentTrack;
  final int positionMs;
  final int durationMs;
  final int bufferedBytes;
  final int? totalBytes;
  final double volume;
  final QueueSnapshot queue;
  final String? lastError;
  final String? handoffNotice;

  double get bufferedRatio {
    final total = totalBytes;
    if (total == null || total <= 0) return 0.0;
    return (bufferedBytes / total).clamp(0.0, 1.0);
  }

  PlaybackSnapshot copyWith({
    PlaybackState? state,
    MusicTrack? currentTrack,
    bool clearCurrentTrack = false,
    int? positionMs,
    int? durationMs,
    int? bufferedBytes,
    int? totalBytes,
    double? volume,
    QueueSnapshot? queue,
    String? lastError,
    bool clearError = false,
    String? handoffNotice,
    bool clearHandoffNotice = false,
  }) {
    return PlaybackSnapshot(
      state: state ?? this.state,
      currentTrack: clearCurrentTrack ? null : (currentTrack ?? this.currentTrack),
      positionMs: positionMs ?? this.positionMs,
      durationMs: durationMs ?? this.durationMs,
      bufferedBytes: bufferedBytes ?? this.bufferedBytes,
      totalBytes: totalBytes ?? this.totalBytes,
      volume: volume ?? this.volume,
      queue: queue ?? this.queue,
      lastError: clearError ? null : (lastError ?? this.lastError),
      handoffNotice: clearHandoffNotice
          ? null
          : (handoffNotice ?? this.handoffNotice),
    );
  }
}
