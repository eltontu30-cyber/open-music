import 'dart:async';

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

/// Unified YouTube Music-style Library page with Antigravity Obsidian styling.
///
/// Horizontal category pills switch cleanly between 歌曲 / 歌单 / 专辑 / 歌手.
class LibraryView extends ConsumerStatefulWidget {
  const LibraryView({super.key});

  @override
  ConsumerState<LibraryView> createState() => _LibraryViewState();
}

class _LibraryViewState extends ConsumerState<LibraryView> {
  late final TextEditingController _searchCtrl;
  Timer? _searchDebounce;
  int _searchSeq = 0;
  String _activeAsyncQuery = '';
  List<MusicTrack>? _asyncSearchResults;

  @override
  void initState() {
    super.initState();
    final initialQuery = ref.read(librarySearchQueryProvider);
    _searchCtrl = TextEditingController(text: initialQuery);
    if (initialQuery.trim().isNotEmpty) {
      final seq = ++_searchSeq;
      unawaited(_executeAsyncSearch(initialQuery, seq));
    }
  }

  @override
  void dispose() {
    _searchDebounce?.cancel();
    _searchCtrl.dispose();
    super.dispose();
  }

  void _onSearchChanged(String value) {
    ref.read(librarySearchQueryProvider.notifier).setQuery(value);
    _searchDebounce?.cancel();
    final seq = ++_searchSeq;

    if (value.trim().isEmpty) {
      setState(() {
        _activeAsyncQuery = '';
        _asyncSearchResults = null;
      });
      return;
    }

    _searchDebounce = Timer(const Duration(milliseconds: 120), () {
      unawaited(_executeAsyncSearch(value, seq));
    });
  }

