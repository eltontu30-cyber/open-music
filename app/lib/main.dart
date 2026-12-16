import 'package:flutter/material.dart';

import 'models/music_models.dart';
import 'services/engine_client.dart';

void main() {
  runApp(OpenMusicRootApp(engine: InMemoryEngineClient()));
}

class OpenMusicRootApp extends StatelessWidget {
  const OpenMusicRootApp({super.key, required this.engine});

  final OpenMusicEngineClient engine;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'Open Music',
      debugShowCheckedModeBanner: false,
      themeMode: ThemeMode.dark,
      darkTheme: ThemeData(
        useMaterial3: true,
        brightness: Brightness.dark,
        colorSchemeSeed: const Color(0xFF4F8CFF),
        scaffoldBackgroundColor: const Color(0xFF0E1117),
      ),
      home: OpenMusicShell(engine: engine),
    );
  }
}

class OpenMusicShell extends StatefulWidget {
  const OpenMusicShell({super.key, required this.engine});

  final OpenMusicEngineClient engine;

  @override
  State<OpenMusicShell> createState() => _OpenMusicShellState();
}

class _OpenMusicShellState extends State<OpenMusicShell> {
  int _selectedIndex = 0;
  String _searchQuery = '';

  @override
  Widget build(BuildContext context) {
    final isWide = MediaQuery.of(context).size.width >= 720;

    return AnimatedBuilder(
      animation: widget.engine,
      builder: (context, _) {
        final content = _selectedIndex == 0
            ? _LibraryView(
                engine: widget.engine,
                searchQuery: _searchQuery,
                onSearchChanged: (v) => setState(() => _searchQuery = v),
              )
            : _SourcesView(engine: widget.engine);

        return Scaffold(
          body: Column(
            children: [
              Expanded(
                child: Row(
                  children: [
                    if (isWide)
                      NavigationRail(
                        selectedIndex: _selectedIndex,
                        onDestinationSelected: (i) =>
                            setState(() => _selectedIndex = i),
                        labelType: NavigationRailLabelType.all,
                        leading: const Padding(
                          padding: EdgeInsets.symmetric(vertical: 16),
                          child: Icon(Icons.graphic_eq, size: 30),
                        ),
                        destinations: const [
                          NavigationRailDestination(
                            icon: Icon(Icons.library_music_outlined),
                            selectedIcon: Icon(Icons.library_music),
                            label: Text('曲库'),
                          ),
                          NavigationRailDestination(
                            icon: Icon(Icons.cloud_outlined),
                            selectedIcon: Icon(Icons.cloud),
                            label: Text('音源'),
                          ),
                        ],
                      ),
                    Expanded(child: SafeArea(child: content)),
                  ],
                ),
              ),
              _NowPlayingBar(engine: widget.engine),
            ],
          ),
          bottomNavigationBar: isWide
              ? null
              : NavigationBar(
                  selectedIndex: _selectedIndex,
                  onDestinationSelected: (i) =>
                      setState(() => _selectedIndex = i),
                  destinations: const [
                    NavigationDestination(
                      icon: Icon(Icons.library_music_outlined),
                      selectedIcon: Icon(Icons.library_music),
                      label: '曲库',
                    ),
                    NavigationDestination(
                      icon: Icon(Icons.cloud_outlined),
                      selectedIcon: Icon(Icons.cloud),
                      label: '音源',
                    ),
                  ],
                ),
        );
      },
    );
  }
}

class _LibraryView extends StatelessWidget {
  const _LibraryView({
    required this.engine,
    required this.searchQuery,
    required this.onSearchChanged,
  });

  final OpenMusicEngineClient engine;
  final String searchQuery;
  final ValueChanged<String> onSearchChanged;

  @override
  Widget build(BuildContext context) {
    final tracks = engine.searchTracks(searchQuery);
    final currentId = engine.playback.currentTrack?.id;

    return Padding(
      padding: const EdgeInsets.all(20),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Text(
                'Open Music',
                style: Theme.of(context).textTheme.headlineSmall?.copyWith(
                  fontWeight: FontWeight.w700,
                ),
              ),
              const SizedBox(width: 12),
              const Chip(label: Text('Rust Lossless Core')),
            ],
          ),
          const SizedBox(height: 16),
          TextField(
            decoration: const InputDecoration(
              prefixIcon: Icon(Icons.search),
              hintText: '搜索曲名、艺术家、专辑 (SQLite FTS5)...',
              border: OutlineInputBorder(),
              isDense: true,
            ),
            onChanged: onSearchChanged,
          ),
          const SizedBox(height: 16),
          Expanded(
            child: ListView.separated(
              itemCount: tracks.length,
              separatorBuilder: (_, __) => const Divider(height: 1),
              itemBuilder: (context, index) {
                final track = tracks[index];
                final isCurrent = track.id == currentId;
                return ListTile(
                  selected: isCurrent,
                  leading: CircleAvatar(
                    child: Icon(
                      isCurrent ? Icons.equalizer : Icons.music_note_rounded,
                    ),
                  ),
                  title: Text(track.title),
                  subtitle: Text(
                    '${track.artist ?? "Unknown Artist"} · ${track.album ?? "Single"}',
                  ),
                  trailing: Container(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 8,
                      vertical: 4,
                    ),
                    decoration: BoxDecoration(
                      color: Theme.of(
                        context,
                      ).colorScheme.primaryContainer.withValues(alpha: 0.35),
                      borderRadius: BorderRadius.circular(6),
                    ),
                    child: Text(
                      track.audioQualityLabel,
                      style: Theme.of(context).textTheme.labelSmall,
                    ),
                  ),
                  onTap: () => engine.playTrack(track),
                );
              },
            ),
          ),
        ],
      ),
    );
  }
}

