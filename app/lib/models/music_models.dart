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
    this.rgTrackGainDb,
    this.rgTrackPeak,
    this.rgAlbumGainDb,
    this.rgAlbumPeak,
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
  final double? rgTrackGainDb;
  final double? rgTrackPeak;
  final double? rgAlbumGainDb;
  final double? rgAlbumPeak;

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

  /// Compact badge label suited for narrow mobile track subtitles (e.g. `FLAC 24/96`).
  String get compactQualityLabel {
    final c = (codec != null && codec!.isNotEmpty) ? codec! : 'AUDIO';
    if (bitDepth != null && sampleRate != null) {
      final khz = sampleRate! / 1000.0;
      final rateStr = khz == khz.roundToDouble()
          ? '${khz.toInt()}'
          : khz.toStringAsFixed(1);
      return '$c $bitDepth/$rateStr';
    }
    if (sampleRate != null) {
      final khz = sampleRate! / 1000.0;
      final rateStr = khz == khz.roundToDouble()
          ? '${khz.toInt()}k'
          : '${khz.toStringAsFixed(1)}k';
      return '$c $rateStr';
    }
    return c;
  }

  /// True for studio-grade high-resolution lossless streams (>= 24-bit or >= 88.2 kHz).
  bool get isHiRes =>
      (bitDepth != null && bitDepth! >= 24) ||
      (sampleRate != null && sampleRate! >= 88200);

  /// Formatted `m:ss` duration string, or `null` when unknown.
  String? get formattedDuration {
    final ms = durationMs;
    if (ms == null || ms <= 0) return null;
    final totalSecs = (ms / 1000).floor().clamp(0, 86400);
    final mins = totalSecs ~/ 60;
    final secs = totalSecs % 60;
    return '$mins:${secs.toString().padLeft(2, '0')}';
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

enum AudioRouteType {
  speaker('扬声器'),
  airpods('AirPods'),
  bluetooth('蓝牙耳机'),
  headphones('有线耳机'),
  airplay('AirPlay'),
  usbAudio('USB 音频'),
  carAudio('车载音频'),
  unknown('音频输出');

  const AudioRouteType(this.fallbackLabel);
  final String fallbackLabel;

  static AudioRouteType fromId(String? id) {
    switch (id) {
      case 'speaker':
        return AudioRouteType.speaker;
      case 'airpods':
        return AudioRouteType.airpods;
      case 'bluetooth':
        return AudioRouteType.bluetooth;
      case 'headphones':
        return AudioRouteType.headphones;
      case 'airplay':
        return AudioRouteType.airplay;
      case 'usb_audio':
        return AudioRouteType.usbAudio;
      case 'car_audio':
        return AudioRouteType.carAudio;
      default:
        return AudioRouteType.unknown;
    }
  }
}

class AudioRouteInfo {
  const AudioRouteInfo({
    required this.name,
    required this.type,
    this.isExternal = false,
    this.isBluetooth = false,
    this.isAirPods = false,
  });

  final String name;
  final AudioRouteType type;
  final bool isExternal;
  final bool isBluetooth;
  final bool isAirPods;

  String get displayName =>
      name.trim().isNotEmpty ? name.trim() : type.fallbackLabel;

  static AudioRouteInfo? fromMap(Object? raw) {
    if (raw is! Map) return null;
    final type = AudioRouteType.fromId(raw['type'] as String?);
    final name = (raw['name'] as String?)?.trim() ?? '';
    return AudioRouteInfo(
      name: name.isNotEmpty ? name : type.fallbackLabel,
      type: type,
      isExternal: raw['isExternal'] == true,
      isBluetooth: raw['isBluetooth'] == true,
      isAirPods: raw['isAirPods'] == true || type == AudioRouteType.airpods,
    );
  }

  @override
  bool operator ==(Object other) {
    return identical(this, other) ||
        (other is AudioRouteInfo &&
            other.name == name &&
            other.type == type &&
            other.isExternal == isExternal &&
            other.isBluetooth == isBluetooth &&
            other.isAirPods == isAirPods);
  }

  @override
  int get hashCode =>
      Object.hash(name, type, isExternal, isBluetooth, isAirPods);
}

enum ReplayGainMode {
  off('关闭'),
  track('按单曲'),
  album('按专辑');

  const ReplayGainMode(this.label);
  final String label;
}

class ReplayGainConfig {
  const ReplayGainConfig({
    this.mode = ReplayGainMode.off,
    this.preampDb = 0.0,
    this.fallbackPreampDb = -4.0,
    this.preventClipping = true,
  });

  final ReplayGainMode mode;
  final double preampDb;
  final double fallbackPreampDb;
  final bool preventClipping;

  ReplayGainConfig copyWith({
    ReplayGainMode? mode,
    double? preampDb,
    double? fallbackPreampDb,
    bool? preventClipping,
  }) {
    return ReplayGainConfig(
      mode: mode ?? this.mode,
      preampDb: preampDb ?? this.preampDb,
      fallbackPreampDb: fallbackPreampDb ?? this.fallbackPreampDb,
      preventClipping: preventClipping ?? this.preventClipping,
    );
  }
}

class EqualizerConfig {
  const EqualizerConfig({
    this.enabled = false,
    this.preampDb = 0.0,
    this.bandsDb = const [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    this.balance = 0.0,
  });

  static const List<double> frequenciesHz = [
    32,
    64,
    125,
    250,
    500,
    1000,
    2000,
    4000,
    8000,
    16000,
  ];

  static const List<String> frequencyLabels = [
    '32',
    '64',
    '125',
    '250',
    '500',
    '1k',
    '2k',
    '4k',
    '8k',
    '16k',
  ];

  final bool enabled;
  final double preampDb;
  final List<double> bandsDb;
  final double balance;

  EqualizerConfig copyWith({
    bool? enabled,
    double? preampDb,
    List<double>? bandsDb,
    double? balance,
  }) {
    return EqualizerConfig(
      enabled: enabled ?? this.enabled,
      preampDb: preampDb ?? this.preampDb,
      bandsDb: bandsDb ?? this.bandsDb,
      balance: balance ?? this.balance,
    );
  }
}

class EqPreset {
  const EqPreset({
    required this.id,
    required this.name,
    required this.preampDb,
    required this.bandsDb,
    this.isBuiltin = false,
  });

  final String id;
  final String name;
  final double preampDb;
  final List<double> bandsDb;
  final bool isBuiltin;

  static const List<EqPreset> builtins = [
    EqPreset(
      id: 'flat',
      name: '平坦',
      preampDb: 0.0,
      bandsDb: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
      isBuiltin: true,
    ),
    EqPreset(
      id: 'bass_boost',
      name: '低音增强',
      preampDb: -2.0,
      bandsDb: [5.5, 4.5, 3.0, 1.5, 0, 0, 0, 0.5, 1.0, 1.0],
      isBuiltin: true,
    ),
    EqPreset(
      id: 'vocal',
      name: '人声突出',
      preampDb: -1.5,
      bandsDb: [-2.0, -1.5, -0.5, 1.0, 3.0, 4.0, 3.5, 2.0, 0.5, -0.5],
      isBuiltin: true,
    ),
    EqPreset(
      id: 'pop',
      name: '流行',
      preampDb: -1.5,
      bandsDb: [-1.0, 1.5, 3.0, 3.5, 2.0, 0, -1.0, -0.5, 1.5, 2.5],
      isBuiltin: true,
    ),
    EqPreset(
      id: 'rock',
      name: '摇滚',
      preampDb: -2.0,
      bandsDb: [4.0, 3.0, 1.5, -0.5, -1.5, 0.5, 2.5, 3.5, 4.0, 3.5],
      isBuiltin: true,
    ),
    EqPreset(
      id: 'classical',
      name: '古典',
      preampDb: -1.5,
      bandsDb: [3.5, 2.5, 1.5, 0.5, -1.0, -1.0, 0, 1.5, 2.5, 3.5],
      isBuiltin: true,
    ),
    EqPreset(
      id: 'late_night',
      name: '深夜模式',
      preampDb: -1.0,
      bandsDb: [-3.0, -2.0, 0.5, 2.0, 2.5, 2.0, 1.0, 0, -1.5, -2.5],
      isBuiltin: true,
    ),
  ];
}

class AudioDspState {
  const AudioDspState({
    this.replayGain = const ReplayGainConfig(),
    this.equalizer = const EqualizerConfig(),
    this.gapless = false,
    this.crossfadeMs = 0,
    this.highQualityResampler = true,
    this.speedPerTrack = false,
    this.activePresetId = 'flat',
    this.presets = EqPreset.builtins,
  });

  final ReplayGainConfig replayGain;
  final EqualizerConfig equalizer;
  final bool gapless;
  final int crossfadeMs;
  final bool highQualityResampler;
  final bool speedPerTrack;
  final String? activePresetId;
  final List<EqPreset> presets;

  String? get activePresetName {
    final id = activePresetId;
    if (id == null) return null;
    for (final p in presets) {
      if (p.id == id) return p.name;
    }
    return null;
  }

  AudioDspState copyWith({
    ReplayGainConfig? replayGain,
    EqualizerConfig? equalizer,
    bool? gapless,
    int? crossfadeMs,
    bool? highQualityResampler,
    bool? speedPerTrack,
    String? activePresetId,
    bool clearActivePreset = false,
    List<EqPreset>? presets,
  }) {
    return AudioDspState(
      replayGain: replayGain ?? this.replayGain,
      equalizer: equalizer ?? this.equalizer,
      gapless: gapless ?? this.gapless,
      crossfadeMs: crossfadeMs ?? this.crossfadeMs,
      highQualityResampler: highQualityResampler ?? this.highQualityResampler,
      speedPerTrack: speedPerTrack ?? this.speedPerTrack,
      activePresetId:
          clearActivePreset ? null : (activePresetId ?? this.activePresetId),
      presets: presets ?? this.presets,
    );
  }
}

class PlaybackContext {
  const PlaybackContext({
    required this.type,
    required this.id,
    required this.label,
  });

  final String type;
  final String id;
  final String label;

  String get typeLabel {
    switch (type) {
      case 'playlist':
        return '歌单';
      case 'album':
        return '专辑';
      case 'artist':
        return '歌手';
      case 'folder':
        return '文件夹';
      default:
        return '曲库';
    }
  }

  @override
  bool operator ==(Object other) {
    return identical(this, other) ||
        (other is PlaybackContext &&
            other.type == type &&
            other.id == id &&
            other.label == label);
  }

  @override
  int get hashCode => Object.hash(type, id, label);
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
    this.volume = 1.0,
    this.playbackSpeed = 1.0,
    this.dsp = const AudioDspState(),
    this.context,
    this.usesSystemVolume = false,
    this.audioRoute,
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
  final double playbackSpeed;
  final AudioDspState dsp;
  final PlaybackContext? context;
  final bool usesSystemVolume;
  final AudioRouteInfo? audioRoute;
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
    double? playbackSpeed,
    AudioDspState? dsp,
    PlaybackContext? context,
    bool clearContext = false,
    bool? usesSystemVolume,
    AudioRouteInfo? audioRoute,
    bool clearAudioRoute = false,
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
      playbackSpeed: playbackSpeed ?? this.playbackSpeed,
      dsp: dsp ?? this.dsp,
      context: clearContext ? null : (context ?? this.context),
      usesSystemVolume: usesSystemVolume ?? this.usesSystemVolume,
      audioRoute: clearAudioRoute ? null : (audioRoute ?? this.audioRoute),
      queue: queue ?? this.queue,
      lastError: clearError ? null : (lastError ?? this.lastError),
      handoffNotice: clearHandoffNotice
          ? null
          : (handoffNotice ?? this.handoffNotice),
    );
  }
}

