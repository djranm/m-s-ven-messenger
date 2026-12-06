// MsvCore over the Rust core (core/msv-bridge via flutter_rust_bridge).
//
// The generated bindings (lib/src/rust, imported as `rs`) mirror CORE_API v1.2
// with frb-friendly shapes: IDs are bytes, enums with data are a `kind` plus
// optional fields. This file converts them to and from the app's view models.
import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart'
    show ExternalLibrary, FrbException, PanicException;

import '../src/rust/api/msv.dart' as rs;
import '../src/rust/api/types.dart' as rs;
import '../src/rust/frb_generated.dart' show RustLib;
import '../l10n/l10n.dart';
import 'core_api.dart';

class RustCore implements MsvCore {
  RustCore._();

  /// Loads the native library (once per process) and opens the core on
  /// [dataDir] with the 32-byte SQLCipher [dbKey]. There is one core per
  /// process; opening the same directory again (hot restart) reuses it.
  ///
  /// [extraRootsDer] adds trusted CA certificates (DER) for self-hosted
  /// servers; [trustSystemRoots] keeps the Mozilla root set.
  static Future<RustCore> open({
    required String dataDir,
    required Uint8List dbKey,
    List<Uint8List> extraRootsDer = const [],
    bool trustSystemRoots = true,
    Duration? maintenanceInterval,
    Duration? reconnectBase,
    Duration? reconnectMax,
    ExternalLibrary? library,
  }) async {
    await ensureLoaded(library: library);
    await _guard(() => rs.open(
          dataDir: dataDir,
          dbKey: dbKey,
          config: rs.CoreConfig(
            extraRootsDer: extraRootsDer,
            noWebpkiRoots: !trustSystemRoots,
            maintenanceIntervalMs: maintenanceInterval?.inMilliseconds,
            reconnectBaseMs: reconnectBase?.inMilliseconds,
            reconnectMaxMs: reconnectMax?.inMilliseconds,
          ),
        ));
    return RustCore._();
  }

  /// Loads the native library (`libmsv_bridge.so`, `msv_bridge.dll`,
  /// `msv_bridge.framework`) unless already loaded.
  static Future<void> ensureLoaded({ExternalLibrary? library}) async {
    if (RustLib.instance.initialized) return;
    await RustLib.init(externalLibrary: library);
  }

  /// Stops the engine and closes the database.
  Future<void> close() async {
    await _events?.close();
    _events = null;
    await _guard(rs.close);
  }

  StreamController<CoreEvent>? _events;

  // -------------------------------------------------------------------------
  // Lifecycle
  // -------------------------------------------------------------------------

  @override
  Future<AccountSummary?> account() async {
    final a = await _guard(rs.account);
    return a == null ? null : _account(a);
  }

  @override
  Future<AccountSummary> register({
    required String serverUrl,
    required String inviteCode,
    required String email,
    required String password,
    required DeviceKind deviceKind,
    required String deviceName,
  }) async =>
      _account(await _guard(() => rs.register(
            serverUrl: serverUrl,
            inviteCode: inviteCode,
            email: email,
            password: password,
            deviceKind: _toDeviceKind(deviceKind),
            deviceName: deviceName,
          )));

  @override
  Future<void> connect() => _guard(rs.connect);

  @override
  Future<void> disconnect() => _guard(rs.disconnect);

  @override
  Future<void> wipeLocalData() => _guard(rs.wipeLocalData);

  /// Single subscriber (the app). The Rust stream is subscribed on the first
  /// call; later calls return the same stream.
  @override
  Stream<CoreEvent> events() {
    final existing = _events;
    if (existing != null) return existing.stream;
    final c = StreamController<CoreEvent>.broadcast();
    _events = c;
    rs.events().listen(
      (e) {
        final ev = _event(e);
        if (ev != null && !c.isClosed) c.add(ev);
      },
      onError: (Object e, StackTrace st) {
        if (!c.isClosed) c.addError(_mapError(e), st);
      },
    );
    return c.stream;
  }

  // -------------------------------------------------------------------------
  // Contacts and invites (M1)
  // -------------------------------------------------------------------------

  @override
  Future<List<ContactView>> contacts() async =>
      (await _guard(rs.contacts)).map(_contact).toList();

  @override
  Future<void> requestContact(String email) => _guard(() => rs.requestContact(email: email));

  @override
  Future<void> respondContact(AccountId accountId, {required bool accept}) =>
      _guard(() => rs.respondContact(accountId: accountId.bytes, accept: accept));

  @override
  Future<void> removeContact(AccountId accountId) =>
      _guard(() => rs.removeContact(accountId: accountId.bytes));

  @override
  Future<void> block(AccountId accountId) => _guard(() => rs.block(accountId: accountId.bytes));

  @override
  Future<void> unblock(AccountId accountId) =>
      _guard(() => rs.unblock(accountId: accountId.bytes));

  @override
  Future<InviteLink> createInvite() async {
    final i = await _guard(rs.createInvite);
    return InviteLink(url: i.url, expiresAt: i.expiresAt);
  }

  @override
  Future<void> redeemInvite(String url) => _guard(() => rs.redeemInvite(url: url));

  @override
  Future<void> setNickname(AccountId accountId, String? nickname) =>
      _guard(() => rs.setNickname(accountId: accountId.bytes, nickname: nickname));

  @override
  Future<void> setBuddyGroups(List<BuddyGroup> groups) => _guard(() => rs.setBuddyGroups(
        groups: [
          for (final g in groups)
            rs.BuddyGroup(
              id: g.id.bytes,
              name: g.name,
              members: [for (final m in g.members) m.bytes],
              position: g.position,
            ),
        ],
      ));

