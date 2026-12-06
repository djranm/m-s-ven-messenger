//! Conversions between msv-core types and the bridge DTOs (`crate::api::types`).
//!
//! Matches on msv-core enums keep a wildcard arm so that new variants added in later
//! milestones degrade (to `Unsupported`/skipped events) instead of breaking the build.

use msv_core as mc;

use crate::api::types::*;

pub(crate) fn id(v: &[u8], what: &str) -> Result<[u8; 16], CoreError> {
    v.try_into()
        .map_err(|_| CoreError::invalid(format!("{what} must be 16 bytes, got {}", v.len())))
}

pub(crate) fn opt_id(v: Option<Vec<u8>>, what: &str) -> Result<Option<[u8; 16]>, CoreError> {
    v.map(|v| id(&v, what)).transpose()
}

pub(crate) fn ids(v: &[Vec<u8>], what: &str) -> Result<Vec<[u8; 16]>, CoreError> {
    v.iter().map(|v| id(v, what)).collect()
}

fn bytes(id: [u8; 16]) -> Vec<u8> {
    id.to_vec()
}

impl CoreError {
    pub(crate) fn new(kind: CoreErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            server_code: None,
            retry_after_ms: None,
            milestone: None,
        }
    }
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::new(CoreErrorKind::InvalidInput, message)
    }
    pub(crate) fn not_open() -> Self {
        Self::new(
            CoreErrorKind::NotOpen,
            "msv-core is not open (call open first)",
        )
    }
}

impl std::fmt::Display for CoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}

impl std::error::Error for CoreError {}

impl From<mc::CoreError> for CoreError {
    fn from(e: mc::CoreError) -> Self {
        use mc::ErrorKind as K;
        let mut out = CoreError::new(CoreErrorKind::Storage, e.message);
        out.kind = match e.kind {
            K::Network => CoreErrorKind::Network,
            K::Server(code) => {
                out.server_code = Some(code);
                if code == msv_proto::wire::ErrorCode::DeviceRevoked as i32 {
                    CoreErrorKind::DeviceRevoked
                } else {
                    CoreErrorKind::Server
                }
            }
            K::NotFound => CoreErrorKind::NotFound,
            K::Forbidden => CoreErrorKind::Forbidden,
            K::RateLimited { retry_after_ms } => {
                out.retry_after_ms = Some(retry_after_ms);
                CoreErrorKind::RateLimited
            }
            K::InvalidInput => CoreErrorKind::InvalidInput,
            K::Crypto => CoreErrorKind::Crypto,
            K::Storage => CoreErrorKind::Storage,
            K::Unimplemented { milestone } => {
                out.milestone = Some(milestone.to_string());
                CoreErrorKind::Unimplemented
            }
            #[allow(unreachable_patterns)]
            _ => CoreErrorKind::Storage,
        };
        out
    }
}

impl From<mc::DeviceKind> for DeviceKind {
    fn from(k: mc::DeviceKind) -> Self {
        match k {
            mc::DeviceKind::Desktop => DeviceKind::Desktop,
            mc::DeviceKind::Phone => DeviceKind::Phone,
            mc::DeviceKind::Bot => DeviceKind::Bot,
        }
    }
}

impl From<DeviceKind> for mc::DeviceKind {
    fn from(k: DeviceKind) -> Self {
        match k {
            DeviceKind::Desktop => mc::DeviceKind::Desktop,
            DeviceKind::Phone => mc::DeviceKind::Phone,
            DeviceKind::Bot => mc::DeviceKind::Bot,
        }
    }
}

impl From<mc::AccountSummary> for AccountSummary {
    fn from(a: mc::AccountSummary) -> Self {
        Self {
            account_id: bytes(a.account_id),
            email: a.email,
            device_id: bytes(a.device_id),
            device_kind: a.device_kind.into(),
            display_name: a.display_name,
        }
    }
}

impl From<mc::ContactState> for ContactState {
    fn from(s: mc::ContactState) -> Self {
        match s {
            mc::ContactState::Incoming => ContactState::Incoming,
            mc::ContactState::Outgoing => ContactState::Outgoing,
            mc::ContactState::Accepted => ContactState::Accepted,
            mc::ContactState::Blocked => ContactState::Blocked,
        }
    }
}