// ============================================================================
// Phase 3B Models: Offline Cache, Adaptive Bitrate Network Policy & Backups
// ============================================================================

class CacheStatsModel {
  const CacheStatsModel({
    this.unpinnedBytes = 0,
    this.pinnedBytes = 0,
    this.totalBytes = 0,
    this.quotaBytes = defaultQuotaBytes,
    this.unpinnedTrackCount = 0,
    this.pinnedTrackCount = 0,
  });

  static const int minQuotaBytes = 512 * 1024 * 1024; // 512 MiB
  static const int defaultQuotaBytes = 2 * 1024 * 1024 * 1024; // 2 GiB
  static const int maxQuotaBytes = 20 * 1024 * 1024 * 1024; // 20 GiB

  final int unpinnedBytes;
  final int pinnedBytes;
  final int totalBytes;
  final int quotaBytes;
  final int unpinnedTrackCount;
  final int pinnedTrackCount;

  /// Denominator used for stacked progress bar rendering (never smaller than total).
  int get visualCapacityBytes {
    final cap = quotaBytes > 0 ? quotaBytes : defaultQuotaBytes;
    return totalBytes > cap ? totalBytes : cap;
  }

  double get pinnedFraction => visualCapacityBytes <= 0
      ? 0.0
      : (pinnedBytes / visualCapacityBytes).clamp(0.0, 1.0);

