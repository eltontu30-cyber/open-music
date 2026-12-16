import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import 'models/music_models.dart';
import 'providers/app_providers.dart';
import 'services/audio_handler.dart';
import 'services/engine_client.dart';
import 'views/library_view.dart';
import 'views/now_playing_page.dart';
import 'views/playlists_view.dart';
import 'views/sources_view.dart';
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
  });

  final OpenMusicEngineClient engine;
  final OpenMusicAudioHandler? audioHandler;

  @override
  State<OpenMusicRootApp> createState() => _OpenMusicRootAppState();
}

class _OpenMusicRootAppState extends State<OpenMusicRootApp> {
  late final GoRouter _router;

  @override
  void initState() {
    super.initState();
    _router = GoRouter(
      initialLocation: '/library',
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
                  path: '/library',
                  builder: (_, _) => const LibraryView(),
                ),
              ],
            ),
            StatefulShellBranch(
              routes: [
                GoRoute(
                  path: '/playlists',
                  builder: (_, _) => const PlaylistsView(),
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
          path: '/now-playing',
          builder: (_, _) => const NowPlayingPage(),
        ),
      ],
    );
  }

  @override
  void dispose() {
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
      child: MaterialApp.router(
        title: 'Open Music',
        debugShowCheckedModeBanner: false,
        themeMode: ThemeMode.dark,
        darkTheme: ThemeData(
          useMaterial3: true,
          brightness: Brightness.dark,
          colorSchemeSeed: const Color(0xFF4F8CFF),
          scaffoldBackgroundColor: const Color(0xFF0E1117),
        ),
        routerConfig: _router,
      ),
    );
  }
}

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
      endDrawer: QueueDrawer(engine: engine),
      body: Column(
        children: [
          Expanded(
            child: Row(
              children: [
                if (isWide)
                  NavigationRail(
                    selectedIndex: selectedIndex,
                    onDestinationSelected: _onSelectIndex,
                    labelType: NavigationRailLabelType.all,
                    leading: const Padding(
                      padding: EdgeInsets.symmetric(vertical: 16),
                      child: Icon(Icons.graphic_eq, size: 30),
                    ),
                    destinations: const [
                      NavigationRailDestination(
                        icon: Icon(Icons.library_music_outlined),
                        selectedIcon: Icon(Icons.library_music),
                        label: Text('曲库'),
                      ),
                      NavigationRailDestination(
                        icon: Icon(Icons.queue_music_outlined),
                        selectedIcon: Icon(Icons.queue_music),
                        label: Text('歌单'),
                      ),
                      NavigationRailDestination(
                        icon: Icon(Icons.cloud_outlined),
                        selectedIcon: Icon(Icons.cloud),
                        label: Text('音源'),
                      ),
                    ],
                  ),
                Expanded(child: SafeArea(child: navigationShell)),
              ],
            ),
          ),
          _NowPlayingBar(engine: engine),
        ],
      ),
      bottomNavigationBar: isWide
          ? null
          : NavigationBar(
              selectedIndex: selectedIndex,
              onDestinationSelected: _onSelectIndex,
              destinations: const [
                NavigationDestination(
                  icon: Icon(Icons.library_music_outlined),
                  selectedIcon: Icon(Icons.library_music),
                  label: '曲库',
                ),
                NavigationDestination(
                  icon: Icon(Icons.queue_music_outlined),
                  selectedIcon: Icon(Icons.queue_music),
                  label: '歌单',
                ),
                NavigationDestination(
                  icon: Icon(Icons.cloud_outlined),
                  selectedIcon: Icon(Icons.cloud),
                  label: '音源',
                ),
              ],
            ),
    );
  }
}

class _NowPlayingBar extends StatelessWidget {
  const _NowPlayingBar({required this.engine});

  final OpenMusicEngineClient engine;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final snap = engine.playback;
        final track = snap.currentTrack;
        final isPlaying = snap.state == PlaybackState.playing;
        final maxMs = (snap.durationMs > 0 ? snap.durationMs : 1).toDouble();
        final curMs = snap.positionMs.clamp(0, maxMs.toInt()).toDouble();
        final artPath = engine.artworkPathForHash(track?.artworkHash);
        final isWide = MediaQuery.of(context).size.width >= 720;

        return Material(
          color: const Color(0xFF161B22),
          elevation: 8,
          child: InkWell(
            onTap: () => context.push('/now-playing'),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 8),
              child: Row(
                children: [
                  ArtworkBox(
                    artworkPath: artPath,
                    size: 40,
                    icon: Icons.music_note_rounded,
                  ),
                  const SizedBox(width: 12),
                  Expanded(
                    flex: 3,
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        Text(
                          track?.title ?? '未在播放 — 点击曲库曲目开始无损串流',
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: const TextStyle(fontWeight: FontWeight.w600),
                        ),
                        if (snap.lastError != null)
                          Tooltip(
                            message: snap.lastError!,
                            child: Text(
                              snap.lastError!,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: Theme.of(context).textTheme.bodySmall?.copyWith(
                                color: Theme.of(context).colorScheme.error,
                              ),
                            ),
                          )
                        else if (snap.handoffNotice != null)
                          Text(
                            snap.handoffNotice!,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: Theme.of(context).textTheme.bodySmall?.copyWith(
                              color: Theme.of(context).colorScheme.primary,
                            ),
                          )
                        else if (track != null)
                          Text(
                            '${track.artist ?? "Unknown"} · ${track.audioQualityLabel}',
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: Theme.of(context).textTheme.bodySmall,
                          ),
                      ],
                    ),
                  ),
                  if (engine.isYouTubeTrack(track))
                    IconButton(
                      tooltip: '在 YouTube Music 中打开',
                      icon: const Icon(Icons.open_in_new_rounded),
                      onPressed: () => engine.openYouTubeTrackInApp(track!),
                    ),
                  if (isWide)
                    IconButton(
                      tooltip: '上一首',
                      icon: const Icon(Icons.skip_previous_rounded),
                      onPressed: track == null ? null : engine.previousTrack,
                    ),
                  IconButton(
                    tooltip: isPlaying ? '暂停' : '播放',
                    icon: Icon(
                      isPlaying
                          ? Icons.pause_circle_filled_rounded
                          : Icons.play_circle_filled_rounded,
                      size: 36,
                    ),
                    onPressed: track == null ? null : engine.togglePlayPause,
                  ),
                  if (isWide)
                    IconButton(
                      tooltip: '下一首',
                      icon: const Icon(Icons.skip_next_rounded),
                      onPressed: track == null ? null : engine.nextTrack,
                    ),
                  if (isWide)
                    Expanded(
                      flex: 3,
                      child: Slider(
                        value: curMs,
                        max: maxMs,
                        onChanged: track == null
                            ? null
                            : (v) => engine.seekMs(v.round()),
                      ),
                    ),
                  IconButton(
                    tooltip: '播放队列',
                    icon: const Icon(Icons.queue_music_rounded),
                    onPressed: () => Scaffold.maybeOf(context)?.openEndDrawer(),
                  ),
                ],
              ),
            ),
          ),
        );
      },
    );
  }
}
