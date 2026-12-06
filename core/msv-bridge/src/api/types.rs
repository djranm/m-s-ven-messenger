//! Mirror types of the CORE_API v1.2 views, inputs, events and errors, shaped for
//! the bridge codegen (frb): plain structs and field-less enums only, so the generated
//! Dart needs no freezed/build_runner. Enums with data in msv-core (`MessageBody`,
//! `SystemEvent`, `Event`, `ErrorKind`) become a `kind` enum plus optional fields.
//! IDs are 16-byte UUIDs as `Vec<u8>` (`Uint8List` in Dart); times are unix ms.

/// The core's error, thrown on the Dart side (it implements `FrbException`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreError {
    pub kind: CoreErrorKind,
    pub message: String,
    /// The wire `ErrorCode` when `kind` is `Server`.
    pub server_code: Option<i32>,
    /// Set when `kind` is `RateLimited`.
    pub retry_after_ms: Option<u32>,
    /// The milestone that implements the call, when `kind` is `Unimplemented`.
    pub milestone: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreErrorKind {
    Network,
    Server,
    NotFound,
    Forbidden,
    RateLimited,
    InvalidInput,
    Crypto,
    Storage,
    Unimplemented,
    /// This device was revoked (wire `DEVICE_REVOKED`); `server_code` is set too.
    DeviceRevoked,
    /// `open` hasn't been called (or `close` was).
    NotOpen,
}

