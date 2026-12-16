import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:url_launcher/url_launcher.dart';

/// Controls how YouTube tracks and playlists are played when tapped in Open Music.
enum YouTubePlaybackMode {
  handoffToYouTubeMusic(
    id: 'handoff_to_youtube_music',
    shortLabel: '本机 YouTube Music',
    label: '接力到本机 YouTube Music（Premium 推荐）',
  ),
  inAppDirect(
    id: 'in_app_direct',
    shortLabel: 'App 内直连',
    label: '尝试 App 内直连（部分受限曲目可能 403）',
  );

  const YouTubePlaybackMode({
    required this.id,
    required this.shortLabel,
    required this.label,
  });

  final String id;
  final String shortLabel;
  final String label;

  static YouTubePlaybackMode fromId(String? raw) {
    for (final mode in values) {
      if (mode.id == raw) return mode;
    }
    return YouTubePlaybackMode.handoffToYouTubeMusic;
  }
}

/// Strategy through which a YouTube Music handoff URL was opened on the host OS.
enum YouTubeHandoffChannel {
  youtubeMusicApp('YouTube Music'),
  youtubeApp('YouTube'),
  browser('浏览器 / YouTube Music 网页版');

  const YouTubeHandoffChannel(this.label);
  final String label;
}

/// Outcome of a YouTube Music handoff attempt.
class YouTubeHandoffResult {
  const YouTubeHandoffResult({
    required this.launched,
    this.channel,
    this.uri,
    this.errorMessage,
  });

  const YouTubeHandoffResult.success({
    required YouTubeHandoffChannel this.channel,
    required Uri this.uri,
  })  : launched = true,
        errorMessage = null;

  const YouTubeHandoffResult.failure(
    String this.errorMessage, {
    this.uri,
  })  : launched = false,
        channel = null;

  final bool launched;
  final YouTubeHandoffChannel? channel;
  final Uri? uri;
  final String? errorMessage;

  String get userNotice {
    if (!launched) {
      return errorMessage ?? '无法打开本机 YouTube Music';
    }
    final via = channel?.label ?? 'YouTube Music';
    return '已交由本机 $via 播放';
  }
}

/// Pure URL builder & sanitizer for YouTube Music Universal Links and fallbacks.
class YouTubeHandoffUrls {
  static final RegExp _validIdPattern = RegExp(r'^[A-Za-z0-9_-]+$');

  /// Extracts a clean YouTube video ID from a `remoteKey` or YouTube watch URL.
  static String? normalizeVideoId(String? raw) {
    if (raw == null) return null;
    final trimmed = raw.trim().replaceFirst(RegExp(r'^/+'), '');
    if (trimmed.isEmpty) return null;
    if (_validIdPattern.hasMatch(trimmed)) return trimmed;

    final candidate = trimmed.contains('://') ? trimmed : 'https://$trimmed';
    final parsed = Uri.tryParse(candidate);
    if (parsed == null) return null;

    final fromQuery = parsed.queryParameters['v']?.trim();
    if (fromQuery != null && _validIdPattern.hasMatch(fromQuery)) {
      return fromQuery;
    }
    if (parsed.host.toLowerCase() == 'youtu.be' &&
        parsed.pathSegments.isNotEmpty) {
      final seg = parsed.pathSegments.first.trim();
      if (_validIdPattern.hasMatch(seg)) return seg;
    }
    return null;
  }

  /// Extracts a clean YouTube playlist ID from a raw ID or YouTube playlist URL.
  static String? normalizePlaylistId(String? raw) {
    if (raw == null) return null;
    final trimmed = raw.trim();
    if (trimmed.isEmpty) return null;
    if (_validIdPattern.hasMatch(trimmed)) return trimmed;

    final candidate = trimmed.contains('://') ? trimmed : 'https://$trimmed';
    final parsed = Uri.tryParse(candidate);
    final listId = parsed?.queryParameters['list']?.trim();
    if (listId != null && _validIdPattern.hasMatch(listId)) {
      return listId;
    }
    return null;
  }

  /// Universal Link targeting the YouTube Music app (or web PWA on desktop)
  /// for a specific song, optionally keeping its playlist queue context.
  static Uri? musicWatchUri({
    required String videoId,
    String? playlistId,
  }) {
    final vid = normalizeVideoId(videoId);
    if (vid == null) return null;
    final params = <String, String>{'v': vid};
    final pid = normalizePlaylistId(playlistId);
    if (pid != null) {
      params['list'] = pid;
    }
    return Uri.https('music.youtube.com', '/watch', params);
  }

  /// Fallback Universal Link targeting the main YouTube app when YouTube Music
  /// is not installed on iOS.
  static Uri? youtubeWatchUri({
    required String videoId,
    String? playlistId,
  }) {
    final vid = normalizeVideoId(videoId);
    if (vid == null) return null;
    final params = <String, String>{'v': vid};
    final pid = normalizePlaylistId(playlistId);
    if (pid != null) {
      params['list'] = pid;
    }
    return Uri.https('www.youtube.com', '/watch', params);
  }

