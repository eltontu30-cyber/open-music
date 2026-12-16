import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../models/music_models.dart';
import '../providers/app_providers.dart';
import '../services/engine_client.dart';

class PlaylistsView extends ConsumerStatefulWidget {
  const PlaylistsView({super.key});

  @override
  ConsumerState<PlaylistsView> createState() => _PlaylistsViewState();
}

class _PlaylistsViewState extends ConsumerState<PlaylistsView> {
  String? _loadedPlaylistId;

  @override
  Widget build(BuildContext context) {
    final engine = ref.watch(engineClientProvider);
    final selectedId = ref.watch(selectedPlaylistIdProvider);
    final isWide = MediaQuery.of(context).size.width >= 720;

    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final playlists = engine.playlists;
        final effectiveId = (selectedId != null &&
                playlists.any((p) => p.id == selectedId))
            ? selectedId
            : (playlists.isNotEmpty ? playlists.first.id : null);

        if (effectiveId != null && _loadedPlaylistId != effectiveId) {
          _loadedPlaylistId = effectiveId;
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (mounted) {
              engine.loadPlaylistTracks(effectiveId);
            }
          });
        }

        final selectedPlaylist = playlists
            .where((p) => p.id == effectiveId)
            .firstOrNull;

        return Padding(
          padding: EdgeInsets.all(isWide ? 20 : 14),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Text(
                    '歌单',
                    style: Theme.of(context).textTheme.headlineSmall?.copyWith(
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                  const Spacer(),
                  if (engine.isYouTubeEnabled) ...[
                    OutlinedButton.icon(
                      onPressed: () => _showImportYouTubeDialog(context, engine),
                      icon: const Icon(Icons.smart_display_rounded),
                      label: const Text('导入 YouTube'),
                    ),
                    const SizedBox(width: 8),
                  ],
                  FilledButton.icon(
                    onPressed: () => _showCreatePlaylistDialog(context, engine),
                    icon: const Icon(Icons.add),
                    label: const Text('新建歌单'),
                  ),
                ],
              ),
              const SizedBox(height: 16),
              Expanded(
                child: playlists.isEmpty
                    ? const Center(child: Text('暂无歌单 — 点击右上角“新建歌单”创建'))
                    : isWide
                    ? Row(
                        children: [
                          SizedBox(
                            width: 280,
                            child: _PlaylistListPane(
                              playlists: playlists,
                              selectedId: effectiveId,
                              onSelect: (id) {
                                ref
                                    .read(selectedPlaylistIdProvider.notifier)
                                    .select(id);
                                engine.loadPlaylistTracks(id);
                              },
                              onDelete: (id) => engine.deletePlaylist(id),
                            ),
                          ),
                          const VerticalDivider(width: 24),
                          Expanded(
                            child: selectedPlaylist == null
                                ? const SizedBox.shrink()
                                : _PlaylistDetailPane(
                                    engine: engine,
                                    playlist: selectedPlaylist,
                                  ),
                          ),
                        ],
                      )
                    : Column(
                        children: [
                          SizedBox(
                            height: 170,
                            child: _PlaylistListPane(
                              playlists: playlists,
                              selectedId: effectiveId,
                              onSelect: (id) {
                                ref
                                    .read(selectedPlaylistIdProvider.notifier)
                                    .select(id);
                                engine.loadPlaylistTracks(id);
                              },
                              onDelete: (id) => engine.deletePlaylist(id),
                            ),
                          ),
                          const Divider(height: 16),
                          Expanded(
                            child: selectedPlaylist == null
                                ? const SizedBox.shrink()
                                : _PlaylistDetailPane(
                                    engine: engine,
                                    playlist: selectedPlaylist,
                                  ),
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

  Future<void> _showCreatePlaylistDialog(
    BuildContext context,
    OpenMusicEngineClient engine,
  ) async {
    final nameCtrl = TextEditingController();
    final descCtrl = TextEditingController();
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('新建歌单'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            TextField(
              controller: nameCtrl,
              decoration: const InputDecoration(labelText: '歌单名称'),
              autofocus: true,
            ),
            const SizedBox(height: 8),
            TextField(
              controller: descCtrl,
              decoration: const InputDecoration(labelText: '描述 (可选)'),
            ),
          ],
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            child: const Text('创建'),
          ),
        ],
      ),
    );
    if (ok == true && nameCtrl.text.trim().isNotEmpty) {
      final created = await engine.createPlaylist(
        nameCtrl.text.trim(),
        description: descCtrl.text.trim().isEmpty ? null : descCtrl.text.trim(),
      );
      ref.read(selectedPlaylistIdProvider.notifier).select(created.id);
    }
  }

  Future<void> _showImportYouTubeDialog(
    BuildContext context,
    OpenMusicEngineClient engine,
  ) async {
    final urlCtrl = TextEditingController();
    final nameCtrl = TextEditingController();
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('导入 YouTube 公开歌单'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            TextField(
              controller: urlCtrl,
              decoration: const InputDecoration(
                labelText: 'Playlist URL 或 ID',
                hintText: 'https://www.youtube.com/playlist?list=...',
              ),
            ),
            const SizedBox(height: 8),
            TextField(
              controller: nameCtrl,
              decoration: const InputDecoration(labelText: '自定义名称 (可选)'),
            ),
          ],
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            child: const Text('导入'),
          ),
        ],
      ),
    );
    if (ok == true && urlCtrl.text.trim().isNotEmpty) {
      try {
        final pl = await engine.importYouTubePlaylist(
          urlCtrl.text.trim(),
          name: nameCtrl.text.trim().isEmpty ? null : nameCtrl.text.trim(),
        );
        ref.read(selectedPlaylistIdProvider.notifier).select(pl.id);
      } catch (e) {
        if (context.mounted) {
          ScaffoldMessenger.of(context).showSnackBar(
            SnackBar(content: Text('YouTube 导入失败: $e')),
          );
        }
      }
    }
  }
}

