import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import 'models/music_models.dart';
import 'providers/app_providers.dart';
import 'services/audio_handler.dart';
import 'services/engine_client.dart';
import 'services/network_monitor.dart';
import 'theme/app_theme.dart';
import 'views/detail_views.dart';
import 'views/home_view.dart';
import 'views/library_view.dart';
import 'views/now_playing_page.dart';
import 'views/playlists_view.dart';
import 'views/search_view.dart';
import 'views/settings_view.dart';
import 'views/sources_view.dart';
import 'widgets/ag_components.dart';
import 'widgets/artwork_box.dart';
import 'widgets/queue_drawer.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  OpenMusicEngineClient engine;
  try {
    engine = await RustFfiEngineClient.create();
  } catch (err) {
    debugPrint('RustFfiEngineClient init failed ($err); using fallback');
    engine = InMemoryEngineClient();
  }
  final audioHandler = await initOpenMusicAudioHandler(engine);
  runApp(OpenMusicRootApp(engine: engine, audioHandler: audioHandler));
}

class OpenMusicRootApp extends StatefulWidget {
  const OpenMusicRootApp({
    super.key,
    required this.engine,
    this.audioHandler,
    this.networkMonitor,
    this.initialLocation = '/home',
  });

  final OpenMusicEngineClient engine;
  final OpenMusicAudioHandler? audioHandler;
  final NetworkStateMonitor? networkMonitor;
  final String initialLocation;

  @override
  State<OpenMusicRootApp> createState() => _OpenMusicRootAppState();
}

class _OpenMusicRootAppState extends State<OpenMusicRootApp>
    with WidgetsBindingObserver {
  late final GoRouter _router;
  late final NetworkStateMonitor _networkMonitor;
  late final bool _ownsNetworkMonitor;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _ownsNetworkMonitor = widget.networkMonitor == null;
    _networkMonitor =
        widget.networkMonitor ?? NetworkStateMonitor(engine: widget.engine);
    unawaited(_networkMonitor.start());
    _router = GoRouter(
      initialLocation: widget.initialLocation,
      routes: [
        StatefulShellRoute.indexedStack(
          builder: (context, state, navigationShell) {
            return OpenMusicShell(
              engine: widget.engine,
              navigationShell: navigationShell,
            );
          },
          branches: [
            StatefulShellBranch(
              routes: [
                GoRoute(
                  path: '/home',
                  builder: (_, _) => const HomeView(),
                ),
              ],
            ),
            StatefulShellBranch(
              routes: [
                GoRoute(
                  path: '/library',
                  builder: (_, _) => const LibraryView(),
                ),
              ],
            ),
            StatefulShellBranch(
              routes: [
                GoRoute(
                  path: '/sources',
                  builder: (_, _) => const SourcesView(),
                ),
              ],
            ),
          ],
        ),
        GoRoute(
          path: '/search',
          builder: (_, _) => const SearchView(),
        ),
        GoRoute(
          path: '/settings',
          builder: (_, _) => const SettingsView(),
        ),
        GoRoute(
          path: '/playlists',
          builder: (_, _) => const PlaylistsView(),
        ),
        GoRoute(
          path: '/playlist/:id',
          builder: (_, state) => PlaylistDetailPage(
            playlistId: Uri.decodeComponent(state.pathParameters['id'] ?? ''),
          ),
        ),
        GoRoute(
          path: '/album/:name',
          builder: (_, state) => AlbumDetailPage(
            albumName: Uri.decodeComponent(state.pathParameters['name'] ?? ''),
          ),
        ),
        GoRoute(
          path: '/singer/:name',
          builder: (_, state) => SingerDetailPage(
            singerName: Uri.decodeComponent(state.pathParameters['name'] ?? ''),
          ),
        ),
        GoRoute(
          path: '/source/:id',
          builder: (_, state) => SourceFolderDetailPage(
            sourceId: Uri.decodeComponent(state.pathParameters['id'] ?? ''),
          ),
        ),
        GoRoute(
          path: '/now-playing',
          pageBuilder: (context, state) => CustomTransitionPage<void>(
            key: state.pageKey,
            child: const NowPlayingPage(),
            transitionDuration: const Duration(milliseconds: 280),
            reverseTransitionDuration: const Duration(milliseconds: 220),
            transitionsBuilder: (context, animation, _, child) {
              final curved = CurvedAnimation(
                parent: animation,
                curve: Curves.easeOutCubic,
                reverseCurve: Curves.easeInCubic,
              );
              return SlideTransition(
                position: Tween<Offset>(
                  begin: const Offset(0, 1),
                  end: Offset.zero,
                ).animate(curved),
                child: child,
              );
            },
          ),
        ),
      ],
    );
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.paused ||
        state == AppLifecycleState.inactive ||
        state == AppLifecycleState.hidden ||
        state == AppLifecycleState.detached) {
      unawaited(widget.engine.persistSessionNow());
    }
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    if (_ownsNetworkMonitor) {
      unawaited(_networkMonitor.dispose());
    }
    final handler = widget.audioHandler;
    if (handler != null) {
      unawaited(handler.disposeHandler());
    }
    _router.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return ProviderScope(
      overrides: [
        engineClientProvider.overrideWithValue(widget.engine),
        audioHandlerProvider.overrideWithValue(widget.audioHandler),
      ],
      child: AnnotatedRegion<SystemUiOverlayStyle>(
        value: AppTheme.systemOverlayStyle,
        child: MaterialApp.router(
          title: 'Open Music',
          debugShowCheckedModeBanner: false,
          themeMode: ThemeMode.dark,
          darkTheme: AppTheme.dark(),
          routerConfig: _router,
        ),
      ),
    );
  }
}

