// In-memory implementation of [MsvCore] so the UI is explorable and testable
// before the Rust core is bridged.
//
// With `simulate: true` it runs timers that change presence, deliver
// incoming messages, typing, nudges and contact requests, and walks sent
// messages through Queued → Sent → Delivered → Read. Tests use
// `simulate: false` (no timers) and drive it through the `simulate*` methods.
import 'dart:async';
import 'dart:convert';
import 'dart:math' as math;
import 'dart:typed_data';

import 'core_api.dart';

class _Conv {
  _Conv({
    required this.id,
    required this.kind,
    required this.title,
    required this.members,
    this.peer,
    this.disappearAfterS = 0,
  });

  final ConversationId id;
  final ConversationKind kind;
  String title;
  Uint8List? avatar;
  final Map<AccountId, GroupRole> members;
  final AccountId? peer;
  GroupAdmission? groupAdmission;
  ChatState state = const ChatState();
  int disappearAfterS;
  final List<MessageView> messages = [];
  int readUpTo = 0;
}

class FakeCore implements MsvCore {
  FakeCore({
    this.simulate = true,
    bool registered = true,
    this.latency = const Duration(milliseconds: 700),
    int? seed,
    this._revoked = false,
  }) : _rng = math.Random(seed) {
    _seed();
    if (registered) _account = _accountFor('sven@example.org', 'Sven');
  }

  /// Run background timers (presence changes, incoming messages, …).
  final bool simulate;
  final Duration latency;
  final math.Random _rng;

  final _events = StreamController<CoreEvent>();
  final List<Timer> _timers = [];
  Timer? _ambient;
  bool _connected = false;

  /// This device was removed from the account (see [simulateDeviceRevoked]).
  bool _revoked;

  AccountSummary? _account;
  final AccountId me = Uuid.random();
  final DeviceId _myDevice = Uuid.random();
  ProfileView _profile = const ProfileView(
    displayName: 'Sven',
    personalMessage: 'Building a messenger 🛠️',
    awayMessage: '',
  );
  bool _busy = false;
  bool _lastSeenSharing = false;
  PresenceState _presence = PresenceState.active;
  Settings _settings = const Settings();

  final Map<AccountId, ContactView> _contacts = {};
  final Map<AccountId, String> _names = {};
  List<BuddyGroup> _buddyGroups = [];
  final Map<ConversationId, _Conv> _convs = {};

  /// Versions of edited messages (original first), for [editHistory].
  final Map<MessageId, List<EditView>> _edits = {};
  final Map<MessageId, Uint8List> _attachments = {};
  String _recoveryKey =
      'bala bebi bico buda cala comi cuna dalo dezi fimo gaso heti '
      'kale kimo lani meza nolo pame rasi salo tabi veni zamo bala';
  PushMode _pushMode = PushMode.builtIn;
  final List<DeviceView> _devices = [];
  final Map<AccountId, int> _lastActive = {};

  /// Last value passed to [setTyping], for tests.
  bool lastTyping = false;

  // Seeded IDs, exposed for tests and the debug menu.
  late final AccountId sam, mum, alex, jo, priya, dad, taylor, chris, spammer, grandpa;
  late final ConversationId samDm, mumDm, joDm, alexDm, family, bookClub, notes;

  int get _now => DateTime.now().millisecondsSinceEpoch;

  void _emit(CoreEvent e) {
    if (!_events.isClosed) _events.add(e);
  }

  void _later(Duration d, void Function() f) {
    if (!simulate) return;
    late Timer t;
    t = Timer(d, () {
      _timers.remove(t);
      f();
    });
    _timers.add(t);
  }

  Future<void> dispose() async {
    _ambient?.cancel();
    for (final t in _timers) {
      t.cancel();
    }
    _timers.clear();
    await _events.close();
  }

  AccountSummary _accountFor(String email, String name) => AccountSummary(
        accountId: me,
        email: email,
        deviceId: _myDevice,
        deviceKind: DeviceKind.desktop,
        displayName: name,
      );

  // -------------------------------------------------------------------------
  // Seed data
  // -------------------------------------------------------------------------

  AccountId _contact(
    String email,
    String? name, {
    ContactState state = ContactState.accepted,
    String? nickname,
    String pm = '',
    String away = '',
    PresenceView presence = PresenceView.offline,
    bool verified = false,
    bool keyChanged = false,
    bool activeAlerts = false,
  }) {
    final id = Uuid.random();
    _contacts[id] = ContactView(
      accountId: id,
      email: email,
      state: state,
      nickname: nickname,
      profile: name == null
          ? null
          : ProfileView(displayName: name, personalMessage: pm, awayMessage: away),
      presence: presence,
      verified: verified,
      keyChanged: keyChanged,
      activeAlerts: activeAlerts,
    );
    if (name != null) _names[id] = name;
    return id;
  }

  _Conv _dm(AccountId peer) {
    final c = _Conv(
      id: Uuid.random(),
      kind: ConversationKind.dm,
      title: _contacts[peer]!.displayName,
      members: {me: GroupRole.member, peer: GroupRole.member},
      peer: peer,
    );
    _convs[c.id] = c;
    return c;
  }

  MessageView _msg(
    _Conv c,
    AccountId from,
    MessageBody body, {
    required int at,
    MessageStatus? status,
    bool edited = false,
    MessageId? replyTo,
    List<ReactionView> reactions = const [],
    List<Mention> mentions = const [],
    bool urgent = false,
  }) {
    final m = MessageView(
      id: Uuid.random(),
      conv: c.id,
      sender: from,
      sentAt: at,
      receivedAt: at,
      body: body,
      status: status ?? (from == me ? MessageStatus.read : MessageStatus.delivered),
      edited: edited,
      replyTo: replyTo == null ? null : _quote(c, replyTo),
      reactions: reactions,
      mentions: mentions,
      urgent: urgent,
      expiresAt: c.disappearAfterS > 0 ? at + c.disappearAfterS * 1000 : null,
    );
    c.messages.add(m);
    return m;
  }

  QuotedView _quote(_Conv c, MessageId id) {
    for (final m in c.messages) {
      if (m.id == id) {
        return QuotedView(
          messageId: id,
          sender: m.sender,
          snippet: m.deleted ? '' : _snippet(m.text ?? ''),
          deleted: m.deleted,
        );
      }
    }
    return QuotedView(
      messageId: id,
      sender: Uuid(Uint8List(16)),
      snippet: 'Message unavailable',
      unavailable: true,
    );
  }

  /// Re-reads the quotes of replies to [id] (after it was deleted or edited),
  /// as the core does on every read.
  void _refreshQuotes(_Conv c, MessageId id) {
    for (final m in List.of(c.messages)) {
      if (m.replyTo?.messageId == id) _replace(c, m.copyWith(replyTo: _quote(c, id)));
    }
  }

  static String _snippet(String s) =>
      s.length > 80 ? '${s.substring(0, 80)}…' : s;