  /// Universal Link opening an entire playlist in YouTube Music.
  static Uri? musicPlaylistUri(String playlistId) {
    final pid = normalizePlaylistId(playlistId);
    if (pid == null) return null;
    return Uri.https('music.youtube.com', '/playlist', {'list': pid});
  }

  /// Fallback Universal Link opening an entire playlist in the main YouTube app.
  static Uri? youtubePlaylistUri(String playlistId) {
    final pid = normalizePlaylistId(playlistId);
    if (pid == null) return null;
    return Uri.https('www.youtube.com', '/playlist', {'list': pid});
  }
}

/// Delegate matching `url_launcher`'s `launchUrl` signature for test injection.
typedef UrlLaunchDelegate = Future<bool> Function(Uri url, LaunchMode mode);

Future<bool> _defaultLaunchUrl(Uri url, LaunchMode mode) {
  return launchUrl(url, mode: mode);
}

bool _defaultIsIOS() => !kIsWeb && Platform.isIOS;

/// Launches YouTube tracks/playlists in the local signed-in YouTube Music app
/// (using Universal Links on iOS with graceful fallback, and the default
/// browser/PWA on desktop platforms).
class YouTubeMusicLauncher {
  YouTubeMusicLauncher({
    UrlLaunchDelegate? launchDelegate,
    bool Function()? isIOSOverride,
  })  : _launchDelegate = launchDelegate ?? _defaultLaunchUrl,
        _isIOS = isIOSOverride ?? _defaultIsIOS;

  final UrlLaunchDelegate _launchDelegate;
  final bool Function() _isIOS;

  Future<YouTubeHandoffResult> openTrack({
    required String videoId,
    String? playlistId,
  }) {
    final musicUri = YouTubeHandoffUrls.musicWatchUri(
      videoId: videoId,
      playlistId: playlistId,
    );
    final youtubeUri = YouTubeHandoffUrls.youtubeWatchUri(
      videoId: videoId,
      playlistId: playlistId,
    );
    if (musicUri == null || youtubeUri == null) {
      return Future.value(
        const YouTubeHandoffResult.failure('该曲目缺少有效的 YouTube 视频 ID'),
      );
    }
    return _openWithFallback(musicUri: musicUri, youtubeUri: youtubeUri);
  }

  Future<YouTubeHandoffResult> openPlaylist(String playlistId) {
    final musicUri = YouTubeHandoffUrls.musicPlaylistUri(playlistId);
    final youtubeUri = YouTubeHandoffUrls.youtubePlaylistUri(playlistId);
    if (musicUri == null || youtubeUri == null) {
      return Future.value(
        const YouTubeHandoffResult.failure('该歌单缺少有效的 YouTube 歌单 ID'),
      );
    }
    return _openWithFallback(musicUri: musicUri, youtubeUri: youtubeUri);
  }

  Future<YouTubeHandoffResult> _openWithFallback({
    required Uri musicUri,
    required Uri youtubeUri,
  }) async {
    if (_isIOS()) {
      // 1. Prefer native YouTube Music via iOS Universal Links (universalLinksOnly=true).
      if (await _tryLaunch(musicUri, LaunchMode.externalNonBrowserApplication)) {
        return YouTubeHandoffResult.success(
          channel: YouTubeHandoffChannel.youtubeMusicApp,
          uri: musicUri,
        );
      }
      // 2. Fallback to native YouTube app if YouTube Music is not installed.
      if (await _tryLaunch(
        youtubeUri,
        LaunchMode.externalNonBrowserApplication,
      )) {
        return YouTubeHandoffResult.success(
          channel: YouTubeHandoffChannel.youtubeApp,
          uri: youtubeUri,
        );
      }
      // 3. Final fallback to external Safari where user may be logged in.
      if (await _tryLaunch(musicUri, LaunchMode.externalApplication)) {
        return YouTubeHandoffResult.success(
          channel: YouTubeHandoffChannel.browser,
          uri: musicUri,
        );
      }
      return YouTubeHandoffResult.failure(
        '无法打开 YouTube Music，请确认已安装 YouTube Music App 或系统浏览器可用',
        uri: musicUri,
      );
    }

    // Desktop / Android: externalApplication opens the installed PWA / YouTube Music app / browser.
    if (await _tryLaunch(musicUri, LaunchMode.externalApplication)) {
      return YouTubeHandoffResult.success(
        channel: YouTubeHandoffChannel.youtubeMusicApp,
        uri: musicUri,
      );
    }
    return YouTubeHandoffResult.failure(
      '无法调用系统打开 YouTube Music 链接：$musicUri',
      uri: musicUri,
    );
  }

  Future<bool> _tryLaunch(Uri uri, LaunchMode mode) async {
    try {
      return await _launchDelegate(uri, mode);
    } catch (_) {
      return false;
    }
  }
}
