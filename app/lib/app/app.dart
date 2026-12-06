import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../core/core_api.dart';
import '../features/chat/personal_reminders.dart';
import '../features/devices/revoked_screen.dart';
import '../features/onboarding/onboarding_screen.dart';
import '../features/settings/backup_and_push_screens.dart';
import '../l10n/l10n.dart';
import 'android_bridge.dart';
import 'app_controller.dart';
import 'prefs.dart';
import 'routing.dart';
import 'services.dart';
import 'shell.dart';
import 'theme.dart';
import 'widgets.dart';

class MsvApp extends StatefulWidget {
  const MsvApp({
    super.key,
    required this.core,
    required this.services,
    required this.prefsStore,
    this.reminderStore,
    this.trackIdle = true,
  });

  final MsvCore core;
  final AppServices services;
  final PrefsStore prefsStore;
  final PersonalReminderStore? reminderStore;
  final bool trackIdle;

  @override
  State<MsvApp> createState() => _MsvAppState();
}

class _MsvAppState extends State<MsvApp> {
  late final UiPrefs prefs = UiPrefs(widget.prefsStore);
  late final AppController app = AppController(
    core: widget.core,
    services: widget.services,
    prefs: prefs,
    reminderStore: widget.reminderStore,
    trackIdle: widget.trackIdle,
  );

  @override
  void initState() {
    super.initState();
    prefs.addListener(_prefsChanged);
    prefs.load();
    app.start();
  }

  void _prefsChanged() =>
      widget.services.window.setCloseToTray(app.hasTray && prefs.closeToTray);

  @override
  void dispose() {
    prefs.removeListener(_prefsChanged);
    app.dispose();
    prefs.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return MultiProvider(
      providers: [
        ChangeNotifierProvider<UiPrefs>.value(value: prefs),
        ChangeNotifierProvider<AppController>.value(value: app),
        ChangeNotifierProvider<ChatTabs>.value(value: app.tabs),
      ],
      child: Consumer<UiPrefs>(
        builder: (context, prefs, _) => MaterialApp(
          onGenerateTitle: (context) => context.l10n.appName,
          localizationsDelegates: const [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          debugShowCheckedModeBanner: false,
          theme: buildTheme(prefs.skin, Brightness.light),
          darkTheme: buildTheme(prefs.skin, Brightness.dark),
          themeMode: prefs.themeMode,
          builder: (context, child) {
            app.l10n = context.l10n;
            // Strings for the controller's toasts and notifications.
            app.l10n = context.l10n;
            return Listener(
              behavior: HitTestBehavior.translucent,
              onPointerDown: (_) => app.userActivity(),
              onPointerHover: (_) => app.userActivity(),
              onPointerSignal: (_) => app.userActivity(),
              child: LayoutBuilder(
                builder: (context, c) => DesktopScope(
                  wide: c.maxWidth >= kDesktopBreakpoint,
                  child: RevokedGate(child: NudgeShaker(child: child!)),
                ),
              ),
            );
          },
          home: const RootGate(),
        ),
      ),
    );
  }
}

class RootGate extends StatelessWidget {
  const RootGate({super.key});

  @override
  Widget build(BuildContext context) {
    final phase = context.select<AppController, AppPhase>((a) => a.phase);
    return switch (phase) {
      AppPhase.loading => const Scaffold(body: Center(child: CircularProgressIndicator())),
      AppPhase.onboarding => const OnboardingScreen(),
      AppPhase.ready => const HomeHost(),
      // Normally covered by RevokedGate (above all routes).
      AppPhase.revoked => const DeviceRevokedScreen(),
    };
  }
}

/// Hosts the shell and handles app-wide side effects: lifecycle, toasts,
/// nudges (shake), notification "open" requests, keyboard activity.
class HomeHost extends StatefulWidget {
  const HomeHost({super.key});

  @override
  State<HomeHost> createState() => _HomeHostState();
}

class _HomeHostState extends State<HomeHost> with WidgetsBindingObserver {
  late final AppController app = context.read<AppController>();
  final List<StreamSubscription<Object?>> _subs = [];

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    HardwareKeyboard.instance.addHandler(_onKey);
    _subs
      ..add(app.toasts.listen(_onToast))
      ..add(app.nudges.listen(_onNudge))
      ..add(app.openRequests.listen((r) {
        if (mounted) AppNav.openChat(context, r.$1, at: r.$2);
      }))
      ..add(AndroidBridge.instance.shares.listen((s) {
        if (mounted) showShareTargetPicker(context, s);
      }))
      ..add(AndroidBridge.instance.upRegistrations.listen((r) async {
        try {
          final reg = await app.core.registerUpApp(r.$1, r.$2);
          await AndroidBridge.instance.announceUpEndpoint(reg.token, reg.endpoint);
        } catch (_) {}
      }))
      ..add(AndroidBridge.instance.upUnregistrations.listen((tok) {
        unawaited(app.core.unregisterUpApp(tok));
      }));
    app.activatePersonalReminders();
    AndroidBridge.instance.init();
    unawaited(AndroidBridge.instance.takePendingShare().then((s) {
      if (s != null && mounted) showShareTargetPicker(context, s);
    }));
  }