  @override
  Future<List<BuddyGroup>> buddyGroups() async => [
        for (final g in await _guard(rs.buddyGroups))
          BuddyGroup(
            id: Uuid(g.id),
            name: g.name,
            members: [for (final m in g.members) Uuid(m)],
            position: g.position,
          ),
      ];

  @override
  Future<void> setActiveAlerts(AccountId accountId, bool enabled) =>
      _guard(() => rs.setActiveAlerts(accountId: accountId.bytes, enabled: enabled));

  // -------------------------------------------------------------------------
  // Profile, presence, settings (M1, M3)
  // -------------------------------------------------------------------------

  @override
  Future<void> setProfile(ProfileInput profile) => _guard(() => rs.setProfile(
        profile: rs.ProfileInput(
          displayName: profile.displayName,
          avatar: profile.avatar,
          personalMessage: profile.personalMessage,
          awayMessage: profile.awayMessage,
        ),
      ));

  @override
  Future<ProfileView> myProfile() async => _profile(await _guard(rs.myProfile));

  @override
  Future<void> setPresence(PresenceState state) => _guard(() => rs.setPresence(
        state: switch (state) {
          PresenceState.active => rs.PresenceState.active,
          PresenceState.idle => rs.PresenceState.idle,
        },
      ));

  @override
  Future<void> setBusy(bool busy) => _guard(() => rs.setBusy(busy: busy));

  @override
  Future<bool> busy() => _guard(rs.busy);

  @override
  Future<void> setLastSeenSharing(bool enabled) =>
      _guard(() => rs.setLastSeenSharing(enabled: enabled));

  @override
  Future<bool> lastSeenSharing() => _guard(rs.lastSeenSharing);

  @override
  Future<Settings> settings() async {
    final s = await _guard(rs.settings);
    return Settings(
      readReceipts: s.readReceipts,
      typingIndicators: s.typingIndicators,
      nudges: s.nudges,
      sounds: s.sounds,
      discoverable: s.discoverable,
      linkPreviews: s.linkPreviews,
      autoDownloadUnmetered: s.autoDownloadUnmetered.toInt(),
      autoDownloadMetered: s.autoDownloadMetered.toInt(),
    );
  }

  @override
  Future<void> updateSettings(Settings settings) => _guard(() => rs.updateSettings(
        settings: rs.Settings(
          readReceipts: settings.readReceipts,
          typingIndicators: settings.typingIndicators,
          nudges: settings.nudges,
          sounds: settings.sounds,
          discoverable: settings.discoverable,
          linkPreviews: settings.linkPreviews,
          autoDownloadUnmetered: BigInt.from(settings.autoDownloadUnmetered),
          autoDownloadMetered: BigInt.from(settings.autoDownloadMetered),
        ),
      ));

  @override
  Future<void> changeEmail(String newEmail, String password) =>
      _guard(() => rs.changeEmail(newEmail: newEmail, password: password));

  @override
  Future<void> allowUrgent(AccountId accountId, bool allow) =>
      _guard(() => rs.allowUrgent(accountId: accountId.bytes, allow: allow));

  // -------------------------------------------------------------------------
  // Conversations and messages (M0–M3)
  // -------------------------------------------------------------------------

  @override
  Future<List<ConversationView>> conversations() async =>
      (await _guard(rs.conversations)).map(_conversation).toList();

  @override
  Future<List<ConversationView>> conversationsFiltered({bool includeArchived = false}) async =>
      (await _guard(() => rs.conversationsFiltered(includeArchived: includeArchived)))
          .map(_conversation)
          .toList();

  @override
  Future<ConversationId> noteToSelf() async => Uuid(await _guard(rs.noteToSelf));

  @override
  Future<List<EditView>> editHistory(ConversationId conv, MessageId messageId) async => [
        for (final e in await _guard(
            () => rs.editHistory(conv: conv.bytes, messageId: messageId.bytes)))
          EditView(body: e.body, markdown: e.markdown, editedAt: e.editedAt),
      ];

  @override
  Future<ConversationId> dmWith(AccountId accountId) async =>
      Uuid(await _guard(() => rs.dmWith(accountId: accountId.bytes)));

  @override
  Future<List<MessageView>> messages(ConversationId conv,
          {MessageId? before, int limit = 50}) async =>
      (await _guard(() => rs.messages(conv: conv.bytes, before: before?.bytes, limit: limit)))
          .map(_message)
          .toList();

  @override
  Future<(List<GuardianApproval>, Uuid?)> guardianApprovals({Uuid? afterId}) async {
    final page = await _guard(() => rs.guardianApprovals(afterId: afterId?.bytes));
    return ([for (final a in page.approvals) GuardianApproval(
      id: Uuid(a.id), supervisedAccountId: Uuid(a.supervisedAccountId),
      requesterAccountId: Uuid(a.requesterAccountId), kind: a.kind, state: a.state,
      contactAccountId: a.contactAccountId == null ? null : Uuid(a.contactAccountId!),
      groupId: a.groupId == null ? null : Uuid(a.groupId!),
      groupAccountIds: a.groupAccountIds.map(Uuid.new).toList(),
      addedAccountIds: a.addedAccountIds.map(Uuid.new).toList(), expiresAt: a.expiresAt,
    )], page.nextAfterId == null ? null : Uuid(page.nextAfterId!));
  }

  @override
  Future<void> decideGuardianApproval(Uuid approvalId, {required bool approve}) =>
      _guard(() => rs.decideGuardianApproval(approvalId: approvalId.bytes, approve: approve));

