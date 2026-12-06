import 'package:intl/intl.dart';

import '../core/core_api.dart';
import '../l10n/l10n.dart';

String deviceLabel(AppLocalizations l, DeviceKind k) => switch (k) {
      DeviceKind.desktop => l.deviceDesktop,
      DeviceKind.phone => l.devicePhone,
      DeviceKind.bot => l.deviceBot,
    };

/// "Active on desktop", "Idle · phone", "Offline — Last seen today".
String presenceLabel(AppLocalizations l, PresenceView p) {
  final label = _livePresenceLabel(l, p);
  if (p.overall == OverallPresence.active) return label;
  return switch (p.lastSeen) {
    LastSeen.today => l.presenceWithLastSeen(label, l.lastSeenToday),
    LastSeen.thisWeek => l.presenceWithLastSeen(label, l.lastSeenThisWeek),
    null => label,
  };
}

String _livePresenceLabel(AppLocalizations l, PresenceView p) {
  if (p.device == DeviceKind.bot) return l.presenceBot;
  final d = p.device == null ? '' : deviceLabel(l, p.device!);
  switch (p.overall) {
    case OverallPresence.offline:
      return l.presenceOffline;
    case OverallPresence.active:
      if (p.busy) return d.isEmpty ? l.presenceBusy : l.presenceBusyOn(d);
      return d.isEmpty ? l.presenceActive : l.presenceActiveOn(d);
    case OverallPresence.idle:
      if (p.busy) return d.isEmpty ? l.presenceBusy : l.presenceBusyOn(d);
      return d.isEmpty ? l.presenceIdle : l.presenceIdleOn(d);
  }
}

DateTime _dt(int ms) => DateTime.fromMillisecondsSinceEpoch(ms);

bool _sameDay(DateTime a, DateTime b) =>
    a.year == b.year && a.month == b.month && a.day == b.day;

/// Compact timestamp for lists: "14:05", "Yesterday", "Tue", "3 Mar 2026".
String formatListTime(AppLocalizations l, int ms, {DateTime? now}) {
  final t = _dt(ms);
  final n = now ?? DateTime.now();
  if (_sameDay(t, n)) return DateFormat.Hm().format(t);
  if (_sameDay(t, n.subtract(const Duration(days: 1)))) return l.yesterday;
  if (n.difference(t).inDays < 7) return DateFormat.E().format(t);
  if (t.year == n.year) return DateFormat.MMMd().format(t);
  return DateFormat.yMMMd().format(t);
}

String formatClock(int ms) => DateFormat.Hm().format(_dt(ms));

/// Day separator in chats: "Today", "Yesterday", "Monday 3 March".
String formatDay(AppLocalizations l, int ms, {DateTime? now}) {
  final t = _dt(ms);
  final n = now ?? DateTime.now();
  if (_sameDay(t, n)) return l.today;
  if (_sameDay(t, n.subtract(const Duration(days: 1)))) return l.yesterday;
  if (t.year == n.year) return DateFormat('EEEE d MMMM').format(t);
  return DateFormat('EEEE d MMMM y').format(t);
}

String formatFull(int ms) => DateFormat.yMMMd().add_Hm().format(_dt(ms));

bool sameDay(int a, int b) => _sameDay(_dt(a), _dt(b));

const disappearingOptions = <int>[0, 300, 3600, 86400, 604800, 2419200];

String disappearingLabel(AppLocalizations l, int seconds) {
  if (seconds <= 0) return l.disappearingOff;
  if (seconds % 604800 == 0) return l.durationWeeks(seconds ~/ 604800);
  if (seconds % 86400 == 0) return l.durationDays(seconds ~/ 86400);
  if (seconds % 3600 == 0) return l.durationHours(seconds ~/ 3600);
  if (seconds % 60 == 0) return l.durationMinutes(seconds ~/ 60);
  return l.durationSeconds(seconds);
}

String statusLabel(AppLocalizations l, MessageStatus s) => switch (s) {
      MessageStatus.queued => l.statusQueued,
      MessageStatus.sent => l.statusSent,
      MessageStatus.delivered => l.statusDelivered,
      MessageStatus.read => l.statusRead,
      MessageStatus.failed => l.statusFailed,
    };

/// Human text for a system event.
String systemEventText(AppLocalizations l, SystemEvent e, String Function(AccountId) nm) =>
    switch (e) {
      MemberAdded(:final by, :final who) => l.eventMemberAdded(nm(by), nm(who)),
      MemberRemoved(:final by, :final who) => l.eventMemberRemoved(nm(by), nm(who)),
      MemberLeft(:final who) => l.eventMemberLeft(nm(who)),
      Renamed(:final by, :final name) => l.eventRenamed(nm(by), name),
      DeviceAdded(:final who, :final kind) => l.eventDeviceAdded(nm(who), deviceLabel(l, kind)),
      KeyChanged(:final who) => l.eventKeyChanged(nm(who)),
      DisappearingChanged(:final by, :final seconds) => seconds == 0
          ? l.eventDisappearingOff(nm(by))
          : l.eventDisappearingSet(nm(by), disappearingLabel(l, seconds)),
      AdminChanged(:final by, :final who, :final admin) => admin
          ? l.eventAdminMade(nm(by), nm(who))
          : l.eventAdminRemoved(nm(by), nm(who)),
      AvatarChanged(:final by) => l.eventAvatarChanged(nm(by)),
    };

/// One-line preview of a message for lists and notifications.
String messagePreview(AppLocalizations l, MessageView m, String Function(AccountId) name) {
  if (m.deleted) return l.previewDeleted;
  return switch (m.body) {
    TextBody(:final body) => body.replaceAll('\n', ' '),
    AttachmentBody(:final attachment) => attachment.caption.isNotEmpty
        ? attachment.caption
        : switch (attachment.kind) {
            AttachmentKind.image => 'Photo: ${attachment.fileName}',
            AttachmentKind.voiceNote => 'Voice note (${attachment.durationMs ~/ 1000}s)',
            AttachmentKind.videoNote => 'Video note (${attachment.durationMs ~/ 1000}s)',
            AttachmentKind.video => 'Video: ${attachment.fileName}',
            AttachmentKind.file => 'File: ${attachment.fileName}',
          },
    SharedObjectBody() => 'Shared object',
    BatchAttachmentBody(:final files) => '${files.length} attachments',
    ViewOnceBody() => 'View-once media',
    GiphyGifBody() => 'GIF',
    LocationBody(:final sessionId) => sessionId == null ? 'Location' : 'Live location',
    NudgeBody() => l.previewNudge(name(m.sender)),
    SystemBody(:final event) => systemEventText(l, event, name),
    UnsupportedBody() => l.previewUnsupported,
  };
}

String initials(String name) {
  final parts = name.trim().split(RegExp(r'\s+')).where((p) => p.isNotEmpty).toList();
  if (parts.isEmpty) return '?';
  String first(String s) => String.fromCharCode(s.runes.first).toUpperCase();
  if (parts.length == 1) return first(parts[0]);
  return first(parts[0]) + first(parts.last);
}
