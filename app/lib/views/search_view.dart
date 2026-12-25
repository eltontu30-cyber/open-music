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

enum _SearchFilter {
  all('全部'),
  tracks('歌曲'),
  albums('专辑'),
  singers('歌手'),
  playlists('歌单');

  const _SearchFilter(this.label);
  final String label;
}

/// YouTube Music-style dedicated instant SQLite FTS5 Search view (`/search`).
class SearchView extends ConsumerStatefulWidget {
  const SearchView({super.key});

  @override
  ConsumerState<SearchView> createState() => _SearchViewState();
}

class _SearchViewState extends ConsumerState<SearchView> {
  final TextEditingController _ctrl = TextEditingController();
  _SearchFilter _filter = _SearchFilter.all;
  Timer? _debounce;
  int _seq = 0;
  String _query = '';
  String _activeAsyncQuery = '';
  List<MusicTrack>? _asyncResults;

  @override
  void dispose() {
    _debounce?.cancel();
    _ctrl.dispose();
    super.dispose();
  }

  void _onChanged(String value) {
    _debounce?.cancel();
    final seq = ++_seq;
    setState(() => _query = value);

    if (value.trim().isEmpty) {
      setState(() {
        _activeAsyncQuery = '';
        _asyncResults = null;
      });
      return;
    }

    _debounce = Timer(const Duration(milliseconds: 120), () {
      unawaited(_runAsyncSearch(value, seq));
    });
  }

