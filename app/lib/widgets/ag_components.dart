import 'dart:ui';

import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../models/music_models.dart';
import '../services/engine_client.dart';
import '../theme/app_theme.dart';
import 'artwork_box.dart';

String formatMsDuration(int ms) {
  final totalSecs = (ms / 1000).floor().clamp(0, 86400);
  final mins = totalSecs ~/ 60;
  final secs = totalSecs % 60;
  return '$mins:${secs.toString().padLeft(2, '0')}';
}

/// Navigate directly back to the originating playback source context page.
void navigateToPlaybackContext(BuildContext context, PlaybackContext ctx) {
  final id = ctx.id.trim();
  if (id.isEmpty) {
    context.go('/library');
    return;
  }
  switch (ctx.type) {
    case 'playlist':
      context.push('/playlist/${Uri.encodeComponent(id)}');
    case 'album':
      context.push('/album/${Uri.encodeComponent(id)}');
    case 'artist':
      context.push('/singer/${Uri.encodeComponent(id)}');
    case 'folder':
      context.push('/source/${Uri.encodeComponent(id)}');
    default:
      context.go('/library');
  }
}

/// Drag-aware seek slider that avoids hammering remote HTTP Range streams on
/// every pointer frame and prevents incoming position ticks from fighting the thumb.
class AgSeekBar extends StatefulWidget {
  const AgSeekBar({
    super.key,
    this.trackId,
    required this.positionMs,
    required this.durationMs,
    required this.bufferedRatio,
    required this.enabled,
    required this.onSeekMs,
    this.showTimeLabels = false,
    this.trackHeight = 3.5,
    this.thumbRadius = 6,
    this.overlayRadius = 14,
    this.onPreviewPositionChanged,
  });

  final String? trackId;
  final int positionMs;
  final int durationMs;
  final double bufferedRatio;
  final bool enabled;
  final ValueChanged<int> onSeekMs;
  final bool showTimeLabels;
  final double trackHeight;
  final double thumbRadius;
  final double overlayRadius;
  final ValueChanged<int?>? onPreviewPositionChanged;

  @override
  State<AgSeekBar> createState() => _AgSeekBarState();
}

class _AgSeekBarState extends State<AgSeekBar> {
  double? _dragMs;
  bool _dragCancelledByTrackChange = false;

  @override
  void didUpdateWidget(covariant AgSeekBar oldWidget) {
    super.didUpdateWidget(oldWidget);
    if ((!widget.enabled || oldWidget.trackId != widget.trackId) &&
        _dragMs != null) {
      _dragMs = null;
      _dragCancelledByTrackChange = oldWidget.trackId != widget.trackId;
      widget.onPreviewPositionChanged?.call(null);
    }
  }

  @override
  Widget build(BuildContext context) {
    final maxMs = (widget.durationMs > 0 ? widget.durationMs : 1).toDouble();
    final effectiveMs = (_dragMs ?? widget.positionMs.toDouble())
        .clamp(0.0, maxMs);
    final bufferedMs = (widget.bufferedRatio * maxMs).clamp(0.0, maxMs);

    final slider = SliderTheme(
      data: SliderTheme.of(context).copyWith(
        trackHeight: widget.trackHeight,
        thumbShape: RoundSliderThumbShape(
          enabledThumbRadius: widget.thumbRadius,
        ),
        overlayShape: RoundSliderOverlayShape(
          overlayRadius: widget.overlayRadius,
        ),
      ),
      child: Slider(
        value: effectiveMs,
        secondaryTrackValue: bufferedMs,
        max: maxMs,
        onChangeStart: !widget.enabled
            ? null
            : (v) {
                _dragCancelledByTrackChange = false;
                setState(() => _dragMs = v);
                widget.onPreviewPositionChanged?.call(v.round());
              },
        onChanged: !widget.enabled
            ? null
            : (v) {
                if (_dragCancelledByTrackChange) return;
                setState(() => _dragMs = v);
                widget.onPreviewPositionChanged?.call(v.round());
              },
        onChangeEnd: !widget.enabled
            ? null
            : (v) {
                final cancelled = _dragCancelledByTrackChange;
                _dragCancelledByTrackChange = false;
                final target = v.round();
                setState(() => _dragMs = null);
                widget.onPreviewPositionChanged?.call(null);
                if (!cancelled) {
                  widget.onSeekMs(target);
                }
              },
      ),
    );

    if (!widget.showTimeLabels) {
      return slider;
    }

    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        slider,
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 6),
          child: Row(
            mainAxisAlignment: MainAxisAlignment.spaceBetween,
            children: [
              Text(
                formatMsDuration(effectiveMs.round()),
                style: const TextStyle(
                  fontSize: 11.5,
                  color: AppColors.textSecondary,
                  fontFeatures: AppTheme.tabularFigures,
                ),
              ),
              Text(
                formatMsDuration(widget.durationMs),
                style: const TextStyle(
                  fontSize: 11.5,
                  color: AppColors.textSecondary,
                  fontFeatures: AppTheme.tabularFigures,
                ),
              ),
            ],
          ),
        ),
      ],
    );
  }
}