class _PlaylistListPane extends StatelessWidget {
  const _PlaylistListPane({
    required this.playlists,
    required this.selectedId,
    required this.onSelect,
    required this.onDelete,
  });

  final List<MusicPlaylist> playlists;
  final String? selectedId;
  final ValueChanged<String> onSelect;
  final ValueChanged<String> onDelete;

  @override
  Widget build(BuildContext context) {
    return ListView.builder(
      itemCount: playlists.length,
      itemBuilder: (context, index) {
        final pl = playlists[index];
        final selected = pl.id == selectedId;
        return Card(
          color: selected
              ? Theme.of(context).colorScheme.primaryContainer.withValues(alpha: 0.3)
              : null,
          child: ListTile(
            selected: selected,
            leading: Icon(
              pl.externalId != null
                  ? Icons.smart_display_rounded
                  : Icons.queue_music_rounded,
            ),
            title: Text(pl.name, maxLines: 1, overflow: TextOverflow.ellipsis),
            subtitle: pl.description != null
                ? Text(
                    pl.description!,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  )
                : null,
            trailing: IconButton(
              tooltip: '删除歌单',
              icon: const Icon(Icons.delete_outline_rounded, size: 20),
              onPressed: () => onDelete(pl.id),
            ),
            onTap: () => onSelect(pl.id),
          ),
        );
      },
    );
  }
}

class _PlaylistDetailPane extends StatelessWidget {
  const _PlaylistDetailPane({
    required this.engine,
    required this.playlist,
  });

  final OpenMusicEngineClient engine;
  final MusicPlaylist playlist;