impl From<mc::ProfileView> for ProfileView {
    fn from(p: mc::ProfileView) -> Self {
        Self {
            display_name: p.display_name,
            avatar: p.avatar,
            personal_message: p.personal_message,
            away_message: p.away_message,
        }
    }
}

#[allow(clippy::needless_update)] // tolerate fields added to msv-core inputs
impl From<ProfileInput> for mc::ProfileInput {
    fn from(p: ProfileInput) -> Self {
        Self {
            display_name: p.display_name,
            avatar: p.avatar,
            personal_message: p.personal_message,
            away_message: p.away_message,
            ..Default::default()
        }
    }
}

impl From<mc::PresenceState> for PresenceState {
    fn from(s: mc::PresenceState) -> Self {
        match s {
            mc::PresenceState::Active => PresenceState::Active,
            mc::PresenceState::Idle => PresenceState::Idle,
            mc::PresenceState::Offline => PresenceState::Offline,
        }
    }
}

impl From<PresenceState> for mc::PresenceState {
    fn from(s: PresenceState) -> Self {
        match s {
            PresenceState::Active => mc::PresenceState::Active,
            PresenceState::Idle => mc::PresenceState::Idle,
            PresenceState::Offline => mc::PresenceState::Offline,
        }
    }
}

impl From<mc::PresenceView> for PresenceView {
    fn from(p: mc::PresenceView) -> Self {
        Self {
            overall: p.overall.into(),
            device: p.device.map(Into::into),
            busy: p.busy,
            last_seen: p.last_seen.map(|s| match s {
                mc::LastSeen::Today => LastSeen::Today,
                mc::LastSeen::ThisWeek => LastSeen::ThisWeek,
            }),
        }
    }
}

impl From<mc::ContactView> for ContactView {
    fn from(c: mc::ContactView) -> Self {
        Self {
            account_id: bytes(c.account_id),
            email: c.email,
            state: c.state.into(),
            nickname: c.nickname,
            profile: c.profile.map(Into::into),
            presence: c.presence.into(),
            verified: c.verified,
            key_changed: c.key_changed,
            active_alerts: c.active_alerts,
            urgent_allowed: c.urgent_allowed,
        }
    }
}

impl From<mc::InviteLink> for InviteLink {
    fn from(i: mc::InviteLink) -> Self {
        Self {
            url: i.url,
            expires_at: i.expires_at,
        }
    }
}

impl From<mc::BuddyGroup> for BuddyGroup {
    fn from(g: mc::BuddyGroup) -> Self {
        Self {
            id: bytes(g.id),
            name: g.name,
            members: g.members.into_iter().map(bytes).collect(),
            position: g.position,
        }
    }
}

impl TryFrom<BuddyGroup> for mc::BuddyGroup {
    type Error = CoreError;
    fn try_from(g: BuddyGroup) -> Result<Self, CoreError> {
        Ok(Self {
            id: id(&g.id, "buddy group id")?,
            name: g.name,
            members: ids(&g.members, "account id")?,
            position: g.position,
        })
    }
}

impl From<mc::Settings> for Settings {
    fn from(s: mc::Settings) -> Self {
        Self {
            read_receipts: s.read_receipts,
            typing_indicators: s.typing_indicators,
            nudges: s.nudges,
            sounds: s.sounds,
            discoverable: s.discoverable,
            link_previews: s.link_previews,
            auto_download_unmetered: s.auto_download_unmetered,
            auto_download_metered: s.auto_download_metered,
        }
    }
}

#[allow(clippy::needless_update)]
impl From<Settings> for mc::Settings {
    fn from(s: Settings) -> Self {
        Self {
            read_receipts: s.read_receipts,
            typing_indicators: s.typing_indicators,
            nudges: s.nudges,
            sounds: s.sounds,
            discoverable: s.discoverable,
            link_previews: s.link_previews,
            auto_download_unmetered: s.auto_download_unmetered,
            auto_download_metered: s.auto_download_metered,
        }
    }
}

