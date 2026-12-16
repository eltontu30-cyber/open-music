import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'package:open_music/main.dart';
import 'package:open_music/models/music_models.dart';
import 'package:open_music/services/engine_client.dart';
import 'package:open_music/services/youtube_iframe_player.dart';

class _RecordingHost implements YouTubePlayerHost {
  Uri? openedUrl;
  int openCalls = 0;
  int closeCalls = 0;

  @override
  Future<void> openOrFocus(Uri playerUrl) async {
    openedUrl = playerUrl;
    openCalls += 1;
  }

  @override
  Future<void> close() async {
    closeCalls += 1;
  }
}

class _YouTubeDemoEngineClient extends InMemoryEngineClient {
  int reopenCalls = 0;

  @override
  List<MusicSource> get sources => [
        ...super.sources,
        const MusicSource(
          id: 'src-yt-demo',
          kind: SourceKind.youtube,
          name: 'YouTube Official Mix',
          endpoint: 'https://www.youtube.com',
          trackCount: 1,
        ),
      ];

  @override
  Future<void> reopenYouTubePlayerWindow() async {
    reopenCalls += 1;
  }
}

void main() {
  test(
    'YouTubeOfficialPlayer serves official IFrame HTML and bridges WebSocket commands/events',
    () async {
      final host = _RecordingHost();
      final player = YouTubeOfficialPlayer(host: host);
      addTearDown(player.dispose);

      final receivedEvents = <YouTubePlayerEvent>[];
      final eventSub = player.events.listen(receivedEvents.add);
      addTearDown(eventSub.cancel);

      await player.loadAndPlay('kPa7bsKwL-c', volume: 0.7);
      expect(host.openCalls, 1);
      final playerUrl = host.openedUrl!;
      expect(playerUrl.host, '127.0.0.1');
      expect(playerUrl.path, '/player');

      // Verify GET /player serves the official YouTube IFrame API page over raw TCP
      // (bypasses TestWidgetsFlutterBinding HttpClient override when present).
      final sock = await Socket.connect(
        InternetAddress.loopbackIPv4,
        playerUrl.port,
      );
      sock.write(
        'GET /player HTTP/1.1\r\nHost: 127.0.0.1:${playerUrl.port}\r\nConnection: close\r\n\r\n',
      );
      await sock.flush();
      final rawHtml = await sock
          .map((chunk) => utf8.decode(chunk, allowMalformed: true))
          .join();
      await sock.close();
      expect(rawHtml, contains('HTTP/1.1 200 OK'));
      expect(rawHtml, contains('https://www.youtube.com/iframe_api'));
      expect(rawHtml, contains('strict-origin-when-cross-origin'));

      // Connect a real loopback WebSocket client simulating the embedded player JS.
      final wsUrl = 'ws://127.0.0.1:${playerUrl.port}/ws';
      final ws = await WebSocket.connect(wsUrl);
      addTearDown(ws.close);

      final receivedCmds = <Map<String, dynamic>>[];
      final loadSeen = Completer<void>();
      final seekSeen = Completer<void>();
      final pauseSeen = Completer<void>();

      ws.listen((dynamic raw) {
        final msg = jsonDecode(raw as String) as Map<String, dynamic>;
        receivedCmds.add(msg);
        if (msg['cmd'] == 'load' && !loadSeen.isCompleted) {
          loadSeen.complete();
        } else if (msg['cmd'] == 'seek' && !seekSeen.isCompleted) {
          seekSeen.complete();
        } else if (msg['cmd'] == 'pause' && !pauseSeen.isCompleted) {
          pauseSeen.complete();
        }
      });

      // Notify player ready -> Flutter flushes volume + load videoId automatically.
      ws.add(jsonEncode({'type': 'ready'}));
      await loadSeen.future.timeout(const Duration(seconds: 3));

      final loadCmd = receivedCmds.firstWhere((m) => m['cmd'] == 'load');
      expect(loadCmd['videoId'], 'kPa7bsKwL-c');
      expect(loadCmd['volume'], 70);

      // Simulate playback state, progress tick, and ended events from IFrame player.
      ws.add(jsonEncode({'type': 'state', 'state': 'playing'}));
      ws.add(
        jsonEncode({
          'type': 'progress',
          'positionMs': 12345,
          'durationMs': 253000,
          'bufferedFraction': 0.42,
        }),
      );
      ws.add(jsonEncode({'type': 'state', 'state': 'ended'}));

      await player.seekMs(45000);
      await seekSeen.future.timeout(const Duration(seconds: 3));
      final seekCmd = receivedCmds.firstWhere((m) => m['cmd'] == 'seek');
      expect(seekCmd['seconds'], 45.0);

      await player.pause();
      await pauseSeen.future.timeout(const Duration(seconds: 3));

      await Future<void>.delayed(const Duration(milliseconds: 50));
      expect(
        receivedEvents.any(
          (e) => e.type == 'state' && e.state == PlaybackState.playing,
        ),
        isTrue,
      );
      expect(
        receivedEvents.any(
          (e) =>
              e.type == 'progress' &&
              e.positionMs == 12345 &&
              e.durationMs == 253000,
        ),
        isTrue,
      );
      expect(receivedEvents.any((e) => e.type == 'ended'), isTrue);
    },
  );

  testWidgets(
    'NowPlayingPage renders Official YouTube stage and reopen action for YouTube tracks',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(1200, 800);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);

      final engine = _YouTubeDemoEngineClient();
      const ytTrack = MusicTrack(
        id: 'trk-yt-1',
        sourceId: 'src-yt-demo',
        remoteKey: 'kPa7bsKwL-c',
        title: 'Die With A Smile',
        artist: 'Lady Gaga & Bruno Mars',
        durationMs: 253000,
        codec: 'AAC',
      );
      await engine.playTrack(ytTrack, queue: const [ytTrack]);

      await tester.pumpWidget(OpenMusicRootApp(engine: engine));
      await tester.pumpAndSettle();

      // Bottom Now Playing bar labels the track as official YouTube player.
      expect(find.textContaining('YouTube 官方播放器'), findsOneWidget);

      // Tap Now Playing bar to open Now Playing Detail Page.
      await tester.tap(find.text('Die With A Smile'));
      await tester.pumpAndSettle();

      expect(find.text('正在播放'), findsOneWidget);
      expect(find.text('YouTube 官方播放器'), findsOneWidget);
      expect(find.text('显示 / 重开 YouTube 官方播放器窗口'), findsOneWidget);

      await tester.tap(find.text('显示 / 重开 YouTube 官方播放器窗口'));
      await tester.pump();
      expect(engine.reopenCalls, 1);
    },
  );
}