/// Minimalist geometric brand emblem for Open Music in Antigravity style.
class AgBrandMark extends StatelessWidget {
  const AgBrandMark({super.key, this.size = 32});

  final double size;

  @override
  Widget build(BuildContext context) {
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        color: AppColors.surfaceElevated,
        borderRadius: BorderRadius.circular(size * 0.3),
        border: Border.all(color: AppColors.borderStrong),
      ),
      child: Center(
        child: Icon(
          Icons.graphic_eq_rounded,
          size: size * 0.56,
          color: AppColors.textPrimary,
        ),
      ),
    );
  }
}

/// Translucent frosted obsidian surface with optional 1px hairline border.
class AgGlassSurface extends StatelessWidget {
  const AgGlassSurface({
    super.key,
    required this.child,
    this.borderTop = false,
    this.borderBottom = false,
    this.color = AppColors.glassBar,
    this.sigma = 22,
  });

  final Widget child;
  final bool borderTop;
  final bool borderBottom;
  final Color color;
  final double sigma;

  @override
  Widget build(BuildContext context) {
    return ClipRect(
      child: BackdropFilter(
        filter: ImageFilter.blur(sigmaX: sigma, sigmaY: sigma),
        child: DecoratedBox(
          decoration: BoxDecoration(
            color: color,
            border: Border(
              top: borderTop
                  ? const BorderSide(color: AppColors.borderSubtle)
                  : BorderSide.none,
              bottom: borderBottom
                  ? const BorderSide(color: AppColors.borderSubtle)
                  : BorderSide.none,
            ),
          ),
          child: child,
        ),
      ),
    );
  }
}

/// Sleek YouTube Music × Antigravity filter pill.
class AgFilterPill extends StatelessWidget {
  const AgFilterPill({
    super.key,
    required this.label,
    required this.selected,
    required this.onTap,
    this.icon,
  });

  final String label;
  final bool selected;
  final VoidCallback onTap;
  final IconData? icon;

