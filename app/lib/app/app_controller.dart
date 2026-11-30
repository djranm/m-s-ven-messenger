// App-wide state: mirrors the core's views and reacts to its events.
import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart' show AppLifecycleState;

import '../core/core_api.dart';
import 'chat_controller.dart';
import 'format.dart';
import 'prefs.dart';
import 'services.dart';

enum AppPhase { loading, onboarding, ready }

/// An in-app toast (active alerts, key changes).
class AppToast {
  const AppToast(this.title, {this.body, this.conv, this.accountId, this.warning = false});
  final String title;
  final String? body;
  final ConversationId? conv;
  final AccountId? accountId;
  final bool warning;
}

/// Desktop chat tabs (one window, tabbed conversations).
class ChatTabs extends ChangeNotifier {
  final List<ConversationId> open = [];
  ConversationId? active;

  /// Tabs with unseen activity (flash like the classic taskbar).
  final Set<ConversationId> flashing = {};

  void show(ConversationId id) {
    if (!open.contains(id)) open.add(id);
    active = id;
    flashing.remove(id);
    notifyListeners();
  }

  void close(ConversationId id) {
    final i = open.indexOf(id);
    if (i < 0) return;
    open.removeAt(i);
    flashing.remove(id);
    if (active == id) {
      active = open.isEmpty ? null : open[i.clamp(0, open.length - 1)];
    }
    notifyListeners();
  }

  void cycle(int delta) {
    if (open.length < 2 || active == null) return;
    final i = open.indexOf(active!);
    show(open[(i + delta) % open.length]);
  }

  void flash(ConversationId id) {
    if (id == active || !open.contains(id)) return;
    if (flashing.add(id)) notifyListeners();
  }

  void retain(Set<ConversationId> existing) {
    final before = open.length;
    open.removeWhere((id) => !existing.contains(id));
    if (active != null && !existing.contains(active)) {
      active = open.isEmpty ? null : open.last;
    }
    if (open.length != before) notifyListeners();
  }
}

class AppController extends ChangeNotifier {
  AppController({
    required this.core,
    required this.services,
    required this.prefs,
    this.idleAfter = const Duration(minutes: 5),
    this.trackIdle = true,
  });

  final MsvCore core;
  final AppServices services;
  final UiPrefs prefs;
  final Duration idleAfter;
  final bool trackIdle;

  AppPhase phase = AppPhase.loading;
  AccountSummary? account;
  ProfileView profile = const ProfileView(displayName: '');
  bool busy = false;
  PresenceState presence = PresenceState.active;
  Settings settings = const Settings();
  List<ContactView> contacts = [];
  List<BuddyGroup> buddyGroups = [];
  List<ConversationView> conversations = [];
  ConnectionEvent connection = const ConnectionEvent(ConnectionKind.connecting);
  final Map<ConversationId, Set<AccountId>> typing = {};
  final ChatTabs tabs = ChatTabs();
  bool hasTray = false;
  String? startupError;

  /// Conversation currently on screen (desktop active tab or phone route).
  ConversationId? visibleConv;
  bool windowFocused = true;

  /// Set by a notification "Reply" without inline text: focus the composer.
  ConversationId? focusComposerFor;

  final Map<ConversationId, ChatController> _chats = {};
  final Map<AccountId, String> _memberNames = {};
  final Map<(ConversationId, AccountId), Timer> _typingTimers = {};
  final _toasts = StreamController<AppToast>.broadcast();
  final _nudges = StreamController<NudgeEvent>.broadcast();
  final _links = StreamController<LinkProgress>.broadcast();
  final _openRequests = StreamController<(ConversationId, MessageId?)>.broadcast();
  StreamSubscription<CoreEvent>? _sub;
  Timer? _idleTimer;
  DateTime _lastInput = DateTime.now();
  bool _disposed = false;

  Stream<AppToast> get toasts => _toasts.stream;
  Stream<NudgeEvent> get nudges => _nudges.stream;
  Stream<LinkProgress> get linkProgress => _links.stream;

  /// Requests to open a conversation from outside the widget tree
  /// (notifications, tray).
  Stream<(ConversationId, MessageId?)> get openRequests => _openRequests.stream;

