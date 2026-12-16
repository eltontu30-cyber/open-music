import 'package:material_ui/material_ui.dart';

import '../models/music_models.dart';
import '../services/engine_client.dart';

class QueueDrawer extends StatelessWidget {
  const QueueDrawer({super.key, required this.engine});

  final OpenMusicEngineClient engine;

  @override
  Widget build(BuildContext context) {
    return Drawer(
      width: 360,
      child: SafeArea(
        child: ListenableBuilder(
          listenable: engine,
          builder: (context, _) {
            final queue = engine.playback.queue;
            final tracks = queue.tracks;

            return Column(
              children: [
                Padding(
                  padding: const EdgeInsets.fromLTRB(16, 16, 12, 8),
                  child: Row(
                    children: [
                      const Icon(Icons.queue_music_rounded),
                      const SizedBox(width: 8),
                      Expanded(
                        child: Text(
                          '播放队列 (${tracks.length})',
                          style: Theme.of(context).textTheme.titleMedium
                              ?.copyWith(fontWeight: FontWeight.w700),
                        ),
                      ),
                      IconButton(
                        tooltip: queue.shuffle ? '随机播放: 开' : '随机播放: 关',
                        icon: Icon(
                          Icons.shuffle_rounded,
                          color: queue.shuffle
                              ? Theme.of(context).colorScheme.primary
                              : null,
                        ),
                        onPressed: () =>
                            engine.setPlaybackMode(shuffle: !queue.shuffle),
                      ),
                      IconButton(
                        tooltip: '循环模式: ${queue.repeatMode.label}',
                        icon: Icon(
                          queue.repeatMode == QueueRepeatMode.one
                              ? Icons.repeat_one_rounded
                              : Icons.repeat_rounded,
                          color: queue.repeatMode != QueueRepeatMode.off
                              ? Theme.of(context).colorScheme.primary
                              : null,
                        ),
                        onPressed: () {
                          final next = switch (queue.repeatMode) {
                            QueueRepeatMode.off => QueueRepeatMode.all,
                            QueueRepeatMode.all => QueueRepeatMode.one,
                            QueueRepeatMode.one => QueueRepeatMode.off,
                          };
                          engine.setPlaybackMode(repeatMode: next);
                        },
                      ),
                    ],
                  ),
                ),
                const Divider(height: 1),
                Expanded(
                  child: tracks.isEmpty
                      ? const Center(
                          child: Padding(
                            padding: EdgeInsets.all(24),
                            child: Text('队列为空 — 点击任意曲目开始播放'),
                          ),
                        )
                      : ReorderableListView.builder(
                          buildDefaultDragHandles: false,
                          itemCount: tracks.length,
                          onReorderItem: engine.reorderQueue,
                          itemBuilder: (context, index) {
                            final track = tracks[index];
                            final isCurrent = queue.currentIndex == index;
                            return ListTile(
                              key: ValueKey('queue-${track.id}-$index'),
                              selected: isCurrent,
                              leading: ReorderableDragStartListener(
                                index: index,
                                child: Icon(
                                  isCurrent
                                      ? Icons.equalizer_rounded
                                      : Icons.drag_handle_rounded,
                                ),
                              ),
                              title: Text(
                                track.title,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                              ),
                              subtitle: Text(
                                '${track.artist ?? "Unknown"} · ${track.audioQualityLabel}',
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                              ),
                              trailing: IconButton(
                                tooltip: '从队列移除',
                                icon: const Icon(Icons.close_rounded, size: 18),
                                onPressed: () => engine.removeFromQueue(index),
                              ),
                              onTap: () => engine.jumpToQueueIndex(index),
                            );
                          },
                        ),
                ),
              ],
            );
          },
        ),
      ),
    );
  }
}
