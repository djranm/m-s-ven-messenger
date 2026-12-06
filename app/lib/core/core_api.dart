// Dart mirror of docs/CORE_API.md (msv-core v1.1, M0–M3).
//
// The UI is written against this abstraction. `RustCore` (rust_core.dart)
// implements it over the Rust core via flutter_rust_bridge; `FakeCore` is the
// in-memory demo/test implementation. Names follow the doc with Dart
// camelCase. `// GAP:` marks what was missing from CORE_API.md v1 (merged into
// v1.1).
import 'dart:math' as math;

import 'package:flutter/foundation.dart';

// ---------------------------------------------------------------------------
// IDs
// ---------------------------------------------------------------------------

/// A 16-byte UUID. The core passes `Uint8List`; the app wraps it so IDs have
/// value equality and can be map keys.
@immutable
class Uuid {
  Uuid(Uint8List bytes) : bytes = Uint8List.fromList(bytes) {
    if (bytes.length != 16) {
      throw ArgumentError.value(bytes.length, 'bytes', 'UUID must be 16 bytes');
    }
  }

  static final math.Random _rng = math.Random();

  /// Random v4 UUID (used by fakes and tests).
  factory Uuid.random() {
    final b = Uint8List(16);
    for (var i = 0; i < 16; i++) {
      b[i] = _rng.nextInt(256);
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    return Uuid(b);
  }

  /// Parses 32 hex digits (dashes allowed).
  factory Uuid.parse(String s) {
    final hex = s.replaceAll('-', '');
    if (hex.length != 32) throw FormatException('bad uuid', s);
    final b = Uint8List(16);
    for (var i = 0; i < 16; i++) {
      b[i] = int.parse(hex.substring(i * 2, i * 2 + 2), radix: 16);
    }
    return Uuid(b);
  }

  static Uuid? tryParse(String s) {
    try {
      return Uuid.parse(s);
    } on FormatException {
      return null;
    }
  }

  final Uint8List bytes;

  String get hex =>
      bytes.map((b) => b.toRadixString(16).padLeft(2, '0')).join();

  @override
  bool operator ==(Object other) =>
      other is Uuid && listEquals(other.bytes, bytes);

  @override
  int get hashCode => Object.hashAll(bytes);

  @override
  String toString() => hex;
}

typedef AccountId = Uuid;
typedef DeviceId = Uuid;
typedef ConversationId = Uuid;
typedef MessageId = Uuid;
typedef BuddyGroupId = Uuid;

// ---------------------------------------------------------------------------
// Enums
// ---------------------------------------------------------------------------

enum DeviceKind { desktop, phone, bot }

enum ContactState { incoming, outgoing, accepted, blocked }

/// What the app reports for this device (`core.set_presence`).
enum PresenceState { active, idle }

/// Strongest state across a contact's devices.
enum OverallPresence { active, idle, offline }

/// Account activity recency in UTC-day buckets, never an exact timestamp.
enum LastSeen { today, thisWeek }

enum ConversationKind { dm, group, self }

enum GroupRole { admin, member }

enum MessageStatus { queued, sent, delivered, read, failed }

enum ConnectionKind { connecting, online, offline }

enum CoreErrorKind {
  network,
  server,
  notFound,
  forbidden,
  rateLimited,
  invalidInput,
  crypto,
  storage,

  /// The call exists ahead of the milestone that implements it
  /// ([CoreError.milestone]).
  unimplemented,

  /// This device was revoked from the account (server `DEVICE_REVOKED`).
  deviceRevoked,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

class CoreError implements Exception {
  const CoreError(this.kind, this.message,
      {this.serverCode, this.retryAfterMs, this.milestone});

  final CoreErrorKind kind;
  final String message;

  /// Set when [kind] is [CoreErrorKind.server].
  final int? serverCode;

  /// Set when [kind] is [CoreErrorKind.rateLimited].
  final int? retryAfterMs;

  /// Set when [kind] is [CoreErrorKind.unimplemented], e.g. `M2`.
  final String? milestone;

  @override
  String toString() => 'CoreError(${kind.name}): $message';
}

// ---------------------------------------------------------------------------
// Inputs / small records
// ---------------------------------------------------------------------------

/// The OS keystore that holds the SQLCipher key (provided by the app).
abstract interface class KeyStore {
  Future<Uint8List?> read(String name);
  Future<void> write(String name, Uint8List value);
}

@immutable
class ProfileInput {
  const ProfileInput({
    required this.displayName,
    this.avatar,
    this.personalMessage = '',
    this.awayMessage = '',
  });

