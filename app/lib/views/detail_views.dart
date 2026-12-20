import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../models/music_models.dart';
import '../providers/app_providers.dart';
import '../services/engine_client.dart';
import '../theme/app_theme.dart';
import '../widgets/ag_components.dart';
import '../widgets/artwork_box.dart';
import 'playlists_view.dart';

// ============================================================================
// Playlist Detail Page (YouTube Music Hero Header + Antigravity Obsidian)
// ============================================================================

class PlaylistDetailPage extends ConsumerStatefulWidget {
  const PlaylistDetailPage({super.key, required this.playlistId});

  final String playlistId;

  @override
  ConsumerState<PlaylistDetailPage> createState() => _PlaylistDetailPageState();
}

class _PlaylistDetailPageState extends ConsumerState<PlaylistDetailPage> {
  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        ref.read(engineClientProvider).loadPlaylistTracks(widget.playlistId);
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final engine = ref.watch(engineClientProvider);
    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final playlist = engine.playlists
            .where((p) => p.id == widget.playlistId)
            .firstOrNull;
        if (playlist == null) {
          return Scaffold(
            appBar: AppBar(),
            body: const AgEmptyState(
              icon: Icons.queue_music_rounded,
              title: '歌单不存在或已删除',
              message: '返回曲库查看其他歌单。',
            ),
          );
        }

        final isYt = playlist.externalId != null &&
            playlist.externalId!.trim().isNotEmpty;
        final tint = ArtworkPalette.ambientTint(playlist.name, isYouTube: isYt);

