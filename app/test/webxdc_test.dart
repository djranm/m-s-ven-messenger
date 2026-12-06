import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:msv/features/webxdc/webxdc.dart';
import 'package:msv/features/webxdc/whiteboard_document.dart';

void main() {
  test('whiteboard accepts only bounded integer coordinate payloads', () {
    expect(decodeWhiteboardStroke(encodeWhiteboardStroke([0, 0, 1000, 1000])), [
      0,
      0,
      1000,
      1000,
    ]);
    for (final payload in [
      'null',
      '{"stroke":[]}',
      '{"stroke":[1,2,3]}',
      '{"stroke":[1,2.0]}',
      '{"stroke":[1,1001]}',
      '{"stroke":[-1,1]}',
      '{"stroke":[1,2],"url":"never-open"}',
      encodeWhiteboardStroke(List.filled(maxStrokeCoordinates + 2, 0)),
      ' ' * (maxStrokeJsonBytes + 1),
    ]) {
      expect(decodeWhiteboardStroke(payload), isNull);
    }
  });

  testWidgets('unknown packages never acquire document capabilities', (
    tester,
  ) async {
    final bundled = Uint8List.fromList([1, 2, 3]);
    final other = Uint8List.fromList([1, 3, 2]);
    final messenger = tester.binding.defaultBinaryMessenger;
    messenger.setMockMessageHandler('flutter/assets', (message) async {
      if (const StringCodec().decodeMessage(message) ==
          'assets/webxdc/whiteboard.xdc') {
        return ByteData.sublistView(bundled);
      }
      return null;
    });
    addTearDown(() => messenger.setMockMessageHandler('flutter/assets', null));
    var reads = 0;
    var writes = 0;
    await tester.pumpWidget(
      MaterialApp(
        home: Builder(
          builder: (context) => Scaffold(
            body: TextButton(
              onPressed: () => showWebxdc(
                context,
                bytes: other,
                read: () async {
                  reads++;
                  return [];
                },
                append: (_) async {
                  writes++;
                },
              ),
              child: const Text('Open'),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('Open'));
    await tester.pumpAndSettle();
    expect(find.textContaining('This package was not run.'), findsOneWidget);
    expect(reads, 0);
    expect(writes, 0);
    expect(isBundledWhiteboard(bundled, bundled), isTrue);
    expect(isBundledWhiteboard(other, bundled), isFalse);
  });
}