  final String displayName;
  final Uint8List? avatar;
  final String personalMessage;
  final String awayMessage;
}

@immutable
class Settings {
  const Settings({
    this.readReceipts = true,
    this.typingIndicators = true,
    this.nudges = true,
    this.sounds = true,
    this.discoverable = true,
    this.linkPreviews = true,
    this.autoDownloadUnmetered = 10 * 1024 * 1024,
    this.autoDownloadMetered = 1024 * 1024,
  });

  final bool readReceipts;
  final bool typingIndicators;

  /// Accept nudges.
  final bool nudges;
  final bool sounds;

  /// Discoverable by email.
  final bool discoverable;

  /// Sender-generated link previews (F103).
  final bool linkPreviews;

  /// Auto-download threshold on Wi-Fi / desktop in bytes (0 = manual; F102).
  final int autoDownloadUnmetered;

  /// Auto-download threshold on metered mobile in bytes (0 = manual; F102).
  final int autoDownloadMetered;

  Settings copyWith({
    bool? readReceipts,
    bool? typingIndicators,
    bool? nudges,
    bool? sounds,
    bool? discoverable,
    bool? linkPreviews,
    int? autoDownloadUnmetered,
    int? autoDownloadMetered,
  }) =>
      Settings(
        readReceipts: readReceipts ?? this.readReceipts,
        typingIndicators: typingIndicators ?? this.typingIndicators,
        nudges: nudges ?? this.nudges,
        sounds: sounds ?? this.sounds,
        discoverable: discoverable ?? this.discoverable,
        linkPreviews: linkPreviews ?? this.linkPreviews,
        autoDownloadUnmetered: autoDownloadUnmetered ?? this.autoDownloadUnmetered,
        autoDownloadMetered: autoDownloadMetered ?? this.autoDownloadMetered,
      );
}

@immutable
class InviteLink {
  const InviteLink({required this.url, required this.expiresAt});

  /// `msv://invite?s=<host>&c=<code>&k=<server key hash>`
  final String url;
  final int expiresAt;
}

@immutable
class BuddyGroup {
  const BuddyGroup({
    required this.id,
    required this.name,
    required this.members,
    required this.position,
  });

  final BuddyGroupId id;
  final String name;
  final List<AccountId> members;
  final int position;

  BuddyGroup copyWith({String? name, List<AccountId>? members, int? position}) =>
      BuddyGroup(
        id: id,
        name: name ?? this.name,
        members: members ?? this.members,
        position: position ?? this.position,
      );
}

@immutable
class ChatState {
  const ChatState({
    this.archived = false,
    this.pinned = false,
    this.markedUnread = false,
    this.muted = false,
  });

  final bool archived;
  final bool pinned;
  final bool markedUnread;
  final bool muted;

  ChatState copyWith({bool? archived, bool? pinned, bool? markedUnread, bool? muted}) =>
      ChatState(
        archived: archived ?? this.archived,
        pinned: pinned ?? this.pinned,
        markedUnread: markedUnread ?? this.markedUnread,
        muted: muted ?? this.muted,
      );
}

/// A UTF-16 range (Dart string indices) of the body that refers to an account.
/// The core uses UTF-8 byte offsets; `RustCore` converts.
@immutable
class Mention {
  const Mention({required this.accountId, required this.start, required this.length});

  final AccountId accountId;
  final int start;
  final int length;
}

enum AttachmentKind { file, image, voiceNote, videoNote, video }

enum MediaFilter { all, media, files, voice }

enum PushMode { none, builtIn, external }

@immutable
class LinkPreviewView {
  const LinkPreviewView({
    required this.url,
    required this.title,
    this.description = '',
    this.siteName = '',
    this.thumbnail,
  });

  final String url;
  final String title;
  final String description;
  final String siteName;
  final Uint8List? thumbnail;
}

@immutable
class AttachmentView {
  const AttachmentView({
    required this.blobId,
    required this.mimeType,
    required this.size,
    required this.fileName,
    this.thumbnail,
    this.width = 0,
    this.height = 0,
    this.kind = AttachmentKind.file,
    this.durationMs = 0,
    this.waveform = const [],
    this.caption = '',
    this.dangerous = false,
  });

