import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../models/music_models.dart';
import '../providers/app_providers.dart';
import '../services/engine_client.dart';
import '../theme/app_theme.dart';
import '../widgets/ag_components.dart';
import '../widgets/artwork_box.dart';
import '../widgets/queue_drawer.dart';
import 'playlists_view.dart';

/// YouTube Music-inspired Home landing view styled in Antigravity Obsidian Dark.
class HomeView extends ConsumerWidget {
  const HomeView({super.key});

  List<MusicTrack> _filterTracks(
    OpenMusicEngineClient engine,
    HomeFilter filter,
  ) {
    if (filter == HomeFilter.all) return engine.tracks;
    final kindBySourceId = {
      for (final s in engine.sources) s.id: s.kind,
    };
    return engine.tracks.where((t) {
      final kind = kindBySourceId[t.sourceId];
      return switch (filter) {
        HomeFilter.all => true,
        HomeFilter.hiRes => t.isHiRes && kind != SourceKind.youtube,
        HomeFilter.local => kind == SourceKind.local,
        HomeFilter.webdav => kind == SourceKind.webdav,
        HomeFilter.cloud => kind == SourceKind.googleDrive ||
            kind == SourceKind.oneDrive ||
            kind == SourceKind.dropbox ||
            kind == SourceKind.s3,
        HomeFilter.youtube => kind == SourceKind.youtube,
      };
    }).toList();
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final engine = ref.watch(engineClientProvider);
    final activeFilter = ref.watch(homeFilterProvider);
    final isWide = MediaQuery.of(context).size.width >= 720;

    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final filteredTracks = _filterTracks(engine, activeFilter);
        final allTracks = engine.tracks;
        final currentId = engine.playback.currentTrack?.id;
        final isPlaying = engine.playback.state == PlaybackState.playing;

        // Group albums & singers from filtered tracks (or full library fallback)
        final albumSource = filteredTracks.isNotEmpty ? filteredTracks : allTracks;
        final albumsMap = <String, List<MusicTrack>>{};
        final singersMap = <String, List<MusicTrack>>{};
        for (final t in albumSource) {
          final album = (t.album != null && t.album!.trim().isNotEmpty)
              ? t.album!.trim()
              : 'Single';
          albumsMap.putIfAbsent(album, () => []).add(t);
          final singer = (t.artist != null && t.artist!.trim().isNotEmpty)
              ? t.artist!.trim()
              : '未知歌手';
          singersMap.putIfAbsent(singer, () => []).add(t);
        }
        final albums = albumsMap.entries.toList();
        final singers = singersMap.entries.toList();
        final playlists = engine.playlists;

        final topInset = MediaQuery.paddingOf(context).top;

        return AgTopSafeScrollFrame(
          child: DecoratedBox(
            decoration: BoxDecoration(
              gradient: RadialGradient(
                center: const Alignment(0, -1.0),
                radius: 1.2,
                colors: [
                  AppColors.accent.withValues(alpha: 0.13),
                  AppColors.canvas,
                ],
              ),
            ),
            child: CustomScrollView(
              slivers: [
                // Minimalist Obsidian Top Bar
                SliverToBoxAdapter(
                  child: Padding(
                    padding: EdgeInsets.fromLTRB(
                      isWide ? 24 : 16,
                      topInset + (isWide ? 18 : 8),
                      isWide ? 20 : 10,
                      8,
                    ),
                  child: Row(
                    children: [
                      if (!isWide) ...[
                        const AgBrandMark(size: 32),
                        const SizedBox(width: 10),
                        const Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            Text(
                              'Open Music',
                              style: TextStyle(
                                fontSize: 17.5,
                                fontWeight: FontWeight.w700,
                                letterSpacing: -0.4,
                                height: 1.1,
                                color: AppColors.textPrimary,
                              ),
                            ),
                            SizedBox(height: 1),
                            Text(
                              'LOSSLESS CORE',
                              style: TextStyle(
                                fontSize: 9.5,
                                fontWeight: FontWeight.w600,
                                letterSpacing: 1.1,
                                color: AppColors.accent,
                              ),
                            ),
                          ],
                        ),
                      ] else
                        const Text(
                          '首页',
                          style: TextStyle(
                            fontSize: 24,
                            fontWeight: FontWeight.w700,
                            letterSpacing: -0.5,
                            color: AppColors.textPrimary,
                          ),
                        ),
                      const Spacer(),
                      if (isWide)
                        SizedBox(
                          width: 280,
                          child: InkWell(
                            onTap: () => context.push('/search'),
                            borderRadius: BorderRadius.circular(AppRadii.pill),
                            child: Container(
                              height: 36,
                              padding: const EdgeInsets.symmetric(horizontal: 14),
                              decoration: BoxDecoration(
                                color: AppColors.surface,
                                borderRadius:
                                    BorderRadius.circular(AppRadii.pill),
                                border:
                                    Border.all(color: AppColors.borderSubtle),
                              ),
                              child: const Row(
                                children: [
                                  Icon(
                                    Icons.search_rounded,
                                    size: 17,
                                    color: AppColors.textTertiary,
                                  ),
                                  SizedBox(width: 8),
                                  Text(
                                    '搜索歌曲、歌手、专辑...',
                                    style: TextStyle(
                                      fontSize: 13,
                                      color: AppColors.textTertiary,
                                    ),
                                  ),
                                ],
                              ),
                            ),
                          ),
                        )
                      else
                        IconButton(
                          tooltip: '搜索',
                          icon: const Icon(
                            Icons.search_rounded,
                            color: AppColors.textPrimary,
                          ),
                          onPressed: () => context.push('/search'),
                        ),
                      IconButton(
                        tooltip: '打开播放队列',
                        icon: const Icon(
                          Icons.queue_music_rounded,
                          color: AppColors.textPrimary,
                        ),
                        onPressed: () {
                          if (isWide) {
                            Scaffold.maybeOf(context)?.openEndDrawer();
                          } else {
                            showQueueBottomSheet(context, engine);
                          }
                        },
                      ),
                      IconButton(
                        key: const Key('home_settings_button'),
                        tooltip: '设置',
                        icon: const Icon(
                          Icons.settings_outlined,
                          color: AppColors.textPrimary,
                        ),
                        onPressed: () => context.push('/settings'),
                      ),
                    ],
                  ),
                ),
              ),

              // Horizontal YouTube Music-style Filter Pills
              SliverToBoxAdapter(
                child: SizedBox(
                  height: 44,
                  child: ListView.separated(
                    scrollDirection: Axis.horizontal,
                    padding: EdgeInsets.symmetric(
                      horizontal: isWide ? 24 : 16,
                      vertical: 5,
                    ),
                    itemCount: HomeFilter.values.length,
                    separatorBuilder: (_, _) => const SizedBox(width: 8),
                    itemBuilder: (_, index) {
                      final f = HomeFilter.values[index];
                      return AgFilterPill(
                        label: f.label,
                        selected: activeFilter == f,
                        onTap: () =>
                            ref.read(homeFilterProvider.notifier).select(f),
                      );
                    },
                  ),
                ),
              ),

              if (allTracks.isEmpty)
                SliverFillRemaining(
                  hasScrollBody: false,
                  child: AgEmptyState(
                    icon: Icons.graphic_eq_rounded,
                    title: '开始你的无损曲库',
                    message: '连接本地文件夹、家庭 NAS WebDAV、Google Drive 或导入 YouTube 歌单，即可直接无损串流。',
                    actionLabel: '前往音源管理',
                    onAction: () => context.go('/sources'),
                  ),
                )
              else ...[
                if (engine.playback.currentTrack != null &&
                    engine.playback.context != null)
                  SliverToBoxAdapter(
                    child: Padding(
                      padding: EdgeInsets.fromLTRB(
                        isWide ? 24 : 16,
                        12,
                        isWide ? 24 : 16,
                        0,
                      ),
                      child: _ResumeContextCard(
                        engine: engine,
                        track: engine.playback.currentTrack!,
                        playbackContext: engine.playback.context!,
                      ),
                    ),
                  ),

                // Section 1: Quick Picks (快速选歌)
                SliverToBoxAdapter(
                  child: Padding(
                    padding: EdgeInsets.only(top: 14, bottom: 4),
                    child: AgSectionHeader(
                      eyebrow: '根据你的无损曲库',
                      title: '快速选歌',
                      trailingLabel: '播放全部',
                      trailingIsPill: true,
                      padding: EdgeInsets.symmetric(
                        horizontal: isWide ? 24 : 16,
                      ),
                      onTrailingTap: filteredTracks.isEmpty
                          ? null
                          : () => engine.playTrack(
                                filteredTracks.first,
                                queue: filteredTracks,
                                playbackContext: const PlaybackContext(
                                  type: 'library',
                                  id: 'all',
                                  label: '全部曲库',
                                ),
                              ),
                    ),
                  ),
                ),
                if (filteredTracks.isEmpty)
                  SliverToBoxAdapter(
                    child: Padding(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 16,
                        vertical: 20,
                      ),
                      child: Container(
                        padding: const EdgeInsets.all(16),
                        decoration: BoxDecoration(
                          color: AppColors.surface,
                          borderRadius: BorderRadius.circular(AppRadii.lg),
                          border: Border.all(color: AppColors.borderSubtle),
                        ),
                        child: Row(
                          children: [
                            const Icon(
                              Icons.filter_list_off_rounded,
                              size: 20,
                              color: AppColors.textTertiary,
                            ),
                            const SizedBox(width: 10),
                            Expanded(
                              child: Text(
                                '“${activeFilter.label}” 分类下暂无曲目',
                                style: const TextStyle(
                                  fontSize: 13,
                                  color: AppColors.textSecondary,
                                ),
                              ),
                            ),
                            TextButton(
                              onPressed: () => ref
                                  .read(homeFilterProvider.notifier)
                                  .select(HomeFilter.all),
                              child: const Text('查看全部'),
                            ),
                          ],
                        ),
                      ),
                    ),
                  )
                else if (isWide)
                  SliverPadding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 12,
                      vertical: 4,
                    ),
                    sliver: SliverGrid(
                      gridDelegate:
                          const SliverGridDelegateWithFixedCrossAxisCount(
                        crossAxisCount: 2,
                        mainAxisExtent: 66,
                        crossAxisSpacing: 8,
                      ),
                      delegate: SliverChildBuilderDelegate(
                        (context, index) {
                          final track = filteredTracks[index];
                          return ClipRRect(
                            borderRadius: BorderRadius.circular(AppRadii.md),
                            child: AgTrackTile(
                              track: track,
                              engine: engine,
                              compact: true,
                              isCurrent: track.id == currentId,
                              isPlaying: isPlaying,
                              onTap: () => engine.playTrack(
                                track,
                                queue: filteredTracks,
                                playbackContext: const PlaybackContext(
                                  type: 'library',
                                  id: 'all',
                                  label: '全部曲库',
                                ),
                              ),
                            ),
                          );
                        },
                        childCount: filteredTracks.length.clamp(0, 8),
                      ),
                    ),
                  )
                else
                  SliverToBoxAdapter(
                    child: _MobileQuickPicks(
                      engine: engine,
                      tracks: filteredTracks,
                      currentId: currentId,
                      isPlaying: isPlaying,
                    ),
                  ),

                // Section 2: Featured Albums Shelf (精选专辑)
                if (albums.isNotEmpty) ...[
                  SliverToBoxAdapter(
                    child: Padding(
                      padding: const EdgeInsets.only(top: 20, bottom: 10),
                      child: AgSectionHeader(
                        title: '精选专辑',
                        trailingLabel: '全部',
                        padding: EdgeInsets.symmetric(
                          horizontal: isWide ? 24 : 16,
                        ),
                        onTrailingTap: () {
                          ref
                              .read(libraryCategoryProvider.notifier)
                              .select(LibraryCategory.albums);
                          context.go('/library');
                        },
                      ),
                    ),
                  ),
                  SliverToBoxAdapter(
                    child: SizedBox(
                      height: 196,
                      child: ListView.separated(
                        scrollDirection: Axis.horizontal,
                        padding: EdgeInsets.symmetric(
                          horizontal: isWide ? 24 : 16,
                        ),
                        itemCount: albums.length,
                        separatorBuilder: (_, _) => const SizedBox(width: 12),
                        itemBuilder: (context, index) {
                          final entry = albums[index];
                          final first = entry.value.first;
                          final isYt = engine.isYouTubeTrack(first);
                          return SizedBox(
                            width: 144,
                            child: InkWell(
                              onTap: () => context.push(
                                '/album/${Uri.encodeComponent(entry.key)}',
                              ),
                              borderRadius: BorderRadius.circular(AppRadii.md),
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                children: [
                                  ArtworkBox(
                                    artworkPath: engine
                                        .artworkPathForHash(first.artworkHash),
                                    seed: entry.key,
                                    size: 144,
                                    borderRadius: AppRadii.md,
                                    icon: Icons.album_rounded,
                                    isYouTube: isYt,
                                  ),
                                  const SizedBox(height: 8),
                                  Text(
                                    entry.key,
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: const TextStyle(
                                      fontSize: 13.5,
                                      fontWeight: FontWeight.w600,
                                      color: AppColors.textPrimary,
                                    ),
                                  ),
                                  const SizedBox(height: 1),
                                  Text(
                                    first.artist ?? '未知歌手',
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: const TextStyle(
                                      fontSize: 11.5,
                                      color: AppColors.textSecondary,
                                    ),
                                  ),
                                ],
                              ),
                            ),
                          );
                        },
                      ),
                    ),
                  ),
                ],