  Future<void> _executeAsyncSearch(String query, int seq) async {
    try {
      final results =
          await ref.read(engineClientProvider).searchTracksAsync(query);
      if (!mounted || seq != _searchSeq) return;
      setState(() {
        _activeAsyncQuery = query;
        _asyncSearchResults = results;
      });
    } catch (_) {
      if (!mounted || seq != _searchSeq) return;
      setState(() {
        _activeAsyncQuery = '';
        _asyncSearchResults = null;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final engine = ref.watch(engineClientProvider);
    final query = ref.watch(librarySearchQueryProvider);
    final category = ref.watch(libraryCategoryProvider);
    final isWide = MediaQuery.of(context).size.width >= 720;

    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final tracks = query.trim().isEmpty
            ? engine.tracks
            : (_activeAsyncQuery == query && _asyncSearchResults != null
                ? _asyncSearchResults!
                : engine.searchTracks(query));
        final currentId = engine.playback.currentTrack?.id;
        final isPlaying = engine.playback.state == PlaybackState.playing;
        final topInset = MediaQuery.paddingOf(context).top;

        return AgTopSafeScrollFrame(
          resetKey: category,
          child: DecoratedBox(
            decoration: BoxDecoration(
              gradient: RadialGradient(
                center: const Alignment(0, -1.05),
                radius: 1.1,
                colors: [
                  AppColors.accent.withValues(alpha: 0.08),
                  AppColors.canvas,
                ],
              ),
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                // Header
                Padding(
                  padding: EdgeInsets.fromLTRB(
                    isWide ? 24 : 16,
                    topInset + (isWide ? 18 : 8),
                    isWide ? 20 : 10,
                    8,
                  ),
              child: Row(
                children: [
                  const Text(
                    '曲库',
                    style: TextStyle(
                      fontSize: 23,
                      fontWeight: FontWeight.w700,
                      letterSpacing: -0.45,
                      color: AppColors.textPrimary,
                    ),
                  ),
                  const Spacer(),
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
                ],
              ),
            ),

            // Compact Obsidian Pill Search Bar (SQLite FTS5)
            Padding(
              padding: EdgeInsets.symmetric(horizontal: isWide ? 24 : 16),
              child: TextField(
                controller: _searchCtrl,
                onChanged: _onSearchChanged,
                style: const TextStyle(
                  fontSize: 13.5,
                  color: AppColors.textPrimary,
                ),
                decoration: InputDecoration(
                  prefixIcon: const Icon(
                    Icons.search_rounded,
                    size: 19,
                    color: AppColors.textTertiary,
                  ),
                  suffixIcon: query.isEmpty
                      ? null
                      : IconButton(
                          tooltip: '清除搜索',
                          icon: const Icon(Icons.close_rounded, size: 18),
                          onPressed: () {
                            _searchCtrl.clear();
                            _onSearchChanged('');
                          },
                        ),
                  hintText: '搜索歌曲、歌手、专辑 (FTS5)...',
                  fillColor: AppColors.surface,
                  contentPadding: const EdgeInsets.symmetric(
                    horizontal: 14,
                    vertical: 10,
                  ),
                ),
              ),
            ),
            const SizedBox(height: 10),

            // Horizontal YouTube Music Category Pills: 歌曲 / 歌单 / 专辑 / 歌手
            SizedBox(
              height: 40,
              child: ListView.separated(
                scrollDirection: Axis.horizontal,
                padding: EdgeInsets.symmetric(
                  horizontal: isWide ? 24 : 16,
                  vertical: 2,
                ),
                itemCount: LibraryCategory.values.length,
                separatorBuilder: (_, _) => const SizedBox(width: 8),
                itemBuilder: (_, index) {
                  final cat = LibraryCategory.values[index];
                  return AgFilterPill(
                    label: cat.label,
                    selected: category == cat,
                    onTap: () => ref
                        .read(libraryCategoryProvider.notifier)
                        .select(cat),
                  );
                },
              ),
            ),
            const SizedBox(height: 8),

            Expanded(
              child: switch (category) {
                LibraryCategory.tracks => _SongsList(
                    engine: engine,
                    tracks: tracks,
                    currentId: currentId,
                    isPlaying: isPlaying,
                    isWide: isWide,
                  ),
                LibraryCategory.playlists => PlaylistsTabSection(
                    searchQuery: query,
                  ),
                LibraryCategory.albums => _AlbumsGrid(
                    engine: engine,
                    tracks: tracks,
                    isWide: isWide,
                  ),
                LibraryCategory.singers => _SingersList(
                    engine: engine,
                    tracks: tracks,
                    isWide: isWide,
                  ),
              },
            ),
          ],
            ),
          ),
        );
      },
    );
  }
}

class _SongsList extends StatefulWidget {
  const _SongsList({
    required this.engine,
    required this.tracks,
    required this.currentId,
    required this.isPlaying,
    required this.isWide,
  });

  final OpenMusicEngineClient engine;
  final List<MusicTrack> tracks;
  final String? currentId;
  final bool isPlaying;
  final bool isWide;

  @override
  State<_SongsList> createState() => _SongsListState();
}

class _SongsListState extends State<_SongsList> {
  bool _selectionMode = false;
  final Set<String> _selectedIds = <String>{};

  void _enterSelectionMode([String? initialTrackId]) {
    ScaffoldMessenger.maybeOf(context)?.hideCurrentSnackBar();
    setState(() {
      _selectionMode = true;
      if (initialTrackId != null) {
        _selectedIds.add(initialTrackId);
      }
    });
  }

  void _exitSelectionMode() {
    setState(() {
      _selectionMode = false;
      _selectedIds.clear();
    });
  }

  void _toggleTrack(String trackId) {
    setState(() {
      if (!_selectedIds.remove(trackId)) {
        _selectedIds.add(trackId);
      }
    });
  }

  void _toggleSelectAllVisible(List<MusicTrack> visibleTracks) {
    if (visibleTracks.isEmpty) return;
    final allSelected =
        visibleTracks.every((t) => _selectedIds.contains(t.id));
    setState(() {
      if (allSelected) {
        for (final t in visibleTracks) {
          _selectedIds.remove(t.id);
        }
      } else {
        for (final t in visibleTracks) {
          _selectedIds.add(t.id);
        }
      }
    });
  }