  double get unpinnedFraction => visualCapacityBytes <= 0
      ? 0.0
      : (unpinnedBytes / visualCapacityBytes).clamp(0.0, 1.0 - pinnedFraction);

  double get unpinnedQuotaUsageRatio =>
      quotaBytes <= 0 ? 0.0 : (unpinnedBytes / quotaBytes).clamp(0.0, 1.0);

  static String formatBytes(int bytes) {
    if (bytes <= 0) return '0 B';
    const kib = 1024.0;
    const mib = kib * 1024.0;
    const gib = mib * 1024.0;
    if (bytes >= gib) {
      return '${(bytes / gib).toStringAsFixed(2)} GiB';
    }
    if (bytes >= mib) {
      return '${(bytes / mib).toStringAsFixed(1)} MiB';
    }
    if (bytes >= kib) {
      return '${(bytes / kib).toStringAsFixed(0)} KiB';
    }
    return '$bytes B';
  }

  CacheStatsModel copyWith({
    int? unpinnedBytes,
    int? pinnedBytes,
    int? totalBytes,
    int? quotaBytes,
    int? unpinnedTrackCount,
    int? pinnedTrackCount,
  }) {
    return CacheStatsModel(
      unpinnedBytes: unpinnedBytes ?? this.unpinnedBytes,
      pinnedBytes: pinnedBytes ?? this.pinnedBytes,
      totalBytes: totalBytes ?? this.totalBytes,
      quotaBytes: quotaBytes ?? this.quotaBytes,
      unpinnedTrackCount: unpinnedTrackCount ?? this.unpinnedTrackCount,
      pinnedTrackCount: pinnedTrackCount ?? this.pinnedTrackCount,
    );
  }