  @override
  Widget build(BuildContext context) {
    return Material(
      color: selected ? AppColors.pillPrimaryBg : AppColors.surface,
      shape: StadiumBorder(
        side: BorderSide(
          color: selected ? Colors.transparent : AppColors.borderSubtle,
        ),
      ),
      child: InkWell(
        onTap: onTap,
        customBorder: const StadiumBorder(),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 7),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (icon != null) ...[
                Icon(
                  icon,
                  size: 14,
                  color: selected
                      ? AppColors.pillPrimaryFg
                      : AppColors.textSecondary,
                ),
                const SizedBox(width: 5),
              ],
              Text(
                label,
                style: TextStyle(
                  fontSize: 13,
                  fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
                  color: selected
                      ? AppColors.pillPrimaryFg
                      : AppColors.textPrimary.withValues(alpha: 0.86),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Editorial section header with optional eyebrow subtitle and trailing action.
class AgSectionHeader extends StatelessWidget {
  const AgSectionHeader({
    super.key,
    required this.title,
    this.eyebrow,
    this.trailingLabel,
    this.trailingIsPill = false,
    this.onTrailingTap,
    this.padding = const EdgeInsets.symmetric(horizontal: 16),
  });

  final String title;
  final String? eyebrow;
  final String? trailingLabel;
  final bool trailingIsPill;
  final VoidCallback? onTrailingTap;
  final EdgeInsetsGeometry padding;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: padding,
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.end,
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: [
                if (eyebrow != null)
                  Padding(
                    padding: const EdgeInsets.only(bottom: 2),
                    child: Text(
                      eyebrow!,
                      style: const TextStyle(
                        fontSize: 11,
                        fontWeight: FontWeight.w500,
                        letterSpacing: 0.4,
                        color: AppColors.textTertiary,
                      ),
                    ),
                  ),
                Text(
                  title,
                  style: const TextStyle(
                    fontSize: 19,
                    fontWeight: FontWeight.w700,
                    letterSpacing: -0.4,
                    color: AppColors.textPrimary,
                  ),
                ),
              ],
            ),
          ),
          if (trailingLabel != null && onTrailingTap != null)
            trailingIsPill
                ? Material(
                    color: Colors.transparent,
                    shape: const StadiumBorder(
                      side: BorderSide(color: AppColors.borderStrong),
                    ),
                    child: InkWell(
                      onTap: onTrailingTap,
                      customBorder: const StadiumBorder(),
                      child: Padding(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 12,
                          vertical: 5,
                        ),
                        child: Text(
                          trailingLabel!,
                          style: const TextStyle(
                            fontSize: 12,
                            fontWeight: FontWeight.w500,
                            color: AppColors.textPrimary,
                          ),
                        ),
                      ),
                    ),
                  )
                : InkWell(
                    onTap: onTrailingTap,
                    borderRadius: BorderRadius.circular(AppRadii.sm),
                    child: Padding(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 6,
                        vertical: 4,
                      ),
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          Text(
                            trailingLabel!,
                            style: const TextStyle(
                              fontSize: 12.5,
                              color: AppColors.textSecondary,
                            ),
                          ),
                          const SizedBox(width: 2),
                          const Icon(
                            Icons.chevron_right_rounded,
                            size: 16,
                            color: AppColors.textTertiary,
                          ),
                        ],
                      ),
                    ),
                  ),
        ],
      ),
    );
  }
}

/// Consistent Obsidian iOS-style bottom sheet shell with drag handle and header.
class AgBottomSheetShell extends StatelessWidget {
  const AgBottomSheetShell({
    super.key,
    required this.child,
    this.title,
    this.subtitle,
    this.trailing,
  });

  final Widget child;
  final String? title;
  final String? subtitle;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
    return Container(
      decoration: const BoxDecoration(
        color: AppColors.surface,
        borderRadius: BorderRadius.vertical(
          top: Radius.circular(AppRadii.sheet),
        ),
        border: Border(
          top: BorderSide(color: AppColors.borderStrong),
        ),
      ),
      child: Material(
        type: MaterialType.transparency,
        child: SafeArea(
          top: false,
          child: Column(
            mainAxisSize: MainAxisSize.min,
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
              if (title != null) ...[
                Padding(
                  padding: const EdgeInsets.fromLTRB(20, 12, 12, 12),
                  child: Row(
                    children: [
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(
                              title!,
                              style: const TextStyle(
                                fontSize: 16.5,
                                fontWeight: FontWeight.w700,
                                letterSpacing: -0.3,
                                color: AppColors.textPrimary,
                              ),
                            ),
                            if (subtitle != null)
                              Padding(
                                padding: const EdgeInsets.only(top: 2),
                                child: Text(
                                  subtitle!,
                                  style: const TextStyle(
                                    fontSize: 12,
                                    color: AppColors.textSecondary,
                                    fontFeatures: AppTheme.tabularFigures,
                                  ),
                                ),
                              ),
                          ],
                        ),
                      ),
                      ?trailing,
                    ],
                  ),
                ),
                const Divider(height: 1),
              ] else
                const SizedBox(height: 8),
              Flexible(child: child),
            ],
          ),
        ),
      ),
    );
  }
}

