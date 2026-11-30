import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'helpers.dart';

void main() {
  testWidgets('register with an invite link', (tester) async {
    final t = await pumpApp(tester, registered: false);
    expect(find.text('Create an account'), findsOneWidget);
    await tester.tap(find.text('Create an account'));
    await tester.pumpAndSettle();

    // Validation.
    await tester.tap(find.widgetWithText(FilledButton, 'Create account'));
    await tester.pumpAndSettle();
    expect(find.text('Required'), findsOneWidget);
    expect(find.text('Use a wss:// address'), findsOneWidget);

    await tester.enterText(find.widgetWithText(TextFormField, 'Invite code or link'),
        'msv://invite?s=chat.example.org&c=abc123&k=ff');
    await tester.pumpAndSettle();
    String field(String label) =>
        tester.widget<TextFormField>(find.widgetWithText(TextFormField, label)).controller!.text;
    expect(field('Server'), 'wss://chat.example.org/v1/stream');
    expect(field('Invite code or link'), 'abc123');
    await tester.enterText(find.widgetWithText(TextFormField, 'Email'), 'kim@example.org');
    await tester.enterText(find.widgetWithText(TextFormField, 'Password'), 'correct horse');
    await tester.tap(find.widgetWithText(FilledButton, 'Create account'));
    await tester.pumpAndSettle();

    expect((await t.core.account())!.email, 'kim@example.org');
    expect(find.text('kim'), findsOneWidget); // display name in the status header
    expect(find.text('Find a buddy'), findsOneWidget);
  });

  testWidgets('server errors are shown', (tester) async {
    await pumpApp(tester, registered: false);
    await tester.tap(find.text('Create an account'));
    await tester.pumpAndSettle();
    await tester.enterText(find.widgetWithText(TextFormField, 'Invite code or link'), 'used');
    await tester.enterText(find.widgetWithText(TextFormField, 'Server'), 'wss://x.example/v1/stream');
    await tester.enterText(find.widgetWithText(TextFormField, 'Email'), 'kim@example.org');
    await tester.enterText(find.widgetWithText(TextFormField, 'Password'), 'correct horse');
    await tester.tap(find.widgetWithText(FilledButton, 'Create account'));
    await tester.pumpAndSettle();
    expect(find.text('This invite has already been used'), findsOneWidget);
  });

  testWidgets('link this device by showing a QR code', (tester) async {
    final t = await pumpApp(tester, registered: false);
    await tester.tap(find.text('Link this device to my account'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), 'wss://chat.example.org/v1/stream');
    await tester.tap(find.text('Show a QR code to scan'));
    await tester.pumpAndSettle();
    expect(find.text('Copy code'), findsOneWidget);

    t.core.simulateLinkComplete(newDevice: true);
    await tester.pumpAndSettle();
    expect(find.text('Find a buddy'), findsOneWidget);
  });
}
