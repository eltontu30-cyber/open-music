import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../models/music_models.dart';
import '../providers/app_providers.dart';
import '../services/engine_client.dart';
import '../theme/app_theme.dart';
import '../widgets/ag_components.dart';
import '../widgets/artwork_box.dart';
import 'detail_views.dart';

/// Opens the Antigravity-styled "新建歌单" dialog.
Future<MusicPlaylist?> showCreatePlaylistDialog(
  BuildContext context,
  OpenMusicEngineClient engine,
) async {
  final result = await showDialog<({String name, String? description})>(
    context: context,
    builder: (_) => const _CreatePlaylistDialog(),
  );
  if (result != null && result.name.isNotEmpty) {
    return engine.createPlaylist(
      result.name,
      description: result.description,
    );
  }
  return null;
}

class _CreatePlaylistDialog extends StatefulWidget {
  const _CreatePlaylistDialog();

  @override
  State<_CreatePlaylistDialog> createState() => _CreatePlaylistDialogState();
}

class _CreatePlaylistDialogState extends State<_CreatePlaylistDialog> {
  final _nameCtrl = TextEditingController();
  final _descCtrl = TextEditingController();

  @override
  void dispose() {
    _nameCtrl.dispose();
    _descCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('新建歌单'),
      content: SizedBox(
        width: 360,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            TextField(
              controller: _nameCtrl,
              decoration: const InputDecoration(labelText: '歌单名称'),
              autofocus: true,
            ),
            const SizedBox(height: 12),
            TextField(
              controller: _descCtrl,
              decoration: const InputDecoration(labelText: '描述 (可选)'),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('取消'),
        ),
        FilledButton(
          onPressed: () {
            final name = _nameCtrl.text.trim();
            final desc = _descCtrl.text.trim();
            Navigator.pop(
              context,
              (name: name, description: desc.isEmpty ? null : desc),
            );
          },
          child: const Text('创建'),
        ),
      ],
    );
  }
}

/// Opens the Antigravity-styled "编辑歌单" dialog to rename or update description.
Future<MusicPlaylist?> showEditPlaylistDialog(
  BuildContext context,
  OpenMusicEngineClient engine,
  MusicPlaylist playlist,
) async {
  final result = await showDialog<({String name, String? description})>(
    context: context,
    builder: (_) => _EditPlaylistDialog(playlist: playlist),
  );
  if (result != null && result.name.isNotEmpty) {
    final updated = await engine.updatePlaylist(
      playlist.id,
      name: result.name,
      description: result.description,
    );
    if (context.mounted) {
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(content: Text('已更新歌单「${updated.name}」')),
      );
    }
    return updated;
  }
  return null;
}

class _EditPlaylistDialog extends StatefulWidget {
  const _EditPlaylistDialog({required this.playlist});

  final MusicPlaylist playlist;

  @override
  State<_EditPlaylistDialog> createState() => _EditPlaylistDialogState();
}

class _EditPlaylistDialogState extends State<_EditPlaylistDialog> {
  late final TextEditingController _nameCtrl;
  late final TextEditingController _descCtrl;

  @override
  void initState() {
    super.initState();
    _nameCtrl = TextEditingController(text: widget.playlist.name);
    _descCtrl = TextEditingController(text: widget.playlist.description ?? '');
  }

  @override
  void dispose() {
    _nameCtrl.dispose();
    _descCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('编辑歌单'),
      content: SizedBox(
        width: 360,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            TextField(
              key: const Key('edit_playlist_name_field'),
              controller: _nameCtrl,
              decoration: const InputDecoration(labelText: '歌单名称'),
              autofocus: true,
            ),
            const SizedBox(height: 12),
            TextField(
              key: const Key('edit_playlist_desc_field'),
              controller: _descCtrl,
              decoration: const InputDecoration(labelText: '描述 (可选)'),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('取消'),
        ),
        FilledButton(
          key: const Key('edit_playlist_save_button'),
          onPressed: () {
            final name = _nameCtrl.text.trim();
            if (name.isEmpty) return;
            final desc = _descCtrl.text.trim();
            Navigator.pop(
              context,
              (name: name, description: desc.isEmpty ? null : desc),
            );
          },
          child: const Text('保存'),
        ),
      ],
    );
  }
}

