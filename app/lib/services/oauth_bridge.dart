import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:url_launcher/url_launcher.dart';

import '../models/music_models.dart';

/// Parsed OAuth 2.0 callback result returned by an interactive login session.
class OAuthCallbackResult {
  const OAuthCallbackResult({
    required this.code,
    this.state,
  });

  final String code;
  final String? state;
}

/// Exception raised when an interactive OAuth sign-in is canceled or fails.
class OAuthFlowException implements Exception {
  const OAuthFlowException(this.message, {this.canceled = false});

  final String message;
  final bool canceled;

  @override
  String toString() => message;
}

/// Helper utilities for platform-aware OAuth redirect URIs & callback parsing.
class OAuthRedirectHelper {
  static const String defaultDesktopRedirectUri =
      'http://127.0.0.1:42069/callback';
  static const String defaultMobileCustomRedirectUri =
      'openmusic://oauth/callback';
  static const String _googleClientIdSuffix = '.apps.googleusercontent.com';

  /// Derives Google's official iOS reversed-client-ID redirect URI from a
  /// Google OAuth Client ID (e.g. `1234-abc.apps.googleusercontent.com` ->
  /// `com.googleusercontent.apps.1234-abc:/oauth2redirect`).
  static String? googleIosRedirectUriFromClientId(String clientId) {
    final trimmed = clientId.trim();
    if (!trimmed.endsWith(_googleClientIdSuffix)) {
      return null;
    }
    final prefix = trimmed.substring(
      0,
      trimmed.length - _googleClientIdSuffix.length,
    );
    if (prefix.isEmpty || prefix.contains(' ')) {
      return null;
    }
    return 'com.googleusercontent.apps.$prefix:/oauth2redirect';
  }

  /// Picks the cleanest default Redirect URI for the current platform and cloud
  /// provider.
  static String recommendedRedirectUri({
    required SourceKind kind,
    required bool isIOS,
    String clientId = '',
  }) {
    if (isIOS) {
      if (kind == SourceKind.googleDrive) {
        return googleIosRedirectUriFromClientId(clientId) ??
            defaultMobileCustomRedirectUri;
      }
      return defaultMobileCustomRedirectUri;
    }
    return defaultDesktopRedirectUri;
  }

  /// Extracts the custom URL scheme passed to iOS `ASWebAuthenticationSession`
  /// (returns `null` for `http`/`https` URIs).
  static String? customSchemeForRedirectUri(String redirectUri) {
    final uri = Uri.tryParse(redirectUri.trim());
    if (uri == null || uri.scheme.isEmpty) return null;
    final lower = uri.scheme.toLowerCase();
    if (lower == 'http' || lower == 'https') return null;
    return uri.scheme;
  }

  /// Parses an OAuth callback URL string into `(code, state)` or throws an
  /// [OAuthFlowException] if the provider returned an `error` parameter.
  static OAuthCallbackResult parseCallbackUrl(String callbackUrl) {
    final uri = Uri.tryParse(callbackUrl.trim());
    if (uri == null) {
      throw const OAuthFlowException('无效的 OAuth 回调地址');
    }

    final error = uri.queryParameters['error'];
    if (error != null && error.isNotEmpty) {
      final desc = uri.queryParameters['error_description'];
      final canceled = error == 'access_denied';
      throw OAuthFlowException(
        desc != null && desc.isNotEmpty
            ? '授权未完成 ($error): $desc'
            : '授权未完成: $error',
        canceled: canceled,
      );
    }

    final code = uri.queryParameters['code']?.trim();
    if (code == null || code.isEmpty) {
      throw const OAuthFlowException('回调地址中缺少 authorization code');
    }

    final state = uri.queryParameters['state']?.trim();
    return OAuthCallbackResult(
      code: code,
      state: (state == null || state.isEmpty) ? null : state,
    );
  }
}

/// Native iOS platform channel bridge (`AppDelegate.swift`) providing:
/// - `ASWebAuthenticationSession` one-tap OAuth login
/// - iOS Keychain encrypted token storage (`Security.framework`)
/// - `AVAudioSession` background/AirPods playback, system volume sync, and `AVRoutePickerView`
class IosNativeBridge {
  static const MethodChannel _channel = MethodChannel(
    'dev.openmusic.openMusic/ios_native',
  );

  static bool _handlerRegistered = false;
  static VoidCallback? _onAudioInterruptionBegan;
  static void Function(bool shouldResume)? _onAudioInterruptionEnded;
  static VoidCallback? _onAudioRouteUnavailable;
  static VoidCallback? _onAudioMediaServicesReset;
  static final List<void Function(double volume)> _volumeListeners = [];
  static final List<void Function(AudioRouteInfo route, double? volume)>
      _routeListeners = [];
  static final List<void Function(AppNetworkState state)> _networkListeners = [];