/// Responsive YouTube Music × Antigravity shell:
/// - `< 720px` (iPhone / mobile): Frosted bottom mini player (with 2px progress
///   hairline) stacked cleanly over a minimal 3-tab bar (`首页 / 曲库 / 音源`).
/// - `>= 720px` (Desktop / iPad): Sleek 228px left sidebar with pinned playlists
///   + full-width desktop bottom playback bar.
class OpenMusicShell extends StatelessWidget {
  const OpenMusicShell({
    super.key,
    required this.engine,
    required this.navigationShell,
  });

  final OpenMusicEngineClient engine;
  final StatefulNavigationShell navigationShell;

  void _onSelectIndex(int index) {
    navigationShell.goBranch(
      index,
      initialLocation: index == navigationShell.currentIndex,
    );
  }

  @override
  Widget build(BuildContext context) {
    final isWide = MediaQuery.of(context).size.width >= 720;
    final selectedIndex = navigationShell.currentIndex;

    return Scaffold(
      backgroundColor: AppColors.canvas,
      endDrawer: QueueDrawer(engine: engine),
      body: Column(
        children: [
          Expanded(
            child: Row(
              children: [
                if (isWide)
                  _DesktopSidebar(
                    engine: engine,
                    selectedIndex: selectedIndex,
                    onSelect: _onSelectIndex,
                  ),
                Expanded(
                  child: navigationShell,
                ),
              ],
            ),
          ),
          if (isWide)
            _DesktopPlayerBar(engine: engine)
          else
            _MobileBottomChrome(
              engine: engine,
              selectedIndex: selectedIndex,
              onSelect: _onSelectIndex,
            ),
        ],
      ),
    );
  }
}

// ============================================================================
// Desktop Left Sidebar (YouTube Music Desktop × Antigravity)
// ============================================================================

class _DesktopSidebar extends StatelessWidget {
  const _DesktopSidebar({
    required this.engine,
    required this.selectedIndex,
    required this.onSelect,
  });

  final OpenMusicEngineClient engine;
  final int selectedIndex;
  final ValueChanged<int> onSelect;

