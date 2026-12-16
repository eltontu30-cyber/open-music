import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:open_music/main.dart';
import 'package:open_music/services/engine_client.dart';

void main() {
  testWidgets('Open Music shell renders library, searches, and plays track', (
    WidgetTester tester,
  ) async {
    final engine = InMemoryEngineClient();
    await tester.pumpWidget(OpenMusicRootApp(engine: engine));

    expect(find.text('Open Music'), findsOneWidget);
    expect(find.text('Echoes (Live Studio Master)'), findsOneWidget);

    // Tap track to play
    await tester.tap(find.text('Take Five'));
    await tester.pump();
    expect(engine.playback.currentTrack?.title, 'Take Five');

    // Search filters library list while Now Playing bar keeps playing track
    await tester.enterText(find.byType(TextField), 'Chopin');
    await tester.pump();
    expect(
      find.descendant(
        of: find.byType(ListView),
        matching: find.text('Nocturne in E-flat major, Op. 9 No. 2'),
      ),
      findsOneWidget,
    );
    expect(
      find.descendant(
        of: find.byType(ListView),
        matching: find.text('Take Five'),
      ),
      findsNothing,
    );
  });
}