  AccountId? get me => account?.accountId;

  // -------------------------------------------------------------------------
  // Startup
  // -------------------------------------------------------------------------

  Future<void> start() async {
    _sub = core.events().listen(_onEvent);
    await services.notifier.init(_onNotificationAction);
    account = await core.account();
    if (account == null) {
      phase = AppPhase.onboarding;
      _notify();
    } else {
      await _loadAll();
    }
  }

  Future<void> _loadAll() async {
    account = await core.account();
    profile = await core.myProfile();
    busy = await core.busy();
    settings = await core.settings();
    await _reloadContacts();
    await _reloadConversations();
    phase = AppPhase.ready;
    _notify();
    await core.connect();
    await core.setPresence(presence);
    if (trackIdle) {
      _idleTimer = Timer.periodic(const Duration(seconds: 30), (_) => _checkIdle());
    }
    if (services.window.isDesktop) {
      hasTray = await services.tray.init(TrayCallbacks(
        onShow: () => services.window.showAndFocus(),
        onSetBusy: setBusy,
        onQuit: () => services.window.quit(),
      ));
      services.window.setCloseToTray(hasTray && prefs.closeToTray);
      _updateTray();
      _notify();
    }
  }

  Future<void> register({
    required String serverUrl,
    required String inviteCode,
    required String email,
    required String password,
    required DeviceKind deviceKind,
    required String deviceName,
  }) async {
    await core.register(
      serverUrl: serverUrl,
      inviteCode: inviteCode,
      email: email,
      password: password,
      deviceKind: deviceKind,
      deviceName: deviceName,
    );
    await _loadAll();
  }

  /// Called once a device link finishes on this (new) device.
  Future<void> onLinked() async {
    if (await core.account() != null) await _loadAll();
  }

  void _notify() {
    if (!_disposed) notifyListeners();
  }

  @override
  void dispose() {
    _disposed = true;
    _sub?.cancel();
    _idleTimer?.cancel();
    for (final t in _typingTimers.values) {
      t.cancel();
    }
    for (final c in _chats.values) {
      c.dispose();
    }
    _toasts.close();
    _nudges.close();
    _links.close();
    _openRequests.close();
    tabs.dispose();
    super.dispose();
  }

  // -------------------------------------------------------------------------
  // Lookups
  // -------------------------------------------------------------------------

  ContactView? contact(AccountId id) {
    for (final c in contacts) {
      if (c.accountId == id) return c;
    }
    return null;
  }

  ConversationView? conversation(ConversationId id) {
    for (final c in conversations) {
      if (c.id == id) return c;
    }
    return null;
  }

  String nameOf(AccountId id) {
    if (id == me) return profile.displayName.isEmpty ? 'You' : profile.displayName;
    return contact(id)?.displayName ?? _memberNames[id] ?? 'Someone';
  }

  List<ContactView> get accepted =>
      contacts.where((c) => c.state == ContactState.accepted).toList();

  int get totalUnread => conversations
      .where((c) => !c.state.muted && !c.state.archived)
      .fold(0, (a, c) => a + c.unread);

  ChatController chat(ConversationId id) =>
      _chats.putIfAbsent(id, () => ChatController(this, id)..load());

  ConversationView? dmFor(AccountId account) {
    for (final c in conversations) {
      if (c.kind == ConversationKind.dm && c.peer == account) return c;
    }
    return null;
  }

  Future<List<MemberView>> groupMembers(ConversationId conv) async {
    final members = await core.groupMembers(conv);
    for (final m in members) {
      if (m.displayName != null) _memberNames[m.accountId] = m.displayName!;
    }
    return members;
  }

  // -------------------------------------------------------------------------
  // Events
  // -------------------------------------------------------------------------

  Future<void> _reloadContacts() async {
    contacts = await core.contacts();
    buddyGroups = await core.buddyGroups();
  }

  Future<void> _reloadConversations() async {
    conversations = await core.conversations();
    tabs.retain(conversations.map((c) => c.id).toSet());
    _chats.removeWhere((id, c) {
      final gone = conversation(id) == null;
      if (gone) c.dispose();
      return gone;
    });
    _updateTray();
  }

