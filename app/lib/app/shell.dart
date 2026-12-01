// Top-level layouts: DesktopShell (sidebar + tabbed chats in one window)
// and PhoneShell (bottom navigation + pushed chat pages).
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../core/core_api.dart';
import '../core/fake_core.dart';
import '../features/buddy_list/add_contact.dart';
import '../features/buddy_list/buddy_list.dart';
import '../features/buddy_list/my_status.dart';
import '../features/chat/chat_view.dart';
import '../features/chat/conversation_list.dart';
import '../features/devices/devices_screen.dart';
import '../features/groups/create_group.dart';
import '../features/search/search_screen.dart';
import '../features/settings/debug_menu.dart';
import '../features/settings/settings_screen.dart';
import '../l10n/l10n.dart';
import 'app_controller.dart';
import 'routing.dart';
import 'theme.dart';
import 'widgets.dart';

/// Overflow menu shared by both shells.
class HomeMenu extends StatelessWidget {
  const HomeMenu({super.key, this.includeSettings = true});

  final bool includeSettings;

  @override
  Widget build(BuildContext context) {
    final app = context.read<AppController>();
    return PopupMenuButton<String>(
      tooltip: context.l10n.more,
      onSelected: (v) {
        switch (v) {
          case 'group':
            AppNav.push(context, const CreateGroupScreen(), name: '/groups/new');
          case 'contact':
            showAddContact(context);
          case 'devices':
            AppNav.push(context, const DevicesScreen(), name: '/devices');
          case 'settings':
            AppNav.push(context, const SettingsScreen(), name: '/settings');
          case 'simulate':
            showDebugMenu(context);
        }
      },
      itemBuilder: (_) => [
        PopupMenuItem(value: 'contact', child: Text(context.l10n.addContact)),
        PopupMenuItem(value: 'group', child: Text(context.l10n.newGroup)),
        PopupMenuItem(value: 'devices', child: Text(context.l10n.devices)),
        if (includeSettings) PopupMenuItem(value: 'settings', child: Text(context.l10n.settings)),
        if (app.core is FakeCore)
          PopupMenuItem(value: 'simulate', child: Text(context.l10n.simulateMenu)),
      ],
    );
  }
}

class _ConnectionBanner extends StatelessWidget {
  const _ConnectionBanner();

  @override
  Widget build(BuildContext context) {
    final c = context.select<AppController, ConnectionEvent>((a) => a.connection);
    if (c.kind == ConnectionKind.online) return const SizedBox.shrink();
    final scheme = Theme.of(context).colorScheme;
    final text = c.kind == ConnectionKind.connecting
        ? context.l10n.connecting
        : c.retryInMs != null && c.retryInMs! > 0
            ? context.l10n.offlineRetrying((c.retryInMs! / 1000).ceil())
            : context.l10n.presenceOffline;
    return Material(
      color: scheme.secondaryContainer,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
        child: Row(children: [
          Icon(Icons.cloud_off, size: 16, color: scheme.onSecondaryContainer),
          const SizedBox(width: 8),
          Text(text, style: TextStyle(color: scheme.onSecondaryContainer)),
        ]),
      ),
    );
  }
}

// ---------------------------------------------------------------------------
// Desktop
// ---------------------------------------------------------------------------

class DesktopShell extends StatefulWidget {
  const DesktopShell({super.key});

  @override
  State<DesktopShell> createState() => _DesktopShellState();
}

class _DesktopShellState extends State<DesktopShell> {
  int _pane = 0;

