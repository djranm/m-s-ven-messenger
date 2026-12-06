// A conversation: header, messages, typing indicator, composer. Used as a
// desktop tab and as a phone page.
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';
import 'package:url_launcher/url_launcher.dart';

import '../../app/app_controller.dart';
import '../../app/chat_controller.dart';
import '../../app/format.dart';
import '../../app/routing.dart';
import '../../app/widgets.dart';
import '../../core/core_api.dart';
import '../devices/safety_number.dart';
import '../groups/conversation_info.dart';
import 'composer.dart';
import 'edit_history.dart';
import 'emoji_picker.dart';
import 'media_gallery.dart';
import 'message_bubble.dart';
import 'personal_reminders.dart';
import '../../l10n/l10n.dart';

/// Phone route wrapper.
class ChatPage extends StatelessWidget {
  const ChatPage({super.key, required this.conv});
  final ConversationId conv;

  @override
  Widget build(BuildContext context) => ChatView(conv: conv, active: true);
}

class ChatView extends StatefulWidget {
  const ChatView({super.key, required this.conv, required this.active});

  final ConversationId conv;

  /// Whether this chat is the one on screen (desktop: active tab).
  final bool active;

  @override
  State<ChatView> createState() => _ChatViewState();
}

class _ChatViewState extends State<ChatView> {
  late final AppController app = context.read<AppController>();
  late final ChatController chat = app.chat(widget.conv);
  final Map<MessageId, GlobalKey> _keys = {};
  final _scroll = ScrollController();
  final _composerKey = GlobalKey<ComposerState>();
  bool _searching = false;
  final _searchCtrl = TextEditingController();
  List<SearchHit> _hits = [];
  int _lastScrollRequest = 0;
  bool _showJump = false;

  @override
  void initState() {
    super.initState();
    chat.addListener(_onChat);
    _scroll.addListener(_onScroll);
    if (widget.active) _becameVisible();
  }

  @override
  void didUpdateWidget(ChatView old) {
    super.didUpdateWidget(old);
    if (widget.active && !old.active) _becameVisible();
  }