/// Opens the Antigravity-styled "导入 YouTube 公开歌单" dialog.
Future<MusicPlaylist?> showImportYouTubePlaylistDialog(
  BuildContext context,
  OpenMusicEngineClient engine,
) async {
  final result = await showDialog<({String urlOrId, String? name})>(
    context: context,
    builder: (_) => const _ImportYouTubePlaylistDialog(),
  );
  if (result != null && result.urlOrId.isNotEmpty) {
    try {
      return await engine.importYouTubePlaylist(
        result.urlOrId,
        name: result.name,
      );
    } catch (e) {
      if (context.mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text('YouTube 导入失败: $e')),
        );
      }
    }
  }
  return null;
}

class _ImportYouTubePlaylistDialog extends StatefulWidget {
  const _ImportYouTubePlaylistDialog();

  @override
  State<_ImportYouTubePlaylistDialog> createState() =>
      _ImportYouTubePlaylistDialogState();
}

class _ImportYouTubePlaylistDialogState
    extends State<_ImportYouTubePlaylistDialog> {
  final _urlCtrl = TextEditingController();
  final _nameCtrl = TextEditingController();

  @override
  void dispose() {
    _urlCtrl.dispose();
    _nameCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('导入 YouTube 公开歌单'),
      content: SizedBox(
        width: 380,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            TextField(
              controller: _urlCtrl,
              decoration: const InputDecoration(
                labelText: 'Playlist URL 或 ID',
                hintText: 'https://www.youtube.com/playlist?list=...',
              ),
              autofocus: true,
            ),
            const SizedBox(height: 12),
            TextField(
              controller: _nameCtrl,
              decoration: const InputDecoration(labelText: '自定义名称 (可选)'),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('取消'),
        ),
        FilledButton(
          onPressed: () {
            final url = _urlCtrl.text.trim();
            final name = _nameCtrl.text.trim();
            Navigator.pop(
              context,
              (urlOrId: url, name: name.isEmpty ? null : name),
            );
          },
          child: const Text('导入'),
        ),
      ],
    );
  }
}

/// Opens a multi-select bottom sheet letting the user pick one or more tracks
/// (or select all / filtered tracks) from the library to batch-add to [playlist].
Future<void> showAddTrackToPlaylistPicker(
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

  await engine.loadPlaylistTracks(playlist.id);
  if (!context.mounted) return;

  final addedCount = await showModalBottomSheet<int>(
    context: context,
    useRootNavigator: true,
    backgroundColor: Colors.transparent,
    isScrollControlled: true,
    builder: (ctx) => _AddTracksToPlaylistSheet(
      engine: engine,
      playlist: playlist,
    ),
  );
  if (addedCount != null && addedCount > 0 && context.mounted) {
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(content: Text('已添加 $addedCount 首曲目到「${playlist.name}」')),
    );
  }
}

class _AddTracksToPlaylistSheet extends StatefulWidget {
  const _AddTracksToPlaylistSheet({
    required this.engine,
    required this.playlist,
  });

  final OpenMusicEngineClient engine;
  final MusicPlaylist playlist;

  @override
  State<_AddTracksToPlaylistSheet> createState() =>
      _AddTracksToPlaylistSheetState();
}

class _AddTracksToPlaylistSheetState extends State<_AddTracksToPlaylistSheet> {
  final TextEditingController _searchCtrl = TextEditingController();
  final Set<String> _selectedIds = <String>{};
  String _filterQuery = '';
  bool _submitting = false;

  @override
  void dispose() {
    _searchCtrl.dispose();
    super.dispose();
  }

  void _toggleTrack(String trackId) {
    if (_submitting) return;
    setState(() {
      if (!_selectedIds.remove(trackId)) {
        _selectedIds.add(trackId);
      }
    });
  }