/// Options for `open`. All empty/None/false is what the apps use.
#[derive(Debug, Clone)]
pub struct CoreConfig {
    /// Extra trusted root certificates (DER), e.g. a self-hosted server's CA.
    pub extra_roots_der: Vec<Vec<u8>>,
    /// Don't trust the Mozilla root set (only `extra_roots_der`).
    pub no_webpki_roots: bool,
    /// Housekeeping interval override (tests).
    pub maintenance_interval_ms: Option<u32>,
    /// Reconnect backoff overrides (tests).
    pub reconnect_base_ms: Option<u32>,
    pub reconnect_max_ms: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Desktop,
    Phone,
    Bot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSummary {
    pub account_id: Vec<u8>,
    pub email: String,
    pub device_id: Vec<u8>,
    pub device_kind: DeviceKind,
    pub display_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactState {
    Incoming,
    Outgoing,
    Accepted,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileView {
    pub display_name: String,
    pub avatar: Option<Vec<u8>>,
    pub personal_message: String,
    pub away_message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileInput {
    pub display_name: String,
    pub avatar: Option<Vec<u8>>,
    pub personal_message: String,
    pub away_message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceState {
    Active,
    Idle,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastSeen {
    Today,
    ThisWeek,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceView {
    pub overall: PresenceState,
    pub device: Option<DeviceKind>,
    pub busy: bool,
    pub last_seen: Option<LastSeen>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactView {
    pub account_id: Vec<u8>,
    pub email: String,
    pub state: ContactState,
    pub nickname: Option<String>,
    pub profile: Option<ProfileView>,
    pub presence: PresenceView,
    pub verified: bool,
    pub key_changed: bool,
    pub active_alerts: bool,
    /// F051 read side: this contact may send us urgent messages.
    pub urgent_allowed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteLink {
    pub url: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuddyGroup {
    pub id: Vec<u8>,
    pub name: String,
    pub members: Vec<Vec<u8>>,
    pub position: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub read_receipts: bool,
    pub typing_indicators: bool,
    pub nudges: bool,
    pub sounds: bool,
    pub discoverable: bool,
    pub link_previews: bool,
    pub auto_download_unmetered: u64,
    pub auto_download_metered: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversationKind {
    Dm,
    Group,
    SelfGroup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Admin,
    Member,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatState {
    pub archived: bool,
    pub pinned: bool,
    pub marked_unread: bool,
    pub muted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupAdmissionState {
    Waiting,
    Checking,
    Denied,
    Expired,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupAdmission {
    pub token: String,
    pub state: GroupAdmissionState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationView {
    pub id: Vec<u8>,
    pub kind: ConversationKind,
    pub title: String,
    pub avatar: Option<Vec<u8>>,
    pub unread: u32,
    pub last_message: Option<MessageView>,
    pub state: ChatState,
    pub disappear_after_s: u32,
    pub members: u32,
    pub my_role: Role,
    /// The other account of a DM.
    pub peer: Option<Vec<u8>>,
    pub read_up_to: Option<Vec<u8>>,
    pub group_admission: Option<GroupAdmission>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageStatus {
    Queued,
    Sent,
    Delivered,
    Read,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachmentKind {
    File,
    Image,
    VoiceNote,
    VideoNote,
    Video,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentView {
    pub blob_id: Vec<u8>,
    pub mime_type: String,
    pub size: u64,
    pub file_name: String,
    pub thumbnail: Option<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub kind: AttachmentKind,
    pub duration_ms: u32,
    pub waveform: Vec<u8>,
    pub caption: String,
    pub dangerous: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkPreviewView {
    pub url: String,
    pub title: String,
    pub description: String,
    pub site_name: String,
    pub thumbnail: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedViewOnce {
    pub data: Vec<u8>,
    pub kind: AttachmentKind,
    pub mime_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardianApproval {
    pub id: Vec<u8>,
    pub supervised_account_id: Vec<u8>,
    pub requester_account_id: Vec<u8>,
    pub kind: String,
    pub state: String,
    pub contact_account_id: Option<Vec<u8>>,
    pub group_id: Option<Vec<u8>>,
    pub group_account_ids: Vec<Vec<u8>>,
    pub added_account_ids: Vec<Vec<u8>>,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardianApprovalsPage {
    pub approvals: Vec<GuardianApproval>,
    pub next_after_id: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageReceipt {
    pub account_id: Vec<u8>,
    pub read: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageBodyKind {
    Text,
    Attachment,
    Nudge,
    System,
    Unsupported,
    GiphyGif,
    Location,
    ViewOnce,
    BatchAttachments,
    SharedObject,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocationView {
    pub latitude_e7: i32,
    pub longitude_e7: i32,
    pub session_id: Option<Vec<u8>>,
    pub expires_at: Option<i64>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageBody {
    pub kind: MessageBodyKind,
    /// The text of a `Text` body (empty otherwise).
    pub text: String,
    pub markdown: bool,
    pub link_preview: Option<LinkPreviewView>,
    pub attachment: Option<AttachmentView>,
    pub system: Option<SystemEvent>,
    pub gif_id: Option<String>,
    pub location: Option<LocationView>,
    pub view_once_kind: Option<AttachmentKind>,
    pub view_once_available: bool,
    pub batch_attachments: Vec<BatchAttachmentView>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchAttachmentView {
    pub index: u32,
    pub attachment: AttachmentView,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchAttachmentFailure {
    pub index: u32,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendBatchAttachmentsResult {
    pub message_id: Option<Vec<u8>>,
    pub failures: Vec<BatchAttachmentFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchAttachmentProgress {
    pub index: u32,
    pub stage: String,
    pub error: Option<String>,
    pub result: Option<SendBatchAttachmentsResult>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemEventKind {
    MemberAdded,
    MemberRemoved,
    MemberLeft,
    Renamed,
    DeviceAdded,
    KeyChanged,
    DisappearingChanged,
    AdminChanged,
    AvatarChanged,
}

/// A system message; which fields are set depends on `kind` (as in CORE_API).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemEvent {
    pub kind: SystemEventKind,
    pub by: Option<Vec<u8>>,
    pub who: Option<Vec<u8>>,
    /// `Renamed`.
    pub name: Option<String>,
    /// `DeviceAdded`.
    pub device_kind: Option<DeviceKind>,
    /// `DisappearingChanged`.
    pub seconds: Option<u32>,
    /// `AdminChanged`.
    pub admin: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotedView {
    pub message_id: Vec<u8>,
    pub sender: Vec<u8>,
    pub snippet: String,
    /// The quoted message was deleted for everyone (`snippet` is empty).
    pub deleted: bool,
    /// We don't have the quoted message (never received, deleted for me, expired);
    /// `sender` is all zero and `snippet` is "Message unavailable".
    pub unavailable: bool,
}

/// One version of an edited message (`edit_history`, original first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditView {
    pub body: String,
    pub markdown: bool,
    /// When this version was sent (sender clock, unix ms).
    pub edited_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReactionView {
    pub emoji: String,
    pub by: Vec<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub text: String,
    pub reply_to: Option<Vec<u8>>,
    pub mentions: Vec<Mention>,
}

/// UTF-8 byte offsets into the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    pub account_id: Vec<u8>,
    pub start: u32,
    pub length: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageView {
    pub id: Vec<u8>,
    pub conv: Vec<u8>,
    pub sender: Vec<u8>,
    pub sent_at: i64,
    pub received_at: i64,
    pub body: MessageBody,
    pub status: MessageStatus,
    pub edited: bool,
    pub deleted: bool,
    pub reply_to: Option<QuotedView>,
    pub reactions: Vec<ReactionView>,
    pub mentions: Vec<Mention>,
    pub urgent: bool,
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendText {
    pub body: String,
    pub markdown: bool,
    pub reply_to: Option<Vec<u8>>,
    pub mentions: Vec<Mention>,
    pub urgent: bool,
    pub silent: bool,
    pub link_preview: Option<LinkPreviewView>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendAttachment {
    pub kind: AttachmentKind,
    pub file_name: String,
    pub mime_type: String,
    pub data: Vec<u8>,
    pub thumbnail: Option<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub duration_ms: u32,
    pub waveform: Vec<u8>,
    pub caption: String,
    pub reply_to: Option<Vec<u8>>,
    pub urgent: bool,
    pub silent: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaFilter {
    All,
    Media,
    Files,
    Voice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushMode {
    None,
    BuiltIn,
    External,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushConfig {
    pub mode: PushMode,
    pub endpoint: String,
    pub p256dh: Vec<u8>,
    pub auth: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushConfigInfo {
    pub mode: PushMode,
    pub vapid_public_key: String,
    pub endpoint_base: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpAppRegistration {
    pub token: String,
    pub endpoint: String,
    pub vapid_public_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupInfo {
    pub created_at: i64,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub conv: Vec<u8>,
    pub message_id: Vec<u8>,
    pub sender: Vec<u8>,
    pub sent_at: i64,
    pub snippet: String,
}

/// `(ConversationId, MessageId)` of `resolve_permalink`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermalinkTarget {
    pub conv: Vec<u8>,
    pub message_id: Vec<u8>,
}

/// Where `messages_around` jumps to: a message, else a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    pub message_id: Option<Vec<u8>>,
    pub at_time: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberView {
    pub account_id: Vec<u8>,
    pub role: Role,
    pub devices: Vec<DeviceKind>,
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceView {
    pub device_id: Vec<u8>,
    pub kind: DeviceKind,
    pub name: String,
    pub current: bool,
    pub linked_at: i64,
    pub last_active_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkSession {
    pub qr: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafetyNumber {
    pub digits: String,
    pub qr: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    Online,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreEventKind {
    Connection,
    ContactsChanged,
    PresenceChanged,
    ActiveAlert,
    ConversationsChanged,
    MessageAdded,
    MessageUpdated,
    MessageRemoved,
    Typing,
    Nudge,
    Notify,
    KeyChanged,
    LinkProgress,
    NotificationCleared,
    DeviceRevoked,
    IntegrityWarning,
    PushWake,
    AccountDeleted,
}

/// One `Event` of CORE_API; which fields are set depends on `kind`:
/// - `Connection`: `connection`, `retry_in_ms` (Offline)
/// - `PresenceChanged`: `account_id`, `presence`; `ActiveAlert`: `account_id`, `device`
/// - `MessageAdded`/`MessageUpdated`: `conv`, `message`; `MessageRemoved`: `conv`, `message_id`
/// - `Typing`: `conv`, `account_id`, `flag` (typing); `Nudge`: `conv`, `account_id`
/// - `Notify`: `conv`, `message_id`, `title`, `body`, `flag` (urgent)
/// - `KeyChanged`: `account_id`; `LinkProgress`: `stage`, `flag` (done), `error`
/// - `NotificationCleared`: `conv`, `message_id` (up to, inclusive); `DeviceRevoked`: none
/// - `IntegrityWarning`: `conv`, `detail`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreEvent {
    pub kind: CoreEventKind,
    pub connection: Option<ConnectionState>,
    pub retry_in_ms: Option<u32>,
    pub account_id: Option<Vec<u8>>,
    pub presence: Option<PresenceView>,
    pub device: Option<DeviceKind>,
    pub conv: Option<Vec<u8>>,
    pub message: Option<MessageView>,
    pub message_id: Option<Vec<u8>>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub stage: Option<String>,
    pub error: Option<String>,
    pub detail: Option<String>,
    pub payload: Option<Vec<u8>>,
    pub flag: bool,
}