  final Uuid blobId;
  final String mimeType;
  final int size;
  final String fileName;
  final Uint8List? thumbnail;
  final int width;
  final int height;
  final AttachmentKind kind;
  final int durationMs;
  final List<int> waveform;
  final String caption;
  final bool dangerous;
}

@immutable
class GuardianApproval {
  const GuardianApproval({required this.id, required this.supervisedAccountId,
    required this.requesterAccountId, required this.kind, required this.state,
    required this.contactAccountId, required this.groupId, required this.groupAccountIds,
    required this.addedAccountIds, required this.expiresAt});

  final Uuid id;
  final AccountId supervisedAccountId;
  final AccountId requesterAccountId;
  final String kind;
  final String state;
  final AccountId? contactAccountId;
  final ConversationId? groupId;
  final List<AccountId> groupAccountIds;
  final List<AccountId> addedAccountIds;
  final int expiresAt;
}

class Draft {
  const Draft(this.text, {this.replyTo, this.mentions = const []});

  final String text;
  final MessageId? replyTo;
  final List<Mention> mentions;
}

class SendText {
  const SendText({
    required this.body,
    this.markdown = true,
    this.replyTo,
    this.mentions = const [],
    this.urgent = false,
    this.silent = false,
    this.linkPreview,
  });

  final String body;
  final bool markdown;
  final MessageId? replyTo;
  final List<Mention> mentions;
  final bool urgent;
  final bool silent;
  final LinkPreviewView? linkPreview;
}

@immutable
class SendAttachment {
  const SendAttachment({
    required this.kind,
    required this.fileName,
    required this.mimeType,
    required this.data,
    this.thumbnail,
    this.width = 0,
    this.height = 0,
    this.durationMs = 0,
    this.waveform = const [],
    this.caption = '',
    this.replyTo,
    this.urgent = false,
    this.silent = false,
  });

  final AttachmentKind kind;
  final String fileName;
  final String mimeType;
  final Uint8List data;
  final Uint8List? thumbnail;
  final int width;
  final int height;
  final int durationMs;
  final List<int> waveform;
  final String caption;
  final MessageId? replyTo;
  final bool urgent;
  final bool silent;
}

@immutable
class PushConfig {
  const PushConfig({
    required this.mode,
    this.endpoint = '',
    this.p256dh,
    this.auth,
  });

  final PushMode mode;
  final String endpoint;
  final Uint8List? p256dh;
  final Uint8List? auth;
}

@immutable
class PushConfigInfo {
  const PushConfigInfo({
    required this.mode,
    required this.vapidPublicKey,
    required this.endpointBase,
  });

  final PushMode mode;
  final String vapidPublicKey;
  final String endpointBase;
}

@immutable
class UpAppRegistration {
  const UpAppRegistration({
    required this.token,
    required this.endpoint,
    required this.vapidPublicKey,
  });

  final String token;
  final String endpoint;
  final String vapidPublicKey;
}

@immutable
class BackupInfo {
  const BackupInfo({required this.createdAt, required this.size});

  final int createdAt;
  final int size;
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

@immutable
class AccountSummary {
  const AccountSummary({
    required this.accountId,
    required this.email,
    required this.deviceId,
    required this.deviceKind,
    required this.displayName,
  });

  final AccountId accountId;
  final String email;
  final DeviceId deviceId;
  final DeviceKind deviceKind;
  final String displayName;
}

@immutable
class ProfileView {
  const ProfileView({
    required this.displayName,
    this.avatar,
    this.personalMessage = '',
    this.awayMessage = '',
  });

  final String displayName;
  final Uint8List? avatar;
  final String personalMessage;
  final String awayMessage;
}

@immutable
class PresenceView {
  const PresenceView({
    required this.overall,
    this.device,
    this.busy = false,
    this.lastSeen,
  });

  static const offline = PresenceView(overall: OverallPresence.offline);

  final OverallPresence overall;
  final DeviceKind? device;
  final bool busy;
  final LastSeen? lastSeen;
}

@immutable
class ContactView {
  const ContactView({
    required this.accountId,
    required this.email,
    required this.state,
    this.nickname,
    this.profile,
    this.presence = PresenceView.offline,
    this.verified = false,
    this.keyChanged = false,
    this.activeAlerts = false,
    this.urgentAllowed = false,
  });