  void _toggleSelectAllFiltered(List<MusicTrack> selectableFiltered) {
    if (_submitting || selectableFiltered.isEmpty) return;
    final allSelected =
        selectableFiltered.every((t) => _selectedIds.contains(t.id));
    setState(() {
      if (allSelected) {
        for (final t in selectableFiltered) {
          _selectedIds.remove(t.id);
        }
      } else {
        for (final t in selectableFiltered) {
          _selectedIds.add(t.id);
        }
      }
    });
  }

  Future<void> _confirmAdd() async {
    if (_submitting || _selectedIds.isEmpty) return;
    setState(() => _submitting = true);
    try {
      final added = await widget.engine.addTracksToPlaylist(
        widget.playlist.id,
        _selectedIds.toList(),
      );
      if (mounted) {
        Navigator.pop(context, added);
      }
    } catch (e) {
      if (mounted) {
        setState(() => _submitting = false);
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text('添加失败：$e')),
        );
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final engine = widget.engine;
    final allTracks = engine.tracks;
    final existingIds =
        engine.playlistTracks(widget.playlist.id).map((t) => t.id).toSet();

    // Ensure no already-existing track stays selected.
    _selectedIds.removeWhere(existingIds.contains);

    final q = _filterQuery.trim().toLowerCase();
    final filtered = q.isEmpty
        ? allTracks
        : allTracks.where((t) {
            return t.title.toLowerCase().contains(q) ||
                (t.artist?.toLowerCase().contains(q) ?? false) ||
                (t.album?.toLowerCase().contains(q) ?? false);
          }).toList();

    final selectableAllCount =
        allTracks.where((t) => !existingIds.contains(t.id)).length;
    final selectableFiltered =
        filtered.where((t) => !existingIds.contains(t.id)).toList();
    final selectedInFiltered =
        selectableFiltered.where((t) => _selectedIds.contains(t.id)).length;
    final allFilteredSelected = selectableFiltered.isNotEmpty &&
        selectedInFiltered == selectableFiltered.length;
    final someFilteredSelected =
        selectedInFiltered > 0 && !allFilteredSelected;

    final subtitle = selectableAllCount == 0
        ? '「${widget.playlist.name}」已包含曲库全部曲目'
        : '添加到「${widget.playlist.name}」· 可选 $selectableAllCount 首'
            '${_selectedIds.isNotEmpty ? " · 已选 ${_selectedIds.length} 首" : ""}';

    final selectAllLabel = q.isEmpty
        ? (allFilteredSelected
            ? '取消全选'
            : '全选 ($selectableAllCount)')
        : (allFilteredSelected
            ? '取消当前筛选'
            : '全选当前筛选 (${selectableFiltered.length})');

    return Padding(
      padding: EdgeInsets.only(
        bottom: MediaQuery.of(context).viewInsets.bottom,
      ),
      child: FractionallySizedBox(
        heightFactor: 0.82,
        child: AgBottomSheetShell(
          title: '添加曲目',
          subtitle: subtitle,
          trailing: IconButton(
            tooltip: '关闭',
            icon: const Icon(Icons.close_rounded, size: 20),
            onPressed: _submitting ? null : () => Navigator.pop(context),
          ),
          child: Column(
            children: [
              // Filter Search Field
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 10, 16, 6),
                child: TextField(
                  key: const Key('playlist_picker_search_field'),
                  controller: _searchCtrl,
                  onChanged: (val) => setState(() => _filterQuery = val),
                  style: const TextStyle(
                    fontSize: 13.5,
                    color: AppColors.textPrimary,
                  ),
                  decoration: InputDecoration(
                    prefixIcon: const Icon(
                      Icons.search_rounded,
                      size: 18,
                      color: AppColors.textTertiary,
                    ),
                    suffixIcon: _filterQuery.isEmpty
                        ? null
                        : IconButton(
                            tooltip: '清除筛选',
                            icon: const Icon(Icons.close_rounded, size: 17),
                            onPressed: () {
                              _searchCtrl.clear();
                              setState(() => _filterQuery = '');
                            },
                          ),
                    hintText: '筛选歌曲、歌手或专辑...',
                  ),
                ),
              ),

              // Multi-Select & Select-All Action Bar
              Padding(
                padding: const EdgeInsets.fromLTRB(12, 2, 16, 6),
                child: Row(
                  children: [
                    InkWell(
                      key: const Key('playlist_picker_select_all'),
                      onTap: selectableFiltered.isEmpty || _submitting
                          ? null
                          : () => _toggleSelectAllFiltered(selectableFiltered),
                      borderRadius: BorderRadius.circular(AppRadii.sm),
                      child: Padding(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 6,
                          vertical: 6,
                        ),
                        child: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            AgSelectionCheck(
                              selected: allFilteredSelected,
                              indeterminate: someFilteredSelected,
                              disabled: selectableFiltered.isEmpty,
                              size: 20,
                            ),
                            const SizedBox(width: 8),
                            Text(
                              selectAllLabel,
                              style: TextStyle(
                                fontSize: 13,
                                fontWeight: FontWeight.w600,
                                color: selectableFiltered.isEmpty
                                    ? AppColors.textTertiary
                                    : AppColors.textPrimary,
                                fontFeatures: AppTheme.tabularFigures,
                              ),
                            ),
                          ],
                        ),
                      ),
                    ),
                    const Spacer(),
                    if (_selectedIds.isNotEmpty) ...[
                      TextButton(
                        key: const Key('playlist_picker_clear_selection'),
                        style: TextButton.styleFrom(
                          visualDensity: VisualDensity.compact,
                          padding: const EdgeInsets.symmetric(horizontal: 10),
                        ),
                        onPressed: _submitting
                            ? null
                            : () => setState(_selectedIds.clear),
                        child: const Text(
                          '清空',
                          style: TextStyle(fontSize: 12.5),
                        ),
                      ),
                      const SizedBox(width: 4),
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
                    ] else if (existingIds.isNotEmpty)
                      Text(
                        '已有 ${existingIds.length} 首',
                        style: const TextStyle(
                          fontSize: 12,
                          color: AppColors.textTertiary,
                          fontFeatures: AppTheme.tabularFigures,
                        ),
                      ),
                  ],
                ),
              ),
              const Divider(height: 1),

              // Track List
              Expanded(
                child: filtered.isEmpty
                    ? const Center(
                        child: Text(
                          '无匹配曲目',
                          style: TextStyle(color: AppColors.textSecondary),
                        ),
                      )
                    : ListView.separated(
                        itemCount: filtered.length,
                        separatorBuilder: (_, _) =>
                            const Divider(height: 1, indent: 56),
                        itemBuilder: (_, index) {
                          final t = filtered[index];
                          final alreadyInPlaylist = existingIds.contains(t.id);
                          final isSelected =
                              !alreadyInPlaylist && _selectedIds.contains(t.id);

                          return Material(
                            color: isSelected
                                ? AppColors.accentSoft
                                : Colors.transparent,
                            child: InkWell(
                              onTap: alreadyInPlaylist || _submitting
                                  ? null
                                  : () => _toggleTrack(t.id),
                              child: Opacity(
                                opacity: alreadyInPlaylist ? 0.52 : 1.0,
                                child: Padding(
                                  padding: const EdgeInsets.symmetric(
                                    horizontal: 16,
                                    vertical: 9,
                                  ),
                                  child: Row(
                                    children: [
                                      AgSelectionCheck(
                                        selected: isSelected,
                                        disabled: alreadyInPlaylist,
                                      ),
                                      const SizedBox(width: 12),
                                      ArtworkBox(
                                        artworkPath: engine.artworkPathForHash(
                                          t.artworkHash,
                                        ),
                                        seed: t.album ?? t.title,
                                        size: 40,
                                        borderRadius: AppRadii.sm,
                                        isYouTube: engine.isYouTubeTrack(t),
                                      ),
                                      const SizedBox(width: 12),
                                      Expanded(
                                        child: Column(
                                          crossAxisAlignment:
                                              CrossAxisAlignment.start,
                                          mainAxisSize: MainAxisSize.min,
                                          children: [
                                            Text(
                                              t.title,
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
                                              '${t.artist ?? "未知歌手"} · ${t.compactQualityLabel}',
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
                                      if (alreadyInPlaylist) ...[
                                        const SizedBox(width: 8),
                                        Container(
                                          padding: const EdgeInsets.symmetric(
                                            horizontal: 8,
                                            vertical: 3,
                                          ),
                                          decoration: BoxDecoration(
                                            color: AppColors.surfaceElevated,
                                            borderRadius: BorderRadius.circular(
                                              AppRadii.pill,
                                            ),
                                            border: Border.all(
                                              color: AppColors.borderSubtle,
                                            ),
                                          ),
                                          child: const Text(
                                            '已在歌单',
                                            style: TextStyle(
                                              fontSize: 10.5,
                                              fontWeight: FontWeight.w500,
                                              color: AppColors.textTertiary,
                                            ),
                                          ),
                                        ),
                                      ],
                                    ],
                                  ),
                                ),
                              ),
                            ),
                          );
                        },
                      ),
              ),

              // Sticky Bottom Confirmation Bar
              Container(
                decoration: const BoxDecoration(
                  color: AppColors.surfaceElevated,
                  border: Border(
                    top: BorderSide(color: AppColors.borderSubtle),
                  ),
                ),
                padding: const EdgeInsets.fromLTRB(16, 10, 16, 12),
                child: SizedBox(
                  width: double.infinity,
                  child: FilledButton(
                    key: const Key('playlist_picker_confirm_button'),
                    onPressed: _selectedIds.isEmpty || _submitting
                        ? null
                        : _confirmAdd,
                    child: _submitting
                        ? const SizedBox(
                            width: 18,
                            height: 18,
                            child: CircularProgressIndicator(
                              strokeWidth: 2,
                              color: AppColors.pillPrimaryFg,
                            ),
                          )
                        : Text(
                            _selectedIds.isEmpty
                                ? '请选择要添加的曲目'
                                : '确认添加 (${_selectedIds.length} 首)',
                            style: const TextStyle(
                              fontWeight: FontWeight.w600,
                              fontFeatures: AppTheme.tabularFigures,
                            ),
                          ),
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Standalone route wrapper (`/playlists`) delegating to [PlaylistsTabSection].
class PlaylistsView extends ConsumerWidget {
  const PlaylistsView({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final topInset = MediaQuery.paddingOf(context).top;
    return Scaffold(
      backgroundColor: AppColors.canvas,
      body: AgTopSafeScrollFrame(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Padding(
              padding: EdgeInsets.fromLTRB(8, topInset + 8, 16, 4),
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
                        context.go('/library');
                      }
                    },
                  ),
                  const Text(
                    '歌单',
                    style: TextStyle(
                      fontSize: 23,
                      fontWeight: FontWeight.w700,
                      letterSpacing: -0.45,
                      color: AppColors.textPrimary,
                    ),
                  ),
                ],
              ),
            ),
            const Expanded(child: PlaylistsTabSection()),
          ],
        ),
      ),
    );
  }
}

/// Reusable Playlists management section embedded inside [LibraryView] (`歌单` pill).
///
/// - On mobile/compact (`< 920px`): clean full-width playlist list pushing into
///   [PlaylistDetailPage] (`/playlist/:id`) to avoid vertical split crowding.
/// - On wide desktop (`>= 920px`): sleek master-detail split with inline detail pane.
class PlaylistsTabSection extends ConsumerStatefulWidget {
  const PlaylistsTabSection({super.key, this.searchQuery = ''});

  final String searchQuery;

  @override
  ConsumerState<PlaylistsTabSection> createState() =>
      _PlaylistsTabSectionState();
}

class _PlaylistsTabSectionState extends ConsumerState<PlaylistsTabSection> {
  String? _loadedPlaylistId;

  @override
  Widget build(BuildContext context) {
    final engine = ref.watch(engineClientProvider);
    final selectedId = ref.watch(selectedPlaylistIdProvider);
    final isMasterDetail = MediaQuery.of(context).size.width >= 920;

    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final q = widget.searchQuery.trim().toLowerCase();
        final playlists = q.isEmpty
            ? engine.playlists
            : engine.playlists
                .where(
                  (p) =>
                      p.name.toLowerCase().contains(q) ||
                      (p.description?.toLowerCase().contains(q) ?? false),
                )
                .toList();

        final effectiveId = (selectedId != null &&
                playlists.any((p) => p.id == selectedId))
            ? selectedId
            : (playlists.isNotEmpty ? playlists.first.id : null);

        if (isMasterDetail &&
            effectiveId != null &&
            _loadedPlaylistId != effectiveId) {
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

        return Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            // Compact action strip
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 4, 16, 10),
              child: Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  FilledButton.icon(
                    onPressed: () async {
                      final created =
                          await showCreatePlaylistDialog(context, engine);
                      if (created != null) {
                        ref
                            .read(selectedPlaylistIdProvider.notifier)
                            .select(created.id);
                      }
                    },
                    icon: const Icon(Icons.add_rounded, size: 17),
                    label: const Text('新建歌单'),
                  ),
                  if (engine.isYouTubeEnabled)
                    OutlinedButton.icon(
                      onPressed: () async {
                        final imported = await showImportYouTubePlaylistDialog(
                          context,
                          engine,
                        );
                        if (imported != null) {
                          ref
                              .read(selectedPlaylistIdProvider.notifier)
                              .select(imported.id);
                        }
                      },
                      icon: const Icon(Icons.smart_display_rounded, size: 17),
                      label: const Text('导入 YouTube'),
                    ),
                ],
              ),
            ),
            Expanded(
              child: playlists.isEmpty
                  ? AgEmptyState(
                      icon: Icons.queue_music_rounded,
                      title: q.isEmpty ? '暂无歌单' : '未找到匹配的歌单',
                      message: q.isEmpty
                          ? '点击上方“新建歌单”创建你的无损收藏，或导入公开的 YouTube 歌单。'
                          : '尝试更换关键词，或清空搜索框。',
                    )
                  : isMasterDetail
                      ? Row(
                          children: [
                            SizedBox(
                              width: 310,
                              child: _PlaylistList(
                                engine: engine,
                                playlists: playlists,
                                selectedId: effectiveId,
                                isMasterDetail: true,
                                onSelect: (pl) {
                                  ref
                                      .read(selectedPlaylistIdProvider.notifier)
                                      .select(pl.id);
                                  engine.loadPlaylistTracks(pl.id);
                                },
                              ),
                            ),
                            const VerticalDivider(width: 1),
                            Expanded(
                              child: selectedPlaylist == null
                                  ? const SizedBox.shrink()
                                  : PlaylistDetailBody(
                                      engine: engine,
                                      playlist: selectedPlaylist,
                                      embedded: true,
                                    ),
                            ),
                          ],
                        )
                      : _PlaylistList(
                          engine: engine,
                          playlists: playlists,
                          selectedId: null,
                          isMasterDetail: false,
                          onSelect: (pl) {
                            ref
                                .read(selectedPlaylistIdProvider.notifier)
                                .select(pl.id);
                            engine.loadPlaylistTracks(pl.id);
                            context.push(
                              '/playlist/${Uri.encodeComponent(pl.id)}',
                            );
                          },
                        ),
            ),
          ],
        );
      },
    );
  }
}

