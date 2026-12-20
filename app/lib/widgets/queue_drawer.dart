import 'package:material_ui/material_ui.dart';

import '../models/music_models.dart';
import '../services/engine_client.dart';
import '../theme/app_theme.dart';
import 'ag_components.dart';
import 'artwork_box.dart';

/// Opens the YouTube Music-style pull-up "接下来播放" queue bottom sheet.
Future<void> showQueueBottomSheet(
  BuildContext context,
  OpenMusicEngineClient engine,
) {
  return showModalBottomSheet<void>(
    context: context,
    useRootNavigator: true,
    backgroundColor: Colors.transparent,
    isScrollControlled: true,
    builder: (ctx) => FractionallySizedBox(
      heightFactor: 0.74,
      child: Container(
        decoration: const BoxDecoration(
          color: AppColors.surface,
          borderRadius: BorderRadius.vertical(
            top: Radius.circular(AppRadii.sheet),
          ),
          border: Border(
            top: BorderSide(color: AppColors.borderStrong),
          ),
        ),
        child: SafeArea(
          top: false,
          child: Column(
            children: [
              const SizedBox(height: 10),
              Container(
                width: 36,
                height: 4,
                decoration: BoxDecoration(
                  color: Colors.white.withValues(alpha: 0.2),
                  borderRadius: BorderRadius.circular(2),
                ),
              ),
              Expanded(
                child: QueuePanelContent(
                  engine: engine,
                  onClose: () => Navigator.pop(ctx),
                ),
              ),
            ],
          ),
        ),
      ),
    ),
  );
}

/// Desktop / Scaffold side drawer wrapper reusing [QueuePanelContent].
class QueueDrawer extends StatelessWidget {
  const QueueDrawer({super.key, required this.engine});

  final OpenMusicEngineClient engine;

  @override
  Widget build(BuildContext context) {
    return Drawer(
      width: 360,
      backgroundColor: AppColors.surface,
      shape: const RoundedRectangleBorder(
        borderRadius: BorderRadius.zero,
        side: BorderSide(color: AppColors.borderSubtle),
      ),
      child: SafeArea(
        child: QueuePanelContent(engine: engine),
      ),
    );
  }
}

/// Shared Antigravity-styled "接下来播放" queue view with drag-to-reorder.
class QueuePanelContent extends StatelessWidget {
  const QueuePanelContent({
    super.key,
    required this.engine,
    this.onClose,
  });

  final OpenMusicEngineClient engine;
  final VoidCallback? onClose;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final queue = engine.playback.queue;
        final tracks = queue.tracks;
        final isPlaying = engine.playback.state == PlaybackState.playing;