  void _becameVisible() {
    app.setVisible(widget.conv);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && !chat.loading) chat.markReadLatest();
    });
  }

  @override
  void dispose() {
    chat.removeListener(_onChat);
    if (app.visibleConv == widget.conv) app.setVisible(null);
    _scroll.dispose();
    _searchCtrl.dispose();
    super.dispose();
  }

  bool _wasLoading = true;

  void _onChat() {
    if (!mounted) return;
    if (_wasLoading && !chat.loading && widget.active) chat.markReadLatest();
    _wasLoading = chat.loading;
    if (chat.scrollRequest != _lastScrollRequest) {
      _lastScrollRequest = chat.scrollRequest;
      WidgetsBinding.instance.addPostFrameCallback((_) => _scrollToHighlight());
    }
    setState(() {});
  }

  void _onScroll() {
    final pos = _scroll.position;
    if (pos.extentAfter < 300) chat.loadOlder();
    final show = pos.pixels > 400 || !chat.atLatest;
    if (show != _showJump) setState(() => _showJump = show);
  }

  void _scrollToHighlight() {
    final id = chat.highlight;
    final ctx = id == null ? null : _keys[id]?.currentContext;
    if (ctx != null) {
      Scrollable.ensureVisible(ctx,
          alignment: 0.5,
          duration: MediaQuery.disableAnimationsOf(context)
              ? Duration.zero
              : const Duration(milliseconds: 250));
    }
  }

  GlobalKey _keyFor(MessageId id) => _keys.putIfAbsent(id, GlobalKey.new);

  // ---------------------------------------------------------------------------
  // Message actions
  // ---------------------------------------------------------------------------

  Future<void> _onAction(MessageView m, String action) async {
    final core = app.core;
    final conv = widget.conv;
    if (action.startsWith('react:')) {
      final emoji = action.substring(6);
      final mine = m.reactions.any((r) => r.emoji == emoji && r.by.contains(app.me));
      await guard(context, () => core.react(conv, m.id, emoji, remove: mine));
      return;
    }
    switch (action) {
      case 'react_more':
        final e = await showEmojiPicker(context, includeEmoticons: false);
        if (e != null && mounted) await guard(context, () => core.react(conv, m.id, e));
      case 'reply':
        chat.startReply(m);
      case 'edit':
        chat.startEdit(m);
      case 'history':
        await showEditHistory(context, widget.conv, m);
      case 'copy':
        await Clipboard.setData(ClipboardData(text: m.text ?? ''));
        _snack((l) => l.copied);
      case 'forward':
        await _forward(m);
      case 'receipts':
        await _showReceipts(m);
      case 'personal_reminder':
        if (mounted) {
          await editPersonalReminder(
              context, app.reminders, (conv: conv, messageId: m.id));
        }
      case 'toggle_message_pin':
        final pins = await guard(context, () => core.pinnedMessages(conv));
        if (mounted && pins != null) {
          await guard(context, () => core.setMessagePinned(conv, m.id, pinned: !pins.contains(m.id)));
        }
      case 'link':
        final url = await core.permalink(conv, m.id);
        await Clipboard.setData(ClipboardData(text: url));
        _snack((l) => l.linkCopied);
      case 'retry':
        await guard(context, () => core.retry(conv, m.id));
      case 'delete_me':
        if (await confirm(context,
            title: context.l10n.deleteForMeTitle,
            body: context.l10n.deleteForMeBody,
            action: context.l10n.delete,
            destructive: true)) {
          if (mounted) await guard(context, () => core.deleteForMe(conv, [m.id]));
        }
      case 'delete_all':
        if (await confirm(context,
            title: context.l10n.deleteForEveryoneTitle,
            body: context.l10n.deleteForEveryoneBody,
            action: context.l10n.delete,
            destructive: true)) {
          if (mounted) await guard(context, () => core.deleteForEveryone(conv, m.id));
        }
    }
  }

  Future<void> _forward(MessageView m) async {
    final targets = await guard(context, () => app.core.conversationsFiltered(includeArchived: true));
    if (!mounted || targets == null) return;
    final destination = await showDialog<ConversationId>(
      context: context,
      builder: (ctx) => SimpleDialog(
        title: const Text('Forward to'),
        children: [
          for (final target in targets)
            SimpleDialogOption(
              onPressed: () => Navigator.pop(ctx, target.id),
              child: Text(target.title),
            ),
        ],
      ),
    );
    if (!mounted || destination == null) return;
    await guard(context, () => app.core.forwardMessage(m.conv, m.id, destination), success: 'Message forwarded');
  }

  Future<void> _showReceipts(MessageView m) async {
    final receipts = await guard(context, () => app.core.messageReceipts(m.conv, m.id));
    if (!mounted || receipts == null) return;
    await showDialog<void>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('Delivery and read details'),
        content: receipts.isEmpty
            ? const Text('No receipts received yet.')
            : SingleChildScrollView(child: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  for (final receipt in receipts)
                    ListTile(title: Text(app.nameOf(receipt.accountId)),
                        trailing: Text(receipt.read ? 'Read' : 'Delivered')),
                ],
              )),
        actions: [TextButton(onPressed: () => Navigator.pop(ctx), child: Text(ctx.l10n.ok))],
      ),
    );
  }

  void _snack(String Function(AppLocalizations l) text) {
    if (!mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(text(context.l10n))));
  }

  Future<void> _onLink(String url) async {
    if (url.startsWith('msv://m/')) {
      await AppNav.openPermalink(context, url);
      return;
    }
    if (url.startsWith('msv://invite')) {
      if (await confirm(context,
          title: context.l10n.useInviteTitle, body: url, action: context.l10n.addContactAction)) {
        if (mounted) await guard(context, () => app.core.redeemInvite(url), success: context.l10n.inviteAccepted);
      }
      return;
    }
    final uri = Uri.tryParse(url);
    if (uri == null) return;
    if (!await confirm(context,
        title: context.l10n.openLinkTitle, body: url, action: context.l10n.open)) {
      return;
    }
    try {
      await launchUrl(uri, mode: LaunchMode.externalApplication);
    } catch (_) {
      _snack((l) => l.couldNotOpenLink);
    }
  }

  Future<void> _showPinned(ConversationView c) async {
    final pins = await guard(context, () => app.core.pinnedMessages(c.id));
    if (!mounted || pins == null) return;
    final messageId = await showDialog<MessageId>(context: context, builder: (ctx) => SimpleDialog(
      title: const Text('Pinned messages'),
      children: [
        if (pins.isEmpty) const Padding(padding: EdgeInsets.all(16), child: Text('No pinned messages.')),
        for (final id in pins) ListTile(
          title: Text(chat.messages.where((msg) => msg.id == id && !msg.deleted)
              .map((msg) => messagePreview(context.l10n, msg, app.nameOf)).firstOrNull ?? id.toString()),
          onTap: () => Navigator.pop(ctx, id),
          trailing: c.myRole == GroupRole.admin ? IconButton(icon: const Icon(Icons.push_pin_outlined),
              tooltip: 'Unpin message', onPressed: () async {
            await guard(ctx, () => app.core.setMessagePinned(c.id, id, pinned: false));
            if (ctx.mounted) Navigator.pop(ctx);
          }) : null,
        ),
      ],
    ));
    if (mounted && messageId != null) await guard(context, () => chat.jumpToMessage(messageId));
  }

  Future<void> _jumpToDate() async {
    final now = DateTime.now();
    final d = await showDatePicker(
      context: context,
      initialDate: now,
      firstDate: DateTime(now.year - 10),
      lastDate: now,
      helpText: context.l10n.jumpToDate,
    );
    if (d != null) await chat.jumpToDate(d);
  }

  Future<void> _runSearch(String q) async {
    final hits = await app.core.search(q, conv: widget.conv, limit: 30);
    if (mounted && _searchCtrl.text == q) setState(() => _hits = hits);
  }

  Future<void> _menu(String v, ConversationView c) async {
    final s = c.state;
    switch (v) {
      case 'info':
        await AppNav.push(context, ConversationInfoScreen(conv: c.id), name: '/info');
      case 'media':
        await AppNav.push(context, MediaGalleryScreen(conv: c.id), name: '/media');
      case 'pinned_messages':
        await _showPinned(c);
      case 'date':
        await _jumpToDate();
      case 'search':
        setState(() => _searching = true);
      case 'mute':
        await guard(context, () => app.core.setChatState(c.id, s.copyWith(muted: !s.muted)));
      case 'pin':
        await guard(context, () => app.core.setChatState(c.id, s.copyWith(pinned: !s.pinned)));
      case 'archive':
        await guard(
            context, () => app.core.setChatState(c.id, s.copyWith(archived: !s.archived)));
      case 'unread':
        await guard(
            context, () => app.core.setChatState(c.id, s.copyWith(markedUnread: true)));
      case 'close':
        app.tabs.close(c.id);
    }
  }

  // ---------------------------------------------------------------------------
  // Build
  // ---------------------------------------------------------------------------

  @override
  Widget build(BuildContext context) {
    final appW = context.watch<AppController>();
    final c = appW.conversation(widget.conv);
    if (c == null) {
      return Scaffold(
        appBar: AppBar(),
        body: Center(child: Text(context.l10n.conversationUnavailable)),
      );
    }
    final peer = c.peer == null ? null : appW.contact(c.peer!);
    final t = Theme.of(context);
    final typing = appW.typing[c.id] ?? const <AccountId>{};
    final wide = DesktopScope.of(context);

    return Scaffold(
      appBar: AppBar(
        titleSpacing: 0,
        automaticallyImplyLeading: !wide,
        title: InkWell(
          onTap: () => _menu('info', c),
          child: Padding(
            padding: EdgeInsets.only(left: wide ? 16 : 0),
            child: Row(children: [
              Avatar(
                name: c.title,
                image: c.avatar ?? peer?.profile?.avatar,
                size: 36,
                presence: peer?.presence,
                icon: c.kind == ConversationKind.group && c.avatar == null
                    ? Icons.group
                    : c.kind == ConversationKind.self
                        ? Icons.bookmark
                        : null,
              ),
              const SizedBox(width: 10),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Row(children: [
                      Flexible(
                        child: Text(c.title,
                            textDirection: contentDirection(c.title),
                            textAlign: layoutStart(context),
                            overflow: TextOverflow.ellipsis,
                            style: t.textTheme.titleMedium),
                      ),
                      if (peer?.verified ?? false)
                        Padding(
                          padding: const EdgeInsets.only(left: 4),
                          child: Icon(Icons.verified, size: 16, color: t.colorScheme.primary,
                              semanticLabel: context.l10n.verified),
                        ),
                      if (c.disappearAfterS > 0)
                        Tooltip(
                          message: context.l10n.disappearingTooltip(
                              disappearingLabel(context.l10n, c.disappearAfterS)),
                          child: Padding(
                            padding: const EdgeInsets.only(left: 6),
                            child: Row(mainAxisSize: MainAxisSize.min, children: [
                              const Icon(Icons.timer_outlined, size: 16),
                              Text(' ${disappearingLabel(context.l10n, c.disappearAfterS)}',
                                  style: t.textTheme.labelSmall),
                            ]),
                          ),
                        ),
                    ]),
                    Text(
                      _subtitle(appW, c, peer),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: t.textTheme.bodySmall,
                    ),
                  ],
                ),
              ),
            ]),
          ),
        ),
        actions: [
          if (c.kind == ConversationKind.dm)
            IconButton(
              tooltip: context.l10n.sendNudge,
              icon: const Icon(Icons.vibration),
              onPressed: () => guard(context, () => app.core.nudge(c.id)),
            ),
          IconButton(
            tooltip: context.l10n.searchInChat,
            icon: const Icon(Icons.manage_search),
            onPressed: () => setState(() {
              _searching = !_searching;
              _hits = [];
              _searchCtrl.clear();
            }),
          ),
          PopupMenuButton<String>(
            tooltip: context.l10n.chatOptions,
            onSelected: (v) => _menu(v, c),
            itemBuilder: (_) => [
              PopupMenuItem(
                  value: 'info',
                  child: Text(c.kind == ConversationKind.group
                      ? context.l10n.groupInfo
                      : context.l10n.chatInfo)),
              const PopupMenuItem(value: 'media', child: Text('Media & files')),
              if (c.kind == ConversationKind.group)
                const PopupMenuItem(value: 'pinned_messages', child: Text('Pinned messages')),
              PopupMenuItem(value: 'date', child: Text(context.l10n.jumpToDateMenu)),
              PopupMenuItem(value: 'mute', child: Text(c.state.muted ? context.l10n.unmute : context.l10n.mute)),
              PopupMenuItem(value: 'pin', child: Text(c.state.pinned ? context.l10n.unpin : context.l10n.pin)),
              PopupMenuItem(
                  value: 'archive', child: Text(c.state.archived ? context.l10n.unarchive : context.l10n.archive)),
              PopupMenuItem(value: 'unread', child: Text(context.l10n.markAsUnread)),
              if (wide) PopupMenuItem(value: 'close', child: Text(context.l10n.closeTab)),
            ],
          ),
        ],
      ),
      body: Column(
        children: [
          if (peer != null && peer.keyChanged)
            MaterialBanner(
              backgroundColor: t.colorScheme.errorContainer,
              leading: Icon(Icons.shield_outlined, color: t.colorScheme.onErrorContainer),
              content: Text(
                context.l10n.keyChangedBanner(peer.displayName),
                style: TextStyle(color: t.colorScheme.onErrorContainer),
              ),
              actions: [
                TextButton(
                  onPressed: () => AppNav.push(
                      context, SafetyNumberScreen(accountId: peer.accountId),
                      name: '/safety'),
                  child: Text(context.l10n.verify),
                ),
              ],
            ),
          if (appW.integrityWarnings[c.id] case final detail?)
            MaterialBanner(
              backgroundColor: t.colorScheme.tertiaryContainer,
              leading: Icon(Icons.warning_amber_rounded, color: t.colorScheme.onTertiaryContainer),
              content: Tooltip(
                message: detail,
                child: Text(
                  context.l10n.integrityWarningBanner,
                  style: TextStyle(color: t.colorScheme.onTertiaryContainer),
                ),
              ),
              actions: [
                TextButton(
                  onPressed: () => app.dismissIntegrityWarning(c.id),
                  child: Text(context.l10n.dismiss),
                ),
              ],
            ),
          if (c.groupAdmission case final admission?)
            MaterialBanner(
              leading: const Icon(Icons.shield_outlined),
              content: Text(switch (admission.state) {
                GroupAdmissionState.waiting => context.l10n.groupAdmissionWaiting,
                GroupAdmissionState.checking => context.l10n.groupAdmissionChecking,
                GroupAdmissionState.denied => context.l10n.groupAdmissionDenied,
                GroupAdmissionState.expired => context.l10n.groupAdmissionExpired,
                GroupAdmissionState.failed => context.l10n.groupAdmissionFailed,
              }),
              actions: [
                TextButton(onPressed: () => _menu('info', c), child: Text(context.l10n.groupInfo)),
              ],
            ),
          if (_searching) _searchBar(c),
          Expanded(
            child: Stack(
              children: [
                _messageList(c),
                if (_showJump || !chat.atLatest)
                  Positioned(
                    right: 12,
                    bottom: 12,
                    child: FloatingActionButton.small(
                      heroTag: null,
                      tooltip: context.l10n.jumpToLatest,
                      onPressed: () async {
                        await chat.jumpToLatest();
                        if (_scroll.hasClients) _scroll.jumpTo(0);
                      },
                      child: const Icon(Icons.keyboard_double_arrow_down),
                    ),
                  ),
              ],
            ),
          ),
          if (typing.isNotEmpty)
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 2, 16, 4),
              child: Align(
                alignment: Alignment.centerLeft,
                child: Text(
                  typing.length == 1
                      ? context.l10n.typingOne(appW.nameOf(typing.first))
                      : context.l10n.typingMany(typing.map(appW.nameOf).join(', ')),
                  style: t.textTheme.bodySmall?.copyWith(fontStyle: FontStyle.italic),
                ),
              ),
            ),
          Composer(key: _composerKey, chat: chat, conv: c,
              sendGiphyGif: (gifId) async { await appW.core.sendGiphyGif(c.id, gifId); }),
        ],
      ),
    );
  }

  String _subtitle(AppController app, ConversationView c, ContactView? peer) {
    switch (c.kind) {
      case ConversationKind.dm:
        if (peer == null) return '';
        if (peer.state == ContactState.blocked) return context.l10n.blocked;
        final p = peer.presence;
        final away = peer.profile?.awayMessage ?? '';
        final pm = peer.profile?.personalMessage ?? '';
        final showAway =
            away.isNotEmpty && (p.busy || p.overall != OverallPresence.active);
        final note = showAway ? away : pm;
        // The note is isolated so text in another script keeps its own direction.
        return note.isEmpty
            ? presenceLabel(context.l10n, p)
            : '${presenceLabel(context.l10n, p)} — ${isolateIfForeign(note, Directionality.of(context))}';
      case ConversationKind.group:
        return c.myRole == GroupRole.admin
            ? context.l10n.memberCountAdmin(c.members)
            : context.l10n.memberCount(c.members);
      case ConversationKind.self:
        return context.l10n.noteToSelfSubtitle;
    }
  }

  Widget _searchBar(ConversationView c) {
    final t = Theme.of(context);
    return Material(
      color: t.colorScheme.surfaceContainer,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 6, 4, 6),
            child: Row(children: [
              Expanded(
                child: TextField(
                  key: const ValueKey('chat-search'),
                  controller: _searchCtrl,
                  autofocus: true,
                  decoration: InputDecoration(
                    isDense: true,
                    hintText: context.l10n.searchThisChat,
                    prefixIcon: const Icon(Icons.search),
                  ),
                  onChanged: _runSearch,
                ),
              ),
              IconButton(
                tooltip: context.l10n.closeSearch,
                icon: const Icon(Icons.close),
                onPressed: () => setState(() {
                  _searching = false;
                  _hits = [];
                }),
              ),
            ]),
          ),
          if (_hits.isNotEmpty)
            ConstrainedBox(
              constraints: const BoxConstraints(maxHeight: 200),
              child: ListView(
                shrinkWrap: true,
                children: [
                  for (final h in _hits)
                    ListTile(
                      dense: true,
                      title: Text(h.snippet,
                          textDirection: contentDirection(h.snippet),
                          textAlign: layoutStart(context),
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis),
                      subtitle: Text('${app.nameOf(h.sender)} · ${formatListTime(context.l10n, h.sentAt)}'),
                      onTap: () => chat.jumpToMessage(h.messageId),
                    ),
                ],
              ),
            )
          else if (_searchCtrl.text.trim().isNotEmpty)
            Padding(padding: const EdgeInsets.all(8), child: Text(context.l10n.noMatches)),
        ],
      ),
    );
  }

  Widget _messageList(ConversationView c) {
    if (chat.loading && chat.messages.isEmpty) {
      return const Center(child: CircularProgressIndicator());
    }
    if (chat.error != null) return Center(child: Text(chat.error!));
    final liveSessions = <(AccountId, Uuid)>{};
    final msgs = chat.messages.reversed.where((message) {
      final body = message.body;
      final session = body is LocationBody ? body.sessionId : null;
      return message.deleted || session == null || liveSessions.add((message.sender, session));
    }).toList().reversed.toList(growable: false);
    if (msgs.isEmpty) {
      return Center(
        child: Text(
          c.kind == ConversationKind.self
              ? context.l10n.emptyNoteToSelf
              : context.l10n.emptyChat,
        ),
      );
    }
    final t = Theme.of(context);
    final isGroup = c.kind == ConversationKind.group;
    return NotificationListener<ScrollStartNotification>(
      onNotification: (n) {
        if (n.dragDetails != null) chat.clearHighlight();
        return false;
      },
      child: ListView.builder(
        controller: _scroll,
        reverse: true,
        scrollCacheExtent: const ScrollCacheExtent.pixels(4000),
        padding: const EdgeInsets.symmetric(vertical: 8),
        itemCount: msgs.length,
        itemBuilder: (context, i) {
          final idx = msgs.length - 1 - i;
          final m = msgs[idx];
          final prev = idx > 0 ? msgs[idx - 1] : null;
          final newDay = prev == null || !sameDay(prev.sentAt, m.sentAt);
          final showSender = prev == null ||
              prev.sender != m.sender ||
              newDay ||
              prev.body is! TextBody ||
              m.sentAt - prev.sentAt > 5 * 60 * 1000;
          return Column(
            key: _keyFor(m.id),
            children: [
              if (newDay)
                Padding(
                  padding: const EdgeInsets.symmetric(vertical: 10),
                  child: Center(
                    child: Container(
                      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 3),
                      decoration: BoxDecoration(
                        color: t.colorScheme.surfaceContainerHighest,
                        borderRadius: BorderRadius.circular(10),
                      ),
                      child: Text(formatDay(context.l10n, m.sentAt), style: t.textTheme.labelSmall),
                    ),
                  ),
                ),
              if (chat.firstUnread == m.id)
                Padding(
                  padding: const EdgeInsets.symmetric(vertical: 6, horizontal: 12),
                  child: Row(children: [
                    Expanded(child: Divider(color: t.colorScheme.primary)),
                    Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 8),
                      child: Text(context.l10n.newMessagesDivider,
                          style: t.textTheme.labelSmall?.copyWith(color: t.colorScheme.primary)),
                    ),
                    Expanded(child: Divider(color: t.colorScheme.primary)),
                  ]),
                ),
              MessageTile(
                message: m,
                isGroup: isGroup,
                canPinMessages: isGroup && c.myRole == GroupRole.admin,
                showSender: showSender,
                highlighted: chat.highlight == m.id,
                onAction: _onAction,
                onQuoteTap: (id) => chat.jumpToMessage(id),
                onLink: _onLink,
              ),
            ],
          );
        },
      ),
    );
  }
}
