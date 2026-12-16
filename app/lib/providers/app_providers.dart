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