  void _seed() {
    const active = OverallPresence.active, idle = OverallPresence.idle;
    sam = _contact('sam@example.org', 'Sam Rivera',
        pm: 'back from holiday ☀️',
        presence: const PresenceView(overall: active, device: DeviceKind.desktop),
        verified: true,
        activeAlerts: true);
    mum = _contact('linda@example.org', 'Linda',
        nickname: 'Mum',
        pm: 'Gardening 🌷',
        away: 'In the garden, back later',
        presence: const PresenceView(overall: idle, device: DeviceKind.phone),
        activeAlerts: true);
    alex = _contact('alex@example.org', 'Alex Chen', pm: 'exams… wish me luck');
    jo = _contact('jo@example.org', 'Jo Park',
        pm: 'Deadline mode',
        presence: const PresenceView(overall: active, device: DeviceKind.desktop, busy: true),
        keyChanged: true);
    priya = _contact('priya@example.org', 'Priya',
        pm: '🎶 now playing: Daft Punk',
        presence: const PresenceView(overall: active, device: DeviceKind.phone));
    dad = _contact('tom@example.org', 'Tom', nickname: 'Dad');
    taylor = _contact('taylor@example.org', 'Taylor Brooks', state: ContactState.incoming);
    chris = _contact('chris@example.org', null, state: ContactState.outgoing);
    spammer = _contact('spammy@example.org', 'Totally Legit', state: ContactState.blocked);
    grandpa = Uuid.random();
    _names[grandpa] = 'Grandpa Joe';
    _contacts[sam] = _withUrgent(_contacts[sam]!, true);
    _contacts[mum] = _withUrgent(_contacts[mum]!, true);

    _buddyGroups = [
      BuddyGroup(id: Uuid.random(), name: 'Family', members: [mum, dad], position: 0),
      BuddyGroup(
          id: Uuid.random(), name: 'Friends', members: [sam, alex, jo, priya], position: 1),
    ];

    final t = _now;
    const min = 60 * 1000, hour = 60 * min, day = 24 * hour;

    final s = _dm(sam);
    samDm = s.id;
    final s1 = _msg(s, sam, const TextBody('hey! are we still on for **Friday**?'), at: t - 2 * day);
    _msg(s, me, const TextBody('yes :) bringing the board games'), at: t - 2 * day + 5 * min,
        reactions: [ReactionView(emoji: '🎉', by: [sam])]);
    _msg(s, sam, const NudgeBody(), at: t - day);
    _msg(s, sam, const TextBody('did you finish the book? ||the butler did it||'),
        at: t - 3 * hour);
    final s2 = _msg(s, me, const TextBody('not yet, no spoilers!! :P'),
        at: t - 2 * hour, replyTo: s1.id, edited: true);
    _edits[s2.id] = [
      EditView(body: 'not yet', editedAt: t - 2 * hour),
      EditView(body: 'not yet, no spoilers!! :P', editedAt: t - 2 * hour + min),
    ];
    _msg(s, sam, const TextBody('`ok ok` – also check https://example.org/photos'),
        at: t - 20 * min);
    _msg(s, sam, const TextBody('see you at 8 (y)'), at: t - 10 * min);
    s.readUpTo = t - 2 * hour;

    final m = _dm(mum);
    mumDm = m.id;
    _msg(m, mum, const TextBody('Did you eat? <3'), at: t - 26 * hour);
    _msg(m, me, const TextBody('Yes mum :D'), at: t - 25 * hour);
    _msg(m, mum, const TextBody('Good. Call your grandpa this weekend'), at: t - 90 * min);
    m.readUpTo = t - 2 * hour;

    final j = _dm(jo);
    joDm = j.id;
    _msg(j, me, const TextBody('coffee next week?'), at: t - 3 * day);
    _msg(j, jo, const TextBody('sure (coffee)'), at: t - 3 * day + hour);
    _msg(j, me, SystemBody(KeyChanged(who: jo)), at: t - day);
    j.readUpTo = t;

    final a = _dm(alex);
    alexDm = a.id;
    _msg(a, alex, const TextBody('can you send me the notes?'), at: t - 5 * hour);
    _msg(a, me, const TextBody('sending them now'), at: t - 4 * hour, status: MessageStatus.failed);
    a.readUpTo = t;

    final f = _Conv(
      id: Uuid.random(),
      kind: ConversationKind.group,
      title: 'Family',
      members: {me: GroupRole.admin, mum: GroupRole.admin, dad: GroupRole.member, grandpa: GroupRole.member},
    );
    _convs[f.id] = f;
    family = f.id;
    _msg(f, me, SystemBody(MemberAdded(by: me, who: grandpa)), at: t - 7 * day);
    _msg(f, dad, const TextBody('Sunday lunch at ours, 1pm'), at: t - 6 * hour);
    _msg(f, grandpa, const TextBody('@Sven can you pick me up?'),
        at: t - 5 * hour, mentions: [Mention(accountId: me, start: 0, length: 5)]);
    _msg(f, me, const TextBody('of course!'), at: t - 4 * hour,
        reactions: [ReactionView(emoji: '❤️', by: [grandpa, mum])]);
    f.readUpTo = t;

    final b = _Conv(
      id: Uuid.random(),
      kind: ConversationKind.group,
      title: 'Book club',
      members: {me: GroupRole.member, sam: GroupRole.admin, priya: GroupRole.member, alex: GroupRole.member},
      disappearAfterS: 7 * 24 * 3600,
    );
    _convs[b.id] = b;
    bookClub = b.id;
    _msg(b, sam, SystemBody(DisappearingChanged(by: sam, seconds: b.disappearAfterS)),
        at: t - 2 * day);
    _msg(b, priya, const TextBody('Next pick: _Piranesi_?'), at: t - 30 * min);
    b.readUpTo = t - hour;

    final n = _Conv(
      id: Uuid.random(),
      kind: ConversationKind.self,
      title: 'Note to self',
      members: {me: GroupRole.admin},
    );
    _convs[n.id] = n;
    notes = n.id;
    _msg(n, me, const TextBody('- buy milk\n- fix the tray icon'), at: t - 8 * day);
    n.readUpTo = t;

    _devices
      ..add(DeviceView(
          deviceId: _myDevice,
          kind: DeviceKind.desktop,
          name: "Sven's laptop",
          current: true,
          linkedAt: t - 90 * day,
          lastActiveAt: t))
      ..add(DeviceView(
          deviceId: Uuid.random(),
          kind: DeviceKind.phone,
          name: 'Pixel 8',
          current: false,
          linkedAt: t - 60 * day,
          lastActiveAt: t - 3 * hour));
  }

  ContactView _withUrgent(ContactView c, bool v) => _copyContact(c, urgentAllowed: v);

  ContactView _copyContact(
    ContactView c, {
    ContactState? state,
    Object? nickname = _keep,
    PresenceView? presence,
    bool? verified,
    bool? keyChanged,
    bool? activeAlerts,
    bool? urgentAllowed,
    ProfileView? profile,
  }) =>
      ContactView(
        accountId: c.accountId,
        email: c.email,
        state: state ?? c.state,
        nickname: identical(nickname, _keep) ? c.nickname : nickname as String?,
        profile: profile ?? c.profile,
        presence: presence ?? c.presence,
        verified: verified ?? c.verified,
        keyChanged: keyChanged ?? c.keyChanged,
        activeAlerts: activeAlerts ?? c.activeAlerts,
        urgentAllowed: urgentAllowed ?? c.urgentAllowed,
      );

  static const _keep = Object();

  _Conv _conv(ConversationId id) {
    final c = _convs[id];
    if (c == null) throw const CoreError(CoreErrorKind.notFound, 'No such conversation');
    return c;
  }

  ContactView _contactOf(AccountId id) {
    final c = _contacts[id];
    if (c == null) throw const CoreError(CoreErrorKind.notFound, 'No such contact');
    return c;
  }

  void _requireAdmin(_Conv c) {
    if (c.kind != ConversationKind.group) {
      throw const CoreError(CoreErrorKind.invalidInput, 'Not a group');
    }
    if (c.members[me] != GroupRole.admin) {
      throw const CoreError(CoreErrorKind.forbidden, 'Only admins can do that');
    }
  }

  String _nameOf(AccountId id) {
    if (id == me) return _profile.displayName;
    return _contacts[id]?.displayName ?? _names[id] ?? 'Someone';
  }

  ConversationView _view(_Conv c) {
    final last = c.messages.isEmpty ? null : c.messages.last;
    var unread = c.messages
        .where((m) =>
            m.sender != me &&
            !m.deleted &&
            m.sentAt > c.readUpTo &&
            (m.body is TextBody || m.body is NudgeBody))
        .length;
    if (unread == 0 && c.state.markedUnread) unread = 1;
    return ConversationView(
      id: c.id,
      kind: c.kind,
      title: c.kind == ConversationKind.dm ? _nameOf(c.peer!) : c.title,
      avatar: c.avatar,
      unread: unread,
      lastMessage: last,
      state: c.state,
      disappearAfterS: c.disappearAfterS,
      members: c.members.length,
      myRole: c.members[me] ?? GroupRole.member,
      peer: c.peer,
      groupAdmission: c.groupAdmission,
    );
  }

  // -------------------------------------------------------------------------
  // Lifecycle
  // -------------------------------------------------------------------------

  @override
  Future<AccountSummary?> account() async => _account;

  @override
  Future<AccountSummary> register({
    required String serverUrl,
    required String inviteCode,
    required String email,
    required String password,
    required DeviceKind deviceKind,
    required String deviceName,
  }) async {
    if (!serverUrl.startsWith('wss://')) {
      throw const CoreError(CoreErrorKind.invalidInput,
          'Server URL must look like wss://host/v1/stream');
    }
    if (inviteCode.trim().isEmpty) {
      throw const CoreError(CoreErrorKind.invalidInput, 'An invite code is required');
    }
    if (!email.contains('@')) {
      throw const CoreError(CoreErrorKind.invalidInput, 'That email address looks wrong');
    }
    if (password.length < 8) {
      throw const CoreError(CoreErrorKind.invalidInput, 'Use at least 8 characters');
    }
    if (inviteCode.trim().toLowerCase() == 'used') {
      throw const CoreError(CoreErrorKind.server, 'This invite has already been used',
          serverCode: 403);
    }
    final name = email.split('@').first;
    _profile = ProfileView(displayName: name, personalMessage: _profile.personalMessage);
    _account = _accountFor(email, name);
    _devices[0] = DeviceView(
        deviceId: _myDevice,
        kind: deviceKind,
        name: deviceName,
        current: true,
        linkedAt: _now,
        lastActiveAt: _now);
    return _account!;
  }

