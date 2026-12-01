// Real platform implementations of the interfaces in services.dart.
import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_local_notifications/flutter_local_notifications.dart';
import 'package:just_audio/just_audio.dart' as ja;
import 'package:path_provider/path_provider.dart';
import 'package:tray_manager/tray_manager.dart' as tray;
import 'package:window_manager/window_manager.dart' as wm;

import '../core/core_api.dart';
import '../l10n/l10n.dart';
import 'idle_monitor.dart';
import 'services.dart';

AppServices createPlatformServices() {
  final desktop = Platform.isLinux || Platform.isWindows || Platform.isMacOS;
  return AppServices(
    sound: Platform.isAndroid ? JustAudioSoundPlayer() : ProcessSoundPlayer(),
    notifier: LocalNotifier(),
    tray: desktop ? NativeTray() : NoTray(),
    window: desktop ? NativeWindow() : NoWindow(),
    idle: desktop ? NativeIdleMonitor() : const NoIdleMonitor(),
  );
}

String _asset(SoundKind k) => switch (k) {
      SoundKind.signIn => 'assets/sounds/sign_in.wav',
      SoundKind.message => 'assets/sounds/message.wav',
      SoundKind.nudge => 'assets/sounds/nudge.wav',
    };

/// Android: just_audio (ExoPlayer).
class JustAudioSoundPlayer implements SoundPlayer {
  final Map<SoundKind, ja.AudioPlayer> _players = {};

  @override
  Future<void> play(SoundKind kind) async {
    try {
      final p = _players.putIfAbsent(kind, ja.AudioPlayer.new);
      await p.setAsset(_asset(kind));
      await p.seek(Duration.zero);
      unawaited(p.play());
    } catch (e) {
      debugPrint('sound: $e');
    }
  }
}

/// Desktop: plays the WAV with the OS's own command-line player, so no
/// GStreamer/Media Foundation plugin is needed (pw-play/paplay/aplay on Linux,
/// afplay on macOS, PowerShell's SoundPlayer on Windows).
class ProcessSoundPlayer implements SoundPlayer {
  final Map<SoundKind, String> _files = {};
  List<String>? _linuxCmd;

  Future<String> _file(SoundKind k) async {
    final cached = _files[k];
    if (cached != null) return cached;
    final data = await rootBundle.load(_asset(k));
    final dir = await getTemporaryDirectory();
    final f = File('${dir.path}/msv_${k.name}.wav');
    await f.writeAsBytes(data.buffer.asUint8List(), flush: true);
    return _files[k] = f.path;
  }

  Future<List<String>?> _findLinuxPlayer() async {
    for (final cmd in ['pw-play', 'paplay', 'aplay']) {
      final r = await Process.run('sh', ['-c', 'command -v $cmd']);
      if (r.exitCode == 0) return [cmd];
    }
    return const [];
  }

  @override
  Future<void> play(SoundKind kind) async {
    try {
      final path = await _file(kind);
      if (Platform.isLinux) {
        _linuxCmd ??= await _findLinuxPlayer();
        if (_linuxCmd!.isEmpty) return;
        await Process.start(_linuxCmd!.first, [path], mode: ProcessStartMode.detached);
      } else if (Platform.isMacOS) {
        await Process.start('afplay', [path], mode: ProcessStartMode.detached);
      } else if (Platform.isWindows) {
        await Process.start(
          'powershell',
          ['-NoProfile', '-Command', "(New-Object Media.SoundPlayer '$path').PlaySync()"],
          mode: ProcessStartMode.detached,
        );
      }
    } catch (e) {
      debugPrint('sound: $e');
    }
  }
}

/// flutter_local_notifications: Linux (D-Bus), Windows, macOS, Android.
class LocalNotifier implements Notifier {
  final _plugin = FlutterLocalNotificationsPlugin();
  bool _ready = false;
  void Function(NotificationAction)? _onAction;

  static const _reply = 'reply';
  static const _markRead = 'mark_read';
  static const _category = 'msv_message';

