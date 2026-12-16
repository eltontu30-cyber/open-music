import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../models/music_models.dart';
import '../providers/app_providers.dart';
import '../widgets/artwork_box.dart';
import '../widgets/queue_drawer.dart';

class NowPlayingPage extends ConsumerWidget {
  const NowPlayingPage({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final engine = ref.watch(engineClientProvider);
    final isWide = MediaQuery.of(context).size.width >= 720;

    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final snap = engine.playback;
        final track = snap.currentTrack;
        final isPlaying = snap.state == PlaybackState.playing;
        final maxMs = (snap.durationMs > 0 ? snap.durationMs : 1).toDouble();
        final curMs = snap.positionMs.clamp(0, maxMs.toInt()).toDouble();
        final artPath = engine.artworkPathForHash(track?.artworkHash);

        return Scaffold(
          appBar: AppBar(
            leading: IconButton(
              tooltip: '返回',
              icon: const Icon(Icons.keyboard_arrow_down_rounded),
              onPressed: () {
                if (context.canPop()) {
                  context.pop();
                } else {
                  context.go('/library');
                }
              },
            ),
            title: const Text('正在播放'),
            actions: [
              Builder(
                builder: (ctx) => IconButton(
                  tooltip: '播放队列',
                  icon: const Icon(Icons.queue_music_rounded),
                  onPressed: () => Scaffold.of(ctx).openEndDrawer(),
                ),
              ),
            ],
          ),
          endDrawer: QueueDrawer(engine: engine),
          body: SafeArea(
            child: LayoutBuilder(
              builder: (context, constraints) => SingleChildScrollView(
                child: ConstrainedBox(
                  constraints: BoxConstraints(minHeight: constraints.maxHeight),
                  child: Center(
                    child: ConstrainedBox(
                      constraints: const BoxConstraints(maxWidth: 680),
                      child: Padding(
                        padding: EdgeInsets.all(isWide ? 24 : 16),
                        child: Column(
                          mainAxisAlignment: MainAxisAlignment.center,
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            ArtworkBox(
                              artworkPath: artPath,
                              size: isWide ? 200 : 180,
                              borderRadius: 20,
                              icon: Icons.album_rounded,
                            ),
                            const SizedBox(height: 20),
                      Text(
                        track?.title ?? '未在播放',
                        textAlign: TextAlign.center,
                        style: Theme.of(context).textTheme.headlineSmall
                            ?.copyWith(fontWeight: FontWeight.w700),
                      ),
                      const SizedBox(height: 6),
                      Text(
                        track == null
                            ? '从曲库或歌单选择曲目开始无损串流'
                            : '${track.artist ?? "Unknown Artist"} · ${track.album ?? "Single"}',
                        textAlign: TextAlign.center,
                        style: Theme.of(context).textTheme.bodyMedium,
                      ),
                      const SizedBox(height: 12),
                      if (track != null)
                        Wrap(
                          spacing: 8,
                          runSpacing: 6,
                          alignment: WrapAlignment.center,
                          children: [
                            Chip(label: Text(track.audioQualityLabel)),
                            if (track.channels != null)
                              Chip(label: Text('${track.channels} ch')),
                            if (track.bitrateKbps != null)
                              Chip(label: Text('${track.bitrateKbps} kbps')),
                          ],
                        ),
                      if (snap.lastError != null) ...[
                        const SizedBox(height: 10),
                        Text(
                          snap.lastError!,
                          textAlign: TextAlign.center,
                          style: TextStyle(
                            color: Theme.of(context).colorScheme.error,
                          ),
                        ),
                      ] else if (snap.handoffNotice != null) ...[
                        const SizedBox(height: 10),
                        Text(
                          snap.handoffNotice!,
                          textAlign: TextAlign.center,
                          style: TextStyle(
                            color: Theme.of(context).colorScheme.primary,
                            fontWeight: FontWeight.w500,
                          ),
                        ),
                      ],
                      if (engine.isYouTubeTrack(track)) ...[
                        const SizedBox(height: 12),
                        OutlinedButton.icon(
                          onPressed: () => engine.openYouTubeTrackInApp(track!),
                          icon: const Icon(Icons.open_in_new_rounded),
                          label: const Text('在 YouTube Music 中打开'),
                        ),
                      ],
                      const SizedBox(height: 24),
                      Column(
                        children: [
                          LinearProgressIndicator(
                            value: snap.bufferedRatio,
                            minHeight: 3,
                          ),
                          Slider(
                            value: curMs,
                            max: maxMs,
                            onChanged: track == null
                                ? null
                                : (v) => engine.seekMs(v.round()),
                          ),
                          Padding(
                            padding: const EdgeInsets.symmetric(horizontal: 12),
                            child: Row(
                              mainAxisAlignment: MainAxisAlignment.spaceBetween,
                              children: [
                                Text(_formatDuration(snap.positionMs)),
                                Text(_formatDuration(snap.durationMs)),
                              ],
                            ),
                          ),
                        ],
                      ),
                      const SizedBox(height: 16),
                      Row(
                        mainAxisAlignment: MainAxisAlignment.center,
                        children: [
                          IconButton(
                            tooltip: '随机播放',
                            icon: Icon(
                              Icons.shuffle_rounded,
                              color: snap.queue.shuffle
                                  ? Theme.of(context).colorScheme.primary
                                  : null,
                            ),
                            onPressed: () => engine.setPlaybackMode(
                              shuffle: !snap.queue.shuffle,
                            ),
                          ),
                          IconButton(
                            tooltip: '上一首',
                            iconSize: 36,
                            icon: const Icon(Icons.skip_previous_rounded),
                            onPressed: track == null ? null : engine.previousTrack,
                          ),
                          const SizedBox(width: 8),
                          IconButton(
                            tooltip: isPlaying ? '暂停' : '播放',
                            iconSize: 56,
                            icon: Icon(
                              isPlaying
                                  ? Icons.pause_circle_filled_rounded
                                  : Icons.play_circle_filled_rounded,
                            ),
                            onPressed:
                                track == null ? null : engine.togglePlayPause,
                          ),
                          const SizedBox(width: 8),
                          IconButton(
                            tooltip: '下一首',
                            iconSize: 36,
                            icon: const Icon(Icons.skip_next_rounded),
                            onPressed: track == null ? null : engine.nextTrack,
                          ),
                          IconButton(
                            tooltip: '循环模式: ${snap.queue.repeatMode.label}',
                            icon: Icon(
                              snap.queue.repeatMode == QueueRepeatMode.one
                                  ? Icons.repeat_one_rounded
                                  : Icons.repeat_rounded,
                              color: snap.queue.repeatMode != QueueRepeatMode.off
                                  ? Theme.of(context).colorScheme.primary
                                  : null,
                            ),
                            onPressed: () {
                              final next = switch (snap.queue.repeatMode) {
                                QueueRepeatMode.off => QueueRepeatMode.all,
                                QueueRepeatMode.all => QueueRepeatMode.one,
                                QueueRepeatMode.one => QueueRepeatMode.off,
                              };
                              engine.setPlaybackMode(repeatMode: next);
                            },
                          ),
                        ],
                      ),
                      const SizedBox(height: 12),
                      Row(
                        children: [
                          const Icon(Icons.volume_down_rounded),
                          Expanded(
                            child: Slider(
                              value: snap.volume,
                              onChanged: engine.setVolume,
                            ),
                          ),
                          const Icon(Icons.volume_up_rounded),
                        ],
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    ),
    );
      },
    );
  }

  static String _formatDuration(int ms) {
    final totalSecs = (ms / 1000).floor().clamp(0, 86400);
    final mins = totalSecs ~/ 60;
    final secs = totalSecs % 60;
    return '$mins:${secs.toString().padLeft(2, '0')}';
  }
}
