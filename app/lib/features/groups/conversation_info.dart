// Chat/group info: members and roles, admin actions, rename, avatar,
// disappearing timer, mute/pin/archive, leave, clear history.
import 'dart:async';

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
import '../../l10n/l10n.dart';

class ConversationInfoScreen extends StatefulWidget {
  const ConversationInfoScreen({super.key, required this.conv});

  final ConversationId conv;

  @override
  State<ConversationInfoScreen> createState() => _ConversationInfoScreenState();
}

class _ConversationInfoScreenState extends State<ConversationInfoScreen> {
  late final AppController app = context.read<AppController>();
  List<MemberView>? _members;
  int? _memberCount;
  GroupAdmissionState? _admissionState;
  int _loadGeneration = 0;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final c = context.watch<AppController>().conversation(widget.conv);
    // Commits complete asynchronously. Refresh the displayed roster too, not
    // just the conversation header, when a pending add finishes.
    if (c != null && c.kind == ConversationKind.group &&
        (_memberCount != c.members || _admissionState != c.groupAdmission?.state)) {
      _memberCount = c.members;
      _admissionState = c.groupAdmission?.state;
      unawaited(_loadMembers());
    }
  }

  Future<void> _loadMembers() async {
    final c = app.conversation(widget.conv);
    if (c == null || c.kind != ConversationKind.group) return;
    final load = ++_loadGeneration;
    try {
      final m = await app.groupMembers(widget.conv);
      m.sort((a, b) {
        if (a.role != b.role) return a.role == GroupRole.admin ? -1 : 1;
        return app.nameOf(a.accountId).compareTo(app.nameOf(b.accountId));
      });
      if (mounted && load == _loadGeneration) setState(() => _members = m);
    } on CoreError catch (e) {
      if (mounted && load == _loadGeneration) {
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.message)));
      }
    }
  }

  Future<void> _act(Future<void> Function() f) async {
    await guard(context, f);
    await _loadMembers();
  }

  Future<void> _stopWaiting(GroupAdmission admission) async {
    final l = context.l10n;
    if (await confirm(context, title: l.groupAdmissionStop,
        body: l.groupAdmissionStopBody, action: l.groupAdmissionStop) && mounted) {
      await guard(context, () => app.core.cancelGroupAdmission(widget.conv, admission.token));
    }
  }

  Widget _admissionTile(GroupAdmission admission) {
    final l = context.l10n;
    final (title, body) = switch (admission.state) {
      GroupAdmissionState.waiting => (l.groupAdmissionWaiting, l.groupAdmissionWaitingBody),
      GroupAdmissionState.checking => (l.groupAdmissionChecking, l.groupAdmissionCheckingBody),
      GroupAdmissionState.denied => (l.groupAdmissionDenied, l.groupAdmissionDeniedBody),
      GroupAdmissionState.expired => (l.groupAdmissionExpired, l.groupAdmissionExpiredBody),
      GroupAdmissionState.failed => (l.groupAdmissionFailed, l.groupAdmissionFailedBody),
    };
    return ListTile(
      leading: const Icon(Icons.shield_outlined),
      title: Text(title),
      subtitle: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(body),
          if (admission.state == GroupAdmissionState.waiting)
            TextButton(onPressed: () => _stopWaiting(admission), child: Text(l.groupAdmissionStop)),
        ],
      ),
    );
  }

  Future<void> _pickAvatar() async {
    final types = XTypeGroup(label: context.l10n.images, extensions: ['png', 'jpg', 'jpeg', 'gif', 'webp']);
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
        title: Text(context.l10n.disappearingMessages),
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(24, 0, 24, 8),
            child: Text(context.l10n.disappearingExplainer),
          ),
          for (final s in disappearingOptions)
            SimpleDialogOption(
              onPressed: () => Navigator.pop(ctx, s),
              child: Row(children: [
                Icon(s == c.disappearAfterS ? Icons.radio_button_checked : Icons.radio_button_off,
                    size: 20),
                const SizedBox(width: 12),
                Text(disappearingLabel(context.l10n, s)),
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
      return Scaffold(appBar: AppBar(), body: Center(child: Text(context.l10n.conversationGone)));
    }
    final isGroup = c.kind == ConversationKind.group;
    final admin = isGroup && c.myRole == GroupRole.admin;
    final peer = c.peer == null ? null : app.contact(c.peer!);
    final t = Theme.of(context);
    final s = c.state;

    return Scaffold(
      appBar: AppBar(title: Text(isGroup ? context.l10n.groupInfo : context.l10n.chatInfo)),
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
                child: TextButton(onPressed: _pickAvatar, child: Text(context.l10n.changePicture)),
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
                      tooltip: context.l10n.renameGroup,
                      icon: const Icon(Icons.edit_outlined),
                      onPressed: () async {
                        final n = await promptText(context,
                            title: context.l10n.renameGroup, initial: c.title, label: context.l10n.groupName);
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
              Center(child: Text(presenceLabel(context.l10n, peer.presence))),
            ],
            const Divider(height: 32),
            ListTile(
              leading: const Icon(Icons.timer_outlined),
              title: Text(context.l10n.disappearingMessages),
              subtitle: Text(disappearingLabel(context.l10n, c.disappearAfterS)),
              enabled: !isGroup || admin,
              onTap: () => _disappearing(c),
            ),
            SwitchListTile(
              secondary: const Icon(Icons.notifications_off_outlined),
              title: Text(context.l10n.muteNotifications),
              value: s.muted,
              onChanged: (v) => guard(context, () => app.core.setChatState(c.id, s.copyWith(muted: v))),
            ),
            SwitchListTile(
              secondary: const Icon(Icons.push_pin_outlined),
              title: Text(context.l10n.pinToTop),
              value: s.pinned,
              onChanged: (v) =>
                  guard(context, () => app.core.setChatState(c.id, s.copyWith(pinned: v))),
            ),
            SwitchListTile(
              secondary: const Icon(Icons.archive_outlined),
              title: Text(context.l10n.archived),
              value: s.archived,
              onChanged: (v) =>
                  guard(context, () => app.core.setChatState(c.id, s.copyWith(archived: v))),
            ),
            if (peer != null) ...[
              ListTile(
                leading: Icon(peer.verified ? Icons.verified : Icons.shield_outlined,
                    color: peer.keyChanged ? t.colorScheme.error : null),
                title: Text(context.l10n.safetyNumber),
                subtitle: Text(peer.keyChanged
                    ? context.l10n.safetyChangedVerifyAgain
                    : peer.verified
                        ? context.l10n.verified
                        : context.l10n.notVerified),
                onTap: () => AppNav.push(context, SafetyNumberScreen(accountId: peer.accountId),
                    name: '/safety'),
              ),
              ListTile(
                leading: const Icon(Icons.person_outline),
                title: Text(context.l10n.contactOptions),
                trailing: ContactMenuButton(contact: peer),
              ),
            ],
            if (isGroup) ...[
              SectionHeader(
                context.l10n.membersSection(_members?.length ?? c.members),
                trailing: admin
                    ? TextButton.icon(
                        icon: const Icon(Icons.person_add_alt_1_outlined),
                        label: Text(context.l10n.add),
                        onPressed: c.groupAdmission?.pending == true ? null : () async {
                          final picked = await pickContacts(context,
                              title: context.l10n.addMembers,
                              exclude: {...?_members?.map((m) => m.accountId)});
                          if (picked != null && picked.isNotEmpty && context.mounted) {
                            await _act(() => app.core.addMembers(c.id, picked));
                          }
                        },
                      )
                    : null,
              ),
              if (c.groupAdmission case final admission?) _admissionTile(admission),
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
              title: Text(context.l10n.clearHistory),
              onTap: () async {
                if (await confirm(context,
                    title: context.l10n.clearHistoryTitle,
                    body: context.l10n.clearHistoryBody,
                    action: context.l10n.clear,
                    destructive: true)) {
                  if (context.mounted) await guard(context, () => app.core.clearHistory(c.id));
                }
              },
            ),
            if (isGroup)
              ListTile(
                leading: Icon(Icons.logout, color: t.colorScheme.error),
                title: Text(context.l10n.leaveGroup, style: TextStyle(color: t.colorScheme.error)),
                onTap: c.groupAdmission?.pending == true ? null : () async {
                  if (await confirm(context,
                      title: context.l10n.leaveGroupTitle(c.title),
                      body: admin ? context.l10n.leaveGroupAdminNote : null,
                      action: context.l10n.leave,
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
    final name = isMe ? context.l10n.nameYou(app.nameOf(m.accountId)) : app.nameOf(m.accountId);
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
            child: Text(context.l10n.admin, style: TextStyle(fontSize: 11)),
          ),
        for (final d in m.devices.toSet())
          Padding(
            padding: const EdgeInsets.only(right: 4),
            child: Icon(deviceIcon(d), size: 14),
          ),
        if (contact == null && !isMe) Text(context.l10n.notInContacts),
      ]),
      trailing: admin && !isMe
          ? PopupMenuButton<String>(
              tooltip: context.l10n.memberOptionsFor(name),
              onSelected: (v) async {
                switch (v) {
                  case 'admin':
                    await _act(() => app.core.setAdmin(c.id, m.accountId, !isAdmin));
                  case 'remove':
                    if (await confirm(context,
                        title: context.l10n.removeMemberTitle(name, c.title),
                        action: context.l10n.remove,
                        destructive: true)) {
                      await _act(() => app.core.removeMember(c.id, m.accountId));
                    }
                }
              },
              itemBuilder: (_) => [
                PopupMenuItem(
                    value: 'admin', child: Text(isAdmin ? context.l10n.removeAsAdmin : context.l10n.makeAdmin)),
                PopupMenuItem(value: 'remove', child: Text(context.l10n.removeFromGroup)),
              ],
            )
          : null,
      onTap: contact != null && !isMe ? () => AppNav.openDm(context, m.accountId) : null,
    );
  }
}