  final AccountId accountId;
  final String email;
  final ContactState state;
  final String? nickname;
  final ProfileView? profile;
  final PresenceView presence;
  final bool verified;
  final bool keyChanged;
  final bool activeAlerts;

  /// GAP: `core.allow_urgent` has no read side in CORE_API.md v1.
  final bool urgentAllowed;

  /// Nickname, else profile name, else email.
  String get displayName {
    final n = nickname?.trim();
    if (n != null && n.isNotEmpty) return n;
    final p = profile?.displayName.trim();
    if (p != null && p.isNotEmpty) return p;
    return email;
  }
}

@immutable
class QuotedView {
  // GAP: QuotedView's fields are not defined in CORE_API.md.
  const QuotedView({
    required this.messageId,
    required this.sender,
    required this.snippet,
    this.deleted = false,
    this.unavailable = false,
  });

  final MessageId messageId;

  /// All zero if [unavailable].
  final AccountId sender;
  final String snippet;

  /// The quoted message was deleted for everyone ([snippet] is empty).
  final bool deleted;

  /// We don't have the quoted message (never received, deleted for me,
  /// expired).
  final bool unavailable;
}

/// One version of an edited message (see [MsvCore.editHistory]).
@immutable
class EditView {
  const EditView({required this.body, required this.editedAt, this.markdown = false});

  final String body;
  final bool markdown;

  /// When this version was sent (sender clock, unix ms).
  final int editedAt;
}

@immutable
class MessageReceipt {
  const MessageReceipt(this.accountId, {required this.read});

  final AccountId accountId;
  final bool read;
}

class ReactionView {
  // GAP: ReactionView's fields are not defined in CORE_API.md.
  const ReactionView({required this.emoji, required this.by});

  final String emoji;
  final List<AccountId> by;
}

sealed class MessageBody {
  const MessageBody();
}

class TextBody extends MessageBody {
  const TextBody(this.body, {this.markdown = true, this.linkPreview});
  final String body;
  final bool markdown;
  final LinkPreviewView? linkPreview;
}

class AttachmentBody extends MessageBody {
  const AttachmentBody(this.attachment);
  final AttachmentView attachment;
}

class BatchAttachment {
  const BatchAttachment(this.index, this.attachment);

  final int index;
  final AttachmentView attachment;
}

class BatchAttachmentBody extends MessageBody {
  const BatchAttachmentBody(this.files);

  final List<BatchAttachment> files;
}

class BatchSendResult {
  const BatchSendResult(this.messageId, this.failures);

  final MessageId? messageId;
  final Map<int, String> failures;
}

class SharedObjectBody extends MessageBody {
  const SharedObjectBody();
}

class ViewOnceBody extends MessageBody {
  const ViewOnceBody(this.kind, {required this.available});

  final AttachmentKind kind;
  final bool available;
}

class OpenedViewOnce {
  const OpenedViewOnce(this.data, this.kind, this.mimeType);

  final Uint8List data;
  final AttachmentKind kind;
  final String mimeType;
}

class GiphyGifBody extends MessageBody {
  const GiphyGifBody(this.gifId);

  final String gifId;
}

class LocationBody extends MessageBody {
  const LocationBody(this.latitude, this.longitude, {this.sessionId, this.expiresAt});

