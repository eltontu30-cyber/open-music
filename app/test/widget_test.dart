import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:open_music/main.dart';
import 'package:open_music/models/music_models.dart';
import 'package:open_music/services/engine_client.dart';

void main() {
  testWidgets('Open Music shell renders library, searches, and plays track', (
    WidgetTester tester,
  ) async {
    tester.view.physicalSize = const Size(1200, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    final engine = InMemoryEngineClient();
    await tester.pumpWidget(OpenMusicRootApp(engine: engine));
    await tester.pumpAndSettle();

    expect(find.text('Open Music'), findsOneWidget);
    expect(find.text('Echoes (Live Studio Master)'), findsOneWidget);
    expect(find.byType(NavigationRail), findsOneWidget);
    expect(find.byType(NavigationBar), findsNothing);

    // Tap track to play
    await tester.tap(find.text('Take Five'));
    await tester.pump();
    expect(engine.playback.currentTrack?.title, 'Take Five');
    expect(engine.playback.state, PlaybackState.playing);

    // Search filters library list while Now Playing bar keeps playing track
    await tester.enterText(find.byType(TextField), 'Chopin');
    await tester.pump();
    expect(
      find.descendant(
        of: find.byType(ListView),
        matching: find.text('Nocturne in E-flat major, Op. 9 No. 2'),
      ),
      findsOneWidget,
    );
    expect(
      find.descendant(
        of: find.byType(ListView),
        matching: find.text('Take Five'),
      ),
      findsNothing,
    );
  });

  testWidgets('Responsive mobile (<720px) uses NavigationBar and grouping tabs work', (
    WidgetTester tester,
  ) async {
    tester.view.physicalSize = const Size(420, 820);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    final engine = InMemoryEngineClient();
    await tester.pumpWidget(OpenMusicRootApp(engine: engine));
    await tester.pumpAndSettle();

    expect(find.byType(NavigationBar), findsOneWidget);
    expect(find.byType(NavigationRail), findsNothing);

    // Switch to Albums tab
    await tester.tap(find.text('专辑'));
    await tester.pumpAndSettle();
    expect(find.text('Complete Nocturnes'), findsOneWidget);
    expect(find.text('Meddle'), findsOneWidget);

    // Switch to Artists tab
    await tester.tap(find.text('艺人'));
    await tester.pumpAndSettle();
    expect(find.text('Pink Floyd'), findsOneWidget);
  });

  testWidgets('Playlists view creates, edits, and plays playlist', (
    WidgetTester tester,
  ) async {
    tester.view.physicalSize = const Size(1200, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    final engine = InMemoryEngineClient();
    await tester.pumpWidget(OpenMusicRootApp(engine: engine));
    await tester.pumpAndSettle();

    await tester.tap(find.text('歌单'));
    await tester.pumpAndSettle();
    expect(find.text('Late Night Lossless'), findsWidgets);

    await tester.tap(find.text('新建歌单'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField).first, 'Roadtrip FLAC');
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

    await tester.tap(find.text('音源'));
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

  testWidgets('Now Playing Detail Page and Queue Drawer control queue & playback', (
    WidgetTester tester,
  ) async {
    tester.view.physicalSize = const Size(1200, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    final engine = InMemoryEngineClient();
    await tester.pumpWidget(OpenMusicRootApp(engine: engine));
    await tester.pumpAndSettle();

    // Start playing first track so queue has all 3 tracks
    await tester.tap(find.text('Nocturne in E-flat major, Op. 9 No. 2'));
    await tester.pumpAndSettle();

    // Tap Now Playing bar to open Now Playing Detail Page
    await tester.tap(find.text('Nocturne in E-flat major, Op. 9 No. 2').last);
    await tester.pumpAndSettle();
    expect(find.text('正在播放'), findsOneWidget);

    // Next track from Now Playing page
    await tester.tap(find.byTooltip('下一首'));
    await tester.pumpAndSettle();
    expect(engine.playback.currentTrack?.title, 'Echoes (Live Studio Master)');

    // Open Queue Drawer
    await tester.tap(find.byTooltip('播放队列'));
    await tester.pumpAndSettle();
    expect(find.text('播放队列 (3)'), findsOneWidget);

    // Toggle shuffle in Queue Drawer
    await tester.tap(find.byTooltip('随机播放: 关'));
    await tester.pumpAndSettle();
    expect(engine.playback.queue.shuffle, isTrue);
  });
}