  @override
  Future<List<MessageId>> pinnedMessages(ConversationId conv) async =>
      (await _guard(() => rs.pinnedMessages(conv: conv.bytes))).map(Uuid.new).toList();

  @override
  Future<void> setMessagePinned(ConversationId conv, MessageId messageId, {required bool pinned}) =>
      _guard(() => rs.setMessagePinned(conv: conv.bytes, messageId: messageId.bytes, pinned: pinned));

  @override
  Future<MessageId> createSharedObject(ConversationId conv, String initJson) async =>
      Uuid(await _guard(() => rs.createSharedObject(conv: conv.bytes, initJson: initJson)));

  @override
  Future<void> editSharedObject(ConversationId conv, MessageId messageId, String editJson) =>
      _guard(() => rs.editSharedObject(conv: conv.bytes, messageId: messageId.bytes, editJson: editJson));

  @override
  Future<String?> sharedObject(ConversationId conv, MessageId messageId) =>
      _guard(() => rs.sharedObject(conv: conv.bytes, messageId: messageId.bytes));

  @override
  Future<List<String>> webxdcUpdates(ConversationId conv, MessageId attachment) =>
      _guard(() => rs.webxdcUpdates(conv: conv.bytes, attachment: attachment.bytes));

  @override
  Future<void> appendWebxdcUpdate(ConversationId conv, MessageId attachment, String payloadJson) =>
      _guard(() => rs.appendWebxdcUpdate(conv: conv.bytes, attachment: attachment.bytes, payloadJson: payloadJson));

  @override
  Future<Draft?> draft(ConversationId conv) async {
    final draft = await _guard(() => rs.draft(conv: conv.bytes));
    if (draft == null) return null;
    return Draft(draft.text,
        replyTo: draft.replyTo == null ? null : Uuid(draft.replyTo!),
        mentions: [for (final m in draft.mentions) _fromMention(draft.text, m)]);
  }

  @override
  Future<void> setDraft(ConversationId conv, Draft? draft) => _guard(() => rs.setDraft(
        conv: conv.bytes,
        draft: draft == null ? null : rs.Draft(text: draft.text, replyTo: draft.replyTo?.bytes,
          mentions: [for (final m in draft.mentions) _toMention(draft.text, m)]),
      ));

  @override
  Future<MessageId> forwardMessage(ConversationId source, MessageId messageId,
          ConversationId destination) async =>
      Uuid(await _guard(() => rs.forwardMessage(source: source.bytes,
          messageId: messageId.bytes, destination: destination.bytes)));

  @override
  Future<List<MessageReceipt>> messageReceipts(ConversationId conv, MessageId messageId) async => [
        for (final r in await _guard(() => rs.messageReceipts(conv: conv.bytes, messageId: messageId.bytes)))
          MessageReceipt(Uuid(r.accountId), read: r.read),
      ];

  @override
  Future<MessageId> sendViewOnce(ConversationId conv, Uint8List data) async =>
      Uuid(await _guard(() => rs.sendViewOnce(conv: conv.bytes, data: data)));

  @override
  Future<OpenedViewOnce> openViewOnce(ConversationId conv, MessageId messageId) async {
    final value = await _guard(() => rs.openViewOnce(conv: conv.bytes, messageId: messageId.bytes));
    return OpenedViewOnce(value.data, _fromAttachmentKind(value.kind), value.mimeType);
  }

  @override
  Future<MessageId> sendGiphyGif(ConversationId conv, String gifId) async =>
      Uuid(await _guard(() => rs.sendGiphyGif(conv: conv.bytes, gifId: gifId)));

  @override
  Future<MessageId> sendLocation(ConversationId conv, double latitude, double longitude,
          {Uuid? sessionId, int? expiresAt}) async =>
      Uuid(await _guard(() => rs.sendLocation(
          conv: conv.bytes,
          latitude: latitude,
          longitude: longitude,
          sessionId: sessionId?.bytes,
          expiresAt: expiresAt)));

  @override
  Future<MessageId> sendText(ConversationId conv, SendText msg) async =>
      Uuid(await _guard(() => rs.sendText(
            conv: conv.bytes,
            text: rs.SendText(
              body: msg.body,
              markdown: msg.markdown,
              replyTo: msg.replyTo?.bytes,
              mentions: [
                for (final m in msg.mentions) _toMention(msg.body, m),
              ],
              urgent: msg.urgent,
              silent: msg.silent,
              linkPreview: msg.linkPreview == null ? null : _toLinkPreview(msg.linkPreview!),
            ),
          )));

  @override
  Future<void> edit(ConversationId conv, MessageId messageId, String newBody) =>
      _guard(() => rs.edit(conv: conv.bytes, messageId: messageId.bytes, newBody: newBody));

  @override
  Future<void> deleteForEveryone(ConversationId conv, MessageId messageId) =>
      _guard(() => rs.deleteForEveryone(conv: conv.bytes, messageId: messageId.bytes));

  @override
  Future<void> deleteForMe(ConversationId conv, List<MessageId> messageIds) => _guard(
      () => rs.deleteForMe(conv: conv.bytes, messageIds: [for (final m in messageIds) m.bytes]));

  @override
  Future<void> clearHistory(ConversationId conv) => _guard(() => rs.clearHistory(conv: conv.bytes));

  @override
  Future<void> react(ConversationId conv, MessageId messageId, String emoji,
          {bool remove = false}) =>
      _guard(() => rs.react(
          conv: conv.bytes, messageId: messageId.bytes, emoji: emoji, remove: remove));

  @override
  Future<void> nudge(ConversationId conv) => _guard(() => rs.nudge(conv: conv.bytes));

  @override
  Future<void> setTyping(ConversationId conv, bool typing) =>
      _guard(() => rs.setTyping(conv: conv.bytes, typing: typing));