  @override
  Widget build(BuildContext context) {
    final unread = context.select<AppController, int>((a) => a.totalUnread);
    final tabs = context.read<ChatTabs>();
    return CallbackShortcuts(
      bindings: {
        const SingleActivator(LogicalKeyboardKey.keyW, control: true): () {
          if (tabs.active != null) tabs.close(tabs.active!);
        },
        const SingleActivator(LogicalKeyboardKey.tab, control: true): () => tabs.cycle(1),
        const SingleActivator(LogicalKeyboardKey.tab, control: true, shift: true): () =>
            tabs.cycle(-1),
        const SingleActivator(LogicalKeyboardKey.keyF, control: true, shift: true): () =>
            AppNav.push(context, const SearchScreen(), name: '/search'),
      },
      child: Scaffold(
        body: Row(
          children: [
            SizedBox(
              width: 340,
              child: Column(
                children: [
                  SkinHeader(
                    padding: const EdgeInsets.fromLTRB(16, 8, 4, 8),
                    child: Row(children: [
                      Text(context.l10n.appName,
                          style: Theme.of(context)
                              .textTheme
                              .titleLarge
                              ?.copyWith(color: MsvPalette.of(context).onHeader)),
                      const Spacer(),
                      IconButton(
                        tooltip: context.l10n.searchMessages,
                        icon: const Icon(Icons.search),
                        onPressed: () =>
                            AppNav.push(context, const SearchScreen(), name: '/search'),
                      ),
                      IconButton(
                        tooltip: context.l10n.settings,
                        icon: const Icon(Icons.settings_outlined),
                        onPressed: () =>
                            AppNav.push(context, const SettingsScreen(), name: '/settings'),
                      ),
                      const HomeMenu(includeSettings: false),
                    ]),
                  ),
                  const MyStatusHeader(),
                  const _ConnectionBanner(),
                  Padding(
                    padding: const EdgeInsets.fromLTRB(12, 8, 12, 4),
                    child: SegmentedButton<int>(
                      showSelectedIcon: false,
                      segments: [
                        ButtonSegment(
                            value: 0,
                            label: Text(context.l10n.buddies),
                            icon: const Icon(Icons.people_outline)),
                        ButtonSegment(
                          value: 1,
                          label: Text(unread > 0 ? context.l10n.chatsWithUnread(unread) : context.l10n.chats),
                          icon: const Icon(Icons.chat_bubble_outline),
                        ),
                      ],
                      selected: {_pane},
                      onSelectionChanged: (s) => setState(() => _pane = s.first),
                    ),
                  ),
                  Expanded(
                    child: _pane == 0 ? const BuddyListPane() : const ConversationList(),
                  ),
                ],
              ),
            ),
            const VerticalDivider(width: 1),
            const Expanded(child: ChatTabsArea()),
          ],
        ),
      ),
    );
  }
}

/// The tab strip and the active conversation.
class ChatTabsArea extends StatelessWidget {
  const ChatTabsArea({super.key});

  @override
  Widget build(BuildContext context) {
    final tabs = context.watch<ChatTabs>();
    final app = context.watch<AppController>();
    final scheme = Theme.of(context).colorScheme;
    if (tabs.open.isEmpty) {
      return Center(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(Icons.forum_outlined, size: 64, color: scheme.outline),
            const SizedBox(height: 12),
            Text(context.l10n.pickABuddy,
                style: Theme.of(context).textTheme.titleMedium),
            const SizedBox(height: 4),
            Text(context.l10n.tabsHint,
                style: TextStyle(color: scheme.onSurfaceVariant)),
          ],
        ),
      );
    }
    return Column(
      children: [
        Material(
          color: scheme.surfaceContainer,
          child: SizedBox(
            height: 40,
            child: ListView(
              scrollDirection: Axis.horizontal,
              children: [
                for (final id in tabs.open)
                  _TabChip(
                    key: ValueKey(id),
                    id: id,
                    title: app.conversation(id)?.title ?? '…',
                    active: tabs.active == id,
                    flashing: tabs.flashing.contains(id),
                    presence: _presenceFor(app, id),
                  ),
              ],
            ),
          ),
        ),
        const Divider(height: 1),
        Expanded(
          child: IndexedStack(
            index: tabs.active == null ? 0 : tabs.open.indexOf(tabs.active!),
            children: [
              for (final id in tabs.open)
                ChatView(key: ValueKey(id), conv: id, active: tabs.active == id),
            ],
          ),
        ),
      ],
    );
  }

  static PresenceView? _presenceFor(AppController app, ConversationId id) {
    final peer = app.conversation(id)?.peer;
    return peer == null ? null : app.contact(peer)?.presence;
  }
}

class _TabChip extends StatelessWidget {
  const _TabChip({
    super.key,
    required this.id,
    required this.title,
    required this.active,
    required this.flashing,
    this.presence,
  });