  @override
  Future<void> init(void Function(NotificationAction action) onAction) async {
    _onAction = onAction;
    final l = _l10n;
    try {
      _ready = await _plugin.initialize(
            settings: InitializationSettings(
              android: const AndroidInitializationSettings('@mipmap/ic_launcher'),
              macOS: DarwinInitializationSettings(notificationCategories: [
                DarwinNotificationCategory(_category, actions: [
                  DarwinNotificationAction.text(_reply, l.notifyReply, buttonTitle: l.notifySend),
                  DarwinNotificationAction.plain(_markRead, l.notifyMarkRead),
                ]),
              ]),
              linux: LinuxInitializationSettings(defaultActionName: l.open),
              windows: const WindowsInitializationSettings(
                appName: 'm-s-ven',
                appUserModelId: 'org.msven.msv',
                guid: '6b0c2b4e-8f1e-4b9a-9f63-2f6f7c3f1a21',
              ),
            ),
            onDidReceiveNotificationResponse: _onResponse,
          ) ??
          false;
      if (Platform.isAndroid) {
        await _plugin
            .resolvePlatformSpecificImplementation<AndroidFlutterLocalNotificationsPlugin>()
            ?.requestNotificationsPermission();
      }
    } catch (e) {
      debugPrint('notifications unavailable: $e');
      _ready = false;
    }
  }

  void _onResponse(NotificationResponse r) {
    final parts = (r.payload ?? '').split(':');
    final conv = parts.isNotEmpty ? Uuid.tryParse(parts[0]) : null;
    if (conv == null) return;
    final msg = parts.length > 1 ? Uuid.tryParse(parts[1]) : null;
    final input = r.input ?? r.data[_reply] as String?;
    final action = switch (r.actionId) {
      _reply => ReplyAction(conv, msg, (input == null || input.isEmpty) ? null : input),
      _markRead => MarkReadAction(conv, msg),
      _ => OpenAction(conv, msg),
    };
    _onAction?.call(action);
  }

  AppLocalizations get _l10n => platformL10n();

  static int _idFor(ConversationId c) => c.hashCode & 0x7fffffff;

  NotificationDetails _details({required bool actions, bool urgent = false}) {
    final l = _l10n;
    return NotificationDetails(
        android: AndroidNotificationDetails(
          urgent ? 'urgent' : 'messages',
          urgent ? l.notifyChannelUrgent : l.notifyChannelMessages,
          importance: urgent ? Importance.max : Importance.high,
          priority: urgent ? Priority.max : Priority.high,
          actions: actions
              ? [
                  AndroidNotificationAction(_reply, l.notifyReply,
                      inputs: [AndroidNotificationActionInput(label: l.notifyReply)]),
                  AndroidNotificationAction(_markRead, l.notifyMarkRead),
                ]
              : null,
        ),
        macOS: DarwinNotificationDetails(categoryIdentifier: actions ? _category : null),
        linux: LinuxNotificationDetails(
          category: LinuxNotificationCategory.imReceived,
          urgency: urgent ? LinuxNotificationUrgency.critical : LinuxNotificationUrgency.normal,
          actions: actions
              ? [
                  LinuxNotificationAction(key: _reply, label: l.notifyReply),
                  LinuxNotificationAction(key: _markRead, label: l.notifyMarkRead),
                ]
              : const [],
        ),
        windows: WindowsNotificationDetails(
          inputs: actions ? [WindowsTextInput(id: _reply, placeHolderContent: l.notifyReplyHint)] : const [],
          actions: actions
              ? [
                  WindowsAction(content: l.notifySend, arguments: _reply, inputId: _reply),
                  WindowsAction(content: l.notifyMarkRead, arguments: _markRead),
                ]
              : const [],
        ),
      );
  }

  @override
  Future<void> showMessage(NotifyEvent e) async {
    if (!_ready) return;
    try {
      await _plugin.show(
        id: _idFor(e.conv),
        title: e.title,
        body: e.body,
        notificationDetails: _details(actions: true, urgent: e.urgent),
        payload: '${e.conv.hex}:${e.messageId.hex}',
      );
    } catch (err) {
      debugPrint('notify: $err');
    }
  }

  @override
  Future<void> showAlert(String title, String body, {ConversationId? conv}) async {
    if (!_ready) return;
    try {
      await _plugin.show(
        id: 1,
        title: title,
        body: body,
        notificationDetails: _details(actions: false),
        payload: conv?.hex,
      );
    } catch (err) {
      debugPrint('notify: $err');
    }
  }

  @override
  Future<void> clear(ConversationId conv) async {
    if (!_ready) return;
    try {
      await _plugin.cancel(id: _idFor(conv));
    } catch (_) {}
  }
}

