import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../services/audio_handler.dart';
import '../services/engine_client.dart';

final engineClientProvider = Provider<OpenMusicEngineClient>(
  (ref) => throw UnimplementedError('engineClientProvider must be overridden'),
);

final audioHandlerProvider = Provider<OpenMusicAudioHandler?>((ref) => null);

class LibrarySearchNotifier extends Notifier<String> {
  @override
  String build() => '';

  void setQuery(String query) {
    state = query;
  }
}

final librarySearchQueryProvider =
    NotifierProvider<LibrarySearchNotifier, String>(LibrarySearchNotifier.new);

class SelectedPlaylistNotifier extends Notifier<String?> {
  @override
  String? build() => null;

  void select(String? playlistId) {
    state = playlistId;
  }
}

final selectedPlaylistIdProvider =
    NotifierProvider<SelectedPlaylistNotifier, String?>(
  SelectedPlaylistNotifier.new,
);

/// Filter pill choices on the YouTube Music-inspired Home screen.
enum HomeFilter {
  all('全部'),
  hiRes('Hi-Res 无损'),
  local('本地'),
  webdav('WebDAV'),
  cloud('云盘'),
  youtube('YouTube');

  const HomeFilter(this.label);
  final String label;
}

class HomeFilterNotifier extends Notifier<HomeFilter> {
  @override
  HomeFilter build() => HomeFilter.all;

  void select(HomeFilter filter) {
    state = filter;
  }
}

final homeFilterProvider =
    NotifierProvider<HomeFilterNotifier, HomeFilter>(HomeFilterNotifier.new);

/// Unified Library horizontal category pills (Songs / Playlists / Albums / Singers).
enum LibraryCategory {
  tracks('歌曲'),
  playlists('歌单'),
  albums('专辑'),
  singers('歌手');

  const LibraryCategory(this.label);
  final String label;
}

class LibraryCategoryNotifier extends Notifier<LibraryCategory> {
  @override
  LibraryCategory build() => LibraryCategory.tracks;

  void select(LibraryCategory category) {
    state = category;
  }
}

final libraryCategoryProvider =
    NotifierProvider<LibraryCategoryNotifier, LibraryCategory>(
  LibraryCategoryNotifier.new,
);