  @override
  Future<void> markRead(ConversationId conv, MessageId upTo) =>
      _guard(() => rs.markRead(conv: conv.bytes, upTo: upTo.bytes));

  @override
  Future<void> setChatState(ConversationId conv, ChatState state) => _guard(() => rs.setChatState(
        conv: conv.bytes,
        state: rs.ChatState(
          archived: state.archived,
          pinned: state.pinned,
          markedUnread: state.markedUnread,
          muted: state.muted,
        ),
      ));

  @override
  Future<List<SearchHit>> search(String query, {ConversationId? conv, int limit = 50}) async => [
        for (final h in await _guard(() => rs.search(query: query, conv: conv?.bytes, limit: limit)))
          SearchHit(
            conv: Uuid(h.conv),
            messageId: Uuid(h.messageId),
            sender: Uuid(h.sender),
            sentAt: h.sentAt,
            snippet: h.snippet,
          ),
      ];

  @override
  Future<String> permalink(ConversationId conv, MessageId messageId) =>
      _guard(() => rs.permalink(conv: conv.bytes, messageId: messageId.bytes));

  @override
  Future<(ConversationId, MessageId)?> resolvePermalink(String url) async {
    final t = await _guard(() => rs.resolvePermalink(url: url));
    return t == null ? null : (Uuid(t.conv), Uuid(t.messageId));
  }

  @override
  Future<List<MessageView>> messagesAround(ConversationId conv,
          {MessageId? messageId, int? atTime, int limit = 50}) async =>
      (await _guard(() => rs.messagesAround(
                conv: conv.bytes,
                anchor: rs.Anchor(messageId: messageId?.bytes, atTime: atTime),
                limit: limit,
              )))
          .map(_message)
          .toList();

  @override
  Future<void> retry(ConversationId conv, MessageId messageId) =>
      _guard(() => rs.retryMessage(conv: conv.bytes, messageId: messageId.bytes));

  // -------------------------------------------------------------------------
  // Groups (M2)
  // -------------------------------------------------------------------------

  @override
  Future<ConversationId> createGroup(String name, List<AccountId> members) async =>
      Uuid(await _guard(
          () => rs.createGroup(name: name, members: [for (final m in members) m.bytes])));

  @override
  Future<void> addMembers(ConversationId conv, List<AccountId> members) => _guard(
      () => rs.addMembers(conv: conv.bytes, members: [for (final m in members) m.bytes]));

  @override
  Future<void> cancelGroupAdmission(ConversationId conv, String token) =>
      _guard(() => rs.cancelGroupAdmission(conv: conv.bytes, token: token));

  @override
  Future<void> removeMember(ConversationId conv, AccountId accountId) =>
      _guard(() => rs.removeMember(conv: conv.bytes, accountId: accountId.bytes));

  @override
  Future<void> leave(ConversationId conv) => _guard(() => rs.leave(conv: conv.bytes));

  @override
  Future<void> renameGroup(ConversationId conv, String name) =>
      _guard(() => rs.renameGroup(conv: conv.bytes, name: name));

  @override
  Future<void> setGroupAvatar(ConversationId conv, Uint8List image) =>
      _guard(() => rs.setGroupAvatar(conv: conv.bytes, image: image));

  @override
  Future<void> setAdmin(ConversationId conv, AccountId accountId, bool admin) =>
      _guard(() => rs.setAdmin(conv: conv.bytes, accountId: accountId.bytes, admin: admin));

  @override
  Future<void> setDisappearing(ConversationId conv, int seconds) =>
      _guard(() => rs.setDisappearing(conv: conv.bytes, seconds: seconds));

  @override
  Future<List<MemberView>> groupMembers(ConversationId conv) async => [
        for (final m in await _guard(() => rs.groupMembers(conv: conv.bytes)))
          MemberView(
            accountId: Uuid(m.accountId),
            role: _role(m.role),
            devices: m.devices.map(_deviceKind).toList(),
            displayName: m.displayName,
          ),
      ];

  // -------------------------------------------------------------------------
  // Devices and verification (M2)
  // -------------------------------------------------------------------------

  @override
  Future<List<DeviceView>> devices() async => [
        for (final d in await _guard(rs.devices))
          DeviceView(
            deviceId: Uuid(d.deviceId),
            kind: _deviceKind(d.kind),
            name: d.name.isEmpty ? _deviceKindName(d.kind) : d.name,
            current: d.current,
            linkedAt: d.linkedAt,
            lastActiveAt: d.lastActiveAt,
          ),
      ];

  @override
  Future<void> revokeDevice(DeviceId deviceId) =>
      _guard(() => rs.revokeDevice(deviceId: deviceId.bytes));

  @override
  Future<LinkSession> linkNewDeviceShowQr(String serverUrl) async =>
      LinkSession(qr: (await _guard(() => rs.linkNewDeviceShowQr(serverUrl: serverUrl))).qr);

  @override
  Future<LinkSession> linkExistingScan(String qr) async =>
      LinkSession(qr: (await _guard(() => rs.linkExistingScan(qr: qr))).qr);

  @override
  Future<LinkSession> linkExistingShowQr() async =>
      LinkSession(qr: (await _guard(rs.linkExistingShowQr)).qr);

  @override
  Future<LinkSession> linkNewScan(String serverUrl, String qr) async =>
      LinkSession(qr: (await _guard(() => rs.linkNewScan(serverUrl: serverUrl, qr: qr))).qr);

  @override
  Future<SafetyNumber> safetyNumber(AccountId accountId) async {
    final s = await _guard(() => rs.safetyNumber(accountId: accountId.bytes));
    return SafetyNumber(digits: s.digits, qr: s.qr);
  }

