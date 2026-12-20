import 'dart:math' as math;

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../models/music_models.dart';
import '../providers/app_providers.dart';
import '../theme/app_theme.dart';
import '../widgets/ag_components.dart';
import '../widgets/artwork_box.dart';
import '../widgets/equalizer_sheet.dart';
import '../widgets/queue_drawer.dart';

/// Immersive YouTube Music × Antigravity full-screen Now Playing view.
class NowPlayingPage extends ConsumerWidget {
  const NowPlayingPage({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final engine = ref.watch(engineClientProvider);
    final size = MediaQuery.of(context).size;
    final isWide = size.width >= 720;

    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final snap = engine.playback;
        final track = snap.currentTrack;
        final isPlaying = snap.state == PlaybackState.playing;
        final isYt = engine.isYouTubeTrack(track);
        final artPath = engine.artworkPathForHash(track?.artworkHash);
        final ambient = ArtworkPalette.ambientTint(
          track?.album ?? track?.title,
          isYouTube: isYt,
        );

        void openQueue(BuildContext ctx) {
          if (isWide) {
            Scaffold.maybeOf(ctx)?.openEndDrawer();
          } else {
            showQueueBottomSheet(ctx, engine);
          }
        }

        return Scaffold(
          backgroundColor: AppColors.canvas,
          endDrawer: QueueDrawer(engine: engine),
          body: DecoratedBox(
            decoration: BoxDecoration(
              gradient: RadialGradient(
                center: const Alignment(0, -0.58),
                radius: 1.05,
                colors: [ambient, AppColors.canvas],
              ),
            ),
            child: SafeArea(
              child: Builder(
                builder: (scaffoldCtx) => Column(
                  children: [
                    // Top Bar: Dismiss | Quality Pill | Overflow Menu
                    Padding(
                      padding: const EdgeInsets.fromLTRB(8, 6, 8, 4),
                      child: Row(
                        children: [
                          IconButton(
                            tooltip: '返回',
                            icon: const Icon(
                              Icons.keyboard_arrow_down_rounded,
                              size: 28,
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
                            child: Center(
                              child: GestureDetector(
                                onTap: track == null
                                    ? null
                                    : () => showAudioSpecSheet(
                                          context,
                                          track: track,
                                          engine: engine,
                                        ),
                                child: Container(
                                  padding: const EdgeInsets.symmetric(
                                    horizontal: 12,
                                    vertical: 5,
                                  ),
                                  decoration: BoxDecoration(
                                    color: AppColors.surface
                                        .withValues(alpha: 0.85),
                                    borderRadius:
                                        BorderRadius.circular(AppRadii.pill),
                                    border: Border.all(
                                      color: AppColors.borderSubtle,
                                    ),
                                  ),
                                  child: Row(
                                    mainAxisSize: MainAxisSize.min,
                                    children: [
                                      Container(
                                        width: 6,
                                        height: 6,
                                        decoration: BoxDecoration(
                                          color: track == null
                                              ? AppColors.textTertiary
                                              : (isYt
                                                  ? AppColors.youtubeTint
                                                  : (track.isHiRes
                                                      ? AppColors.hiResGold
                                                      : AppColors.accent)),
                                          shape: BoxShape.circle,
                                        ),
                                      ),
                                      const SizedBox(width: 6),
                                      Flexible(
                                        child: Text(
                                          track == null
                                              ? '正在播放'
                                              : track.audioQualityLabel,
                                          maxLines: 1,
                                          overflow: TextOverflow.ellipsis,
                                          style: const TextStyle(
                                            fontSize: 11.5,
                                            fontWeight: FontWeight.w500,
                                            color: AppColors.textPrimary,
                                            fontFeatures:
                                                AppTheme.tabularFigures,
                                          ),
                                        ),
                                      ),
                                    ],
                                  ),
                                ),
                              ),
                            ),
                          ),
                          IconButton(
                            tooltip: '更多操作',
                            icon: const Icon(
                              Icons.more_horiz_rounded,
                              color: AppColors.textSecondary,
                            ),
                            onPressed: track == null
                                ? null
                                : () => showTrackActionSheet(
                                      context,
                                      engine: engine,
                                      track: track,
                                    ),
                          ),
                        ],
                      ),
                    ),

                    // Center Scrollable Body (Hero Artwork + Metadata + Controls)
                    Expanded(
                      child: LayoutBuilder(
                        builder: (context, constraints) {
                          final artSize = isWide
                              ? math.min(constraints.maxHeight * 0.42, 290.0)
                              : math.min(
                                  size.width - 56,
                                  math.min(constraints.maxHeight * 0.45, 316.0),
                                ).clamp(180.0, 320.0);

                          return SingleChildScrollView(
                            child: ConstrainedBox(
                              constraints: BoxConstraints(
                                minHeight: constraints.maxHeight,
                              ),
                              child: Center(
                                child: ConstrainedBox(
                                  constraints: const BoxConstraints(
                                    maxWidth: 520,
                                  ),
                                  child: Padding(
                                    padding: EdgeInsets.symmetric(
                                      horizontal: isWide ? 28 : 24,
                                      vertical: 8,
                                    ),
                                    child: Column(
                                      mainAxisAlignment:
                                          MainAxisAlignment.center,
                                      crossAxisAlignment:
                                          CrossAxisAlignment.start,
                                      children: [
                                        // Hero Rounded Artwork
                                        Center(
                                          child: ArtworkBox(
                                            artworkPath: artPath,
                                            seed: track?.album ?? track?.title,
                                            size: artSize,
                                            borderRadius: 20,
                                            icon: isYt
                                                ? Icons.smart_display_rounded
                                                : Icons.album_rounded,
                                            isYouTube: isYt,
                                            showShadow: true,
                                          ),
                                        ),
                                        const SizedBox(height: 24),

                                        // Left-aligned Title & Singer (YTM signature)
                                        Text(
                                          track?.title ?? '未在播放',
                                          maxLines: 2,
                                          overflow: TextOverflow.ellipsis,
                                          style: const TextStyle(
                                            fontSize: 21,
                                            fontWeight: FontWeight.w700,
                                            letterSpacing: -0.45,
                                            height: 1.25,
                                            color: AppColors.textPrimary,
                                          ),
                                        ),
                                        const SizedBox(height: 4),
                                        GestureDetector(
                                          onTap: track?.artist != null &&
                                                  track!.artist!
                                                      .trim()
                                                      .isNotEmpty
                                              ? () => context.push(
                                                    '/singer/${Uri.encodeComponent(track.artist!.trim())}',
                                                  )
                                              : null,
                                          child: Text(
                                            track == null
                                                ? '从首页或曲库选择歌曲开始无损串流'
                                                : '${track.artist ?? "未知歌手"} · ${track.album ?? "Single"}',
                                            maxLines: 1,
                                            overflow: TextOverflow.ellipsis,
                                            style: const TextStyle(
                                              fontSize: 14.5,
                                              color: AppColors.textSecondary,
                                            ),
                                          ),
                                        ),

                                        // Horizontal Action Pill Strip
                                        if (track != null) ...[
                                          const SizedBox(height: 14),
                                          SingleChildScrollView(
                                            scrollDirection: Axis.horizontal,
                                            child: Row(
                                              children: [
                                                _PlayerActionChip(
                                                  icon: Icons
                                                      .playlist_add_rounded,
                                                  label: '加入歌单',
                                                  onTap: () =>
                                                      showAddTrackToPlaylistSheet(
                                                    context,
                                                    engine,
                                                    track,
                                                  ),
                                                ),
                                                const SizedBox(width: 8),
                                                _PlayerActionChip(
                                                  icon: Icons.tune_rounded,
                                                  label: snap.dsp.equalizer
                                                              .enabled &&
                                                          snap.dsp
                                                                  .activePresetName !=
                                                              null
                                                      ? 'EQ · ${snap.dsp.activePresetName}'
                                                      : 'EQ',
                                                  highlightAccent: snap.dsp
                                                          .equalizer.enabled ||
                                                      snap.dsp.equalizer.balance
                                                              .abs() >=
                                                          0.02 ||
                                                      snap.dsp.replayGain
                                                              .mode !=
                                                          ReplayGainMode.off,
                                                  onTap: () =>
                                                      showEqualizerSheet(
                                                    context,
                                                    engine,
                                                  ),
                                                ),
                                                const SizedBox(width: 8),
                                                _PlayerActionChip(
                                                  icon: Icons.speed_rounded,
                                                  label:
                                                      '${snap.playbackSpeed == snap.playbackSpeed.roundToDouble() ? snap.playbackSpeed.toStringAsFixed(1) : snap.playbackSpeed.toStringAsFixed(2).replaceFirst(RegExp(r'0+$'), '')}x',
                                                  highlightAccent: (snap
                                                              .playbackSpeed -
                                                          1.0)
                                                      .abs() >=
                                                      0.01,
                                                  onTap: () =>
                                                      showPlaybackSpeedSheet(
                                                    context,
                                                    engine,
                                                  ),
                                                ),
                                                if (snap.context != null) ...[
                                                  const SizedBox(width: 8),
                                                  _PlayerActionChip(
                                                    icon: Icons
                                                        .north_east_rounded,
                                                    label:
                                                        '来自 ${snap.context!.typeLabel} · ${snap.context!.label}',
                                                    onTap: () =>
                                                        navigateToPlaybackContext(
                                                      context,
                                                      snap.context!,
                                                    ),
                                                  ),
                                                ],
                                                const SizedBox(width: 8),
                                                if (track.bitrateKbps != null ||
                                                    track.channels != null) ...[
                                                  _PlayerActionChip(
                                                    icon: Icons
                                                        .graphic_eq_rounded,
                                                    label: [
                                                      if (track.channels !=
                                                          null)
                                                        '${track.channels} ch',
                                                      if (track.bitrateKbps !=
                                                          null)
                                                        '${track.bitrateKbps} kbps',
                                                    ].join(' · '),
                                                    onTap: () =>
                                                        showAudioSpecSheet(
                                                      context,
                                                      track: track,
                                                      engine: engine,
                                                    ),
                                                  ),
                                                  const SizedBox(width: 8),
                                                ],
                                                if (isYt)
                                                  _PlayerActionChip(
                                                    icon: Icons
                                                        .open_in_new_rounded,
                                                    label:
                                                        '在 YouTube Music 中打开',
                                                    highlightRed: true,
                                                    onTap: () => engine
                                                        .openYouTubeTrackInApp(
                                                      track,
                                                    ),
                                                  ),
                                              ],
                                            ),
                                          ),
                                        ],

                                        // Error or YouTube handoff notice
                                        if (snap.lastError != null) ...[
                                          const SizedBox(height: 10),
                                          Container(
                                            width: double.infinity,
                                            padding: const EdgeInsets.all(10),
                                            decoration: BoxDecoration(
                                              color: AppColors.danger
                                                  .withValues(alpha: 0.12),
                                              borderRadius:
                                                  BorderRadius.circular(
                                                AppRadii.md,
                                              ),
                                              border: Border.all(
                                                color: AppColors.danger
                                                    .withValues(alpha: 0.35),
                                              ),
                                            ),
                                            child: Text(
                                              snap.lastError!,
                                              style: const TextStyle(
                                                fontSize: 12,
                                                color: AppColors.danger,
                                              ),
                                            ),
                                          ),
                                        ] else if (snap.handoffNotice !=
                                            null) ...[
                                          const SizedBox(height: 10),
                                          Text(
                                            snap.handoffNotice!,
                                            style: const TextStyle(
                                              fontSize: 12.5,
                                              color: AppColors.accent,
                                              fontWeight: FontWeight.w500,
                                            ),
                                          ),
                                        ],

                                        const SizedBox(height: 18),

                                        // Integrated Buffered + Drag-Safe Seek Slider
                                        AgSeekBar(
                                          trackId: track?.id,
                                          positionMs: snap.positionMs,
                                          durationMs: snap.durationMs,
                                          bufferedRatio: snap.bufferedRatio,
                                          enabled: track != null,
                                          onSeekMs: engine.seekMs,
                                          showTimeLabels: true,
                                        ),
                                        const SizedBox(height: 12),

                                        // Transport Controls
                                        Row(
                                          mainAxisAlignment:
                                              MainAxisAlignment.spaceBetween,
                                          children: [
                                            IconButton(
                                              tooltip: '随机播放',
                                              icon: Icon(
                                                Icons.shuffle_rounded,
                                                size: 22,
                                                color: snap.queue.shuffle
                                                    ? AppColors.accent
                                                    : AppColors.textSecondary,
                                              ),
                                              onPressed: () =>
                                                  engine.setPlaybackMode(
                                                shuffle: !snap.queue.shuffle,
                                              ),
                                            ),
                                            IconButton(
                                              tooltip: '上一首',
                                              iconSize: 32,
                                              color: AppColors.textPrimary,
                                              icon: const Icon(
                                                Icons.skip_previous_rounded,
                                              ),
                                              onPressed: track == null
                                                  ? null
                                                  : engine.previousTrack,
                                            ),
                                            Tooltip(
                                              message:
                                                  isPlaying ? '暂停' : '播放',
                                              child: Material(
                                                color: track == null
                                                    ? AppColors.surfaceHover
                                                    : AppColors.pillPrimaryBg,
                                                shape: const CircleBorder(),
                                                child: InkWell(
                                                  customBorder:
                                                      const CircleBorder(),
                                                  onTap: track == null
                                                      ? null
                                                      : engine.togglePlayPause,
                                                  child: SizedBox(
                                                    width: 64,
                                                    height: 64,
                                                    child: Icon(
                                                      isPlaying
                                                          ? Icons.pause_rounded
                                                          : Icons
                                                              .play_arrow_rounded,
                                                      size: 34,
                                                      color: track == null
                                                          ? AppColors
                                                              .textTertiary
                                                          : AppColors
                                                              .pillPrimaryFg,
                                                    ),
                                                  ),
                                                ),
                                              ),
                                            ),
                                            IconButton(
                                              tooltip: '下一首',
                                              iconSize: 32,
                                              color: AppColors.textPrimary,
                                              icon: const Icon(
                                                Icons.skip_next_rounded,
                                              ),
                                              onPressed: track == null
                                                  ? null
                                                  : engine.nextTrack,
                                            ),
                                            IconButton(
                                              tooltip:
                                                  '循环模式: ${snap.queue.repeatMode.label}',
                                              icon: Icon(
                                                snap.queue.repeatMode ==
                                                        QueueRepeatMode.one
                                                    ? Icons.repeat_one_rounded
                                                    : Icons.repeat_rounded,
                                                size: 22,
                                                color: snap.queue.repeatMode !=
                                                        QueueRepeatMode.off
                                                    ? AppColors.accent
                                                    : AppColors.textSecondary,
                                              ),
                                              onPressed: () {
                                                final next = switch (
                                                    snap.queue.repeatMode) {
                                                  QueueRepeatMode.off =>
                                                    QueueRepeatMode.all,
                                                  QueueRepeatMode.all =>
                                                    QueueRepeatMode.one,
                                                  QueueRepeatMode.one =>
                                                    QueueRepeatMode.off,
                                                };
                                                engine.setPlaybackMode(
                                                  repeatMode: next,
                                                );
                                              },
                                            ),
                                          ],
                                        ),
                                        const SizedBox(height: 10),

                                        // Slim Volume Bar (bidirectionally synced with system/AirPods volume on mobile)
                                        Row(
                                          children: [
                                            Icon(
                                              snap.volume <= 0.001
                                                  ? Icons.volume_off_rounded
                                                  : Icons.volume_down_rounded,
                                              size: 18,
                                              color: AppColors.textTertiary,
                                            ),
                                            Expanded(
                                              child: SliderTheme(
                                                data: SliderTheme.of(context)
                                                    .copyWith(
                                                  trackHeight: 2.5,
                                                  thumbShape:
                                                      const RoundSliderThumbShape(
                                                    enabledThumbRadius: 5,
                                                  ),
                                                ),
                                                child: Slider(
                                                  value: snap.volume
                                                      .clamp(0.0, 1.0),
                                                  onChanged: engine.setVolume,
                                                ),
                                              ),
                                            ),
                                            const Icon(
                                              Icons.volume_up_rounded,
                                              size: 18,
                                              color: AppColors.textTertiary,
                                            ),
                                          ],
                                        ),

                                        if (snap.audioRoute != null ||
                                            engine.supportsAudioRoutePicker) ...[
                                          const SizedBox(height: 4),
                                          Center(
                                            child: _AudioOutputPill(
                                              route: snap.audioRoute,
                                              canOpenPicker: engine
                                                  .supportsAudioRoutePicker,
                                              onTap: engine
                                                      .supportsAudioRoutePicker
                                                  ? () => engine
                                                      .showAudioRoutePicker()
                                                  : null,
                                            ),
                                          ),
                                        ],
                                      ],
                                    ),
                                  ),
                                ),
                              ),
                            ),
                          );
                        },
                      ),
                    ),

                    // YTM Signature Bottom Drawer Trigger Bar (接下来播放 / 无损链路)
                    Padding(
                      padding: const EdgeInsets.fromLTRB(16, 4, 16, 12),
                      child: ConstrainedBox(
                        constraints: const BoxConstraints(maxWidth: 520),
                        child: Container(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 8,
                            vertical: 6,
                          ),
                          decoration: BoxDecoration(
                            color: AppColors.surface.withValues(alpha: 0.92),
                            borderRadius: BorderRadius.circular(AppRadii.lg),
                            border: Border.all(color: AppColors.borderSubtle),
                          ),
                          child: Row(
                            children: [
                              Expanded(
                                child: Tooltip(
                                  message: '播放队列',
                                  child: InkWell(
                                    onTap: () => openQueue(scaffoldCtx),
                                    borderRadius:
                                        BorderRadius.circular(AppRadii.md),
                                    child: Padding(
                                      padding: const EdgeInsets.symmetric(
                                        vertical: 8,
                                      ),
                                      child: Row(
                                        mainAxisAlignment:
                                            MainAxisAlignment.center,
                                        children: [
                                          const Icon(
                                            Icons.queue_music_rounded,
                                            size: 17,
                                            color: AppColors.textPrimary,
                                          ),
                                          const SizedBox(width: 6),
                                          Text(
                                            '接下来播放 (${snap.queue.tracks.length})',
                                            style: const TextStyle(
                                              fontSize: 12.5,
                                              fontWeight: FontWeight.w600,
                                              color: AppColors.textPrimary,
                                              fontFeatures:
                                                  AppTheme.tabularFigures,
                                            ),
                                          ),
                                        ],
                                      ),
                                    ),
                                  ),
                                ),
                              ),
                              Container(
                                width: 1,
                                height: 18,
                                color: AppColors.borderSubtle,
                              ),
                              Expanded(
                                child: InkWell(
                                  onTap: track == null
                                      ? null
                                      : () => showAudioSpecSheet(
                                            context,
                                            track: track,
                                            engine: engine,
                                          ),
                                  borderRadius:
                                      BorderRadius.circular(AppRadii.md),
                                  child: const Padding(
                                    padding: EdgeInsets.symmetric(vertical: 8),
                                    child: Row(
                                      mainAxisAlignment:
                                          MainAxisAlignment.center,
                                      children: [
                                        Icon(
                                          Icons.graphic_eq_rounded,
                                          size: 16,
                                          color: AppColors.textSecondary,
                                        ),
                                        SizedBox(width: 6),
                                        Text(
                                          '无损链路 · Rust',
                                          style: TextStyle(
                                            fontSize: 12.5,
                                            fontWeight: FontWeight.w500,
                                            color: AppColors.textSecondary,
                                          ),
                                        ),
                                      ],
                                    ),
                                  ),
                                ),
                              ),
                            ],
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ),
        );
      },
    );
  }
}

class _PlayerActionChip extends StatelessWidget {
  const _PlayerActionChip({
    required this.icon,
    required this.label,
    required this.onTap,
    this.highlightRed = false,
    this.highlightAccent = false,
  });

  final IconData icon;
  final String label;
  final VoidCallback onTap;
  final bool highlightRed;
  final bool highlightAccent;

  @override
  Widget build(BuildContext context) {
    final bgColor = highlightRed
        ? AppColors.youtubeSurface
        : (highlightAccent
            ? AppColors.accentSoft
            : Colors.white.withValues(alpha: 0.06));
    final borderColor = highlightAccent
        ? AppColors.accent.withValues(alpha: 0.45)
        : AppColors.borderSubtle;
    final fgColor = highlightRed
        ? AppColors.youtubeTint
        : (highlightAccent ? AppColors.accent : AppColors.textPrimary);

    return Material(
      color: bgColor,
      shape: StadiumBorder(
        side: BorderSide(color: borderColor),
      ),
      child: InkWell(
        onTap: onTap,
        customBorder: const StadiumBorder(),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 7),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Icon(icon, size: 15, color: fgColor),
              const SizedBox(width: 6),
              Text(
                label,
                style: TextStyle(
                  fontSize: 12,
                  fontWeight: FontWeight.w500,
                  color: fgColor,
                  fontFeatures: AppTheme.tabularFigures,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _AudioOutputPill extends StatelessWidget {
  const _AudioOutputPill({
    required this.route,
    required this.canOpenPicker,
    required this.onTap,
  });

  final AudioRouteInfo? route;
  final bool canOpenPicker;
  final VoidCallback? onTap;

  IconData _iconForRoute(AudioRouteInfo? r) {
    if (r == null) return Icons.airplay_rounded;
    if (r.isAirPods || r.type == AudioRouteType.airpods) {
      return Icons.headphones_rounded;
    }
    switch (r.type) {
      case AudioRouteType.bluetooth:
        return Icons.bluetooth_audio_rounded;
      case AudioRouteType.headphones:
        return Icons.headphones_rounded;
      case AudioRouteType.airplay:
        return Icons.airplay_rounded;
      case AudioRouteType.usbAudio:
        return Icons.usb_rounded;
      case AudioRouteType.carAudio:
        return Icons.directions_car_rounded;
      case AudioRouteType.speaker:
        return canOpenPicker ? Icons.airplay_rounded : Icons.speaker_rounded;
      case AudioRouteType.airpods:
        return Icons.headphones_rounded;
      case AudioRouteType.unknown:
        return Icons.speaker_rounded;
    }
  }

  @override
  Widget build(BuildContext context) {
    final activeExternal = route?.isExternal == true;
    final label = route?.displayName ?? '切换音频输出';
    final tint = activeExternal ? AppColors.accent : AppColors.textSecondary;

    return Tooltip(
      message: canOpenPicker ? '切换 AirPods / AirPlay 音频输出' : '当前音频输出设备',
      child: Material(
        color: activeExternal
            ? AppColors.accent.withValues(alpha: 0.12)
            : Colors.white.withValues(alpha: 0.05),
        shape: StadiumBorder(
          side: BorderSide(
            color: activeExternal
                ? AppColors.accent.withValues(alpha: 0.35)
                : AppColors.borderSubtle,
          ),
        ),
        child: InkWell(
          onTap: onTap,
          customBorder: const StadiumBorder(),
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Icon(_iconForRoute(route), size: 15, color: tint),
                const SizedBox(width: 6),
                ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: 200),
                  child: Text(
                    label,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: 12,
                      fontWeight: FontWeight.w500,
                      color: activeExternal
                          ? AppColors.textPrimary
                          : AppColors.textSecondary,
                    ),
                  ),
                ),
                if (canOpenPicker) ...[
                  const SizedBox(width: 4),
                  Icon(
                    Icons.unfold_more_rounded,
                    size: 14,
                    color: tint,
                  ),
                ],
              ],
            ),
          ),
        ),
      ),
    );
  }
}