  @override
  Future<void> connect() async {
    if (_revoked) {
      throw const CoreError(CoreErrorKind.deviceRevoked,
          'this device was revoked; its local data can only be wiped');
    }
    if (_connected) return;
    _connected = true;
    _emit(const ConnectionEvent(ConnectionKind.connecting));
    if (!simulate) {
      _emit(const ConnectionEvent(ConnectionKind.online));
      return;
    }
    _later(const Duration(milliseconds: 400), () {
      _emit(const ConnectionEvent(ConnectionKind.online));
    });
    _ambient = Timer.periodic(const Duration(seconds: 9), (_) => simulateRandom());
  }

  @override
  Future<void> disconnect() async {
    _connected = false;
    _ambient?.cancel();
    _emit(const ConnectionEvent(ConnectionKind.offline, retryInMs: 0));
  }

  @override
  Future<void> wipeLocalData() async {
    await disconnect();
    _revoked = false;
    _account = null;
    _profile = const ProfileView(displayName: '');
    _busy = false;
    _lastSeenSharing = false;
    _settings = const Settings();
    _contacts.clear();
    _names.clear();
    _buddyGroups = [];
    _convs.clear();
    _edits.clear();
    _lastActive.clear();
    _drafts.clear();
    _messagePins.clear();
    _attachments.clear();
    _batchFiles.clear();
    _oneTimeMedia.clear();
    _webxdcUpdates.clear();
    _sharedObjects.clear();
    _emit(const ContactsChanged());
    _emit(const ConversationsChanged());
  }

  @override
  Stream<CoreEvent> events() => _events.stream;

  // -------------------------------------------------------------------------
  // Contacts
  // -------------------------------------------------------------------------

  @override
  Future<List<ContactView>> contacts() async => [
        for (final c in _contacts.values)
          _copyContact(c, presence: _visiblePresence(c.presence, c.state)),
      ];

  PresenceView _visiblePresence(PresenceView p, ContactState state) {
    if (p.lastSeen == null ||
        (_lastSeenSharing && _connected && state == ContactState.accepted &&
            p.overall != OverallPresence.active)) {
      return p;
    }
    return PresenceView(overall: p.overall, device: p.device, busy: p.busy);
  }

  @override
  Future<void> requestContact(String email) async {
    final e = email.trim().toLowerCase();
    if (!RegExp(r'^[^@\s]+@[^@\s]+\.[^@\s]+$').hasMatch(e)) {
      throw const CoreError(CoreErrorKind.invalidInput, 'That email address looks wrong');
    }
    if (e == _account?.email) {
      throw const CoreError(CoreErrorKind.invalidInput, "You can't add yourself");
    }
    for (final c in _contacts.values) {
      if (c.email == e) {
        if (c.state == ContactState.incoming) {
          await respondContact(c.accountId, accept: true);
          return;
        }
        throw const CoreError(CoreErrorKind.invalidInput, 'Already in your list');
      }
    }
    final id = _contact(e, null, state: ContactState.outgoing);
    _emit(const ContactsChanged());
    // Pretend they accept a little later.
    _later(latency * 4, () => _acceptOutgoing(id, e.split('@').first));
  }

  void _acceptOutgoing(AccountId id, String name) {
    final c = _contacts[id];
    if (c == null || c.state != ContactState.outgoing) return;
    final display = name.isEmpty ? c.email : name[0].toUpperCase() + name.substring(1);
    _names[id] = display;
    _contacts[id] = _copyContact(c,
        state: ContactState.accepted,
        profile: ProfileView(displayName: display),
        presence: const PresenceView(overall: OverallPresence.active, device: DeviceKind.phone));
    _dm(id);
    _emit(const ContactsChanged());
    _emit(const ConversationsChanged());
  }

  /// Debug: make an outgoing request get accepted now.
  void simulateAccept(AccountId id) => _acceptOutgoing(id, _contacts[id]?.email.split('@').first ?? '');

  @override
  Future<void> respondContact(AccountId accountId, {required bool accept}) async {
    final c = _contactOf(accountId);
    if (c.state != ContactState.incoming) {
      throw const CoreError(CoreErrorKind.invalidInput, 'No pending request');
    }
    if (accept) {
      _contacts[accountId] = _copyContact(c, state: ContactState.accepted);
      _dm(accountId);
      _emit(const ConversationsChanged());
    } else {
      // Silent decline: the requester keeps seeing "pending".
      _contacts.remove(accountId);
    }
    _emit(const ContactsChanged());
  }

  @override
  Future<void> removeContact(AccountId accountId) async {
    _contactOf(accountId);
    _contacts.remove(accountId);
    _buddyGroups = [
      for (final g in _buddyGroups)
        g.copyWith(members: g.members.where((m) => m != accountId).toList())
    ];
    _emit(const ContactsChanged());
  }

  @override
  Future<void> block(AccountId accountId) async {
    _contacts[accountId] =
        _copyContact(_contactOf(accountId), state: ContactState.blocked, presence: PresenceView.offline);
    _emit(const ContactsChanged());
  }

  @override
  Future<void> unblock(AccountId accountId) async {
    _contacts[accountId] = _copyContact(_contactOf(accountId), state: ContactState.accepted);
    _emit(const ContactsChanged());
  }

  @override
  Future<InviteLink> createInvite() async {
    final code = List.generate(10, (_) => 'abcdefghjkmnpqrstuvwxyz23456789'[_rng.nextInt(31)]).join();
    return InviteLink(
      url: 'msv://invite?s=chat.example.org&c=$code&k=2f9c1e7a',
      expiresAt: _now + 7 * 24 * 3600 * 1000,
    );
  }

  @override
  Future<void> redeemInvite(String url) async {
    final u = Uri.tryParse(url.trim());
    if (u == null || u.scheme != 'msv' || u.host != 'invite' || u.queryParameters['c'] == null) {
      throw const CoreError(CoreErrorKind.invalidInput, "That isn't an msv invite link");
    }
    final code = u.queryParameters['c']!;
    final id = _contact('friend-$code@example.org', 'Invited friend ($code)',
        presence: const PresenceView(overall: OverallPresence.active, device: DeviceKind.phone));
    _dm(id);
    _emit(const ContactsChanged());
    _emit(const ConversationsChanged());
  }

  @override
  Future<void> setNickname(AccountId accountId, String? nickname) async {
    final n = nickname?.trim();
    _contacts[accountId] =
        _copyContact(_contactOf(accountId), nickname: (n == null || n.isEmpty) ? null : n);
    _emit(const ContactsChanged());
    _emit(const ConversationsChanged());
  }

  @override
  Future<void> setBuddyGroups(List<BuddyGroup> groups) async {
    _buddyGroups = List.of(groups)..sort((a, b) => a.position.compareTo(b.position));
    _emit(const ContactsChanged());
  }

  @override
  Future<List<BuddyGroup>> buddyGroups() async => List.of(_buddyGroups);

  @override
  Future<void> setActiveAlerts(AccountId accountId, bool enabled) async {
    _contacts[accountId] = _copyContact(_contactOf(accountId), activeAlerts: enabled);
    _emit(const ContactsChanged());
  }

  // -------------------------------------------------------------------------
  // Profile, presence, settings
  // -------------------------------------------------------------------------

  @override
  Future<void> setProfile(ProfileInput profile) async {
    if (profile.displayName.trim().isEmpty) {
      throw const CoreError(CoreErrorKind.invalidInput, 'Display name is required');
    }
    _profile = ProfileView(
      displayName: profile.displayName.trim(),
      avatar: profile.avatar,
      personalMessage: profile.personalMessage,
      awayMessage: profile.awayMessage,
    );
    final a = _account;
    if (a != null) _account = _accountFor(a.email, _profile.displayName);
  }

  @override
  Future<ProfileView> myProfile() async => _profile;

  @override
  Future<void> setPresence(PresenceState state) async => _presence = state;

  /// Last presence reported by the app (for tests).
  PresenceState get reportedPresence => _presence;

  @override
  Future<void> setBusy(bool busy) async => _busy = busy;

  @override
  Future<bool> busy() async => _busy;

