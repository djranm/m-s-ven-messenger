import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:msv/core/core_api.dart';

import 'helpers.dart';

void main() {
  testWidgets('shows buddy groups, device-aware presence and personal messages',
      (tester) async {
    await pumpApp(tester);

    expect(find.text('Family (1/2)'), findsOneWidget);
    expect(find.text('Friends (3/4)'), findsOneWidget);
    expect(find.text('Sam Rivera'), findsOneWidget);
    expect(richText('Active on desktop — back from holiday ☀️'), findsOneWidget);
    // Mum is idle with an away message, which replaces the personal message.
    expect(find.text('Mum'), findsOneWidget);
    expect(richText('Idle · phone — In the garden, back later'), findsOneWidget);
    expect(richText('Busy · desktop — Deadline mode'), findsOneWidget);
    expect(richText('Offline — exams… wish me luck'), findsOneWidget);
    // Unread badge for Sam's DM.
    final samTile = find.ancestor(of: find.text('Sam Rivera'), matching: find.byType(ListTile));
    expect(find.descendant(of: samTile, matching: find.text('2')), findsOneWidget);
    // Key-changed warning on Jo.
    expect(find.byIcon(Icons.warning_amber_rounded), findsOneWidget);
  });

  testWidgets('presence changes update the list live', (tester) async {
    final t = await pumpApp(tester);
    t.core.simulatePresence(
        t.core.alex, const PresenceView(overall: OverallPresence.active, device: DeviceKind.phone));
    await tester.pumpAndSettle();
    expect(richText('Active on phone — exams… wish me luck'), findsOneWidget);
    expect(find.text('Friends (4/4)'), findsOneWidget);
  });

  testWidgets('accepting a contact request moves them into the list', (tester) async {
    final t = await pumpApp(tester);
    expect(find.text('Contact requests (2)'), findsOneWidget);
    expect(find.text('taylor@example.org wants to add you'), findsOneWidget);

    await tester.tap(find.byTooltip('Accept'));
    await tester.pumpAndSettle();

    expect(find.text('taylor@example.org wants to add you'), findsNothing);
    expect(find.text('Contact requests (1)'), findsOneWidget);
    expect(find.text('Other contacts (0/1)'), findsOneWidget);
    expect(find.text('Taylor Brooks'), findsOneWidget);
    final contacts = await t.core.contacts();
    expect(contacts.firstWhere((c) => c.accountId == t.core.taylor).state, ContactState.accepted);
    expect(t.core.dmWith(t.core.taylor), completes);
  });

  testWidgets('declining a contact request hides it', (tester) async {
    await pumpApp(tester);
    await tester.tap(find.byTooltip('Decline'));
    await tester.pumpAndSettle();
    expect(find.text('Taylor Brooks'), findsNothing);
  });

  testWidgets('add a contact by email shows a pending request', (tester) async {
    await pumpApp(tester);
    await tester.tap(find.byTooltip('Add a contact'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const ValueKey('add-contact-field')), 'robin@example.org');
    await tester.tap(find.widgetWithText(FilledButton, 'Add'));
    await tester.pumpAndSettle();
    expect(find.text('robin@example.org'), findsOneWidget);
    expect(find.text('Waiting for them to accept'), findsNWidgets(2));
  });

  testWidgets('add a contact validates the email', (tester) async {
    await pumpApp(tester);
    await tester.tap(find.byTooltip('Add a contact'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const ValueKey('add-contact-field')), 'not-an-email');
    await tester.tap(find.widgetWithText(FilledButton, 'Add'));
    await tester.pumpAndSettle();
    expect(find.text('That email address looks wrong'), findsOneWidget);
  });

  testWidgets('nickname, active alerts and block from the contact menu', (tester) async {
    final t = await pumpApp(tester);

    await tester.tap(find.byTooltip('Options for Sam Rivera'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Set nickname…'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField).last, 'Sammy');
    await tester.tap(find.widgetWithText(FilledButton, 'Save'));
    await tester.pumpAndSettle();
    expect(find.text('Sammy'), findsOneWidget);

    await tester.tap(find.byTooltip('Options for Sammy'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(CheckedPopupMenuItem<String>, 'Active alerts'));
    await tester.pumpAndSettle();
    var sam = (await t.core.contacts()).firstWhere((c) => c.accountId == t.core.sam);
    expect(sam.activeAlerts, isFalse);

    await tester.tap(find.byTooltip('Options for Sammy'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Block'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(FilledButton, 'Block'));
    await tester.pumpAndSettle();
    sam = (await t.core.contacts()).firstWhere((c) => c.accountId == t.core.sam);
    expect(sam.state, ContactState.blocked);
    expect(find.text('Blocked (2)'), findsOneWidget);
  });

  testWidgets('active alert shows a toast and plays the sign-in sound', (tester) async {
    final t = await pumpApp(tester);
    t.core.simulatePresence(t.core.sam, PresenceView.offline);
    await tester.pumpAndSettle();
    // The fake only alerts after ≥15 s without an active device.
    t.core.simulatePresence(
        t.core.mum, const PresenceView(overall: OverallPresence.active, device: DeviceKind.phone));
    await tester.pumpAndSettle();
    expect(find.text('Mum is now active on phone\nGardening 🌷'), findsOneWidget);
    expect(t.sound.played, isNotEmpty);
  });

  testWidgets('status menu sets Busy and the personal message', (tester) async {
    final t = await pumpApp(tester);
    expect(find.text('(Active)'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('status-menu')));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(CheckedPopupMenuItem<String>, 'Busy'));
    await tester.pumpAndSettle();
    expect(find.text('(Busy)'), findsOneWidget);
    expect(await t.core.busy(), isTrue);

    await tester.tap(find.text('Building a messenger 🛠️'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField).last, 'Out for lunch');
    await tester.tap(find.widgetWithText(FilledButton, 'Save'));
    await tester.pumpAndSettle();
    expect(find.text('Out for lunch'), findsOneWidget);
    expect((await t.core.myProfile()).personalMessage, 'Out for lunch');
  });
}
