import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:msv/app/app.dart';
import 'package:msv/app/prefs.dart';
import 'package:msv/app/services.dart';
import 'package:msv/core/core_api.dart';
import 'package:msv/core/fake_core.dart';

void main() {
  Future<FakeCore> pump(WidgetTester tester, IdleMonitor idle) async {
    final core = FakeCore(simulate: false, registered: true, seed: 1);
    await tester.pumpWidget(MsvApp(
      core: core,
      services: AppServices.silent(idle: idle),
      prefsStore: MemoryPrefsStore(),
    ));
    await tester.pumpAndSettle();
    addTearDown(() => tester.pumpWidget(const SizedBox()));
    return core;
  }

  testWidgets('presence follows the OS-wide idle time (polled every 15 s)', (tester) async {
    final idle = FakeIdleMonitor(0);
    final core = await pump(tester, idle);
    expect(core.reportedPresence, PresenceState.active);

    // Input elsewhere on the desktop keeps us active past 5 minutes.
    await tester.pump(const Duration(minutes: 6));
    expect(idle.polls, greaterThanOrEqualTo(20));
    expect(core.reportedPresence, PresenceState.active);

    idle.seconds = 299;
    await tester.pump(const Duration(seconds: 15));
    expect(core.reportedPresence, PresenceState.active);

    idle.seconds = 300;
    await tester.pump(const Duration(seconds: 15));
    expect(core.reportedPresence, PresenceState.idle);

    idle.seconds = 1;
    await tester.pump(const Duration(seconds: 15));
    expect(core.reportedPresence, PresenceState.active);
  });

  testWidgets('input in the window counts at once; without an OS answer the window decides',
      (tester) async {
    final idle = FakeIdleMonitor(400);
    final core = await pump(tester, idle);
    await tester.pump(const Duration(seconds: 15));
    expect(core.reportedPresence, PresenceState.idle);

    await tester.tap(find.byType(Scaffold).first, warnIfMissed: false);
    await tester.pump();
    expect(core.reportedPresence, PresenceState.active);

    // No OS idle time: the recent click in the window keeps us active.
    idle.seconds = null;
    await tester.pump(const Duration(seconds: 15));
    expect(core.reportedPresence, PresenceState.active);
  });
}
