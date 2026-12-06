import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:msv/app/prefs.dart';
import 'package:msv/app/theme.dart';
import 'package:provider/provider.dart';

import 'helpers.dart';

Future<void> goToSettings(WidgetTester tester) async {
  await tester.tap(find.widgetWithText(NavigationDestination, 'Settings'));
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('privacy and alert toggles update core settings', (tester) async {
    final t = await pumpApp(tester);
    await goToSettings(tester);

    for (final key in [
      'set-read-receipts',
      'set-typing',
      'set-discoverable',
      'set-nudges',
      'set-sounds',
    ]) {
      await tester.tap(find.byKey(ValueKey(key)));
      await tester.pumpAndSettle();
    }
    final s = await t.core.settings();
    expect(s.readReceipts, isFalse);
    expect(s.typingIndicators, isFalse);
    expect(s.discoverable, isFalse);
    expect(s.nudges, isFalse);
    expect(s.sounds, isFalse);

    // With typing indicators off, others' typing isn't shown; with sounds
    // off nothing plays.
    t.core.simulateTyping(t.core.samDm, t.core.sam, true);
    t.core.simulateIncomingMessage(t.core.mumDm, t.core.mum, 'hi');
    await tester.pumpAndSettle();
    expect(t.sound.played, isEmpty);
  });

  testWidgets('last seen is opt-in and can be turned off', (tester) async {
    final t = await pumpApp(tester);
    await goToSettings(tester);
    final toggle = find.byKey(const ValueKey('set-last-seen-sharing'));
    expect(tester.widget<SwitchListTile>(toggle).value, isFalse);
    await tester.tap(toggle);
    await tester.pumpAndSettle();
    expect(await t.core.lastSeenSharing(), isTrue);
    expect(tester.widget<SwitchListTile>(toggle).value, isTrue);
    await tester.tap(toggle);
    await tester.pumpAndSettle();
    expect(await t.core.lastSeenSharing(), isFalse);
    expect(tester.widget<SwitchListTile>(toggle).value, isFalse);
  });

  testWidgets('theme and skin', (tester) async {
    await pumpApp(tester);
    await goToSettings(tester);

    await tester.tap(find.text('Dark'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Classic'));
    await tester.pumpAndSettle();

    final ctx = tester.element(find.text('Theme'));
    final prefs = ctx.read<UiPrefs>();
    expect(prefs.themeMode, ThemeMode.dark);
    expect(prefs.skin, Skin.classic);
    expect(Theme.of(ctx).brightness, Brightness.dark);
    expect(MsvPalette.of(ctx).bubbleRadius, 6);
  });

  testWidgets('urgent allowlist', (tester) async {
    final t = await pumpApp(tester);
    await goToSettings(tester);
    expect(find.text('2 contacts'), findsOneWidget);

    await tester.tap(find.text('Urgent messages allowed from'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(SwitchListTile, 'Alex Chen'));
    await tester.pumpAndSettle();
    final alex = (await t.core.contacts()).firstWhere((c) => c.accountId == t.core.alex);
    expect(alex.urgentAllowed, isTrue);
  });

  testWidgets('change email', (tester) async {
    final t = await pumpApp(tester);
    await goToSettings(tester);

    Future<void> change(String email, String password) async {
      await tester.tap(find.text('Email'));
      await tester.pumpAndSettle();
      await tester.enterText(find.widgetWithText(TextField, 'New email'), email);
      await tester.enterText(find.widgetWithText(TextField, 'Current password'), password);
      await tester.tap(find.widgetWithText(FilledButton, 'Change'));
      await tester.pumpAndSettle();
    }

    await change('sven@new.example', 'wrong');
    expect(find.text('Wrong password'), findsOneWidget);
    expect((await t.core.account())!.email, 'sven@example.org');

    await change('sven@new.example', 'hunter22');
    expect((await t.core.account())!.email, 'sven@new.example');
    expect(find.text('sven@new.example'), findsWidgets);
  });

  testWidgets('invite link creation', (tester) async {
    await pumpApp(tester);
    await goToSettings(tester);
    await tester.tap(find.text('Create an invite link'));
    await tester.pumpAndSettle();
    expect(find.text('Invite link'), findsOneWidget);
    expect(find.textContaining('msv://invite?s=chat.example.org'), findsOneWidget);
    await tester.tap(find.text('Done'));
    await tester.pumpAndSettle();
  });

  testWidgets('devices: revoke and link', (tester) async {
    final t = await pumpApp(tester);
    await goToSettings(tester);
    await tester.tap(find.text('Devices'));
    await tester.pumpAndSettle();

    expect(find.text("Sven's laptop (this device)"), findsOneWidget);
    await tester.tap(find.byTooltip('Remove Pixel 8'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(FilledButton, 'Remove'));
    await tester.pumpAndSettle();
    expect(find.text('Pixel 8'), findsNothing);

    await tester.tap(find.text('Link a new device'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Show a code for the new device to scan'));
    await tester.pumpAndSettle();
    expect(find.text('Copy code'), findsOneWidget);
    t.core.simulateLinkComplete(newDevice: false);
    await tester.pumpAndSettle();
    expect(find.textContaining('Device linked.'), findsOneWidget);
    await tester.tap(find.text('Done'));
    await tester.pumpAndSettle();
    expect(find.text('New phone'), findsOneWidget);
  });

  testWidgets('safety number and verification', (tester) async {
    final t = await pumpApp(tester);
    await tester.tap(find.byTooltip('Options for Jo Park'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Safety number'));
    await tester.pumpAndSettle();

    expect(find.textContaining('safety number changed'), findsOneWidget);
    final sn = await t.core.safetyNumber(t.core.jo);
    expect(sn.digits.length, 60);
    expect(find.text(_rows(sn.digits)), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('verified-switch')));
    await tester.pumpAndSettle();
    final jo = (await t.core.contacts()).firstWhere((c) => c.accountId == t.core.jo);
    expect(jo.verified, isTrue);
    expect(jo.keyChanged, isFalse);
  });
}

String _rows(String d) {
  final groups = [for (var i = 0; i < 60; i += 5) d.substring(i, i + 5)];
  return [for (var i = 0; i < 12; i += 4) groups.sublist(i, i + 4).join('  ')].join('\n');
}
