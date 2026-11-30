import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'helpers.dart';

void main() {
  testWidgets('global search finds messages and buddies and opens the hit', (tester) async {
    await pumpApp(tester);
    await tester.tap(find.byTooltip('Search messages').first);
    await tester.pumpAndSettle();

    await tester.enterText(find.byKey(const ValueKey('global-search')), 'butler');
    await tester.pumpAndSettle();
    expect(find.text('Messages (1)'), findsOneWidget);
    expect(find.textContaining('Sam Rivera · Sam Rivera'), findsOneWidget);

    await tester.tap(find.byIcon(Icons.chat_bubble_outline).last);
    await tester.pumpAndSettle();
    // The chat opened at the message.
    expect(find.byTooltip('Send a nudge'), findsOneWidget);
    expect(richTextContaining('did you finish the book?'), findsOneWidget);
  });

  testWidgets('global search lists matching buddies and groups', (tester) async {
    await pumpApp(tester);
    await tester.tap(find.byTooltip('Search messages').first);
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const ValueKey('global-search')), 'fam');
    await tester.pumpAndSettle();
    expect(find.text('Groups'), findsOneWidget);
    expect(find.widgetWithText(ListTile, 'Family'), findsOneWidget);

    await tester.enterText(find.byKey(const ValueKey('global-search')), 'zzzz');
    await tester.pumpAndSettle();
    expect(find.text('Nothing found on this device'), findsOneWidget);
  });

  testWidgets('message permalinks resolve from search', (tester) async {
    final t = await pumpApp(tester);
    final target = (await t.core.messages(t.core.mumDm)).first;
    final link = await t.core.permalink(t.core.mumDm, target.id);

    await tester.tap(find.byTooltip('Search messages').first);
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const ValueKey('global-search')), link);
    await tester.pumpAndSettle();
    await tester.tap(find.text('Open message link'));
    await tester.pumpAndSettle();
    expect(richText('Did you eat? ❤️'), findsOneWidget);
  });

  testWidgets('in-chat search jumps to the message', (tester) async {
    await pumpApp(tester);
    await openBuddy(tester, 'Sam Rivera');
    await tester.tap(find.byTooltip('Search in this chat'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const ValueKey('chat-search')), 'board');
    await tester.pumpAndSettle();
    final hit = find.widgetWithText(ListTile, 'yes :) bringing the board games');
    expect(hit, findsOneWidget);
    await tester.tap(hit);
    await tester.pumpAndSettle();
    expect(richText('yes 🙂 bringing the board games'), findsOneWidget);

    await tester.enterText(find.byKey(const ValueKey('chat-search')), 'nothing like this');
    await tester.pumpAndSettle();
    expect(find.text('No matches'), findsOneWidget);
  });
}
