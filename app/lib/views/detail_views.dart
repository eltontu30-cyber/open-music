import 'dart:ui';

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

        return _DetailScrollScaffold(
          ambientTint: tint,
          title: playlist.name,
          onBack: () {
            if (context.canPop()) {
              context.pop();
            } else {
              context.go('/library');
            }
          },
          actions: [
            IconButton(
              tooltip: '编辑歌单',
              icon: const Icon(Icons.edit_outlined),
              onPressed: () =>
                  showEditPlaylistDialog(context, engine, playlist),
            ),
            IconButton(
              tooltip: '删除歌单',
              icon: const Icon(Icons.delete_outline_rounded),
              onPressed: () async {
                final confirmed = await showConfirmDeleteDialog(
                  context,
                  title: '删除歌单',
                  message: '确定要删除歌单「${playlist.name}」吗？这不会删除原始音频文件，但歌单列表无法恢复。',
                );
                if (!confirmed) return;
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
          bodyBuilder: (context, topBarHeight) => PlaylistDetailBody(
            engine: engine,
            playlist: playlist,
            topPadding: topBarHeight,
          ),
        );
      },
    );
  }
}

/// Shared body used by both [PlaylistDetailPage] and desktop master-detail.
///
/// Supports inline Manage Mode for local playlists: drag-to-reorder tracks and
/// multi-select / select-all batch removal in a single SQLite transaction.
class PlaylistDetailBody extends StatefulWidget {
  const PlaylistDetailBody({
    super.key,
    required this.engine,
    required this.playlist,
    this.embedded = false,
    this.topPadding = 0,
  });

  final OpenMusicEngineClient engine;
  final MusicPlaylist playlist;
  final bool embedded;
  final double topPadding;

  @override
  State<PlaylistDetailBody> createState() => _PlaylistDetailBodyState();
}

class _PlaylistDetailBodyState extends State<PlaylistDetailBody> {
  bool _manageMode = false;
  final Set<int> _selectedIndices = <int>{};
  bool _busy = false;