  Future<void> _onEvent(CoreEvent e) async {
    if (_disposed) return;
    switch (e) {
      case ConnectionEvent():
        connection = e;
        _updateTray();
        _notify();
      case ContactsChanged():
        await _reloadContacts();
        _notify();
      case PresenceChanged():
        await _reloadContacts();
        _notify();
      case ActiveAlert(:final accountId, :final device):
        final c = contact(accountId);
        if (c == null || !c.activeAlerts || busy) return;
        final title = '${c.displayName} is now active on ${deviceLabel(device)}';
        _toasts.add(AppToast(title, body: c.profile?.personalMessage, accountId: accountId));
        _sound(SoundKind.signIn);
        if (!windowFocused) unawaited(services.notifier.showAlert(title, c.profile?.personalMessage ?? ''));
      case ConversationsChanged():
        await _reloadConversations();
        _notify();
      case MessageAdded(:final conv, :final message):
        _chats[conv]?.onAdded(message);
        if (message.sender != me) {
          _stopTyping(conv, message.sender);
          final visible = visibleConv == conv && windowFocused;
          if (visible) {
            unawaited(core.markRead(conv, message.id));
          } else {
            tabs.flash(conv);
            final c = conversation(conv);
            if (message.body is TextBody && !(c?.state.muted ?? false) && !busy) {
              _sound(SoundKind.message);
            }
          }
        }
      case MessageUpdated(:final conv, :final message):
        _chats[conv]?.onUpdated(message);
      case MessageRemoved(:final conv, :final messageId):
        _chats[conv]?.onRemoved(messageId);
      case TypingEvent(:final conv, :final accountId, typing: final isTyping):
        if (!settings.typingIndicators) return;
        if (isTyping) {
          (typing[conv] ??= {}).add(accountId);
          _typingTimers[(conv, accountId)]?.cancel();
          _typingTimers[(conv, accountId)] =
              Timer(const Duration(seconds: 6), () => _stopTyping(conv, accountId));
          _notify();
        } else {
          _stopTyping(conv, accountId);
        }
      case NudgeEvent():
        if (!settings.nudges) return;
        if (!busy) _sound(SoundKind.nudge);
        _nudges.add(e);
      case NotifyEvent(:final conv):
        if (visibleConv == conv && windowFocused) return;
        unawaited(services.notifier.showMessage(e));
      case KeyChangedEvent(:final accountId):
        await _reloadContacts();
        _toasts.add(AppToast("${nameOf(accountId)}'s safety number changed",
            body: 'Verify it before sharing anything sensitive.',
            accountId: accountId,
            warning: true));
        _notify();
      case LinkProgress():
        _links.add(e);
    }
  }

  void _stopTyping(ConversationId conv, AccountId who) {
    _typingTimers.remove((conv, who))?.cancel();
    final set = typing[conv];
    if (set != null && set.remove(who)) {
      if (set.isEmpty) typing.remove(conv);
      _notify();
    }
  }

  void _sound(SoundKind k) {
    if (settings.sounds) unawaited(services.sound.play(k));
  }

  void _onNotificationAction(NotificationAction a) {
    switch (a) {
      case OpenAction(:final conv, :final messageId):
        services.window.showAndFocus();
        _openRequests.add((conv, messageId));
      case MarkReadAction(:final conv, :final messageId):
        _markReadLatest(conv, messageId);
      case ReplyAction(:final conv, :final messageId, :final text):
        if (text != null) {
          unawaited(core.sendText(conv, SendText(body: text, replyTo: null)));
          _markReadLatest(conv, messageId);
        } else {
          focusComposerFor = conv;
          services.window.showAndFocus();
          _openRequests.add((conv, null));
        }
    }
  }

  Future<void> _markReadLatest(ConversationId conv, MessageId? hint) async {
    final last = conversation(conv)?.lastMessage?.id ?? hint;
    if (last != null) await core.markRead(conv, last);
    await services.notifier.clear(conv);
  }

  // -------------------------------------------------------------------------
  // Presence / focus
  // -------------------------------------------------------------------------