impl From<mc::ConversationKind> for ConversationKind {
    fn from(k: mc::ConversationKind) -> Self {
        match k {
            mc::ConversationKind::Dm => ConversationKind::Dm,
            mc::ConversationKind::Group => ConversationKind::Group,
            mc::ConversationKind::SelfGroup => ConversationKind::SelfGroup,
        }
    }
}

impl From<mc::Role> for Role {
    fn from(r: mc::Role) -> Self {
        match r {
            mc::Role::Admin => Role::Admin,
            mc::Role::Member => Role::Member,
        }
    }
}

impl From<mc::ChatState> for ChatState {
    fn from(s: mc::ChatState) -> Self {
        Self {
            archived: s.archived,
            pinned: s.pinned,
            marked_unread: s.marked_unread,
            muted: s.muted,
        }
    }
}

#[allow(clippy::needless_update)]
impl From<ChatState> for mc::ChatState {
    fn from(s: ChatState) -> Self {
        Self {
            archived: s.archived,
            pinned: s.pinned,
            marked_unread: s.marked_unread,
            muted: s.muted,
            ..Default::default()
        }
    }
}

impl From<mc::ConversationView> for ConversationView {
    fn from(c: mc::ConversationView) -> Self {
        Self {
            id: bytes(c.id),
            kind: c.kind.into(),
            title: c.title,
            avatar: c.avatar,
            unread: c.unread,
            last_message: c.last_message.map(Into::into),
            state: c.state.into(),
            disappear_after_s: c.disappear_after_s,
            members: c.members,
            my_role: c.my_role.into(),
            peer: c.peer.map(bytes),
            read_up_to: c.read_up_to.map(bytes),
            group_admission: c.group_admission.map(|a| GroupAdmission {
                token: a.token,
                state: match a.state {
                    mc::GroupAdmissionState::Waiting => GroupAdmissionState::Waiting,
                    mc::GroupAdmissionState::Checking => GroupAdmissionState::Checking,
                    mc::GroupAdmissionState::Denied => GroupAdmissionState::Denied,
                    mc::GroupAdmissionState::Expired => GroupAdmissionState::Expired,
                    mc::GroupAdmissionState::Failed => GroupAdmissionState::Failed,
                },
            }),
        }
    }
}

impl From<mc::MessageStatus> for MessageStatus {
    fn from(s: mc::MessageStatus) -> Self {
        match s {
            mc::MessageStatus::Queued => MessageStatus::Queued,
            mc::MessageStatus::Sent => MessageStatus::Sent,
            mc::MessageStatus::Delivered => MessageStatus::Delivered,
            mc::MessageStatus::Read => MessageStatus::Read,
            mc::MessageStatus::Failed => MessageStatus::Failed,
        }
    }
}

fn system(kind: SystemEventKind) -> SystemEvent {
    SystemEvent {
        kind,
        by: None,
        who: None,
        name: None,
        device_kind: None,
        seconds: None,
        admin: None,
    }
}

/// `None` for system events this bridge doesn't know yet.
fn system_event(e: mc::SystemEvent) -> Option<SystemEvent> {
    use mc::SystemEvent as S;
    let ev = match e {
        S::MemberAdded { by, who } => SystemEvent {
            by: Some(bytes(by)),
            who: Some(bytes(who)),
            ..system(SystemEventKind::MemberAdded)
        },
        S::MemberRemoved { by, who } => SystemEvent {
            by: Some(bytes(by)),
            who: Some(bytes(who)),
            ..system(SystemEventKind::MemberRemoved)
        },
        S::MemberLeft { who } => SystemEvent {
            who: Some(bytes(who)),
            ..system(SystemEventKind::MemberLeft)
        },
        S::Renamed { by, name } => SystemEvent {
            by: Some(bytes(by)),
            name: Some(name),
            ..system(SystemEventKind::Renamed)
        },
        S::DeviceAdded { who, kind } => SystemEvent {
            who: Some(bytes(who)),
            device_kind: Some(kind.into()),
            ..system(SystemEventKind::DeviceAdded)
        },
        S::KeyChanged { who } => SystemEvent {
            who: Some(bytes(who)),
            ..system(SystemEventKind::KeyChanged)
        },
        S::DisappearingChanged { by, seconds } => SystemEvent {
            by: Some(bytes(by)),
            seconds: Some(seconds),
            ..system(SystemEventKind::DisappearingChanged)
        },
        S::AdminChanged { by, who, admin } => SystemEvent {
            by: Some(bytes(by)),
            who: Some(bytes(who)),
            admin: Some(admin),
            ..system(SystemEventKind::AdminChanged)
        },
        S::AvatarChanged { by } => SystemEvent {
            by: Some(bytes(by)),
            ..system(SystemEventKind::AvatarChanged)
        },
        #[allow(unreachable_patterns)]
        _ => return None,
    };
    Some(ev)
}