  final double latitude;
  final double longitude;
  final Uuid? sessionId;
  final int? expiresAt;
}

class NudgeBody extends MessageBody {
  const NudgeBody();
}

class SystemBody extends MessageBody {
  const SystemBody(this.event);
  final SystemEvent event;
}

class UnsupportedBody extends MessageBody {
  const UnsupportedBody();
}

sealed class SystemEvent {
  const SystemEvent();
}

class MemberAdded extends SystemEvent {
  const MemberAdded({required this.by, required this.who});
  final AccountId by;
  final AccountId who;
}

class MemberRemoved extends SystemEvent {
  const MemberRemoved({required this.by, required this.who});
  final AccountId by;
  final AccountId who;
}

class MemberLeft extends SystemEvent {
  const MemberLeft({required this.who});
  final AccountId who;
}

class Renamed extends SystemEvent {
  const Renamed({required this.by, required this.name});
  final AccountId by;
  final String name;
}

class DeviceAdded extends SystemEvent {
  const DeviceAdded({required this.who, required this.kind});
  final AccountId who;
  final DeviceKind kind;
}

class KeyChanged extends SystemEvent {
  const KeyChanged({required this.who});
  final AccountId who;
}

class DisappearingChanged extends SystemEvent {
  const DisappearingChanged({required this.by, required this.seconds});
  final AccountId by;
  final int seconds;
}

class AdminChanged extends SystemEvent {
  const AdminChanged({required this.by, required this.who, required this.admin});
  final AccountId by;
  final AccountId who;
  final bool admin;
}

class AvatarChanged extends SystemEvent {
  const AvatarChanged({required this.by});
  final AccountId by;
}

@immutable
class MessageView {
  const MessageView({
    required this.id,
    required this.conv,
    required this.sender,
    required this.sentAt,
    required this.receivedAt,
    required this.body,
    this.status = MessageStatus.sent,
    this.edited = false,
    this.deleted = false,
    this.replyTo,
    this.reactions = const [],
    this.mentions = const [],
    this.urgent = false,
    this.expiresAt,
  });

  final MessageId id;
  final ConversationId conv;
  final AccountId sender;
  final int sentAt;
  final int receivedAt;
  final MessageBody body;
  final MessageStatus status;
  final bool edited;
  final bool deleted;
  final QuotedView? replyTo;
  final List<ReactionView> reactions;
  final List<Mention> mentions;
  final bool urgent;
  final int? expiresAt;

  String? get text => switch (body) {
        TextBody(:final body) => body,
        _ => null,
      };

  MessageView copyWith({
    MessageBody? body,
    MessageStatus? status,
    bool? edited,
    bool? deleted,
    List<ReactionView>? reactions,
    int? receivedAt,
    QuotedView? replyTo,
  }) =>
      MessageView(
        id: id,
        conv: conv,
        sender: sender,
        sentAt: sentAt,
        receivedAt: receivedAt ?? this.receivedAt,
        body: body ?? this.body,
        status: status ?? this.status,
        edited: edited ?? this.edited,
        deleted: deleted ?? this.deleted,
        replyTo: replyTo ?? this.replyTo,
        reactions: reactions ?? this.reactions,
        mentions: mentions,
        urgent: urgent,
        expiresAt: expiresAt,
      );
}

enum GroupAdmissionState { waiting, checking, denied, expired, failed }

@immutable
class GroupAdmission {
  const GroupAdmission({required this.token, required this.state});

  final String token;
  final GroupAdmissionState state;

  bool get pending => state == GroupAdmissionState.waiting || state == GroupAdmissionState.checking;
}

@immutable
class ConversationView {
  const ConversationView({
    required this.id,
    required this.kind,
    required this.title,
    this.avatar,
    this.unread = 0,
    this.lastMessage,
    this.state = const ChatState(),
    this.disappearAfterS = 0,
    this.members = 2,
    this.myRole = GroupRole.member,
    this.peer,
    this.groupAdmission,
  });

  final ConversationId id;
  final ConversationKind kind;
  final String title;
  final Uint8List? avatar;
  final int unread;
  final MessageView? lastMessage;
  final ChatState state;
  final int disappearAfterS;
  final int members;
  final GroupRole myRole;

  /// GAP: for DMs the UI needs the other account (presence, safety number).
  /// CORE_API.md only offers `dm_with(account)` in the other direction.
  final AccountId? peer;

  /// Requester-only status; not shared with the group.
  final GroupAdmission? groupAdmission;
}

@immutable
class MemberView {
  const MemberView({
    required this.accountId,
    required this.role,
    required this.devices,
    this.displayName,
  });

  final AccountId accountId;
  final GroupRole role;
  final List<DeviceKind> devices;

  /// GAP: needed to show members who aren't contacts; not in CORE_API.md.
  final String? displayName;
}

@immutable
class DeviceView {
  // GAP: DeviceView's fields are not defined in CORE_API.md.
  const DeviceView({
    required this.deviceId,
    required this.kind,
    required this.name,
    required this.current,
    required this.linkedAt,
    this.lastActiveAt,
  });

  final DeviceId deviceId;
  final DeviceKind kind;
  final String name;
  final bool current;
  final int linkedAt;
  final int? lastActiveAt;
}

@immutable
class LinkSession {
  const LinkSession({this.qr});

