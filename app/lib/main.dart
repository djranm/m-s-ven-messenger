import 'package:flutter/widgets.dart';

import 'app/app.dart';
import 'app/platform_services.dart';
import 'app/prefs.dart';
import 'core/fake_core.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  // Until msv-core is bridged with flutter_rust_bridge, run against the
  // in-memory fake (demo mode with simulated buddies).
  final core = FakeCore();
  runApp(MsvApp(
    core: core,
    services: createPlatformServices(),
    prefsStore: FilePrefsStore(),
  ));
}
