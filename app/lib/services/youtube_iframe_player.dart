import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:path/path.dart' as p;
import 'package:path_provider/path_provider.dart';
import 'package:url_launcher/url_launcher.dart';

import '../models/music_models.dart';

/// Event emitted by the official YouTube IFrame Player bridge back to Flutter.
class YouTubePlayerEvent {
  const YouTubePlayerEvent({
    required this.type,
    this.state,
    this.positionMs,
    this.durationMs,
    this.bufferedFraction,
    this.errorMessage,
  });

  final String type; // 'ready' | 'state' | 'progress' | 'ended' | 'error'
  final PlaybackState? state;
  final int? positionMs;
  final int? durationMs;
  final double? bufferedFraction;
  final String? errorMessage;
}

/// Abstract host that presents the local official YouTube IFrame Player URL on
/// each platform (iOS native `WKWebView`, Windows Edge App-Mode mini-window,
/// or injectable fake in unit tests).
abstract class YouTubePlayerHost {
  Future<void> openOrFocus(Uri playerUrl);
  Future<void> close();
}

/// Abstract controller interface for official YouTube IFrame playback.
abstract class YouTubeOfficialPlayerController {
  Stream<YouTubePlayerEvent> get events;
  bool get isHostConnected;
  Uri? get playerUrl;

  Future<void> loadAndPlay(String videoId, {double volume = 0.85});
  Future<void> play();
  Future<void> pause();
  Future<void> stop();
  Future<void> seekMs(int positionMs);
  Future<void> setVolume(double volume);
  Future<void> reopenHostWindow();
  Future<void> dispose();
}

/// Platform host launcher:
/// - iOS: loads `playerUrl` into the persistent native `WKWebView` managed by
///   `AppDelegate.swift` (`dev.openmusic.openMusic/ios_native` -> `loadYouTubePlayer`).
/// - Windows: launches a sleek chromeless Microsoft Edge app-mode mini-player
///   window (`--app=<url> --autoplay-policy=no-user-gesture-required`) with zero
///   ATL/WebView2-SDK compile dependencies.
/// - macOS/Linux: falls back to Chrome/Chromium app-mode or system browser.
class DefaultYouTubePlayerHost implements YouTubePlayerHost {
  static const MethodChannel _iosChannel = MethodChannel(
    'dev.openmusic.openMusic/ios_native',
  );

  Process? _desktopProcess;
  Uri? _loadedIosUrl;

  @override
  Future<void> openOrFocus(Uri playerUrl) async {
    if (kIsWeb) return;

    if (Platform.isIOS) {
      if (_loadedIosUrl == playerUrl) return;
      try {
        await _iosChannel.invokeMethod<void>('loadYouTubePlayer', <String, Object>{
          'url': playerUrl.toString(),
        });
        _loadedIosUrl = playerUrl;
      } on MissingPluginException {
        // Ignore in headless unit tests.
      }
      return;
    }

    if (Platform.isWindows) {
      final existing = _desktopProcess;
      if (existing != null) {
        // Still running; no need to open a second window.
        return;
      }
      final browserExe = _findWindowsBrowserExe();
      if (browserExe != null) {
        final profileDir = await _desktopProfileDir();
        final proc = await Process.start(
          browserExe,
          <String>[
            '--app=${playerUrl.toString()}',
            '--window-size=460,330',
            '--autoplay-policy=no-user-gesture-required',
            '--disable-features=msEdgeSidebarV2',
            '--user-data-dir=$profileDir',
            '--no-first-run',
            '--no-default-browser-check',
          ],
          mode: ProcessStartMode.normal,
        );
        _desktopProcess = proc;
        unawaited(
          proc.exitCode.then((_) {
            if (identical(_desktopProcess, proc)) {
              _desktopProcess = null;
            }
          }),
        );
        return;
      }
    }

    await launchUrl(playerUrl, mode: LaunchMode.externalApplication);
  }