        return Scaffold(
          backgroundColor: AppColors.canvas,
          body: DecoratedBox(
            decoration: BoxDecoration(
              gradient: RadialGradient(
                center: const Alignment(0, -0.95),
                radius: 1.05,
                colors: [tint, AppColors.canvas],
              ),
            ),
            child: SafeArea(
              bottom: false,
              child: Column(
                children: [
                  _DetailTopBar(
                    onBack: () {
                      if (context.canPop()) {
                        context.pop();
                      } else {
                        context.go('/library');
                      }
                    },
                    actions: [
                      IconButton(
                        tooltip: '删除歌单',
                        icon: const Icon(Icons.delete_outline_rounded),
                        onPressed: () async {
                          await engine.deletePlaylist(playlist.id);
                          if (context.mounted) {
                            if (context.canPop()) {
                              context.pop();
                            } else {
                              context.go('/library');
                            }
                          }
                        },
                      ),
                    ],
                  ),
                  Expanded(
                    child: PlaylistDetailBody(
                      engine: engine,
                      playlist: playlist,
                    ),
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

/// Shared body used by both [PlaylistDetailPage] and desktop master-detail.
class PlaylistDetailBody extends StatelessWidget {
  const PlaylistDetailBody({
    super.key,
    required this.engine,
    required this.playlist,
    this.embedded = false,
  });

  final OpenMusicEngineClient engine;
  final MusicPlaylist playlist;
  final bool embedded;

  @override
  Widget build(BuildContext context) {
    final tracks = engine.playlistTracks(playlist.id);
    final isYt = playlist.externalId != null &&
        playlist.externalId!.trim().isNotEmpty;
    final useYouTubeHandoff = isYt &&
        engine.youtubePlaybackMode == YouTubePlaybackMode.handoffToYouTubeMusic;
    final currentId = engine.playback.currentTrack?.id;
    final isPlaying = engine.playback.state == PlaybackState.playing;
    final artPath = engine.artworkPathForHash(playlist.artworkHash);

    final subtitle = playlist.description ??
        (useYouTubeHandoff
            ? '点击曲目或按钮将交由本机 YouTube Music 播放（使用你的 Premium，不报 403）'
            : '本地无损歌单');

    return CustomScrollView(
      slivers: [
        SliverToBoxAdapter(
          child: Padding(
            padding: EdgeInsets.fromLTRB(
              24,
              embedded ? 20 : 6,
              24,
              22,
            ),
            child: Column(
              children: [
                ArtworkBox(
                  artworkPath: artPath,
                  seed: playlist.name,
                  size: embedded ? 156 : 184,
                  borderRadius: AppRadii.lg,
                  icon: isYt
                      ? Icons.smart_display_rounded
                      : Icons.queue_music_rounded,
                  isYouTube: isYt,
                  showShadow: true,
                ),
                const SizedBox(height: 18),
                Text(
                  playlist.name,
                  textAlign: TextAlign.center,
                  style: const TextStyle(
                    fontSize: 22,
                    fontWeight: FontWeight.w700,
                    letterSpacing: -0.45,
                    color: AppColors.textPrimary,
                  ),
                ),
                const SizedBox(height: 6),
                ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: 340),
                  child: Text(
                    subtitle,
                    textAlign: TextAlign.center,
                    style: const TextStyle(
                      fontSize: 12.5,
                      color: AppColors.textSecondary,
                      height: 1.4,
                    ),
                  ),
                ),
                const SizedBox(height: 6),
                Text(
                  '${isYt ? "YouTube 歌单" : "无损歌单"} · ${tracks.length} 首曲目',
                  style: const TextStyle(
                    fontSize: 12,
                    color: AppColors.textTertiary,
                    fontFeatures: AppTheme.tabularFigures,
                  ),
                ),
                const SizedBox(height: 18),
                ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: 420),
                  child: useYouTubeHandoff
                      ? SizedBox(
                          width: double.infinity,
                          child: FilledButton.icon(
                            onPressed: () async {
                              final res = await engine
                                  .openYouTubePlaylistInApp(playlist);
                              if (context.mounted) {
                                ScaffoldMessenger.of(context).showSnackBar(
                                  SnackBar(content: Text(res.userNotice)),
                                );
                              }
                            },
                            icon: const Icon(
                              Icons.open_in_new_rounded,
                              size: 18,
                            ),
                            label: const Text('在 YouTube Music 中播放'),
                          ),
                        )
                      : Row(
                          children: [
                            Expanded(
                              child: FilledButton.icon(
                                onPressed: tracks.isEmpty
                                    ? null
                                    : () => engine.playTrack(
                                          tracks.first,
                                          queue: tracks,
                                          playlistExternalId:
                                              playlist.externalId,
                                          playbackContext: PlaybackContext(
                                            type: 'playlist',
                                            id: playlist.id,
                                            label: playlist.name,
                                          ),
                                        ),
                                icon: const Icon(
                                  Icons.play_arrow_rounded,
                                  size: 20,
                                ),
                                label: const Text('播放全部'),
                              ),
                            ),
                            if (!isYt) ...[
                              const SizedBox(width: 10),
                              Expanded(
                                child: OutlinedButton.icon(
                                  onPressed: () => showAddTrackToPlaylistPicker(
                                    context,
                                    engine,
                                    playlist,
                                  ),
                                  icon: const Icon(
                                    Icons.add_rounded,
                                    size: 18,
                                  ),
                                  label: const Text('添加曲目'),
                                ),
                              ),
                            ],
                          ],
                        ),
                ),
              ],
            ),
          ),
        ),
        const SliverToBoxAdapter(child: Divider(height: 1)),
        if (tracks.isEmpty)
          const SliverToBoxAdapter(
            child: Padding(
              padding: EdgeInsets.symmetric(vertical: 28),
              child: AgEmptyState(
                icon: Icons.music_note_rounded,
                title: '歌单内暂无曲目',
                message: '点击上方“添加曲目”从曲库挑选无损歌曲加入歌单。',
              ),
            ),
          )
        else
          SliverPadding(
            padding: const EdgeInsets.only(top: 6, bottom: 32),
            sliver: SliverList.separated(
              itemCount: tracks.length,
              separatorBuilder: (_, _) =>
                  const Divider(height: 1, indent: 58),
              itemBuilder: (context, index) {
                final track = tracks[index];
                return AgTrackTile(
                  track: track,
                  engine: engine,
                  trackIndex: index + 1,
                  isCurrent: track.id == currentId,
                  isPlaying: isPlaying,
                  playlistExternalId: playlist.externalId,
                  onTap: () => engine.playTrack(
                    track,
                    queue: tracks,
                    playlistExternalId: playlist.externalId,
                    playbackContext: PlaybackContext(
                      type: 'playlist',
                      id: playlist.id,
                      label: playlist.name,
                    ),
                  ),
                  onRemove: () =>
                      engine.removeTrackFromPlaylist(playlist.id, index),
                );
              },
            ),
          ),
      ],
    );
  }
}

// ============================================================================
// Album Detail Page
// ============================================================================

class AlbumDetailPage extends ConsumerWidget {
  const AlbumDetailPage({super.key, required this.albumName});

  final String albumName;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final engine = ref.watch(engineClientProvider);

    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final targetAlbum = albumName.trim();
        final tracks = engine.tracks.where((t) {
          final name = (t.album != null && t.album!.trim().isNotEmpty)
              ? t.album!.trim()
              : 'Single';
          return name == targetAlbum;
        }).toList()
          ..sort((a, b) {
            final discCmp = (a.discNumber ?? 0).compareTo(b.discNumber ?? 0);
            if (discCmp != 0) return discCmp;
            return (a.trackNumber ?? 9999).compareTo(b.trackNumber ?? 9999);
          });

        final first = tracks.firstOrNull;
        final singer = (first?.artist != null &&
                first!.artist!.trim().isNotEmpty)
            ? first.artist!.trim()
            : '未知歌手';
        final isYt = first != null && engine.isYouTubeTrack(first);
        final tint = ArtworkPalette.ambientTint(albumName, isYouTube: isYt);
        final currentId = engine.playback.currentTrack?.id;
        final isPlaying = engine.playback.state == PlaybackState.playing;

        return Scaffold(
          backgroundColor: AppColors.canvas,
          body: DecoratedBox(
            decoration: BoxDecoration(
              gradient: RadialGradient(
                center: const Alignment(0, -0.95),
                radius: 1.05,
                colors: [tint, AppColors.canvas],
              ),
            ),
            child: SafeArea(
              bottom: false,
              child: Column(
                children: [
                  _DetailTopBar(
                    onBack: () {
                      if (context.canPop()) {
                        context.pop();
                      } else {
                        context.go('/library');
                      }
                    },
                  ),
                  Expanded(
                    child: tracks.isEmpty
                        ? const AgEmptyState(
                            icon: Icons.album_rounded,
                            title: '未找到该专辑曲目',
                            message: '可能已被移除或所属音源已断开。',
                          )
                        : CustomScrollView(
                            slivers: [
                              SliverToBoxAdapter(
                                child: Padding(
                                  padding: const EdgeInsets.fromLTRB(
                                    24,
                                    6,
                                    24,
                                    22,
                                  ),
                                  child: Column(
                                    children: [
                                      ArtworkBox(
                                        artworkPath: engine.artworkPathForHash(
                                          first?.artworkHash,
                                        ),
                                        seed: albumName,
                                        size: 188,
                                        borderRadius: AppRadii.lg,
                                        icon: Icons.album_rounded,
                                        isYouTube: isYt,
                                        showShadow: true,
                                      ),
                                      const SizedBox(height: 18),
                                      Text(
                                        albumName,
                                        textAlign: TextAlign.center,
                                        style: const TextStyle(
                                          fontSize: 22,
                                          fontWeight: FontWeight.w700,
                                          letterSpacing: -0.45,
                                          color: AppColors.textPrimary,
                                        ),
                                      ),
                                      const SizedBox(height: 6),
                                      InkWell(
                                        onTap: () => context.push(
                                          '/singer/${Uri.encodeComponent(singer)}',
                                        ),
                                        borderRadius: BorderRadius.circular(8),
                                        child: Padding(
                                          padding: const EdgeInsets.symmetric(
                                            horizontal: 8,
                                            vertical: 2,
                                          ),
                                          child: Text(
                                            singer,
                                            style: const TextStyle(
                                              fontSize: 14,
                                              fontWeight: FontWeight.w500,
                                              color: AppColors.accent,
                                            ),
                                          ),
                                        ),
                                      ),
                                      const SizedBox(height: 4),
                                      Text(
                                        '${first?.audioQualityLabel ?? "AUDIO"} · ${tracks.length} 首曲目',
                                        style: const TextStyle(
                                          fontSize: 12,
                                          color: AppColors.textTertiary,
                                          fontFeatures: AppTheme.tabularFigures,
                                        ),
                                      ),
                                      const SizedBox(height: 18),
                                      ConstrainedBox(
                                        constraints:
                                            const BoxConstraints(maxWidth: 420),
                                        child: Row(
                                          children: [
                                            Expanded(
                                              child: FilledButton.icon(
                                                onPressed: () =>
                                                    engine.playTrack(
                                                  tracks.first,
                                                  queue: tracks,
                                                  playbackContext:
                                                      PlaybackContext(
                                                    type: 'album',
                                                    id: targetAlbum,
                                                    label: albumName,
                                                  ),
                                                ),
                                                icon: const Icon(
                                                  Icons.play_arrow_rounded,
                                                  size: 20,
                                                ),
                                                label: const Text('播放全部'),
                                              ),
                                            ),
                                            const SizedBox(width: 10),
                                            Expanded(
                                              child: OutlinedButton.icon(
                                                onPressed: () async {
                                                  await engine.setPlaybackMode(
                                                    shuffle: true,
                                                  );
                                                  await engine.playTrack(
                                                    tracks.first,
                                                    queue: tracks,
                                                    playbackContext:
                                                        PlaybackContext(
                                                      type: 'album',
                                                      id: targetAlbum,
                                                      label: albumName,
                                                    ),
                                                  );
                                                },
                                                icon: const Icon(
                                                  Icons.shuffle_rounded,
                                                  size: 18,
                                                ),
                                                label: const Text('随机播放'),
                                              ),
                                            ),
                                          ],
                                        ),
                                      ),
                                    ],
                                  ),
                                ),
                              ),
                              const SliverToBoxAdapter(
                                child: Divider(height: 1),
                              ),
                              SliverPadding(
                                padding:
                                    const EdgeInsets.only(top: 6, bottom: 32),
                                sliver: SliverList.separated(
                                  itemCount: tracks.length,
                                  separatorBuilder: (_, _) =>
                                      const Divider(height: 1, indent: 58),
                                  itemBuilder: (context, index) {
                                    final t = tracks[index];
                                    return AgTrackTile(
                                      track: t,
                                      engine: engine,
                                      trackIndex: t.trackNumber ?? (index + 1),
                                      isCurrent: t.id == currentId,
                                      isPlaying: isPlaying,
                                      onTap: () => engine.playTrack(
                                        t,
                                        queue: tracks,
                                        playbackContext: PlaybackContext(
                                          type: 'album',
                                          id: targetAlbum,
                                          label: albumName,
                                        ),
                                      ),
                                    );
                                  },
                                ),
                              ),
                            ],
                          ),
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

// ============================================================================
// Singer Detail Page (Renamed from 艺人 -> 歌手)
// ============================================================================

class SingerDetailPage extends ConsumerWidget {
  const SingerDetailPage({super.key, required this.singerName});

  final String singerName;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final engine = ref.watch(engineClientProvider);

    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final targetSinger = singerName.trim();
        final tracks = engine.tracks.where((t) {
          final name = (t.artist != null && t.artist!.trim().isNotEmpty)
              ? t.artist!.trim()
              : '未知歌手';
          return name == targetSinger;
        }).toList();

        final albumsMap = <String, List<MusicTrack>>{};
        for (final t in tracks) {
          final album = (t.album != null && t.album!.trim().isNotEmpty)
              ? t.album!.trim()
              : 'Single';
          albumsMap.putIfAbsent(album, () => []).add(t);
        }
        final albums = albumsMap.entries.toList();
        final tint = ArtworkPalette.ambientTint(singerName);
        final currentId = engine.playback.currentTrack?.id;
        final isPlaying = engine.playback.state == PlaybackState.playing;

        return Scaffold(
          backgroundColor: AppColors.canvas,
          body: DecoratedBox(
            decoration: BoxDecoration(
              gradient: RadialGradient(
                center: const Alignment(0, -0.95),
                radius: 1.05,
                colors: [tint, AppColors.canvas],
              ),
            ),
            child: SafeArea(
              bottom: false,
              child: Column(
                children: [
                  _DetailTopBar(
                    onBack: () {
                      if (context.canPop()) {
                        context.pop();
                      } else {
                        context.go('/library');
                      }
                    },
                  ),
                  Expanded(
                    child: tracks.isEmpty
                        ? const AgEmptyState(
                            icon: Icons.person_rounded,
                            title: '暂无该歌手曲目',
                            message: '返回曲库查看其他歌手。',
                          )
                        : CustomScrollView(
                            slivers: [
                              SliverToBoxAdapter(
                                child: Padding(
                                  padding: const EdgeInsets.fromLTRB(
                                    24,
                                    6,
                                    24,
                                    22,
                                  ),
                                  child: Column(
                                    children: [
                                      ArtworkBox(
                                        artworkPath: engine.artworkPathForHash(
                                          tracks.first.artworkHash,
                                        ),
                                        seed: singerName,
                                        size: 136,
                                        isCircle: true,
                                        icon: Icons.person_rounded,
                                        showShadow: true,
                                      ),
                                      const SizedBox(height: 16),
                                      Text(
                                        singerName,
                                        textAlign: TextAlign.center,
                                        style: const TextStyle(
                                          fontSize: 22,
                                          fontWeight: FontWeight.w700,
                                          letterSpacing: -0.45,
                                          color: AppColors.textPrimary,
                                        ),
                                      ),
                                      const SizedBox(height: 5),
                                      Text(
                                        '歌手 · ${tracks.length} 首歌曲 · ${albums.length} 张专辑',
                                        style: const TextStyle(
                                          fontSize: 12.5,
                                          color: AppColors.textSecondary,
                                          fontFeatures: AppTheme.tabularFigures,
                                        ),
                                      ),
                                      const SizedBox(height: 18),
                                      ConstrainedBox(
                                        constraints:
                                            const BoxConstraints(maxWidth: 420),
                                        child: Row(
                                          children: [
                                            Expanded(
                                              child: FilledButton.icon(
                                                onPressed: () =>
                                                    engine.playTrack(
                                                  tracks.first,
                                                  queue: tracks,
                                                  playbackContext:
                                                      PlaybackContext(
                                                    type: 'artist',
                                                    id: targetSinger,
                                                    label: singerName,
                                                  ),
                                                ),
                                                icon: const Icon(
                                                  Icons.play_arrow_rounded,
                                                  size: 20,
                                                ),
                                                label: const Text('播放全部'),
                                              ),
                                            ),
                                            const SizedBox(width: 10),
                                            Expanded(
                                              child: OutlinedButton.icon(
                                                onPressed: () async {
                                                  await engine.setPlaybackMode(
                                                    shuffle: true,
                                                  );
                                                  await engine.playTrack(
                                                    tracks.first,
                                                    queue: tracks,
                                                    playbackContext:
                                                        PlaybackContext(
                                                      type: 'artist',
                                                      id: targetSinger,
                                                      label: singerName,
                                                    ),
                                                  );
                                                },
                                                icon: const Icon(
                                                  Icons.shuffle_rounded,
                                                  size: 18,
                                                ),
                                                label: const Text('随机播放'),
                                              ),
                                            ),
                                          ],
                                        ),
                                      ),
                                    ],
                                  ),
                                ),
                              ),
                              if (albums.isNotEmpty) ...[
                                const SliverToBoxAdapter(
                                  child: Padding(
                                    padding: EdgeInsets.only(bottom: 10),
                                    child: AgSectionHeader(title: '专辑'),
                                  ),
                                ),
                                SliverToBoxAdapter(
                                  child: SizedBox(
                                    height: 186,
                                    child: ListView.separated(
                                      scrollDirection: Axis.horizontal,
                                      padding: const EdgeInsets.symmetric(
                                        horizontal: 16,
                                      ),
                                      itemCount: albums.length,
                                      separatorBuilder: (_, _) =>
                                          const SizedBox(width: 12),
                                      itemBuilder: (context, index) {
                                        final entry = albums[index];
                                        final first = entry.value.first;
                                        return SizedBox(
                                          width: 132,
                                          child: InkWell(
                                            onTap: () => context.push(
                                              '/album/${Uri.encodeComponent(entry.key)}',
                                            ),
                                            borderRadius: BorderRadius.circular(
                                              AppRadii.md,
                                            ),
                                            child: Column(
                                              crossAxisAlignment:
                                                  CrossAxisAlignment.start,
                                              children: [
                                                ArtworkBox(
                                                  artworkPath: engine
                                                      .artworkPathForHash(
                                                    first.artworkHash,
                                                  ),
                                                  seed: entry.key,
                                                  size: 132,
                                                  borderRadius: AppRadii.md,
                                                  icon: Icons.album_rounded,
                                                ),
                                                const SizedBox(height: 8),
                                                Text(
                                                  entry.key,
                                                  maxLines: 1,
                                                  overflow:
                                                      TextOverflow.ellipsis,
                                                  style: const TextStyle(
                                                    fontSize: 13,
                                                    fontWeight: FontWeight.w600,
                                                    color:
                                                        AppColors.textPrimary,
                                                  ),
                                                ),
                                                Text(
                                                  '${entry.value.length} 首 · ${first.compactQualityLabel}',
                                                  maxLines: 1,
                                                  overflow:
                                                      TextOverflow.ellipsis,
                                                  style: const TextStyle(
                                                    fontSize: 11,
                                                    color:
                                                        AppColors.textSecondary,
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
                              const SliverToBoxAdapter(
                                child: Padding(
                                  padding: EdgeInsets.only(top: 12, bottom: 4),
                                  child: AgSectionHeader(title: '热门歌曲'),
                                ),
                              ),
                              SliverPadding(
                                padding: const EdgeInsets.only(bottom: 32),
                                sliver: SliverList.separated(
                                  itemCount: tracks.length,
                                  separatorBuilder: (_, _) =>
                                      const Divider(height: 1, indent: 74),
                                  itemBuilder: (context, index) {
                                    final t = tracks[index];
                                    return AgTrackTile(
                                      track: t,
                                      engine: engine,
                                      isCurrent: t.id == currentId,
                                      isPlaying: isPlaying,
                                      onTap: () => engine.playTrack(
                                        t,
                                        queue: tracks,
                                        playbackContext: PlaybackContext(
                                          type: 'artist',
                                          id: targetSinger,
                                          label: singerName,
                                        ),
                                      ),
                                    );
                                  },
                                ),
                              ),
                            ],
                          ),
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

// ============================================================================
// Source / Folder Detail Page (`context_type = "folder"`)
// ============================================================================

class SourceFolderDetailPage extends ConsumerWidget {
  const SourceFolderDetailPage({super.key, required this.sourceId});

  final String sourceId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final engine = ref.watch(engineClientProvider);

    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final source =
            engine.sources.where((s) => s.id == sourceId).firstOrNull;
        final tracks =
            engine.tracks.where((t) => t.sourceId == sourceId).toList();
        final currentId = engine.playback.currentTrack?.id;
        final isPlaying = engine.playback.state == PlaybackState.playing;
        final title = source?.name ?? '音源文件夹';
        final folderCtx = PlaybackContext(
          type: 'folder',
          id: source?.id ?? sourceId,
          label: title,
        );
        final tint = ArtworkPalette.ambientTint(title);

        return Scaffold(
          backgroundColor: AppColors.canvas,
          body: DecoratedBox(
            decoration: BoxDecoration(
              gradient: RadialGradient(
                center: const Alignment(0, -0.95),
                radius: 1.05,
                colors: [tint, AppColors.canvas],
              ),
            ),
            child: SafeArea(
              bottom: false,
              child: Column(
                children: [
                  _DetailTopBar(
                    onBack: () {
                      if (context.canPop()) {
                        context.pop();
                      } else {
                        context.go('/sources');
                      }
                    },
                  ),
                  Expanded(
                    child: source == null
                        ? const AgEmptyState(
                            icon: Icons.folder_off_rounded,
                            title: '音源不存在或已删除',
                            message: '返回音源管理查看其他可用音源。',
                          )
                        : CustomScrollView(
                            slivers: [
                              SliverToBoxAdapter(
                                child: Padding(
                                  padding: const EdgeInsets.fromLTRB(
                                    24,
                                    6,
                                    24,
                                    22,
                                  ),
                                  child: Column(
                                    children: [
                                      Container(
                                        width: 96,
                                        height: 96,
                                        decoration: BoxDecoration(
                                          color: AppColors.surfaceElevated,
                                          borderRadius:
                                              BorderRadius.circular(24),
                                          border: Border.all(
                                            color: AppColors.borderStrong,
                                          ),
                                        ),
                                        child: const Icon(
                                          Icons.folder_open_rounded,
                                          size: 42,
                                          color: AppColors.accent,
                                        ),
                                      ),
                                      const SizedBox(height: 16),
                                      Text(
                                        title,
                                        textAlign: TextAlign.center,
                                        style: const TextStyle(
                                          fontSize: 22,
                                          fontWeight: FontWeight.w700,
                                          letterSpacing: -0.45,
                                          color: AppColors.textPrimary,
                                        ),
                                      ),
                                      const SizedBox(height: 4),
                                      Text(
                                        '${source.kind.label} · ${source.endpoint}',
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: const TextStyle(
                                          fontSize: 12.5,
                                          color: AppColors.textSecondary,
                                        ),
                                      ),
                                      const SizedBox(height: 4),
                                      Text(
                                        '共 ${tracks.length} 首曲目',
                                        style: const TextStyle(
                                          fontSize: 12,
                                          color: AppColors.textTertiary,
                                          fontFeatures: AppTheme.tabularFigures,
                                        ),
                                      ),
                                      if (tracks.isNotEmpty) ...[
                                        const SizedBox(height: 18),
                                        ConstrainedBox(
                                          constraints: const BoxConstraints(
                                            maxWidth: 420,
                                          ),
                                          child: Row(
                                            children: [
                                              Expanded(
                                                child: FilledButton.icon(
                                                  onPressed: () =>
                                                      engine.playTrack(
                                                    tracks.first,
                                                    queue: tracks,
                                                    playbackContext: folderCtx,
                                                  ),
                                                  icon: const Icon(
                                                    Icons.play_arrow_rounded,
                                                    size: 20,
                                                  ),
                                                  label: const Text('播放全部'),
                                                ),
                                              ),
                                              const SizedBox(width: 10),
                                              Expanded(
                                                child: OutlinedButton.icon(
                                                  onPressed: () async {
                                                    await engine.setPlaybackMode(
                                                      shuffle: true,
                                                    );
                                                    await engine.playTrack(
                                                      tracks.first,
                                                      queue: tracks,
                                                      playbackContext:
                                                          folderCtx,
                                                    );
                                                  },
                                                  icon: const Icon(
                                                    Icons.shuffle_rounded,
                                                    size: 18,
                                                  ),
                                                  label: const Text('随机播放'),
                                                ),
                                              ),
                                            ],
                                          ),
                                        ),
                                      ],
                                    ],
                                  ),
                                ),
                              ),
                              const SliverToBoxAdapter(
                                child: Divider(height: 1),
                              ),
                              if (tracks.isEmpty)
                                const SliverToBoxAdapter(
                                  child: Padding(
                                    padding: EdgeInsets.symmetric(vertical: 28),
                                    child: AgEmptyState(
                                      icon: Icons.music_note_rounded,
                                      title: '该音源暂无曲目',
                                      message: '请在音源页点击扫描按钮索引音频文件。',
                                    ),
                                  ),
                                )
                              else
                                SliverPadding(
                                  padding: const EdgeInsets.only(
                                    top: 6,
                                    bottom: 32,
                                  ),
                                  sliver: SliverList.separated(
                                    itemCount: tracks.length,
                                    separatorBuilder: (_, _) =>
                                        const Divider(height: 1, indent: 74),
                                    itemBuilder: (context, index) {
                                      final t = tracks[index];
                                      return AgTrackTile(
                                        track: t,
                                        engine: engine,
                                        isCurrent: t.id == currentId,
                                        isPlaying: isPlaying,
                                        onTap: () => engine.playTrack(
                                          t,
                                          queue: tracks,
                                          playbackContext: folderCtx,
                                        ),
                                      );
                                    },
                                  ),
                                ),
                            ],
                          ),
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

class _DetailTopBar extends StatelessWidget {
  const _DetailTopBar({required this.onBack, this.actions = const []});

  final VoidCallback onBack;
  final List<Widget> actions;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
      child: Row(
        children: [
          IconButton(
            tooltip: '返回',
            icon: const Icon(
              Icons.arrow_back_ios_new_rounded,
              size: 20,
              color: AppColors.textPrimary,
            ),
            onPressed: onBack,
          ),
          const Spacer(),
          ...actions,
        ],
      ),
    );
  }
}