  /// Any pointer or key input in the app.
  void userActivity() {
    _lastInput = DateTime.now();
    if (presence == PresenceState.idle) _setPresence(PresenceState.active);
  }

  void _checkIdle() {
    if (presence == PresenceState.active &&
        DateTime.now().difference(_lastInput) >= idleAfter) {
      _setPresence(PresenceState.idle);
    }
  }

  void _setPresence(PresenceState p) {
    if (presence == p) return;
    presence = p;
    unawaited(core.setPresence(p));
    _updateTray();
    _notify();
  }

  void onLifecycle(AppLifecycleState s) {
    windowFocused = s == AppLifecycleState.resumed;
    if (!services.window.isDesktop) {
      // Phones: foreground = active, background = idle.
      _setPresence(windowFocused ? PresenceState.active : PresenceState.idle);
    }
    if (windowFocused) {
      final v = visibleConv;
      if (v != null) _chats[v]?.markReadLatest();
    }
  }

  void setVisible(ConversationId? conv) {
    visibleConv = conv;
    if (conv != null) {
      tabs.flashing.remove(conv);
      unawaited(services.notifier.clear(conv));
    }
  }

  TrayStatus get myStatus {
    if (connection.kind == ConnectionKind.offline) return TrayStatus.offline;
    if (busy) return TrayStatus.busy;
    return presence == PresenceState.idle ? TrayStatus.idle : TrayStatus.active;
  }

  void _updateTray() {
    if (!hasTray) return;
    unawaited(services.tray.update(myStatus, busy: busy, unread: totalUnread));
  }

  // -------------------------------------------------------------------------
  // Commands (thin wrappers; errors propagate as CoreError)
  // -------------------------------------------------------------------------

  Future<void> setBusy(bool v) async {
    await core.setBusy(v);
    busy = v;
    _updateTray();
    _notify();
  }

  Future<void> saveProfile({
    String? displayName,
    String? personalMessage,
    String? awayMessage,
    Uint8List? avatar,
    bool clearAvatar = false,
  }) async {
    final input = ProfileInput(
      displayName: displayName ?? profile.displayName,
      personalMessage: personalMessage ?? profile.personalMessage,
      awayMessage: awayMessage ?? profile.awayMessage,
      avatar: clearAvatar ? null : (avatar ?? profile.avatar),
    );
    await core.setProfile(input);
    profile = await core.myProfile();
    account = await core.account();
    _notify();
  }

  Future<void> updateSettings(Settings s) async {
    await core.updateSettings(s);
    settings = s;
    if (!s.typingIndicators) typing.clear();
    _notify();
  }

  Future<void> changeEmail(String email, String password) async {
    await core.changeEmail(email, password);
    account = await core.account();
    _notify();
  }

  Future<void> refreshContacts() async {
    await _reloadContacts();
    _notify();
  }

  Future<void> moveToBuddyGroup(AccountId who, BuddyGroupId? group) async {
    final groups = [
      for (final g in buddyGroups)
        g.copyWith(members: [
          ...g.members.where((m) => m != who),
          if (g.id == group) who,
        ])
    ];
    await core.setBuddyGroups(groups);
    await refreshContacts();
  }

  Future<void> createBuddyGroup(String name) async {
    final groups = [
      ...buddyGroups,
      BuddyGroup(id: Uuid.random(), name: name, members: const [], position: buddyGroups.length),
    ];
    await core.setBuddyGroups(groups);
    await refreshContacts();
  }

  Future<void> renameBuddyGroup(BuddyGroupId id, String name) async {
    await core.setBuddyGroups([
      for (final g in buddyGroups) g.id == id ? g.copyWith(name: name) : g,
    ]);
    await refreshContacts();
  }

  Future<void> deleteBuddyGroup(BuddyGroupId id) async {
    var i = 0;
    await core.setBuddyGroups([
      for (final g in buddyGroups)
        if (g.id != id) g.copyWith(position: i++),
    ]);
    await refreshContacts();
  }

  Future<void> refreshConversations() async {
    await _reloadConversations();
    _notify();
  }
}
