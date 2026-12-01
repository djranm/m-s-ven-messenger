import 'package:intl/intl.dart';

import '../core/core_api.dart';

String deviceLabel(DeviceKind k) => switch (k) {
      DeviceKind.desktop => 'desktop',
      DeviceKind.phone => 'phone',
      DeviceKind.bot => 'bot',
    };

/// "Active on desktop", "Idle · phone", "Busy · desktop", "Offline".
String presenceLabel(PresenceView p) {
  if (p.device == DeviceKind.bot) return 'Bot';
  final d = p.device == null ? '' : deviceLabel(p.device!);
  switch (p.overall) {
    case OverallPresence.offline:
      return 'Offline';
    case OverallPresence.active:
      if (p.busy) return d.isEmpty ? 'Busy' : 'Busy · $d';
      return d.isEmpty ? 'Active' : 'Active on $d';
    case OverallPresence.idle:
      if (p.busy) return d.isEmpty ? 'Busy' : 'Busy · $d';
      return d.isEmpty ? 'Idle' : 'Idle · $d';
  }
}

DateTime _dt(int ms) => DateTime.fromMillisecondsSinceEpoch(ms);

bool _sameDay(DateTime a, DateTime b) =>
    a.year == b.year && a.month == b.month && a.day == b.day;

/// Compact timestamp for lists: "14:05", "Yesterday", "Tue", "3 Mar 2026".
String formatListTime(int ms, {DateTime? now}) {
  final t = _dt(ms);
  final n = now ?? DateTime.now();
  if (_sameDay(t, n)) return DateFormat.Hm().format(t);
  if (_sameDay(t, n.subtract(const Duration(days: 1)))) return 'Yesterday';
  if (n.difference(t).inDays < 7) return DateFormat.E().format(t);
  if (t.year == n.year) return DateFormat.MMMd().format(t);
  return DateFormat.yMMMd().format(t);
}

String formatClock(int ms) => DateFormat.Hm().format(_dt(ms));

/// Day separator in chats: "Today", "Yesterday", "Monday 3 March".
String formatDay(int ms, {DateTime? now}) {
  final t = _dt(ms);
  final n = now ?? DateTime.now();
  if (_sameDay(t, n)) return 'Today';
  if (_sameDay(t, n.subtract(const Duration(days: 1)))) return 'Yesterday';
  if (t.year == n.year) return DateFormat('EEEE d MMMM').format(t);
  return DateFormat('EEEE d MMMM y').format(t);
}

String formatFull(int ms) => DateFormat.yMMMd().add_Hm().format(_dt(ms));

bool sameDay(int a, int b) => _sameDay(_dt(a), _dt(b));

const disappearingOptions = <int>[0, 300, 3600, 86400, 604800, 2419200];

String disappearingLabel(int seconds) {
  if (seconds <= 0) return 'Off';
  if (seconds % 604800 == 0) {
    final w = seconds ~/ 604800;
    return w == 4 ? '4 weeks' : (w == 1 ? '1 week' : '$w weeks');
  }
  if (seconds % 86400 == 0) return _plural(seconds ~/ 86400, 'day');
  if (seconds % 3600 == 0) return _plural(seconds ~/ 3600, 'hour');
  if (seconds % 60 == 0) return _plural(seconds ~/ 60, 'minute');
  return _plural(seconds, 'second');
}

String _plural(int n, String unit) => n == 1 ? '1 $unit' : '$n ${unit}s';

String statusLabel(MessageStatus s) => switch (s) {
      MessageStatus.queued => 'Queued',
      MessageStatus.sent => 'Sent',
      MessageStatus.delivered => 'Delivered',
      MessageStatus.read => 'Read',
      MessageStatus.failed => 'Failed',
    };

/// Human text for a system event.
String systemEventText(SystemEvent e, String Function(AccountId) nm) => switch (e) {
      MemberAdded(:final by, :final who) => '${nm(by)} added ${nm(who)}',
      MemberRemoved(:final by, :final who) => '${nm(by)} removed ${nm(who)}',
      MemberLeft(:final who) => '${nm(who)} left',
      Renamed(:final by, :final name) => '${nm(by)} renamed the group to "$name"',
      DeviceAdded(:final who, :final kind) => '${nm(who)} added a ${deviceLabel(kind)}',
      KeyChanged(:final who) => "${nm(who)}'s safety number changed",
      DisappearingChanged(:final by, :final seconds) => seconds == 0
          ? '${nm(by)} turned off disappearing messages'
          : '${nm(by)} set messages to disappear after ${disappearingLabel(seconds)}',
      AdminChanged(:final by, :final who, :final admin) => admin
          ? '${nm(by)} made ${nm(who)} an admin'
          : '${nm(by)} removed ${nm(who)} as admin',
      AvatarChanged(:final by) => '${nm(by)} changed the group picture',
    };

/// One-line preview of a message for lists and notifications.
String messagePreview(MessageView m, String Function(AccountId) name) {
  if (m.deleted) return 'Message deleted';
  return switch (m.body) {
    TextBody(:final body) => body.replaceAll('\n', ' '),
    NudgeBody() => '${name(m.sender)} sent a nudge!',
    SystemBody(:final event) => systemEventText(event, name),
    UnsupportedBody() => 'Unsupported message (update m-s-ven)',
  };
}

String initials(String name) {
  final parts = name.trim().split(RegExp(r'\s+')).where((p) => p.isNotEmpty).toList();
  if (parts.isEmpty) return '?';
  String first(String s) => String.fromCharCode(s.runes.first).toUpperCase();
  if (parts.length == 1) return first(parts[0]);
  return first(parts[0]) + first(parts.last);
}
