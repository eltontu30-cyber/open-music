import 'dart:io';

import 'package:flutter/foundation.dart';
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
        final isYouTube = engine.isYouTubeTrack(track);
        final isIOS = !kIsWeb && Platform.isIOS;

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
                            if (isYouTube && track != null)
                              _YouTubeOfficialStage(
                                videoId: track.remoteKey,
                                isIOS: isIOS,
                                onReopenWindow: engine.reopenYouTubePlayerWindow,
                              )
                            else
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
                            Chip(
                              label: Text(
                                isYouTube
                                    ? 'YouTube 官方播放器'
                                    : track.audioQualityLabel,
                              ),
                            ),
                            if (!isYouTube && track.channels != null)
                              Chip(label: Text('${track.channels} ch')),
                            if (!isYouTube && track.bitrateKbps != null)
                              Chip(label: Text('${track.bitrateKbps} kbps')),
                          ],
                        ),
                      if (snap.lastError != null) ...[
                        const SizedBox(height: 10),
                        Text(
                          snap.lastError!,
                          style: TextStyle(
                            color: Theme.of(context).colorScheme.error,
                          ),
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

class _YouTubeOfficialStage extends StatelessWidget {
  const _YouTubeOfficialStage({
    required this.videoId,
    required this.isIOS,
    required this.onReopenWindow,
  });

  final String videoId;
  final bool isIOS;
  final Future<void> Function() onReopenWindow;

  @override
  Widget build(BuildContext context) {
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        ClipRRect(
          borderRadius: BorderRadius.circular(16),
          child: SizedBox(
            width: 340,
            height: 192,
            child: isIOS
                ? const UiKitView(
                    viewType: 'dev.openmusic.openMusic/youtube_player_view',
                  )
                : Stack(
                    fit: StackFit.expand,
                    children: [
                      Container(
                        color: const Color(0xFF161B22),
                        child: const Center(
                          child: Icon(
                            Icons.play_circle_outline_rounded,
                            size: 64,
                            color: Colors.redAccent,
                          ),
                        ),
                      ),
                      if (videoId.isNotEmpty)
                        Image.network(
                          'https://i.ytimg.com/vi/$videoId/hqdefault.jpg',
                          fit: BoxFit.cover,
                          errorBuilder: (_, _, _) => const SizedBox.shrink(),
                        ),
                      Positioned(
                        left: 10,
                        bottom: 10,
                        child: Container(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 10,
                            vertical: 4,
                          ),
                          decoration: BoxDecoration(
                            color: Colors.black.withValues(alpha: 0.72),
                            borderRadius: BorderRadius.circular(12),
                          ),
                          child: const Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              Icon(
                                Icons.ondemand_video_rounded,
                                size: 14,
                                color: Colors.redAccent,
                              ),
                              SizedBox(width: 6),
                              Text(
                                'YouTube 官方播放器驱动中',
                                style: TextStyle(fontSize: 12),
                              ),
                            ],
                          ),
                        ),
                      ),
                    ],
                  ),
          ),
        ),
        if (!isIOS) ...[
          const SizedBox(height: 10),
          OutlinedButton.icon(
            onPressed: () => onReopenWindow(),
            icon: const Icon(Icons.open_in_new_rounded, size: 16),
            label: const Text('显示 / 重开 YouTube 官方播放器窗口'),
          ),
        ],
      ],
    );
  }
}