/// Full-width YouTube Music-style track row with crisp Antigravity typography.
///
/// Places compact audio quality & duration on the secondary metadata line so
/// track titles always get generous horizontal space even on 393pt iPhones.
class AgTrackTile extends StatelessWidget {
  const AgTrackTile({
    super.key,
    required this.track,
    required this.engine,
    required this.onTap,
    this.isCurrent = false,
    this.isPlaying = false,
    this.trackIndex,
    this.playlistExternalId,
    this.onRemove,
    this.compact = false,
  });

  final MusicTrack track;
  final OpenMusicEngineClient engine;
  final VoidCallback onTap;
  final bool isCurrent;
  final bool isPlaying;
  final int? trackIndex;
  final String? playlistExternalId;
  final VoidCallback? onRemove;
  final bool compact;

  @override
  Widget build(BuildContext context) {
    final isYt = engine.isYouTubeTrack(track);
    final isYtHandoff = isYt &&
        engine.youtubePlaybackMode == YouTubePlaybackMode.handoffToYouTubeMusic;
    final artPath = engine.artworkPathForHash(track.artworkHash);
    final qualityText =
        isYtHandoff ? 'YouTube Music' : track.compactQualityLabel;
    final durText = track.formattedDuration;

    return Material(
      color: isCurrent ? AppColors.accentSoft : Colors.transparent,
      child: InkWell(
        onTap: onTap,
        child: Padding(
          padding: EdgeInsets.symmetric(
            horizontal: 16,
            vertical: compact ? 8 : 10,
          ),
          child: Row(
            children: [
              if (trackIndex != null)
                SizedBox(
                  width: 30,
                  child: Center(
                    child: isCurrent
                        ? const Icon(
                            Icons.equalizer_rounded,
                            size: 18,
                            color: AppColors.accent,
                          )
                        : Text(
                            '$trackIndex',
                            style: const TextStyle(
                              fontSize: 13,
                              color: AppColors.textTertiary,
                              fontFeatures: AppTheme.tabularFigures,
                            ),
                          ),
                  ),
                )
              else
                ArtworkBox(
                  artworkPath: artPath,
                  seed: track.album ?? track.title,
                  size: compact ? 44 : 46,
                  borderRadius: AppRadii.sm,
                  icon: isYt
                      ? Icons.smart_display_rounded
                      : Icons.music_note_rounded,
                  isPlaying: isCurrent && isPlaying,
                  isYouTube: isYt,
                ),
              const SizedBox(width: 12),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Text(
                      track.title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: 14.5,
                        fontWeight: FontWeight.w500,
                        letterSpacing: -0.15,
                        color: isCurrent
                            ? AppColors.accent
                            : AppColors.textPrimary,
                      ),
                    ),
                    const SizedBox(height: 2.5),
                    Text.rich(
                      TextSpan(
                        children: [
                          TextSpan(
                            text: track.artist ?? '未知歌手',
                            style: const TextStyle(
                              fontSize: 12,
                              color: AppColors.textSecondary,
                            ),
                          ),
                          const TextSpan(
                            text: ' · ',
                            style: TextStyle(
                              fontSize: 12,
                              color: AppColors.textTertiary,
                            ),
                          ),
                          if (track.isHiRes && !isYt)
                            WidgetSpan(
                              alignment: PlaceholderAlignment.middle,
                              child: Container(
                                width: 5,
                                height: 5,
                                margin: const EdgeInsets.only(right: 4),
                                decoration: const BoxDecoration(
                                  color: AppColors.hiResGold,
                                  shape: BoxShape.circle,
                                ),
                              ),
                            )
                          else if (isYt)
                            WidgetSpan(
                              alignment: PlaceholderAlignment.middle,
                              child: Container(
                                width: 5,
                                height: 5,
                                margin: const EdgeInsets.only(right: 4),
                                decoration: const BoxDecoration(
                                  color: AppColors.youtubeTint,
                                  shape: BoxShape.circle,
                                ),
                              ),
                            ),
                          TextSpan(
                            text: qualityText,
                            style: TextStyle(
                              fontSize: 11.5,
                              color: track.isHiRes && !isYt
                                  ? AppColors.textPrimary.withValues(alpha: 0.78)
                                  : AppColors.textSecondary,
                              fontFeatures: AppTheme.tabularFigures,
                            ),
                          ),
                          if (durText != null) ...[
                            const TextSpan(
                              text: ' · ',
                              style: TextStyle(
                                fontSize: 12,
                                color: AppColors.textTertiary,
                              ),
                            ),
                            TextSpan(
                              text: durText,
                              style: const TextStyle(
                                fontSize: 11.5,
                                color: AppColors.textTertiary,
                                fontFeatures: AppTheme.tabularFigures,
                              ),
                            ),
                          ],
                        ],
                      ),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                  ],
                ),
              ),
              if (isYt)
                IconButton(
                  tooltip: '在 YouTube Music 中打开',
                  visualDensity: VisualDensity.compact,
                  icon: const Icon(Icons.open_in_new_rounded, size: 18),
                  onPressed: () async {
                    final res = await engine.openYouTubeTrackInApp(
                      track,
                      playlistExternalId: playlistExternalId,
                    );
                    if (context.mounted) {
                      ScaffoldMessenger.of(context).showSnackBar(
                        SnackBar(content: Text(res.userNotice)),
                      );
                    }
                  },
                ),
              if (onRemove != null)
                IconButton(
                  tooltip: '从歌单移除',
                  visualDensity: VisualDensity.compact,
                  icon: const Icon(
                    Icons.remove_circle_outline_rounded,
                    size: 19,
                  ),
                  onPressed: onRemove,
                )
              else
                IconButton(
                  tooltip: '更多操作',
                  visualDensity: VisualDensity.compact,
                  icon: const Icon(Icons.more_horiz_rounded, size: 20),
                  onPressed: () => showTrackActionSheet(
                    context,
                    engine: engine,
                    track: track,
                    playlistExternalId: playlistExternalId,
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Shows YouTube Music-style track overflow bottom sheet.
Future<void> showTrackActionSheet(
  BuildContext context, {
  required OpenMusicEngineClient engine,
  required MusicTrack track,
  String? playlistExternalId,
}) async {
  final isYt = engine.isYouTubeTrack(track);
  final artPath = engine.artworkPathForHash(track.artworkHash);

  await showModalBottomSheet<void>(
    context: context,
    useRootNavigator: true,
    backgroundColor: Colors.transparent,
    isScrollControlled: true,
    builder: (sheetCtx) => AgBottomSheetShell(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 6, 20, 14),
            child: Row(
              children: [
                ArtworkBox(
                  artworkPath: artPath,
                  seed: track.album ?? track.title,
                  size: 48,
                  borderRadius: AppRadii.sm,
                  isYouTube: isYt,
                ),
                const SizedBox(width: 12),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        track.title,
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
                        '${track.artist ?? "未知歌手"} · ${track.audioQualityLabel}',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(
                          fontSize: 12,
                          color: AppColors.textSecondary,
                        ),
                      ),
                    ],
                  ),
                ),
              ],
            ),
          ),
          const Divider(height: 1),
          ListTile(
            leading: const Icon(Icons.play_arrow_rounded),
            title: const Text('立即播放'),
            onTap: () {
              Navigator.pop(sheetCtx);
              engine.playTrack(
                track,
                queue: engine.tracks,
                playlistExternalId: playlistExternalId,
                playbackContext: const PlaybackContext(
                  type: 'library',
                  id: 'all',
                  label: '全部曲库',
                ),
              );
            },
          ),
          ListTile(
            leading: const Icon(Icons.queue_play_next_rounded),
            title: const Text('下一首播放'),
            onTap: () async {
              Navigator.pop(sheetCtx);
              await engine.playNext(track);
              if (context.mounted) {
                ScaffoldMessenger.of(context).showSnackBar(
                  SnackBar(content: Text('已将「${track.title}」设为下一首播放')),
                );
              }
            },
          ),
          ListTile(
            leading: const Icon(Icons.add_to_queue_rounded),
            title: const Text('添加到播放队列'),
            onTap: () async {
              Navigator.pop(sheetCtx);
              await engine.enqueueTrack(track);
              if (context.mounted) {
                ScaffoldMessenger.of(context).showSnackBar(
                  SnackBar(content: Text('已将「${track.title}」添加到播放队列')),
                );
              }
            },
          ),
          ListTile(
            leading: const Icon(Icons.playlist_add_rounded),
            title: const Text('添加到歌单'),
            onTap: () {
              Navigator.pop(sheetCtx);
              showAddTrackToPlaylistSheet(context, engine, track);
            },
          ),
          if (track.album != null && track.album!.trim().isNotEmpty)
            ListTile(
              leading: const Icon(Icons.album_outlined),
              title: Text('查看专辑「${track.album!.trim()}」'),
              onTap: () {
                Navigator.pop(sheetCtx);
                context.push(
                  '/album/${Uri.encodeComponent(track.album!.trim())}',
                );
              },
            ),
          if (track.artist != null && track.artist!.trim().isNotEmpty)
            ListTile(
              leading: const Icon(Icons.person_outline_rounded),
              title: Text('查看歌手「${track.artist!.trim()}」'),
              onTap: () {
                Navigator.pop(sheetCtx);
                context.push(
                  '/singer/${Uri.encodeComponent(track.artist!.trim())}',
                );
              },
            ),
          ListTile(
            leading: const Icon(Icons.graphic_eq_rounded),
            title: const Text('音频规格与链路信息'),
            onTap: () {
              Navigator.pop(sheetCtx);
              showAudioSpecSheet(context, track: track, engine: engine);
            },
          ),
          if (isYt)
            ListTile(
              leading: const Icon(
                Icons.open_in_new_rounded,
                color: AppColors.youtubeTint,
              ),
              title: const Text('在 YouTube Music 中打开'),
              onTap: () async {
                Navigator.pop(sheetCtx);
                final res = await engine.openYouTubeTrackInApp(
                  track,
                  playlistExternalId: playlistExternalId,
                );
                if (context.mounted) {
                  ScaffoldMessenger.of(context).showSnackBar(
                    SnackBar(content: Text(res.userNotice)),
                  );
                }
              },
            ),
          const SizedBox(height: 8),
        ],
      ),
    ),
  );
}