  @override
  bool operator ==(Object other) {
    return identical(this, other) ||
        (other is CacheStatsModel &&
            other.unpinnedBytes == unpinnedBytes &&
            other.pinnedBytes == pinnedBytes &&
            other.totalBytes == totalBytes &&
            other.quotaBytes == quotaBytes &&
            other.unpinnedTrackCount == unpinnedTrackCount &&
            other.pinnedTrackCount == pinnedTrackCount);
  }

  @override
  int get hashCode => Object.hash(
        unpinnedBytes,
        pinnedBytes,
        totalBytes,
        quotaBytes,
        unpinnedTrackCount,
        pinnedTrackCount,
      );
}

enum AppNetworkState {
  wifi('wifi', 'Wi-Fi'),
  cellular('cellular', '蜂窝网络'),
  offline('offline', '离线');

  const AppNetworkState(this.id, this.label);
  final String id;
  final String label;

  static AppNetworkState? tryFromId(String? raw) {
    switch (raw?.trim().toLowerCase()) {
      case 'wifi':
        return AppNetworkState.wifi;
      case 'cellular':
      case 'mobile':
        return AppNetworkState.cellular;
      case 'offline':
      case 'none':
        return AppNetworkState.offline;
      default:
        return null;
    }
  }

  static AppNetworkState fromId(String? raw) {
    return tryFromId(raw) ?? AppNetworkState.wifi;
  }
}

enum QualityTier {
  auto('auto', '自动'),
  lossless('lossless', '无损原盘'),
  high('high', '极高'),
  standard('standard', '标准'),
  low('low', '省流');

  const QualityTier(this.id, this.label);
  final String id;
  final String label;

  static QualityTier fromId(String? raw) {
    switch (raw?.trim().toLowerCase()) {
      case 'auto':
        return QualityTier.auto;
      case 'lossless':
        return QualityTier.lossless;
      case 'high':
        return QualityTier.high;
      case 'standard':
        return QualityTier.standard;
      case 'low':
        return QualityTier.low;
      default:
        return QualityTier.auto;
    }
  }
}

class StreamingQualityPolicyModel {
  const StreamingQualityPolicyModel({
    this.wifiQuality = QualityTier.lossless,
    this.cellularQuality = QualityTier.standard,
    this.wifiOnlyPrefetch = true,
    this.wifiOnlyMetadataScan = true,
    this.cellularHiresWarningMb = 50,
    this.preferOfflineCache = true,
  });

  final QualityTier wifiQuality;
  final QualityTier cellularQuality;
  final bool wifiOnlyPrefetch;
  final bool wifiOnlyMetadataScan;
  final int cellularHiresWarningMb;
  final bool preferOfflineCache;