impl From<mc::AttachmentKind> for AttachmentKind {
    fn from(k: mc::AttachmentKind) -> Self {
        match k {
            mc::AttachmentKind::File => AttachmentKind::File,
            mc::AttachmentKind::Image => AttachmentKind::Image,
            mc::AttachmentKind::VoiceNote => AttachmentKind::VoiceNote,
            mc::AttachmentKind::VideoNote => AttachmentKind::VideoNote,
            mc::AttachmentKind::Video => AttachmentKind::Video,
        }
    }
}

impl From<AttachmentKind> for mc::AttachmentKind {
    fn from(k: AttachmentKind) -> Self {
        match k {
            AttachmentKind::File => mc::AttachmentKind::File,
            AttachmentKind::Image => mc::AttachmentKind::Image,
            AttachmentKind::VoiceNote => mc::AttachmentKind::VoiceNote,
            AttachmentKind::VideoNote => mc::AttachmentKind::VideoNote,
            AttachmentKind::Video => mc::AttachmentKind::Video,
        }
    }
}

impl From<mc::AttachmentView> for AttachmentView {
    fn from(a: mc::AttachmentView) -> Self {
        Self {
            blob_id: bytes(a.blob_id),
            mime_type: a.mime_type,
            size: a.size,
            file_name: a.file_name,
            thumbnail: a.thumbnail,
            width: a.width,
            height: a.height,
            kind: a.kind.into(),
            duration_ms: a.duration_ms,
            waveform: a.waveform,
            caption: a.caption,
            dangerous: a.dangerous,
        }
    }
}

impl From<mc::LinkPreviewView> for LinkPreviewView {
    fn from(lp: mc::LinkPreviewView) -> Self {
        Self {
            url: lp.url,
            title: lp.title,
            description: lp.description,
            site_name: lp.site_name,
            thumbnail: lp.thumbnail,
        }
    }
}

impl From<LinkPreviewView> for mc::LinkPreviewView {
    fn from(lp: LinkPreviewView) -> Self {
        Self {
            url: lp.url,
            title: lp.title,
            description: lp.description,
            site_name: lp.site_name,
            thumbnail: lp.thumbnail,
        }
    }
}