  Future<void> _runAsyncSearch(String q, int seq) async {
    try {
      final results =
          await ref.read(engineClientProvider).searchTracksAsync(q);
      if (!mounted || seq != _seq) return;
      setState(() {
        _activeAsyncQuery = q;
        _asyncResults = results;
      });
    } catch (_) {
      if (!mounted || seq != _seq) return;
      setState(() {
        _activeAsyncQuery = '';
        _asyncResults = null;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final engine = ref.watch(engineClientProvider);
    final topInset = MediaQuery.paddingOf(context).top;

    return Scaffold(
      backgroundColor: AppColors.canvas,
      body: AgTopSafeScrollFrame(
        child: ListenableBuilder(
          listenable: engine,
          builder: (context, _) {
            final q = _query.trim();
            final lower = q.toLowerCase();
            final tracks = q.isEmpty
                ? const <MusicTrack>[]
                : (_activeAsyncQuery == _query && _asyncResults != null
                    ? _asyncResults!
                    : engine.searchTracks(q));

            final matchingAlbums = <String, List<MusicTrack>>{};
            final matchingSingers = <String, List<MusicTrack>>{};
            if (q.isNotEmpty) {
              for (final t in engine.tracks) {
                final album = t.album?.trim();
                if (album != null &&
                    album.isNotEmpty &&
                    album.toLowerCase().contains(lower)) {
                  matchingAlbums.putIfAbsent(album, () => []).add(t);
                }
                final singer = t.artist?.trim();
                if (singer != null &&
                    singer.isNotEmpty &&
                    singer.toLowerCase().contains(lower)) {
                  matchingSingers.putIfAbsent(singer, () => []).add(t);
                }
              }
            }
            final matchingPlaylists = q.isEmpty
                ? const <MusicPlaylist>[]
                : engine.playlists
                    .where(
                      (p) =>
                          p.name.toLowerCase().contains(lower) ||
                          (p.description?.toLowerCase().contains(lower) ??
                              false),
                    )
                    .toList();

            final currentId = engine.playback.currentTrack?.id;
            final isPlaying = engine.playback.state == PlaybackState.playing;

            return Column(
              children: [
                // Top Search Bar
                Padding(
                  padding: EdgeInsets.fromLTRB(6, topInset + 8, 14, 6),
                  child: Row(
                    children: [
                      IconButton(
                        tooltip: '返回',
                        icon: const Icon(
                          Icons.arrow_back_ios_new_rounded,
                          size: 20,
                          color: AppColors.textPrimary,
                        ),
                        onPressed: () {
                          if (context.canPop()) {
                            context.pop();
                          } else {
                            context.go('/home');
                          }
                        },
                      ),
                      Expanded(
                        child: TextField(
                          controller: _ctrl,
                          autofocus: true,
                          onChanged: _onChanged,
                          style: const TextStyle(
                            fontSize: 14,
                            color: AppColors.textPrimary,
                          ),
                          decoration: InputDecoration(
                            hintText: '搜索歌曲、歌手、专辑、歌单...',
                            prefixIcon: const Icon(
                              Icons.search_rounded,
                              size: 19,
                              color: AppColors.textSecondary,
                            ),
                            suffixIcon: _query.isEmpty
                                ? null
                                : IconButton(
                                    tooltip: '清除搜索',
                                    icon: const Icon(
                                      Icons.close_rounded,
                                      size: 18,
                                    ),
                                    onPressed: () {
                                      _ctrl.clear();
                                      _onChanged('');
                                    },
                                  ),
                            filled: true,
                            fillColor: AppColors.surfaceElevated,
                            contentPadding: const EdgeInsets.symmetric(
                              horizontal: 14,
                              vertical: 10,
                            ),
                            border: OutlineInputBorder(
                              borderRadius:
                                  BorderRadius.circular(AppRadii.pill),
                              borderSide: const BorderSide(
                                color: AppColors.borderStrong,
                              ),
                            ),
                            enabledBorder: OutlineInputBorder(
                              borderRadius:
                                  BorderRadius.circular(AppRadii.pill),
                              borderSide: const BorderSide(
                                color: AppColors.borderStrong,
                              ),
                            ),
                            focusedBorder: OutlineInputBorder(
                              borderRadius:
                                  BorderRadius.circular(AppRadii.pill),
                              borderSide: const BorderSide(
                                color: AppColors.accent,
                              ),
                            ),
                          ),
                        ),
                      ),
                    ],
                  ),
                ),

                // Filter Pills
                SizedBox(
                  height: 44,
                  child: ListView.separated(
                    scrollDirection: Axis.horizontal,
                    padding: const EdgeInsets.symmetric(
                      horizontal: 16,
                      vertical: 5,
                    ),
                    itemCount: _SearchFilter.values.length,
                    separatorBuilder: (_, _) => const SizedBox(width: 8),
                    itemBuilder: (_, idx) {
                      final f = _SearchFilter.values[idx];
                      return AgFilterPill(
                        label: f.label,
                        selected: _filter == f,
                        onTap: () => setState(() => _filter = f),
                      );
                    },
                  ),
                ),

                Expanded(
                  child: q.isEmpty
                      ? const AgEmptyState(
                          icon: Icons.search_rounded,
                          title: '即时搜索你的曲库',
                          message: '基于 SQLite FTS5 全文索引，支持按歌名、歌手、专辑或歌单毫秒检索。',
                        )
                      : _buildResults(
                          context,
                          engine: engine,
                          tracks: tracks,
                          singers: matchingSingers.entries.toList(),
                          albums: matchingAlbums.entries.toList(),
                          playlists: matchingPlaylists,
                          currentId: currentId,
                          isPlaying: isPlaying,
                        ),
                ),
              ],
            );
          },
        ),
      ),
    );
  }

  Widget _buildResults(
    BuildContext context, {
    required OpenMusicEngineClient engine,
    required List<MusicTrack> tracks,
    required List<MapEntry<String, List<MusicTrack>>> singers,
    required List<MapEntry<String, List<MusicTrack>>> albums,
    required List<MusicPlaylist> playlists,
    required String? currentId,
    required bool isPlaying,
  }) {
    final showSingers =
        (_filter == _SearchFilter.all || _filter == _SearchFilter.singers) &&
            singers.isNotEmpty;
    final showAlbums =
        (_filter == _SearchFilter.all || _filter == _SearchFilter.albums) &&
            albums.isNotEmpty;
    final showPlaylists =
        (_filter == _SearchFilter.all || _filter == _SearchFilter.playlists) &&
            playlists.isNotEmpty;
    final showTracks =
        (_filter == _SearchFilter.all || _filter == _SearchFilter.tracks) &&
            tracks.isNotEmpty;

    if (!showSingers && !showAlbums && !showPlaylists && !showTracks) {
      return const AgEmptyState(
        icon: Icons.search_off_rounded,
        title: '未找到匹配结果',
        message: '试试更换其他关键词，或切换到“全部”分类查看。',
      );
    }

    return ListView(
      padding: const EdgeInsets.only(top: 8, bottom: 32),
      children: [
        if (showSingers) ...[
          const _SearchGroupHeader('歌手'),
          for (final entry in singers)
            ListTile(
              contentPadding: const EdgeInsets.symmetric(
                horizontal: 16,
                vertical: 2,
              ),
              leading: ArtworkBox(
                artworkPath: engine.artworkPathForHash(
                  entry.value.first.artworkHash,
                ),
                seed: entry.key,
                size: 46,
                isCircle: true,
                icon: Icons.person_rounded,
              ),
              title: Text(
                entry.key,
                style: const TextStyle(fontWeight: FontWeight.w600),
              ),
              subtitle: Text('歌手 · ${entry.value.length} 首歌曲'),
              trailing: const Icon(
                Icons.chevron_right_rounded,
                size: 18,
                color: AppColors.textTertiary,
              ),
              onTap: () => context.push(
                '/singer/${Uri.encodeComponent(entry.key)}',
              ),
            ),
        ],
        if (showAlbums) ...[
          const _SearchGroupHeader('专辑'),
          for (final entry in albums)
            ListTile(
              contentPadding: const EdgeInsets.symmetric(
                horizontal: 16,
                vertical: 2,
              ),
              leading: ArtworkBox(
                artworkPath: engine.artworkPathForHash(
                  entry.value.first.artworkHash,
                ),
                seed: entry.key,
                size: 46,
                borderRadius: AppRadii.sm,
                icon: Icons.album_rounded,
              ),
              title: Text(
                entry.key,
                style: const TextStyle(fontWeight: FontWeight.w600),
              ),
              subtitle: Text(
                '${entry.value.first.artist ?? "未知歌手"} · ${entry.value.length} 首',
              ),
              trailing: const Icon(
                Icons.chevron_right_rounded,
                size: 18,
                color: AppColors.textTertiary,
              ),
              onTap: () => context.push(
                '/album/${Uri.encodeComponent(entry.key)}',
              ),
            ),
        ],
        if (showPlaylists) ...[
          const _SearchGroupHeader('歌单'),
          for (final pl in playlists)
            ListTile(
              contentPadding: const EdgeInsets.symmetric(
                horizontal: 16,
                vertical: 2,
              ),
              leading: ArtworkBox(
                artworkPath: engine.artworkPathForHash(pl.artworkHash),
                seed: pl.name,
                size: 46,
                borderRadius: AppRadii.sm,
                icon: pl.externalId != null
                    ? Icons.smart_display_rounded
                    : Icons.queue_music_rounded,
                isYouTube: pl.externalId != null,
              ),
              title: Text(
                pl.name,
                style: const TextStyle(fontWeight: FontWeight.w600),
              ),
              subtitle: Text(pl.description ?? '歌单'),
              trailing: const Icon(
                Icons.chevron_right_rounded,
                size: 18,
                color: AppColors.textTertiary,
              ),
              onTap: () => context.push(
                '/playlist/${Uri.encodeComponent(pl.id)}',
              ),
            ),
        ],
        if (showTracks) ...[
          const _SearchGroupHeader('歌曲'),
          for (final track in tracks)
            AgTrackTile(
              track: track,
              engine: engine,
              isCurrent: track.id == currentId,
              isPlaying: isPlaying,
              onTap: () => engine.playTrack(
                track,
                queue: tracks,
                playbackContext: const PlaybackContext(
                  type: 'library',
                  id: 'all',
                  label: '全部曲库',
                ),
              ),
            ),
        ],
      ],
    );
  }
}

class _SearchGroupHeader extends StatelessWidget {
  const _SearchGroupHeader(this.title);

  final String title;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 14, 16, 4),
      child: Text(
        title,
        style: const TextStyle(
          fontSize: 12,
          fontWeight: FontWeight.w600,
          letterSpacing: 0.4,
          color: AppColors.textTertiary,
        ),
      ),
    );
  }
}
