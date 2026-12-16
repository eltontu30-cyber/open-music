import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../models/music_models.dart';
import '../providers/app_providers.dart';
import '../services/engine_client.dart';
import '../widgets/artwork_box.dart';

enum _LibraryTab { tracks, albums, artists }

class LibraryView extends ConsumerStatefulWidget {
  const LibraryView({super.key});

  @override
  ConsumerState<LibraryView> createState() => _LibraryViewState();
}

class _LibraryViewState extends ConsumerState<LibraryView> {
  _LibraryTab _tab = _LibraryTab.tracks;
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
      final results = await ref
          .read(engineClientProvider)
          .searchTracksAsync(query);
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

    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final tracks = query.trim().isEmpty
            ? engine.tracks
            : (_activeAsyncQuery == query && _asyncSearchResults != null
                  ? _asyncSearchResults!
                  : engine.searchTracks(query));
        final currentId = engine.playback.currentTrack?.id;
        final isWide = MediaQuery.of(context).size.width >= 720;

        return Padding(
          padding: EdgeInsets.all(isWide ? 20 : 14),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Expanded(
                    child: Wrap(
                      crossAxisAlignment: WrapCrossAlignment.center,
                      spacing: 10,
                      runSpacing: 4,
                      children: [
                        Text(
                          'Open Music',
                          style: Theme.of(context).textTheme.headlineSmall
                              ?.copyWith(fontWeight: FontWeight.w700),
                        ),
                        const Chip(label: Text('Rust Lossless Core')),
                      ],
                    ),
                  ),
                  IconButton(
                    tooltip: '打开播放队列',
                    icon: const Icon(Icons.queue_music_rounded),
                    onPressed: () => Scaffold.maybeOf(context)?.openEndDrawer(),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              TextField(
                controller: _searchCtrl,
                decoration: InputDecoration(
                  prefixIcon: const Icon(Icons.search),
                  suffixIcon: query.isEmpty
                      ? null
                      : IconButton(
                          tooltip: '清除搜索',
                          icon: const Icon(Icons.clear),
                          onPressed: () {
                            _searchCtrl.clear();
                            _onSearchChanged('');
                          },
                        ),
                  hintText: '搜索曲名、艺术家、专辑 (SQLite FTS5)...',
                  border: const OutlineInputBorder(),
                  isDense: true,
                ),
                onChanged: _onSearchChanged,
              ),
              const SizedBox(height: 12),
              SegmentedButton<_LibraryTab>(
                segments: const [
                  ButtonSegment(
                    value: _LibraryTab.tracks,
                    icon: Icon(Icons.audiotrack_rounded),
                    label: Text('曲目'),
                  ),
                  ButtonSegment(
                    value: _LibraryTab.albums,
                    icon: Icon(Icons.album_rounded),
                    label: Text('专辑'),
                  ),
                  ButtonSegment(
                    value: _LibraryTab.artists,
                    icon: Icon(Icons.person_rounded),
                    label: Text('艺人'),
                  ),
                ],
                selected: {_tab},
                onSelectionChanged: (sel) {
                  if (sel.isNotEmpty) {
                    setState(() => _tab = sel.first);
                  }
                },
              ),
              const SizedBox(height: 12),
              Expanded(
                child: switch (_tab) {
                  _LibraryTab.tracks => _TracksList(
                    engine: engine,
                    tracks: tracks,
                    currentId: currentId,
                  ),
                  _LibraryTab.albums => _AlbumsGrid(
                    engine: engine,
                    tracks: tracks,
                    isWide: isWide,
                  ),
                  _LibraryTab.artists => _ArtistsList(
                    engine: engine,
                    tracks: tracks,
                  ),
                },
              ),
            ],
          ),
        );
      },
    );
  }
}

class _TracksList extends StatelessWidget {
  const _TracksList({
    required this.engine,
    required this.tracks,
    required this.currentId,
  });

  final OpenMusicEngineClient engine;
  final List<MusicTrack> tracks;
  final String? currentId;

