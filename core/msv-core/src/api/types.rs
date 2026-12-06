//! Views, inputs and events of the CORE_API contract (docs/CORE_API.md).

use std::sync::Arc;
use std::time::Duration;

use msv_proto::wire;

use crate::transport::TlsSettings;

pub type AccountId = [u8; 16];
pub type DeviceId = [u8; 16];
pub type ConversationId = [u8; 16];
pub type MessageId = [u8; 16];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Desktop,
    Phone,
    Bot,
}

impl DeviceKind {
    pub(crate) fn to_wire(self) -> wire::DeviceKind {
        match self {
            DeviceKind::Desktop => wire::DeviceKind::Desktop,
            DeviceKind::Phone => wire::DeviceKind::Phone,
            DeviceKind::Bot => wire::DeviceKind::Bot,
        }
    }
    pub(crate) fn from_wire(k: wire::DeviceKind) -> Option<Self> {
        match k {
            wire::DeviceKind::Desktop => Some(DeviceKind::Desktop),
            wire::DeviceKind::Phone => Some(DeviceKind::Phone),
            wire::DeviceKind::Bot => Some(DeviceKind::Bot),
            wire::DeviceKind::Unspecified => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSummary {
    pub account_id: AccountId,
    pub email: String,
    pub device_id: DeviceId,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceState {
    Active,
    Idle,
    Offline,
}

/// Account activity recency in UTC-day buckets, never an exact timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastSeen {
    Today,
    /// One to six UTC days ago.
    ThisWeek,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceView {
    pub overall: PresenceState,
    pub device: Option<DeviceKind>,
    pub busy: bool,
    /// Only available for an inactive, accepted contact who shares reciprocally.
    pub last_seen: Option<LastSeen>,
}

impl Default for PresenceView {
    fn default() -> Self {
        Self {
            overall: PresenceState::Offline,
            device: None,
            busy: false,
            last_seen: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactView {
    pub account_id: AccountId,
    pub email: String,
    pub state: ContactState,
    pub nickname: Option<String>,
    pub profile: Option<ProfileView>,
    pub presence: PresenceView,
    pub verified: bool,
    pub key_changed: bool,
    pub active_alerts: bool,
    /// v1.1 (F051 read side): this contact may send us urgent messages.
    pub urgent_allowed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversationKind {
    Dm,
    Group,
    /// The account's self group ("Self" in CORE_API).
    SelfGroup,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChatState {
    pub archived: bool,
    pub pinned: bool,
    pub marked_unread: bool,
    pub muted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Admin,
    Member,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupAdmissionState {
    Waiting,
    Checking,
    Denied,
    Expired,
    Failed,
}

/// Local status of a group add that encountered guardian approval enforcement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupAdmission {
    /// Opaque local operation token, used to prevent stale cancellation actions.
    pub token: String,
    pub state: GroupAdmissionState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationView {
    pub id: ConversationId,
    pub kind: ConversationKind,
    pub title: String,
    pub avatar: Option<Vec<u8>>,
    pub unread: u32,
    pub last_message: Option<MessageView>,
    pub state: ChatState,
    pub disappear_after_s: u32,
    pub members: u32,
    pub my_role: Role,
    /// Read position (F069): the newest message marked read here or on another of
    /// our devices. `None` until something was read.
    pub read_up_to: Option<MessageId>,
    /// v1.1: the other account of a DM (`None` for groups).
    pub peer: Option<AccountId>,
    /// Requester-only and device-local; never sent to other MLS members.
    pub group_admission: Option<GroupAdmission>,
}

/// Outgoing: Queued → Sent (server Accepted) → Delivered → Read, or Failed.
/// Incoming messages are reported as `Delivered`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageStatus {
    Queued,
    Sent,
    Delivered,
    Read,
    Failed,
}

impl MessageStatus {
    pub(crate) fn to_db(self) -> i64 {
        match self {
            MessageStatus::Queued => 0,
            MessageStatus::Sent => 1,
            MessageStatus::Delivered => 2,
            MessageStatus::Read => 3,
            MessageStatus::Failed => 4,
        }
    }
    pub(crate) fn from_db(v: i64) -> Self {
        match v {
            0 => MessageStatus::Queued,
            1 => MessageStatus::Sent,
            2 => MessageStatus::Delivered,
            3 => MessageStatus::Read,
            _ => MessageStatus::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemEvent {
    MemberAdded {
        by: AccountId,
        who: AccountId,
    },
    MemberRemoved {
        by: AccountId,
        who: AccountId,
    },
    MemberLeft {
        who: AccountId,
    },
    Renamed {
        by: AccountId,
        name: String,
    },
    DeviceAdded {
        who: AccountId,
        kind: DeviceKind,
    },
    KeyChanged {
        who: AccountId,
    },
    DisappearingChanged {
        by: AccountId,
        seconds: u32,
    },
    /// v1.1: `by` made `who` an admin (`admin`) or took the role away.
    AdminChanged {
        by: AccountId,
        who: AccountId,
        admin: bool,
    },
    /// v1.1: `by` changed the group picture.
    AvatarChanged {
        by: AccountId,
    },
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
    pub blob_id: [u8; 16],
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocationView {
    pub latitude_e7: i32,
    pub longitude_e7: i32,
    pub session_id: Option<[u8; 16]>,
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageBody {
    Text {
        body: String,
        markdown: bool,
        link_preview: Option<LinkPreviewView>,
    },
    Attachment(AttachmentView),
    BatchAttachments(Vec<BatchAttachmentView>),
    ViewOnce(ViewOnceView),
    GiphyGif(String),
    Location(LocationView),
    SharedObject,
    Nudge,
    System(SystemEvent),
    /// Content from a newer client that this version can't show (F235).
    Unsupported,
}

/// The quoted message of a reply (F043; CORE_API `message_id`, `snippet`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotedView {
    pub id: MessageId,
    /// All zero if `unavailable`.
    pub sender: AccountId,
    /// A short preview (markdown stripped, spoilers hidden); empty if deleted,
    /// "Message unavailable" if we don't have the message.
    pub preview: String,
    /// The quoted message was deleted for everyone.
    pub deleted: bool,
    /// We don't have the quoted message (never received, deleted for me, expired).
    pub unavailable: bool,
}

/// One version of an edited message (F047), see `Core::edit_history`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditView {
    pub body: String,
    pub markdown: bool,
    /// When this version was sent (sender clock).
    pub edited_at: i64,
}

/// The strongest receipt observed from one account (across all its devices).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptStatus {
    Delivered,
    Read,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageReceipt {
    pub account_id: AccountId,
    pub status: ReceiptStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReactionView {
    pub emoji: String,
    pub accounts: Vec<AccountId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    pub account_id: AccountId,
    pub start: u32,
    pub length: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageView {
    pub id: MessageId,
    pub conv: ConversationId,
    pub sender: AccountId,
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

/// Unsent text composition; a quote or mentions are optional.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Draft {
    pub body: String,
    pub markdown: bool,
    pub reply_to: Option<MessageId>,
    pub mentions: Vec<Mention>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SendText {
    pub body: String,
    pub markdown: bool,
    pub reply_to: Option<MessageId>,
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
    pub reply_to: Option<MessageId>,
    pub urgent: bool,
    pub silent: bool,
}

/// An attachment in a batch. The index identifies the original selection, not
/// the position in the successful attachments vector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchAttachmentView {
    pub index: u32,
    pub attachment: AttachmentView,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SendBatchAttachments {
    /// The per-file reply and notification flags are ignored; use the fields below.
    pub files: Vec<SendAttachment>,
    pub reply_to: Option<MessageId>,
    pub urgent: bool,
    pub silent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchAttachmentFailure {
    pub index: u32,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendBatchAttachmentsResult {
    /// The one message containing all successfully uploaded files, or `None` if all failed.
    pub message_id: Option<MessageId>,
    pub failures: Vec<BatchAttachmentFailure>,
}

/// Upload-stage progress, not message delivery. A successful file is not sent
/// until the shared message has been queued and delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchAttachmentProgress {
    Uploading { index: u32 },
    Uploaded { index: u32 },
    Failed(BatchAttachmentFailure),
}

/// View-once media shown as a placeholder; never includes a locator or preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewOnceView {
    pub kind: AttachmentKind,
    pub available: bool,
}

#[derive(Default)]
pub struct SendViewOnce {
    pub data: Vec<u8>,
    pub urgent: bool,
    pub silent: bool,
}

/// Opened media for immediate display. The caller must not cache it.
pub struct OpenedViewOnce {
    pub data: Vec<u8>,
    pub kind: AttachmentKind,
    pub mime_type: String,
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

impl SendText {
    pub fn plain(body: impl Into<String>) -> Self {
        Self {
            body: body.into(),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    Online,
    Offline { retry_in_ms: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Connection(ConnectionState),
    ContactsChanged,
    PresenceChanged {
        account_id: AccountId,
        presence: PresenceView,
    },
    ActiveAlert {
        account_id: AccountId,
        device: DeviceKind,
    },
    ConversationsChanged,
    MessageAdded {
        conv: ConversationId,
        message: MessageView,
    },
    MessageUpdated {
        conv: ConversationId,
        message: MessageView,
    },
    /// v1.1: a message is gone locally (delete for me, clear history).
    MessageRemoved {
        conv: ConversationId,
        message_id: MessageId,
    },
    Typing {
        conv: ConversationId,
        account_id: AccountId,
        typing: bool,
    },
    Nudge {
        conv: ConversationId,
        account_id: AccountId,
    },
    Notify {
        conv: ConversationId,
        message_id: MessageId,
        title: String,
        body: String,
        urgent: bool,
    },
    KeyChanged {
        account_id: AccountId,
    },
    LinkProgress {
        stage: String,
        done: bool,
        error: Option<String>,
    },
    /// M3 (F153): messages up to `up_to` were read on another of our devices; the
    /// app withdraws notifications for them.
    NotificationCleared {
        conv: ConversationId,
        up_to: MessageId,
    },
    /// M3: the server refused this device as revoked (DEVICE_REVOKED). The engine
    /// stopped and won't reconnect; offer `Core::wipe_local_data`.
    DeviceRevoked,
    /// M3 (ARCHITECTURE §5.3): the server's Routing for a commit in `conv` didn't
    /// match the commit itself. The commit was applied (it is authenticated), but the
    /// server (or the committer) misroutes this group's messages.
    IntegrityWarning {
        conv: ConversationId,
        detail: String,
    },
    /// M4 (F219): push payload for a third-party UnifiedPush app using msv as distributor.
    PushWake {
        token: String,
        payload: Vec<u8>,
    },
    /// M4 (F019): this account was deleted from another device or by an operator.
    AccountDeleted,
    /// M5 (F189): a guardian denied a queued membership change. The commit was discarded.
    GuardianApprovalDenied { conv: ConversationId },
}

// ---------------------------------------------------------------------------
// Inputs and views of M1+ calls (some of their methods are still stubs; see api).

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteLink {
    pub url: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuddyGroup {
    pub id: [u8; 16],
    pub name: String,
    pub members: Vec<AccountId>,
    pub position: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileInput {
    pub display_name: String,
    pub avatar: Option<Vec<u8>>,
    pub personal_message: String,
    pub away_message: String,
}

/// Account settings (synced to own devices via the self group; `discoverable` lives
/// on the server).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// Send read receipts (F070). Reciprocal: when off, others' read state isn't shown.
    pub read_receipts: bool,
    pub typing_indicators: bool,
    /// Accept nudges.
    pub nudges: bool,
    pub sounds: bool,
    /// Contact requests by exact email find this account (F010).
    pub discoverable: bool,
    /// M4 (F103): generate sender-side link previews.
    pub link_previews: bool,
    /// M4 (F102): auto-download threshold on unmetered networks (bytes; 0 = manual).
    pub auto_download_unmetered: u64,
    /// M4 (F102): auto-download threshold on metered mobile networks (bytes; 0 = manual).
    pub auto_download_metered: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            read_receipts: true,
            typing_indicators: true,
            nudges: true,
            sounds: true,
            discoverable: true,
            link_previews: true,
            auto_download_unmetered: 10 << 20,
            auto_download_metered: 1 << 20,
        }
    }
}

/// A search result (F128). `snippet` is the matching part of the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub conv: ConversationId,
    pub message: MessageView,
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberView {
    pub account_id: AccountId,
    pub role: Role,
    pub devices: Vec<DeviceKind>,
    /// v1.1: the best name we know (nickname, profile name, email); `None` for
    /// members who aren't our contacts (their profiles aren't readable to us).
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceView {
    pub device_id: DeviceId,
    pub kind: DeviceKind,
    /// When the device was linked (CORE_API `linked_at`).
    pub created_at: i64,
    /// Last activity the server saw, 0 if never (CORE_API `last_active_at`).
    pub last_seen: i64,
    /// This is the device we run on (CORE_API `current`).
    pub this_device: bool,
    /// The device's own name (synced between our devices through the self group,
    /// AccountData.device_names); its kind if it never told us.
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkSession {
    /// The `msv-link:` QR payload to show; empty on the scanning side.
    pub qr: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafetyNumber {
    pub digits: String,
    pub qr: Vec<u8>,
}

/// Where to jump in `messages_around`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Anchor {
    Message(MessageId),
    Time(i64),
}

/// The core's time source (unix ms). Injectable so that time-based behaviour
/// (active alerts, typing throttling/expiry, nudge limits) is testable.
#[derive(Clone)]
pub struct Clock(Arc<dyn Fn() -> i64 + Send + Sync>);

impl Clock {
    /// Wall-clock time.
    pub fn system() -> Self {
        Self(Arc::new(crate::storage::now_ms))
    }
    /// A custom time source, e.g. a manually advanced clock in tests.
    pub fn from_fn(f: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }
    pub fn now_ms(&self) -> i64 {
        (self.0)()
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self::system()
    }
}

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Clock({})", self.now_ms())
    }
}

/// Tunables; `Default` is what the apps use.
#[derive(Debug, Clone)]
pub struct CoreOptions {
    pub tls: TlsSettings,
    /// Periodic MLS self-update per conversation (F160).
    pub self_update_interval: Duration,
    /// How often the engine runs housekeeping (self-updates, KeyPackages, retries).
    pub maintenance_interval: Duration,
    /// One-time KeyPackages to keep on the server.
    pub key_package_target: usize,
    /// Replenish when fewer than this many are believed to remain.
    pub key_package_low_water: usize,
    /// Reconnect backoff (F223): base and cap of the jittered exponential delay.
    pub reconnect_base: Duration,
    pub reconnect_max: Duration,
    /// Time source for presence alerts, typing and nudge limits.
    pub clock: Clock,
}

impl Default for CoreOptions {
    fn default() -> Self {
        Self {
            tls: TlsSettings {
                extra_roots_der: vec![],
                webpki_roots: true,
            },
            self_update_interval: Duration::from_secs(7 * 24 * 3600),
            maintenance_interval: Duration::from_secs(60),
            key_package_target: 100,
            key_package_low_water: 50,
            reconnect_base: Duration::from_millis(500),
            reconnect_max: Duration::from_secs(60),
            clock: Clock::system(),
        }
    }
}
