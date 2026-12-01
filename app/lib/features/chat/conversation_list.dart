// Conversations (DMs, groups, note to self) with unread counts, pins and
// archive.
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/format.dart';
import '../../app/routing.dart';
import '../../app/widgets.dart';
import '../../core/core_api.dart';

class ConversationList extends StatefulWidget {
  const ConversationList({super.key});

  @override
  State<ConversationList> createState() => _ConversationListState();
}

class _ConversationListState extends State<ConversationList> {
  bool _archived = false;

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    final tabs = context.watch<ChatTabs>();
    final all = app.conversations;
    final archivedCount = all.where((c) => c.state.archived).length;
    // Pinned chats first, then "Note to self", then by last activity.
    int rank(ConversationView c) =>
        c.state.pinned ? 0 : (c.kind == ConversationKind.self ? 1 : 2);
    final list = all.where((c) => c.state.archived == _archived).toList()
      ..sort((a, b) {
        final r = rank(a).compareTo(rank(b));
        if (r != 0) return r;
        return (b.lastMessage?.sentAt ?? 0).compareTo(a.lastMessage?.sentAt ?? 0);
      });
    final wide = DesktopScope.of(context);

    return ListView(
      children: [
        if (_archived)
          ListTile(
            leading: const Icon(Icons.arrow_back),
            title: const Text('Archived chats'),
            onTap: () => setState(() => _archived = false),
          )
        else if (archivedCount > 0)
          ListTile(
            leading: const Icon(Icons.archive_outlined),
            title: Text('Archived ($archivedCount)'),
            onTap: () => setState(() => _archived = true),
          ),
        if (list.isEmpty)
          Padding(
            padding: const EdgeInsets.all(24),
            child: Center(child: Text(_archived ? 'No archived chats' : 'No conversations yet')),
          ),
        for (final c in list)
          ConversationTile(
            key: ValueKey(c.id),
            conv: c,
            selected: wide && tabs.active == c.id,
          ),
      ],
    );
  }
}

class ConversationTile extends StatelessWidget {
  const ConversationTile({super.key, required this.conv, this.selected = false});

  final ConversationView conv;
  final bool selected;

  @override
  Widget build(BuildContext context) {
    final app = context.read<AppController>();
    final t = Theme.of(context);
    final c = conv;
    final peer = c.peer == null ? null : app.contact(c.peer!);
    final typing = app.typing[c.id];
    final last = c.lastMessage;
    final String preview;
    if (typing != null && typing.isNotEmpty) {
      preview = typing.length == 1 ? '${app.nameOf(typing.first)} is typing…' : 'Several people are typing…';
    } else if (last == null) {
      preview = c.kind == ConversationKind.self ? 'Notes synced to your devices' : 'Say hi!';
    } else {
      final who = last.sender == app.me
          ? 'You: '
          : c.kind == ConversationKind.group && last.body is TextBody
              ? '${app.nameOf(last.sender)}: '
              : '';
      preview = '$who${messagePreview(last, app.nameOf)}';
    }
    final unread = c.unread > 0;

    return ListTile(
      selected: selected,
      leading: Avatar(
        name: c.title,
        image: c.avatar ?? peer?.profile?.avatar,
        presence: peer?.presence,
        icon: switch (c.kind) {
          ConversationKind.group => c.avatar == null ? Icons.group : null,
          ConversationKind.self => Icons.bookmark,
          ConversationKind.dm => null,
        },
      ),
      title: Row(children: [
        if (c.state.pinned)
          const Padding(
            padding: EdgeInsets.only(right: 4),
            child: Icon(Icons.push_pin, size: 14),
          ),
        Expanded(
          child: Text(
            c.title,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(fontWeight: unread ? FontWeight.w700 : null),
          ),
        ),
        if (c.disappearAfterS > 0)
          Padding(
            padding: const EdgeInsets.only(left: 4),
            child: Icon(Icons.timer_outlined, size: 14, color: t.colorScheme.onSurfaceVariant),
          ),
        if (c.state.muted)
          Padding(
            padding: const EdgeInsets.only(left: 4),
            child: Icon(Icons.notifications_off_outlined,
                size: 14, color: t.colorScheme.onSurfaceVariant),
          ),
        if (last != null)
          Padding(
            padding: const EdgeInsets.only(left: 8),
            child: Text(formatListTime(last.sentAt), style: t.textTheme.bodySmall),
          ),
      ]),
      subtitle: Row(children: [
        Expanded(
          child: Text(
            preview,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontStyle: typing != null ? FontStyle.italic : null,
              fontWeight: unread ? FontWeight.w600 : null,
            ),
          ),
        ),
        UnreadBadge(count: c.unread, muted: c.state.muted),
      ]),
      onTap: () => AppNav.openChat(context, c.id),
      onLongPress: () => _menu(context, app),
    );
  }

  Future<void> _menu(BuildContext context, AppController app) async {
    final s = conv.state;
    final v = await showModalBottomSheet<String>(
      context: context,
      builder: (ctx) => SafeArea(
        child: Column(mainAxisSize: MainAxisSize.min, children: [
          ListTile(
            leading: Icon(s.pinned ? Icons.push_pin_outlined : Icons.push_pin),
            title: Text(s.pinned ? 'Unpin' : 'Pin'),
            onTap: () => Navigator.pop(ctx, 'pin'),
          ),
          ListTile(
            leading: const Icon(Icons.archive_outlined),
            title: Text(s.archived ? 'Unarchive' : 'Archive'),
            onTap: () => Navigator.pop(ctx, 'archive'),
          ),
          ListTile(
            leading: const Icon(Icons.mark_chat_unread_outlined),
            title: const Text('Mark as unread'),
            onTap: () => Navigator.pop(ctx, 'unread'),
          ),
          ListTile(
            leading: Icon(s.muted ? Icons.notifications : Icons.notifications_off_outlined),
            title: Text(s.muted ? 'Unmute' : 'Mute'),
            onTap: () => Navigator.pop(ctx, 'mute'),
          ),
        ]),
      ),
    );
    if (v == null || !context.mounted) return;
    final next = switch (v) {
      'pin' => s.copyWith(pinned: !s.pinned),
      'archive' => s.copyWith(archived: !s.archived),
      'unread' => s.copyWith(markedUnread: true),
      _ => s.copyWith(muted: !s.muted),
    };
    await guard(context, () => app.core.setChatState(conv.id, next));
  }
}
