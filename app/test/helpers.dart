import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:msv/app/app.dart';
import 'package:msv/app/prefs.dart';
import 'package:msv/app/services.dart';
import 'package:msv/core/fake_core.dart';

class TestApp {
  TestApp(this.core, this.services);
  final FakeCore core;
  final AppServices services;

  SilentSoundPlayer get sound => services.sound as SilentSoundPlayer;
  SilentNotifier get notifier => services.notifier as SilentNotifier;
  NoWindow get window => services.window as NoWindow;
}

/// Pumps the whole app against a FakeCore with no timers.
/// [wide] switches to the desktop (sidebar + tabs) layout; [revoked] starts
/// on a device the account removed (connect fails).
Future<TestApp> pumpApp(WidgetTester tester,
    {bool wide = false, bool registered = true, bool revoked = false}) async {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = wide ? const Size(1400, 1600) : const Size(480, 1800);
  addTearDown(tester.view.reset);
  final core = FakeCore(simulate: false, registered: registered, seed: 1, revoked: revoked);
  final services = AppServices.silent();
  await tester.pumpWidget(MsvApp(
    core: core,
    services: services,
    prefsStore: MemoryPrefsStore(),
    trackIdle: false,
  ));
  await tester.pumpAndSettle();
  return TestApp(core, services);
}

/// Finds text including inside Text.rich (message bodies, buddy subtitles).
Finder richText(String text) => find.text(text, findRichText: true);

Finder richTextContaining(String text) => find.textContaining(text, findRichText: true);

/// Opens a buddy's chat from the phone buddy list.
Future<void> openBuddy(WidgetTester tester, String name) async {
  await tester.tap(find.text(name).first);
  await tester.pumpAndSettle();
}

/// Taps the Chats tab in the phone shell.
Future<void> goToChats(WidgetTester tester) async {
  await tester.tap(find.widgetWithText(NavigationDestination, 'Chats'));
  await tester.pumpAndSettle();
}