  static bool get isSupported => !kIsWeb && Platform.isIOS;

  static void _ensureHandlerRegistered() {
    if (_handlerRegistered || !isSupported) return;
    _handlerRegistered = true;
    _channel.setMethodCallHandler((call) async {
      switch (call.method) {
        case 'onAudioInterruptionBegan':
          _onAudioInterruptionBegan?.call();
        case 'onAudioInterruptionEnded':
          final args = call.arguments;
          final shouldResume = args is Map && args['shouldResume'] == true;
          _onAudioInterruptionEnded?.call(shouldResume);
        case 'onAudioRouteUnavailable':
          _onAudioRouteUnavailable?.call();
        case 'onAudioMediaServicesReset':
          _onAudioMediaServicesReset?.call();
        case 'onSystemVolumeChanged':
          final raw = call.arguments;
          if (raw is num) {
            final vol = raw.toDouble().clamp(0.0, 1.0);
            for (final listener in List.of(_volumeListeners)) {
              listener(vol);
            }
          }
        case 'onAudioRouteChanged':
          final args = call.arguments;
          if (args is Map) {
            final route = AudioRouteInfo.fromMap(args['route']);
            final rawVol = args['volume'];
            final vol = rawVol is num ? rawVol.toDouble().clamp(0.0, 1.0) : null;
            if (route != null) {
              for (final listener in List.of(_routeListeners)) {
                listener(route, vol);
              }
            }
            if (vol != null) {
              for (final listener in List.of(_volumeListeners)) {
                listener(vol);
              }
            }
          }
        case 'onNetworkStateChanged':
          final parsed = _parseNetworkState(call.arguments);
          if (parsed != null) {
            for (final listener in List.of(_networkListeners)) {
              listener(parsed);
            }
          }
      }
    });
  }

  static AppNetworkState? _parseNetworkState(Object? raw) {
    if (raw is! String) return null;
    switch (raw.trim().toLowerCase()) {
      case 'wifi':
        return AppNetworkState.wifi;
      case 'cellular':
        return AppNetworkState.cellular;
      case 'offline':
        return AppNetworkState.offline;
      default:
        return null;
    }
  }

  static Future<AppNetworkState?> getNetworkState() async {
    if (!isSupported) return null;
    _ensureHandlerRegistered();
    try {
      final raw = await _channel.invokeMethod<Object?>('getNetworkState');
      return _parseNetworkState(raw);
    } on MissingPluginException {
      return null;
    }
  }

  static void addNetworkStateListener(
    void Function(AppNetworkState state) listener,
  ) {
    if (!_networkListeners.contains(listener)) {
      _networkListeners.add(listener);
    }
    _ensureHandlerRegistered();
  }

  static void removeNetworkStateListener(
    void Function(AppNetworkState state) listener,
  ) {
    _networkListeners.remove(listener);
  }

  /// Launches iOS `ASWebAuthenticationSession` and resolves with the full
  /// redirect callback URL when the user approves access.
  static Future<String> authenticateOAuth({
    required String authorizeUrl,
    required String callbackUrlScheme,
  }) async {
    try {
      final callbackUrl = await _channel.invokeMethod<String>(
        'authenticateOAuth',
        <String, Object>{
          'url': authorizeUrl,
          'callbackUrlScheme': callbackUrlScheme,
        },
      );
      if (callbackUrl == null || callbackUrl.isEmpty) {
        throw const OAuthFlowException('未收到 iOS 登录回调', canceled: true);
      }
      return callbackUrl;
    } on PlatformException catch (e) {
      if (e.code == 'CANCELED') {
        throw const OAuthFlowException('已取消登录授权', canceled: true);
      }
      throw OAuthFlowException(e.message ?? 'iOS 授权登录失败 (${e.code})');
    }
  }

  /// Reads a UTF-8 secret value from iOS Keychain (`kSecClassGenericPassword`).
  static Future<String?> keychainRead(String account) async {
    if (!isSupported) return null;
    try {
      return await _channel.invokeMethod<String>(
        'keychainRead',
        <String, Object>{'account': account},
      );
    } on MissingPluginException {
      return null;
    }
  }

  /// Writes (or deletes if empty) a UTF-8 secret value in iOS Keychain.
  static Future<void> keychainWrite(String account, String value) async {
    if (!isSupported) return;
    try {
      await _channel.invokeMethod<void>(
        'keychainWrite',
        <String, Object>{'account': account, 'value': value},
      );
    } on MissingPluginException {
      // Ignore in headless unit tests.
    }
  }

  /// Activates `AVAudioSession` with `.playback` + `.longFormAudio` policy for
  /// AirPods Automatic Switching and lock-screen lossless audio playback.
  static Future<void> configureAudioSession() async {
    if (!isSupported) return;
    _ensureHandlerRegistered();
    try {
      await _channel.invokeMethod<void>('configureAudioSession');
    } on MissingPluginException {
      // Ignore in headless unit tests.
    }
  }

