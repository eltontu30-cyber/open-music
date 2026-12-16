/// Dart domain models mirroring `crates/core-model` frozen contracts.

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
  });

  final String id;
  final SourceKind kind;
  final String name;
  final String endpoint;
  final int trackCount;
}

class MusicTrack {
  const MusicTrack({
    required this.id,
    required this.sourceId,
    required this.title,
    this.artist,
    this.album,
    this.durationMs,
    this.codec,
    this.sampleRate,
    this.bitDepth,
  });

  final String id;
  final String sourceId;
  final String title;
  final String? artist;
  final String? album;
  final int? durationMs;
  final String? codec;
  final int? sampleRate;
  final int? bitDepth;

  String get audioQualityLabel {
    final parts = <String>[];
    if (codec != null) parts.add(codec!);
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

enum PlaybackState { idle, buffering, playing, paused, stopped, error }

class PlaybackSnapshot {
  const PlaybackSnapshot({
    this.state = PlaybackState.idle,
    this.currentTrack,
    this.positionMs = 0,
    this.durationMs = 0,
    this.volume = 0.85,
  });

  final PlaybackState state;
  final MusicTrack? currentTrack;
  final int positionMs;
  final int durationMs;
  final double volume;

  PlaybackSnapshot copyWith({
    PlaybackState? state,
    MusicTrack? currentTrack,
    int? positionMs,
    int? durationMs,
    double? volume,
  }) {
    return PlaybackSnapshot(
      state: state ?? this.state,
      currentTrack: currentTrack ?? this.currentTrack,
      positionMs: positionMs ?? this.positionMs,
      durationMs: durationMs ?? this.durationMs,
      volume: volume ?? this.volume,
    );
  }
}
