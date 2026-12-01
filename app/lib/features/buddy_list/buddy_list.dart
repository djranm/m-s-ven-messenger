// The buddy list: contact requests, buddy groups with presence, blocked.
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/format.dart';
import '../../app/routing.dart';
import '../../app/widgets.dart';
import '../../core/core_api.dart';
import '../devices/safety_number.dart';
import 'add_contact.dart';
import '../../l10n/l10n.dart';

class BuddyListPane extends StatefulWidget {
  const BuddyListPane({super.key});

  @override
  State<BuddyListPane> createState() => _BuddyListPaneState();
}

class _BuddyListPaneState extends State<BuddyListPane> {
  final _filter = TextEditingController();
  final Set<String> _collapsed = {'blocked'};

  @override
  void dispose() {
    _filter.dispose();
    super.dispose();
  }

  static int _rank(ContactView c) => switch (c.presence.overall) {
        OverallPresence.active => c.presence.busy ? 1 : 0,
        OverallPresence.idle => 2,
        OverallPresence.offline => 3,
      };

  List<ContactView> _sorted(Iterable<ContactView> list) => list.toList()
    ..sort((a, b) {
      final r = _rank(a).compareTo(_rank(b));
      return r != 0 ? r : a.displayName.toLowerCase().compareTo(b.displayName.toLowerCase());
    });

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    final q = _filter.text.trim().toLowerCase();
    bool matches(ContactView c) =>
        q.isEmpty ||
        c.displayName.toLowerCase().contains(q) ||
        c.email.toLowerCase().contains(q);

    final incoming = app.contacts.where((c) => c.state == ContactState.incoming).toList();
    final outgoing = app.contacts.where((c) => c.state == ContactState.outgoing).toList();
    final blocked = app.contacts.where((c) => c.state == ContactState.blocked && matches(c));
    final accepted = {for (final c in app.accepted) c.accountId: c};
    final grouped = <AccountId>{};

    final children = <Widget>[
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 12, 4),
        child: TextField(
          controller: _filter,
          onChanged: (_) => setState(() {}),
          decoration: InputDecoration(
            isDense: true,
            hintText: context.l10n.findABuddy,
            prefixIcon: const Icon(Icons.search, size: 20),
            border: const OutlineInputBorder(),
            suffixIcon: q.isEmpty
                ? null
                : IconButton(
                    tooltip: context.l10n.clear,
                    icon: const Icon(Icons.clear, size: 18),
                    onPressed: () => setState(_filter.clear),
                  ),
          ),
        ),
      ),
    ];

    if (incoming.isNotEmpty || outgoing.isNotEmpty) {
      children.add(SectionHeader(context.l10n.contactRequestsSection(incoming.length + outgoing.length)));
      for (final c in incoming) {
        children.add(_RequestTile(contact: c));
      }
      for (final c in outgoing) {
        children.add(_PendingTile(contact: c));
      }
    }

    final groups = [...app.buddyGroups]..sort((a, b) => a.position.compareTo(b.position));
    for (final g in groups) {
      final members = _sorted(g.members.map((id) => accepted[id]).whereType<ContactView>());
      grouped.addAll(members.map((c) => c.accountId));
      children.addAll(_section(context, key: g.hex, title: g.name, contacts: members,
          filter: matches, group: g));
    }
    final rest = _sorted(accepted.values.where((c) => !grouped.contains(c.accountId)));
    if (rest.isNotEmpty || groups.isEmpty) {
      children.addAll(_section(context,
          key: 'other', title: groups.isEmpty ? context.l10n.buddies : context.l10n.otherContacts, contacts: rest,
          filter: matches));
    }
    if (blocked.isNotEmpty) {
      children.addAll(_section(context,
          key: 'blocked', title: context.l10n.blocked, contacts: blocked.toList(), filter: (_) => true));
    }
    if (app.contacts.isEmpty) {
      children.add(Padding(
        padding: const EdgeInsets.all(24),
        child: Column(children: [
          Text(context.l10n.noBuddiesYet),
          const SizedBox(height: 8),
          FilledButton.icon(
            icon: const Icon(Icons.person_add),
            label: Text(context.l10n.addContact),
            onPressed: () => showAddContact(context),
          ),
        ]),
      ));
    }
    children.add(Padding(
      padding: const EdgeInsets.fromLTRB(8, 8, 8, 24),
      child: Wrap(spacing: 8, children: [
        TextButton.icon(
          icon: const Icon(Icons.person_add_alt_1_outlined),
          label: Text(context.l10n.addContact),
          onPressed: () => showAddContact(context),
        ),
        TextButton.icon(
          icon: const Icon(Icons.create_new_folder_outlined),
          label: Text(context.l10n.newBuddyGroup),
          onPressed: () async {
            final name = await promptText(context, title: context.l10n.newBuddyGroup, label: context.l10n.name);
            if (name != null && context.mounted) {
              await guard(context, () => app.createBuddyGroup(name.trim()));
            }
          },
        ),
      ]),
    ));

    return ListView(children: children);
  }

  List<Widget> _section(
    BuildContext context, {
    required String key,
    required String title,
    required List<ContactView> contacts,
    required bool Function(ContactView) filter,
    BuddyGroup? group,
  }) {
    final online = contacts.where((c) => c.presence.overall != OverallPresence.offline).length;
    final collapsed = _collapsed.contains(key);
    final shown = contacts.where(filter).toList();
    return [
      _GroupHeader(
        title: key == 'blocked'
            ? context.l10n.groupHeaderCount(title, contacts.length)
            : context.l10n.groupHeaderOnline(title, online, contacts.length),
        collapsed: collapsed,
        onToggle: () => setState(() => collapsed ? _collapsed.remove(key) : _collapsed.add(key)),
        group: group,
      ),
      if (!collapsed) for (final c in shown) BuddyTile(key: ValueKey(c.accountId), contact: c),
    ];
  }
}