  @override
  Future<void> markVerified(AccountId accountId, bool verified) =>
      _guard(() => rs.markVerified(accountId: accountId.bytes, verified: verified));

  // -------------------------------------------------------------------------
  // M4: Attachments, gallery, link previews, backups, recovery, deletion, push
  // -------------------------------------------------------------------------

  @override
  Future<MessageId> sendAttachment(ConversationId conv, SendAttachment attachment) async =>
      Uuid(await _guard(() => rs.sendAttachment(
            conv: conv.bytes,
            attachment: _toAttachment(attachment),
          )));

  @override
  Future<BatchSendResult> sendBatchAttachments(ConversationId conv, List<SendAttachment> files,
      {MessageId? replyTo, bool urgent = false, bool silent = false,
        void Function(int index, String stage, String? error)? onProgress}) => _guard(() async {
    await for (final update in rs.sendBatchAttachments(conv: conv.bytes,
        files: files.map(_toAttachment).toList(), replyTo: replyTo?.bytes,
        urgent: urgent, silent: silent)) {
      if (update.result case final result?) {
        return BatchSendResult(result.messageId == null ? null : Uuid(result.messageId!),
            {for (final f in result.failures) f.index: f.error});
      }
      onProgress?.call(update.index, update.stage, update.error);
    }
    throw const CoreError(CoreErrorKind.invalidInput, 'Upload did not complete');
  });

  @override
  Future<Uint8List> downloadBatchAttachment(ConversationId conv, MessageId messageId, int index) =>
      _guard(() => rs.downloadBatchAttachment(conv: conv.bytes, messageId: messageId.bytes, index: index));

  @override
  Future<Uint8List> downloadAttachment(ConversationId conv, MessageId messageId) =>
      _guard(() => rs.downloadAttachment(conv: conv.bytes, messageId: messageId.bytes));

  @override
  Future<List<MessageView>> conversationMedia(ConversationId conv,
          {MediaFilter filter = MediaFilter.all, int limit = 100}) async =>
      (await _guard(() => rs.conversationMedia(
            conv: conv.bytes,
            filter: _toMediaFilter(filter),
            limit: limit,
          )))
          .map(_message)
          .toList();

  @override
  Future<LinkPreviewView?> fetchLinkPreview(String url) async {
    final p = await _guard(() => rs.fetchLinkPreview(url: url));
    return p == null ? null : _fromLinkPreview(p);
  }

  @override
  Future<String> recoveryKey() => _guard(rs.recoveryKey);

  @override
  Future<void> setRecoveryKey(String words) => _guard(() => rs.setRecoveryKey(words: words));

  @override
  Future<BackupInfo> createBackup() async {
    final b = await _guard(rs.createBackup);
    return BackupInfo(createdAt: b.createdAt, size: b.size.toInt());
  }

  @override
  Future<BackupInfo> exportBackupFile(String path) async {
    final b = await _guard(() => rs.exportBackupFile(path: path));
    return BackupInfo(createdAt: b.createdAt, size: b.size.toInt());
  }

  @override
  Future<AccountSummary> restoreFromServer({
    required String serverUrl,
    required String email,
    required String password,
    required String recoveryKey,
    required DeviceKind deviceKind,
    required String deviceName,
  }) async =>
      _account(await _guard(() => rs.restoreFromServer(
            serverUrl: serverUrl,
            email: email,
            password: password,
            recoveryKey: recoveryKey,
            deviceKind: _toDeviceKind(deviceKind),
            deviceName: deviceName,
          )));

  @override
  Future<AccountSummary> restoreFromFile({
    required String path,
    required String recoveryKey,
    required DeviceKind deviceKind,
    required String deviceName,
  }) async =>
      _account(await _guard(() => rs.restoreFromFile(
            path: path,
            recoveryKey: recoveryKey,
            deviceKind: _toDeviceKind(deviceKind),
            deviceName: deviceName,
          )));

  @override
  Future<AccountSummary> resetIdentity({
    required String serverUrl,
    required String email,
    required String password,
    required DeviceKind deviceKind,
    required String deviceName,
  }) async =>
      _account(await _guard(() => rs.resetIdentity(
            serverUrl: serverUrl,
            email: email,
            password: password,
            deviceKind: _toDeviceKind(deviceKind),
            deviceName: deviceName,
          )));

  @override
  Future<void> deleteAccount(String password) =>
      _guard(() => rs.deleteAccount(password: password));

  @override
  Future<PushConfigInfo> setPushConfig(PushConfig config) async {
    final info = await _guard(() => rs.setPushConfig(
          config: rs.PushConfig(
            mode: _toPushMode(config.mode),
            endpoint: config.endpoint,
            p256Dh: config.p256dh ?? Uint8List(0),
            auth: config.auth ?? Uint8List(0),
          ),
        ));
    return PushConfigInfo(
      mode: _fromPushMode(info.mode),
      vapidPublicKey: info.vapidPublicKey,
      endpointBase: info.endpointBase,
    );
  }

  @override
  Future<UpAppRegistration> registerUpApp(String appId, String token) async {
    final r = await _guard(() => rs.registerUpApp(appId: appId, token: token));
    return UpAppRegistration(
      token: r.token,
      endpoint: r.endpoint,
      vapidPublicKey: r.vapidPublicKey,
    );
  }