  @override
  Future<void> setLastSeenSharing(bool enabled) async {
    if (_lastSeenSharing == enabled) return;
    _lastSeenSharing = enabled;
    _emit(const ContactsChanged());
  }

  @override
  Future<bool> lastSeenSharing() async => _lastSeenSharing;

  @override
  Future<Settings> settings() async => _settings;

  @override
  Future<void> updateSettings(Settings settings) async => _settings = settings;

  @override
  Future<void> changeEmail(String newEmail, String password) async {
    if (password == 'wrong' || password.isEmpty) {
      throw const CoreError(CoreErrorKind.forbidden, 'Wrong password');
    }
    if (!newEmail.contains('@')) {
      throw const CoreError(CoreErrorKind.invalidInput, 'That email address looks wrong');
    }
    final a = _account!;
    _account = _accountFor(newEmail.trim(), a.displayName);
  }

  @override
  Future<void> allowUrgent(AccountId accountId, bool allow) async {
    _contacts[accountId] = _withUrgent(_contactOf(accountId), allow);
    _emit(const ContactsChanged());
  }

  // -------------------------------------------------------------------------
  // Conversations and messages
  // -------------------------------------------------------------------------

  @override
  Future<List<ConversationView>> conversations() => conversationsFiltered();

  @override
  Future<List<ConversationView>> conversationsFiltered({bool includeArchived = false}) async {
    final list = _convs.values
        .where((c) => includeArchived || !c.state.archived)
        .map(_view)
        .toList()
      ..sort((a, b) {
        if (a.state.pinned != b.state.pinned) return a.state.pinned ? -1 : 1;
        return (b.lastMessage?.sentAt ?? 0).compareTo(a.lastMessage?.sentAt ?? 0);
      });
    return list;
  }

  @override
  Future<ConversationId> noteToSelf() async {
    for (final c in _convs.values) {
      if (c.kind == ConversationKind.self) return c.id;
    }
    throw const CoreError(CoreErrorKind.notFound, 'Note to self is not ready yet');
  }

  @override
  Future<List<EditView>> editHistory(ConversationId conv, MessageId messageId) async {
    final m = _find(_conv(conv), messageId);
    if (m == null) throw const CoreError(CoreErrorKind.notFound, 'Message not found');
    if (m.deleted || m.body is! TextBody) return const [];
    final body = m.body as TextBody;
    return _edits[messageId] ??
        [EditView(body: body.body, markdown: body.markdown, editedAt: m.sentAt)];
  }

  @override
  Future<ConversationId> dmWith(AccountId accountId) async {
    for (final c in _convs.values) {
      if (c.kind == ConversationKind.dm && c.peer == accountId) return c.id;
    }
    final c = _contactOf(accountId);
    if (c.state != ContactState.accepted) {
      throw const CoreError(CoreErrorKind.forbidden, 'Not an accepted contact');
    }
    final conv = _dm(accountId);
    _emit(const ConversationsChanged());
    return conv.id;
  }

  @override
  Future<List<MessageView>> messages(ConversationId conv,
      {MessageId? before, int limit = 50}) async {
    final all = _conv(conv).messages;
    var end = all.length;
    if (before != null) {
      final i = all.indexWhere((m) => m.id == before);
      if (i >= 0) end = i;
    }
    return all.sublist(math.max(0, end - limit), end);
  }

  @override
  Future<List<MessageView>> messagesAround(ConversationId conv,
      {MessageId? messageId, int? atTime, int limit = 50}) async {
    final all = _conv(conv).messages;
    if (all.isEmpty) return [];
    int i;
    if (messageId != null) {
      i = all.indexWhere((m) => m.id == messageId);
      if (i < 0) throw const CoreError(CoreErrorKind.notFound, 'Message not found');
    } else {
      i = all.indexWhere((m) => m.sentAt >= (atTime ?? 0));
      if (i < 0) i = all.length - 1;
    }
    final start = math.max(0, i - limit ~/ 2);
    return all.sublist(start, math.min(all.length, start + limit));
  }

  void _replace(_Conv c, MessageView m, {bool notify = true}) {
    final i = c.messages.indexWhere((x) => x.id == m.id);
    if (i < 0) return;
    c.messages[i] = m;
    if (notify) _emit(MessageUpdated(c.id, m));
  }

  MessageView? _find(_Conv c, MessageId id) {
    for (final m in c.messages) {
      if (m.id == id) return m;
    }
    return null;
  }

  @override
  Future<MessageId> sendText(ConversationId conv, SendText msg) async {
    final c = _conv(conv);
    if (msg.body.trim().isEmpty) {
      throw const CoreError(CoreErrorKind.invalidInput, 'Empty message');
    }
    final m = _msg(c, me, TextBody(msg.body, markdown: msg.markdown, linkPreview: msg.linkPreview),
        at: _now,
        status: simulate ? MessageStatus.queued : MessageStatus.sent,
        replyTo: msg.replyTo,
        mentions: msg.mentions,
        urgent: msg.urgent);
    c.readUpTo = m.sentAt;
    if (c.state.archived) c.state = c.state.copyWith(archived: false);
    _emit(MessageAdded(conv, m));
    _emit(const ConversationsChanged());
    _progress(c, m.id);
    return m.id;
  }

  final _drafts = <ConversationId, Draft>{};
  final _webxdcUpdates = <(ConversationId, MessageId), List<String>>{};
  final _sharedObjects = <(ConversationId, MessageId), Map<String, dynamic>>{};

  @override
  Future<MessageId> createSharedObject(ConversationId conv, String initJson) async {
    final body = (jsonDecode(initJson) as Map<String, dynamic>);
    final entry = body.entries.single;
    if (entry.key == 'poll') {
      final poll = entry.value as Map<String, dynamic>;
      poll['closed'] = false;
      poll['creator_id'] = me.bytes.toList();
      poll['ballots'] = poll['hide_results_until_close'] == true ? null : <Object>[];
    } else if (entry.key == 'reminder') {
      (entry.value as Map<String, dynamic>)['completed'] = false;
    }
    final id = _sendRichContent(conv, const SharedObjectBody());
    _sharedObjects[(conv, id)] = body;
    return id;
  }

  @override
  Future<void> editSharedObject(ConversationId conv, MessageId messageId, String editJson) async {
    final document = _sharedObjects[(conv, messageId)];
    if (document == null) throw const CoreError(CoreErrorKind.notFound, 'Shared object unavailable');
    final edit = jsonDecode(editJson);
    final content = document.values.single as Map<String, dynamic>;
    if (edit == 'close_poll') {
      content['closed'] = true;
      content['ballots'] ??= <Object>[];
    } else if (edit is Map<String, dynamic>) {
      final entry = edit.entries.single;
      final args = entry.value as Map<String, dynamic>;
      switch (entry.key) {
        case 'rename':
          content[document.containsKey('poll') ? 'question' : 'title'] = args['title'];
        case 'note_splice':
          final text = (content['text'] as String).runes.toList();
          final start = args['start'] as int;
          final delete = args['delete'] as int;
          text.replaceRange(start, start + delete, (args['insert'] as String).runes);
          content['text'] = String.fromCharCodes(text);
        case 'checklist_add':
          (content['items'] as List).add(args['item']);
        case 'checklist_update':
        case 'checklist_remove':
          final items = content['items'] as List;
          final at = items.indexWhere((item) => jsonEncode(item['id']) == jsonEncode(args['id']));
          if (at >= 0) {
            if (entry.key == 'checklist_remove') {
              items.removeAt(at);
            } else {
              final item = items[at] as Map<String, dynamic>;
              for (final field in ['text', 'checked', 'assignee_id', 'due_at_ms']) {
                if (args[field] != null) item[field] = args[field];
              }
              if (args['clear_due'] == true) item.remove('due_at_ms');
              if (args['clear_assignee'] == true) item.remove('assignee_id');
            }
          }
        case 'reminder_update':
          for (final field in ['details', 'due_at_ms', 'completed']) {
            if (args[field] != null) content[field] = args[field];
          }
        case 'vote':
          if (content['ballots'] case final List ballots) {
            ballots.removeWhere((ballot) => jsonEncode(ballot['author']) == jsonEncode(me.bytes));
            if ((args['choices'] as List).isNotEmpty) {
              ballots.add({'author': me.bytes.toList(), 'choices': args['choices']});
            }
          }
      }
    }
    final message = _find(_conv(conv), messageId);
    if (message != null) _emit(MessageUpdated(conv, message));
  }

  @override
  Future<String?> sharedObject(ConversationId conv, MessageId messageId) async {
    final value = _sharedObjects[(conv, messageId)];
    return value == null ? null : jsonEncode(value);
  }