  final ConversationId id;
  final String title;
  final bool active;
  final bool flashing;
  final PresenceView? presence;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final tabs = context.read<ChatTabs>();
    final bg = active
        ? scheme.surface
        : flashing
            ? scheme.tertiaryContainer
            : Colors.transparent;
    return Semantics(
      selected: active,
      button: true,
      child: InkWell(
        onTap: () => tabs.show(id),
        onTertiaryTapUp: (_) => tabs.close(id),
        child: Container(
          constraints: const BoxConstraints(maxWidth: 220),
          padding: const EdgeInsets.only(left: 12, right: 4),
          decoration: BoxDecoration(
            color: bg,
            border: Border(
              bottom: BorderSide(color: active ? scheme.primary : Colors.transparent, width: 2),
              right: BorderSide(color: scheme.outlineVariant),
            ),
          ),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (presence != null) ...[
                PresenceDot(presence: presence!, size: 10),
                const SizedBox(width: 6),
              ],
              Flexible(
                child: Text(
                  title,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(fontWeight: active || flashing ? FontWeight.w600 : null),
                ),
              ),
              IconButton(
                tooltip: context.l10n.closeTab,
                visualDensity: VisualDensity.compact,
                iconSize: 16,
                icon: const Icon(Icons.close),
                onPressed: () => tabs.close(id),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

// ---------------------------------------------------------------------------
// Phone
// ---------------------------------------------------------------------------

class PhoneShell extends StatefulWidget {
  const PhoneShell({super.key});

  @override
  State<PhoneShell> createState() => _PhoneShellState();
}

class _PhoneShellState extends State<PhoneShell> {
  int _index = 0;

  @override
  Widget build(BuildContext context) {
    final unread = context.select<AppController, int>((a) => a.totalUnread);
    final requests = context.select<AppController, int>(
        (a) => a.contacts.where((c) => c.state == ContactState.incoming).length);
    return Scaffold(
      body: IndexedStack(
        index: _index,
        children: [
          Scaffold(
            appBar: AppBar(
              title: Text(context.l10n.appName),
              flexibleSpace: const _HeaderGradient(),
              actions: [
                IconButton(
                  tooltip: context.l10n.searchMessages,
                  icon: const Icon(Icons.search),
                  onPressed: () => AppNav.push(context, const SearchScreen(), name: '/search'),
                ),
                IconButton(
                  tooltip: context.l10n.addContact,
                  icon: const Icon(Icons.person_add_alt_1_outlined),
                  onPressed: () => showAddContact(context),
                ),
                const HomeMenu(includeSettings: false),
              ],
            ),
            body: const Column(children: [
              MyStatusHeader(),
              _ConnectionBanner(),
              Expanded(child: BuddyListPane()),
            ]),
          ),
          Scaffold(
            appBar: AppBar(
              title: Text(context.l10n.chats),
              flexibleSpace: const _HeaderGradient(),
              actions: [
                IconButton(
                  tooltip: context.l10n.searchMessages,
                  icon: const Icon(Icons.search),
                  onPressed: () => AppNav.push(context, const SearchScreen(), name: '/search'),
                ),
                IconButton(
                  tooltip: context.l10n.newGroup,
                  icon: const Icon(Icons.group_add_outlined),
                  onPressed: () =>
                      AppNav.push(context, const CreateGroupScreen(), name: '/groups/new'),
                ),
              ],
            ),
            body: const Column(children: [
              _ConnectionBanner(),
              Expanded(child: ConversationList()),
            ]),
          ),
          const SettingsScreen(embedded: true),
        ],
      ),
      bottomNavigationBar: NavigationBar(
        selectedIndex: _index,
        onDestinationSelected: (i) => setState(() => _index = i),
        destinations: [
          NavigationDestination(
            icon: Badge(
              isLabelVisible: requests > 0,
              label: Text('$requests'),
              child: const Icon(Icons.people_outline),
            ),
            selectedIcon: const Icon(Icons.people),
            label: context.l10n.buddies,
          ),
          NavigationDestination(
            icon: Badge(
              isLabelVisible: unread > 0,
              label: Text('$unread'),
              child: const Icon(Icons.chat_bubble_outline),
            ),
            selectedIcon: const Icon(Icons.chat_bubble),
            label: context.l10n.chats,
          ),
          NavigationDestination(
            icon: const Icon(Icons.settings_outlined),
            selectedIcon: const Icon(Icons.settings),
            label: context.l10n.settings,
          ),
        ],
      ),
    );
  }
}

class _HeaderGradient extends StatelessWidget {
  const _HeaderGradient();

  @override
  Widget build(BuildContext context) {
    final p = MsvPalette.of(context);
    return DecoratedBox(
      decoration: BoxDecoration(
        gradient: LinearGradient(colors: p.headerGradient),
      ),
    );
  }
}
