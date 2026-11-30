// Chat/group info: members and roles, admin actions, rename, avatar,
// disappearing timer, mute/pin/archive, leave, clear history.
import 'package:file_selector/file_selector.dart';
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/format.dart';
import '../../app/routing.dart';
import '../../app/widgets.dart';
import '../../core/core_api.dart';
import '../buddy_list/buddy_list.dart';
import '../devices/safety_number.dart';
import 'create_group.dart';

class ConversationInfoScreen extends StatefulWidget {
  const ConversationInfoScreen({super.key, required this.conv});

  final ConversationId conv;

  @override
  State<ConversationInfoScreen> createState() => _ConversationInfoScreenState();
}

class _ConversationInfoScreenState extends State<ConversationInfoScreen> {
  late final AppController app = context.read<AppController>();
  List<MemberView>? _members;

  @override
  void initState() {
    super.initState();
    _loadMembers();
  }

  Future<void> _loadMembers() async {
    final c = app.conversation(widget.conv);
    if (c == null || c.kind != ConversationKind.group) return;
    try {
      final m = await app.groupMembers(widget.conv);
      m.sort((a, b) {
        if (a.role != b.role) return a.role == GroupRole.admin ? -1 : 1;
        return app.nameOf(a.accountId).compareTo(app.nameOf(b.accountId));
      });
      if (mounted) setState(() => _members = m);
    } on CoreError catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.message)));
      }
    }
  }

  Future<void> _act(Future<void> Function() f) async {
    await guard(context, f);
    await _loadMembers();
  }

  Future<void> _pickAvatar() async {
    const types = XTypeGroup(label: 'Images', extensions: ['png', 'jpg', 'jpeg', 'gif', 'webp']);
    final f = await openFile(acceptedTypeGroups: [types]);
    if (f == null) return;
    final bytes = await f.readAsBytes();
    if (!mounted) return;
    await guard(context, () => app.core.setGroupAvatar(widget.conv, bytes));
  }

  Future<void> _disappearing(ConversationView c) async {
    final v = await showDialog<int>(
      context: context,
      builder: (ctx) => SimpleDialog(
        title: const Text('Disappearing messages'),
        children: [
          const Padding(
            padding: EdgeInsets.fromLTRB(24, 0, 24, 8),
            child: Text('New messages are deleted from every device after this long. '
                'Applies to everyone in the chat.'),
          ),
          for (final s in disappearingOptions)
            SimpleDialogOption(
              onPressed: () => Navigator.pop(ctx, s),
              child: Row(children: [
                Icon(s == c.disappearAfterS ? Icons.radio_button_checked : Icons.radio_button_off,
                    size: 20),
                const SizedBox(width: 12),
                Text(disappearingLabel(s)),
              ]),
            ),
        ],
      ),
    );
    if (v != null && v != c.disappearAfterS && mounted) {
      await guard(context, () => app.core.setDisappearing(c.id, v));
    }
  }

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    final c = app.conversation(widget.conv);
    if (c == null) {
      return Scaffold(appBar: AppBar(), body: const Center(child: Text('Conversation gone')));
    }
    final isGroup = c.kind == ConversationKind.group;
    final admin = isGroup && c.myRole == GroupRole.admin;
    final peer = c.peer == null ? null : app.contact(c.peer!);
    final t = Theme.of(context);
    final s = c.state;

    return Scaffold(
      appBar: AppBar(title: Text(isGroup ? 'Group info' : 'Chat info')),
      body: Constrained(
        child: ListView(
          children: [
            const SizedBox(height: 16),
            Center(
              child: InkWell(
                customBorder: const CircleBorder(),
                onTap: admin ? _pickAvatar : null,
                child: Avatar(
                  name: c.title,
                  image: c.avatar ?? peer?.profile?.avatar,
                  size: 88,
                  presence: peer?.presence,
                  icon: isGroup && c.avatar == null ? Icons.group : null,
                ),
              ),
            ),
            if (admin)
              Center(
                child: TextButton(onPressed: _pickAvatar, child: const Text('Change picture')),
              ),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 8),
              child: Row(
                mainAxisAlignment: MainAxisAlignment.center,
                children: [
                  Flexible(
                    child: Text(c.title,
                        textAlign: TextAlign.center, style: t.textTheme.headlineSmall),
                  ),
                  if (admin)
                    IconButton(
                      tooltip: 'Rename group',
                      icon: const Icon(Icons.edit_outlined),
                      onPressed: () async {
                        final n = await promptText(context,
                            title: 'Rename group', initial: c.title, label: 'Group name');
                        if (n != null && context.mounted) {
                          await guard(context, () => app.core.renameGroup(c.id, n.trim()));
                        }
                      },
                    ),
                ],
              ),
            ),
            if (peer != null) ...[
              Center(child: Text(peer.email)),
              Center(child: Text(presenceLabel(peer.presence))),
            ],
            const Divider(height: 32),
            ListTile(
              leading: const Icon(Icons.timer_outlined),
              title: const Text('Disappearing messages'),
              subtitle: Text(disappearingLabel(c.disappearAfterS)),
              enabled: !isGroup || admin,
              onTap: () => _disappearing(c),
            ),
            SwitchListTile(
              secondary: const Icon(Icons.notifications_off_outlined),
              title: const Text('Mute notifications'),
              value: s.muted,
              onChanged: (v) => guard(context, () => app.core.setChatState(c.id, s.copyWith(muted: v))),
            ),
            SwitchListTile(
              secondary: const Icon(Icons.push_pin_outlined),
              title: const Text('Pin to top'),
              value: s.pinned,
              onChanged: (v) =>
                  guard(context, () => app.core.setChatState(c.id, s.copyWith(pinned: v))),
            ),
            SwitchListTile(
              secondary: const Icon(Icons.archive_outlined),
              title: const Text('Archived'),
              value: s.archived,
              onChanged: (v) =>
                  guard(context, () => app.core.setChatState(c.id, s.copyWith(archived: v))),
            ),
            if (peer != null) ...[
              ListTile(
                leading: Icon(peer.verified ? Icons.verified : Icons.shield_outlined,
                    color: peer.keyChanged ? t.colorScheme.error : null),
                title: const Text('Safety number'),
                subtitle: Text(peer.keyChanged
                    ? 'Changed — verify again'
                    : peer.verified
                        ? 'Verified'
                        : 'Not verified'),
                onTap: () => AppNav.push(context, SafetyNumberScreen(accountId: peer.accountId),
                    name: '/safety'),
              ),
              ListTile(
                leading: const Icon(Icons.person_outline),
                title: const Text('Contact options'),
                trailing: ContactMenuButton(contact: peer),
              ),
            ],
            if (isGroup) ...[
              SectionHeader(
                'Members (${_members?.length ?? c.members})',
                trailing: admin
                    ? TextButton.icon(
                        icon: const Icon(Icons.person_add_alt_1_outlined),
                        label: const Text('Add'),
                        onPressed: () async {
                          final picked = await pickContacts(context,
                              title: 'Add members',
                              exclude: {...?_members?.map((m) => m.accountId)});
                          if (picked != null && picked.isNotEmpty && context.mounted) {
                            await _act(() => app.core.addMembers(c.id, picked));
                          }
                        },
                      )
                    : null,
              ),
              if (_members == null)
                const Padding(
                  padding: EdgeInsets.all(16),
                  child: Center(child: CircularProgressIndicator()),
                )
              else
                for (final m in _members!) _memberTile(app, c, m, admin),
            ],
            const Divider(height: 32),
            ListTile(
              leading: const Icon(Icons.delete_sweep_outlined),
              title: const Text('Clear history on my devices'),
              onTap: () async {
                if (await confirm(context,
                    title: 'Clear history?',
                    body: 'Removes all messages in this chat from your devices.',
                    action: 'Clear',
                    destructive: true)) {
                  if (context.mounted) await guard(context, () => app.core.clearHistory(c.id));
                }
              },
            ),
            if (isGroup)
              ListTile(
                leading: Icon(Icons.logout, color: t.colorScheme.error),
                title: Text('Leave group', style: TextStyle(color: t.colorScheme.error)),
                onTap: () async {
                  if (await confirm(context,
                      title: 'Leave ${c.title}?',
                      body: admin
                          ? "If you're the last admin, the longest-standing member becomes admin."
                          : null,
                      action: 'Leave',
                      destructive: true)) {
                    if (!context.mounted) return;
                    final ok = await guard(context, () async {
                      await app.core.leave(c.id);
                      return true;
                    });
                    if (ok == true && context.mounted) Navigator.of(context).pop();
                  }
                },
              ),
            const SizedBox(height: 24),
          ],
        ),
      ),
    );
  }

  Widget _memberTile(AppController app, ConversationView c, MemberView m, bool admin) {
    final isMe = m.accountId == app.me;
    final contact = app.contact(m.accountId);
    final name = isMe ? '${app.nameOf(m.accountId)} (you)' : app.nameOf(m.accountId);
    final isAdmin = m.role == GroupRole.admin;
    return ListTile(
      key: ValueKey('member-${m.accountId.hex}'),
      leading: Avatar(name: name, image: contact?.profile?.avatar, presence: contact?.presence),
      title: Text(name),
      subtitle: Row(children: [
        if (isAdmin)
          Container(
            margin: const EdgeInsets.only(right: 6),
            padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
            decoration: BoxDecoration(
              color: Theme.of(context).colorScheme.primaryContainer,
              borderRadius: BorderRadius.circular(6),
            ),
            child: const Text('Admin', style: TextStyle(fontSize: 11)),
          ),
        for (final d in m.devices.toSet())
          Padding(
            padding: const EdgeInsets.only(right: 4),
            child: Icon(deviceIcon(d), size: 14),
          ),
        if (contact == null && !isMe) const Text('Not in your contacts'),
      ]),
      trailing: admin && !isMe
          ? PopupMenuButton<String>(
              tooltip: 'Member options for $name',
              onSelected: (v) async {
                switch (v) {
                  case 'admin':
                    await _act(() => app.core.setAdmin(c.id, m.accountId, !isAdmin));
                  case 'remove':
                    if (await confirm(context,
                        title: 'Remove $name from ${c.title}?',
                        action: 'Remove',
                        destructive: true)) {
                      await _act(() => app.core.removeMember(c.id, m.accountId));
                    }
                }
              },
              itemBuilder: (_) => [
                PopupMenuItem(
                    value: 'admin', child: Text(isAdmin ? 'Remove as admin' : 'Make admin')),
                const PopupMenuItem(value: 'remove', child: Text('Remove from group')),
              ],
            )
          : null,
      onTap: contact != null && !isMe ? () => AppNav.openDm(context, m.accountId) : null,
    );
  }
}