class _PlaylistList extends StatelessWidget {
  const _PlaylistList({
    required this.engine,
    required this.playlists,
    required this.selectedId,
    required this.isMasterDetail,
    required this.onSelect,
  });

  final OpenMusicEngineClient engine;
  final List<MusicPlaylist> playlists;
  final String? selectedId;
  final bool isMasterDetail;
  final ValueChanged<MusicPlaylist> onSelect;

  @override
  Widget build(BuildContext context) {
    return ListView.separated(
      padding: const EdgeInsets.fromLTRB(16, 2, 16, 24),
      itemCount: playlists.length,
      separatorBuilder: (_, _) => const SizedBox(height: 10),
      itemBuilder: (context, index) {
        final pl = playlists[index];
        final isYt =
            pl.externalId != null && pl.externalId!.trim().isNotEmpty;
        final isSelected = isMasterDetail && pl.id == selectedId;
        final cachedTracks = engine.playlistTracks(pl.id);
        final subtitle = pl.description ??
            (isYt ? 'YouTube 歌单 · 本机 YouTube Music 接力' : '本地无损歌单');

        return Material(
          color: isSelected ? AppColors.surfaceElevated : AppColors.surface,
          shape: RoundedRectangleBorder(
            borderRadius: BorderRadius.circular(AppRadii.lg),
            side: BorderSide(
              color: isSelected
                  ? AppColors.accent.withValues(alpha: 0.45)
                  : AppColors.borderSubtle,
            ),
          ),
          clipBehavior: Clip.antiAlias,
          child: InkWell(
            onTap: () => onSelect(pl),
            child: Padding(
              padding: const EdgeInsets.all(12),
              child: Row(
                children: [
                  ArtworkBox(
                    artworkPath: engine.artworkPathForHash(pl.artworkHash),
                    seed: pl.name,
                    size: 52,
                    borderRadius: AppRadii.md,
                    icon: isYt
                        ? Icons.smart_display_rounded
                        : Icons.queue_music_rounded,
                    isYouTube: isYt,
                  ),
                  const SizedBox(width: 12),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        Row(
                          children: [
                            Flexible(
                              child: Text(
                                pl.name,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: const TextStyle(
                                  fontSize: 14.5,
                                  fontWeight: FontWeight.w600,
                                  color: AppColors.textPrimary,
                                ),
                              ),
                            ),
                            if (isYt) ...[
                              const SizedBox(width: 6),
                              Container(
                                padding: const EdgeInsets.symmetric(
                                  horizontal: 6,
                                  vertical: 2,
                                ),
                                decoration: BoxDecoration(
                                  color: AppColors.youtubeSurface,
                                  borderRadius: BorderRadius.circular(5),
                                ),
                                child: const Text(
                                  'YT Music',
                                  style: TextStyle(
                                    fontSize: 10,
                                    fontWeight: FontWeight.w600,
                                    color: AppColors.youtubeTint,
                                  ),
                                ),
                              ),
                            ],
                          ],
                        ),
                        const SizedBox(height: 3),
                        Text(
                          cachedTracks.isNotEmpty
                              ? '${cachedTracks.length} 首 · $subtitle'
                              : subtitle,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: const TextStyle(
                            fontSize: 12,
                            color: AppColors.textSecondary,
                            fontFeatures: AppTheme.tabularFigures,
                          ),
                        ),
                      ],
                    ),
                  ),
                  IconButton(
                    tooltip: '编辑歌单',
                    visualDensity: VisualDensity.compact,
                    icon: const Icon(
                      Icons.edit_outlined,
                      size: 18,
                      color: AppColors.textTertiary,
                    ),
                    onPressed: () =>
                        showEditPlaylistDialog(context, engine, pl),
                  ),
                  IconButton(
                    tooltip: '删除歌单',
                    visualDensity: VisualDensity.compact,
                    icon: const Icon(
                      Icons.delete_outline_rounded,
                      size: 19,
                      color: AppColors.textTertiary,
                    ),
                    onPressed: () async {
                      final confirmed = await showConfirmDeleteDialog(
                        context,
                        title: '删除歌单',
                        message: '确定要删除歌单「${pl.name}」吗？这不会删除原始音频文件，但歌单列表无法恢复。',
                      );
                      if (confirmed) {
                        await engine.deletePlaylist(pl.id);
                      }
                    },
                  ),
                  if (!isMasterDetail)
                    const Icon(
                      Icons.chevron_right_rounded,
                      size: 18,
                      color: AppColors.textTertiary,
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
