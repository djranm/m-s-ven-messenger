import 'package:flutter/widgets.dart';

import 'app/app.dart';
import 'app/platform_services.dart';
import 'app/prefs.dart';
import 'app/startup_error.dart';
import 'core/core_bootstrap.dart';
import 'features/chat/personal_reminders.dart';

/// Runs against the Rust core; `--demo` (or MSV_DEMO=1) runs the in-memory
/// FakeCore with simulated buddies instead.
Future<void> main(List<String> args) async {
  WidgetsFlutterBinding.ensureInitialized();
  try {
    final core = await openCore(args);
    runApp(MsvApp(
      core: core,
      services: createPlatformServices(),
      prefsStore: FilePrefsStore(),
      reminderStore: const FilePersonalReminderStore(),
    ));
  } on StartupFailure catch (e) {
    debugPrint('msv: startup failed: $e');
    runApp(StartupErrorApp(title: e.title, detail: e.detail));
  }
}