  @override
  Future<void> close() async {
    if (kIsWeb) return;
    if (Platform.isIOS) {
      _loadedIosUrl = null;
      try {
        await _iosChannel.invokeMethod<void>('unloadYouTubePlayer');
      } on MissingPluginException {
        // Ignore in headless unit tests.
      }
      return;
    }

    final proc = _desktopProcess;
    _desktopProcess = null;
    if (proc != null) {
      try {
        proc.kill();
      } catch (_) {}
    }
  }

  static String? _findWindowsBrowserExe() {
    const candidates = <String>[
      r'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe',
      r'C:\Program Files\Microsoft\Edge\Application\msedge.exe',
      r'C:\Program Files\Google\Chrome\Application\chrome.exe',
      r'C:\Program Files (x86)\Google\Chrome\Application\chrome.exe',
    ];
    for (final path in candidates) {
      if (File(path).existsSync()) {
        return path;
      }
    }
    return null;
  }

  static Future<String> _desktopProfileDir() async {
    try {
      final support = await getApplicationSupportDirectory();
      final dir = Directory(p.join(support.path, 'open_music', 'yt_webview_profile'));
      if (!dir.existsSync()) {
        dir.createSync(recursive: true);
      }
      return dir.path;
    } catch (_) {
      final dir = Directory(
        p.join(Directory.systemTemp.path, 'open_music_yt_profile'),
      );
      if (!dir.existsSync()) {
        dir.createSync(recursive: true);
      }
      return dir.path;
    }
  }
}

/// Official YouTube IFrame Player controller backed by a local loopback HTTP +
/// WebSocket bridge (`http://127.0.0.1:<port>/player` + `/ws`).
///
/// Serves the official YouTube IFrame Player API (`https://www.youtube.com/iframe_api`)
/// over a real HTTP origin (preventing YouTube Error 153 on `file://`/`about:blank`)
/// and synchronizes play/pause/seek/volume/ended events in real time.
class YouTubeOfficialPlayer implements YouTubeOfficialPlayerController {
  YouTubeOfficialPlayer({YouTubePlayerHost? host})
      : _host = host ?? DefaultYouTubePlayerHost();

  final YouTubePlayerHost _host;
  final StreamController<YouTubePlayerEvent> _eventsController =
      StreamController<YouTubePlayerEvent>.broadcast();

  HttpServer? _server;
  WebSocket? _socket;
  bool _playerReady = false;
  bool _disposed = false;

  String? _currentVideoId;
  bool _wantPlaying = false;
  double _volume = 0.85;
  int? _pendingSeekMs;

  @override
  Stream<YouTubePlayerEvent> get events => _eventsController.stream;

  @override
  bool get isHostConnected => _socket != null;

  @override
  Uri? get playerUrl {
    final server = _server;
    if (server == null) return null;
    return Uri.parse('http://127.0.0.1:${server.port}/player');
  }

  Future<Uri> ensureServerStarted() async {
    final existing = _server;
    if (existing != null) {
      return Uri.parse('http://127.0.0.1:${existing.port}/player');
    }
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    _server = server;
    server.listen(_handleHttpRequest);
    return Uri.parse('http://127.0.0.1:${server.port}/player');
  }

  Future<void> _handleHttpRequest(HttpRequest req) async {
    try {
      if (req.uri.path == '/ws' &&
          WebSocketTransformer.isUpgradeRequest(req)) {
        final ws = await WebSocketTransformer.upgrade(req);
        await _attachSocket(ws);
        return;
      }

      if (req.uri.path == '/player' || req.uri.path == '/') {
        req.response.statusCode = HttpStatus.ok;
        req.response.headers.contentType = ContentType.html;
        req.response.headers.set('Cache-Control', 'no-store');
        req.response.write(buildPlayerHtml());
        await req.response.close();
        return;
      }

      req.response
        ..statusCode = HttpStatus.notFound
        ..write('Not Found');
      await req.response.close();
    } catch (_) {
      try {
        await req.response.close();
      } catch (_) {}
    }
  }