  StreamingQualityPolicyModel copyWith({
    QualityTier? wifiQuality,
    QualityTier? cellularQuality,
    bool? wifiOnlyPrefetch,
    bool? wifiOnlyMetadataScan,
    int? cellularHiresWarningMb,
    bool? preferOfflineCache,
  }) {
    return StreamingQualityPolicyModel(
      wifiQuality: wifiQuality ?? this.wifiQuality,
      cellularQuality: cellularQuality ?? this.cellularQuality,
      wifiOnlyPrefetch: wifiOnlyPrefetch ?? this.wifiOnlyPrefetch,
      wifiOnlyMetadataScan: wifiOnlyMetadataScan ?? this.wifiOnlyMetadataScan,
      cellularHiresWarningMb:
          cellularHiresWarningMb ?? this.cellularHiresWarningMb,
      preferOfflineCache: preferOfflineCache ?? this.preferOfflineCache,
    );
  }

  @override
  bool operator ==(Object other) {
    return identical(this, other) ||
        (other is StreamingQualityPolicyModel &&
            other.wifiQuality == wifiQuality &&
            other.cellularQuality == cellularQuality &&
            other.wifiOnlyPrefetch == wifiOnlyPrefetch &&
            other.wifiOnlyMetadataScan == wifiOnlyMetadataScan &&
            other.cellularHiresWarningMb == cellularHiresWarningMb &&
            other.preferOfflineCache == preferOfflineCache);
  }

  @override
  int get hashCode => Object.hash(
        wifiQuality,
        cellularQuality,
        wifiOnlyPrefetch,
        wifiOnlyMetadataScan,
        cellularHiresWarningMb,
        preferOfflineCache,
      );
}

class NetworkPolicySnapshotModel {
  const NetworkPolicySnapshotModel({
    this.networkState = AppNetworkState.wifi,
    this.ewmaThroughputKbps = 0,
    this.effectiveQuality = QualityTier.lossless,
    this.recommendedPrefetchChunks = 3,
    this.policy = const StreamingQualityPolicyModel(),
  });

  final AppNetworkState networkState;
  final int ewmaThroughputKbps;
  final QualityTier effectiveQuality;
  final int recommendedPrefetchChunks;
  final StreamingQualityPolicyModel policy;

  NetworkPolicySnapshotModel copyWith({
    AppNetworkState? networkState,
    int? ewmaThroughputKbps,
    QualityTier? effectiveQuality,
    int? recommendedPrefetchChunks,
    StreamingQualityPolicyModel? policy,
  }) {
    return NetworkPolicySnapshotModel(
      networkState: networkState ?? this.networkState,
      ewmaThroughputKbps: ewmaThroughputKbps ?? this.ewmaThroughputKbps,
      effectiveQuality: effectiveQuality ?? this.effectiveQuality,
      recommendedPrefetchChunks:
          recommendedPrefetchChunks ?? this.recommendedPrefetchChunks,
      policy: policy ?? this.policy,
    );
  }

  @override
  bool operator ==(Object other) {
    return identical(this, other) ||
        (other is NetworkPolicySnapshotModel &&
            other.networkState == networkState &&
            other.ewmaThroughputKbps == ewmaThroughputKbps &&
            other.effectiveQuality == effectiveQuality &&
            other.recommendedPrefetchChunks == recommendedPrefetchChunks &&
            other.policy == policy);
  }

  @override
  int get hashCode => Object.hash(
        networkState,
        ewmaThroughputKbps,
        effectiveQuality,
        recommendedPrefetchChunks,
        policy,
      );
}

class BackupImportSummaryModel {
  const BackupImportSummaryModel({
    required this.settingsRestored,
    required this.playlistsRestored,
    required this.sourcesRestored,
    required this.skippedSensitiveFields,
  });

  final int settingsRestored;
  final int playlistsRestored;
  final int sourcesRestored;
  final int skippedSensitiveFields;

  String get formattedSummary =>
      '已恢复 $settingsRestored 项设置、$playlistsRestored 个歌单、$sourcesRestored 个音源'
      '${skippedSensitiveFields > 0 ? '（已安全忽略 $skippedSensitiveFields 个敏感凭据字段）' : ''}';

  @override
  bool operator ==(Object other) {
    return identical(this, other) ||
        (other is BackupImportSummaryModel &&
            other.settingsRestored == settingsRestored &&
            other.playlistsRestored == playlistsRestored &&
            other.sourcesRestored == sourcesRestored &&
            other.skippedSensitiveFields == skippedSensitiveFields);
  }

  @override
  int get hashCode => Object.hash(
        settingsRestored,
        playlistsRestored,
        sourcesRestored,
        skippedSensitiveFields,
      );
}