  /// Present when this side shows a QR code.
  final String? qr;
}

@immutable
class SafetyNumber {
  const SafetyNumber({required this.digits, required this.qr});

  /// 60 digits.
  final String digits;

  /// Payload for the QR code (byte mode).
  final Uint8List qr;
}

@immutable
class SearchHit {
  // GAP: SearchHit's fields are not defined in CORE_API.md.
  const SearchHit({
    required this.conv,
    required this.messageId,
    required this.sender,
    required this.sentAt,
    required this.snippet,
  });

  final ConversationId conv;
  final MessageId messageId;
  final AccountId sender;
  final int sentAt;
  final String snippet;
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

sealed class CoreEvent {
  const CoreEvent();
}

class ConnectionEvent extends CoreEvent {
  const ConnectionEvent(this.kind, {this.retryInMs});
  final ConnectionKind kind;
  final int? retryInMs;
}

class ContactsChanged extends CoreEvent {
  const ContactsChanged();
}

class PresenceChanged extends CoreEvent {
  const PresenceChanged(this.accountId, this.presence);
  final AccountId accountId;
  final PresenceView presence;
}

class ActiveAlert extends CoreEvent {
  const ActiveAlert(this.accountId, this.device);
  final AccountId accountId;
  final DeviceKind device;
}

class ConversationsChanged extends CoreEvent {
  const ConversationsChanged();
}

class MessageAdded extends CoreEvent {
  const MessageAdded(this.conv, this.message);
  final ConversationId conv;
  final MessageView message;
}

class MessageUpdated extends CoreEvent {
  const MessageUpdated(this.conv, this.message);
  final ConversationId conv;
  final MessageView message;
}

/// GAP: delete-for-me / disappearing expiry remove rows locally; v1 has no
/// event for it, so the UI would have to re-read the page. The fake emits this.
class MessageRemoved extends CoreEvent {
  const MessageRemoved(this.conv, this.messageId);
  final ConversationId conv;
  final MessageId messageId;
}

class TypingEvent extends CoreEvent {
  const TypingEvent(this.conv, this.accountId, this.typing);
  final ConversationId conv;
  final AccountId accountId;
  final bool typing;
}

class NudgeEvent extends CoreEvent {
  const NudgeEvent(this.conv, this.accountId);
  final ConversationId conv;
  final AccountId accountId;
}

class NotifyEvent extends CoreEvent {
  const NotifyEvent({
    required this.conv,
    required this.messageId,
    required this.title,
    required this.body,
    this.urgent = false,
  });
  final ConversationId conv;
  final MessageId messageId;
  final String title;
  final String body;
  final bool urgent;
}

class KeyChangedEvent extends CoreEvent {
  const KeyChangedEvent(this.accountId);
  final AccountId accountId;
}

class LinkProgress extends CoreEvent {
  const LinkProgress({required this.stage, required this.done, this.error});
  final String stage;
  final bool done;
  final String? error;
}

/// v1.2: the conversation was read up to [upTo] on another of our devices;
/// withdraw its notifications.
class NotificationCleared extends CoreEvent {
  const NotificationCleared(this.conv, this.upTo);
  final ConversationId conv;
  final MessageId upTo;
}

/// v1.2: the server refused this device as revoked. The engine stopped; the
/// only way on is [MsvCore.wipeLocalData].
class DeviceRevoked extends CoreEvent {
  const DeviceRevoked();
}

/// v1.2: a group change's server routing didn't match the change itself. It
/// was applied (it is authenticated); show a warning in the chat.
class IntegrityWarning extends CoreEvent {
  const IntegrityWarning(this.conv, this.detail);
  final ConversationId conv;
  final String detail;
}

class PushWakeEvent extends CoreEvent {
  const PushWakeEvent(this.token, this.payload);
  final String token;
  final Uint8List payload;
}

class AccountDeletedEvent extends CoreEvent {
  const AccountDeletedEvent();
}

// ---------------------------------------------------------------------------
// The core
// ---------------------------------------------------------------------------

/// The msv-core surface. `Core::open(data_dir, keystore)` is a constructor on
/// the bridged implementation; this interface starts from an opened core.
abstract class MsvCore {
  // Lifecycle
  Future<AccountSummary?> account();
  Future<AccountSummary> register({
    required String serverUrl,
    required String inviteCode,
    required String email,
    required String password,
    required DeviceKind deviceKind,
    required String deviceName,
  });
  /// Fails with [CoreErrorKind.deviceRevoked] on a device the account revoked.
  Future<void> connect();
  Future<void> disconnect();