  @override
  Widget build(BuildContext context) {
    if (tracks.isEmpty) {
      return const Center(
        child: Text('暂无匹配的曲目 — 请在音源页扫描本地文件夹、NAS 或云盘'),
      );
    }

    return ListView.separated(
      itemCount: tracks.length,
      separatorBuilder: (_, _) => const Divider(height: 1),
      itemBuilder: (context, index) {
        final track = tracks[index];
        final isCurrent = track.id == currentId;
        final artPath = engine.artworkPathForHash(track.artworkHash);

        return ListTile(
          selected: isCurrent,
          leading: ArtworkBox(
            artworkPath: artPath,
            size: 44,
            icon: isCurrent ? Icons.equalizer : Icons.music_note_rounded,
          ),
          title: Text(
            track.title,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
          ),
          subtitle: Text(
            '${track.artist ?? "Unknown Artist"} · ${track.album ?? "Single"}',
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
          ),
          trailing: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Container(
                padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
                decoration: BoxDecoration(
                  color: Theme.of(
                    context,
                  ).colorScheme.primaryContainer.withValues(alpha: 0.35),
                  borderRadius: BorderRadius.circular(6),
                ),
                child: Text(
                  track.audioQualityLabel,
                  style: Theme.of(context).textTheme.labelSmall,
                ),
              ),
              if (engine.isYouTubeTrack(track))
                IconButton(
                  tooltip: '在 YouTube Music 中打开',
                  icon: const Icon(Icons.open_in_new_rounded, size: 20),
                  onPressed: () => engine.openYouTubeTrackInApp(track),
                ),
              IconButton(
                tooltip: '添加到歌单',
                icon: const Icon(Icons.playlist_add_rounded),
                onPressed: () => _showAddToPlaylistDialog(context, engine, track),
              ),
            ],
          ),
          onTap: () => engine.playTrack(track, queue: tracks),
        );
      },
    );
  }

  Future<void> _showAddToPlaylistDialog(
    BuildContext context,
    OpenMusicEngineClient engine,
    MusicTrack track,
  ) async {
    final playlists = engine.playlists;
    if (playlists.isEmpty) {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(content: Text('请先在“歌单”页面创建一个歌单')),
      );
      return;
    }

    final selected = await showDialog<MusicPlaylist>(
      context: context,
      builder: (ctx) => SimpleDialog(
        title: Text('将 “${track.title}” 添加到歌单'),
        children: playlists
            .map(
              (pl) => SimpleDialogOption(
                onPressed: () => Navigator.pop(ctx, pl),
                child: Text(pl.name),
              ),
            )
            .toList(),
      ),
    );
    if (selected != null) {
      await engine.addTrackToPlaylist(selected.id, track.id);
      if (context.mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text('已添加到歌单 “${selected.name}”')),
        );
      }
    }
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
          ? t.album!
          : 'Single';
      grouped.putIfAbsent(album, () => []).add(t);
    }
    final entries = grouped.entries.toList();
    if (entries.isEmpty) {
      return const Center(child: Text('暂无专辑'));
    }

    return GridView.builder(
      gridDelegate: SliverGridDelegateWithFixedCrossAxisCount(
        crossAxisCount: isWide ? 3 : 2,
        crossAxisSpacing: 12,
        mainAxisSpacing: 12,
        childAspectRatio: 1.35,
      ),
      itemCount: entries.length,
      itemBuilder: (context, index) {
        final albumName = entries[index].key;
        final albumTracks = entries[index].value;
        final first = albumTracks.first;
        final artPath = engine.artworkPathForHash(first.artworkHash);

        return Card(
          clipBehavior: Clip.antiAlias,
          child: InkWell(
            onTap: () => engine.playTrack(first, queue: albumTracks),
            child: Padding(
              padding: const EdgeInsets.all(12),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Row(
                    children: [
                      ArtworkBox(
                        artworkPath: artPath,
                        size: 48,
                        icon: Icons.album_rounded,
                      ),
                      const Spacer(),
                      IconButton(
                        tooltip: '播放整张专辑',
                        icon: const Icon(Icons.play_arrow_rounded),
                        onPressed: () =>
                            engine.playTrack(first, queue: albumTracks),
                      ),
                    ],
                  ),
                  const Spacer(),
                  Text(
                    albumName,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(fontWeight: FontWeight.w700),
                  ),
                  Text(
                    '${first.artist ?? "Unknown Artist"} · ${albumTracks.length} 首',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: Theme.of(context).textTheme.bodySmall,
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

class _ArtistsList extends StatelessWidget {
  const _ArtistsList({required this.engine, required this.tracks});

  final OpenMusicEngineClient engine;
  final List<MusicTrack> tracks;

  @override
  Widget build(BuildContext context) {
    final grouped = <String, List<MusicTrack>>{};
    for (final t in tracks) {
      final artist = (t.artist != null && t.artist!.trim().isNotEmpty)
          ? t.artist!
          : 'Unknown Artist';
      grouped.putIfAbsent(artist, () => []).add(t);
    }
    final entries = grouped.entries.toList();
    if (entries.isEmpty) {
      return const Center(child: Text('暂无艺人'));
    }

    return ListView.separated(
      itemCount: entries.length,
      separatorBuilder: (_, _) => const Divider(height: 1),
      itemBuilder: (context, index) {
        final artist = entries[index].key;
        final artistTracks = entries[index].value;
        return ExpansionTile(
          leading: const CircleAvatar(child: Icon(Icons.person_rounded)),
          title: Text(artist),
          subtitle: Text('${artistTracks.length} 首曲目'),
          trailing: IconButton(
            tooltip: '播放该艺人全部曲目',
            icon: const Icon(Icons.play_arrow_rounded),
            onPressed: () =>
                engine.playTrack(artistTracks.first, queue: artistTracks),
          ),
          children: artistTracks
              .map(
                (t) => ListTile(
                  dense: true,
                  title: Text(t.title),
                  subtitle: Text(t.album ?? 'Single'),
                  trailing: Text(t.audioQualityLabel),
                  onTap: () => engine.playTrack(t, queue: artistTracks),
                ),
              )
              .toList(),
        );
      },
    );
  }
}