  static Future<double?> getSystemVolume() async {
    if (!isSupported) return null;
    _ensureHandlerRegistered();
    try {
      final raw = await _channel.invokeMethod<num>('getSystemVolume');
      return raw?.toDouble().clamp(0.0, 1.0);
    } on MissingPluginException {
      return null;
    }
  }

  static Future<void> setSystemVolume(double volume) async {
    if (!isSupported) return;
    _ensureHandlerRegistered();
    try {
      await _channel.invokeMethod<void>(
        'setSystemVolume',
        <String, Object>{'volume': volume.clamp(0.0, 1.0)},
      );
    } on MissingPluginException {
      // Ignore in headless unit tests.
    }
  }

  static Future<AudioRouteInfo?> getAudioRoute() async {
    if (!isSupported) return null;
    _ensureHandlerRegistered();
    try {
      final raw = await _channel.invokeMethod<Object?>('getAudioRoute');
      return AudioRouteInfo.fromMap(raw);
    } on MissingPluginException {
      return null;
    }
  }

  static Future<bool> showAudioRoutePicker() async {
    if (!isSupported) return false;
    _ensureHandlerRegistered();
    try {
      return (await _channel.invokeMethod<bool>('showAudioRoutePicker')) ??
          false;
    } on MissingPluginException {
      return false;
    }
  }

  static void addSystemVolumeListener(void Function(double volume) listener) {
    if (!_volumeListeners.contains(listener)) {
      _volumeListeners.add(listener);
    }
    _ensureHandlerRegistered();
  }

  static void removeSystemVolumeListener(void Function(double volume) listener) {
    _volumeListeners.remove(listener);
  }

  static void addAudioRouteListener(
    void Function(AudioRouteInfo route, double? volume) listener,
  ) {
    if (!_routeListeners.contains(listener)) {
      _routeListeners.add(listener);
    }
    _ensureHandlerRegistered();
  }

  static void removeAudioRouteListener(
    void Function(AudioRouteInfo route, double? volume) listener,
  ) {
    _routeListeners.remove(listener);
  }

  /// Registers callbacks invoked when iOS interrupts audio (e.g. phone call / Siri),
  /// resets media services, or when headphones/AirPods disconnect.
  static void registerAudioLifecycleCallbacks({
    VoidCallback? onInterruptionBegan,
    void Function(bool shouldResume)? onInterruptionEnded,
    VoidCallback? onRouteUnavailable,
    VoidCallback? onMediaServicesReset,
  }) {
    if (onInterruptionBegan != null) {
      _onAudioInterruptionBegan = onInterruptionBegan;
    }
    if (onInterruptionEnded != null) {
      _onAudioInterruptionEnded = onInterruptionEnded;
    }
    if (onRouteUnavailable != null) {
      _onAudioRouteUnavailable = onRouteUnavailable;
    }
    if (onMediaServicesReset != null) {
      _onAudioMediaServicesReset = onMediaServicesReset;
    }
    _ensureHandlerRegistered();
  }

  /// Clears registered audio lifecycle callbacks to avoid retaining stale handlers.
  static void clearAudioLifecycleCallbacks() {
    _onAudioInterruptionBegan = null;
    _onAudioInterruptionEnded = null;
    _onAudioRouteUnavailable = null;
    _onAudioMediaServicesReset = null;
  }
}

/// Interactive OAuth authenticator interface (injectable for widget/unit tests).
abstract class OAuthAuthenticator {
  Future<OAuthCallbackResult> authenticate({
    required String authorizeUrl,
    required String redirectUri,
  });
}

/// Default production [OAuthAuthenticator]:
/// - On iOS: invokes native `ASWebAuthenticationSession` (zero copy/paste).
/// - On Desktop (Windows/macOS/Linux) with a loopback `http://127.0.0.1` or
///   `http://localhost` redirect URI: opens a temporary local HTTP server to
///   capture the browser callback automatically.
class DefaultOAuthAuthenticator implements OAuthAuthenticator {
  const DefaultOAuthAuthenticator({
    this.launchBrowser,
    this.timeout = const Duration(minutes: 3),
  });

  final Future<bool> Function(Uri uri)? launchBrowser;
  final Duration timeout;