  /// v1.2: deletes everything this device stores; afterwards [account] is
  /// null (back to onboarding).
  Future<void> wipeLocalData();

  /// Single subscriber (the app).
  Stream<CoreEvent> events();

  // Contacts and invites (M1)
  Future<List<ContactView>> contacts();
  Future<void> requestContact(String email);
  Future<void> respondContact(AccountId accountId, {required bool accept});
  Future<void> removeContact(AccountId accountId);
  Future<void> block(AccountId accountId);
  Future<void> unblock(AccountId accountId);
  Future<InviteLink> createInvite();
  Future<void> redeemInvite(String url);
  Future<void> setNickname(AccountId accountId, String? nickname);
  Future<void> setBuddyGroups(List<BuddyGroup> groups);
  Future<void> setActiveAlerts(AccountId accountId, bool enabled);

  /// GAP: no getter for buddy groups in CORE_API.md v1.
  Future<List<BuddyGroup>> buddyGroups();

  // Profile, presence, settings (M1, M3)
  Future<void> setProfile(ProfileInput profile);
  Future<void> setPresence(PresenceState state);
  Future<void> setBusy(bool busy);
  Future<void> setLastSeenSharing(bool enabled);
  Future<bool> lastSeenSharing();
  Future<Settings> settings();
  Future<void> updateSettings(Settings settings);
  Future<void> changeEmail(String newEmail, String password);
  Future<void> allowUrgent(AccountId accountId, bool allow);

  /// GAP: no getter for my own profile (personal/away message, avatar) or my
  /// Busy flag in CORE_API.md v1.
  Future<ProfileView> myProfile();
  Future<bool> busy();

  // Conversations and messages (M0–M3)
  /// DMs, groups and "Note to self"; pinned first; archived ones left out.
  Future<List<ConversationView>> conversations();

  /// [conversations], optionally with the archived ones.
  Future<List<ConversationView>> conversationsFiltered({bool includeArchived = false});

  /// The self group ("Note to self"); [CoreErrorKind.notFound] until this
  /// device joined it.
  Future<ConversationId> noteToSelf();

  /// The versions of a text message: the original first, the current body
  /// last. Empty for deleted and system messages.
  Future<List<EditView>> editHistory(ConversationId conv, MessageId messageId);
  Future<ConversationId> dmWith(AccountId accountId);
  Future<List<MessageView>> messages(ConversationId conv,
      {MessageId? before, int limit = 50});
  Future<MessageId> sendText(ConversationId conv, SendText msg);
  Future<(List<GuardianApproval>, Uuid?)> guardianApprovals({Uuid? afterId});
  Future<void> decideGuardianApproval(Uuid approvalId, {required bool approve});
  Future<List<MessageId>> pinnedMessages(ConversationId conv);
  Future<void> setMessagePinned(ConversationId conv, MessageId messageId, {required bool pinned});
  Future<MessageId> createSharedObject(ConversationId conv, String initJson);
  Future<void> editSharedObject(ConversationId conv, MessageId messageId, String editJson);
  Future<String?> sharedObject(ConversationId conv, MessageId messageId);
  Future<List<String>> webxdcUpdates(ConversationId conv, MessageId attachment);
  Future<void> appendWebxdcUpdate(ConversationId conv, MessageId attachment, String payloadJson);
  Future<Draft?> draft(ConversationId conv);
  Future<void> setDraft(ConversationId conv, Draft? draft);
  Future<MessageId> forwardMessage(ConversationId source, MessageId messageId, ConversationId destination);
  Future<List<MessageReceipt>> messageReceipts(ConversationId conv, MessageId messageId);
  Future<BatchSendResult> sendBatchAttachments(ConversationId conv, List<SendAttachment> files,
      {MessageId? replyTo, bool urgent = false, bool silent = false,
        void Function(int index, String stage, String? error)? onProgress});
  Future<Uint8List> downloadBatchAttachment(ConversationId conv, MessageId messageId, int index);
  Future<MessageId> sendViewOnce(ConversationId conv, Uint8List data);
  Future<OpenedViewOnce> openViewOnce(ConversationId conv, MessageId messageId);
  Future<MessageId> sendGiphyGif(ConversationId conv, String gifId);