  @override
  Future<List<String>> webxdcUpdates(ConversationId conv, MessageId attachment) async =>
      List.of(_webxdcUpdates[(conv, attachment)] ?? []);

  @override
  Future<void> appendWebxdcUpdate(ConversationId conv, MessageId attachment, String payloadJson) async {
    _webxdcUpdates.putIfAbsent((conv, attachment), () => []).add(payloadJson);
  }
  final _messagePins = <ConversationId, Set<MessageId>>{};

  @override
  Future<(List<GuardianApproval>, Uuid?)> guardianApprovals({Uuid? afterId}) async =>
      (<GuardianApproval>[], null);

  @override
  Future<void> decideGuardianApproval(Uuid approvalId, {required bool approve}) async {
    throw const CoreError(CoreErrorKind.notFound, 'Approval not found');
  }

  @override
  Future<List<MessageId>> pinnedMessages(ConversationId conv) async =>
      _messagePins[conv]?.toList() ?? [];

  @override
  Future<void> setMessagePinned(ConversationId conv, MessageId messageId, {required bool pinned}) async {
    final pins = _messagePins.putIfAbsent(conv, () => {});
    if (pinned) {
      pins.add(messageId);
    } else {
      pins.remove(messageId);
    }
    _emit(const ConversationsChanged());
  }

  @override
  Future<Draft?> draft(ConversationId conv) async => _drafts[conv];

  @override
  Future<void> setDraft(ConversationId conv, Draft? draft) async {
    if (draft == null) {
      _drafts.remove(conv);
    } else {
      _drafts[conv] = draft;
    }
  }

  @override
  Future<MessageId> forwardMessage(ConversationId source, MessageId messageId,
      ConversationId destination) async {
    final original = _find(_conv(source), messageId);
    if (original == null || original.deleted) {
      throw const CoreError(CoreErrorKind.notFound, 'Message unavailable');
    }
    final body = original.body;
    if (body is TextBody) {
      return sendText(destination, SendText(body: body.body, markdown: body.markdown));
    }
    if (body is AttachmentBody) {
      final a = body.attachment;
      return sendAttachment(destination, SendAttachment(
        kind: a.kind, fileName: a.fileName, mimeType: a.mimeType,
        data: await downloadAttachment(source, messageId),
        thumbnail: a.thumbnail, width: a.width, height: a.height,
        durationMs: a.durationMs, waveform: a.waveform, caption: a.caption,
      ));
    }
    throw const CoreError(CoreErrorKind.invalidInput, 'This message cannot be forwarded');
  }

  @override
  Future<List<MessageReceipt>> messageReceipts(ConversationId conv, MessageId messageId) async => [];

  final _oneTimeMedia = <(ConversationId, MessageId), Uint8List>{};

  @override
  Future<MessageId> sendViewOnce(ConversationId conv, Uint8List data) async {
    if (data.isEmpty) throw const CoreError(CoreErrorKind.invalidInput, 'Empty image');
    final id = _sendRichContent(conv, const ViewOnceBody(AttachmentKind.image, available: true));
    _oneTimeMedia[(conv, id)] = Uint8List.fromList(data);
    return id;
  }

  @override
  Future<OpenedViewOnce> openViewOnce(ConversationId conv, MessageId messageId) async {
    final c = _conv(conv);
    final message = _find(c, messageId);
    final data = _oneTimeMedia.remove((conv, messageId));
    if (data == null || message == null || message.deleted) {
      throw const CoreError(CoreErrorKind.notFound, 'Media unavailable');
    }
    _replace(c, message.copyWith(body: const ViewOnceBody(AttachmentKind.image, available: false)));
    return OpenedViewOnce(data, AttachmentKind.image, 'image/png');
  }

  @override
  Future<MessageId> sendGiphyGif(ConversationId conv, String gifId) async =>
      _sendRichContent(conv, GiphyGifBody(gifId));

  @override
  Future<MessageId> sendLocation(ConversationId conv, double latitude, double longitude,
      {Uuid? sessionId, int? expiresAt}) async {
    if (sessionId == null && expiresAt == null) {
      return _sendRichContent(conv, LocationBody(latitude, longitude));
    }
    final now = _now;
    if (sessionId == null || expiresAt == null || expiresAt <= now ||
        expiresAt - now > Duration.millisecondsPerHour) {
      throw const CoreError(CoreErrorKind.invalidInput,
          'A live location must expire within one hour');
    }
    if (!_connected) {
      throw const CoreError(CoreErrorKind.network, 'Not connected');
    }
    final message = _msg(_conv(conv), me,
        LocationBody(latitude, longitude, sessionId: sessionId, expiresAt: expiresAt),
        at: now, status: MessageStatus.sent);
    _emit(MessageAdded(conv, message));
    _emit(const ConversationsChanged());
    return message.id;
  }

  MessageId _sendRichContent(ConversationId conv, MessageBody body) {
    final c = _conv(conv);
    final message = _msg(c, me, body, at: _now,
        status: simulate ? MessageStatus.queued : MessageStatus.sent);
    _emit(MessageAdded(conv, message));
    _emit(const ConversationsChanged());
    _progress(c, message.id);
    return message.id;
  }

  /// Walk a sent message through the delivery states, maybe auto-reply.
  void _progress(_Conv c, MessageId id) {
    if (!simulate) return;
    final fail = (_find(c, id)?.text ?? '').toLowerCase().contains('#fail');
    _later(latency, () {
      final m = _find(c, id);
      if (m == null) return;
      _replace(c, m.copyWith(status: fail ? MessageStatus.failed : MessageStatus.sent));
      if (fail) return;
      if (c.kind == ConversationKind.self) return;
      final online = c.members.keys.where((a) => a != me).any(
          (a) => _contacts[a]?.presence.overall != OverallPresence.offline);
      if (!online) return;
      _later(latency, () {
        final m = _find(c, id);
        if (m == null) return;
        _replace(c, m.copyWith(status: MessageStatus.delivered));
        if (c.kind != ConversationKind.dm || !_settings.readReceipts) return;
        final peer = c.peer!;
        if (_contacts[peer]?.presence.overall != OverallPresence.active) return;
        _later(latency * 2, () {
          final m = _find(c, id);
          if (m == null) return;
          _replace(c, m.copyWith(status: MessageStatus.read));
          if (_rng.nextDouble() < 0.6) _autoReply(c, peer);
        });
      });
    });
  }

  static const _replies = [
    'haha :D',
    'sounds good (y)',
    'omg yes',
    'wait what?? :O',
    "I'll check and get back to you",
    '**definitely**',
    'lol ok',
    'brb, dinner :)',
  ];

  void _autoReply(_Conv c, AccountId from) {
    simulateTyping(c.id, from, true);
    _later(latency * 3, () {
      simulateTyping(c.id, from, false);
      simulateIncomingMessage(c.id, from, _replies[_rng.nextInt(_replies.length)]);
    });
  }

  @override
  Future<void> retry(ConversationId conv, MessageId messageId) async {
    final c = _conv(conv);
    final m = _find(c, messageId);
    if (m == null || m.status != MessageStatus.failed) return;
    if (!simulate) {
      _replace(c, m.copyWith(status: MessageStatus.sent));
      return;
    }
    _replace(c, m.copyWith(status: MessageStatus.queued));
    _later(latency, () {
      final m = _find(c, messageId);
      if (m != null) _replace(c, m.copyWith(status: MessageStatus.delivered));
    });
  }

  @override
  Future<void> edit(ConversationId conv, MessageId messageId, String newBody) async {
    final c = _conv(conv);
    final m = _find(c, messageId);
    if (m == null) throw const CoreError(CoreErrorKind.notFound, 'Message not found');
    if (m.sender != me || m.body is! TextBody || m.deleted) {
      throw const CoreError(CoreErrorKind.forbidden, 'You can only edit your own messages');
    }
    if (newBody.trim().isEmpty) {
      throw const CoreError(CoreErrorKind.invalidInput, 'Empty message');
    }
    final old = m.body as TextBody;
    (_edits[messageId] ??= [
      EditView(body: old.body, markdown: old.markdown, editedAt: m.sentAt),
    ])
        .add(EditView(body: newBody, markdown: old.markdown, editedAt: _now));
    _replace(c, m.copyWith(body: TextBody(newBody, markdown: old.markdown), edited: true));
    _refreshQuotes(c, messageId);
    _emit(const ConversationsChanged());
  }