  @override
  Widget build(BuildContext context) {
    return Container(
      width: 228,
      decoration: const BoxDecoration(
        color: AppColors.surface,
        border: Border(right: BorderSide(color: AppColors.borderSubtle)),
      ),
      child: SafeArea(
        bottom: false,
        child: ListenableBuilder(
          listenable: engine,
          builder: (context, _) {
            return Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                const Padding(
                  padding: EdgeInsets.fromLTRB(18, 18, 18, 16),
                  child: Row(
                    children: [
                      AgBrandMark(size: 30),
                      SizedBox(width: 10),
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(
                              'Open Music',
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                fontSize: 16,
                                fontWeight: FontWeight.w700,
                                letterSpacing: -0.35,
                                color: AppColors.textPrimary,
                              ),
                            ),
                            Text(
                              'LOSSLESS CORE',
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                fontSize: 9,
                                fontWeight: FontWeight.w600,
                                letterSpacing: 1.0,
                                color: AppColors.accent,
                              ),
                            ),
                          ],
                        ),
                      ),
                    ],
                  ),
                ),
                _SidebarNavItem(
                  icon: Icons.home_outlined,
                  selectedIcon: Icons.home_rounded,
                  label: '首页',
                  selected: selectedIndex == 0,
                  onTap: () => onSelect(0),
                ),
                _SidebarNavItem(
                  icon: Icons.library_music_outlined,
                  selectedIcon: Icons.library_music_rounded,
                  label: '曲库',
                  selected: selectedIndex == 1,
                  onTap: () => onSelect(1),
                ),
                _SidebarNavItem(
                  icon: Icons.cloud_outlined,
                  selectedIcon: Icons.cloud_rounded,
                  label: '音源',
                  selected: selectedIndex == 2,
                  onTap: () => onSelect(2),
                ),
                _SidebarNavItem(
                  icon: Icons.search_rounded,
                  selectedIcon: Icons.search_rounded,
                  label: '搜索',
                  selected: false,
                  onTap: () => context.push('/search'),
                ),
                _SidebarNavItem(
                  icon: Icons.settings_outlined,
                  selectedIcon: Icons.settings_rounded,
                  label: '设置',
                  selected: false,
                  onTap: () => context.push('/settings'),
                ),
                const Padding(
                  padding: EdgeInsets.symmetric(horizontal: 16, vertical: 12),
                  child: Divider(height: 1),
                ),
                Padding(
                  padding: const EdgeInsets.fromLTRB(18, 0, 12, 6),
                  child: Row(
                    children: [
                      const Text(
                        '我的歌单',
                        style: TextStyle(
                          fontSize: 11.5,
                          fontWeight: FontWeight.w600,
                          letterSpacing: 0.4,
                          color: AppColors.textTertiary,
                        ),
                      ),
                      const Spacer(),
                      IconButton(
                        tooltip: '新建歌单',
                        visualDensity: VisualDensity.compact,
                        icon: const Icon(
                          Icons.add_rounded,
                          size: 17,
                          color: AppColors.textSecondary,
                        ),
                        onPressed: () =>
                            showCreatePlaylistDialog(context, engine),
                      ),
                    ],
                  ),
                ),
                Expanded(
                  child: ListView.builder(
                    padding: const EdgeInsets.symmetric(horizontal: 10),
                    itemCount: engine.playlists.length,
                    itemBuilder: (context, index) {
                      final pl = engine.playlists[index];
                      final isYt = pl.externalId != null &&
                          pl.externalId!.trim().isNotEmpty;
                      return InkWell(
                        onTap: () => context.push(
                          '/playlist/${Uri.encodeComponent(pl.id)}',
                        ),
                        borderRadius: BorderRadius.circular(AppRadii.sm),
                        child: Padding(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 10,
                            vertical: 8,
                          ),
                          child: Row(
                            children: [
                              Icon(
                                isYt
                                    ? Icons.smart_display_rounded
                                    : Icons.queue_music_rounded,
                                size: 16,
                                color: isYt
                                    ? AppColors.youtubeTint
                                    : AppColors.textTertiary,
                              ),
                              const SizedBox(width: 9),
                              Expanded(
                                child: Text(
                                  pl.name,
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: const TextStyle(
                                    fontSize: 13,
                                    color: AppColors.textSecondary,
                                  ),
                                ),
                              ),
                            ],
                          ),
                        ),
                      );
                    },
                  ),
                ),
              ],
            );
          },
        ),
      ),
    );
  }
}

class _SidebarNavItem extends StatelessWidget {
  const _SidebarNavItem({
    required this.icon,
    required this.selectedIcon,
    required this.label,
    required this.selected,
    required this.onTap,
  });

