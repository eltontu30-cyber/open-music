import 'dart:io';

import 'package:material_ui/material_ui.dart';

class ArtworkBox extends StatelessWidget {
  const ArtworkBox({
    super.key,
    required this.artworkPath,
    this.size = 48,
    this.borderRadius = 8,
    this.icon = Icons.music_note_rounded,
  });

  final String? artworkPath;
  final double size;
  final double borderRadius;
  final IconData icon;

  @override
  Widget build(BuildContext context) {
    final cs = Theme.of(context).colorScheme;
    final hasFile = artworkPath != null &&
        artworkPath!.isNotEmpty &&
        File(artworkPath!).existsSync();

    return ClipRRect(
      borderRadius: BorderRadius.circular(borderRadius),
      child: SizedBox(
        width: size,
        height: size,
        child: hasFile
            ? Image.file(
                File(artworkPath!),
                fit: BoxFit.cover,
                errorBuilder: (_, _, _) => _fallback(cs),
              )
            : _fallback(cs),
      ),
    );
  }

  Widget _fallback(ColorScheme cs) {
    return Container(
      decoration: BoxDecoration(
        gradient: LinearGradient(
          begin: Alignment.topLeft,
          end: Alignment.bottomRight,
          colors: [
            cs.primaryContainer.withValues(alpha: 0.7),
            cs.secondaryContainer.withValues(alpha: 0.45),
          ],
        ),
      ),
      child: Icon(icon, size: size * 0.48, color: cs.onPrimaryContainer),
    );
  }
}
