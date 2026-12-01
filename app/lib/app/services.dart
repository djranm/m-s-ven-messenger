// Platform integrations behind small interfaces so widget tests need no
// native plugins (audio, notifications, tray, window). Real implementations
// live in platform_services.dart.
import 'dart:async';

import '../core/core_api.dart';

enum SoundKind { signIn, message, nudge }

abstract interface class SoundPlayer {
  Future<void> play(SoundKind kind);
}

class SilentSoundPlayer implements SoundPlayer {
  final List<SoundKind> played = [];

  @override
  Future<void> play(SoundKind kind) async => played.add(kind);
}

/// A user action on a system notification.
sealed class NotificationAction {
  const NotificationAction(this.conv, this.messageId);
  final ConversationId conv;
  final MessageId? messageId;
}

class OpenAction extends NotificationAction {
  const OpenAction(super.conv, super.messageId);
}

class MarkReadAction extends NotificationAction {
  const MarkReadAction(super.conv, super.messageId);
}

/// Quick reply. [text] is null where the platform has no inline input
/// (Linux): the app then opens the chat with the composer focused.
class ReplyAction extends NotificationAction {
  const ReplyAction(super.conv, super.messageId, this.text);
  final String? text;
}

abstract interface class Notifier {
  Future<void> init(void Function(NotificationAction action) onAction);
  Future<void> showMessage(NotifyEvent e);
  Future<void> showAlert(String title, String body, {ConversationId? conv});
  Future<void> clear(ConversationId conv);
}

class SilentNotifier implements Notifier {
  final List<String> shown = [];
  void Function(NotificationAction)? onAction;

  @override
  Future<void> init(void Function(NotificationAction action) onAction) async =>
      this.onAction = onAction;

  @override
  Future<void> showMessage(NotifyEvent e) async => shown.add('${e.title}: ${e.body}');

  @override
  Future<void> showAlert(String title, String body, {ConversationId? conv}) async =>
      shown.add('$title: $body');

  /// Conversations whose notifications were withdrawn, in order.
  final List<ConversationId> cleared = [];

  @override
  Future<void> clear(ConversationId conv) async => cleared.add(conv);
}

enum TrayStatus { active, idle, busy, offline }

class TrayCallbacks {
  const TrayCallbacks({
    required this.onShow,
    required this.onSetBusy,
    required this.onQuit,
  });
  final void Function() onShow;
  final void Function(bool busy) onSetBusy;
  final void Function() onQuit;
}

abstract interface class TrayController {
  /// Returns false when the platform has no tray (Android, or a desktop
  /// without a StatusNotifier host).
  Future<bool> init(TrayCallbacks callbacks);
  Future<void> update(TrayStatus status, {required bool busy, required int unread});
  Future<void> dispose();
}

class NoTray implements TrayController {
  @override
  Future<bool> init(TrayCallbacks callbacks) async => false;
  @override
  Future<void> update(TrayStatus status, {required bool busy, required int unread}) async {}
  @override
  Future<void> dispose() async {}
}

abstract interface class WindowController {
  bool get isDesktop;

  /// Shake the window (nudge). Callers check reduced motion first.
  Future<void> shake();
  Future<void> showAndFocus();

  /// When enabled, closing the window hides it (the tray keeps running).
  void setCloseToTray(bool enabled);
  Future<void> quit();
}

class NoWindow implements WindowController {
  int shakes = 0;
  @override
  bool get isDesktop => false;
  @override
  Future<void> shake() async => shakes++;
  @override
  Future<void> showAndFocus() async {}
  @override
  void setCloseToTray(bool enabled) {}
  @override
  Future<void> quit() async {}
}

/// OS-wide user idle time (desktop): seconds since the last keyboard/mouse
/// input anywhere in the session, not just in the app's window.
abstract interface class IdleMonitor {
  /// Null when the platform cannot tell; the app then falls back to input in
  /// its own window.
  Future<int?> idleSeconds();
}

class NoIdleMonitor implements IdleMonitor {
  const NoIdleMonitor();
  @override
  Future<int?> idleSeconds() async => null;
}

/// Test double: reports whatever [seconds] is set to.
class FakeIdleMonitor implements IdleMonitor {
  FakeIdleMonitor([this.seconds]);
  int? seconds;
  int polls = 0;

  @override
  Future<int?> idleSeconds() async {
    polls++;
    return seconds;
  }
}

class AppServices {
  const AppServices({
    required this.sound,
    required this.notifier,
    required this.tray,
    required this.window,
    this.idle = const NoIdleMonitor(),
  });

  factory AppServices.silent({IdleMonitor idle = const NoIdleMonitor()}) => AppServices(
        sound: SilentSoundPlayer(),
        notifier: SilentNotifier(),
        tray: NoTray(),
        window: NoWindow(),
        idle: idle,
      );

  final SoundPlayer sound;
  final Notifier notifier;
  final TrayController tray;
  final WindowController window;
  final IdleMonitor idle;
}