/// System tray via tray_manager's native API.
class NativeTray implements TrayController {
  tray.TrayIcon? _icon;
  tray.MenuItem? _busyItem;
  TrayStatus? _status;

  @override
  Future<bool> init(TrayCallbacks callbacks) async {
    try {
      if (!tray.TrayManager.instance.isSupported()) return false;
      final icon = tray.TrayIcon.create();
      if (icon == null) return false;
      _icon = icon;
      final l = platformL10n();
      final menu = tray.Menu.create()!;
      tray.MenuItem item(String label, void Function() onClick,
          {tray.MenuItemType type = tray.MenuItemType.normal}) {
        final i = tray.MenuItem.createWithLabelAndType(label, type)!;
        i.addListener((e) {
          if (e is tray.MenuItemClickedEvent) onClick();
        });
        return i;
      }

      menu.addItem(item(l.trayShow, callbacks.onShow));
      menu.addSeparator();
      _busyItem = item(l.trayBusy, () => callbacks.onSetBusy(!_busy),
          type: tray.MenuItemType.checkbox);
      menu.addItem(_busyItem);
      menu.addSeparator();
      menu.addItem(item(l.trayQuit, callbacks.onQuit));
      icon.setContextMenu(menu);
      icon.setContextMenuTrigger(tray.ContextMenuTrigger.rightClicked);
      icon.addListener((e) {
        if (e is tray.TrayIconClickedEvent) callbacks.onShow();
      });
      icon.setVisible(true);
      await update(TrayStatus.active, busy: false, unread: 0);
      return true;
    } catch (e) {
      debugPrint('tray unavailable: $e');
      return false;
    }
  }

  bool _busy = false;

  @override
  Future<void> update(TrayStatus status, {required bool busy, required int unread}) async {
    final icon = _icon;
    if (icon == null) return;
    _busy = busy;
    if (status != _status) {
      _status = status;
      final ext = Platform.isWindows ? 'ico' : 'png';
      icon.icon = tray.ImageAsset.fromAsset('assets/tray/${status.name}.$ext');
    }
    _busyItem?.state = busy ? tray.MenuItemState.checked : tray.MenuItemState.unchecked;
    final l = platformL10n();
    final label = switch (status) {
      TrayStatus.active => l.presenceActive,
      TrayStatus.idle => l.presenceIdle,
      TrayStatus.busy => l.presenceBusy,
      TrayStatus.offline => l.presenceOffline,
    };
    icon.setTooltip(unread > 0 ? l.trayTooltipUnread(label, unread) : l.trayTooltip(label));
  }

  @override
  Future<void> dispose() async {
    _icon?.setVisible(false);
    _icon = null;
  }
}

/// The single app window via window_manager's native API.
class NativeWindow implements WindowController {
  NativeWindow() {
    try {
      _window = wm.WindowManager.instance.getCurrent();
      _window?.addListener((e) {
        if (e is wm.WindowCloseRequestedEvent && _closeToTray) {
          e.request.cancel();
          _window?.hide();
        }
      });
    } catch (e) {
      debugPrint('window_manager unavailable: $e');
    }
  }

  wm.Window? _window;
  bool _closeToTray = false;
  bool _shaking = false;

  @override
  bool get isDesktop => true;

  @override
  Future<void> shake() async {
    final w = _window;
    if (w == null || _shaking) return;
    _shaking = true;
    try {
      final origin = w.position.toOffset();
      const offsets = [-10.0, 10.0, -8.0, 8.0, -5.0, 5.0, -2.0, 2.0, 0.0];
      for (var i = 0; i < offsets.length; i++) {
        final dy = i.isEven ? 3.0 : -3.0;
        w.position = (origin + Offset(offsets[i], i == offsets.length - 1 ? 0 : dy)).toNative();
        await Future<void>.delayed(const Duration(milliseconds: 35));
      }
      w.position = origin.toNative();
    } catch (e) {
      debugPrint('shake: $e');
    } finally {
      _shaking = false;
    }
  }

  @override
  Future<void> showAndFocus() async {
    try {
      _window?.show();
      _window?.focus();
    } catch (_) {}
  }

  @override
  void setCloseToTray(bool enabled) => _closeToTray = enabled;

  @override
  Future<void> quit() async {
    _closeToTray = false;
    await SystemNavigator.pop();
    exit(0);
  }
}