                // Section 3: My Playlists Shelf (我的歌单)
                SliverToBoxAdapter(
                  child: Padding(
                    padding: const EdgeInsets.only(top: 18, bottom: 10),
                    child: AgSectionHeader(
                      title: '我的歌单',
                      trailingLabel: '全部',
                      padding: EdgeInsets.symmetric(
                        horizontal: isWide ? 24 : 16,
                      ),
                      onTrailingTap: () {
                        ref
                            .read(libraryCategoryProvider.notifier)
                            .select(LibraryCategory.playlists);
                        context.go('/library');
                      },
                    ),
                  ),
                ),
                SliverToBoxAdapter(
                  child: SizedBox(
                    height: 196,
                    child: ListView.separated(
                      scrollDirection: Axis.horizontal,
                      padding: EdgeInsets.symmetric(
                        horizontal: isWide ? 24 : 16,
                      ),
                      itemCount: playlists.length + 1,
                      separatorBuilder: (_, _) => const SizedBox(width: 12),
                      itemBuilder: (context, index) {
                        if (index == playlists.length) {
                          return SizedBox(
                            width: 144,
                            child: InkWell(
                              onTap: () async {
                                final created = await showCreatePlaylistDialog(
                                  context,
                                  engine,
                                );
                                if (created != null && context.mounted) {
                                  context.push(
                                    '/playlist/${Uri.encodeComponent(created.id)}',
                                  );
                                }
                              },
                              borderRadius: BorderRadius.circular(AppRadii.md),
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                children: [
                                  Container(
                                    width: 144,
                                    height: 144,
                                    decoration: BoxDecoration(
                                      color: AppColors.surface,
                                      borderRadius:
                                          BorderRadius.circular(AppRadii.md),
                                      border: Border.all(
                                        color: AppColors.borderSubtle,
                                      ),
                                    ),
                                    child: const Icon(
                                      Icons.add_rounded,
                                      size: 32,
                                      color: AppColors.textSecondary,
                                    ),
                                  ),
                                  const SizedBox(height: 8),
                                  const Text(
                                    '新建歌单',
                                    style: TextStyle(
                                      fontSize: 13.5,
                                      fontWeight: FontWeight.w600,
                                      color: AppColors.textSecondary,
                                    ),
                                  ),
                                ],
                              ),
                            ),
                          );
                        }

                        final pl = playlists[index];
                        final isYt = pl.externalId != null &&
                            pl.externalId!.trim().isNotEmpty;
                        final plTracks = engine.playlistTracks(pl.id);
                        return SizedBox(
                          width: 144,
                          child: InkWell(
                            onTap: () => context.push(
                              '/playlist/${Uri.encodeComponent(pl.id)}',
                            ),
                            borderRadius: BorderRadius.circular(AppRadii.md),
                            child: Column(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: [
                                Stack(
                                  children: [
                                    ArtworkBox(
                                      artworkPath: engine.artworkPathForHash(
                                        pl.artworkHash,
                                      ),
                                      seed: pl.name,
                                      size: 144,
                                      borderRadius: AppRadii.md,
                                      icon: isYt
                                          ? Icons.smart_display_rounded
                                          : Icons.queue_music_rounded,
                                      isYouTube: isYt,
                                    ),
                                    if (isYt)
                                      Positioned(
                                        top: 8,
                                        right: 8,
                                        child: Container(
                                          padding: const EdgeInsets.symmetric(
                                            horizontal: 6,
                                            vertical: 2,
                                          ),
                                          decoration: BoxDecoration(
                                            color: Colors.black
                                                .withValues(alpha: 0.72),
                                            borderRadius:
                                                BorderRadius.circular(6),
                                            border: Border.all(
                                              color: AppColors.borderSubtle,
                                            ),
                                          ),
                                          child: const Text(
                                            'YouTube',
                                            style: TextStyle(
                                              fontSize: 9.5,
                                              fontWeight: FontWeight.w600,
                                              color: AppColors.youtubeTint,
                                            ),
                                          ),
                                        ),
                                      ),
                                  ],
                                ),
                                const SizedBox(height: 8),
                                Text(
                                  pl.name,
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: const TextStyle(
                                    fontSize: 13.5,
                                    fontWeight: FontWeight.w600,
                                    color: AppColors.textPrimary,
                                  ),
                                ),
                                const SizedBox(height: 1),
                                Text(
                                  plTracks.isNotEmpty
                                      ? '${plTracks.length} 首曲目'
                                      : (isYt ? 'YouTube Music' : '无损歌单'),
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
                        );
                      },
                    ),
                  ),
                ),

                // Section 4: Singers Shelf (常听歌手 — renamed from 艺人)
                if (singers.isNotEmpty) ...[
                  SliverToBoxAdapter(
                    child: Padding(
                      padding: const EdgeInsets.only(top: 18, bottom: 10),
                      child: AgSectionHeader(
                        title: '常听歌手',
                        trailingLabel: '全部',
                        padding: EdgeInsets.symmetric(
                          horizontal: isWide ? 24 : 16,
                        ),
                        onTrailingTap: () {
                          ref
                              .read(libraryCategoryProvider.notifier)
                              .select(LibraryCategory.singers);
                          context.go('/library');
                        },
                      ),
                    ),
                  ),
                  SliverToBoxAdapter(
                    child: SizedBox(
                      height: 120,
                      child: ListView.separated(
                        scrollDirection: Axis.horizontal,
                        padding: EdgeInsets.symmetric(
                          horizontal: isWide ? 24 : 16,
                        ),
                        itemCount: singers.length,
                        separatorBuilder: (_, _) => const SizedBox(width: 14),
                        itemBuilder: (context, index) {
                          final entry = singers[index];
                          final first = entry.value.first;
                          return SizedBox(
                            width: 84,
                            child: InkWell(
                              onTap: () => context.push(
                                '/singer/${Uri.encodeComponent(entry.key)}',
                              ),
                              borderRadius: BorderRadius.circular(AppRadii.md),
                              child: Column(
                                children: [
                                  ArtworkBox(
                                    artworkPath: engine.artworkPathForHash(
                                      first.artworkHash,
                                    ),
                                    seed: entry.key,
                                    size: 84,
                                    isCircle: true,
                                    icon: Icons.person_rounded,
                                  ),
                                  const SizedBox(height: 8),
                                  Text(
                                    entry.key,
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    textAlign: TextAlign.center,
                                    style: const TextStyle(
                                      fontSize: 12,
                                      fontWeight: FontWeight.w500,
                                      color: AppColors.textPrimary,
                                    ),
                                  ),
                                ],
                              ),
                            ),
                          );
                        },
                      ),
                    ),
                  ),
                ],
                const SliverToBoxAdapter(child: SizedBox(height: 28)),
              ],
            ],
          ),
          ),
        );
      },
    );
  }
}