extension on BuddyGroup {
  String get hex => id.hex;
}

class _GroupHeader extends StatelessWidget {
  const _GroupHeader({
    required this.title,
    required this.collapsed,
    required this.onToggle,
    this.group,
  });

  final String title;
  final bool collapsed;
  final VoidCallback onToggle;
  final BuddyGroup? group;

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    final app = context.read<AppController>();
    return InkWell(
      onTap: onToggle,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(8, 10, 4, 2),
        child: Row(children: [
          Icon(collapsed ? Icons.arrow_right : Icons.arrow_drop_down, size: 22),
          Expanded(
            child: Text(title,
                style: t.textTheme.labelLarge?.copyWith(color: t.colorScheme.primary)),
          ),
          if (group != null)
            PopupMenuButton<String>(
              tooltip: context.l10n.groupOptions,
              iconSize: 18,
              icon: const Icon(Icons.more_horiz),
              onSelected: (v) async {
                if (v == 'rename') {
                  final n = await promptText(context,
                      title: context.l10n.renameBuddyGroup, initial: group!.name, label: context.l10n.name);
                  if (n != null && context.mounted) {
                    await guard(context, () => app.renameBuddyGroup(group!.id, n.trim()));
                  }
                } else if (v == 'delete') {
                  await guard(context, () => app.deleteBuddyGroup(group!.id));
                }
              },
              itemBuilder: (_) => [
                PopupMenuItem(value: 'rename', child: Text(context.l10n.renameGroup)),
                PopupMenuItem(value: 'delete', child: Text(context.l10n.deleteBuddyGroup)),
              ],
            ),
        ]),
      ),
    );
  }
}

class _RequestTile extends StatelessWidget {
  const _RequestTile({required this.contact});
  final ContactView contact;

  @override
  Widget build(BuildContext context) {
    final app = context.read<AppController>();
    return ListTile(
      leading: Avatar(name: contact.displayName),
      title: Text(contact.displayName),
      subtitle: Text(context.l10n.wantsToAddYou(contact.email)),
      trailing: Wrap(spacing: 4, children: [
        IconButton(
          tooltip: context.l10n.decline,
          icon: const Icon(Icons.close),
          onPressed: () => guard(context,
              () => app.core.respondContact(contact.accountId, accept: false)),
        ),
        IconButton.filled(
          tooltip: context.l10n.accept,
          icon: const Icon(Icons.check),
          onPressed: () => guard(context,
              () => app.core.respondContact(contact.accountId, accept: true)),
        ),
      ]),
    );
  }
}

