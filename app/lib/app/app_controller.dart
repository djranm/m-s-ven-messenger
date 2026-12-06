// App-wide state: mirrors the core's views and reacts to its events.
import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart' show AppLifecycleState;

import '../core/core_api.dart';
import '../features/chat/personal_reminders.dart';
import '../l10n/l10n.dart';
import 'android_bridge.dart';
import 'chat_controller.dart';
import 'format.dart';
import 'prefs.dart';
import 'services.dart';

/// [revoked]: this device was removed from the account; only wiping its
/// local data ([AppController.wipeLocalData]) leads on (to onboarding).
enum AppPhase { loading, onboarding, ready, revoked }

/// An in-app toast (active alerts, key changes, personal reminders).
class AppToast {
  const AppToast(this.title,
      {this.body, this.conv, this.messageId, this.accountId, this.warning = false});
  final String title;
  final String? body;
  final ConversationId? conv;
  final MessageId? messageId;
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
    PersonalReminderStore? reminderStore,
    this.idleAfter = const Duration(minutes: 5),
    this.idlePoll = const Duration(seconds: 15),
    this.trackIdle = true,
  }) : _reminderStore = reminderStore ?? MemoryPersonalReminderStore();

  final MsvCore core;
  final AppServices services;
  final UiPrefs prefs;
  final PersonalReminderStore _reminderStore;
  late final reminders = PersonalReminders(
    store: _reminderStore,
    isAvailable: _reminderMessageExists,
    onDue: _showDueReminders,
  );

  /// Active while the user's last input (OS-wide where the platform reports
  /// it, else in this window) is less than [idleAfter] ago (ARCHITECTURE §5.5).
  final Duration idleAfter;
  final Duration idlePoll;
  final bool trackIdle;

  AppPhase phase = AppPhase.loading;
  AccountSummary? account;
  ProfileView profile = const ProfileView(displayName: '');
  bool busy = false;
  bool lastSeenSharing = false;
  bool changingLastSeenSharing = false;
  PresenceState presence = PresenceState.active;
  Settings settings = const Settings();
  List<ContactView> contacts = [];
  List<BuddyGroup> buddyGroups = [];
  List<ConversationView> conversations = [];
  ConnectionEvent connection = const ConnectionEvent(ConnectionKind.connecting);
  final Map<ConversationId, Set<AccountId>> typing = {};
  final ChatTabs tabs = ChatTabs();
  bool hasTray = false;

  /// Strings for toasts and notifications; MsvApp keeps it in step with the
  /// app's locale.
  AppLocalizations l10n = platformL10n();
  String? startupError;

  /// Conversation currently on screen (desktop active tab or phone route).
  ConversationId? visibleConv;
  bool windowFocused = true;

  /// Set by a notification "Reply" without inline text: focus the composer.
  ConversationId? focusComposerFor;

  /// Conversations whose group changes arrived with inconsistent server
  /// routing (Event::IntegrityWarning), with the core's detail. Shown as a
  /// dismissible banner in the chat.
  final Map<ConversationId, String> integrityWarnings = {};

  /// The message of the last system notification per conversation.
  final Map<ConversationId, MessageId> _notified = {};
  bool _trayInitialized = false;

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
  bool _idlePolling = false;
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

  // HomeHost calls this after subscribing to toasts, including on a cold start.
  void activatePersonalReminders() {
    final who = account;
    if (_disposed || phase != AppPhase.ready || who == null) return;
    reminders.setScope((accountId: who.accountId, deviceId: who.deviceId));
  }

  Future<bool> _reminderMessageExists(ReminderTarget target) async {
    try {
      final messages = await core.messagesAround(target.conv,
          messageId: target.messageId, limit: 1);
      final now = DateTime.now().millisecondsSinceEpoch;
      return messages.any((m) => m.id == target.messageId && !m.deleted &&
          (m.expiresAt == null || m.expiresAt! > now));
    } on CoreError catch (e) {
      if (e.kind == CoreErrorKind.notFound || e.kind == CoreErrorKind.forbidden) {
        return false;
      }
      rethrow;
    }
  }

  void _showDueReminders(List<ReminderTarget> targets) {
    for (final target in targets) {
      _toasts.add(AppToast(personalReminderTitle, body: personalReminderAlert,
          conv: target.conv, messageId: target.messageId));
    }
    unawaited(services.notifier.showAlert(personalReminderTitle, personalReminderAlert));
  }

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
    lastSeenSharing = await core.lastSeenSharing();
    settings = await core.settings();
    await _reloadContacts();
    await _reloadConversations();
    phase = AppPhase.ready;
    _notify();
    try {
      await core.connect();
    } on CoreError catch (e) {
      if (e.kind != CoreErrorKind.deviceRevoked) rethrow;
      _onRevoked();
      return;
    }
    await core.setPresence(presence);
    if (trackIdle) {
      _idleTimer?.cancel();
      _idleTimer = Timer.periodic(idlePoll, (_) => _pollIdle());
    }
    if (services.window.isDesktop && !_trayInitialized) {
      _trayInitialized = true;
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

  Future<void> restoreFromServer({
    required String serverUrl,
    required String email,
    required String password,
    required String recoveryKey,
    required DeviceKind deviceKind,
    required String deviceName,
  }) async {
    await core.restoreFromServer(
      serverUrl: serverUrl,
      email: email,
      password: password,
      recoveryKey: recoveryKey,
      deviceKind: deviceKind,
      deviceName: deviceName,
    );
    await _loadAll();
  }

  Future<void> restoreFromFile({
    required String path,
    required String recoveryKey,
    required DeviceKind deviceKind,
    required String deviceName,
  }) async {
    await core.restoreFromFile(
      path: path,
      recoveryKey: recoveryKey,
      deviceKind: deviceKind,
      deviceName: deviceName,
    );
    await _loadAll();
  }

  Future<void> resetIdentity({
    required String serverUrl,
    required String email,
    required String password,
    required DeviceKind deviceKind,
    required String deviceName,
  }) async {
    await core.resetIdentity(
      serverUrl: serverUrl,
      email: email,
      password: password,
      deviceKind: deviceKind,
      deviceName: deviceName,
    );
    await _loadAll();
  }

  Future<void> deleteAccount(String password) async {
    await core.deleteAccount(password);
    await wipeLocalData();
  }

  void _onRevoked() {
    if (phase == AppPhase.revoked || phase == AppPhase.onboarding) return;
    phase = AppPhase.revoked;
    reminders.setScope(null);
    _idleTimer?.cancel();
    _idleTimer = null;
    _notify();
  }

  /// Deletes this device's local data (after it was revoked) and returns to
  /// onboarding.
  Future<void> wipeLocalData() async {
    final who = account;
    reminders.setScope(null);
    try {
      await core.wipeLocalData();
    } catch (_) {
      activatePersonalReminders();
      rethrow;
    }
    if (who != null) {
      try {
        await reminders.clearScope((accountId: who.accountId, deviceId: who.deviceId));
      } catch (error) {
        debugPrint('Could not wipe message reminders (${error.runtimeType})');
      }
    }
    _idleTimer?.cancel();
    _idleTimer = null;
    for (final t in _typingTimers.values) {
      t.cancel();
    }
    _typingTimers.clear();
    typing.clear();
    for (final c in _chats.values) {
      c.dispose();
    }
    _chats.clear();
    for (final conv in {..._notified.keys, ...conversations.map((c) => c.id)}) {
      unawaited(services.notifier.clear(conv));
    }
    _notified.clear();
    integrityWarnings.clear();
    _memberNames.clear();
    account = null;
    profile = const ProfileView(displayName: '');
    busy = false;
    settings = const Settings();
    contacts = [];
    buddyGroups = [];
    conversations = [];
    tabs.retain(const {});
    visibleConv = null;
    focusComposerFor = null;
    connection = const ConnectionEvent(ConnectionKind.connecting);
    phase = AppPhase.onboarding;
    _updateTray();
    _notify();
  }

  void dismissIntegrityWarning(ConversationId conv) {
    if (integrityWarnings.remove(conv) != null) _notify();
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
    reminders.dispose();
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
    if (id == me) return profile.displayName.isEmpty ? l10n.you : profile.displayName;
    return contact(id)?.displayName ?? _memberNames[id] ?? l10n.someone;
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
    // Archived chats are listed too (in their own section of the list).
    conversations = await core.conversationsFiltered(includeArchived: true);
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
        lastSeenSharing = await core.lastSeenSharing();
        await _reloadContacts();
        _notify();
      case PresenceChanged():
        await _reloadContacts();
        _notify();
      case ActiveAlert(:final accountId, :final device):
        final c = contact(accountId);
        if (c == null || !c.activeAlerts || busy) return;
        final title = l10n.activeAlertTitle(c.displayName, deviceLabel(l10n, device));
        _toasts.add(AppToast(title, body: c.profile?.personalMessage, accountId: accountId));
        _sound(SoundKind.signIn);
        if (!windowFocused) unawaited(services.notifier.showAlert(title, c.profile?.personalMessage ?? ''));
      case ConversationsChanged():
        await _reloadConversations();
        for (final chat in _chats.values) {
          chat.refreshDraft();
        }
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
      case NotifyEvent(:final conv, :final messageId):
        if (visibleConv == conv && windowFocused) return;
        _notified[conv] = messageId;
        unawaited(services.notifier.showMessage(e));
      case KeyChangedEvent(:final accountId):
        await _reloadContacts();
        _toasts.add(AppToast(l10n.safetyNumberChangedTitle(nameOf(accountId)),
            body: l10n.safetyNumberChangedBody,
            accountId: accountId,
            warning: true));
        _notify();
      case LinkProgress():
        _links.add(e);
      case NotificationCleared(:final conv, :final upTo):
        // Read on another device. One notification per conversation: keep it
        // only if it is for a message after [upTo] that is still unread.
        final shown = _notified[conv];
        if (shown != null && shown != upTo) {
          await _reloadConversations();
          _notify();
          if ((conversation(conv)?.unread ?? 0) > 0) return;
        }
        _notified.remove(conv);
        unawaited(services.notifier.clear(conv));
      case DeviceRevoked():
        _onRevoked();
      case IntegrityWarning(:final conv, :final detail):
        integrityWarnings[conv] = detail;
        _notify();
      case PushWakeEvent(:final token, :final payload):
        unawaited(AndroidBridge.instance.deliverUpMessage(token, payload));
      case AccountDeletedEvent():
        unawaited(wipeLocalData());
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
    _notified.remove(conv);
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

  /// Asks the OS how long the whole session has been idle; without an answer
  /// only input in this window counts.
  Future<void> _pollIdle() async {
    if (_idlePolling) return;
    _idlePolling = true;
    int? secs;
    try {
      secs = await services.idle.idleSeconds();
    } catch (_) {
      secs = null;
    } finally {
      _idlePolling = false;
    }
    if (_disposed || phase != AppPhase.ready) return;
    if (secs == null) {
      _checkIdle();
    } else {
      _setPresence(
          secs < idleAfter.inSeconds ? PresenceState.active : PresenceState.idle);
    }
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
      unawaited(reminders.sweep());
      final v = visibleConv;
      if (v != null) _chats[v]?.markReadLatest();
    }
  }

  void setVisible(ConversationId? conv) {
    visibleConv = conv;
    if (conv != null) {
      tabs.flashing.remove(conv);
      _notified.remove(conv);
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

  Future<void> setLastSeenSharing(bool enabled) async {
    changingLastSeenSharing = true;
    _notify();
    try {
      await core.setLastSeenSharing(enabled);
      lastSeenSharing = await core.lastSeenSharing();
      await _reloadContacts();
    } finally {
      changingLastSeenSharing = false;
      _notify();
    }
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
