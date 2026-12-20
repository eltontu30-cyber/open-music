import 'dart:io';

import 'package:material_ui/material_ui.dart';

import '../theme/app_theme.dart';

class _ArtTone {
  const _ArtTone({
    required this.glow,
    required this.start,
    required this.end,
    required this.ambient,
  });

  final Color glow;
  final Color start;
  final Color end;
  final Color ambient;
}

/// Deterministic editorial obsidian gradient palette for missing cover art
/// and ambient radial glow washes in Now Playing & Detail views.
abstract final class ArtworkPalette {
  static const List<_ArtTone> _tones = [
    // Midnight Sapphire (Antigravity Blue)
    _ArtTone(
      glow: Color(0x6B6EA8FE),
      start: Color(0xFF1A2438),
      end: Color(0xFF0D1119),
      ambient: Color(0x386EA8FE),
    ),
    // Smoked Indigo Plum
    _ArtTone(
      glow: Color(0x57A78BFA),
      start: Color(0xFF211B31),
      end: Color(0xFF101118),
      ambient: Color(0x36A78BFA),
    ),
    // Obsidian Warm Bronze
    _ArtTone(
      glow: Color(0x52E5C07B),
      start: Color(0xFF27221B),
      end: Color(0xFF111216),
      ambient: Color(0x33E5C07B),
    ),
    // Deep Glacial Cyan
    _ArtTone(
      glow: Color(0x4D38BDF8),
      start: Color(0xFF142530),
      end: Color(0xFF0E1217),
      ambient: Color(0x3338BDF8),
    ),
    // Velvet Slate Rose
    _ArtTone(
      glow: Color(0x47F472B6),
      start: Color(0xFF2B1924),
      end: Color(0xFF101117),
      ambient: Color(0x30F472B6),
    ),
    // Forest Obsidian Emerald
    _ArtTone(
      glow: Color(0x4534D399),
      start: Color(0xFF132620),
      end: Color(0xFF0E1216),
      ambient: Color(0x2E34D399),
    ),
  ];

  static const _ArtTone _youtubeTone = _ArtTone(
    glow: Color(0x52F87171),
    start: Color(0xFF29181B),
    end: Color(0xFF111217),
    ambient: Color(0x33F87171),
  );

  static _ArtTone _pick(String? seed, {bool isYouTube = false}) {
    if (isYouTube) return _youtubeTone;
    if (seed == null || seed.isEmpty) return _tones.first;
    var hash = 0;
    for (final code in seed.codeUnits) {
      hash = (hash * 31 + code) & 0x7fffffff;
    }
    return _tones[hash % _tones.length];
  }

  static Color ambientTint(String? seed, {bool isYouTube = false}) =>
      _pick(seed, isYouTube: isYouTube).ambient;
}

class ArtworkBox extends StatelessWidget {
  const ArtworkBox({
    super.key,
    required this.artworkPath,
    this.seed,
    this.size = 48,
    this.borderRadius = 10,
    this.icon = Icons.music_note_rounded,
    this.isCircle = false,
    this.isPlaying = false,
    this.isYouTube = false,
    this.showShadow = false,
  });

  final String? artworkPath;
  final String? seed;
  final double size;
  final double borderRadius;
  final IconData icon;
  final bool isCircle;
  final bool isPlaying;
  final bool isYouTube;
  final bool showShadow;

  @override
  Widget build(BuildContext context) {
    final hasFile = artworkPath != null &&
        artworkPath!.isNotEmpty &&
        File(artworkPath!).existsSync();
    final radius = BorderRadius.circular(isCircle ? size / 2 : borderRadius);

    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        color: AppColors.surface,
        borderRadius: radius,
        boxShadow: showShadow
            ? [
                BoxShadow(
                  color: Colors.black.withValues(alpha: 0.55),
                  blurRadius: 42,
                  spreadRadius: -6,
                  offset: const Offset(0, 18),
                ),
              ]
            : null,
      ),
      child: ClipRRect(
        borderRadius: radius,
        child: Stack(
          fit: StackFit.expand,
          children: [
            if (hasFile)
              Image.file(
                File(artworkPath!),
                fit: BoxFit.cover,
                errorBuilder: (_, _, _) => _fallback(),
              )
            else
              _fallback(),
            if (isPlaying)
              Container(
                color: Colors.black.withValues(alpha: 0.48),
                alignment: Alignment.center,
                child: Icon(
                  Icons.equalizer_rounded,
                  size: (size * 0.44).clamp(16, 36),
                  color: AppColors.accent,
                ),
              ),
            // Crisp 1px specular hairline border inside artwork edges
            IgnorePointer(
              child: DecoratedBox(
                decoration: BoxDecoration(
                  borderRadius: radius,
                  border: Border.all(
                    color: Colors.white.withValues(alpha: 0.10),
                  ),
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _fallback() {
    final tone = ArtworkPalette._pick(seed, isYouTube: isYouTube);
    return DecoratedBox(
      decoration: BoxDecoration(
        gradient: LinearGradient(
          begin: Alignment.topLeft,
          end: Alignment.bottomRight,
          colors: [tone.start, tone.end],
        ),
      ),
      child: DecoratedBox(
        decoration: BoxDecoration(
          gradient: RadialGradient(
            center: const Alignment(-0.45, -0.55),
            radius: 1.05,
            colors: [tone.glow, Colors.transparent],
          ),
        ),
        child: Center(
          child: Icon(
            icon,
            size: (size * 0.42).clamp(16, 84),
            color: Colors.white.withValues(alpha: 0.72),
          ),
        ),
      ),
    );
  }
}