  @override
  Widget build(BuildContext context) {
    final tracks = engine.playlistTracks(playlist.id);
    final isYouTubePlaylist =
        playlist.externalId != null && playlist.externalId!.trim().isNotEmpty;
    final useYouTubeHandoff = isYouTubePlaylist &&
        engine.youtubePlaybackMode == YouTubePlaybackMode.handoffToYouTubeMusic;

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    playlist.name,
                    style: Theme.of(context).textTheme.titleLarge?.copyWith(
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                  if (playlist.description != null)
                    Text(
                      playlist.description!,
                      style: Theme.of(context).textTheme.bodySmall,
                    )
                  else if (useYouTubeHandoff)
                    Text(
                      '点击曲目或按钮将交由本机 YouTube Music 播放（使用你的 Premium，不报 403）',
                      style: Theme.of(context).textTheme.bodySmall,
                    ),
                ],
              ),
            ),
            if (!isYouTubePlaylist) ...[
              OutlinedButton.icon(
                onPressed: () => _showAddTrackDialog(context, engine, playlist),
                icon: const Icon(Icons.add),
                label: const Text('添加曲目'),
              ),
              const SizedBox(width: 8),
            ],
            if (useYouTubeHandoff)
              FilledButton.icon(
                onPressed: () async {
                  final res = await engine.openYouTubePlaylistInApp(playlist);
                  if (context.mounted) {
                    ScaffoldMessenger.of(context).showSnackBar(
                      SnackBar(content: Text(res.userNotice)),
                    );
                  }
                },
                icon: const Icon(Icons.open_in_new_rounded),
                label: const Text('在 YouTube Music 中播放'),
              )
            else
              FilledButton.icon(
                onPressed: tracks.isEmpty
                    ? null
                    : () => engine.playTrack(
                          tracks.first,
                          queue: tracks,
                          playlistExternalId: playlist.externalId,
                        ),
                icon: const Icon(Icons.play_arrow_rounded),
                label: const Text('播放全部'),
              ),
          ],
        ),
        const SizedBox(height: 12),
        const Divider(height: 1),
        Expanded(
          child: tracks.isEmpty
              ? const Center(child: Text('歌单内暂无曲目'))
              : ListView.separated(
                  itemCount: tracks.length,
                  separatorBuilder: (_, _) => const Divider(height: 1),
                  itemBuilder: (context, index) {
                    final track = tracks[index];
                    final isYtTrack =
                        isYouTubePlaylist || engine.isYouTubeTrack(track);
                    return ListTile(
                      leading: Text('${index + 1}'),
                      title: Text(track.title),
                      subtitle: Text(
                        isYtTrack &&
                                engine.youtubePlaybackMode ==
                                    YouTubePlaybackMode.handoffToYouTubeMusic
                            ? '${track.artist ?? "Unknown"} · 本机 YouTube Music'
                            : '${track.artist ?? "Unknown"} · ${track.audioQualityLabel}',
                      ),
                      trailing: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          if (isYtTrack)
                            IconButton(
                              tooltip: '在 YouTube Music 中打开',
                              icon: const Icon(Icons.open_in_new_rounded, size: 20),
                              onPressed: () async {
                                final res = await engine.openYouTubeTrackInApp(
                                  track,
                                  playlistExternalId: playlist.externalId,
                                );
                                if (context.mounted) {
                                  ScaffoldMessenger.of(context).showSnackBar(
                                    SnackBar(content: Text(res.userNotice)),
                                  );
                                }
                              },
                            ),
                          IconButton(
                            tooltip: '从歌单移除',
                            icon: const Icon(Icons.remove_circle_outline_rounded),
                            onPressed: () =>
                                engine.removeTrackFromPlaylist(playlist.id, index),
                          ),
                        ],
                      ),
                      onTap: () => engine.playTrack(
                        track,
                        queue: tracks,
                        playlistExternalId: playlist.externalId,
                      ),
                    );
                  },
                ),
        ),
      ],
    );
  }

  Future<void> _showAddTrackDialog(
    BuildContext context,
    OpenMusicEngineClient engine,
    MusicPlaylist playlist,
  ) async {
    final allTracks = engine.tracks;
    if (allTracks.isEmpty) {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(content: Text('曲库为空，请先扫描音源')),
      );
      return;
    }

    final chosen = await showDialog<MusicTrack>(
      context: context,
      builder: (ctx) => SimpleDialog(
        title: Text('向 “${playlist.name}” 添加曲目'),
        children: allTracks
            .take(50)
            .map(
              (t) => SimpleDialogOption(
                onPressed: () => Navigator.pop(ctx, t),
                child: Text('${t.title} — ${t.artist ?? "Unknown"}'),
              ),
            )
            .toList(),
      ),
    );
    if (chosen != null) {
      await engine.addTrackToPlaylist(playlist.id, chosen.id);
    }
  }
}