  @override
  Future<void> deleteForEveryone(ConversationId conv, MessageId messageId) async {
    final c = _conv(conv);
    final m = _find(c, messageId);
    if (m == null) throw const CoreError(CoreErrorKind.notFound, 'Message not found');
    if (m.sender != me) {
      throw const CoreError(CoreErrorKind.forbidden, 'You can only delete your own messages');
    }
    _replace(c, m.copyWith(body: const TextBody(''), deleted: true, reactions: const []));
    _edits.remove(messageId);
    _refreshQuotes(c, messageId);
    _emit(const ConversationsChanged());
  }

  @override
  Future<void> deleteForMe(ConversationId conv, List<MessageId> messageIds) async {
    final c = _conv(conv);
    for (final id in messageIds) {
      final before = c.messages.length;
      c.messages.removeWhere((m) => m.id == id);
      if (c.messages.length != before) {
        _emit(MessageRemoved(conv, id));
        _edits.remove(id);
        _refreshQuotes(c, id);
      }
    }
    _emit(const ConversationsChanged());
  }

  @override
  Future<void> clearHistory(ConversationId conv) async {
    final c = _conv(conv);
    final ids = c.messages.map((m) => m.id).toList();
    c.messages.clear();
    for (final id in ids) {
      _emit(MessageRemoved(conv, id));
    }
    _emit(const ConversationsChanged());
  }

  @override
  Future<void> react(ConversationId conv, MessageId messageId, String emoji,
      {bool remove = false}) async {
    final c = _conv(conv);
    final m = _find(c, messageId);
    if (m == null) throw const CoreError(CoreErrorKind.notFound, 'Message not found');
    _setReaction(c, m, me, emoji, remove: remove);
  }

  void _setReaction(_Conv c, MessageView m, AccountId who, String emoji, {bool remove = false}) {
    final out = <ReactionView>[];
    var found = false;
    for (final r in m.reactions) {
      if (r.emoji == emoji) {
        found = true;
        final by = r.by.where((a) => a != who).toList();
        if (!remove) by.add(who);
        if (by.isNotEmpty) out.add(ReactionView(emoji: emoji, by: by));
      } else {
        out.add(r);
      }
    }
    if (!found && !remove) out.add(ReactionView(emoji: emoji, by: [who]));
    _replace(c, m.copyWith(reactions: out));
  }

  @override
  Future<void> nudge(ConversationId conv) async {
    final c = _conv(conv);
    final m = _msg(c, me, const NudgeBody(), at: _now, status: MessageStatus.sent);
    _emit(MessageAdded(conv, m));
    _emit(const ConversationsChanged());
  }

  @override
  Future<void> setTyping(ConversationId conv, bool typing) async => lastTyping = typing;

  @override
  Future<void> markRead(ConversationId conv, MessageId upTo) async {
    final c = _conv(conv);
    final m = _find(c, upTo);
    if (m == null) return;
    final changed = m.sentAt > c.readUpTo || c.state.markedUnread;
    c.readUpTo = math.max(c.readUpTo, m.sentAt);
    c.state = c.state.copyWith(markedUnread: false);
    if (changed) _emit(const ConversationsChanged());
  }

  @override
  Future<void> setChatState(ConversationId conv, ChatState state) async {
    _conv(conv).state = state;
    _emit(const ConversationsChanged());
  }

  @override
  Future<List<SearchHit>> search(String query, {ConversationId? conv, int limit = 50}) async {
    final q = query.trim().toLowerCase();
    if (q.isEmpty) return [];
    final hits = <SearchHit>[];
    for (final c in _convs.values) {
      if (conv != null && c.id != conv) continue;
      for (final m in c.messages.reversed) {
        final t = m.text;
        if (t == null || m.deleted) continue;
        final i = t.toLowerCase().indexOf(q);
        if (i < 0) continue;
        final start = math.max(0, i - 30);
        final end = math.min(t.length, i + q.length + 50);
        hits.add(SearchHit(
          conv: c.id,
          messageId: m.id,
          sender: m.sender,
          sentAt: m.sentAt,
          snippet: '${start > 0 ? '…' : ''}${t.substring(start, end)}${end < t.length ? '…' : ''}',
        ));
      }
    }
    hits.sort((a, b) => b.sentAt.compareTo(a.sentAt));
    return hits.take(limit).toList();
  }

  @override
  Future<String> permalink(ConversationId conv, MessageId messageId) async =>
      'msv://m/${conv.hex}/${messageId.hex}';

  @override
  Future<(ConversationId, MessageId)?> resolvePermalink(String url) async {
    final m = RegExp(r'^msv://m/([0-9a-f]{32})/([0-9a-f]{32})$').firstMatch(url.trim());
    if (m == null) return null;
    final conv = Uuid.parse(m.group(1)!), msg = Uuid.parse(m.group(2)!);
    final c = _convs[conv];
    if (c == null || _find(c, msg) == null) return null;
    return (conv, msg);
  }

  // -------------------------------------------------------------------------
  // Groups
  // -------------------------------------------------------------------------

  @override
  Future<ConversationId> createGroup(String name, List<AccountId> members) async {
    if (name.trim().isEmpty) {
      throw const CoreError(CoreErrorKind.invalidInput, 'Give the group a name');
    }
    if (members.length > 99) {
      throw const CoreError(CoreErrorKind.invalidInput, 'Groups are limited to 100 people');
    }
    final c = _Conv(
      id: Uuid.random(),
      kind: ConversationKind.group,
      title: name.trim(),
      members: {me: GroupRole.admin, for (final m in members) m: GroupRole.member},
    );
    _convs[c.id] = c;
    for (final m in members) {
      _msg(c, me, SystemBody(MemberAdded(by: me, who: m)), at: _now);
    }
    c.readUpTo = _now;
    _emit(const ConversationsChanged());
    return c.id;
  }

  void _system(_Conv c, SystemEvent e) {
    final m = _msg(c, me, SystemBody(e), at: _now);
    c.readUpTo = m.sentAt;
    _emit(MessageAdded(c.id, m));
    _emit(const ConversationsChanged());
  }

  @override
  Future<void> addMembers(ConversationId conv, List<AccountId> members) async {
    final c = _conv(conv);
    _requireAdmin(c);
    for (final m in members) {
      if (c.members.containsKey(m)) continue;
      c.members[m] = GroupRole.member;
      _system(c, MemberAdded(by: me, who: m));
    }
  }

  @override
  Future<void> cancelGroupAdmission(ConversationId conv, String token) async {
    final c = _conv(conv);
    final admission = c.groupAdmission;
    if (admission?.token != token || admission?.state != GroupAdmissionState.waiting) {
      throw const CoreError(CoreErrorKind.notFound, 'Group admission is no longer waiting');
    }
    c.groupAdmission = null;
    _emit(const ConversationsChanged());
  }

  void simulateGroupAdmission(ConversationId conv, GroupAdmission? admission) {
    _conv(conv).groupAdmission = admission;
    _emit(const ConversationsChanged());
  }

  @override
  Future<void> removeMember(ConversationId conv, AccountId accountId) async {
    final c = _conv(conv);
    _requireAdmin(c);
    if (c.members.remove(accountId) != null) {
      _system(c, MemberRemoved(by: me, who: accountId));
    }
  }

  @override
  Future<void> leave(ConversationId conv) async {
    final c = _conv(conv);
    if (c.kind != ConversationKind.group) {
      throw const CoreError(CoreErrorKind.invalidInput, 'Only groups can be left');
    }
    _convs.remove(conv);
    _emit(const ConversationsChanged());
  }

  @override
  Future<void> renameGroup(ConversationId conv, String name) async {
    final c = _conv(conv);
    _requireAdmin(c);
    if (name.trim().isEmpty) {
      throw const CoreError(CoreErrorKind.invalidInput, 'Give the group a name');
    }
    c.title = name.trim();
    _system(c, Renamed(by: me, name: c.title));
  }

  @override
  Future<void> setGroupAvatar(ConversationId conv, Uint8List image) async {
    final c = _conv(conv);
    _requireAdmin(c);
    c.avatar = image;
    _emit(const ConversationsChanged());
  }

  @override
  Future<void> setAdmin(ConversationId conv, AccountId accountId, bool admin) async {
    final c = _conv(conv);
    _requireAdmin(c);
    if (!c.members.containsKey(accountId)) {
      throw const CoreError(CoreErrorKind.notFound, 'Not a member');
    }
    c.members[accountId] = admin ? GroupRole.admin : GroupRole.member;
    _emit(const ConversationsChanged());
  }

  @override
  Future<void> setDisappearing(ConversationId conv, int seconds) async {
    final c = _conv(conv);
    if (c.kind == ConversationKind.group) _requireAdmin(c);
    c.disappearAfterS = seconds;
    _system(c, DisappearingChanged(by: me, seconds: seconds));
  }