  Future<void> _attachSocket(WebSocket ws) async {
    final previous = _socket;
    _socket = ws;
    _playerReady = false;
    if (previous != null) {
      try {
        await previous.close();
      } catch (_) {}
    }

    ws.listen(
      (dynamic raw) {
        if (raw is! String) return;
        _handleClientMessage(raw);
      },
      onDone: () {
        if (identical(_socket, ws)) {
          _socket = null;
          _playerReady = false;
        }
      },
      onError: (_) {
        if (identical(_socket, ws)) {
          _socket = null;
          _playerReady = false;
        }
      },
    );
  }

  void _handleClientMessage(String raw) {
    if (_disposed) return;
    Map<String, dynamic> msg;
    try {
      msg = (jsonDecode(raw) as Map<String, dynamic>);
    } catch (_) {
      return;
    }

    final type = msg['type'] as String? ?? '';
    switch (type) {
      case 'ready':
        _playerReady = true;
        _eventsController.add(const YouTubePlayerEvent(type: 'ready'));
        _flushDesiredState();
      case 'state':
        final stateName = msg['state'] as String? ?? '';
        if (stateName == 'ended') {
          _wantPlaying = false;
          _eventsController.add(
            const YouTubePlayerEvent(
              type: 'ended',
              state: PlaybackState.idle,
            ),
          );
        } else {
          final mapped = switch (stateName) {
            'buffering' => PlaybackState.buffering,
            'playing' => PlaybackState.playing,
            'paused' => PlaybackState.paused,
            'stopped' => PlaybackState.stopped,
            _ => PlaybackState.idle,
          };
          if (mapped == PlaybackState.playing) {
            _wantPlaying = true;
          } else if (mapped == PlaybackState.paused ||
              mapped == PlaybackState.stopped) {
            _wantPlaying = false;
          }
          _eventsController.add(
            YouTubePlayerEvent(type: 'state', state: mapped),
          );
        }
      case 'progress':
        final pos = (msg['positionMs'] as num?)?.round();
        final dur = (msg['durationMs'] as num?)?.round();
        final buf = (msg['bufferedFraction'] as num?)?.toDouble();
        _eventsController.add(
          YouTubePlayerEvent(
            type: 'progress',
            positionMs: pos,
            durationMs: dur,
            bufferedFraction: buf,
          ),
        );
      case 'error':
        final code = msg['code'];
        final detail = msg['message'] as String? ??
            _describeYouTubeErrorCode(code is num ? code.toInt() : -1);
        _eventsController.add(
          YouTubePlayerEvent(
            type: 'error',
            state: PlaybackState.error,
            errorMessage: detail,
          ),
        );
    }
  }

  void _flushDesiredState() {
    if (!_playerReady || _socket == null) return;
    _sendCommand(<String, Object?>{
      'cmd': 'volume',
      'volume': (_volume * 100).round().clamp(0, 100),
    });
    final vid = _currentVideoId;
    if (vid != null && vid.isNotEmpty) {
      _sendCommand(<String, Object?>{
        'cmd': _wantPlaying ? 'load' : 'cue',
        'videoId': vid,
        'volume': (_volume * 100).round().clamp(0, 100),
        if (_pendingSeekMs != null) 'startSeconds': _pendingSeekMs! / 1000.0,
      });
      _pendingSeekMs = null;
    }
  }

  void _sendCommand(Map<String, Object?> payload) {
    final ws = _socket;
    if (ws == null) return;
    try {
      ws.add(jsonEncode(payload));
    } catch (_) {}
  }

  @override
  Future<void> loadAndPlay(String videoId, {double volume = 0.85}) async {
    _currentVideoId = videoId.trim();
    _wantPlaying = true;
    _volume = volume.clamp(0.0, 1.0);
    _pendingSeekMs = null;

    final url = await ensureServerStarted();
    await _host.openOrFocus(url);

    if (_playerReady && _socket != null) {
      _sendCommand(<String, Object?>{
        'cmd': 'load',
        'videoId': _currentVideoId,
        'volume': (_volume * 100).round().clamp(0, 100),
      });
    }
  }

  @override
  Future<void> play() async {
    _wantPlaying = true;
    if (_socket == null && _currentVideoId != null) {
      final url = await ensureServerStarted();
      await _host.openOrFocus(url);
      return;
    }
    if (_playerReady) {
      _sendCommand(const <String, Object?>{'cmd': 'play'});
    }
  }