impl From<mc::MessageBody> for MessageBody {
    fn from(b: mc::MessageBody) -> Self {
        let body = |kind| MessageBody {
            kind,
            text: String::new(),
            markdown: false,
            link_preview: None,
            attachment: None,
            system: None,
            gif_id: None,
            location: None,
            view_once_kind: None,
            view_once_available: false,
            batch_attachments: Vec::new(),
        };
        match b {
            mc::MessageBody::Text {
                body: text,
                markdown,
                link_preview,
            } => MessageBody {
                text,
                markdown,
                link_preview: link_preview.map(Into::into),
                ..body(MessageBodyKind::Text)
            },
            mc::MessageBody::Attachment(a) => MessageBody {
                attachment: Some(a.into()),
                ..body(MessageBodyKind::Attachment)
            },
            mc::MessageBody::GiphyGif(gif_id) => MessageBody {
                gif_id: Some(gif_id),
                ..body(MessageBodyKind::GiphyGif)
            },
            mc::MessageBody::Location(location) => MessageBody {
                location: Some(LocationView {
                    latitude_e7: location.latitude_e7,
                    longitude_e7: location.longitude_e7,
                    session_id: location.session_id.map(bytes),
                    expires_at: location.expires_at,
                }),
                ..body(MessageBodyKind::Location)
            },
            mc::MessageBody::BatchAttachments(entries) => MessageBody {
                batch_attachments: entries
                    .into_iter()
                    .map(|entry| BatchAttachmentView {
                        index: entry.index,
                        attachment: entry.attachment.into(),
                    })
                    .collect(),
                ..body(MessageBodyKind::BatchAttachments)
            },
            mc::MessageBody::ViewOnce(media) => MessageBody {
                view_once_kind: Some(media.kind.into()),
                view_once_available: media.available,
                ..body(MessageBodyKind::ViewOnce)
            },
            mc::MessageBody::SharedObject => body(MessageBodyKind::SharedObject),
            mc::MessageBody::Nudge => body(MessageBodyKind::Nudge),
            mc::MessageBody::System(e) => match system_event(e) {
                Some(e) => MessageBody {
                    system: Some(e),
                    ..body(MessageBodyKind::System)
                },
                None => body(MessageBodyKind::Unsupported),
            },
            #[allow(unreachable_patterns)]
            _ => body(MessageBodyKind::Unsupported),
        }
    }
}

impl From<mc::QuotedView> for QuotedView {
    fn from(q: mc::QuotedView) -> Self {
        Self {
            message_id: bytes(q.id),
            sender: bytes(q.sender),
            snippet: q.preview,
            deleted: q.deleted,
            unavailable: q.unavailable,
        }
    }
}

impl From<mc::EditView> for EditView {
    fn from(e: mc::EditView) -> Self {
        Self {
            body: e.body,
            markdown: e.markdown,
            edited_at: e.edited_at,
        }
    }
}

impl From<mc::ReactionView> for ReactionView {
    fn from(r: mc::ReactionView) -> Self {
        Self {
            emoji: r.emoji,
            by: r.accounts.into_iter().map(bytes).collect(),
        }
    }
}

impl From<mc::Mention> for Mention {
    fn from(m: mc::Mention) -> Self {
        Self {
            account_id: bytes(m.account_id),
            start: m.start,
            length: m.length,
        }
    }
}

impl TryFrom<Mention> for mc::Mention {
    type Error = CoreError;
    fn try_from(m: Mention) -> Result<Self, CoreError> {
        Ok(Self {
            account_id: id(&m.account_id, "mention account id")?,
            start: m.start,
            length: m.length,
        })
    }
}

impl From<mc::MessageView> for MessageView {
    fn from(m: mc::MessageView) -> Self {
        Self {
            id: bytes(m.id),
            conv: bytes(m.conv),
            sender: bytes(m.sender),
            sent_at: m.sent_at,
            received_at: m.received_at,
            body: m.body.into(),
            status: m.status.into(),
            edited: m.edited,
            deleted: m.deleted,
            reply_to: m.reply_to.map(Into::into),
            reactions: m.reactions.into_iter().map(Into::into).collect(),
            mentions: m.mentions.into_iter().map(Into::into).collect(),
            urgent: m.urgent,
            expires_at: m.expires_at,
        }
    }
}

impl TryFrom<SendText> for mc::SendText {
    type Error = CoreError;
    #[allow(clippy::needless_update)]
    fn try_from(t: SendText) -> Result<Self, CoreError> {
        Ok(Self {
            body: t.body,
            markdown: t.markdown,
            reply_to: opt_id(t.reply_to, "reply_to")?,
            mentions: t
                .mentions
                .into_iter()
                .map(TryInto::try_into)
                .collect::<Result<_, _>>()?,
            urgent: t.urgent,
            silent: t.silent,
            link_preview: t.link_preview.map(Into::into),
        })
    }
}

impl TryFrom<SendAttachment> for mc::SendAttachment {
    type Error = CoreError;
    fn try_from(a: SendAttachment) -> Result<Self, CoreError> {
        Ok(Self {
            kind: a.kind.into(),
            file_name: a.file_name,
            mime_type: a.mime_type,
            data: a.data,
            thumbnail: a.thumbnail,
            width: a.width,
            height: a.height,
            duration_ms: a.duration_ms,
            waveform: a.waveform,
            caption: a.caption,
            reply_to: opt_id(a.reply_to, "reply_to")?,
            urgent: a.urgent,
            silent: a.silent,
        })
    }
}