class _PendingTile extends StatelessWidget {
  const _PendingTile({required this.contact});
  final ContactView contact;

  @override
  Widget build(BuildContext context) {
    final app = context.read<AppController>();
    return ListTile(
      leading: Avatar(name: contact.displayName, icon: Icons.hourglass_top),
      title: Text(contact.displayName),
      subtitle: Text(context.l10n.waitingForAccept),
      trailing: IconButton(
        tooltip: context.l10n.cancelRequest,
        icon: const Icon(Icons.cancel_outlined),
        onPressed: () => guard(context, () => app.core.removeContact(contact.accountId)),
      ),
    );
  }
}

class BuddyTile extends StatefulWidget {
  const BuddyTile({super.key, required this.contact});

  final ContactView contact;

  @override
  State<BuddyTile> createState() => _BuddyTileState();
}

class _BuddyTileState extends State<BuddyTile> {
  final menuKey = GlobalKey<PopupMenuButtonState<String>>();

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    final t = Theme.of(context);
    final c = widget.contact;
    final blocked = c.state == ContactState.blocked;
    final p = c.presence;
    final profile = c.profile;
    final away = profile?.awayMessage ?? '';
    final showAway = away.isNotEmpty &&
        (p.busy || p.overall == OverallPresence.idle || p.overall == OverallPresence.offline);
    final note = showAway ? away : (profile?.personalMessage ?? '');
    final dm = app.dmFor(c.accountId);
    final offline = p.overall == OverallPresence.offline;

    return ListTile(
      key: ValueKey('buddy-${c.accountId.hex}'),
      leading: Avatar(
        name: c.displayName,
        image: profile?.avatar,
        presence: blocked ? null : p,
        icon: blocked ? Icons.block : null,
      ),
      title: Row(children: [
        Flexible(
          child: Text(
            c.displayName,
            textDirection: contentDirection(c.displayName),
            textAlign: layoutStart(context),
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              color: offline ? t.colorScheme.onSurfaceVariant : null,
              fontWeight: (dm?.unread ?? 0) > 0 ? FontWeight.w700 : null,
            ),
          ),
        ),
        if (c.verified)
          Padding(
            padding: const EdgeInsets.only(left: 4),
            child: Icon(Icons.verified, size: 16, color: t.colorScheme.primary,
                semanticLabel: context.l10n.verified),
          ),
        if (c.keyChanged)
          Padding(
            padding: const EdgeInsets.only(left: 4),
            child: Icon(Icons.warning_amber_rounded, size: 16, color: t.colorScheme.error,
                semanticLabel: context.l10n.safetyNumberChanged),
          ),
      ]),
      subtitle: Text.rich(
        TextSpan(children: [
          TextSpan(text: blocked ? context.l10n.blocked : presenceLabel(context.l10n, p)),
          if (!blocked && note.isNotEmpty)
            TextSpan(
              // Isolated, so a note in another script keeps its own direction.
              text: ' — ${isolateIfForeign(note, Directionality.of(context))}',
              style: TextStyle(fontStyle: showAway ? FontStyle.italic : null),
            ),
        ]),
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
      ),
      trailing: Row(mainAxisSize: MainAxisSize.min, children: [
        if (dm != null) UnreadBadge(count: dm.unread, muted: dm.state.muted),
        ContactMenuButton(contact: c, menuKey: menuKey),
      ]),
      onTap: blocked ? null : () => AppNav.openDm(context, c.accountId),
      onLongPress: () => menuKey.currentState?.showButtonMenu(),
    );
  }
}

/// Per-contact actions (also used from chat headers).
class ContactMenuButton extends StatelessWidget {
  const ContactMenuButton({super.key, required this.contact, this.menuKey});

  final ContactView contact;
  final GlobalKey<PopupMenuButtonState<String>>? menuKey;

