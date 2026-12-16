import 'package:flutter_test/flutter_test.dart';
import 'package:url_launcher/url_launcher.dart';

import 'package:open_music/models/music_models.dart';
import 'package:open_music/services/engine_client.dart';

void main() {
  group('YouTubeHandoffUrls', () {
    test('normalizes video IDs from raw keys, leading slashes, and watch URLs', () {
      expect(YouTubeHandoffUrls.normalizeVideoId('dQw4w9WgXcQ'), 'dQw4w9WgXcQ');
      expect(YouTubeHandoffUrls.normalizeVideoId('/dQw4w9WgXcQ'), 'dQw4w9WgXcQ');
      expect(
        YouTubeHandoffUrls.normalizeVideoId(
          'https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PL123',
        ),
        'dQw4w9WgXcQ',
      );
      expect(
        YouTubeHandoffUrls.normalizeVideoId('https://youtu.be/dQw4w9WgXcQ?t=10'),
        'dQw4w9WgXcQ',
      );
      expect(YouTubeHandoffUrls.normalizeVideoId(''), isNull);
      expect(YouTubeHandoffUrls.normalizeVideoId('   '), isNull);
      expect(YouTubeHandoffUrls.normalizeVideoId('not a valid id!'), isNull);
    });

    test('normalizes playlist IDs from raw IDs and playlist URLs', () {
      expect(
        YouTubeHandoffUrls.normalizePlaylistId('PL_abc-123'),
        'PL_abc-123',
      );
      expect(
        YouTubeHandoffUrls.normalizePlaylistId(
          'https://music.youtube.com/playlist?list=PL_abc-123&si=xyz',
        ),
        'PL_abc-123',
      );
      expect(YouTubeHandoffUrls.normalizePlaylistId('LL'), 'LL');
      expect(YouTubeHandoffUrls.normalizePlaylistId(''), isNull);
    });

    test('builds music.youtube.com watch and playlist URIs cleanly', () {
      expect(
        YouTubeHandoffUrls.musicWatchUri(
          videoId: 'dQw4w9WgXcQ',
          playlistId: 'PL12345',
        ).toString(),
        'https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=PL12345',
      );
      expect(
        YouTubeHandoffUrls.musicWatchUri(videoId: 'dQw4w9WgXcQ').toString(),
        'https://music.youtube.com/watch?v=dQw4w9WgXcQ',
      );
      expect(
        YouTubeHandoffUrls.musicPlaylistUri(
          'https://www.youtube.com/playlist?list=PL12345',
        ).toString(),
        'https://music.youtube.com/playlist?list=PL12345',
      );
    });
  });

  group('YouTubeMusicLauncher', () {
    test('on iOS tries YouTube Music Universal Link first', () async {
      final calls = <(Uri, LaunchMode)>[];
      final launcher = YouTubeMusicLauncher(
        isIOSOverride: () => true,
        launchDelegate: (uri, mode) async {
          calls.add((uri, mode));
          return true;
        },
      );

      final result = await launcher.openTrack(
        videoId: 'abc123XYZ',
        playlistId: 'PL999',
      );
      expect(result.launched, isTrue);
      expect(result.channel, YouTubeHandoffChannel.youtubeMusicApp);
      expect(calls, hasLength(1));
      expect(
        calls.single.$1.toString(),
        'https://music.youtube.com/watch?v=abc123XYZ&list=PL999',
      );
      expect(calls.single.$2, LaunchMode.externalNonBrowserApplication);
    });

    test('on iOS falls back to YouTube app then external Safari', () async {
      final calls = <(Uri, LaunchMode)>[];
      final launcher = YouTubeMusicLauncher(
        isIOSOverride: () => true,
        launchDelegate: (uri, mode) async {
          calls.add((uri, mode));
          // Fail both native app attempts, succeed on Safari fallback
          return mode == LaunchMode.externalApplication;
        },
      );

      final result = await launcher.openPlaylist('PL888');
      expect(result.launched, isTrue);
      expect(result.channel, YouTubeHandoffChannel.browser);
      expect(calls, hasLength(3));
      expect(calls[0].$1.host, 'music.youtube.com');
      expect(calls[0].$2, LaunchMode.externalNonBrowserApplication);
      expect(calls[1].$1.host, 'www.youtube.com');
      expect(calls[1].$2, LaunchMode.externalNonBrowserApplication);
      expect(calls[2].$1.host, 'music.youtube.com');
      expect(calls[2].$2, LaunchMode.externalApplication);
    });

    test('on desktop opens music.youtube.com via externalApplication', () async {
      final calls = <(Uri, LaunchMode)>[];
      final launcher = YouTubeMusicLauncher(
        isIOSOverride: () => false,
        launchDelegate: (uri, mode) async {
          calls.add((uri, mode));
          return true;
        },
      );

      final result = await launcher.openTrack(videoId: 'vid_01');
      expect(result.launched, isTrue);
      expect(calls, hasLength(1));
      expect(
        calls.single.$1.toString(),
        'https://music.youtube.com/watch?v=vid_01',
      );
      expect(calls.single.$2, LaunchMode.externalApplication);
    });

    test('returns clean failure on invalid video ID', () async {
      final launcher = YouTubeMusicLauncher(
        isIOSOverride: () => true,
        launchDelegate: (uri, mode) async => true,
      );
      final result = await launcher.openTrack(videoId: '   ');
      expect(result.launched, isFalse);
      expect(result.errorMessage, isNotNull);
    });
  });

  group('EngineClient YouTube handoff routing', () {
    test(
      'hands off YouTube track with playlist context, pauses local audio, and clears notice on local play',
      () async {
        final launchedUris = <Uri>[];
        final engine = InMemoryEngineClient(
          youtubeLauncher: YouTubeMusicLauncher(
            isIOSOverride: () => true,
            launchDelegate: (uri, mode) async {
              launchedUris.add(uri);
              return true;
            },
          ),
        );

        expect(
          engine.youtubePlaybackMode,
          YouTubePlaybackMode.handoffToYouTubeMusic,
        );

        // Start playing a local FLAC track first
        await engine.playTrack(engine.tracks.first);
        expect(engine.playback.state, PlaybackState.playing);
        expect(engine.playback.handoffNotice, isNull);

        // Import a YouTube playlist and play its track
        final ytPlaylist = await engine.importYouTubePlaylist(
          'https://www.youtube.com/playlist?list=PLtestPlaylist01',
          name: 'My Premium Mix',
        );
        final ytTracks = engine.playlistTracks(ytPlaylist.id);
        expect(ytTracks, hasLength(1));

        await engine.playTrack(ytTracks.first, queue: ytTracks);
        expect(launchedUris, hasLength(1));
        expect(
          launchedUris.single.toString(),
          'https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=PLtestPlaylist01',
        );
        expect(engine.playback.state, PlaybackState.paused);
        expect(engine.playback.lastError, isNull);
        expect(engine.playback.handoffNotice, contains('YouTube Music'));

        // Returning to a local lossless track clears handoffNotice and plays in-app
        await engine.playTrack(engine.tracks.first);
        expect(engine.playback.state, PlaybackState.playing);
        expect(engine.playback.handoffNotice, isNull);

        // Switching to inAppDirect mode bypasses external launcher
        await engine.setYouTubePlaybackMode(YouTubePlaybackMode.inAppDirect);
        await engine.playTrack(ytTracks.first, queue: ytTracks);
        expect(launchedUris, hasLength(1));
        expect(engine.playback.state, PlaybackState.playing);
      },
    );
  });
}