/// Bottom sheet allowing the user to pick a local playlist for [track].
Future<void> showAddTrackToPlaylistSheet(
  BuildContext context,
  OpenMusicEngineClient engine,
  MusicTrack track,
) async {
  final playlists = engine.playlists
      .where((p) => p.externalId == null || p.externalId!.trim().isEmpty)
      .toList();
  if (playlists.isEmpty) {
    ScaffoldMessenger.of(context).showSnackBar(
      const SnackBar(content: Text('请先在“曲库 → 歌单”中创建一个本地歌单')),
    );
    return;
  }

  final selected = await showModalBottomSheet<MusicPlaylist>(
    context: context,
    useRootNavigator: true,
    backgroundColor: Colors.transparent,
    builder: (ctx) => AgBottomSheetShell(
      title: '添加到歌单',
      subtitle: track.title,
      child: ListView.separated(
        shrinkWrap: true,
        itemCount: playlists.length,
        separatorBuilder: (_, _) => const Divider(height: 1),
        itemBuilder: (_, index) {
          final pl = playlists[index];
          return ListTile(
            leading: ArtworkBox(
              artworkPath: engine.artworkPathForHash(pl.artworkHash),
              seed: pl.name,
              size: 40,
              borderRadius: AppRadii.sm,
              icon: Icons.queue_music_rounded,
            ),
            title: Text(pl.name, maxLines: 1, overflow: TextOverflow.ellipsis),
            subtitle: pl.description != null
                ? Text(
                    pl.description!,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  )
                : null,
            onTap: () => Navigator.pop(ctx, pl),
          );
        },
      ),
    ),
  );

  if (selected != null) {
    await engine.addTrackToPlaylist(selected.id, track.id);
    if (context.mounted) {
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(content: Text('已添加到歌单「${selected.name}」')),
      );
    }
  }
}