  @override
  Widget build(BuildContext context) {
    final app = context.read<AppController>();
    final c = contact;
    final blocked = c.state == ContactState.blocked;
    return GestureDetector(
      onSecondaryTap: () => menuKey?.currentState?.showButtonMenu(),
      child: PopupMenuButton<String>(
        key: menuKey,
        tooltip: context.l10n.optionsFor(c.displayName),
        icon: const Icon(Icons.more_vert),
        onSelected: (v) => runContactAction(context, app, c, v),
        itemBuilder: (_) => [
          if (!blocked) PopupMenuItem(value: 'message', child: Text(context.l10n.sendAMessage)),
          if (!blocked) PopupMenuItem(value: 'nickname', child: Text(context.l10n.setNickname)),
          if (!blocked) PopupMenuItem(value: 'move', child: Text(context.l10n.moveToGroup)),
          if (!blocked)
            CheckedPopupMenuItem(
                value: 'alerts', checked: c.activeAlerts, child: Text(context.l10n.activeAlerts)),
          if (!blocked)
            CheckedPopupMenuItem(
                value: 'urgent',
                checked: c.urgentAllowed,
                child: Text(context.l10n.allowUrgent)),
          if (!blocked) PopupMenuItem(value: 'safety', child: Text(context.l10n.safetyNumber)),
          const PopupMenuDivider(),
          PopupMenuItem(
              value: blocked ? 'unblock' : 'block',
              child: Text(blocked ? context.l10n.unblock : context.l10n.block)),
          PopupMenuItem(value: 'remove', child: Text(context.l10n.removeContact)),
        ],
      ),
    );
  }
}

Future<void> runContactAction(
    BuildContext context, AppController app, ContactView c, String action) async {
  final id = c.accountId;
  switch (action) {
    case 'message':
      await AppNav.openDm(context, id);
    case 'nickname':
      final n = await promptText(context,
          title: context.l10n.nicknameFor(c.profile?.displayName ?? c.email),
          initial: c.nickname,
          label: context.l10n.nickname,
          hint: context.l10n.onlyYouSeeThis,
          allowEmpty: true);
      if (n != null && context.mounted) {
        await guard(context, () => app.core.setNickname(id, n.trim().isEmpty ? null : n.trim()));
      }
    case 'move':
      final current = app.buddyGroups.where((g) => g.members.contains(id)).firstOrNull;
      final picked = await showDialog<Object>(
        context: context,
        builder: (ctx) => SimpleDialog(
          title: Text(context.l10n.moveTo(c.displayName)),
          children: [
            for (final g in app.buddyGroups)
              SimpleDialogOption(
                onPressed: () => Navigator.pop(ctx, g.id),
                child: Row(children: [
                  Expanded(child: Text(g.name)),
                  if (current?.id == g.id) const Icon(Icons.check, size: 18),
                ]),
              ),
            SimpleDialogOption(
              onPressed: () => Navigator.pop(ctx, 'none'),
              child: Text(context.l10n.noGroup),
            ),
          ],
        ),
      );
      if (picked != null && context.mounted) {
        await guard(context,
            () => app.moveToBuddyGroup(id, picked is BuddyGroupId ? picked : null));
      }
    case 'alerts':
      await guard(context, () => app.core.setActiveAlerts(id, !c.activeAlerts),
          success: c.activeAlerts
              ? context.l10n.activeAlertsOff(c.displayName)
              : context.l10n.activeAlertsOn(c.displayName));
    case 'urgent':
      await guard(context, () => app.core.allowUrgent(id, !c.urgentAllowed));
    case 'safety':
      await AppNav.push(context, SafetyNumberScreen(accountId: id), name: '/safety');
    case 'block':
      if (await confirm(context,
          title: context.l10n.blockConfirmTitle(c.displayName),
          body: context.l10n.blockConfirmBody,
          action: context.l10n.block,
          destructive: true)) {
        if (context.mounted) await guard(context, () => app.core.block(id));
      }
    case 'unblock':
      await guard(context, () => app.core.unblock(id));
    case 'remove':
      if (await confirm(context,
          title: context.l10n.removeContactTitle(c.displayName),
          body: context.l10n.removeContactBody,
          action: context.l10n.remove,
          destructive: true)) {
        if (context.mounted) await guard(context, () => app.core.removeContact(id));
      }
  }
}