  bool _onKey(KeyEvent e) {
    app.userActivity();
    return false;
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) => app.onLifecycle(state);

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    HardwareKeyboard.instance.removeHandler(_onKey);
    for (final s in _subs) {
      s.cancel();
    }
    super.dispose();
  }

  void _onToast(AppToast t) {
    if (!mounted) return;
    final messenger = ScaffoldMessenger.of(context);
    final who = t.accountId;
    final conv = t.conv;
    final scope = app.reminders.scope;
    messenger.showSnackBar(SnackBar(
      behavior: SnackBarBehavior.floating,
      width: DesktopScope.read(context) ? 420 : null,
      backgroundColor: t.warning ? Theme.of(context).colorScheme.errorContainer : null,
      content: Text(
        t.body == null || t.body!.isEmpty ? t.title : '${t.title}\n${t.body}',
        style: t.warning
            ? TextStyle(color: Theme.of(context).colorScheme.onErrorContainer)
            : null,
      ),
      action: conv != null
          ? SnackBarAction(
              label: context.l10n.open,
              onPressed: () {
                if (mounted && scope != null && app.reminders.scope == scope) {
                  unawaited(guard(context, () => AppNav.openChat(context, conv, at: t.messageId)));
                }
              },
            )
          : who == null
              ? null
              : SnackBarAction(label: context.l10n.open, onPressed: () => AppNav.openDm(context, who)),
    ));
  }

  void _onNudge(NudgeEvent e) {
    if (!mounted) return;
    final desktop = DesktopScope.read(context);
    if (desktop) {
      // Classic behaviour: the conversation pops open.
      app.tabs.show(e.conv);
      app.services.window.showAndFocus();
    }
    ScaffoldMessenger.of(context).showSnackBar(SnackBar(
      behavior: SnackBarBehavior.floating,
      width: desktop ? 420 : null,
      content: Text(context.l10n.nudgeReceived(app.nameOf(e.accountId))),
      action: desktop
          ? null
          : SnackBarAction(label: context.l10n.open, onPressed: () => AppNav.openChat(context, e.conv)),
    ));
  }

  @override
  Widget build(BuildContext context) =>
      DesktopScope.of(context) ? const DesktopShell() : const PhoneShell();
}

/// Shakes on nudges: the native window on desktop, the app content
/// elsewhere. Does nothing when the OS asks for reduced motion.
class NudgeShaker extends StatefulWidget {
  const NudgeShaker({super.key, required this.child});

  final Widget child;

  @override
  State<NudgeShaker> createState() => _NudgeShakerState();
}

class _NudgeShakerState extends State<NudgeShaker> with SingleTickerProviderStateMixin {
  late final AppController app = context.read<AppController>();
  late final AnimationController _shake =
      AnimationController(vsync: this, duration: const Duration(milliseconds: 500));
  StreamSubscription<NudgeEvent>? _sub;

  @override
  void initState() {
    super.initState();
    _sub = app.nudges.listen((_) {
      if (!mounted || MediaQuery.disableAnimationsOf(context)) return;
      if (app.services.window.isDesktop) {
        app.services.window.shake();
      } else {
        _shake.forward(from: 0);
      }
    });
  }

  @override
  void dispose() {
    _sub?.cancel();
    _shake.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: _shake,
      builder: (context, child) {
        final t = _shake.value;
        final dx = t == 0 || t == 1 ? 0.0 : 12 * (1 - t) * _wave(t);
        return Transform.translate(
          key: const ValueKey('nudge-shaker'),
          offset: Offset(dx, 0),
          child: child,
        );
      },
      child: widget.child,
    );
  }

  static double _wave(double t) {
    // A few back-and-forth swings.
    final phase = (t * 8) % 2;
    return phase < 1 ? phase * 2 - 1 : 3 - phase * 2;
  }
}

/// Convenience used by tests and main: is [id] the current account?
bool isMe(BuildContext context, AccountId id) => context.read<AppController>().me == id;