  final IconData icon;
  final IconData selectedIcon;
  final String label;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 2),
      child: Material(
        color: selected ? AppColors.surfaceElevated : Colors.transparent,
        borderRadius: BorderRadius.circular(AppRadii.md),
        child: InkWell(
          onTap: onTap,
          borderRadius: BorderRadius.circular(AppRadii.md),
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
            decoration: selected
                ? BoxDecoration(
                    borderRadius: BorderRadius.circular(AppRadii.md),
                    border: Border.all(color: AppColors.borderSubtle),
                  )
                : null,
            child: Row(
              children: [
                Icon(
                  selected ? selectedIcon : icon,
                  size: 20,
                  color: selected
                      ? AppColors.textPrimary
                      : AppColors.textSecondary,
                ),
                const SizedBox(width: 12),
                Text(
                  label,
                  style: TextStyle(
                    fontSize: 13.5,
                    fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
                    color: selected
                        ? AppColors.textPrimary
                        : AppColors.textSecondary,
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

// ============================================================================
// Mobile Bottom Chrome: Flush Mini Player + 2px Hairline Progress + 3 Tabs
// ============================================================================

class _MobileBottomChrome extends StatelessWidget {
  const _MobileBottomChrome({
    required this.engine,
    required this.selectedIndex,
    required this.onSelect,
  });

  final OpenMusicEngineClient engine;
  final int selectedIndex;
  final ValueChanged<int> onSelect;

  @override
  Widget build(BuildContext context) {
    return AgGlassSurface(
      borderTop: true,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          _MobileMiniPlayer(engine: engine),
          const Divider(height: 1),
          SafeArea(
            top: false,
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
              child: Row(
                children: [
                  _BottomNavTab(
                    icon: Icons.home_outlined,
                    selectedIcon: Icons.home_rounded,
                    label: '首页',
                    selected: selectedIndex == 0,
                    onTap: () => onSelect(0),
                  ),
                  _BottomNavTab(
                    icon: Icons.library_music_outlined,
                    selectedIcon: Icons.library_music_rounded,
                    label: '曲库',
                    selected: selectedIndex == 1,
                    onTap: () => onSelect(1),
                  ),
                  _BottomNavTab(
                    icon: Icons.cloud_outlined,
                    selectedIcon: Icons.cloud_rounded,
                    label: '音源',
                    selected: selectedIndex == 2,
                    onTap: () => onSelect(2),
                  ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _BottomNavTab extends StatelessWidget {
  const _BottomNavTab({
    required this.icon,
    required this.selectedIcon,
    required this.label,
    required this.selected,
    required this.onTap,
  });

  final IconData icon;
  final IconData selectedIcon;
  final String label;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final color = selected ? AppColors.textPrimary : AppColors.textTertiary;
    return Expanded(
      child: InkWell(
        onTap: onTap,
        borderRadius: BorderRadius.circular(AppRadii.md),
        child: Padding(
          padding: const EdgeInsets.symmetric(vertical: 4),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Icon(selected ? selectedIcon : icon, size: 22, color: color),
              const SizedBox(height: 3),
              Text(
                label,
                style: TextStyle(
                  fontSize: 10.5,
                  fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
                  color: color,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _MobileMiniPlayer extends StatelessWidget {
  const _MobileMiniPlayer({required this.engine});

  final OpenMusicEngineClient engine;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final snap = engine.playback;
        final track = snap.currentTrack;
        final isPlaying = snap.state == PlaybackState.playing;
        final isYt = engine.isYouTubeTrack(track);
        final progress = snap.durationMs > 0
            ? (snap.positionMs / snap.durationMs).clamp(0.0, 1.0)
            : 0.0;
        final buffered = snap.bufferedRatio;
        final artPath = engine.artworkPathForHash(track?.artworkHash);

        return GestureDetector(
          onVerticalDragEnd: (details) {
            if ((details.primaryVelocity ?? 0) < -180) {
              context.push('/now-playing');
            }
          },
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              // Signature YouTube Music 2px Hairline Seek & Buffer Progress
              SizedBox(
                height: 2,
                child: Stack(
                  fit: StackFit.expand,
                  children: [
                    Container(color: Colors.white.withValues(alpha: 0.08)),
                    FractionallySizedBox(
                      alignment: Alignment.centerLeft,
                      widthFactor: buffered,
                      child: Container(
                        color: AppColors.accent.withValues(alpha: 0.38),
                      ),
                    ),
                    FractionallySizedBox(
                      alignment: Alignment.centerLeft,
                      widthFactor: progress,
                      child: Container(color: AppColors.pillPrimaryBg),
                    ),
                  ],
                ),
              ),
              InkWell(
                onTap: () => context.push('/now-playing'),
                child: Padding(
                  padding: const EdgeInsets.fromLTRB(14, 8, 6, 8),
                  child: Row(
                    children: [
                      ArtworkBox(
                        artworkPath: artPath,
                        seed: track?.album ?? track?.title,
                        size: 40,
                        borderRadius: AppRadii.sm,
                        icon: isYt
                            ? Icons.smart_display_rounded
                            : Icons.music_note_rounded,
                        isYouTube: isYt,
                      ),
                      const SizedBox(width: 11),
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            Text(
                              track?.title ?? '未在播放 — 选择歌曲开始无损串流',
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: const TextStyle(
                                fontSize: 13.5,
                                fontWeight: FontWeight.w600,
                                color: AppColors.textPrimary,
                              ),
                            ),
                            const SizedBox(height: 1),
                            if (snap.lastError != null)
                              Text(
                                snap.lastError!,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: const TextStyle(
                                  fontSize: 11.5,
                                  color: AppColors.danger,
                                ),
                              )
                            else if (snap.handoffNotice != null)
                              Text(
                                snap.handoffNotice!,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: const TextStyle(
                                  fontSize: 11.5,
                                  color: AppColors.accent,
                                ),
                              )
                            else if (track != null)
                              Text.rich(
                                TextSpan(
                                  children: [
                                    TextSpan(
                                      text: track.artist ?? '未知歌手',
                                      style: const TextStyle(
                                        fontSize: 11.5,
                                        color: AppColors.textSecondary,
                                      ),
                                    ),
                                    const TextSpan(
                                      text: ' · ',
                                      style: TextStyle(
                                        fontSize: 11.5,
                                        color: AppColors.textTertiary,
                                      ),
                                    ),
                                    TextSpan(
                                      text: track.compactQualityLabel,
                                      style: const TextStyle(
                                        fontSize: 11,
                                        color: AppColors.accent,
                                        fontFeatures: AppTheme.tabularFigures,
                                      ),
                                    ),
                                  ],
                                ),
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                              ),
                          ],
                        ),
                      ),
                      if (isYt)
                        IconButton(
                          tooltip: '在 YouTube Music 中打开',
                          visualDensity: VisualDensity.compact,
                          icon: const Icon(
                            Icons.open_in_new_rounded,
                            size: 19,
                            color: AppColors.youtubeTint,
                          ),
                          onPressed: () =>
                              engine.openYouTubeTrackInApp(track!),
                        ),
                      IconButton(
                        tooltip: isPlaying ? '暂停' : '播放',
                        icon: Icon(
                          isPlaying
                              ? Icons.pause_rounded
                              : Icons.play_arrow_rounded,
                          size: 28,
                          color: track == null
                              ? AppColors.textTertiary
                              : AppColors.textPrimary,
                        ),
                        onPressed:
                            track == null ? null : engine.togglePlayPause,
                      ),
                      IconButton(
                        tooltip: '下一首',
                        visualDensity: VisualDensity.compact,
                        icon: Icon(
                          Icons.skip_next_rounded,
                          size: 22,
                          color: track == null
                              ? AppColors.textTertiary
                              : AppColors.textSecondary,
                        ),
                        onPressed: track == null ? null : engine.nextTrack,
                      ),
                    ],
                  ),
                ),
              ),
            ],
          ),
        );
      },
    );
  }
}

// ============================================================================
// Desktop Full-Width Bottom Player Bar
// ============================================================================

class _DesktopPlayerBar extends StatefulWidget {
  const _DesktopPlayerBar({required this.engine});

  final OpenMusicEngineClient engine;

  @override
  State<_DesktopPlayerBar> createState() => _DesktopPlayerBarState();
}

class _DesktopPlayerBarState extends State<_DesktopPlayerBar> {
  int? _previewSeekMs;

  @override
  Widget build(BuildContext context) {
    final engine = widget.engine;
    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final snap = engine.playback;
        final track = snap.currentTrack;
        final isPlaying = snap.state == PlaybackState.playing;
        final isYt = engine.isYouTubeTrack(track);
        final artPath = engine.artworkPathForHash(track?.artworkHash);
        final shownPosMs = track == null
            ? 0
            : (_previewSeekMs ?? snap.positionMs);

        return Container(
          decoration: const BoxDecoration(
            color: AppColors.surface,
            border: Border(top: BorderSide(color: AppColors.borderSubtle)),
          ),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              SizedBox(
                height: 10,
                child: AgSeekBar(
                  trackId: track?.id,
                  positionMs: snap.positionMs,
                  durationMs: snap.durationMs,
                  bufferedRatio: snap.bufferedRatio,
                  enabled: track != null,
                  onSeekMs: engine.seekMs,
                  trackHeight: 2.5,
                  thumbRadius: 4,
                  overlayRadius: 10,
                  onPreviewPositionChanged: (ms) {
                    if (_previewSeekMs != ms) {
                      setState(() => _previewSeekMs = ms);
                    }
                  },
                ),
              ),
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 4, 16, 10),
                child: Row(
                  children: [
                    // Left: Transport + Time
                    IconButton(
                      tooltip: '上一首',
                      icon: const Icon(Icons.skip_previous_rounded, size: 22),
                      onPressed: track == null ? null : engine.previousTrack,
                    ),
                    Material(
                      color: track == null
                          ? AppColors.surfaceHover
                          : AppColors.pillPrimaryBg,
                      shape: const CircleBorder(),
                      child: InkWell(
                        customBorder: const CircleBorder(),
                        onTap: track == null ? null : engine.togglePlayPause,
                        child: Tooltip(
                          message: isPlaying ? '暂停' : '播放',
                          child: SizedBox(
                            width: 38,
                            height: 38,
                            child: Icon(
                              isPlaying
                                  ? Icons.pause_rounded
                                  : Icons.play_arrow_rounded,
                              size: 22,
                              color: track == null
                                  ? AppColors.textTertiary
                                  : AppColors.pillPrimaryFg,
                            ),
                          ),
                        ),
                      ),
                    ),
                    IconButton(
                      tooltip: '下一首',
                      icon: const Icon(Icons.skip_next_rounded, size: 22),
                      onPressed: track == null ? null : engine.nextTrack,
                    ),
                    const SizedBox(width: 6),
                    Text(
                      '${formatMsDuration(shownPosMs)} / ${formatMsDuration(snap.durationMs)}',
                      style: const TextStyle(
                        fontSize: 11.5,
                        color: AppColors.textSecondary,
                        fontFeatures: AppTheme.tabularFigures,
                      ),
                    ),
                    const SizedBox(width: 20),

                    // Center: Track Card
                    Expanded(
                      child: InkWell(
                        onTap: () => context.push('/now-playing'),
                        borderRadius: BorderRadius.circular(AppRadii.md),
                        child: Padding(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 8,
                            vertical: 4,
                          ),
                          child: Row(
                            children: [
                              ArtworkBox(
                                artworkPath: artPath,
                                seed: track?.album ?? track?.title,
                                size: 42,
                                borderRadius: AppRadii.sm,
                                isYouTube: isYt,
                              ),
                              const SizedBox(width: 12),
                              Expanded(
                                child: Column(
                                  crossAxisAlignment: CrossAxisAlignment.start,
                                  mainAxisSize: MainAxisSize.min,
                                  children: [
                                    Text(
                                      track?.title ?? '未在播放 — 选择歌曲开始无损串流',
                                      maxLines: 1,
                                      overflow: TextOverflow.ellipsis,
                                      style: const TextStyle(
                                        fontSize: 14,
                                        fontWeight: FontWeight.w600,
                                        color: AppColors.textPrimary,
                                      ),
                                    ),
                                    if (snap.lastError != null)
                                      Text(
                                        snap.lastError!,
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: const TextStyle(
                                          fontSize: 11.5,
                                          color: AppColors.danger,
                                        ),
                                      )
                                    else if (snap.handoffNotice != null)
                                      Text(
                                        snap.handoffNotice!,
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: const TextStyle(
                                          fontSize: 11.5,
                                          color: AppColors.accent,
                                        ),
                                      )
                                    else if (track != null)
                                      Text(
                                        '${track.artist ?? "未知歌手"} · ${track.audioQualityLabel}',
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: const TextStyle(
                                          fontSize: 11.5,
                                          color: AppColors.textSecondary,
                                          fontFeatures: AppTheme.tabularFigures,
                                        ),
                                      ),
                                  ],
                                ),
                              ),
                            ],
                          ),
                        ),
                      ),
                    ),

                    // Right: YouTube Handoff + Volume + Queue
                    if (isYt)
                      IconButton(
                        tooltip: '在 YouTube Music 中打开',
                        icon: const Icon(
                          Icons.open_in_new_rounded,
                          size: 19,
                          color: AppColors.youtubeTint,
                        ),
                        onPressed: () => engine.openYouTubeTrackInApp(track!),
                      ),
                    const Icon(
                      Icons.volume_up_rounded,
                      size: 18,
                      color: AppColors.textTertiary,
                    ),
                    SizedBox(
                      width: 100,
                      child: Slider(
                        value: snap.volume.clamp(0.0, 1.0),
                        onChanged: engine.setVolume,
                      ),
                    ),
                    IconButton(
                      tooltip: '播放队列',
                      icon: const Icon(Icons.queue_music_rounded, size: 21),
                      onPressed: () =>
                          Scaffold.maybeOf(context)?.openEndDrawer(),
                    ),
                  ],
                ),
              ),
            ],
          ),
        );
      },
    );
  }
}
