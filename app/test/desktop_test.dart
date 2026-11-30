import 'package:flutter_test/flutter_test.dart';

import 'helpers.dart';

void main() {
  testWidgets('desktop opens conversations as tabs in one window', (tester) async {
    final t = await pumpApp(tester, wide: true);
    expect(find.text('Pick a buddy to start chatting'), findsOneWidget);
    expect(find.text('Buddies'), findsOneWidget);

    await tester.tap(find.text('Sam Rivera'));
    await tester.pumpAndSettle();
    expect(find.byTooltip('Close tab'), findsOneWidget);
    expect(richText('see you at 8 👍'), findsOneWidget);

    await tester.tap(find.text('Mum'));
    await tester.pumpAndSettle();
    expect(find.byTooltip('Close tab'), findsNWidgets(2));
    expect(richText('Did you eat? ❤️'), findsOneWidget);
    // The Sam tab is kept alive but hidden.
    expect(richText('see you at 8 👍'), findsNothing);

    // A message in a background tab flashes it.
    t.core.simulateIncomingMessage(t.core.samDm, t.core.sam, 'psst');
    await tester.pumpAndSettle();
    expect(t.notifier.shown, ['Sam Rivera: psst']);

    await tester.tap(find.byTooltip('Close tab').last);
    await tester.pumpAndSettle();
    expect(find.byTooltip('Close tab'), findsOneWidget);
    expect(richText('psst'), findsOneWidget);
  });

  testWidgets('desktop: an incoming nudge pops the conversation open', (tester) async {
    final t = await pumpApp(tester, wide: true);
    t.core.simulateNudge(t.core.joDm, t.core.jo);
    await tester.pumpAndSettle();
    expect(find.byTooltip('Close tab'), findsOneWidget);
    expect(find.text('Jo Park sent you a nudge!'), findsOneWidget);
  });

  testWidgets('desktop: chats pane and contact request badge', (tester) async {
    await pumpApp(tester, wide: true);
    await tester.tap(find.textContaining('Chats ('));
    await tester.pumpAndSettle();
    expect(find.text('Book club'), findsOneWidget);
    expect(find.text('Note to self'), findsOneWidget);
    await tester.tap(find.text('Note to self'));
    await tester.pumpAndSettle();
    expect(find.text('Only you · synced to your devices'), findsOneWidget);
  });
}
