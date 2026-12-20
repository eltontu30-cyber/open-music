import 'dart:io';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:open_music/models/music_models.dart';
import 'package:open_music/services/engine_client.dart';
import 'package:path/path.dart' as p;

String? _findFfiBridgeDll() {
  final candidates = [
    p.normalize(p.join(Directory.current.path, '..', 'target', 'release', 'ffi_bridge.dll')),
    p.normalize(p.join(Directory.current.path, '..', 'target', 'debug', 'ffi_bridge.dll')),
    p.normalize(p.join(Directory.current.path, 'build', 'windows', 'x64', 'runner', 'Release', 'ffi_bridge.dll')),
    p.normalize(p.join(Directory.current.path, 'build', 'windows', 'x64', 'runner', 'Debug', 'ffi_bridge.dll')),
  ];
  File? newest;
  DateTime? newestMtime;
  for (final candidate in candidates) {
    final file = File(candidate);
    if (!file.existsSync()) continue;
    final mtime = file.lastModifiedSync();
    if (newestMtime == null || mtime.isAfter(newestMtime)) {
      newest = file;
      newestMtime = mtime;
    }
  }
  return newest?.path;
}

void _writeDemoWav(String filePath) {
  const sampleRate = 44100;
  const frames = 2205;
  const dataSize = frames * 4;
  final bytes = ByteData(44 + dataSize);
  void writeAscii(int offset, String s) {
    for (var i = 0; i < s.length; i++) {
      bytes.setUint8(offset + i, s.codeUnitAt(i));
    }
  }

  writeAscii(0, 'RIFF');
  bytes.setUint32(4, 36 + dataSize, Endian.little);
  writeAscii(8, 'WAVEfmt ');
  bytes.setUint32(16, 16, Endian.little);
  bytes.setUint16(20, 1, Endian.little);
  bytes.setUint16(22, 2, Endian.little);
  bytes.setUint32(24, sampleRate, Endian.little);
  bytes.setUint32(28, sampleRate * 4, Endian.little);
  bytes.setUint16(32, 4, Endian.little);
  bytes.setUint16(34, 16, Endian.little);
  writeAscii(36, 'data');
  bytes.setUint32(40, dataSize, Endian.little);
  File(filePath).writeAsBytesSync(bytes.buffer.asUint8List());
}

void main() {
  test('InMemorySecureTokenStore read/write round-trip', () async {
    final store = InMemorySecureTokenStore();
    expect(await store.read(), isNull);
    await store.write('[{"source_id":"s1","token_json":"{}"}]');
    expect(await store.read(), '[{"source_id":"s1","token_json":"{}"}]');
  });

  test('RustFfiEngineClient smoke test against native ffi_bridge.dll', () async {
    final dllPath = _findFfiBridgeDll();
    if (dllPath == null) {
      // Skipped cleanly when native DLL has not been built yet in pure Dart test runs.
      return;
    }

    final tmpRoot = Directory.systemTemp.createTempSync('open_music_ffi_smoke_');
    final dataDir = Directory(p.join(tmpRoot.path, 'data'))..createSync();
    final musicDir = Directory(p.join(tmpRoot.path, 'music'))..createSync();
    _writeDemoWav(p.join(musicDir.path, 'smoke_tone.wav'));

    try {
      final client = await RustFfiEngineClient.create(
        dataDir: dataDir.path,
        externalLibrary: ExternalLibrary.open(dllPath),
      );

      await client.addLocalSource('Smoke Local', musicDir.path);
      expect(client.sources.length, 1);
      expect(client.tracks.length, 1);
      expect(client.tracks.first.title, 'smoke_tone');

      final pl = await client.createPlaylist('Smoke Playlist');
      await client.addTrackToPlaylist(pl.id, client.tracks.first.id);
      final plTracks = await client.loadPlaylistTracks(pl.id);
      expect(plTracks.length, 1);

      await client.setQueue(client.tracks, startIndex: 0);
      expect(client.playback.queue.tracks.length, 1);

      // Phase 3A native FFI DSP, queue & context persistence smoke checks
      await client.setReplayGainConfig(
        const ReplayGainConfig(
          mode: ReplayGainMode.track,
          preampDb: 1.0,
          fallbackPreampDb: -4.0,
          preventClipping: true,
        ),
      );
      expect(client.playback.dsp.replayGain.mode, ReplayGainMode.track);

      await client.selectEqPreset('bass_boost');
      expect(client.playback.dsp.equalizer.enabled, isTrue);
      expect(client.playback.dsp.activePresetId, 'bass_boost');

      await client.setEqualizerConfig(
        client.playback.dsp.equalizer.copyWith(balance: -0.25),
      );
      expect(client.playback.dsp.equalizer.balance, closeTo(-0.25, 1e-5));

      await client.setPlaybackSpeed(1.25);
      expect(client.playback.playbackSpeed, closeTo(1.25, 1e-5));

      final smokeTrack = client.tracks.first;
      await client.playNext(smokeTrack);
      expect(client.playback.queue.tracks.length, 2);
      await client.enqueueTrack(smokeTrack);
      expect(client.playback.queue.tracks.length, 3);
      await client.setPlaybackContext(
        const PlaybackContext(
          type: 'playlist',
          id: 'pl-smoke',
          label: 'Smoke Playlist',
        ),
      );
      expect(client.playback.context?.label, 'Smoke Playlist');
      await client.persistSessionNow();

      // Cold-start reopen against the same dataDir must restore queue, context, speed, and EQ
      client.dispose();
      final reopened = await RustFfiEngineClient.create(
        dataDir: dataDir.path,
        externalLibrary: ExternalLibrary.open(dllPath),
      );
      expect(reopened.playback.queue.tracks.length, 3);
      expect(reopened.playback.context?.label, 'Smoke Playlist');
      expect(reopened.playback.playbackSpeed, closeTo(1.25, 1e-5));
      expect(reopened.playback.dsp.equalizer.enabled, isTrue);
      expect(reopened.playback.dsp.equalizer.balance, closeTo(-0.25, 1e-5));
      expect(reopened.playback.state, PlaybackState.paused);

      await reopened.clearQueue();
      expect(reopened.playback.queue.tracks, isEmpty);
      expect(reopened.playback.context, isNull);

      await reopened.deleteSource(reopened.sources.first.id);
      expect(reopened.tracks, isEmpty);

      const vaultStore = RustVaultTokenStore();
      await vaultStore.write('[{"source_id":"s1","token_json":"{}"}]');
      expect(
        await vaultStore.read(),
        '[{"source_id":"s1","token_json":"{}"}]',
      );
      expect(
        File(p.join(dataDir.path, 'cloud_tokens.vault')).existsSync(),
        isTrue,
      );
      reopened.dispose();
    } finally {
      try {
        if (tmpRoot.existsSync()) {
          tmpRoot.deleteSync(recursive: true);
        }
      } catch (_) {
        // SQLite WAL files remain open in the global Rust app instance on Windows.
      }
    }
  });
}