  List<MusicTrack> _resolveSelectedTracks() {
    final byId = {for (final t in widget.engine.tracks) t.id: t};
    return [
      for (final id in _selectedIds)
        if (byId[id] != null) byId[id]!,
    ];
  }

  Future<void> _batchAddToPlaylist() async {
    final selectedTracks = _resolveSelectedTracks();
    if (selectedTracks.isEmpty) return;
    final added = await showAddTracksToPlaylistSheet(
      context,
      widget.engine,
      selectedTracks,
      onCreatePlaylist: () => showCreatePlaylistDialog(context, widget.engine),
    );
    if (added != null && mounted) {
      _exitSelectionMode();
    }
  }

  Future<void> _batchEnqueue() async {
    final selectedTracks = _resolveSelectedTracks();
    if (selectedTracks.isEmpty) return;
    await widget.engine.enqueueTracks(selectedTracks);
    if (mounted) {
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          content: Text('已将 ${selectedTracks.length} 首曲目添加到播放队列'),
        ),
      );
      _exitSelectionMode();
    }
  }

  @override
  Widget build(BuildContext context) {
    final tracks = widget.tracks;
    final engine = widget.engine;
    final isWide = widget.isWide;

    // Prune stale IDs if tracks were removed from the library.
    if (_selectedIds.isNotEmpty) {
      final validIds = engine.tracks.map((t) => t.id).toSet();
      _selectedIds.removeWhere((id) => !validIds.contains(id));
    }

    if (tracks.isEmpty) {
      return AgEmptyState(
        icon: Icons.music_note_rounded,
        title: '暂无匹配的歌曲',
        message: '请在音源页连接本地文件夹、NAS WebDAV 或云盘，或清空搜索条件。',
        actionLabel: '前往音源管理',
        onAction: () => context.go('/sources'),
      );
    }

    final selectedVisibleCount =
        tracks.where((t) => _selectedIds.contains(t.id)).length;
    final allVisibleSelected =
        tracks.isNotEmpty && selectedVisibleCount == tracks.length;
    final someVisibleSelected =
        selectedVisibleCount > 0 && !allVisibleSelected;

    return Column(
      children: [
        Padding(
          padding: EdgeInsets.fromLTRB(
            isWide ? 24 : 16,
            2,
            isWide ? 24 : 16,
            8,
          ),
          child: _selectionMode
              ? Row(
                  children: [
                    InkWell(
                      key: const Key('library_songs_select_all'),
                      onTap: () => _toggleSelectAllVisible(tracks),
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
                              selected: allVisibleSelected,
                              indeterminate: someVisibleSelected,
                              size: 20,
                            ),
                            const SizedBox(width: 8),
                            Text(
                              allVisibleSelected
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
                    const Spacer(),
                    if (_selectedIds.isNotEmpty)
                      Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 8,
                          vertical: 3,
                        ),
                        decoration: BoxDecoration(
                          color: AppColors.accentSoft,
                          borderRadius: BorderRadius.circular(AppRadii.pill),
                        ),
                        child: Text(
                          '已选 ${_selectedIds.length}',
                          style: const TextStyle(
                            fontSize: 11.5,
                            fontWeight: FontWeight.w600,
                            color: AppColors.accent,
                            fontFeatures: AppTheme.tabularFigures,
                          ),
                        ),
                      ),
                    const SizedBox(width: 6),
                    TextButton(
                      key: const Key('library_songs_done_selection'),
                      style: TextButton.styleFrom(
                        visualDensity: VisualDensity.compact,
                        padding: const EdgeInsets.symmetric(horizontal: 10),
                      ),
                      onPressed: _exitSelectionMode,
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
                    Expanded(
                      child: Text(
                        '共 ${tracks.length} 首歌曲',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(
                          fontSize: 12,
                          color: AppColors.textSecondary,
                          fontFeatures: AppTheme.tabularFigures,
                        ),
                      ),
                    ),
                    const SizedBox(width: 8),
                    FilledButton.icon(
                      style: FilledButton.styleFrom(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 12,
                          vertical: 6,
                        ),
                        minimumSize: const Size(0, 30),
                      ),
                      onPressed: () => engine.playTrack(
                        tracks.first,
                        queue: tracks,
                        playbackContext: const PlaybackContext(
                          type: 'library',
                          id: 'all',
                          label: '全部曲库',
                        ),
                      ),
                      icon: const Icon(Icons.play_arrow_rounded, size: 16),
                      label: const Text(
                        '播放全部',
                        style: TextStyle(
                          fontSize: 12,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                    const SizedBox(width: 6),
                    OutlinedButton.icon(
                      style: OutlinedButton.styleFrom(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 10,
                          vertical: 6,
                        ),
                        minimumSize: const Size(0, 30),
                      ),
                      onPressed: () async {
                        await engine.setPlaybackMode(shuffle: true);
                        await engine.playTrack(
                          tracks.first,
                          queue: tracks,
                          playbackContext: const PlaybackContext(
                            type: 'library',
                            id: 'all',
                            label: '全部曲库',
                          ),
                        );
                      },
                      icon: const Icon(Icons.shuffle_rounded, size: 15),
                      label: const Text(
                        '随机',
                        style: TextStyle(
                          fontSize: 12,
                          fontWeight: FontWeight.w500,
                        ),
                      ),
                    ),
                    const SizedBox(width: 6),
                    OutlinedButton.icon(
                      key: const Key('library_songs_multiselect_button'),
                      style: OutlinedButton.styleFrom(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 10,
                          vertical: 6,
                        ),
                        minimumSize: const Size(0, 30),
                      ),
                      onPressed: () => _enterSelectionMode(),
                      icon: const Icon(Icons.checklist_rounded, size: 15),
                      label: const Text(
                        '多选',
                        style: TextStyle(
                          fontSize: 12,
                          fontWeight: FontWeight.w500,
                        ),
                      ),
                    ),
                  ],
                ),
        ),
        const Divider(height: 1),
        Expanded(
          child: ListView.separated(
            padding: const EdgeInsets.only(bottom: 24),
            itemCount: tracks.length,
            separatorBuilder: (_, _) =>
                const Divider(height: 1, indent: 74),
            itemBuilder: (context, index) {
              final track = tracks[index];
              final isSelected = _selectedIds.contains(track.id);
              return AgTrackTile(
                track: track,
                engine: engine,
                isCurrent: track.id == widget.currentId,
                isPlaying: widget.isPlaying,
                selectionMode: _selectionMode,
                isSelected: isSelected,
                onLongPress: _selectionMode
                    ? null
                    : () => _enterSelectionMode(track.id),
                onTap: _selectionMode
                    ? () => _toggleTrack(track.id)
                    : () => engine.playTrack(
                          track,
                          queue: tracks,
                          playbackContext: const PlaybackContext(
                            type: 'library',
                            id: 'all',
                            label: '全部曲库',
                          ),
                        ),
              );
            },
          ),
        ),
        if (_selectionMode)
          Container(
            decoration: const BoxDecoration(
              color: AppColors.surfaceElevated,
              border: Border(top: BorderSide(color: AppColors.borderStrong)),
            ),
            padding: EdgeInsets.fromLTRB(
              isWide ? 24 : 16,
              10,
              isWide ? 24 : 16,
              10,
            ),
            child: Row(
              children: [
                Expanded(
                  child: FilledButton.icon(
                    key: const Key('library_songs_batch_add_playlist'),
                    onPressed:
                        _selectedIds.isEmpty ? null : _batchAddToPlaylist,
                    icon: const Icon(Icons.playlist_add_rounded, size: 18),
                    label: Text(
                      _selectedIds.isEmpty
                          ? '加入歌单'
                          : '加入歌单 (${_selectedIds.length})',
                      style: const TextStyle(
                        fontWeight: FontWeight.w600,
                        fontFeatures: AppTheme.tabularFigures,
                      ),
                    ),
                  ),
                ),
                const SizedBox(width: 10),
                OutlinedButton.icon(
                  key: const Key('library_songs_batch_enqueue'),
                  onPressed: _selectedIds.isEmpty ? null : _batchEnqueue,
                  icon: const Icon(Icons.add_to_queue_rounded, size: 17),
                  label: const Text('加入队列'),
                ),
              ],
            ),
          ),
      ],
    );
  }
}

