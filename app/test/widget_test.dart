import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'package:open_music/main.dart';
import 'package:open_music/models/music_models.dart';
import 'package:open_music/services/engine_client.dart';
import 'package:open_music/widgets/ag_components.dart';

class _SpySearchEngineClient extends InMemoryEngineClient {
  final List<String> searchAsyncQueries = [];
  Completer<List<MusicTrack>>? pendingCompleter;

  @override
  Future<List<MusicTrack>> searchTracksAsync(
    String query, {
    int limit = 200,
  }) {
    searchAsyncQueries.add(query);
    final completer = pendingCompleter;
    if (completer != null) {
      pendingCompleter = null;
      return completer.future;
    }
    return super.searchTracksAsync(query, limit: limit);
  }
}

void main() {
  testWidgets(
    'Desktop shell renders Home, switches to Library, searches, and plays track',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(1200, 800);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      final engine = InMemoryEngineClient();
      await tester.pumpWidget(OpenMusicRootApp(engine: engine));
      await tester.pumpAndSettle();

      // Home landing page (YouTube Music style)
      expect(find.text('Open Music'), findsOneWidget);
      expect(find.text('快速选歌'), findsOneWidget);
      expect(find.text('Echoes (Live Studio Master)'), findsOneWidget);

      // Tap track on Home to play
      await tester.tap(find.text('Take Five').first);
      await tester.pump();
      expect(engine.playback.currentTrack?.title, 'Take Five');
      expect(engine.playback.state, PlaybackState.playing);

      // Navigate to Library tab and filter via inline FTS5 search
      await tester.tap(find.text('曲库').first);
      await tester.pumpAndSettle();

      await tester.enterText(find.byType(TextField), 'Chopin');
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 150));
      await tester.pumpAndSettle();
      expect(
        find.descendant(
          of: find.byType(ListView).last,
          matching: find.text('Nocturne in E-flat major, Op. 9 No. 2'),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: find.byType(ListView).last,
          matching: find.text('Take Five'),
        ),
        findsNothing,
      );
    },
  );

  testWidgets(
    'Responsive mobile (<720px) uses 3-tab bottom bar, 歌手 naming, and detail pages',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(393, 852);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      final engine = InMemoryEngineClient();
      await tester.pumpWidget(OpenMusicRootApp(engine: engine));
      await tester.pumpAndSettle();

      // 3-tab bottom navigation: 首页 / 曲库 / 音源
      expect(find.text('首页'), findsOneWidget);
      expect(find.text('曲库'), findsOneWidget);
      expect(find.text('音源'), findsOneWidget);
      expect(find.text('快速选歌'), findsOneWidget);

      // Switch to Library
      await tester.tap(find.text('曲库'));
      await tester.pumpAndSettle();

      // Switch to Albums category pill
      await tester.tap(find.text('专辑'));
      await tester.pumpAndSettle();
      expect(find.text('Complete Nocturnes'), findsOneWidget);
      expect(find.text('Meddle'), findsOneWidget);

      // Open Album Detail page
      await tester.tap(find.text('Complete Nocturnes'));
      await tester.pumpAndSettle();
      expect(find.text('播放全部'), findsOneWidget);
      await tester.tap(find.byTooltip('返回'));
      await tester.pumpAndSettle();

      // Switch to Singers category pill (renamed from 艺人 -> 歌手)
      expect(find.text('艺人'), findsNothing);
      await tester.tap(find.text('歌手'));
      await tester.pumpAndSettle();
      expect(find.text('Pink Floyd'), findsOneWidget);

      // Open Singer Detail page
      await tester.tap(find.text('Pink Floyd'));
      await tester.pumpAndSettle();
      expect(find.text('歌手 · 1 首歌曲 · 1 张专辑'), findsOneWidget);
    },
  );

  testWidgets('Library Playlists tab creates and opens playlist', (
    WidgetTester tester,
  ) async {
    tester.view.physicalSize = const Size(1200, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    final engine = InMemoryEngineClient();
    await tester.pumpWidget(OpenMusicRootApp(engine: engine));
    await tester.pumpAndSettle();

    await tester.tap(find.text('曲库').first);
    await tester.pumpAndSettle();
    await tester.tap(find.text('歌单'));
    await tester.pumpAndSettle();
    expect(find.text('Late Night Lossless'), findsWidgets);

    await tester.tap(find.text('新建歌单'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField).last, '24-bit drive');
    await tester.enterText(
      find.widgetWithText(TextField, '歌单名称'),
      'Roadtrip FLAC',
    );
    await tester.tap(find.text('创建'));
    await tester.pumpAndSettle();

    expect(engine.playlists.any((p) => p.name == 'Roadtrip FLAC'), isTrue);
  });

  testWidgets('Sources view opens Source Setup Wizard and supports PKCE & scan', (
    WidgetTester tester,
  ) async {
    tester.view.physicalSize = const Size(1200, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    final engine = InMemoryEngineClient();
    await tester.pumpWidget(OpenMusicRootApp(engine: engine));
    await tester.pumpAndSettle();

    await tester.tap(find.text('音源').first);
    await tester.pumpAndSettle();
    expect(find.text('Local Hi-Res Library'), findsOneWidget);

    // Trigger scan on first source -> ScanProgressCard renders
    await tester.tap(find.byTooltip('扫描音源').first);
    await tester.pumpAndSettle();
    expect(find.text('扫描完成'), findsOneWidget);

    // Open Source Setup Wizard -> switch to Google Drive PKCE
    await tester.tap(find.text('添加音源'));
    await tester.pumpAndSettle();
    expect(find.text('音源配置向导'), findsOneWidget);

    await tester.tap(find.byType(DropdownButtonFormField<SourceKind>));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Google Drive').last);
    await tester.pumpAndSettle();

    await tester.enterText(
      find.widgetWithText(TextField, '自有 OAuth Client ID (PKCE 无 client_secret)'),
      'user-client-id',
    );
    await tester.tap(find.text('生成 PKCE 授权链接'));
    await tester.pumpAndSettle();
    expect(find.text('完成 OAuth 授权'), findsOneWidget);

    await tester.enterText(
      find.widgetWithText(TextField, 'Authorization Code (或完整回调 URL)'),
      'demo-code-123',
    );
    await tester.tap(find.text('完成 OAuth 授权'));
    await tester.pumpAndSettle();
    expect(engine.sources.any((s) => s.kind == SourceKind.googleDrive), isTrue);
  });

  testWidgets(
    'Now Playing Detail Page and Queue control queue & playback (mobile bottom sheet)',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(393, 852);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      final engine = InMemoryEngineClient();
      await tester.pumpWidget(OpenMusicRootApp(engine: engine));
      await tester.pumpAndSettle();

      // Start playing first track from Quick Picks
      await tester.tap(find.text('Nocturne in E-flat major, Op. 9 No. 2').first);
      await tester.pumpAndSettle();

      // Tap mini player bar to open Now Playing Page
      await tester.tap(find.text('Nocturne in E-flat major, Op. 9 No. 2').last);
      await tester.pumpAndSettle();
      expect(find.text('接下来播放 (3)'), findsOneWidget);

      // Next track from Now Playing page
      await tester.tap(find.byTooltip('下一首').last);
      await tester.pumpAndSettle();
      expect(engine.playback.currentTrack?.title, 'Echoes (Live Studio Master)');

      // Open pull-up Queue Bottom Sheet via "接下来播放 (3)"
      await tester.tap(find.text('接下来播放 (3)'));
      await tester.pumpAndSettle();
      expect(find.text('播放队列 (3)'), findsOneWidget);

      // Toggle shuffle in Queue Sheet
      await tester.tap(find.byTooltip('随机播放: 关'));
      await tester.pumpAndSettle();
      expect(engine.playback.queue.shuffle, isTrue);
    },
  );

  testWidgets(
    'LibraryView invokes searchTracksAsync after debounce and discards stale responses',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(1200, 800);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      final engine = _SpySearchEngineClient();
      await tester.pumpWidget(
        OpenMusicRootApp(engine: engine, initialLocation: '/library'),
      );
      await tester.pumpAndSettle();

      // First query returns via controlled Completer (simulating slow FTS5 call)
      final staleCompleter = Completer<List<MusicTrack>>();
      engine.pendingCompleter = staleCompleter;

      await tester.enterText(find.byType(TextField), 'Take');
      await tester.pump(const Duration(milliseconds: 150));
      expect(engine.searchAsyncQueries, ['Take']);

      // User types a newer query before the stale one completes
      await tester.enterText(find.byType(TextField), 'Chopin');
      await tester.pump(const Duration(milliseconds: 150));
      await tester.pumpAndSettle();
      expect(engine.searchAsyncQueries, ['Take', 'Chopin']);

      // Complete the stale first response with an unrelated track; UI must ignore it
      staleCompleter.complete([engine.tracks[2]]);
      await tester.pumpAndSettle();

      expect(
        find.descendant(
          of: find.byType(ListView).last,
          matching: find.text('Nocturne in E-flat major, Op. 9 No. 2'),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: find.byType(ListView).last,
          matching: find.text('Take Five'),
        ),
        findsNothing,
      );

      // Clear search button restores full track list immediately
      await tester.tap(find.byTooltip('清除搜索'));
      await tester.pumpAndSettle();
      expect(
        find.descendant(
          of: find.byType(ListView).last,
          matching: find.text('Take Five'),
        ),
        findsOneWidget,
      );
    },
  );

  testWidgets(
    'SourceSetupWizardDialog resets PKCE session on completeCloudOAuth failure for recovery',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(1200, 800);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      final engine = InMemoryEngineClient();
      await tester.pumpWidget(
        OpenMusicRootApp(engine: engine, initialLocation: '/sources'),
      );
      await tester.pumpAndSettle();

      await tester.tap(find.text('添加音源'));
      await tester.pumpAndSettle();

      await tester.tap(find.byType(DropdownButtonFormField<SourceKind>));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Google Drive').last);
      await tester.pumpAndSettle();

      await tester.enterText(
        find.widgetWithText(
          TextField,
          '自有 OAuth Client ID (PKCE 无 client_secret)',
        ),
        'user-client-id',
      );
      await tester.tap(find.text('生成 PKCE 授权链接'));
      await tester.pumpAndSettle();
      expect(find.text('完成 OAuth 授权'), findsOneWidget);

      // Submit empty/invalid code -> completeCloudOAuth throws & consumes session
      await tester.tap(find.text('完成 OAuth 授权'));
      await tester.pumpAndSettle();

      expect(
        find.textContaining('Invalid OAuth PKCE state or code'),
        findsOneWidget,
      );
      // Session was reset so the user can restart OAuth immediately
      expect(find.text('生成 PKCE 授权链接'), findsOneWidget);

      // Restart PKCE flow and complete cleanly with a valid code
      await tester.tap(find.text('生成 PKCE 授权链接'));
      await tester.pumpAndSettle();
      expect(find.text('完成 OAuth 授权'), findsOneWidget);

      await tester.enterText(
        find.widgetWithText(TextField, 'Authorization Code (或完整回调 URL)'),
        'recovered-code-456',
      );
      await tester.tap(find.text('完成 OAuth 授权'));
      await tester.pumpAndSettle();
      expect(engine.sources.any((s) => s.kind == SourceKind.googleDrive), isTrue);
    },
  );

  test('formatPlaybackError produces friendly Chinese message for YouTube 403', () {
    final msg = RustFfiEngineClient.formatPlaybackError(
      'Probe("source error: authentication failed: stream range returned HTTP 403 Forbidden")',
      isYouTube: true,
    );
    expect(msg, contains('HTTP 403'));
    expect(msg, contains('App 内直接播放'));
    expect(msg, contains('YouTube Music'));

    final nonYt = RustFfiEngineClient.formatPlaybackError(
      'HTTP 403 Forbidden',
      isYouTube: false,
    );
    expect(nonYt, 'HTTP 403 Forbidden');
  });

  testWidgets(
    'YouTube playlist hands off to local YouTube Music and Sources view toggles playback mode',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(1200, 800);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      final launched = <Uri>[];
      final engine = InMemoryEngineClient(
        youtubeLauncher: YouTubeMusicLauncher(
          isIOSOverride: () => true,
          launchDelegate: (uri, mode) async {
            launched.add(uri);
            return true;
          },
        ),
      );
      await engine.importYouTubePlaylist(
        'PLwidgetDemo01',
        name: '古风歌单',
      );

      await tester.pumpWidget(
        OpenMusicRootApp(engine: engine, initialLocation: '/library'),
      );
      await tester.pumpAndSettle();

      // Open Library -> Playlists pill -> YouTube playlist offers direct YouTube Music handoff
      await tester.tap(find.text('歌单'));
      await tester.pumpAndSettle();
      expect(find.text('在 YouTube Music 中播放'), findsOneWidget);

      await tester.tap(find.text('在 YouTube Music 中播放'));
      await tester.pumpAndSettle();
      expect(launched, hasLength(1));
      expect(
        launched.single.toString(),
        'https://music.youtube.com/playlist?list=PLwidgetDemo01',
      );
      expect(engine.playback.lastError, isNull);
      expect(engine.playback.handoffNotice, contains('YouTube Music'));

      // Switch to Sources tab -> verify YouTube playback mode switcher toggles cleanly
      await tester.tap(find.text('音源').first);
      await tester.pumpAndSettle();
      expect(find.text('YouTube 播放方式'), findsOneWidget);
      expect(find.text('本机 YouTube Music'), findsOneWidget);
      expect(find.text('App 内直连'), findsOneWidget);

      await tester.tap(find.text('App 内直连'));
      await tester.pumpAndSettle();
      expect(engine.youtubePlaybackMode, YouTubePlaybackMode.inAppDirect);
    },
  );

  test(
    'removeFromQueue, togglePlayPause after stop, and deleteSource keep playback and queue synchronized',
    () async {
      final engine = InMemoryEngineClient();
      final tracks = engine.tracks;
      expect(tracks.length, 3);

      // Start playing track 0 with all 3 tracks queued
      await engine.playTrack(tracks[0], queue: tracks);
      expect(engine.playback.currentTrack?.id, tracks[0].id);
      expect(engine.playback.queue.currentIndex, 0);
      expect(engine.playback.state, PlaybackState.playing);

      // Removing the currently playing track advances immediately to track 1
      await engine.removeFromQueue(0);
      expect(engine.playback.queue.tracks.length, 2);
      expect(engine.playback.queue.currentIndex, 0);
      expect(engine.playback.currentTrack?.id, tracks[1].id);
      expect(engine.playback.state, PlaybackState.playing);

      // Stopping and calling togglePlayPause restarts currentTrack from 0:00
      await engine.seekMs(45000);
      await engine.stop();
      expect(engine.playback.state, PlaybackState.stopped);
      await engine.togglePlayPause();
      expect(engine.playback.state, PlaybackState.playing);
      expect(engine.playback.positionMs, 0);
      expect(engine.playback.currentTrack?.id, tracks[1].id);

      // Deleting the source of the currently playing track prunes it and clears active playback
      final activeSourceId = tracks[1].sourceId;
      await engine.deleteSource(activeSourceId);
      expect(engine.playback.currentTrack, isNull);
      expect(engine.playback.state, PlaybackState.idle);
      expect(
        engine.playback.queue.tracks.every((t) => t.sourceId != activeSourceId),
        isTrue,
      );
    },
  );

  test(
    'Phase 3A queue shortcuts (playNext, enqueueTrack, clearQueue) maintain queue order and context',
    () async {
      final engine = InMemoryEngineClient();
      final t = engine.tracks;
      await engine.playTrack(
        t[0],
        queue: [t[0], t[1]],
        playbackContext: const PlaybackContext(
          type: 'playlist',
          id: 'pl-demo-1',
          label: 'Late Night Lossless',
        ),
      );
      expect(engine.playback.context?.label, 'Late Night Lossless');

      // playNext inserts right after currentIndex (0 -> index 1)
      await engine.playNext(t[2]);
      expect(
        engine.playback.queue.tracks.map((x) => x.id).toList(),
        [t[0].id, t[2].id, t[1].id],
      );

      // enqueueTrack appends to tail
      await engine.enqueueTrack(t[0]);
      expect(
        engine.playback.queue.tracks.map((x) => x.id).toList(),
        [t[0].id, t[2].id, t[1].id, t[0].id],
      );

      // clearQueue clears tracks, active track, and context
      await engine.clearQueue();
      expect(engine.playback.queue.tracks, isEmpty);
      expect(engine.playback.currentTrack, isNull);
      expect(engine.playback.context, isNull);
      expect(engine.playback.state, PlaybackState.idle);
    },
  );

  testWidgets(
    'Track overflow sheet exposes play next & enqueue; NowPlayingPage opens EQ and Speed sheets and jumps back to context',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(393, 852);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      final engine = InMemoryEngineClient();
      await tester.pumpWidget(OpenMusicRootApp(engine: engine));
      await tester.pumpAndSettle();

      // Open overflow sheet from a track on Home
      await tester.tap(find.byTooltip('更多操作').first);
      await tester.pumpAndSettle();
      expect(find.text('下一首播放'), findsOneWidget);
      expect(find.text('添加到播放队列'), findsOneWidget);
      await tester.tap(find.text('下一首播放'));
      await tester.pumpAndSettle();
      expect(engine.playback.queue.tracks, hasLength(1));

      // Play track with album context so Home shows resume card and NowPlayingPage shows source chip
      await engine.playTrack(
        engine.tracks[0],
        queue: engine.tracks,
        playbackContext: const PlaybackContext(
          type: 'album',
          id: 'Complete Nocturnes',
          label: 'Complete Nocturnes',
        ),
      );
      await tester.pumpAndSettle();

      // Resume card visible on Home
      expect(find.textContaining('继续收听'), findsOneWidget);

      // Open Now Playing page
      await tester.tap(find.text('Nocturne in E-flat major, Op. 9 No. 2').last);
      await tester.pumpAndSettle();

      // Open EQ sheet and verify curve, presets, balance, and ReplayGain
      await tester.tap(find.text('EQ'));
      await tester.pumpAndSettle();
      expect(find.text('均衡器与音效'), findsOneWidget);
      expect(find.text('低音增强'), findsOneWidget);
      expect(find.text('左右声道平衡'), findsOneWidget);
      expect(find.text('音量均衡 (ReplayGain)'), findsOneWidget);
      expect(find.byType(CustomPaint), findsWidgets);

      await tester.tap(find.text('低音增强'));
      await tester.pumpAndSettle();
      expect(engine.playback.dsp.equalizer.enabled, isTrue);
      expect(engine.playback.dsp.activePresetId, 'bass_boost');

      // Close EQ sheet
      Navigator.of(tester.element(find.text('均衡器与音效'))).pop();
      await tester.pumpAndSettle();

      // Open Speed sheet and switch to 1.5x
      await tester.tap(find.text('1.0x'));
      await tester.pumpAndSettle();
      expect(find.text('倍速播放'), findsOneWidget);
      await tester.tap(find.text('1.5x'));
      await tester.pumpAndSettle();
      expect(engine.playback.playbackSpeed, closeTo(1.5, 1e-6));

      // Close Speed sheet
      Navigator.of(tester.element(find.text('倍速播放'))).pop();
      await tester.pumpAndSettle();

      // Tap source context jump chip -> navigates back to originating album page
      final ctxChip = find.text('来自 专辑 · Complete Nocturnes');
      await tester.ensureVisible(ctxChip);
      await tester.tap(ctxChip);
      await tester.pumpAndSettle();
      expect(find.text('播放全部'), findsOneWidget);
    },
  );

  testWidgets(
    'Phase 3A review fixes: EQ preamp/resampler UI, speed scope toggle, folder context route, and AgSeekBar drag cancellation on track change',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(393, 852);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      final engine = InMemoryEngineClient();
      await tester.pumpWidget(OpenMusicRootApp(engine: engine));
      await tester.pumpAndSettle();

      // Open Sources tab and tap first non-YouTube source card to open /source/:id
      await tester.tap(find.text('音源'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Local Hi-Res Library'));
      await tester.pumpAndSettle();
      expect(find.text('播放全部'), findsOneWidget);

      await tester.tap(find.text('播放全部'));
      await tester.pumpAndSettle();
      expect(engine.playback.context?.type, 'folder');
      expect(engine.playback.context?.id, 'src-local-demo');

      // Pop /source/:id back to the shell where MiniPlayer is shown, then open Now Playing page
      Navigator.of(tester.element(find.text('播放全部'))).pop();
      await tester.pumpAndSettle();
      await tester.tap(find.text(engine.playback.currentTrack!.title).last);
      await tester.pumpAndSettle();

      // Open EQ sheet: verify ReplayGain 前置增益 and 重采样质量 toggle
      await tester.tap(find.text('EQ'));
      await tester.pumpAndSettle();
      expect(find.text('高质量 Sinc (Rubato)'), findsOneWidget);
      expect(find.text('省电快速重采样'), findsOneWidget);
      await tester.ensureVisible(find.text('省电快速重采样'));
      await tester.tap(find.text('省电快速重采样'));
      await tester.pumpAndSettle();
      expect(engine.playback.dsp.highQualityResampler, isFalse);

      Navigator.of(tester.element(find.text('均衡器与音效'))).pop();
      await tester.pumpAndSettle();

      // Open Speed sheet: verify 倍速作用域 toggle (全局保持 / 仅本曲生效)
      await tester.tap(find.text('1.0x'));
      await tester.pumpAndSettle();
      expect(find.text('倍速作用域'), findsOneWidget);
      await tester.tap(find.text('仅本曲生效'));
      await tester.pumpAndSettle();
      expect(engine.playback.dsp.speedPerTrack, isTrue);

      await tester.tap(find.text('1.5x'));
      await tester.pumpAndSettle();
      expect(engine.playback.playbackSpeed, closeTo(1.5, 1e-6));

      Navigator.of(tester.element(find.text('倍速播放'))).pop();
      await tester.pumpAndSettle();

      // Switching track under per-track speed scope resets speed back to 1.0x
      await engine.playTrack(engine.tracks[2], queue: engine.tracks);
      await tester.pumpAndSettle();
      expect(engine.playback.playbackSpeed, closeTo(1.0, 1e-6));
      // Direct play with queue and no playbackContext clears stale folder context
      expect(engine.playback.context, isNull);
    },
  );

  testWidgets(
    'AgSeekBar cancels active drag when trackId changes so old position is never sent to next track',
    (WidgetTester tester) async {
      final seeked = <int>[];
      Widget buildBar(String trackId) => MaterialApp(
            home: Scaffold(
              body: Center(
                child: SizedBox(
                  width: 300,
                  child: AgSeekBar(
                    trackId: trackId,
                    positionMs: 10_000,
                    durationMs: 100_000,
                    bufferedRatio: 0.5,
                    enabled: true,
                    onSeekMs: seeked.add,
                  ),
                ),
              ),
            ),
          );

      await tester.pumpWidget(buildBar('track-1'));
      final sliderRect = tester.getRect(find.byType(Slider));
      final gesture = await tester.startGesture(
        Offset(sliderRect.left + sliderRect.width * 0.2, sliderRect.center.dy),
      );
      await gesture.moveTo(
        Offset(sliderRect.left + sliderRect.width * 0.8, sliderRect.center.dy),
      );
      await tester.pump();

      // Switch track while user is still dragging
      await tester.pumpWidget(buildBar('track-2'));
      await tester.pump();

      // Release finger after track change: should NOT seek track-2 to track-1's 80s mark
      await gesture.up();
      await tester.pump();
      expect(seeked.where((ms) => ms > 50_000), isEmpty);
    },
  );
}