/// Bottom sheet displaying full lossless audio stream specs for [track].
Future<void> showAudioSpecSheet(
  BuildContext context, {
  required MusicTrack track,
  required OpenMusicEngineClient engine,
}) async {
  final source = engine.sources.where((s) => s.id == track.sourceId).firstOrNull;
  final rows = <(String, String)>[
    ('音频格式', track.codec ?? 'Unknown'),
    if (track.bitDepth != null) ('位深', '${track.bitDepth}-bit'),
    if (track.sampleRate != null)
      (
        '采样率',
        '${(track.sampleRate! / 1000.0).toStringAsFixed(track.sampleRate! % 1000 == 0 ? 0 : 1)} kHz',
      ),
    if (track.channels != null) ('声道', '${track.channels} ch'),
    if (track.bitrateKbps != null) ('码率', '${track.bitrateKbps} kbps'),
    if (track.formattedDuration != null) ('时长', track.formattedDuration!),
    if (track.rgTrackGainDb != null)
      (
        '响度增益',
        '${track.rgTrackGainDb! >= 0 ? "+" : ""}${track.rgTrackGainDb!.toStringAsFixed(2)} dB${track.rgTrackPeak != null ? " (Peak ${track.rgTrackPeak!.toStringAsFixed(3)})" : ""}',
      ),
    if (track.rgAlbumGainDb != null)
      (
        '专辑增益',
        '${track.rgAlbumGainDb! >= 0 ? "+" : ""}${track.rgAlbumGainDb!.toStringAsFixed(2)} dB${track.rgAlbumPeak != null ? " (Peak ${track.rgAlbumPeak!.toStringAsFixed(3)})" : ""}',
      ),
    if (source != null) ('音源', '${source.name} (${source.kind.label})'),
    (
      '解码链路',
      'Rust Symphonia → WSOLA / RG / EQ / Rubato Sinc → RingBuffer → cpal',
    ),
  ];

  await showModalBottomSheet<void>(
    context: context,
    useRootNavigator: true,
    backgroundColor: Colors.transparent,
    builder: (ctx) => AgBottomSheetShell(
      title: '音频规格与链路',
      subtitle: track.title,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(20, 8, 20, 20),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: rows
              .map(
                (r) => Padding(
                  padding: const EdgeInsets.symmetric(vertical: 7),
                  child: Row(
                    children: [
                      SizedBox(
                        width: 84,
                        child: Text(
                          r.$1,
                          style: const TextStyle(
                            fontSize: 12.5,
                            color: AppColors.textTertiary,
                          ),
                        ),
                      ),
                      Expanded(
                        child: Text(
                          r.$2,
                          style: const TextStyle(
                            fontSize: 13,
                            color: AppColors.textPrimary,
                            fontFeatures: AppTheme.tabularFigures,
                          ),
                        ),
                      ),
                    ],
                  ),
                ),
              )
              .toList(),
        ),
      ),
    ),
  );
}