  /// Static points are queued normally. Supply both [sessionId] and [expiresAt]
  /// for a live fix: it is sent only once and never queued or retried. Success
  /// means the relay accepted it, not that a recipient received it. On failure,
  /// drop the fix rather than retrying it (it may already be in flight).
  Future<MessageId> sendLocation(ConversationId conv, double latitude, double longitude,
      {Uuid? sessionId, int? expiresAt});
  Future<void> edit(ConversationId conv, MessageId messageId, String newBody);
  Future<void> deleteForEveryone(ConversationId conv, MessageId messageId);
  Future<void> deleteForMe(ConversationId conv, List<MessageId> messageIds);
  Future<void> clearHistory(ConversationId conv);
  Future<void> react(ConversationId conv, MessageId messageId, String emoji,
      {bool remove = false});
  Future<void> nudge(ConversationId conv);
  Future<void> setTyping(ConversationId conv, bool typing);
  Future<void> markRead(ConversationId conv, MessageId upTo);
  Future<void> setChatState(ConversationId conv, ChatState state);
  Future<List<SearchHit>> search(String query,
      {ConversationId? conv, int limit = 50});
  Future<String> permalink(ConversationId conv, MessageId messageId);
  Future<(ConversationId, MessageId)?> resolvePermalink(String url);
  Future<List<MessageView>> messagesAround(ConversationId conv,
      {MessageId? messageId, int? atTime, int limit = 50});

  /// GAP: the outbox retries until Accepted, but a message that ends up
  /// `Failed` has no manual retry in CORE_API.md v1.
  Future<void> retry(ConversationId conv, MessageId messageId);

  // Groups (M2)
  Future<ConversationId> createGroup(String name, List<AccountId> members);
  Future<void> addMembers(ConversationId conv, List<AccountId> members);
  Future<void> cancelGroupAdmission(ConversationId conv, String token);
  Future<void> removeMember(ConversationId conv, AccountId accountId);
  Future<void> leave(ConversationId conv);
  Future<void> renameGroup(ConversationId conv, String name);
  Future<void> setGroupAvatar(ConversationId conv, Uint8List image);
  Future<void> setAdmin(ConversationId conv, AccountId accountId, bool admin);
  Future<void> setDisappearing(ConversationId conv, int seconds);
  Future<List<MemberView>> groupMembers(ConversationId conv);

  // Devices and verification (M2)
  Future<List<DeviceView>> devices();
  Future<void> revokeDevice(DeviceId deviceId);
  Future<LinkSession> linkNewDeviceShowQr(String serverUrl);
  Future<LinkSession> linkExistingScan(String qr);
  Future<LinkSession> linkExistingShowQr();
  Future<LinkSession> linkNewScan(String serverUrl, String qr);
  Future<SafetyNumber> safetyNumber(AccountId accountId);
  Future<void> markVerified(AccountId accountId, bool verified);

  // M4: Attachments, media gallery, link previews, backups, recovery, deletion, UnifiedPush
  Future<MessageId> sendAttachment(ConversationId conv, SendAttachment attachment);
  Future<Uint8List> downloadAttachment(ConversationId conv, MessageId messageId);
  Future<List<MessageView>> conversationMedia(ConversationId conv,
      {MediaFilter filter = MediaFilter.all, int limit = 100});
  Future<LinkPreviewView?> fetchLinkPreview(String url);
  Future<String> recoveryKey();
  Future<void> setRecoveryKey(String words);
  Future<BackupInfo> createBackup();
  Future<BackupInfo> exportBackupFile(String path);
  Future<AccountSummary> restoreFromServer({
    required String serverUrl,
    required String email,
    required String password,
    required String recoveryKey,
    required DeviceKind deviceKind,
    required String deviceName,
  });
  Future<AccountSummary> restoreFromFile({
    required String path,
    required String recoveryKey,
    required DeviceKind deviceKind,
    required String deviceName,
  });
  Future<AccountSummary> resetIdentity({
    required String serverUrl,
    required String email,
    required String password,
    required DeviceKind deviceKind,
    required String deviceName,
  });
  Future<void> deleteAccount(String password);
  Future<PushConfigInfo> setPushConfig(PushConfig config);
  Future<UpAppRegistration> registerUpApp(String appId, String token);
  Future<void> unregisterUpApp(String token);
}
