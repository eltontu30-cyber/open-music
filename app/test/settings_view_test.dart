import 'dart:convert';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'package:open_music/main.dart';
import 'package:open_music/models/music_models.dart';
import 'package:open_music/providers/app_providers.dart';
import 'package:open_music/services/engine_client.dart';
import 'package:open_music/theme/app_theme.dart';
import 'package:open_music/views/settings_view.dart';

Future<void> _scrollToKey(WidgetTester tester, Key targetKey) async {
  await tester.scrollUntilVisible(
    find.byKey(targetKey),
    240.0,
    scrollable: find
        .descendant(
          of: find.byKey(SettingsViewKeys.scrollView),
          matching: find.byType(Scrollable),
        )
        .first,
  );
  await tester.pumpAndSettle();
}

void main() {
  testWidgets(
    'SettingsView navigates from Home and renders all 4 sections with interactive Audio & Network controls',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(1200, 900);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      final engine = InMemoryEngineClient();
      await tester.pumpWidget(OpenMusicRootApp(engine: engine));
      await tester.pumpAndSettle();

      // Navigate to Settings via Home header button
      expect(find.byKey(const Key('home_settings_button')), findsOneWidget);
      await tester.tap(find.byKey(const Key('home_settings_button')));
      await tester.pumpAndSettle();
      expect(find.text('全局设置'), findsOneWidget);

      // Section 1: Audio & DSP
      expect(find.byKey(SettingsViewKeys.audioSection), findsOneWidget);
      expect(find.text('音频与音效'), findsOneWidget);

      // Switch ReplayGain mode to Album
      await tester.tap(find.byKey(SettingsViewKeys.rgModeAlbum));
      await tester.pumpAndSettle();
      expect(engine.playback.dsp.replayGain.mode, ReplayGainMode.album);

      // Toggle Prevent Clipping, Per-Track Speed, and HQ Sinc Resampler switches
      final initialClipping = engine.playback.dsp.replayGain.preventClipping;
      await _scrollToKey(tester, SettingsViewKeys.rgPreventClippingSwitch);
      await tester.tap(find.byKey(SettingsViewKeys.rgPreventClippingSwitch));
      await tester.pumpAndSettle();
      expect(engine.playback.dsp.replayGain.preventClipping, !initialClipping);

      final initialPerTrack = engine.playback.dsp.speedPerTrack;
      await _scrollToKey(tester, SettingsViewKeys.speedPerTrackSwitch);
      await tester.tap(find.byKey(SettingsViewKeys.speedPerTrackSwitch));
      await tester.pumpAndSettle();
      expect(engine.playback.dsp.speedPerTrack, !initialPerTrack);

      final initialHq = engine.playback.dsp.highQualityResampler;
      await _scrollToKey(tester, SettingsViewKeys.hqResamplerSwitch);
      await tester.tap(find.byKey(SettingsViewKeys.hqResamplerSwitch));
      await tester.pumpAndSettle();
      expect(engine.playback.dsp.highQualityResampler, !initialHq);

      // Open 10-band EQ & L/R balance entry
      await _scrollToKey(tester, SettingsViewKeys.openEqButton);
      await tester.tap(find.byKey(SettingsViewKeys.openEqButton));
      await tester.pumpAndSettle();
      expect(find.textContaining('均衡器'), findsWidgets);
      Navigator.of(tester.element(find.byType(SettingsView))).pop();
      await tester.pumpAndSettle();

      // Section 2: Network & Adaptive Bitrate
      await _scrollToKey(tester, SettingsViewKeys.networkSection);
      expect(find.byKey(SettingsViewKeys.networkSection), findsOneWidget);
      expect(find.byKey(SettingsViewKeys.networkStatusBadge), findsOneWidget);
      expect(find.byKey(SettingsViewKeys.wifiQualitySelector), findsOneWidget);
      expect(find.byKey(SettingsViewKeys.cellularQualitySelector), findsOneWidget);
      expect(find.byKey(SettingsViewKeys.cellularHiresWarningSelector), findsOneWidget);

      // Live network state change updates the badge
      await engine.updateNetworkState(AppNetworkState.cellular);
      await tester.pumpAndSettle();
      expect(engine.networkPolicy.networkState, AppNetworkState.cellular);

      final initialPrefetch = engine.networkPolicy.policy.wifiOnlyPrefetch;
      await _scrollToKey(tester, SettingsViewKeys.wifiOnlyPrefetchSwitch);
      await tester.tap(find.byKey(SettingsViewKeys.wifiOnlyPrefetchSwitch));
      await tester.pumpAndSettle();
      expect(engine.networkPolicy.policy.wifiOnlyPrefetch, !initialPrefetch);

      final initialScan = engine.networkPolicy.policy.wifiOnlyMetadataScan;
      await _scrollToKey(tester, SettingsViewKeys.wifiOnlyMetadataScanSwitch);
      await tester.tap(find.byKey(SettingsViewKeys.wifiOnlyMetadataScanSwitch));
      await tester.pumpAndSettle();
      expect(engine.networkPolicy.policy.wifiOnlyMetadataScan, !initialScan);

      final initialPreferOffline = engine.networkPolicy.policy.preferOfflineCache;
      await _scrollToKey(tester, SettingsViewKeys.preferOfflineCacheSwitch);
      await tester.tap(find.byKey(SettingsViewKeys.preferOfflineCacheSwitch));
      await tester.pumpAndSettle();
      expect(
        engine.networkPolicy.policy.preferOfflineCache,
        !initialPreferOffline,
      );
    },
  );

  testWidgets(
    'SettingsView Storage & Offline Cache shows usage bar, quota slider, clears unpinned cache, and preserves/unpins pinned tracks',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(1200, 900);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      final engine = InMemoryEngineClient();
      await tester.pumpWidget(
        OpenMusicRootApp(engine: engine, initialLocation: '/settings'),
      );
      await tester.pumpAndSettle();

      // Scroll to Section 3: Storage & Offline Cache
      await _scrollToKey(tester, SettingsViewKeys.storageSection);
      expect(find.byKey(SettingsViewKeys.storageSection), findsOneWidget);
      expect(find.byKey(SettingsViewKeys.cacheUsageBar), findsOneWidget);
      expect(find.byKey(SettingsViewKeys.cacheQuotaSlider), findsOneWidget);
      expect(find.byKey(SettingsViewKeys.clearUnpinnedCacheButton), findsOneWidget);
      expect(find.byKey(SettingsViewKeys.pinnedTracksList), findsOneWidget);

      // Verify initial defaults have both pinned and unpinned bytes
      expect(engine.cacheStats.pinnedTrackCount, greaterThanOrEqualTo(1));
      expect(engine.cacheStats.unpinnedBytes, greaterThan(0));
      final pinnedBefore = engine.cacheStats.pinnedBytes;

      // Clear unpinned cache via button -> unpinned drops to 0, pinned stays 100% intact
      await _scrollToKey(tester, SettingsViewKeys.clearUnpinnedCacheButton);
      await tester.tap(find.byKey(SettingsViewKeys.clearUnpinnedCacheButton));
      await tester.pumpAndSettle();
      expect(engine.cacheStats.unpinnedBytes, 0);
      expect(engine.cacheStats.pinnedBytes, pinnedBefore);
      expect(engine.pinnedTrackIds, contains('trk-1'));

      // Adjust quota slider via drag
      final quotaBefore = engine.cacheStats.quotaBytes;
      await _scrollToKey(tester, SettingsViewKeys.cacheQuotaSlider);
      await tester.drag(
        find.byKey(SettingsViewKeys.cacheQuotaSlider),
        const Offset(180, 0),
      );
      await tester.pumpAndSettle();
      expect(engine.cacheStats.quotaBytes, isNot(equals(quotaBefore)));

      // Unpin pre-pinned track trk-1 from the pinned tracks list
      await _scrollToKey(tester, SettingsViewKeys.unpinTrackButton('trk-1'));
      await tester.tap(find.byKey(SettingsViewKeys.unpinTrackButton('trk-1')));
      await tester.pumpAndSettle();
      expect(engine.pinnedTrackIds, isNot(contains('trk-1')));
      expect(engine.cacheStats.pinnedTrackCount, 0);
    },
  );

  testWidgets(
    'SettingsView Backup & Restore supports Local JSON export/import and WebDAV one-click backup/restore',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(1200, 900);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      final engine = InMemoryEngineClient();
      String? exportedJson;

      await tester.pumpWidget(
        ProviderScope(
          overrides: [
            engineClientProvider.overrideWithValue(engine),
          ],
          child: MaterialApp(
            themeMode: ThemeMode.dark,
            darkTheme: AppTheme.dark(),
            home: SettingsView(
              onExportLocalFile: (payload) async {
                exportedJson = payload;
                return '/mock/open-music-backup.json';
              },
              onImportLocalFile: () async => exportedJson,
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      // Customize settings before export
      await engine.setStreamingQualityPolicy(
        engine.networkPolicy.policy.copyWith(
          cellularQuality: QualityTier.low,
          cellularHiresWarningMb: 20,
        ),
      );
      await tester.pumpAndSettle();

      // Scroll to Section 4: Backup & Restore
      await _scrollToKey(tester, SettingsViewKeys.backupSection);
      expect(find.byKey(SettingsViewKeys.backupSection), findsOneWidget);
      expect(find.byKey(SettingsViewKeys.exportLocalJsonButton), findsOneWidget);
      expect(find.byKey(SettingsViewKeys.importLocalJsonButton), findsOneWidget);
      expect(find.byKey(SettingsViewKeys.webdavSourceDropdown), findsOneWidget);
      expect(find.byKey(SettingsViewKeys.webdavPathField), findsOneWidget);
      expect(find.byKey(SettingsViewKeys.webdavBackupButton), findsOneWidget);
      expect(find.byKey(SettingsViewKeys.webdavRestoreButton), findsOneWidget);

      // 1. Export Local JSON
      await _scrollToKey(tester, SettingsViewKeys.exportLocalJsonButton);
      await tester.tap(find.byKey(SettingsViewKeys.exportLocalJsonButton));
      await tester.pumpAndSettle();
      expect(exportedJson, isNotNull);
      expect(() => jsonDecode(exportedJson!), returnsNormally);

      // Dismiss export dialog
      Navigator.of(tester.element(find.byType(SettingsView))).pop();
      await tester.pumpAndSettle();
      expect(find.byKey(SettingsViewKeys.backupStatusBanner), findsOneWidget);

      // Mutate policy so we verify Local Import restores it
      await engine.setStreamingQualityPolicy(
        engine.networkPolicy.policy.copyWith(
          cellularQuality: QualityTier.high,
          cellularHiresWarningMb: 100,
        ),
      );
      await tester.pumpAndSettle();

      // 2. Import Local JSON
      await _scrollToKey(tester, SettingsViewKeys.importLocalJsonButton);
      await tester.tap(find.byKey(SettingsViewKeys.importLocalJsonButton));
      await tester.pumpAndSettle();
      expect(find.byKey(SettingsViewKeys.importJsonTextField), findsOneWidget);
      await tester.tap(find.byKey(SettingsViewKeys.importJsonConfirmButton));
      await tester.pumpAndSettle();
      expect(engine.networkPolicy.policy.cellularQuality, QualityTier.low);
      expect(engine.networkPolicy.policy.cellularHiresWarningMb, 20);
      expect(find.byKey(SettingsViewKeys.backupStatusBanner), findsOneWidget);

      // 3. WebDAV Backup & Restore end-to-end against InMemoryEngineClient WebDAV source
      await _scrollToKey(tester, SettingsViewKeys.webdavPathField);
      await tester.enterText(
        find.byKey(SettingsViewKeys.webdavPathField),
        '/backups/phase3b-test.json',
      );
      await tester.pumpAndSettle();

      await _scrollToKey(tester, SettingsViewKeys.webdavBackupButton);
      await tester.tap(find.byKey(SettingsViewKeys.webdavBackupButton));
      await tester.pumpAndSettle();
      expect(find.byKey(SettingsViewKeys.backupStatusBanner), findsOneWidget);

      // Mutate state again, then Restore from WebDAV
      await engine.setStreamingQualityPolicy(
        engine.networkPolicy.policy.copyWith(
          cellularQuality: QualityTier.lossless,
          cellularHiresWarningMb: 200,
        ),
      );
      await tester.pumpAndSettle();

      await _scrollToKey(tester, SettingsViewKeys.webdavRestoreButton);
      await tester.tap(find.byKey(SettingsViewKeys.webdavRestoreButton));
      await tester.pumpAndSettle();
      expect(engine.networkPolicy.policy.cellularQuality, QualityTier.low);
      expect(engine.networkPolicy.policy.cellularHiresWarningMb, 20);
    },
  );
}