  @override
  Future<void> unregisterUpApp(String token) => _guard(() => rs.unregisterUpApp(token: token));
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Runs a bridge call, rethrowing bridge errors as the app's [CoreError].
Future<T> _guard<T>(Future<T> Function() call) async {
  try {
    return await call();
  } on FrbException catch (e) {
    throw _mapError(e);
  }
}

Object _mapError(Object e) => switch (e) {
      rs.CoreError() => CoreError(
          switch (e.kind) {
            rs.CoreErrorKind.network => CoreErrorKind.network,
            rs.CoreErrorKind.server => CoreErrorKind.server,
            rs.CoreErrorKind.notFound => CoreErrorKind.notFound,
            rs.CoreErrorKind.forbidden => CoreErrorKind.forbidden,
            rs.CoreErrorKind.rateLimited => CoreErrorKind.rateLimited,
            rs.CoreErrorKind.invalidInput => CoreErrorKind.invalidInput,
            rs.CoreErrorKind.crypto => CoreErrorKind.crypto,
            rs.CoreErrorKind.storage => CoreErrorKind.storage,
            rs.CoreErrorKind.unimplemented => CoreErrorKind.unimplemented,
            rs.CoreErrorKind.deviceRevoked => CoreErrorKind.deviceRevoked,
            rs.CoreErrorKind.notOpen => CoreErrorKind.storage,
          },
          e.message,
          serverCode: e.serverCode,
          retryAfterMs: e.retryAfterMs,
          milestone: e.milestone,
        ),
      PanicException(:final message) =>
        CoreError(CoreErrorKind.storage, 'Internal error in msv-core: $message'),
      _ => e,
    };

// ---------------------------------------------------------------------------
// Conversions (bridge -> app)
// ---------------------------------------------------------------------------

DeviceKind _deviceKind(rs.DeviceKind k) => switch (k) {
      rs.DeviceKind.desktop => DeviceKind.desktop,
      rs.DeviceKind.phone => DeviceKind.phone,
      rs.DeviceKind.bot => DeviceKind.bot,
    };

rs.DeviceKind _toDeviceKind(DeviceKind k) => switch (k) {
      DeviceKind.desktop => rs.DeviceKind.desktop,
      DeviceKind.phone => rs.DeviceKind.phone,
      DeviceKind.bot => rs.DeviceKind.bot,
    };

/// Shown for a device that has no name.
String _deviceKindName(rs.DeviceKind k) => switch (k) {
      rs.DeviceKind.desktop => platformL10n().deviceKindDesktop,
      rs.DeviceKind.phone => platformL10n().deviceKindPhone,
      rs.DeviceKind.bot => platformL10n().deviceKindBot,
    };

GroupRole _role(rs.Role r) => switch (r) {
      rs.Role.admin => GroupRole.admin,
      rs.Role.member => GroupRole.member,
    };

AccountSummary _account(rs.AccountSummary a) => AccountSummary(
      accountId: Uuid(a.accountId),
      email: a.email,
      deviceId: Uuid(a.deviceId),
      deviceKind: _deviceKind(a.deviceKind),
      displayName: a.displayName,
    );

ProfileView _profile(rs.ProfileView p) => ProfileView(
      displayName: p.displayName,
      avatar: p.avatar,
      personalMessage: p.personalMessage,
      awayMessage: p.awayMessage,
    );

PresenceView _presence(rs.PresenceView p) => PresenceView(
      overall: switch (p.overall) {
        rs.PresenceState.active => OverallPresence.active,
        rs.PresenceState.idle => OverallPresence.idle,
        rs.PresenceState.offline => OverallPresence.offline,
      },
      device: p.device == null ? null : _deviceKind(p.device!),
      busy: p.busy,
      lastSeen: switch (p.lastSeen) {
        rs.LastSeen.today => LastSeen.today,
        rs.LastSeen.thisWeek => LastSeen.thisWeek,
        null => null,
      },
    );

ContactView _contact(rs.ContactView c) => ContactView(
      accountId: Uuid(c.accountId),
      email: c.email,
      state: switch (c.state) {
        rs.ContactState.incoming => ContactState.incoming,
        rs.ContactState.outgoing => ContactState.outgoing,
        rs.ContactState.accepted => ContactState.accepted,
        rs.ContactState.blocked => ContactState.blocked,
      },
      nickname: c.nickname,
      profile: c.profile == null ? null : _profile(c.profile!),
      presence: _presence(c.presence),
      verified: c.verified,
      keyChanged: c.keyChanged,
      activeAlerts: c.activeAlerts,
      urgentAllowed: c.urgentAllowed,
    );

ConversationView _conversation(rs.ConversationView c) => ConversationView(
      id: Uuid(c.id),
      kind: switch (c.kind) {
        rs.ConversationKind.dm => ConversationKind.dm,
        rs.ConversationKind.group => ConversationKind.group,
        rs.ConversationKind.selfGroup => ConversationKind.self,
      },
      title: c.title,
      avatar: c.avatar,
      unread: c.unread,
      lastMessage: c.lastMessage == null ? null : _message(c.lastMessage!),
      state: ChatState(
        archived: c.state.archived,
        pinned: c.state.pinned,
        markedUnread: c.state.markedUnread,
        muted: c.state.muted,
      ),
      disappearAfterS: c.disappearAfterS,
      members: c.members,
      myRole: _role(c.myRole),
      peer: c.peer == null ? null : Uuid(c.peer!),
      groupAdmission: switch (c.groupAdmission) {
        final a? => GroupAdmission(
            token: a.token,
            state: switch (a.state) {
              rs.GroupAdmissionState.waiting => GroupAdmissionState.waiting,
              rs.GroupAdmissionState.checking => GroupAdmissionState.checking,
              rs.GroupAdmissionState.denied => GroupAdmissionState.denied,
              rs.GroupAdmissionState.expired => GroupAdmissionState.expired,
              rs.GroupAdmissionState.failed => GroupAdmissionState.failed,
            },
          ),
        null => null,
      },
    );

MessageStatus _status(rs.MessageStatus s) => switch (s) {
      rs.MessageStatus.queued => MessageStatus.queued,
      rs.MessageStatus.sent => MessageStatus.sent,
      rs.MessageStatus.delivered => MessageStatus.delivered,
      rs.MessageStatus.read => MessageStatus.read,
      rs.MessageStatus.failed => MessageStatus.failed,
    };

rs.AttachmentKind _toAttachmentKind(AttachmentKind k) => switch (k) {
      AttachmentKind.file => rs.AttachmentKind.file,
      AttachmentKind.image => rs.AttachmentKind.image,
      AttachmentKind.voiceNote => rs.AttachmentKind.voiceNote,
      AttachmentKind.videoNote => rs.AttachmentKind.videoNote,
      AttachmentKind.video => rs.AttachmentKind.video,
    };

AttachmentKind _fromAttachmentKind(rs.AttachmentKind k) => switch (k) {
      rs.AttachmentKind.file => AttachmentKind.file,
      rs.AttachmentKind.image => AttachmentKind.image,
      rs.AttachmentKind.voiceNote => AttachmentKind.voiceNote,
      rs.AttachmentKind.videoNote => AttachmentKind.videoNote,
      rs.AttachmentKind.video => AttachmentKind.video,
    };

rs.MediaFilter _toMediaFilter(MediaFilter f) => switch (f) {
      MediaFilter.all => rs.MediaFilter.all,
      MediaFilter.media => rs.MediaFilter.media,
      MediaFilter.files => rs.MediaFilter.files,
      MediaFilter.voice => rs.MediaFilter.voice,
    };

rs.PushMode _toPushMode(PushMode m) => switch (m) {
      PushMode.none => rs.PushMode.none,
      PushMode.builtIn => rs.PushMode.builtIn,
      PushMode.external => rs.PushMode.external_,
    };

PushMode _fromPushMode(rs.PushMode m) => switch (m) {
      rs.PushMode.none => PushMode.none,
      rs.PushMode.builtIn => PushMode.builtIn,
      rs.PushMode.external_ => PushMode.external,
    };

rs.LinkPreviewView _toLinkPreview(LinkPreviewView lp) => rs.LinkPreviewView(
      url: lp.url,
      title: lp.title,
      description: lp.description,
      siteName: lp.siteName,
      thumbnail: lp.thumbnail,
    );

LinkPreviewView _fromLinkPreview(rs.LinkPreviewView lp) => LinkPreviewView(
      url: lp.url,
      title: lp.title,
      description: lp.description,
      siteName: lp.siteName,
      thumbnail: lp.thumbnail,
    );

rs.SendAttachment _toAttachment(SendAttachment a) => rs.SendAttachment(
    kind: _toAttachmentKind(a.kind), fileName: a.fileName, mimeType: a.mimeType, data: a.data,
    thumbnail: a.thumbnail, width: a.width, height: a.height, durationMs: a.durationMs,
    waveform: Uint8List.fromList(a.waveform), caption: a.caption, replyTo: a.replyTo?.bytes,
    urgent: a.urgent, silent: a.silent);

AttachmentView _attachment(rs.AttachmentView a) => AttachmentView(
    blobId: Uuid(a.blobId), mimeType: a.mimeType, size: a.size.toInt(), fileName: a.fileName,
    thumbnail: a.thumbnail, width: a.width, height: a.height, kind: _fromAttachmentKind(a.kind),
    durationMs: a.durationMs, waveform: a.waveform, caption: a.caption, dangerous: a.dangerous);

MessageBody _body(rs.MessageBody b) => switch (b.kind) {
      rs.MessageBodyKind.text => TextBody(
          b.text,
          markdown: b.markdown,
          linkPreview: b.linkPreview == null ? null : _fromLinkPreview(b.linkPreview!),
        ),
      rs.MessageBodyKind.attachment when b.attachment != null => AttachmentBody(_attachment(b.attachment!)),
      rs.MessageBodyKind.batchAttachments => BatchAttachmentBody([
        for (final file in b.batchAttachments) BatchAttachment(file.index, _attachment(file.attachment)),
      ]),
      rs.MessageBodyKind.viewOnce when b.viewOnceKind != null =>
          ViewOnceBody(_fromAttachmentKind(b.viewOnceKind!), available: b.viewOnceAvailable),
      rs.MessageBodyKind.giphyGif when b.gifId != null => GiphyGifBody(b.gifId!),
      rs.MessageBodyKind.location when b.location != null => LocationBody(
          b.location!.latitudeE7 / 1e7,
          b.location!.longitudeE7 / 1e7,
          sessionId: b.location!.sessionId == null ? null : Uuid(b.location!.sessionId!),
          expiresAt: b.location!.expiresAt,
        ),
      rs.MessageBodyKind.sharedObject => const SharedObjectBody(),
      rs.MessageBodyKind.nudge => const NudgeBody(),
      rs.MessageBodyKind.system => switch (_system(b.system)) {
          final e? => SystemBody(e),
          null => const UnsupportedBody(),
        },
      _ => const UnsupportedBody(),
    };

SystemEvent? _system(rs.SystemEvent? e) {
  if (e == null) return null;
  final by = e.by == null ? null : Uuid(e.by!);
  final who = e.who == null ? null : Uuid(e.who!);
  return switch (e.kind) {
    rs.SystemEventKind.memberAdded when by != null && who != null =>
      MemberAdded(by: by, who: who),
    rs.SystemEventKind.memberRemoved when by != null && who != null =>
      MemberRemoved(by: by, who: who),
    rs.SystemEventKind.memberLeft when who != null => MemberLeft(who: who),
    rs.SystemEventKind.renamed when by != null => Renamed(by: by, name: e.name ?? ''),
    rs.SystemEventKind.deviceAdded when who != null && e.deviceKind != null =>
      DeviceAdded(who: who, kind: _deviceKind(e.deviceKind!)),
    rs.SystemEventKind.keyChanged when who != null => KeyChanged(who: who),
    rs.SystemEventKind.disappearingChanged when by != null =>
      DisappearingChanged(by: by, seconds: e.seconds ?? 0),
    rs.SystemEventKind.adminChanged when by != null && who != null =>
      AdminChanged(by: by, who: who, admin: e.admin ?? false),
    rs.SystemEventKind.avatarChanged when by != null => AvatarChanged(by: by),
    _ => null,
  };
}

MessageView _message(rs.MessageView m) {
  final text = m.body.kind == rs.MessageBodyKind.text ? m.body.text : '';
  return MessageView(
    id: Uuid(m.id),
    conv: Uuid(m.conv),
    sender: Uuid(m.sender),
    sentAt: m.sentAt,
    receivedAt: m.receivedAt,
    body: _body(m.body),
    status: _status(m.status),
    edited: m.edited,
    deleted: m.deleted,
    replyTo: m.replyTo == null
        ? null
        : QuotedView(
            messageId: Uuid(m.replyTo!.messageId),
            sender: Uuid(m.replyTo!.sender),
            snippet: m.replyTo!.snippet,
            deleted: m.replyTo!.deleted,
            unavailable: m.replyTo!.unavailable,
          ),
    reactions: [
      for (final r in m.reactions)
        ReactionView(emoji: r.emoji, by: [for (final a in r.by) Uuid(a)]),
    ],
    mentions: [for (final x in m.mentions) _fromMention(text, x)],
    urgent: m.urgent,
    expiresAt: m.expiresAt,
  );
}

// Mentions: the core counts UTF-8 bytes, the app UTF-16 code units.

int _utf8Offset(String s, int utf16) =>
    utf8.encode(s.substring(0, utf16.clamp(0, s.length))).length;

int _utf16Offset(String s, int utf8Bytes) {
  final bytes = utf8.encode(s);
  final n = utf8Bytes.clamp(0, bytes.length);
  return utf8.decode(bytes.sublist(0, n), allowMalformed: true).length;
}

rs.Mention _toMention(String body, Mention m) {
  final start = _utf8Offset(body, m.start);
  return rs.Mention(
    accountId: m.accountId.bytes,
    start: start,
    length: _utf8Offset(body, m.start + m.length) - start,
  );
}

Mention _fromMention(String body, rs.Mention m) {
  final start = _utf16Offset(body, m.start);
  return Mention(
    accountId: Uuid(m.accountId),
    start: start,
    length: _utf16Offset(body, m.start + m.length) - start,
  );
}

// Events

CoreEvent? _event(rs.CoreEvent e) {
  Uuid? id(Uint8List? b) => b == null ? null : Uuid(b);
  final conv = id(e.conv);
  final account = id(e.accountId);
  final message = e.message == null ? null : _message(e.message!);
  final messageId = id(e.messageId);
  return switch (e.kind) {
    rs.CoreEventKind.connection => ConnectionEvent(
        switch (e.connection) {
          rs.ConnectionState.online => ConnectionKind.online,
          rs.ConnectionState.offline => ConnectionKind.offline,
          rs.ConnectionState.connecting || null => ConnectionKind.connecting,
        },
        retryInMs: e.retryInMs,
      ),
    rs.CoreEventKind.contactsChanged => const ContactsChanged(),
    rs.CoreEventKind.presenceChanged when account != null && e.presence != null =>
      PresenceChanged(account, _presence(e.presence!)),
    rs.CoreEventKind.activeAlert when account != null && e.device != null =>
      ActiveAlert(account, _deviceKind(e.device!)),
    rs.CoreEventKind.conversationsChanged => const ConversationsChanged(),
    rs.CoreEventKind.messageAdded when conv != null && message != null =>
      MessageAdded(conv, message),
    rs.CoreEventKind.messageUpdated when conv != null && message != null =>
      MessageUpdated(conv, message),
    rs.CoreEventKind.messageRemoved when conv != null && messageId != null =>
      MessageRemoved(conv, messageId),
    rs.CoreEventKind.typing when conv != null && account != null =>
      TypingEvent(conv, account, e.flag),
    rs.CoreEventKind.nudge when conv != null && account != null => NudgeEvent(conv, account),
    rs.CoreEventKind.notify when conv != null && messageId != null => NotifyEvent(
        conv: conv,
        messageId: messageId,
        title: e.title ?? '',
        body: e.body ?? '',
        urgent: e.flag,
      ),
    rs.CoreEventKind.keyChanged when account != null => KeyChangedEvent(account),
    rs.CoreEventKind.linkProgress =>
      LinkProgress(stage: e.stage ?? '', done: e.flag, error: e.error),
    rs.CoreEventKind.notificationCleared when conv != null && messageId != null =>
      NotificationCleared(conv, messageId),
    rs.CoreEventKind.deviceRevoked => const DeviceRevoked(),
    rs.CoreEventKind.integrityWarning when conv != null =>
      IntegrityWarning(conv, e.detail ?? ''),
    rs.CoreEventKind.pushWake => PushWakeEvent(e.detail ?? '', e.payload ?? Uint8List(0)),
    rs.CoreEventKind.accountDeleted => const AccountDeletedEvent(),
    _ => null,
  };
}
