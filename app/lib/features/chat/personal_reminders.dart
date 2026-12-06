import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:path_provider/path_provider.dart';

import '../../app/android_bridge.dart';
import '../../core/core_api.dart';
import '../../l10n/l10n.dart';

typedef ReminderScope = ({AccountId accountId, DeviceId deviceId});
typedef ReminderTarget = ({ConversationId conv, MessageId messageId});

const personalReminderTitle = 'Message reminder';
const personalReminderAlert = 'A reminder you set is due.';

abstract interface class PersonalReminderStore {
  Future<Map<ReminderTarget, DateTime>> load(ReminderScope scope);
  Future<void> save(ReminderScope scope, Map<ReminderTarget, DateTime> entries);
}

class MemoryPersonalReminderStore implements PersonalReminderStore {
  final _scopes = <ReminderScope, Map<ReminderTarget, DateTime>>{};

  @override
  Future<Map<ReminderTarget, DateTime>> load(ReminderScope scope) async => {
    ...?_scopes[scope],
  };

  @override
  Future<void> save(
    ReminderScope scope,
    Map<ReminderTarget, DateTime> entries,
  ) async {
    if (entries.isEmpty) {
      _scopes.remove(scope);
    } else {
      _scopes[scope] = Map.of(entries);
    }
  }
}

/// Separate from UI prefs and the core's backup/sync. Only opaque IDs and
/// Unix timestamps are written; this store never sees a message or its text.
class FilePersonalReminderStore implements PersonalReminderStore {
  const FilePersonalReminderStore({this.directory = _reminderDirectory});

  final Future<Directory> Function() directory;

  static Future<Directory> _reminderDirectory() => Platform.isAndroid
      ? AndroidBridge.instance.noBackupDirectory()
      : getApplicationSupportDirectory();

  Future<File> _file(ReminderScope scope) async {
    final dir = await directory();
    return File(
      '${dir.path}${Platform.pathSeparator}'
      'message_reminders_${scope.accountId.hex}_${scope.deviceId.hex}.json',
    );
  }

  @override
  Future<Map<ReminderTarget, DateTime>> load(ReminderScope scope) async {
    final file = await _file(scope);
    if (!await file.exists()) return {};
    final text = await file.readAsString();
    try {
      final rows = jsonDecode(text);
      if (rows is! List) return {};
      final entries = <ReminderTarget, DateTime>{};
      for (final row in rows) {
        if (row case [String conv, String message, int due]
            when due > 0 && due <= 8640000000000000) {
          final convId = Uuid.tryParse(conv);
          final messageId = Uuid.tryParse(message);
          if (convId != null && messageId != null) {
            entries[(conv: convId, messageId: messageId)] =
                DateTime.fromMillisecondsSinceEpoch(due, isUtc: true);
          }
        }
      }
      return entries;
    } on FormatException {
      return {};
    }
  }

  @override
  Future<void> save(
    ReminderScope scope,
    Map<ReminderTarget, DateTime> entries,
  ) async {
    final file = await _file(scope);
    final tmp = File('${file.path}.tmp');
    if (entries.isEmpty) {
      if (await tmp.exists()) await tmp.delete();
      if (await file.exists()) await file.delete();
      return;
    }
    await file.parent.create(recursive: true);
    await tmp.writeAsString(
      jsonEncode([
        for (final entry in entries.entries)
          [
            entry.key.conv.hex,
            entry.key.messageId.hex,
            entry.value.millisecondsSinceEpoch,
          ],
      ]),
      flush: true,
    );
    await tmp.rename(file.path);
  }
}

class _ReminderSession {
  _ReminderSession(this.scope);

  final ReminderScope scope;
  Map<ReminderTarget, DateTime>? entries;
}

/// One timer while the app process runs. The owner activates only the signed-in
/// scope and sweeps again on resume. Overdue reminders survive a stopped app.
class PersonalReminders {
  PersonalReminders({
    required this.store,
    required this.isAvailable,
    required this.onDue,
    DateTime Function()? now,
  }) : _now = now ?? DateTime.now;

  final PersonalReminderStore store;
  final Future<bool> Function(ReminderTarget target) isAvailable;
  final void Function(List<ReminderTarget> targets) onDue;
  final DateTime Function() _now;

  static const _clockCheck = Duration(minutes: 1);
  static const _retryDelay = Duration(seconds: 30);
  Future<void> _work = Future.value();
  _ReminderSession? _session;
  Timer? _timer;

  ReminderScope? get scope => _session?.scope;

  void setScope(ReminderScope? scope) {
    if (scope != this.scope) {
      _timer?.cancel();
      _session = scope == null ? null : _ReminderSession(scope);
    }
    unawaited(sweep());
  }

  void dispose() => setScope(null);

  Future<void> clearScope(ReminderScope scope) {
    if (this.scope == scope) setScope(null);
    return _queue(() => store.save(scope, {}));
  }

  Future<DateTime?> dueAt(ReminderScope scope, ReminderTarget target) =>
      _read(scope, (entries) => entries[target]);