impl From<MediaFilter> for mc::MediaFilter {
    fn from(f: MediaFilter) -> Self {
        match f {
            MediaFilter::All => mc::MediaFilter::All,
            MediaFilter::Media => mc::MediaFilter::Media,
            MediaFilter::Files => mc::MediaFilter::Files,
            MediaFilter::Voice => mc::MediaFilter::Voice,
        }
    }
}

impl From<PushMode> for mc::PushMode {
    fn from(m: PushMode) -> Self {
        match m {
            PushMode::None => mc::PushMode::None,
            PushMode::BuiltIn => mc::PushMode::BuiltIn,
            PushMode::External => mc::PushMode::External,
        }
    }
}

impl From<mc::PushMode> for PushMode {
    fn from(m: mc::PushMode) -> Self {
        match m {
            mc::PushMode::None => PushMode::None,
            mc::PushMode::BuiltIn => PushMode::BuiltIn,
            mc::PushMode::External => PushMode::External,
        }
    }
}

impl From<PushConfig> for mc::PushConfig {
    fn from(c: PushConfig) -> Self {
        Self {
            mode: c.mode.into(),
            endpoint: c.endpoint,
            p256dh: c.p256dh,
            auth: c.auth,
        }
    }
}

impl From<mc::PushConfigInfo> for PushConfigInfo {
    fn from(i: mc::PushConfigInfo) -> Self {
        Self {
            mode: i.mode.into(),
            vapid_public_key: i.vapid_public_key,
            endpoint_base: i.endpoint_base,
        }
    }
}

impl From<mc::UpAppRegistration> for UpAppRegistration {
    fn from(r: mc::UpAppRegistration) -> Self {
        Self {
            token: r.token,
            endpoint: r.endpoint,
            vapid_public_key: r.vapid_public_key,
        }
    }
}

impl From<mc::BackupInfo> for BackupInfo {
    fn from(b: mc::BackupInfo) -> Self {
        Self {
            created_at: b.created_at,
            size: b.size,
        }
    }
}

impl From<mc::SearchHit> for SearchHit {
    fn from(h: mc::SearchHit) -> Self {
        Self {
            conv: bytes(h.conv),
            message_id: bytes(h.message.id),
            sender: bytes(h.message.sender),
            sent_at: h.message.sent_at,
            snippet: h.snippet,
        }
    }
}

impl From<mc::MemberView> for MemberView {
    fn from(m: mc::MemberView) -> Self {
        Self {
            account_id: bytes(m.account_id),
            role: m.role.into(),
            devices: m.devices.into_iter().map(Into::into).collect(),
            display_name: m.display_name,
        }
    }
}

impl From<mc::DeviceView> for DeviceView {
    fn from(d: mc::DeviceView) -> Self {
        Self {
            device_id: bytes(d.device_id),
            kind: d.kind.into(),
            name: d.name,
            current: d.this_device,
            linked_at: d.created_at,
            last_active_at: (d.last_seen > 0).then_some(d.last_seen),
        }
    }
}

impl From<mc::LinkSession> for LinkSession {
    fn from(l: mc::LinkSession) -> Self {
        Self {
            qr: (!l.qr.is_empty()).then_some(l.qr),
        }
    }
}

impl From<mc::SafetyNumber> for SafetyNumber {
    fn from(s: mc::SafetyNumber) -> Self {
        Self {
            digits: s.digits,
            qr: s.qr,
        }
    }
}

impl TryFrom<Anchor> for mc::Anchor {
    type Error = CoreError;
    fn try_from(a: Anchor) -> Result<Self, CoreError> {
        match (a.message_id, a.at_time) {
            (Some(m), _) => Ok(mc::Anchor::Message(id(&m, "anchor message id")?)),
            (None, Some(t)) => Ok(mc::Anchor::Time(t)),
            (None, None) => Err(CoreError::invalid("anchor needs a message id or a time")),
        }
    }
}