class _AlbumsGrid extends StatelessWidget {
  const _AlbumsGrid({
    required this.engine,
    required this.tracks,
    required this.isWide,
  });

  final OpenMusicEngineClient engine;
  final List<MusicTrack> tracks;
  final bool isWide;

  @override
  Widget build(BuildContext context) {
    final grouped = <String, List<MusicTrack>>{};
    for (final t in tracks) {
      final album = (t.album != null && t.album!.trim().isNotEmpty)
          ? t.album!.trim()
          : 'Single';
      grouped.putIfAbsent(album, () => []).add(t);
    }
    final entries = grouped.entries.toList();
    if (entries.isEmpty) {
      return const AgEmptyState(
        icon: Icons.album_rounded,
        title: '暂无专辑',
        message: '扫描音源后将自动按专辑整理你的无损曲库。',
      );
    }

    final width = MediaQuery.of(context).size.width;
    final cols = width >= 1100 ? 5 : (isWide ? 4 : 2);

    return GridView.builder(
      padding: EdgeInsets.fromLTRB(
        isWide ? 24 : 16,
        6,
        isWide ? 24 : 16,
        28,
      ),
      gridDelegate: SliverGridDelegateWithFixedCrossAxisCount(
        crossAxisCount: cols,
        crossAxisSpacing: 14,
        mainAxisSpacing: 14,
        childAspectRatio: 0.72,
      ),
      itemCount: entries.length,
      itemBuilder: (context, index) {
        final albumName = entries[index].key;
        final albumTracks = entries[index].value;
        final first = albumTracks.first;
        final artPath = engine.artworkPathForHash(first.artworkHash);
        final isYt = engine.isYouTubeTrack(first);

        return Material(
          color: AppColors.surface,
          shape: RoundedRectangleBorder(
            borderRadius: BorderRadius.circular(AppRadii.lg),
            side: const BorderSide(color: AppColors.borderSubtle),
          ),
          clipBehavior: Clip.antiAlias,
          child: InkWell(
            onTap: () => context.push(
              '/album/${Uri.encodeComponent(albumName)}',
            ),
            child: Padding(
              padding: const EdgeInsets.all(10),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Expanded(
                    child: LayoutBuilder(
                      builder: (_, box) {
                        final artSize = box.maxWidth < box.maxHeight
                            ? box.maxWidth
                            : box.maxHeight;
                        return Center(
                          child: ArtworkBox(
                            artworkPath: artPath,
                            seed: albumName,
                            size: artSize,
                            borderRadius: AppRadii.md,
                            icon: Icons.album_rounded,
                            isYouTube: isYt,
                          ),
                        );
                      },
                    ),
                  ),
                  const SizedBox(height: 10),
                  Text(
                    albumName,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(
                      fontSize: 13.5,
                      fontWeight: FontWeight.w600,
                      color: AppColors.textPrimary,
                    ),
                  ),
                  const SizedBox(height: 2),
                  Text(
                    '${first.artist ?? "未知歌手"} · ${albumTracks.length} 首',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(
                      fontSize: 11.5,
                      color: AppColors.textSecondary,
                      fontFeatures: AppTheme.tabularFigures,
                    ),
                  ),
                  const SizedBox(height: 2),
                  Text(
                    first.compactQualityLabel,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(
                      fontSize: 10.5,
                      color: AppColors.accent,
                      fontFeatures: AppTheme.tabularFigures,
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

/// Singers list (renamed from 艺人 -> 歌手) with circular avatars pushing into [SingerDetailPage].
class _SingersList extends StatelessWidget {
  const _SingersList({
    required this.engine,
    required this.tracks,
    required this.isWide,
  });

  final OpenMusicEngineClient engine;
  final List<MusicTrack> tracks;
  final bool isWide;

  @override
  Widget build(BuildContext context) {
    final grouped = <String, List<MusicTrack>>{};
    for (final t in tracks) {
      final singer = (t.artist != null && t.artist!.trim().isNotEmpty)
          ? t.artist!.trim()
          : '未知歌手';
      grouped.putIfAbsent(singer, () => []).add(t);
    }
    final entries = grouped.entries.toList();
    if (entries.isEmpty) {
      return const AgEmptyState(
        icon: Icons.person_rounded,
        title: '暂无歌手',
        message: '扫描音源后将自动按歌手聚合歌曲与专辑。',
      );
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Padding(
          padding: EdgeInsets.fromLTRB(
            isWide ? 24 : 16,
            2,
            isWide ? 24 : 16,
            8,
          ),
          child: Text(
            '共 ${entries.length} 位歌手',
            style: const TextStyle(
              fontSize: 12,
              color: AppColors.textSecondary,
              fontFeatures: AppTheme.tabularFigures,
            ),
          ),
        ),
        const Divider(height: 1),
        Expanded(
          child: ListView.separated(
            padding: const EdgeInsets.only(bottom: 24),
            itemCount: entries.length,
            separatorBuilder: (_, _) =>
                const Divider(height: 1, indent: 78),
            itemBuilder: (context, index) {
              final singer = entries[index].key;
              final singerTracks = entries[index].value;
              final albumCount = singerTracks
                  .map((t) => (t.album ?? 'Single').trim())
                  .toSet()
                  .length;
              return InkWell(
                onTap: () => context.push(
                  '/singer/${Uri.encodeComponent(singer)}',
                ),
                child: Padding(
                  padding: EdgeInsets.symmetric(
                    horizontal: isWide ? 24 : 16,
                    vertical: 11,
                  ),
                  child: Row(
                    children: [
                      ArtworkBox(
                        artworkPath: engine.artworkPathForHash(
                          singerTracks.first.artworkHash,
                        ),
                        seed: singer,
                        size: 50,
                        isCircle: true,
                        icon: Icons.person_rounded,
                      ),
                      const SizedBox(width: 14),
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(
                              singer,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: const TextStyle(
                                fontSize: 15,
                                fontWeight: FontWeight.w600,
                                color: AppColors.textPrimary,
                              ),
                            ),
                            const SizedBox(height: 2),
                            Text(
                              '${singerTracks.length} 首歌曲 · $albumCount 张专辑',
                              style: const TextStyle(
                                fontSize: 12,
                                color: AppColors.textSecondary,
                                fontFeatures: AppTheme.tabularFigures,
                              ),
                            ),
                          ],
                        ),
                      ),
                      Tooltip(
                        message: '播放该歌手全部曲目',
                        child: Material(
                          color: AppColors.surfaceElevated,
                          shape: const CircleBorder(
                            side: BorderSide(color: AppColors.borderSubtle),
                          ),
                          child: InkWell(
                            customBorder: const CircleBorder(),
                            onTap: () => engine.playTrack(
                              singerTracks.first,
                              queue: singerTracks,
                              playbackContext: PlaybackContext(
                                type: 'artist',
                                id: singer,
                                label: singer,
                              ),
                            ),
                            child: const SizedBox(
                              width: 34,
                              height: 34,
                              child: Icon(
                                Icons.play_arrow_rounded,
                                size: 19,
                                color: AppColors.textPrimary,
                              ),
                            ),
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
  }
}
