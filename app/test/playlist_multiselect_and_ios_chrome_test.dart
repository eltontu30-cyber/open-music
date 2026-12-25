import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'package:open_music/main.dart';
import 'package:open_music/services/engine_client.dart';
import 'package:open_music/widgets/ag_components.dart';

void main() {
  testWidgets(
    'iOS Dynamic Island edge-to-edge layout extends Home gradient to y=0 and fades scrim on scroll',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(393, 852);
      tester.view.devicePixelRatio = 1.0;
      tester.view.viewPadding = const FakeViewPadding(top: 59, bottom: 34);
      tester.view.padding = const FakeViewPadding(top: 59, bottom: 34);
      addTearDown(() {
        tester.view.resetPhysicalSize();
        tester.view.resetViewPadding();
        tester.view.resetPadding();
      });

      final engine = InMemoryEngineClient();
      await tester.pumpWidget(OpenMusicRootApp(engine: engine));
      await tester.pumpAndSettle();

      // HomeView's AgTopSafeScrollFrame must start at y = 0 (behind Dynamic Island),
      // NOT pushed down to y = 59 by an outer SafeArea.
      final frameRect = tester.getRect(find.byType(AgTopSafeScrollFrame).first);
      expect(frameRect.top, 0.0);

      // Dynamic Island scrim exists and starts at y = 0 with scrollOffset = 0.
      final scrimFinder = find.byType(AgDynamicIslandStatusScrim);
      expect(scrimFinder, findsOneWidget);
      expect(
        tester.widget<AgDynamicIslandStatusScrim>(scrimFinder).scrollOffset,
        0.0,
      );

      // Brand header text sits below the 59pt Dynamic Island inset.
      final brandRect = tester.getRect(find.text('Open Music'));
      expect(brandRect.top, greaterThanOrEqualTo(59.0));

      // Scrolling down drives the Dynamic Island transition scrim smoothly.
      await tester.drag(find.byType(CustomScrollView).first, const Offset(0, -120));
      await tester.pumpAndSettle();
      expect(
        tester.widget<AgDynamicIslandStatusScrim>(scrimFinder).scrollOffset,
        greaterThan(0.0),
      );
    },
  );

  testWidgets(
    'Playlist add-track picker supports multi-select, select-all, filter scoping, and 已在歌单 dedup',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(393, 852);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      final engine = InMemoryEngineClient();
      // Create a fresh playlist and seed 1 track into it.
      final pl = await engine.createPlaylist('Test Mix');
      final seededTrack = engine.tracks.first;
      await engine.addTrackToPlaylist(pl.id, seededTrack.id);
      final totalTracks = engine.tracks.length;
      final remainingCount = totalTracks - 1;

      await tester.pumpWidget(
        OpenMusicRootApp(
          engine: engine,
          initialLocation: '/playlist/${Uri.encodeComponent(pl.id)}',
        ),
      );
      await tester.pumpAndSettle();

      // Open "添加曲目" bottom sheet
      await tester.tap(find.text('添加曲目'));
      await tester.pumpAndSettle();

      // Already-present track is badged "已在歌单"
      expect(find.text('已在歌单'), findsOneWidget);
      expect(find.text('全选 ($remainingCount)'), findsOneWidget);

      // Filter by a non-seeded track ("Take Five") and select-all within filter
      final unseededTrack = engine.tracks.firstWhere(
        (t) => t.id != seededTrack.id,
      );
      await tester.enterText(
        find.byKey(const Key('playlist_picker_search_field')),
        unseededTrack.title,
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('playlist_picker_select_all')));
      await tester.pumpAndSettle();
      expect(find.text('确认添加 (1 首)'), findsOneWidget);

      // Clear search -> previously selected track remains selected
      await tester.tap(find.byTooltip('清除筛选'));
      await tester.pumpAndSettle();
      expect(find.text('确认添加 (1 首)'), findsOneWidget);

      // Tap Select All -> selects all remaining addable tracks (excluding already-in-playlist)
      await tester.tap(find.byKey(const Key('playlist_picker_select_all')));
      await tester.pumpAndSettle();
      expect(find.text('取消全选'), findsOneWidget);
      expect(find.text('确认添加 ($remainingCount 首)'), findsOneWidget);

      // Confirm batch add
      await tester.tap(find.byKey(const Key('playlist_picker_confirm_button')));
      await tester.pumpAndSettle();

      expect(engine.playlistTracks(pl.id).length, totalTracks);
      expect(
        find.text('已添加 $remainingCount 首曲目到「Test Mix」'),
        findsOneWidget,
      );
    },
  );

  testWidgets(
    'Library Songs tab supports multi-select, select-all, and batch add to playlist',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(393, 852);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      final engine = InMemoryEngineClient();
      final targetPl = await engine.createPlaylist('Library Batch');
      final totalTracks = engine.tracks.length;

      await tester.pumpWidget(
        OpenMusicRootApp(engine: engine, initialLocation: '/library'),
      );
      await tester.pumpAndSettle();

      // Enter multi-select via "多选" button
      await tester.tap(find.byKey(const Key('library_songs_multiselect_button')));
      await tester.pumpAndSettle();

      // Tap Select All
      await tester.tap(find.byKey(const Key('library_songs_select_all')));
      await tester.pumpAndSettle();
      expect(find.text('加入歌单 ($totalTracks)'), findsOneWidget);

      // Tap "加入歌单" -> choose "Library Batch"
      await tester.tap(find.byKey(const Key('library_songs_batch_add_playlist')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Library Batch'));
      await tester.pumpAndSettle();

      // All tracks added in one batch and multi-select mode exited
      expect(engine.playlistTracks(targetPl.id).length, totalTracks);
      expect(
        find.byKey(const Key('library_songs_multiselect_button')),
        findsOneWidget,
      );
      expect(
        find.text('已添加 $totalTracks 首曲目到「Library Batch」'),
        findsOneWidget,
      );
    },
  );

  testWidgets(
    'Deleting playlist or source requires confirmation dialog and cancel keeps data intact',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(393, 852);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      final engine = InMemoryEngineClient();
      final pl = await engine.createPlaylist('Keep Or Delete');

      // 1. Playlist detail page delete confirmation
      await tester.pumpWidget(
        OpenMusicRootApp(
          engine: engine,
          initialLocation: '/playlist/${Uri.encodeComponent(pl.id)}',
        ),
      );
      await tester.pumpAndSettle();

      await tester.tap(find.byTooltip('删除歌单'));
      await tester.pumpAndSettle();
      expect(find.text('删除歌单'), findsOneWidget);

      // Cancel preserves playlist
      await tester.tap(find.byKey(const Key('confirm_delete_dialog_cancel')));
      await tester.pumpAndSettle();
      expect(engine.playlists.any((p) => p.id == pl.id), isTrue);

      // Confirm deletes playlist
      await tester.tap(find.byTooltip('删除歌单'));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('confirm_delete_dialog_confirm')));
      await tester.pumpAndSettle();
      expect(engine.playlists.any((p) => p.id == pl.id), isFalse);

      // 2. Sources view delete confirmation
      final initialSourcesCount = engine.sources.length;
      expect(initialSourcesCount, greaterThan(0));
      await tester.tap(find.text('音源'));
      await tester.pumpAndSettle();

      await tester.tap(find.byTooltip('删除音源').first);
      await tester.pumpAndSettle();
      expect(find.text('删除音源'), findsOneWidget);

      // Cancel preserves source
      await tester.tap(find.byKey(const Key('confirm_delete_dialog_cancel')));
      await tester.pumpAndSettle();
      expect(engine.sources.length, initialSourcesCount);

      // Confirm removes source
      await tester.tap(find.byTooltip('删除音源').first);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('confirm_delete_dialog_confirm')));
      await tester.pumpAndSettle();
      expect(engine.sources.length, initialSourcesCount - 1);
    },
  );

  testWidgets(
    'PlaylistDetailPage supports rename/description edit, drag reorder, and batch remove',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(393, 852);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      final engine = InMemoryEngineClient();
      final pl = await engine.createPlaylist('Editable Mix');
      final initialIds = engine.tracks.take(3).map((t) => t.id).toList();
      await engine.addTracksToPlaylist(pl.id, initialIds);

      await tester.pumpWidget(
        OpenMusicRootApp(
          engine: engine,
          initialLocation: '/playlist/${Uri.encodeComponent(pl.id)}',
        ),
      );
      await tester.pumpAndSettle();

      // 1. Rename & update description via top-bar edit button
      await tester.tap(find.byTooltip('编辑歌单'));
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const Key('edit_playlist_name_field')),
        'Hi-Res Collection',
      );
      await tester.enterText(
        find.byKey(const Key('edit_playlist_desc_field')),
        'Mastered favorites',
      );
      await tester.tap(find.byKey(const Key('edit_playlist_save_button')));
      await tester.pumpAndSettle();

      expect(find.text('Hi-Res Collection'), findsWidgets);
      expect(find.text('Mastered favorites'), findsOneWidget);

      // 2. Enter Manage & Reorder mode
      await tester.tap(find.byKey(const Key('playlist_manage_toggle_button')));
      await tester.pumpAndSettle();
      expect(find.byType(SliverReorderableList), findsOneWidget);

      // Verify reorder callback updates playlist track order cleanly
      final reorderWidget = tester.widget<SliverReorderableList>(
        find.byType(SliverReorderableList),
      );
      reorderWidget.onReorderItem!(0, 2);
      await tester.pumpAndSettle();
      expect(
        engine.playlistTracks(pl.id).map((t) => t.id).toList(),
        [initialIds[1], initialIds[2], initialIds[0]],
      );

      // 3. Select all & batch remove with confirmation
      await tester.tap(find.byKey(const Key('playlist_manage_select_all')));
      await tester.pumpAndSettle();
      expect(find.text('从歌单移除 (3 首)'), findsOneWidget);

      await tester.tap(find.byKey(const Key('playlist_manage_batch_remove')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('confirm_delete_dialog_confirm')));
      await tester.pumpAndSettle();

      expect(engine.playlistTracks(pl.id), isEmpty);
      expect(find.text('歌单内暂无曲目'), findsOneWidget);
    },
  );
}