  @override
  Future<OAuthCallbackResult> authenticate({
    required String authorizeUrl,
    required String redirectUri,
  }) async {
    if (!kIsWeb && Platform.isIOS) {
      final scheme = OAuthRedirectHelper.customSchemeForRedirectUri(
        redirectUri,
      );
      if (scheme == null) {
        throw const OAuthFlowException(
          'iOS 一键登录需要使用自定义回调协议（如 com.googleusercontent.apps.<你的ID>:/oauth2redirect 或 openmusic://oauth/callback）',
        );
      }
      final callbackUrl = await IosNativeBridge.authenticateOAuth(
        authorizeUrl: authorizeUrl,
        callbackUrlScheme: scheme,
      );
      return OAuthRedirectHelper.parseCallbackUrl(callbackUrl);
    }

    final parsedRedirect = Uri.tryParse(redirectUri.trim());
    if (parsedRedirect == null ||
        parsedRedirect.scheme != 'http' ||
        (parsedRedirect.host != '127.0.0.1' &&
            parsedRedirect.host != 'localhost')) {
      throw const OAuthFlowException(
        '桌面端一键登录需要本地环回回调地址（如 http://127.0.0.1:42069/callback），或改用下方手动粘贴回调码。',
      );
    }

    return _authenticateViaLoopbackServer(
      authorizeUrl: authorizeUrl,
      redirectUri: parsedRedirect,
    );
  }

  Future<OAuthCallbackResult> _authenticateViaLoopbackServer({
    required String authorizeUrl,
    required Uri redirectUri,
  }) async {
    final port = redirectUri.hasPort ? redirectUri.port : 42069;
    final expectedPath =
        redirectUri.path.isEmpty ? '/' : redirectUri.path;

    HttpServer server;
    try {
      server = await HttpServer.bind(InternetAddress.loopbackIPv4, port);
    } catch (e) {
      throw OAuthFlowException('无法监听本地回调端口 $port（可能被占用）: $e');
    }

    final completer = Completer<OAuthCallbackResult>();
    final sub = server.listen((HttpRequest req) async {
      try {
        if (req.uri.path != expectedPath) {
          req.response
            ..statusCode = HttpStatus.notFound
            ..write('Not Found');
          await req.response.close();
          return;
        }

        final callbackUrl = req.uri.toString();
        OAuthCallbackResult? parsed;
        Object? parseError;
        try {
          parsed = OAuthRedirectHelper.parseCallbackUrl(callbackUrl);
        } catch (err) {
          parseError = err;
        }

        req.response.statusCode = HttpStatus.ok;
        req.response.headers.contentType = ContentType.html;
        if (parsed != null) {
          req.response.write(_successHtml);
        } else {
          req.response.write(_errorHtml);
        }
        await req.response.close();

        if (!completer.isCompleted) {
          if (parsed != null) {
            completer.complete(parsed);
          } else {
            completer.completeError(parseError!);
          }
        }
      } catch (err) {
        if (!completer.isCompleted) {
          completer.completeError(OAuthFlowException('处理回调请求失败: $err'));
        }
      }
    });

    try {
      final authUri = Uri.parse(authorizeUrl);
      final launcher = launchBrowser ??
          (uri) => launchUrl(uri, mode: LaunchMode.externalApplication);
      final launched = await launcher(authUri);
      if (!launched) {
        throw const OAuthFlowException('无法自动打开系统浏览器，请改用手动复制链接方式。');
      }
      return await completer.future.timeout(
        timeout,
        onTimeout: () => throw const OAuthFlowException('等待浏览器登录超时，请重试'),
      );
    } finally {
      await sub.cancel();
      await server.close(force: true);
    }
  }

  static const String _successHtml = '''
<!DOCTYPE html>
<html lang="zh-CN">
<head><meta charset="utf-8"><title>Open Music 授权成功</title>
<style>body{font-family:system-ui,sans-serif;background:#111318;color:#f3f4f6;display:flex;align-items:center;justify-content:center;height:100vh;margin:0}
.card{background:#1b1f2a;padding:28px 36px;border-radius:14px;text-align:center;box-shadow:0 8px 30px rgba(0,0,0,.35)}
h1{font-size:20px;margin:0 0 10px}p{margin:0;color:#9ca3af;font-size:14px}</style></head>
<body><div class="card"><h1>授权成功</h1><p>已自动回传给 Open Music，现在可以关闭此页面返回应用。</p></div></body>
</html>''';

  static const String _errorHtml = '''
<!DOCTYPE html>
<html lang="zh-CN">
<head><meta charset="utf-8"><title>Open Music 授权未完成</title>
<style>body{font-family:system-ui,sans-serif;background:#111318;color:#f3f4f6;display:flex;align-items:center;justify-content:center;height:100vh;margin:0}
.card{background:#1b1f2a;padding:28px 36px;border-radius:14px;text-align:center;box-shadow:0 8px 30px rgba(0,0,0,.35)}
h1{font-size:20px;margin:0 0 10px;color:#f87171}p{margin:0;color:#9ca3af;font-size:14px}</style></head>
<body><div class="card"><h1>授权未完成</h1><p>请返回 Open Music 查看详情并重试。</p></div></body>
</html>''';
}