  @override
  Future<List<MemberView>> groupMembers(ConversationId conv) async {
    final c = _conv(conv);
    return [
      for (final e in c.members.entries)
        MemberView(
          accountId: e.key,
          role: e.value,
          devices: e.key == me
              ? _devices.map((d) => d.kind).toList()
              : [_contacts[e.key]?.presence.device ?? DeviceKind.phone],
          displayName: _nameOf(e.key),
        )
    ];
  }

  // -------------------------------------------------------------------------
  // Devices and verification
  // -------------------------------------------------------------------------

  @override
  Future<List<DeviceView>> devices() async => List.of(_devices);

  @override
  Future<void> revokeDevice(DeviceId deviceId) async {
    if (deviceId == _myDevice) {
      throw const CoreError(CoreErrorKind.invalidInput, "Can't revoke this device from itself");
    }
    _devices.removeWhere((d) => d.deviceId == deviceId);
  }

  String _linkQr() =>
      'msvlink:1:chat.example.org:${List.generate(24, (_) => _rng.nextInt(16).toRadixString(16)).join()}';

  void _runLink({required void Function() onDone}) {
    const stages = [
      'Connecting to the other device',
      'Verifying the session',
      'Transferring identity keys',
      'Joining your conversations',
    ];
    for (var i = 0; i < stages.length; i++) {
      _later(latency * (2 * i + 1), () => _emit(LinkProgress(stage: stages[i], done: false)));
    }
    _later(latency * (2 * stages.length + 1), () {
      onDone();
      _emit(const LinkProgress(stage: 'Linked', done: true));
    });
  }

  void _addLinkedDevice() {
    _devices.add(DeviceView(
        deviceId: Uuid.random(),
        kind: DeviceKind.phone,
        name: 'New phone',
        current: false,
        linkedAt: _now,
        lastActiveAt: _now));
  }

  void _becomeLinked() {
    _account ??= _accountFor('sven@example.org', 'Sven');
  }

  @override
  Future<LinkSession> linkNewDeviceShowQr(String serverUrl) async {
    _runLink(onDone: _becomeLinked);
    return LinkSession(qr: _linkQr());
  }

  @override
  Future<LinkSession> linkNewScan(String serverUrl, String qr) async {
    _checkLinkQr(qr);
    _runLink(onDone: _becomeLinked);
    return const LinkSession();
  }

  @override
  Future<LinkSession> linkExistingScan(String qr) async {
    _checkLinkQr(qr);
    if (_devices.length >= 5) {
      throw const CoreError(CoreErrorKind.forbidden, 'You already have 5 devices');
    }
    _runLink(onDone: _addLinkedDevice);
    return const LinkSession();
  }

  @override
  Future<LinkSession> linkExistingShowQr() async {
    _runLink(onDone: _addLinkedDevice);
    return LinkSession(qr: _linkQr());
  }

  void _checkLinkQr(String qr) {
    if (!qr.trim().startsWith('msvlink:')) {
      throw const CoreError(CoreErrorKind.invalidInput, "That isn't a device-link code");
    }
  }

  /// Debug/tests: finish a pending link immediately.
  void simulateLinkComplete({required bool newDevice}) {
    if (newDevice) {
      _becomeLinked();
    } else {
      _addLinkedDevice();
    }
    _emit(const LinkProgress(stage: 'Linked', done: true));
  }

  @override
  Future<SafetyNumber> safetyNumber(AccountId accountId) async {
    _contactOf(accountId);
    final a = [me.hex, accountId.hex]..sort();
    final seed = utf8.encode(a.join());
    var h = 0x811c9dc5;
    final digits = StringBuffer();
    var i = 0;
    while (digits.length < 60) {
      h ^= seed[i % seed.length] + i;
      h = (h * 0x01000193) & 0xffffffff;
      digits.write(h % 10);
      i++;
    }
    final d = digits.toString();
    return SafetyNumber(digits: d, qr: Uint8List.fromList(utf8.encode('msv-safety:1:$d')));
  }

  @override
  Future<void> markVerified(AccountId accountId, bool verified) async {
    _contacts[accountId] =
        _copyContact(_contactOf(accountId), verified: verified, keyChanged: verified ? false : null);
    _emit(const ContactsChanged());
  }

  // -------------------------------------------------------------------------
  // M4: Attachments, gallery, link previews, backups, recovery, deletion, push
  // -------------------------------------------------------------------------

  @override
  Future<MessageId> sendAttachment(ConversationId conv, SendAttachment attachment) async {
    final c = _conv(conv);
    final blobId = Uuid.random();
    final lower = attachment.fileName.toLowerCase();
    final dangerous = ['.exe', '.sh', '.apk', '.bat', '.cmd', '.msi', '.dmg', '.appimage']
        .any(lower.endsWith);
    final view = AttachmentView(
      blobId: blobId,
      mimeType: attachment.mimeType,
      size: attachment.data.length,
      fileName: attachment.fileName.split(RegExp(r'[/\\]')).last,
      thumbnail: attachment.thumbnail,
      width: attachment.width,
      height: attachment.height,
      kind: attachment.kind,
      durationMs: attachment.durationMs,
      waveform: attachment.waveform,
      caption: attachment.caption,
      dangerous: dangerous,
    );
    final m = _msg(
      c,
      me,
      AttachmentBody(view),
      at: _now,
      status: simulate ? MessageStatus.queued : MessageStatus.sent,
      replyTo: attachment.replyTo,
      urgent: attachment.urgent,
    );
    _attachments[m.id] = attachment.data;
    c.readUpTo = m.sentAt;
    if (c.state.archived) c.state = c.state.copyWith(archived: false);
    _emit(MessageAdded(conv, m));
    _emit(const ConversationsChanged());
    _progress(c, m.id);
    return m.id;
  }

  final _batchFiles = <(ConversationId, MessageId, int), Uint8List>{};

  @override
  Future<BatchSendResult> sendBatchAttachments(ConversationId conv, List<SendAttachment> files,
      {MessageId? replyTo, bool urgent = false, bool silent = false,
        void Function(int index, String stage, String? error)? onProgress}) async {
    final items = <BatchAttachment>[];
    final failures = <int, String>{};
    for (final (index, file) in files.indexed) {
      onProgress?.call(index, 'Uploading', null);
      if (file.data.isEmpty) {
        failures[index] = 'File is empty';
        onProgress?.call(index, 'Failed', failures[index]);
        continue;
      }
      items.add(BatchAttachment(index, AttachmentView(blobId: Uuid.random(),
        mimeType: file.mimeType, size: file.data.length, fileName: file.fileName,
        kind: file.kind, thumbnail: file.thumbnail)));
      onProgress?.call(index, 'Uploaded', null);
    }
    if (items.isEmpty) return BatchSendResult(null, failures);
    final id = _sendRichContent(conv, BatchAttachmentBody(items));
    for (final item in items) {
      _batchFiles[(conv, id, item.index)] = files[item.index].data;
    }
    return BatchSendResult(id, failures);
  }

  @override
  Future<Uint8List> downloadBatchAttachment(ConversationId conv, MessageId messageId, int index) async {
    final bytes = _batchFiles[(conv, messageId, index)];
    if (bytes == null || _find(_conv(conv), messageId)?.deleted != false) {
      throw const CoreError(CoreErrorKind.notFound, 'Attachment not found');
    }
    return bytes;
  }

  @override
  Future<Uint8List> downloadAttachment(ConversationId conv, MessageId messageId) async {
    final data = _attachments[messageId];
    if (data == null) {
      throw const CoreError(CoreErrorKind.notFound, 'Attachment not found');
    }
    return data;
  }

  @override
  Future<List<MessageView>> conversationMedia(ConversationId conv,
      {MediaFilter filter = MediaFilter.all, int limit = 100}) async {
    final c = _conv(conv);
    final out = <MessageView>[];
    for (final m in c.messages.reversed) {
      if (m.deleted) continue;
      final body = m.body;
      if (body is! AttachmentBody) continue;
      final k = body.attachment.kind;
      final keep = switch (filter) {
        MediaFilter.all => true,
        MediaFilter.media =>
          k == AttachmentKind.image || k == AttachmentKind.video || k == AttachmentKind.videoNote,
        MediaFilter.files => k == AttachmentKind.file,
        MediaFilter.voice => k == AttachmentKind.voiceNote,
      };
      if (keep) {
        out.add(m);
        if (out.length >= limit) break;
      }
    }
    return out;
  }