/// Refined obsidian empty-state container.
class AgEmptyState extends StatelessWidget {
  const AgEmptyState({
    super.key,
    required this.icon,
    required this.title,
    required this.message,
    this.actionLabel,
    this.onAction,
  });

  final IconData icon;
  final String title;
  final String message;
  final String? actionLabel;
  final VoidCallback? onAction;

  @override
  Widget build(BuildContext context) {
    return Center(
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 340),
        child: Padding(
          padding: const EdgeInsets.all(24),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Container(
                width: 56,
                height: 56,
                decoration: BoxDecoration(
                  color: AppColors.surfaceElevated,
                  borderRadius: BorderRadius.circular(16),
                  border: Border.all(color: AppColors.borderSubtle),
                ),
                child: Icon(icon, size: 26, color: AppColors.textSecondary),
              ),
              const SizedBox(height: 14),
              Text(
                title,
                textAlign: TextAlign.center,
                style: const TextStyle(
                  fontSize: 16,
                  fontWeight: FontWeight.w600,
                  color: AppColors.textPrimary,
                ),
              ),
              const SizedBox(height: 6),
              Text(
                message,
                textAlign: TextAlign.center,
                style: const TextStyle(
                  fontSize: 13,
                  color: AppColors.textSecondary,
                  height: 1.45,
                ),
              ),
              if (actionLabel != null && onAction != null) ...[
                const SizedBox(height: 18),
                FilledButton(
                  onPressed: onAction,
                  child: Text(actionLabel!),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}