/// Compact "继续收听" card on Home showing the persisted track, progress, and
/// one-tap jump back to the originating playback source context.
class _ResumeContextCard extends StatelessWidget {
  const _ResumeContextCard({
    required this.engine,
    required this.track,
    required this.playbackContext,
  });

  final OpenMusicEngineClient engine;
  final MusicTrack track;
  final PlaybackContext playbackContext;

  @override
  Widget build(BuildContext context) {
    final snap = engine.playback;
    final isPlaying = snap.state == PlaybackState.playing;
    final artPath = engine.artworkPathForHash(track.artworkHash);
    final progressText = snap.durationMs > 0
        ? '${formatMsDuration(snap.positionMs)} / ${formatMsDuration(snap.durationMs)}'
        : formatMsDuration(snap.positionMs);

    return Material(
      color: AppColors.surface,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(AppRadii.lg),
        side: const BorderSide(color: AppColors.borderSubtle),
      ),
      clipBehavior: Clip.antiAlias,
      child: InkWell(
        onTap: () => context.push('/now-playing'),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 10, 8, 10),
          child: Row(
            children: [
              ArtworkBox(
                artworkPath: artPath,
                seed: track.album ?? track.title,
                size: 48,
                borderRadius: AppRadii.sm,
                isPlaying: isPlaying,
                isYouTube: engine.isYouTubeTrack(track),
              ),
              const SizedBox(width: 12),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Row(
                      children: [
                        const Text(
                          '继续收听',
                          style: TextStyle(
                            fontSize: 10.5,
                            fontWeight: FontWeight.w600,
                            color: AppColors.accent,
                          ),
                        ),
                        const SizedBox(width: 6),
                        Text(
                          progressText,
                          style: const TextStyle(
                            fontSize: 10.5,
                            color: AppColors.textTertiary,
                            fontFeatures: AppTheme.tabularFigures,
                          ),
                        ),
                      ],
                    ),
                    const SizedBox(height: 2),
                    Text(
                      track.title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: const TextStyle(
                        fontSize: 13.5,
                        fontWeight: FontWeight.w600,
                        color: AppColors.textPrimary,
                      ),
                    ),
                    GestureDetector(
                      onTap: () =>
                          navigateToPlaybackContext(context, playbackContext),
                      child: Padding(
                        padding: const EdgeInsets.only(top: 1),
                        child: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            Flexible(
                              child: Text(
                                '回到${playbackContext.typeLabel} · ${playbackContext.label}',
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: const TextStyle(
                                  fontSize: 11.5,
                                  color: AppColors.textSecondary,
                                ),
                              ),
                            ),
                            const SizedBox(width: 2),
                            const Icon(
                              Icons.north_east_rounded,
                              size: 12,
                              color: AppColors.textTertiary,
                            ),
                          ],
                        ),
                      ),
                    ),
                  ],
                ),
              ),
              IconButton(
                tooltip: isPlaying ? '暂停' : '继续播放',
                icon: Icon(
                  isPlaying ? Icons.pause_rounded : Icons.play_arrow_rounded,
                  size: 26,
                  color: AppColors.textPrimary,
                ),
                onPressed: engine.togglePlayPause,
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// YouTube Music-style horizontal 4-row column pager for Quick Picks on mobile.
class _MobileQuickPicks extends StatelessWidget {
  const _MobileQuickPicks({
    required this.engine,
    required this.tracks,
    required this.currentId,
    required this.isPlaying,
  });

  final OpenMusicEngineClient engine;
  final List<MusicTrack> tracks;
  final String? currentId;
  final bool isPlaying;

  @override
  Widget build(BuildContext context) {
    if (tracks.length <= 4) {
      return Column(
        children: tracks
            .map(
              (t) => AgTrackTile(
                track: t,
                engine: engine,
                compact: true,
                isCurrent: t.id == currentId,
                isPlaying: isPlaying,
                onTap: () => engine.playTrack(
                  t,
                  queue: tracks,
                  playbackContext: const PlaybackContext(
                    type: 'library',
                    id: 'all',
                    label: '全部曲库',
                  ),
                ),
              ),
            )
            .toList(),
      );
    }

    final columns = <List<MusicTrack>>[];
    for (var i = 0; i < tracks.length && columns.length < 4; i += 4) {
      columns.add(
        tracks.sublist(i, (i + 4).clamp(0, tracks.length)),
      );
    }

    final colWidth = (MediaQuery.of(context).size.width - 36).clamp(260.0, 380.0);
    return SizedBox(
      height: 260,
      child: ListView.separated(
        scrollDirection: Axis.horizontal,
        padding: const EdgeInsets.only(right: 16),
        itemCount: columns.length,
        separatorBuilder: (_, _) => const SizedBox(width: 4),
        itemBuilder: (_, colIdx) {
          final col = columns[colIdx];
          return SizedBox(
            width: colWidth,
            child: Column(
              children: col
                  .map(
                    (t) => AgTrackTile(
                      track: t,
                      engine: engine,
                      compact: true,
                      isCurrent: t.id == currentId,
                      isPlaying: isPlaying,
                      onTap: () => engine.playTrack(
                  t,
                  queue: tracks,
                  playbackContext: const PlaybackContext(
                    type: 'library',
                    id: 'all',
                    label: '全部曲库',
                  ),
                ),
                    ),
                  )
                  .toList(),
            ),
          );
        },
      ),
    );
  }
}