class _SourcesView extends StatelessWidget {
  const _SourcesView({required this.engine});

  final OpenMusicEngineClient engine;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.all(20),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            mainAxisAlignment: MainAxisAlignment.spaceBetween,
            children: [
              Text(
                '音源管理',
                style: Theme.of(context).textTheme.headlineSmall?.copyWith(
                  fontWeight: FontWeight.w700,
                ),
              ),
              FilledButton.icon(
                onPressed: () => _showAddWebDavDialog(context),
                icon: const Icon(Icons.add),
                label: const Text('添加 WebDAV'),
              ),
            ],
          ),
          const SizedBox(height: 12),
          const Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              Chip(label: Text('Phase 1: Local + WebDAV')),
              Chip(label: Text('Phase 2: Google Drive / OneDrive / Dropbox / S3')),
              Chip(label: Text('Phase 2 Plugin: YouTube Playlists')),
            ],
          ),
          const SizedBox(height: 16),
          Expanded(
            child: ListView.builder(
              itemCount: engine.sources.length,
              itemBuilder: (context, index) {
                final src = engine.sources[index];
                return Card(
                  child: ListTile(
                    leading: Icon(
                      src.kind == SourceKind.local
                          ? Icons.folder_rounded
                          : Icons.cloud_queue_rounded,
                    ),
                    title: Text(src.name),
                    subtitle: Text('${src.kind.label} · ${src.endpoint}'),
                    trailing: Text('${src.trackCount} 首'),
                  ),
                );
              },
            ),
          ),
        ],
      ),
    );
  }

  Future<void> _showAddWebDavDialog(BuildContext context) async {
    final nameCtrl = TextEditingController(text: 'My WebDAV NAS');
    final urlCtrl = TextEditingController(text: 'https://nas.example.com/dav');
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('添加 WebDAV 音源'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            TextField(
              controller: nameCtrl,
              decoration: const InputDecoration(labelText: '显示名称'),
            ),
            TextField(
              controller: urlCtrl,
              decoration: const InputDecoration(labelText: 'WebDAV 地址'),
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
            child: const Text('保存'),
          ),
        ],
      ),
    );
    if (confirmed == true) {
      await engine.addWebDavSource(nameCtrl.text.trim(), urlCtrl.text.trim());
    }
  }
}

class _NowPlayingBar extends StatelessWidget {
  const _NowPlayingBar({required this.engine});

  final OpenMusicEngineClient engine;

  @override
  Widget build(BuildContext context) {
    final snap = engine.playback;
    final track = snap.currentTrack;
    final isPlaying = snap.state == PlaybackState.playing;
    final maxMs = (snap.durationMs > 0 ? snap.durationMs : 1).toDouble();
    final curMs = snap.positionMs.clamp(0, maxMs.toInt()).toDouble();

    return Material(
      color: const Color(0xFF161B22),
      elevation: 8,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
        child: Row(
          children: [
            Expanded(
              flex: 3,
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  Text(
                    track?.title ?? '未在播放 — 点击曲库曲目开始无损串流',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(fontWeight: FontWeight.w600),
                  ),
                  if (track != null)
                    Text(
                      '${track.artist ?? "Unknown"} · ${track.audioQualityLabel}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: Theme.of(context).textTheme.bodySmall,
                    ),
                ],
              ),
            ),
            IconButton(
              tooltip: isPlaying ? '暂停' : '播放',
              icon: Icon(
                isPlaying
                    ? Icons.pause_circle_filled_rounded
                    : Icons.play_circle_filled_rounded,
                size: 36,
              ),
              onPressed: track == null ? null : engine.togglePlayPause,
            ),
            Expanded(
              flex: 4,
              child: Slider(
                value: curMs,
                max: maxMs,
                onChanged: track == null
                    ? null
                    : (v) => engine.seekMs(v.round()),
              ),
            ),
          ],
        ),
      ),
    );
  }
}