        return Column(
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(18, 12, 12, 12),
              child: Row(
                children: [
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          '播放队列 (${tracks.length})',
                          style: const TextStyle(
                            fontSize: 16.5,
                            fontWeight: FontWeight.w700,
                            letterSpacing: -0.3,
                            color: AppColors.textPrimary,
                            fontFeatures: AppTheme.tabularFigures,
                          ),
                        ),
                        const SizedBox(height: 2),
                        const Text(
                          '接下来播放 · 长按左侧手柄拖拽排序',
                          style: TextStyle(
                            fontSize: 11.5,
                            color: AppColors.textTertiary,
                          ),
                        ),
                      ],
                    ),
                  ),
                  _ModeIconButton(
                    tooltip: queue.shuffle ? '随机播放: 开' : '随机播放: 关',
                    active: queue.shuffle,
                    icon: Icons.shuffle_rounded,
                    onPressed: () =>
                        engine.setPlaybackMode(shuffle: !queue.shuffle),
                  ),
                  const SizedBox(width: 6),
                  _ModeIconButton(
                    tooltip: '循环模式: ${queue.repeatMode.label}',
                    active: queue.repeatMode != QueueRepeatMode.off,
                    icon: queue.repeatMode == QueueRepeatMode.one
                        ? Icons.repeat_one_rounded
                        : Icons.repeat_rounded,
                    onPressed: () {
                      final next = switch (queue.repeatMode) {
                        QueueRepeatMode.off => QueueRepeatMode.all,
                        QueueRepeatMode.all => QueueRepeatMode.one,
                        QueueRepeatMode.one => QueueRepeatMode.off,
                      };
                      engine.setPlaybackMode(repeatMode: next);
                    },
                  ),
                  if (tracks.isNotEmpty) ...[
                    const SizedBox(width: 6),
                    _ModeIconButton(
                      tooltip: '清空队列',
                      active: false,
                      icon: Icons.delete_sweep_rounded,
                      onPressed: engine.clearQueue,
                    ),
                  ],
                  if (onClose != null) ...[
                    const SizedBox(width: 6),
                    _ModeIconButton(
                      tooltip: '关闭队列',
                      active: false,
                      icon: Icons.close_rounded,
                      onPressed: onClose!,
                    ),
                  ],
                ],
              ),
            ),
            const Divider(height: 1),
            Expanded(
              child: tracks.isEmpty
                  ? const AgEmptyState(
                      icon: Icons.queue_music_rounded,
                      title: '队列为空',
                      message: '在首页或曲库点击任意歌曲即可开始无损串流播放。',
                    )
                  : ReorderableListView.builder(
                      buildDefaultDragHandles: false,
                      padding: const EdgeInsets.symmetric(vertical: 6),
                      itemCount: tracks.length,
                      onReorderItem: engine.reorderQueue,
                      itemBuilder: (context, index) {
                        final track = tracks[index];
                        final isCurrent = queue.currentIndex == index;
                        final isYt = engine.isYouTubeTrack(track);
                        final artPath =
                            engine.artworkPathForHash(track.artworkHash);

                        return Material(
                          key: ValueKey('queue-${track.id}-$index'),
                          color: isCurrent
                              ? AppColors.accentSoft
                              : Colors.transparent,
                          child: InkWell(
                            onTap: () => engine.jumpToQueueIndex(index),
                            child: Padding(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 14,
                                vertical: 9,
                              ),
                              child: Row(
                                children: [
                                  ReorderableDragStartListener(
                                    index: index,
                                    child: Padding(
                                      padding: const EdgeInsets.only(right: 10),
                                      child: Icon(
                                        Icons.drag_handle_rounded,
                                        size: 18,
                                        color: isCurrent
                                            ? AppColors.accent
                                            : AppColors.textTertiary,
                                      ),
                                    ),
                                  ),
                                  ArtworkBox(
                                    artworkPath: artPath,
                                    seed: track.album ?? track.title,
                                    size: 42,
                                    borderRadius: AppRadii.sm,
                                    isPlaying: isCurrent && isPlaying,
                                    isYouTube: isYt,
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
                                            color: isCurrent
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
                                            fontSize: 11.5,
                                            color: AppColors.textSecondary,
                                            fontFeatures:
                                                AppTheme.tabularFigures,
                                          ),
                                        ),
                                      ],
                                    ),
                                  ),
                                  IconButton(
                                    tooltip: '从队列移除',
                                    visualDensity: VisualDensity.compact,
                                    icon: const Icon(
                                      Icons.close_rounded,
                                      size: 17,
                                      color: AppColors.textTertiary,
                                    ),
                                    onPressed: () =>
                                        engine.removeFromQueue(index),
                                  ),
                                ],
                              ),
                            ),
                          ),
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

class _ModeIconButton extends StatelessWidget {
  const _ModeIconButton({
    required this.tooltip,
    required this.active,
    required this.icon,
    required this.onPressed,
  });

  final String tooltip;
  final bool active;
  final IconData icon;
  final VoidCallback onPressed;

  @override
  Widget build(BuildContext context) {
    return Tooltip(
      message: tooltip,
      child: Material(
        color: active ? AppColors.accentSoft : AppColors.surfaceElevated,
        shape: CircleBorder(
          side: BorderSide(
            color: active
                ? AppColors.accent.withValues(alpha: 0.4)
                : AppColors.borderSubtle,
          ),
        ),
        child: InkWell(
          onTap: onPressed,
          customBorder: const CircleBorder(),
          child: SizedBox(
            width: 34,
            height: 34,
            child: Icon(
              icon,
              size: 17,
              color: active ? AppColors.accent : AppColors.textSecondary,
            ),
          ),
        ),
      ),
    );
  }
}