  /// Set or replace this message's one due time; null cancels it.
  Future<void> update(
    ReminderScope scope,
    ReminderTarget target,
    DateTime? due,
  ) => _read(scope, (entries) async {
    final session = _session!;
    if (due == null && !entries.containsKey(target)) return;
    final edited = {...entries};
    if (due == null) {
      edited.remove(target);
    } else {
      edited[target] = due.toUtc();
    }
    await _save(session, edited);
    _arm(session);
  });

  Future<T> _queue<T>(Future<T> Function() op) {
    final result = _work.then((_) => op());
    _work = result.then<void>((_) {}, onError: (Object _, StackTrace _) {});
    return result;
  }

  Future<Map<ReminderTarget, DateTime>> _load(_ReminderSession session) async =>
      session.entries ??= await store.load(session.scope);

  Future<void> _save(
    _ReminderSession session,
    Map<ReminderTarget, DateTime> entries,
  ) async {
    await store.save(session.scope, entries);
    session.entries = entries;
  }

  Future<T> _read<T>(
    ReminderScope scope,
    FutureOr<T> Function(Map<ReminderTarget, DateTime>) op,
  ) {
    final session = _session;
    return _queue(() async {
      if (session == null || session.scope != scope || session != _session) {
        throw StateError('Reminder account is not active');
      }
      final entries = await _load(session);
      if (session != _session) {
        throw StateError('Reminder account is not active');
      }
      return op(entries);
    });
  }

  Future<void> sweep() {
    final session = _session;
    if (session == null) return Future.value();
    return _queue(() async {
      if (session != _session) return;
      var retry = false;
      try {
        final entries = await _load(session);
        if (session != _session) return;
        final now = _now();
        final due = entries.entries.where((e) => !e.value.isAfter(now)).toList()
          ..sort((a, b) => a.value.compareTo(b.value));
        final remaining = {...entries};
        final alerts = <ReminderTarget>[];
        for (final entry in due) {
          try {
            if (await isAvailable(entry.key)) alerts.add(entry.key);
            remaining.remove(entry.key);
          } catch (error) {
            debugPrint('Message reminder lookup failed (${error.runtimeType})');
            retry = true;
          }
          if (session != _session) return;
        }
        // Consume before alerting so a restart won't repeat already-fired reminders.
        if (remaining.length != entries.length) {
          await _save(session, remaining);
          if (session == _session && alerts.isNotEmpty) onDue(alerts);
        }
      } catch (error) {
        debugPrint('Message reminder sweep failed (${error.runtimeType})');
        retry = true;
      } finally {
        _arm(session, retry: retry);
      }
    });
  }

  void _arm(_ReminderSession session, {bool retry = false}) {
    if (session != _session) return;
    _timer?.cancel();
    final entries = session.entries;
    if (entries?.isEmpty ?? !retry) return;
    var delay = retry ? _retryDelay : _clockCheck;
    final now = _now();
    for (final due in entries?.values ?? const <DateTime>[]) {
      final wait = due.difference(now);
      if (retry && wait <= Duration.zero) continue;
      if (wait < delay) delay = wait;
    }
    _timer = Timer(delay, () => unawaited(sweep()));
  }
}

String _dueLabel(BuildContext context, DateTime due) {
  final local = due.toLocal();
  final format = MaterialLocalizations.of(context);
  final time = format.formatTimeOfDay(
    TimeOfDay.fromDateTime(local),
    alwaysUse24HourFormat: MediaQuery.alwaysUse24HourFormatOf(context),
  );
  return '${format.formatMediumDate(local)} at $time';
}

Future<void> editPersonalReminder(
  BuildContext context,
  PersonalReminders reminders,
  ReminderTarget target,
) async {
  final scope = reminders.scope;
  if (scope == null) return;
  try {
    final existing = await reminders.dueAt(scope, target);
    if (!context.mounted) return;
    final delay = await showDialog<Duration>(
      context: context,
      builder: (ctx) => SimpleDialog(
        title: Text(existing == null ? 'Remind me' : 'Snooze reminder'),
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(24, 0, 24, 8),
            child: Text(
              existing == null
                  ? 'Only on this device. If the app isn’t running, you’ll be reminded when you reopen it.'
                  : 'Scheduled for ${_dueLabel(ctx, existing)} on this device.',
            ),
          ),
          for (final (label, delay) in const [
            ('In 15 minutes', Duration(minutes: 15)),
            ('In 1 hour', Duration(hours: 1)),
            ('In 1 day', Duration(days: 1)),
          ])
            SimpleDialogOption(
              onPressed: () => Navigator.pop(ctx, delay),
              child: Text(label),
            ),
          if (existing != null)
            SimpleDialogOption(
              onPressed: () => Navigator.pop(ctx, Duration.zero),
              child: const Text('Remove reminder'),
            ),
          SimpleDialogOption(
            onPressed: () => Navigator.pop(ctx),
            child: Text(ctx.l10n.cancel),
          ),
        ],
      ),
    );
    if (!context.mounted || delay == null) return;
    final due = delay == Duration.zero ? null : DateTime.now().add(delay);
    await reminders.update(scope, target, due);
    if (!context.mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(
          due == null
              ? 'Reminder removed.'
              : 'Reminder set for ${_dueLabel(context, due)}.',
        ),
      ),
    );
  } catch (_) {
    if (context.mounted) {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(
          content: Text('Could not update the reminder. Try again.'),
        ),
      );
    }
  }
}
