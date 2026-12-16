import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'package:open_music/models/music_models.dart';
import 'package:open_music/services/engine_client.dart';
import 'package:open_music/services/oauth_bridge.dart';
import 'package:open_music/views/sources_view.dart';

class _FakeOAuthAuthenticator implements OAuthAuthenticator {
  String? lastAuthorizeUrl;
  String? lastRedirectUri;
  OAuthCallbackResult? result;
  Object? error;

  @override
  Future<OAuthCallbackResult> authenticate({
    required String authorizeUrl,
    required String redirectUri,
  }) async {
    lastAuthorizeUrl = authorizeUrl;
    lastRedirectUri = redirectUri;
    if (error != null) {
      throw error!;
    }
    final state = Uri.tryParse(authorizeUrl)?.queryParameters['state'];
    return result ?? OAuthCallbackResult(code: 'ios-auto-code-789', state: state);
  }
}

void main() {
  group('OAuthRedirectHelper', () {
    test('derives Google iOS reversed client ID redirect URI', () {
      expect(
        OAuthRedirectHelper.googleIosRedirectUriFromClientId(
          '1234567890-abcdef.apps.googleusercontent.com',
        ),
        'com.googleusercontent.apps.1234567890-abcdef:/oauth2redirect',
      );
      expect(
        OAuthRedirectHelper.googleIosRedirectUriFromClientId(
          '  999-xyz.apps.googleusercontent.com  ',
        ),
        'com.googleusercontent.apps.999-xyz:/oauth2redirect',
      );
      expect(
        OAuthRedirectHelper.googleIosRedirectUriFromClientId('not-a-google-id'),
        isNull,
      );
    });

    test('selects platform-appropriate default redirect URIs', () {
      expect(
        OAuthRedirectHelper.recommendedRedirectUri(
          kind: SourceKind.googleDrive,
          isIOS: true,
          clientId: '42-myid.apps.googleusercontent.com',
        ),
        'com.googleusercontent.apps.42-myid:/oauth2redirect',
      );
      expect(
        OAuthRedirectHelper.recommendedRedirectUri(
          kind: SourceKind.oneDrive,
          isIOS: true,
        ),
        'openmusic://oauth/callback',
      );
      expect(
        OAuthRedirectHelper.recommendedRedirectUri(
          kind: SourceKind.googleDrive,
          isIOS: false,
          clientId: '42-myid.apps.googleusercontent.com',
        ),
        'http://127.0.0.1:42069/callback',
      );
    });

    test('extracts custom URL scheme for ASWebAuthenticationSession', () {
      expect(
        OAuthRedirectHelper.customSchemeForRedirectUri(
          'com.googleusercontent.apps.42-myid:/oauth2redirect',
        ),
        'com.googleusercontent.apps.42-myid',
      );
      expect(
        OAuthRedirectHelper.customSchemeForRedirectUri(
          'openmusic://oauth/callback',
        ),
        'openmusic',
      );
      expect(
        OAuthRedirectHelper.customSchemeForRedirectUri(
          'http://127.0.0.1:42069/callback',
        ),
        isNull,
      );
    });

    test('parses callback URL code, state, and error parameters', () {
      final ok = OAuthRedirectHelper.parseCallbackUrl(
        'com.googleusercontent.apps.42-myid:/oauth2redirect?code=abc123&state=st-9',
      );
      expect(ok.code, 'abc123');
      expect(ok.state, 'st-9');

      expect(
        () => OAuthRedirectHelper.parseCallbackUrl(
          'openmusic://oauth/callback?error=access_denied&error_description=denied',
        ),
        throwsA(
          isA<OAuthFlowException>().having((e) => e.canceled, 'canceled', true),
        ),
      );

      expect(
        () => OAuthRedirectHelper.parseCallbackUrl(
          'openmusic://oauth/callback?state=only-state',
        ),
        throwsA(isA<OAuthFlowException>()),
      );
    });
  });

  test('DefaultOAuthAuthenticator captures desktop loopback HTTP callback', () async {
    // Pick an available ephemeral loopback port first.
    final probe = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
    final port = probe.port;
    await probe.close();

    final redirectUri = 'http://127.0.0.1:$port/callback';

    final auth = DefaultOAuthAuthenticator(
      timeout: const Duration(seconds: 5),
      launchBrowser: (Uri authorizeUri) async {
        // Send a real HTTP/1.1 GET over raw TCP loopback (bypasses
        // TestWidgetsFlutterBinding's HttpClient mock override).
        final socket = await Socket.connect(InternetAddress.loopbackIPv4, port);
        socket.write(
          'GET /callback?code=loopback-ok-42&state=csrf-xyz HTTP/1.1\r\n'
          'Host: 127.0.0.1:$port\r\n'
          'Connection: close\r\n\r\n',
        );
        await socket.flush();
        final rawResponse = await socket
            .map((chunk) => String.fromCharCodes(chunk))
            .join();
        await socket.close();
        expect(rawResponse, startsWith('HTTP/1.1 200 OK'));
        return true;
      },
    );

    final callback = await auth.authenticate(
      authorizeUrl: 'https://accounts.google.com/o/oauth2/v2/auth?state=csrf-xyz',
      redirectUri: redirectUri,
    );
    expect(callback.code, 'loopback-ok-42');
    expect(callback.state, 'csrf-xyz');
  });

  testWidgets(
    'SourceSetupWizardDialog in iOS mode auto-derives Google Redirect URI and completes one-tap login',
    (WidgetTester tester) async {
      final engine = InMemoryEngineClient();
      final fakeAuth = _FakeOAuthAuthenticator();

      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: Builder(
              builder: (context) => ElevatedButton(
                onPressed: () => showDialog<void>(
                  context: context,
                  builder: (_) => SourceSetupWizardDialog(
                    engine: engine,
                    oauthAuthenticator: fakeAuth,
                    isIOSOverride: true,
                  ),
                ),
                child: const Text('Open Wizard'),
              ),
            ),
          ),
        ),
      );

      await tester.tap(find.text('Open Wizard'));
      await tester.pumpAndSettle();

      await tester.tap(find.byType(DropdownButtonFormField<SourceKind>));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Google Drive').last);
      await tester.pumpAndSettle();

      await tester.enterText(
        find.widgetWithText(
          TextField,
          '自有 OAuth Client ID (PKCE 无 client_secret)',
        ),
        '123456-iosclient.apps.googleusercontent.com',
      );
      await tester.pumpAndSettle();

      // Redirect URI must have been automatically derived for Google iOS OAuth.
      final redirectField = tester.widget<TextField>(
        find.widgetWithText(TextField, 'Redirect URI'),
      );
      expect(
        redirectField.controller?.text,
        'com.googleusercontent.apps.123456-iosclient:/oauth2redirect',
      );

      await tester.tap(find.text('一键自动登录（推荐）'));
      await tester.pumpAndSettle();

      expect(
        fakeAuth.lastRedirectUri,
        'com.googleusercontent.apps.123456-iosclient:/oauth2redirect',
      );
      expect(
        engine.sources.any((s) => s.kind == SourceKind.googleDrive),
        isTrue,
      );
      // Dialog closed automatically after one-tap login succeeded.
      expect(find.text('音源配置向导'), findsNothing);
    },
  );
}