  @override
  Future<LinkPreviewView?> fetchLinkPreview(String url) async {
    final u = Uri.tryParse(url);
    if (u == null || (u.scheme != 'http' && u.scheme != 'https') || u.host.isEmpty) {
      return null;
    }
    return LinkPreviewView(
      url: url,
      title: u.host,
      description: 'Preview generated on sender device',
      siteName: u.host,
    );
  }

  @override
  Future<String> recoveryKey() async => _recoveryKey;

  @override
  Future<void> setRecoveryKey(String words) async {
    if (words.trim().split(RegExp(r'\s+')).length != 24) {
      throw const CoreError(CoreErrorKind.invalidInput, 'Recovery key must be 24 words');
    }
    _recoveryKey = words.trim();
  }

  @override
  Future<BackupInfo> createBackup() async => BackupInfo(createdAt: _now, size: 4096);

  @override
  Future<BackupInfo> exportBackupFile(String path) async => BackupInfo(createdAt: _now, size: 4096);

  @override
  Future<AccountSummary> restoreFromServer({
    required String serverUrl,
    required String email,
    required String password,
    required String recoveryKey,
    required DeviceKind deviceKind,
    required String deviceName,
  }) async {
    await setRecoveryKey(recoveryKey);
    _account = _accountFor(email, email.split('@').first);
    if (_convs.isEmpty) _seed();
    return _account!;
  }

  @override
  Future<AccountSummary> restoreFromFile({
    required String path,
    required String recoveryKey,
    required DeviceKind deviceKind,
    required String deviceName,
  }) async {
    await setRecoveryKey(recoveryKey);
    _account ??= _accountFor('restored@example.org', 'Restored');
    if (_convs.isEmpty) _seed();
    return _account!;
  }

  @override
  Future<AccountSummary> resetIdentity({
    required String serverUrl,
    required String email,
    required String password,
    required DeviceKind deviceKind,
    required String deviceName,
  }) async {
    _account = _accountFor(email, email.split('@').first);
    return _account!;
  }

  @override
  Future<void> deleteAccount(String password) async {
    if (password.isEmpty) {
      throw const CoreError(CoreErrorKind.forbidden, 'Password required');
    }
    await wipeLocalData();
  }

  @override
  Future<PushConfigInfo> setPushConfig(PushConfig config) async {
    _pushMode = config.mode;
    return PushConfigInfo(
      mode: _pushMode,
      vapidPublicKey: 'demo-vapid-public-key',
      endpointBase: '/v1/up/',
    );
  }

  @override
  Future<UpAppRegistration> registerUpApp(String appId, String token) async => UpAppRegistration(
        token: token,
        endpoint: '/v1/up/demo-$token',
        vapidPublicKey: 'demo-vapid-public-key',
      );

  @override
  Future<void> unregisterUpApp(String token) async {}

  // -------------------------------------------------------------------------
  // Simulation hooks (debug menu + tests)
  // -------------------------------------------------------------------------

  /// Deliver a text message from [from] into [conv].
  MessageView simulateIncomingMessage(ConversationId conv, AccountId from, String text,
      {bool urgent = false, List<Mention> mentions = const []}) {
    final c = _conv(conv);
    final m = _msg(c, from, TextBody(text), at: _now, urgent: urgent, mentions: mentions);
    _emit(MessageAdded(conv, m));
    _emit(const ConversationsChanged());
    final allowedUrgent = urgent && (_contacts[from]?.urgentAllowed ?? false);
    if (!c.state.muted && (!_busy || allowedUrgent)) {
      _emit(NotifyEvent(
        conv: conv,
        messageId: m.id,
        title: c.kind == ConversationKind.group
            ? '${_nameOf(from)} in ${c.title}'
            : _nameOf(from),
        body: text,
        urgent: allowedUrgent,
      ));
    }
    return m;
  }

  void simulateTyping(ConversationId conv, AccountId from, bool typing) =>
      _emit(TypingEvent(conv, from, typing));

  void simulateNudge(ConversationId conv, AccountId from) {
    if (!_settings.nudges) return;
    final c = _conv(conv);
    final m = _msg(c, from, const NudgeBody(), at: _now);
    _emit(MessageAdded(conv, m));
    _emit(NudgeEvent(conv, from));
    _emit(const ConversationsChanged());
  }

  void simulateReaction(ConversationId conv, MessageId msg, AccountId from, String emoji) {
    final c = _conv(conv);
    final m = _find(c, msg);
    if (m != null) _setReaction(c, m, from, emoji);
  }

  void simulatePresence(AccountId who, PresenceView presence) {
    final c = _contacts[who];
    if (c == null || c.state != ContactState.accepted) return;
    final wasActive = c.presence.overall == OverallPresence.active;
    final last = _lastActive[who] ?? 0;
    _contacts[who] = _copyContact(c, presence: presence);
    _emit(PresenceChanged(who, _visiblePresence(presence, c.state)));
    if (presence.overall == OverallPresence.active) {
      // Real rule: no active device for ≥ 15 min. The fake uses ≥ 15 s so
      // alerts are visible while exploring.
      if (!wasActive && c.activeAlerts && _now - last > 15 * 1000 && presence.device != null) {
        _emit(ActiveAlert(who, presence.device!));
      }
    } else if (wasActive) {
      _lastActive[who] = _now;
    }
  }

  AccountId simulateContactRequest(String email, String name) {
    final id = _contact(email, name, state: ContactState.incoming);
    _emit(const ContactsChanged());
    return id;
  }

  void simulateKeyChange(AccountId who) {
    final c = _contacts[who];
    if (c == null) return;
    _contacts[who] = _copyContact(c, keyChanged: true, verified: false);
    for (final conv in _convs.values) {
      if (conv.members.containsKey(who) && conv.kind == ConversationKind.dm) {
        final m = _msg(conv, me, SystemBody(KeyChanged(who: who)), at: _now);
        _emit(MessageAdded(conv.id, m));
      }
    }
    _emit(KeyChangedEvent(who));
    _emit(const ContactsChanged());
  }

  /// [conv] was read on another of our devices.
  void simulateReadElsewhere(ConversationId conv) {
    final c = _conv(conv);
    if (c.messages.isEmpty) return;
    c.readUpTo = c.messages.last.sentAt;
    c.state = c.state.copyWith(markedUnread: false);
    _emit(const ConversationsChanged());
    _emit(NotificationCleared(conv, c.messages.last.id));
  }

  /// Another device of the account removed this one: the "server" refuses it
  /// from now on.
  void simulateDeviceRevoked() {
    _revoked = true;
    _connected = false;
    _ambient?.cancel();
    _emit(const ConnectionEvent(ConnectionKind.offline));
    _emit(const DeviceRevoked());
  }

  /// The server's routing for a group change in [conv] didn't match it.
  void simulateIntegrityWarning(ConversationId conv) => _emit(IntegrityWarning(
      conv, 'routing for the commit lists members the commit does not have'));

  int _requests = 0;

  /// One random ambient event (presence, message, typing, nudge, request).
  void simulateRandom() {
    final accepted = _contacts.values.where((c) => c.state == ContactState.accepted).toList();
    if (accepted.isEmpty) return;
    final who = accepted[_rng.nextInt(accepted.length)];
    final roll = _rng.nextDouble();
    if (roll < 0.45) {
      final states = [
        const PresenceView(overall: OverallPresence.active, device: DeviceKind.desktop),
        const PresenceView(overall: OverallPresence.active, device: DeviceKind.phone),
        const PresenceView(overall: OverallPresence.idle, device: DeviceKind.phone),
        const PresenceView(overall: OverallPresence.idle, device: DeviceKind.desktop),
        PresenceView.offline,
      ];
      simulatePresence(who.accountId, states[_rng.nextInt(states.length)]);
    } else if (roll < 0.8) {
      final convs = _convs.values
          .where((c) => c.kind != ConversationKind.self && c.members.containsKey(who.accountId))
          .toList();
      if (convs.isEmpty) return;
      final c = convs[_rng.nextInt(convs.length)];
      _autoReply(c, who.accountId);
    } else if (roll < 0.9) {
      final convs = _convs.values
          .where((c) => c.kind == ConversationKind.dm && c.peer == who.accountId)
          .toList();
      if (convs.isNotEmpty) simulateNudge(convs.first.id, who.accountId);
    } else if (_requests < 2) {
      _requests++;
      const people = [('morgan@example.org', 'Morgan'), ('kim@example.org', 'Kim Lee')];
      final p = people[_requests - 1];
      simulateContactRequest(p.$1, p.$2);
    }
  }
}