  @override
  void didUpdateWidget(covariant PlaylistDetailBody oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.playlist.id != widget.playlist.id) {
      _manageMode = false;
      _selectedIndices.clear();
      _busy = false;
    }
  }

  void _toggleManageMode() {
    ScaffoldMessenger.maybeOf(context)?.hideCurrentSnackBar();
    setState(() {
      _manageMode = !_manageMode;
      _selectedIndices.clear();
    });
  }

  void _toggleIndex(int index) {
    if (_busy) return;
    setState(() {
      if (!_selectedIndices.remove(index)) {
        _selectedIndices.add(index);
      }
    });
  }

  void _toggleSelectAll(int trackCount) {
    if (_busy || trackCount == 0) return;
    setState(() {
      if (_selectedIndices.length == trackCount) {
        _selectedIndices.clear();
      } else {
        _selectedIndices
          ..clear()
          ..addAll(List.generate(trackCount, (i) => i));
      }
    });
  }

  Future<void> _onReorder(
    List<MusicTrack> tracks,
    int oldIndex,
    int newIndex,
  ) async {
    if (_busy) return;
    if (oldIndex == newIndex ||
        oldIndex < 0 ||
        oldIndex >= tracks.length ||
        newIndex < 0 ||
        newIndex >= tracks.length) {
      return;
    }

    final reordered = List<MusicTrack>.from(tracks);
    final moved = reordered.removeAt(oldIndex);
    reordered.insert(newIndex, moved);

    // Remap selected indices to follow moved track smoothly.
    final remappedSelection = <int>{};
    for (final idx in _selectedIndices) {
      if (idx == oldIndex) {
        remappedSelection.add(newIndex);
      } else if (oldIndex < newIndex && idx > oldIndex && idx <= newIndex) {
        remappedSelection.add(idx - 1);
      } else if (newIndex < oldIndex && idx >= newIndex && idx < oldIndex) {
        remappedSelection.add(idx + 1);
      } else {
        remappedSelection.add(idx);
      }
    }

    setState(() {
      _busy = true;
      _selectedIndices
        ..clear()
        ..addAll(remappedSelection);
    });
    try {
      await widget.engine.reorderPlaylistTracks(
        widget.playlist.id,
        reordered.map((t) => t.id).toList(),
      );
    } finally {
      if (mounted) {
        setState(() => _busy = false);
      }
    }
  }

  Future<void> _batchRemoveSelected() async {
    if (_busy || _selectedIndices.isEmpty) return;
    final count = _selectedIndices.length;
    final confirmed = await showConfirmDeleteDialog(
      context,
      title: '移除曲目',
      message: '确定从歌单「${widget.playlist.name}」中移除选中的 $count 首曲目吗？（不会删除原始音频文件）',
      confirmLabel: '移除',
    );
    if (!confirmed || !mounted) return;

    setState(() => _busy = true);
    try {
      final removed = await widget.engine.removeTracksFromPlaylist(
        widget.playlist.id,
        _selectedIndices.toList()..sort(),
      );
      if (mounted) {
        final remaining = widget.engine.playlistTracks(widget.playlist.id);
        setState(() {
          _selectedIndices.clear();
          if (remaining.isEmpty) {
            _manageMode = false;
          }
        });
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(
            content: Text('已从「${widget.playlist.name}」移除 $removed 首曲目'),
          ),
        );
      }
    } finally {
      if (mounted) {
        setState(() => _busy = false);
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final engine = widget.engine;
    final playlist = widget.playlist;
    final embedded = widget.embedded;
    final topPadding = widget.topPadding;
    final tracks = engine.playlistTracks(playlist.id);
    final isYt = playlist.externalId != null &&
        playlist.externalId!.trim().isNotEmpty;
    final useYouTubeHandoff = isYt &&
        engine.youtubePlaybackMode == YouTubePlaybackMode.handoffToYouTubeMusic;
    final currentId = engine.playback.currentTrack?.id;
    final isPlaying = engine.playback.state == PlaybackState.playing;
    final artPath = engine.artworkPathForHash(playlist.artworkHash);

    // Prune out-of-range selected indices if tracks shrank externally.
    _selectedIndices.removeWhere((i) => i < 0 || i >= tracks.length);
    if (isYt || tracks.isEmpty) {
      _manageMode = false;
    }

    final allSelected =
        tracks.isNotEmpty && _selectedIndices.length == tracks.length;
    final someSelected = _selectedIndices.isNotEmpty && !allSelected;

    final subtitle = playlist.description ??
        (useYouTubeHandoff
            ? '点击曲目或按钮将交由本机 YouTube Music 播放（使用你的 Premium，不报 403）'
            : '本地无损歌单');

    return Column(
      children: [
        Expanded(
          child: CustomScrollView(
            slivers: [
              SliverToBoxAdapter(
                child: Padding(
                  padding: EdgeInsets.fromLTRB(
                    24,
                    embedded ? 20 : topPadding + 6,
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
                      Row(
                        mainAxisAlignment: MainAxisAlignment.center,
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          Flexible(
                            child: Text(
                              playlist.name,
                              textAlign: TextAlign.center,
                              style: const TextStyle(
                                fontSize: 22,
                                fontWeight: FontWeight.w700,
                                letterSpacing: -0.45,
                                color: AppColors.textPrimary,
                              ),
                            ),
                          ),
                          if (embedded) ...[
                            const SizedBox(width: 4),
                            IconButton(
                              tooltip: '编辑歌单',
                              visualDensity: VisualDensity.compact,
                              icon: const Icon(
                                Icons.edit_outlined,
                                size: 18,
                                color: AppColors.textSecondary,
                              ),
                              onPressed: () => showEditPlaylistDialog(
                                context,
                                engine,
                                playlist,
                              ),
                            ),
                          ],
                        ],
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
                                      ScaffoldMessenger.of(context)
                                          .showSnackBar(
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
                                                playbackContext:
                                                    PlaybackContext(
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
                                        onPressed: () =>
                                            showAddTrackToPlaylistPicker(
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
              if (!isYt && tracks.isNotEmpty)
                SliverToBoxAdapter(
                  child: Padding(
                    padding: const EdgeInsets.fromLTRB(16, 0, 12, 8),
                    child: _manageMode
                        ? Row(
                            children: [
                              InkWell(
                                key: const Key('playlist_manage_select_all'),
                                onTap: () => _toggleSelectAll(tracks.length),
                                borderRadius: BorderRadius.circular(AppRadii.sm),
                                child: Padding(
                                  padding: const EdgeInsets.symmetric(
                                    horizontal: 4,
                                    vertical: 4,
                                  ),
                                  child: Row(
                                    mainAxisSize: MainAxisSize.min,
                                    children: [
                                      AgSelectionCheck(
                                        selected: allSelected,
                                        indeterminate: someSelected,
                                        size: 20,
                                      ),
                                      const SizedBox(width: 8),
                                      Text(
                                        allSelected
                                            ? '取消全选'
                                            : '全选 (${tracks.length})',
                                        style: const TextStyle(
                                          fontSize: 13,
                                          fontWeight: FontWeight.w600,
                                          color: AppColors.textPrimary,
                                          fontFeatures: AppTheme.tabularFigures,
                                        ),
                                      ),
                                    ],
                                  ),
                                ),
                              ),
                              const SizedBox(width: 8),
                              const Expanded(
                                child: Text(
                                  '拖动右侧排序',
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: TextStyle(
                                    fontSize: 11.5,
                                    color: AppColors.textTertiary,
                                  ),
                                ),
                              ),
                              TextButton(
                                key: const Key('playlist_manage_done_button'),
                                style: TextButton.styleFrom(
                                  visualDensity: VisualDensity.compact,
                                ),
                                onPressed: _toggleManageMode,
                                child: const Text(
                                  '完成',
                                  style: TextStyle(
                                    fontSize: 13,
                                    fontWeight: FontWeight.w600,
                                    color: AppColors.textPrimary,
                                  ),
                                ),
                              ),
                            ],
                          )
                        : Row(
                            children: [
                              Text(
                                '共 ${tracks.length} 首曲目',
                                style: const TextStyle(
                                  fontSize: 12,
                                  color: AppColors.textSecondary,
                                  fontFeatures: AppTheme.tabularFigures,
                                ),
                              ),
                              const Spacer(),
                              OutlinedButton.icon(
                                key: const Key('playlist_manage_toggle_button'),
                                style: OutlinedButton.styleFrom(
                                  padding: const EdgeInsets.symmetric(
                                    horizontal: 10,
                                    vertical: 5,
                                  ),
                                  minimumSize: const Size(0, 30),
                                ),
                                onPressed: _toggleManageMode,
                                icon: const Icon(
                                  Icons.reorder_rounded,
                                  size: 15,
                                ),
                                label: const Text(
                                  '管理与排序',
                                  style: TextStyle(
                                    fontSize: 12,
                                    fontWeight: FontWeight.w500,
                                  ),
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
              else if (_manageMode)
                SliverPadding(
                  padding: const EdgeInsets.only(top: 6, bottom: 24),
                  sliver: SliverReorderableList(
                    itemCount: tracks.length,
                    onReorderItem: (oldIndex, newIndex) =>
                        _onReorder(tracks, oldIndex, newIndex),
                    itemBuilder: (context, index) {
                      final track = tracks[index];
                      final isSelected = _selectedIndices.contains(index);
                      return Material(
                        key: ValueKey('pl_manage_${track.id}_$index'),
                        color: isSelected
                            ? AppColors.accentSoft
                            : Colors.transparent,
                        child: Column(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            InkWell(
                              onTap: () => _toggleIndex(index),
                              child: Padding(
                                padding: const EdgeInsets.symmetric(
                                  horizontal: 16,
                                  vertical: 9,
                                ),
                                child: Row(
                                  children: [
                                    AgSelectionCheck(selected: isSelected),
                                    const SizedBox(width: 12),
                                    ArtworkBox(
                                      artworkPath: engine.artworkPathForHash(
                                        track.artworkHash,
                                      ),
                                      seed: track.album ?? track.title,
                                      size: 40,
                                      borderRadius: AppRadii.sm,
                                      isYouTube: engine.isYouTubeTrack(track),
                                    ),
                                    const SizedBox(width: 12),
                                    Expanded(
                                      child: Column(
                                        crossAxisAlignment:
                                            CrossAxisAlignment.start,
                                        mainAxisSize: MainAxisSize.min,
                                        children: [
                                          Text(
                                            track.title,
                                            maxLines: 1,
                                            overflow: TextOverflow.ellipsis,
                                            style: TextStyle(
                                              fontSize: 14,
                                              fontWeight: FontWeight.w500,
                                              color: isSelected
                                                  ? AppColors.accent
                                                  : AppColors.textPrimary,
                                            ),
                                          ),
                                          const SizedBox(height: 2),
                                          Text(
                                            '${track.artist ?? "未知歌手"} · ${track.compactQualityLabel}',
                                            maxLines: 1,
                                            overflow: TextOverflow.ellipsis,
                                            style: const TextStyle(
                                              fontSize: 12,
                                              color: AppColors.textSecondary,
                                              fontFeatures:
                                                  AppTheme.tabularFigures,
                                            ),
                                          ),
                                        ],
                                      ),
                                    ),
                                    ReorderableDragStartListener(
                                      index: index,
                                      child: const Padding(
                                        padding: EdgeInsets.all(8),
                                        child: Icon(
                                          Icons.drag_handle_rounded,
                                          size: 20,
                                          color: AppColors.textTertiary,
                                        ),
                                      ),
                                    ),
                                  ],
                                ),
                              ),
                            ),
                            if (index < tracks.length - 1)
                              const Divider(height: 1, indent: 56),
                          ],
                        ),
                      );
                    },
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
                        onRemove: isYt
                            ? null
                            : () => engine.removeTrackFromPlaylist(
                                  playlist.id,
                                  index,
                                ),
                      );
                    },
                  ),
                ),
            ],
          ),
        ),
        if (_manageMode)
          Container(
            decoration: const BoxDecoration(
              color: AppColors.surfaceElevated,
              border: Border(top: BorderSide(color: AppColors.borderStrong)),
            ),
            child: SafeArea(
              top: false,
              child: Padding(
                padding: const EdgeInsets.fromLTRB(16, 10, 16, 10),
                child: SizedBox(
                  width: double.infinity,
                  child: FilledButton.icon(
                    key: const Key('playlist_manage_batch_remove'),
                    style: FilledButton.styleFrom(
                      backgroundColor: AppColors.danger,
                      foregroundColor: AppColors.canvas,
                    ),
                    onPressed:
                        _selectedIndices.isEmpty || _busy
                            ? null
                            : _batchRemoveSelected,
                    icon: const Icon(Icons.delete_outline_rounded, size: 18),
                    label: Text(
                      _selectedIndices.isEmpty
                          ? '选择要移除的曲目'
                          : '从歌单移除 (${_selectedIndices.length} 首)',
                      style: const TextStyle(
                        fontWeight: FontWeight.w600,
                        fontFeatures: AppTheme.tabularFigures,
                      ),
                    ),
                  ),
                ),
              ),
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

        return _DetailScrollScaffold(
          ambientTint: tint,
          title: albumName,
          onBack: () {
            if (context.canPop()) {
              context.pop();
            } else {
              context.go('/library');
            }
          },
          bodyBuilder: (context, topBarHeight) => tracks.isEmpty
              ? Padding(
                  padding: EdgeInsets.only(top: topBarHeight),
                  child: const AgEmptyState(
                    icon: Icons.album_rounded,
                    title: '未找到该专辑曲目',
                    message: '可能已被移除或所属音源已断开。',
                  ),
                )
              : CustomScrollView(
                  slivers: [
                    SliverToBoxAdapter(
                      child: Padding(
                        padding: EdgeInsets.fromLTRB(
                          24,
                          topBarHeight + 6,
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

        return _DetailScrollScaffold(
          ambientTint: tint,
          title: singerName,
          onBack: () {
            if (context.canPop()) {
              context.pop();
            } else {
              context.go('/library');
            }
          },
          bodyBuilder: (context, topBarHeight) => tracks.isEmpty
              ? Padding(
                  padding: EdgeInsets.only(top: topBarHeight),
                  child: const AgEmptyState(
                    icon: Icons.person_rounded,
                    title: '暂无该歌手曲目',
                    message: '返回曲库查看其他歌手。',
                  ),
                )
              : CustomScrollView(
                  slivers: [
                    SliverToBoxAdapter(
                      child: Padding(
                        padding: EdgeInsets.fromLTRB(
                          24,
                          topBarHeight + 6,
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

        return _DetailScrollScaffold(
          ambientTint: tint,
          title: title,
          onBack: () {
            if (context.canPop()) {
              context.pop();
            } else {
              context.go('/sources');
            }
          },
          bodyBuilder: (context, topBarHeight) => source == null
              ? Padding(
                  padding: EdgeInsets.only(top: topBarHeight),
                  child: const AgEmptyState(
                    icon: Icons.folder_off_rounded,
                    title: '音源不存在或已删除',
                    message: '返回音源管理查看其他可用音源。',
                  ),
                )
              : CustomScrollView(
                  slivers: [
                    SliverToBoxAdapter(
                      child: Padding(
                        padding: EdgeInsets.fromLTRB(
                          24,
                          topBarHeight + 6,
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
        );
      },
    );
  }
}

/// Edge-to-edge detail scaffold whose ambient gradient extends behind the iOS
/// Dynamic Island and transitions smoothly into a frosted top bar with title
/// reveal as the user scrolls past the hero section.
class _DetailScrollScaffold extends StatefulWidget {
  const _DetailScrollScaffold({
    required this.ambientTint,
    required this.title,
    required this.onBack,
    required this.bodyBuilder,
    this.actions = const [],
  });

  final Color ambientTint;
  final String title;
  final VoidCallback onBack;
  final List<Widget> actions;
  final Widget Function(BuildContext context, double topBarHeight) bodyBuilder;

  @override
  State<_DetailScrollScaffold> createState() => _DetailScrollScaffoldState();
}

class _DetailScrollScaffoldState extends State<_DetailScrollScaffold> {
  static const double _toolbarHeight = 52.0;
  final ValueNotifier<double> _scrollOffset = ValueNotifier<double>(0.0);

  @override
  void dispose() {
    _scrollOffset.dispose();
    super.dispose();
  }

  bool _onScrollNotification(ScrollNotification notification) {
    if (notification.metrics.axis != Axis.vertical) return false;
    final next = notification.metrics.pixels.clamp(0.0, 320.0);
    if ((next - _scrollOffset.value).abs() >= 0.5 ||
        (next == 0.0 && _scrollOffset.value != 0.0)) {
      _scrollOffset.value = next;
    }
    return false;
  }

  @override
  Widget build(BuildContext context) {
    final topInset = MediaQuery.paddingOf(context).top;
    final topBarHeight = topInset + _toolbarHeight;

    return Scaffold(
      backgroundColor: AppColors.canvas,
      body: DecoratedBox(
        decoration: BoxDecoration(
          gradient: RadialGradient(
            center: const Alignment(0, -1.0),
            radius: 1.15,
            colors: [widget.ambientTint, AppColors.canvas],
          ),
        ),
        child: NotificationListener<ScrollNotification>(
          onNotification: _onScrollNotification,
          child: Stack(
            fit: StackFit.expand,
            children: [
              widget.bodyBuilder(context, topBarHeight),
              Positioned(
                top: 0,
                left: 0,
                right: 0,
                child: ValueListenableBuilder<double>(
                  valueListenable: _scrollOffset,
                  builder: (_, offset, _) {
                    final chromeT = Curves.easeOut.transform(
                      (offset / 96.0).clamp(0.0, 1.0),
                    );
                    final titleT = Curves.easeOut.transform(
                      ((offset - 160.0) / 80.0).clamp(0.0, 1.0),
                    );
                    final barContent = Padding(
                      padding: EdgeInsets.only(top: topInset),
                      child: SizedBox(
                        height: _toolbarHeight,
                        child: Padding(
                          padding: const EdgeInsets.symmetric(horizontal: 8),
                          child: Row(
                            children: [
                              IconButton(
                                tooltip: '返回',
                                icon: const Icon(
                                  Icons.arrow_back_ios_new_rounded,
                                  size: 20,
                                  color: AppColors.textPrimary,
                                ),
                                onPressed: widget.onBack,
                              ),
                              Expanded(
                                child: Opacity(
                                  opacity: titleT,
                                  child: Text(
                                    widget.title,
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    textAlign: TextAlign.center,
                                    style: const TextStyle(
                                      fontSize: 15.5,
                                      fontWeight: FontWeight.w700,
                                      letterSpacing: -0.25,
                                      color: AppColors.textPrimary,
                                    ),
                                  ),
                                ),
                              ),
                              if (widget.actions.isEmpty)
                                const SizedBox(width: 48)
                              else
                                Row(
                                  mainAxisSize: MainAxisSize.min,
                                  children: widget.actions,
                                ),
                            ],
                          ),
                        ),
                      ),
                    );

                    if (chromeT <= 0.005) {
                      return barContent;
                    }

                    return ClipRect(
                      child: BackdropFilter(
                        filter: ImageFilter.blur(
                          sigmaX: 20.0 * chromeT,
                          sigmaY: 20.0 * chromeT,
                        ),
                        child: DecoratedBox(
                          decoration: BoxDecoration(
                            color: AppColors.canvas.withValues(
                              alpha: 0.78 * chromeT,
                            ),
                            border: Border(
                              bottom: BorderSide(
                                color: AppColors.borderSubtle.withValues(
                                  alpha: chromeT,
                                ),
                              ),
                            ),
                          ),
                          child: barContent,
                        ),
                      ),
                    );
                  },
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