  @override
  Future<void> pause() async {
    _wantPlaying = false;
    if (_playerReady) {
      _sendCommand(const <String, Object?>{'cmd': 'pause'});
    }
  }

  @override
  Future<void> stop() async {
    _wantPlaying = false;
    if (_playerReady) {
      _sendCommand(const <String, Object?>{'cmd': 'stop'});
    }
  }

  @override
  Future<void> seekMs(int positionMs) async {
    final clamped = positionMs < 0 ? 0 : positionMs;
    if (_playerReady && _socket != null) {
      _sendCommand(<String, Object?>{
        'cmd': 'seek',
        'seconds': clamped / 1000.0,
      });
    } else {
      _pendingSeekMs = clamped;
    }
  }

  @override
  Future<void> setVolume(double volume) async {
    _volume = volume.clamp(0.0, 1.0);
    if (_playerReady) {
      _sendCommand(<String, Object?>{
        'cmd': 'volume',
        'volume': (_volume * 100).round().clamp(0, 100),
      });
    }
  }

  @override
  Future<void> reopenHostWindow() async {
    final url = await ensureServerStarted();
    await _host.close();
    await _host.openOrFocus(url);
  }

  @override
  Future<void> dispose() async {
    _disposed = true;
    try {
      await _socket?.close();
    } catch (_) {}
    _socket = null;
    await _host.close();
    try {
      await _server?.close(force: true);
    } catch (_) {}
    _server = null;
    await _eventsController.close();
  }

  static String _describeYouTubeErrorCode(int code) {
    switch (code) {
      case 2:
        return 'YouTube 播放器参数无效 (Error 2)';
      case 5:
        return 'HTML5 播放器播放失败 (Error 5)';
      case 100:
        return '该 YouTube 视频不存在或已设为私享 (Error 100)';
      case 101:
      case 150:
        return '版权方禁止在嵌入式播放器播放此视频 (Error $code)';
      case 153:
        return 'YouTube 嵌入来源校验失败 (Error 153)';
      default:
        return 'YouTube 官方播放器错误 (Error $code)';
    }
  }