fn event(kind: CoreEventKind) -> CoreEvent {
    CoreEvent {
        kind,
        connection: None,
        retry_in_ms: None,
        account_id: None,
        presence: None,
        device: None,
        conv: None,
        message: None,
        message_id: None,
        title: None,
        body: None,
        stage: None,
        error: None,
        detail: None,
        payload: None,
        flag: false,
    }
}

/// `None` for events this bridge doesn't know yet.
pub(crate) fn core_event(e: mc::Event) -> Option<CoreEvent> {
    use CoreEventKind as K;
    use mc::Event as E;
    let ev = match e {
        E::Connection(s) => {
            let (state, retry) = match s {
                mc::ConnectionState::Connecting => (ConnectionState::Connecting, None),
                mc::ConnectionState::Online => (ConnectionState::Online, None),
                mc::ConnectionState::Offline { retry_in_ms } => (
                    ConnectionState::Offline,
                    Some(u32::try_from(retry_in_ms).unwrap_or(u32::MAX)),
                ),
            };
            CoreEvent {
                connection: Some(state),
                retry_in_ms: retry,
                ..event(K::Connection)
            }
        }
        E::ContactsChanged => event(K::ContactsChanged),
        E::PresenceChanged {
            account_id,
            presence,
        } => CoreEvent {
            account_id: Some(bytes(account_id)),
            presence: Some(presence.into()),
            ..event(K::PresenceChanged)
        },
        E::ActiveAlert { account_id, device } => CoreEvent {
            account_id: Some(bytes(account_id)),
            device: Some(device.into()),
            ..event(K::ActiveAlert)
        },
        E::ConversationsChanged => event(K::ConversationsChanged),
        E::MessageAdded { conv, message } => CoreEvent {
            conv: Some(bytes(conv)),
            message: Some(message.into()),
            ..event(K::MessageAdded)
        },
        E::MessageUpdated { conv, message } => CoreEvent {
            conv: Some(bytes(conv)),
            message: Some(message.into()),
            ..event(K::MessageUpdated)
        },
        E::MessageRemoved { conv, message_id } => CoreEvent {
            conv: Some(bytes(conv)),
            message_id: Some(bytes(message_id)),
            ..event(K::MessageRemoved)
        },
        E::Typing {
            conv,
            account_id,
            typing,
        } => CoreEvent {
            conv: Some(bytes(conv)),
            account_id: Some(bytes(account_id)),
            flag: typing,
            ..event(K::Typing)
        },
        E::Nudge { conv, account_id } => CoreEvent {
            conv: Some(bytes(conv)),
            account_id: Some(bytes(account_id)),
            ..event(K::Nudge)
        },
        E::Notify {
            conv,
            message_id,
            title,
            body,
            urgent,
        } => CoreEvent {
            conv: Some(bytes(conv)),
            message_id: Some(bytes(message_id)),
            title: Some(title),
            body: Some(body),
            flag: urgent,
            ..event(K::Notify)
        },
        E::KeyChanged { account_id } => CoreEvent {
            account_id: Some(bytes(account_id)),
            ..event(K::KeyChanged)
        },
        E::LinkProgress { stage, done, error } => CoreEvent {
            stage: Some(stage),
            flag: done,
            error,
            ..event(K::LinkProgress)
        },
        E::NotificationCleared { conv, up_to } => CoreEvent {
            conv: Some(bytes(conv)),
            message_id: Some(bytes(up_to)),
            ..event(K::NotificationCleared)
        },
        E::DeviceRevoked => event(K::DeviceRevoked),
        E::IntegrityWarning { conv, detail } => CoreEvent {
            conv: Some(bytes(conv)),
            detail: Some(detail),
            ..event(K::IntegrityWarning)
        },
        E::PushWake { token, payload } => CoreEvent {
            detail: Some(token),
            payload: Some(payload),
            ..event(K::PushWake)
        },
        E::AccountDeleted => event(K::AccountDeleted),
        #[allow(unreachable_patterns)]
        _ => return None,
    };
    Some(ev)
}