  /// Generates the self-contained HTML5 host page using the official YouTube
  /// IFrame Player API (`https://www.youtube.com/iframe_api`).
  static String buildPlayerHtml() {
    return r'''<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0, maximum-scale=1.0, user-scalable=no" />
  <meta name="referrer" content="strict-origin-when-cross-origin" />
  <title>Open Music · YouTube 官方播放器</title>
  <style>
    * { box-sizing: border-box; }
    html, body {
      margin: 0;
      padding: 0;
      width: 100%;
      height: 100%;
      background: #0e1117;
      color: #e6edf3;
      font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
      overflow: hidden;
      display: flex;
      flex-direction: column;
    }
    #stage {
      position: relative;
      flex: 1 1 auto;
      width: 100%;
      min-height: 200px;
      background: #000;
    }
    #player {
      position: absolute;
      inset: 0;
      width: 100%;
      height: 100%;
    }
    #status {
      padding: 6px 12px;
      font-size: 12px;
      color: #9ba3b4;
      background: #161b22;
      border-top: 1px solid #262c36;
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
  </style>
</head>
<body>
  <div id="stage"><div id="player"></div></div>
  <div id="status">正在连接 Open Music 官方 YouTube 播放器…</div>

  <script>
    (function () {
      const statusEl = document.getElementById('status');
      let player = null;
      let playerReady = false;
      let ws = null;
      let progressTimer = null;
      const pendingCommands = [];

      function setStatus(text) {
        statusEl.textContent = text;
      }

      function sendEvent(obj) {
        if (ws && ws.readyState === WebSocket.OPEN) {
          ws.send(JSON.stringify(obj));
        }
      }

      function applyCommand(msg) {
        if (!player || !playerReady) {
          pendingCommands.push(msg);
          return;
        }
        try {
          switch (msg.cmd) {
            case 'load':
              if (typeof msg.volume === 'number') player.setVolume(msg.volume);
              if (typeof msg.startSeconds === 'number') {
                player.loadVideoById({ videoId: msg.videoId, startSeconds: msg.startSeconds });
              } else {
                player.loadVideoById(msg.videoId);
              }
              setStatus('YouTube 官方播放中 · ' + msg.videoId);
              break;
            case 'cue':
              if (typeof msg.volume === 'number') player.setVolume(msg.volume);
              player.cueVideoById(msg.videoId);
              setStatus('已就绪 · ' + msg.videoId);
              break;
            case 'play':
              player.playVideo();
              break;
            case 'pause':
              player.pauseVideo();
              break;
            case 'stop':
              player.stopVideo();
              sendEvent({ type: 'state', state: 'stopped' });
              setStatus('已停止');
              break;
            case 'seek':
              if (typeof msg.seconds === 'number') {
                player.seekTo(msg.seconds, true);
              }
              break;
            case 'volume':
              if (typeof msg.volume === 'number') {
                player.setVolume(msg.volume);
              }
              break;
          }
        } catch (err) {
          sendEvent({ type: 'error', code: -1, message: String(err) });
        }
      }

      function connectWs() {
        const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
        ws = new WebSocket(proto + '//' + location.host + '/ws');
        ws.onopen = function () {
          setStatus('已连接 Open Music');
          if (playerReady) {
            sendEvent({ type: 'ready' });
          }
        };
        ws.onmessage = function (ev) {
          try {
            const msg = JSON.parse(ev.data);
            applyCommand(msg);
          } catch (_) {}
        };
        ws.onclose = function () {
          setStatus('与 Open Music 重连中…');
          setTimeout(connectWs, 1000);
        };
      }

      function startProgressLoop() {
        if (progressTimer) return;
        progressTimer = setInterval(function () {
          if (!player || !playerReady) return;
          try {
            const st = player.getPlayerState();
            if (st === YT.PlayerState.PLAYING || st === YT.PlayerState.BUFFERING || st === YT.PlayerState.PAUSED) {
              const cur = player.getCurrentTime() || 0;
              const dur = player.getDuration() || 0;
              const buf = player.getVideoLoadedFraction() || 0;
              sendEvent({
                type: 'progress',
                positionMs: Math.round(cur * 1000),
                durationMs: Math.round(dur * 1000),
                bufferedFraction: buf
              });
            }
          } catch (_) {}
        }, 250);
      }

      window.onYouTubeIframeAPIReady = function () {
        player = new YT.Player('player', {
          width: '100%',
          height: '100%',
          playerVars: {
            autoplay: 1,
            controls: 1,
            playsinline: 1,
            rel: 0,
            modestbranding: 1,
            enablejsapi: 1,
            origin: window.location.origin
          },
          events: {
            onReady: function () {
              playerReady = true;
              const iframe = player.getIframe();
              if (iframe) {
                iframe.setAttribute('referrerpolicy', 'strict-origin-when-cross-origin');
                iframe.setAttribute('allow', 'autoplay; encrypted-media; picture-in-picture');
              }
              sendEvent({ type: 'ready' });
              while (pendingCommands.length > 0) {
                applyCommand(pendingCommands.shift());
              }
              startProgressLoop();
            },
            onStateChange: function (event) {
              const map = {};
              map[YT.PlayerState.UNSTARTED] = 'idle';
              map[YT.PlayerState.ENDED] = 'ended';
              map[YT.PlayerState.PLAYING] = 'playing';
              map[YT.PlayerState.PAUSED] = 'paused';
              map[YT.PlayerState.BUFFERING] = 'buffering';
              map[YT.PlayerState.CUED] = 'paused';
              const name = map[event.data] || 'idle';
              sendEvent({ type: 'state', state: name });
            },
            onError: function (event) {
              sendEvent({ type: 'error', code: event.data });
              setStatus('YouTube 播放器错误: ' + event.data);
            }
          }
        });
      };

      connectWs();
      const tag = document.createElement('script');
      tag.src = 'https://www.youtube.com/iframe_api';
      document.head.appendChild(tag);
    })();
  </script>
</body>
</html>''';
  }
}
