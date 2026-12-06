//! Incoming application content (after MLS decryption and sender verification):
//! messages and notes to self, edits (F047), deletes for everyone (F048), nudges
//! (F027), typing (F026), read receipts (F070), profile keys (DMs, groups and our
//! own devices) and self-group sync. Runs inside the delivery's transaction.
//!
//! Notifications (F032, F051, F150, F153) are decided here, see [`notify_decision`]
//! and [`notify_delay_ms`].

use msv_proto::content::{self, Content, receipt, self_sync};
use msv_proto::wire;
use prost::Message as _;
use rusqlite::Connection as Sql;
use sha2::{Digest, Sha256};

use crate::api::types::{Event, MessageStatus};
use crate::contacts;
use crate::keys::{Id, VerifiedCert, id_from};
use crate::messages::{self, Kind, NewMessage};
use crate::mls::MlsError;
use crate::profile;
use crate::selfsync;
use crate::storage::Identity;
use crate::storage::mls::MlsProvider;
use crate::sync::{Live, PendingNotify};

/// Typing indicators expire this long after the last refresh.
pub const TYPING_TTL_MS: i64 = 8_000;
/// Nudges from one sender closer together than this are ignored.
pub const NUDGE_MIN_INTERVAL_MS: i64 = 10_000;
/// F150: a device that isn't ACTIVE holds notifications this long, so that one of
/// our ACTIVE devices reading the message first suppresses them.
pub const NOTIFY_DELAY_MS: i64 = 3_000;

/// What the notification policy decides on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NotifyFacts {
    /// The conversation is muted (chat state; for DMs also the contact's mute).
    pub muted: bool,
    /// Our account is Busy.
    pub busy: bool,
    /// The sender marked the message silent (F051).
    pub silent: bool,
    /// The sender marked the message urgent (F051).
    pub urgent: bool,
    /// The sender is in our `urgent_allowed` list (`allow_urgent`).
    pub urgent_allowed: bool,
    /// The message mentions us (F045).
    pub mentions_me: bool,
}

/// The notification policy; the core decides so every app behaves the same.
/// `None`: no notification. `Some(urgent)`: notify; `urgent` means the message
/// overrode mute/Busy (the app may use a stronger alert).
///
/// - Silent messages never notify.
/// - Urgent messages from senders we allowed notify even when muted or Busy;
///   urgent messages from anyone else are treated as normal ones.
/// - Busy silences everything else.
/// - A mute is bypassed by a mention of us (a simple "mentions only" mute).
pub fn notify_decision(f: NotifyFacts) -> Option<bool> {
    if f.silent {
        return None;
    }
    if f.urgent && f.urgent_allowed {
        return Some(true);
    }
    if f.busy || (f.muted && !f.mentions_me) {
        return None;
    }
    Some(false)
}

/// F150: how long to hold a notification on this device (0 if it's ACTIVE).
pub fn notify_delay_ms(device_active: bool) -> i64 {
    if device_active { 0 } else { NOTIFY_DELAY_MS }
}

pub(crate) struct Ctx<'a> {
    pub c: &'a Sql,
    pub id: &'a Identity,
    pub live: &'a mut Live,
    pub now: i64,
    pub evs: &'a mut Vec<Event>,
}

pub(crate) struct Msg<'a> {
    pub gid: Id,
    pub conv_kind: i64,
    pub peer: Option<Id>,
    pub sender: &'a VerifiedCert,
    /// Serialized Content as received (unknown fields preserved).
    pub raw: &'a [u8],
    pub content: &'a Content,
    pub group_seq: u64,
    /// The authenticated MLS epoch of a durable group application, not its wire epoch.
    pub receipt_epoch: Option<u64>,
    pub can_queue_delivered: bool,
    pub shared_scope: Option<([u8; 32], Vec<u8>)>,
}

fn rejected(e: crate::error::CoreError) -> MlsError {
    MlsError::Rejected(e.message)
}

pub(crate) fn application(
    cx: &mut Ctx<'_>,
    p: &MlsProvider<'_>,
    m: &Msg<'_>,
) -> Result<(), MlsError> {
    let me = cx.id.account_id;
    let from = m.sender.account_id;
    let outgoing = from == me;
    let in_self = m.conv_kind == messages::CONV_SELF;
    // The server already drops application messages from accounts we blocked.
    if !outgoing && contacts::state_of(cx.c, &from)? == Some(wire::ContactState::Blocked) {
        tracing::debug!("dropping content from a blocked account");
        return Ok(());
    }
    if crate::view_once::has_view_once_tag(m.raw).map_err(rejected)? {
        let Some(content::content::Body::ViewOnce(v)) = &m.content.body else {
            return Err(MlsError::Rejected("ambiguous view-once content".into()));
        };
        if in_self || m.group_seq == 0 || !crate::view_once::valid_payload(v) {
            return Err(MlsError::Rejected("invalid view-once content".into()));
        }
    }
    use crate::api::shared_objects as shared;
    let shared_tag = shared::body_tag(m.raw).map_err(rejected)?;
    let kind = messages::classify(m.content);
    let expected_tag = match kind {
        Kind::SharedObjectCreate => Some(41),
        Kind::SharedObjectUpdate => Some(42),
        Kind::SharedObjectRepair => Some(shared::REPAIR_TAG),
        _ => None,
    };
    if expected_tag != shared_tag {
        return Err(MlsError::Rejected("ambiguous shared object content".into()));
    }
    if let Some(content::content::Body::WebxdcUpdate(update)) = &m.content.body {
        if !in_self || outgoing {
            crate::webxdc::updates::receive(
                cx.c,
                &m.gid,
                &m.sender.device_id,
                m.content,
                update,
                cx.now,
            )
            .map_err(rejected)?;
        }
        return Ok(());
    }
    match kind {
        Kind::SharedObjectCreate | Kind::SharedObjectUpdate | Kind::SharedObjectRepair => {
            let (scope, aik) = m.shared_scope.as_ref().ok_or_else(|| {
                MlsError::Rejected("shared object outside the active MLS epoch".into())
            })?;
            match m.content.body.as_ref() {
                Some(content::content::Body::SharedObjectCreate(create)) => {
                    let mid = id_from(&m.content.id, "shared object id").map_err(rejected)?;
                    if shared::receive_create(cx.c, &m.gid, mid, from, aik, *scope, &create.change)
                        .map_err(rejected)?
                    {
                        displayed(cx, m, outgoing, false)?;
                    }
                }
                Some(content::content::Body::SharedObjectUpdate(update)) => {
                    let mid = id_from(&update.object_id, "shared object id").map_err(rejected)?;
                    if let Some(event) = shared::receive_update(
                        cx.c,
                        &m.gid,
                        mid,
                        from,
                        aik,
                        *scope,
                        &update.change,
                        cx.now,
                    )
                    .map_err(rejected)?
                    {
                        cx.evs.push(event);
                    }
                }
                Some(content::content::Body::SharedObjectRepair(repair)) => {
                    let mid = id_from(&repair.object_id, "shared object id").map_err(rejected)?;
                    if let Some(event) = shared::receive_repair(
                        cx.c,
                        &m.gid,
                        mid,
                        from,
                        aik,
                        *scope,
                        &repair.sealed_edits,
                        cx.now,
                    )
                    .map_err(rejected)?
                    {
                        cx.evs.push(event);
                    }
                }
                _ => unreachable!(),
            }
        }
        Kind::Typing(started) => {
            if !outgoing && !in_self {
                typing(cx, m.gid, from, started);
            }
        }
        Kind::Receipt(r) => {
            if outgoing || in_self {
                return Ok(());
            }
            let views = if r.r#type == receipt::Type::Delivered as i32 {
                let Some(epoch) = m.receipt_epoch else {
                    return Ok(());
                };
                messages::apply_group_delivered_receipt(
                    cx.c,
                    &m.gid,
                    &from,
                    &r.delivered_targets,
                    m.group_seq,
                    epoch,
                    cx.now,
                )?
            } else if r.r#type == receipt::Type::Read as i32 {
                // Reciprocal (F070): with our read receipts off we don't show others'.
                if !selfsync::content_settings(cx.c)?.read_receipts {
                    return Ok(());
                }
                if m.conv_kind == messages::CONV_GROUP {
                    // Legacy receipts name only an upper bound. In a group we
                    // can safely credit that exact message, not its predecessors.
                    let ids = if r.read_message_ids.is_empty() {
                        std::slice::from_ref(&r.up_to_id)
                    } else {
                        &r.read_message_ids
                    };
                    messages::apply_group_read_receipt(cx.c, &m.gid, &from, ids, m.group_seq)?
                } else if let Ok(up_to) = id_from(&r.up_to_id, "receipt") {
                    messages::apply_receipt(cx.c, &m.gid, &up_to)?
                } else {
                    vec![]
                }
            } else {
                return Ok(());
            };
            for view in views {
                cx.evs.push(Event::MessageUpdated {
                    conv: m.gid,
                    message: view,
                });
            }
        }
        Kind::ProfileKey(k) => profile_key(cx, m, &k)?,
        Kind::SelfSync(s) => {
            if outgoing && in_self {
                self_sync(cx, p, m, s.item)?;
            } else {
                tracing::warn!("self sync outside our self group; ignored");
            }
        }
        Kind::Reaction(r) => {
            if in_self {
                return Ok(());
            }
            let Ok(target) = id_from(&r.target_id, "reaction target") else {
                return Ok(());
            };
            if messages::target(cx.c, &m.gid, &target)?.is_none_or(|t| t.deleted || t.system) {
                return Ok(());
            }
            if messages::apply_reaction(
                cx.c,
                &m.gid,
                &target,
                &from,
                &r.emoji,
                r.remove,
                m.content.sent_at_ms,
            )? && let Some(view) = messages::get_message(cx.c, &m.gid, &target)?
            {
                cx.evs.push(Event::MessageUpdated {
                    conv: m.gid,
                    message: view,
                });
            }
        }
        Kind::Edit(_) => {
            // The MLS-authenticated sender must be the original sender.
            if let Some(view) = messages::apply_edit(cx.c, &m.gid, &from, m.raw, m.content)? {
                cx.evs.push(Event::MessageUpdated {
                    conv: m.gid,
                    message: view,
                });
                cx.evs.push(Event::ConversationsChanged);
            }
        }
        Kind::Delete(d) => {
            if let Some(view) =
                messages::apply_delete(cx.c, &m.gid, &from, &d.target_id, m.content.sent_at_ms)?
            {
                cx.evs.push(Event::MessageUpdated {
                    conv: m.gid,
                    message: view,
                });
                cx.evs.push(Event::ConversationsChanged);
            }
        }
        Kind::GroupAvatar(a) => {
            // Shown only if GroupMeta (changed by an admin's commit) names its hash.
            if m.conv_kind == messages::CONV_GROUP
                && !a.image.is_empty()
                && a.image.len() <= crate::groups::MAX_AVATAR_BYTES
            {
                let sha = Sha256::digest(&a.image);
                if messages::store_group_avatar(cx.c, &m.gid, &sha, &a.image)? {
                    cx.evs.push(Event::ConversationsChanged);
                }
            }
        }
        Kind::Ignored => tracing::debug!("content type not handled yet"),
        k @ (Kind::Displayed | Kind::Nudge) => {
            let nudge = matches!(k, Kind::Nudge);
            // Notes to self (F038): text from our own devices only, no nudges.
            if in_self && (nudge || !outgoing) {
                tracing::debug!("chat content in the self group that isn't a note; ignored");
                return Ok(());
            }
            if nudge && !outgoing && !accept_nudge(cx, from)? {
                return Ok(());
            }
            displayed(cx, m, outgoing, nudge)?;
        }
    }
    Ok(())
}

/// Profile keys: a contact's (in our DM), a group co-member's (in a group, so
/// that members who aren't contacts get names, F087-style), or ours from another
/// of our devices (self group).
fn profile_key(
    cx: &mut Ctx<'_>,
    m: &Msg<'_>,
    k: &msv_proto::content::ProfileKey,
) -> Result<(), MlsError> {
    let me = cx.id.account_id;
    let from = m.sender.account_id;
    let in_self = m.conv_kind == messages::CONV_SELF;
    if from == me {
        let (_, had) = profile::my_key(cx.c)?;
        if in_self && profile::adopt_my_key(cx.c, &k.key, k.version)? {
            cx.live.fetch_profiles.insert(me);
            if had == 0 {
                // A device linked by an old client (no key version): our other
                // devices already gave this key to every contact.
                cx.c.execute(
                    "UPDATE conversations SET profile_key_sent = ?",
                    [k.version as i64],
                )?;
            }
        }
        return Ok(());
    }
    let stored = if m.peer == Some(from) {
        profile::store_contact_key(cx.c, &from, &k.key, k.version)?
    } else if m.conv_kind == messages::CONV_GROUP {
        profile::store_member_key(cx.c, &from, &k.key, k.version)?
    } else {
        false
    };
    if stored {
        cx.live.fetch_profiles.insert(from);
        if profile::refresh_contact(cx.c, &from)? {
            cx.evs.push(Event::ContactsChanged);
        }
    }
    Ok(())
}

/// F027: ignore nudges when they're switched off or come too often.
fn accept_nudge(cx: &mut Ctx<'_>, from: Id) -> Result<bool, MlsError> {
    if !selfsync::content_settings(cx.c)?.nudges {
        return Ok(false);
    }
    if let Some(last) = cx.live.nudges_in.get(&from)
        && cx.now - last < NUDGE_MIN_INTERVAL_MS
    {
        tracing::debug!("nudge too soon after the previous one; ignored");
        return Ok(false);
    }
    cx.live.nudges_in.insert(from, cx.now);
    Ok(true)
}

fn typing(cx: &mut Ctx<'_>, conv: Id, account: Id, started: bool) {
    let key = (conv, account);
    let was = cx.live.typing_in.contains_key(&key);
    if started {
        cx.live.typing_in.insert(key, cx.now + TYPING_TTL_MS);
    } else {
        cx.live.typing_in.remove(&key);
    }
    if was != started {
        cx.evs.push(Event::Typing {
            conv,
            account_id: account,
            typing: started,
        });
    }
}

fn displayed(cx: &mut Ctx<'_>, m: &Msg<'_>, outgoing: bool, nudge: bool) -> Result<(), MlsError> {
    match m.content.body.as_ref() {
        Some(msv_proto::content::content::Body::GiphyGif(gif))
            if !crate::api::rich_content::valid_gif_id(&gif.id) =>
        {
            return Ok(());
        }
        Some(msv_proto::content::content::Body::SharedLocation(location))
            if crate::api::rich_content::location_view(location).is_none()
                || crate::api::rich_content::live_expiry(
                    location,
                    m.content.sent_at_ms,
                    cx.now,
                )
                .is_some_and(|expires| expires <= cx.now) =>
        {
            return Ok(());
        }
        _ => {}
    }
    let mid = id_from(&m.content.id, "content id").map_err(rejected)?;
    let from = m.sender.account_id;
    let clean = if crate::view_once::is_body(m.content) {
        if !crate::view_once::remember_received(cx.c, &m.gid, &mid)? {
            return Ok(());
        }
        // This account's other devices only get a non-openable sender placeholder.
        outgoing.then(|| {
            crate::view_once::placeholder(m.content)
                .unwrap()
                .encode_to_vec()
        })
    } else if matches!(
        m.content.body,
        Some(content::content::Body::SharedObjectCreate(_))
    ) {
        Some(crate::api::shared_objects::card(m.content))
    } else {
        None
    };
    let inserted = messages::insert_message(
        cx.c,
        &NewMessage {
            id: &mid,
            conv: &m.gid,
            sender_account: &from,
            sender_device: &m.sender.device_id,
            outgoing,
            sent_at: m.content.sent_at_ms,
            content: clean.as_deref().unwrap_or(m.raw),
            status: if outgoing {
                MessageStatus::Sent
            } else {
                MessageStatus::Delivered
            },
            group_seq: (m.group_seq != 0).then_some(m.group_seq),
            unread: !outgoing,
        },
    )?;
    if !inserted {
        return Ok(());
    }
    let Some(view) = messages::get_message(cx.c, &m.gid, &mid)? else {
        return Ok(());
    };
    if let Some(epoch) = m.receipt_epoch
        && view.expires_at.is_none_or(|expires| expires > cx.now)
        && messages::supports_group_delivered(m.content)
    {
        if outgoing {
            // Another device of this account received the original MLS ciphertext.
            messages::record_delivery_epoch(cx.c, &m.gid, &mid, epoch)?;
        } else if m.can_queue_delivered {
            crate::sync::queue_group_delivered(cx.c, &m.gid, &mid, m.group_seq, epoch)?;
        }
    }
    let mut after = Vec::new();
    if !outgoing {
        // A message ends the sender's typing indicator.
        if cx.live.typing_in.remove(&(m.gid, from)).is_some() {
            after.push(Event::Typing {
                conv: m.gid,
                account_id: from,
                typing: false,
            });
        }
        if nudge {
            after.push(Event::Nudge {
                conv: m.gid,
                account_id: from,
            });
        }
        let state = messages::chat_state(cx.c, &m.gid)?.unwrap_or_default();
        // F131: news brings an archived chat back, unless it's muted.
        if state.archived && !state.muted {
            messages::set_chat_state(
                cx.c,
                &m.gid,
                &crate::api::types::ChatState {
                    archived: false,
                    ..state
                },
            )?;
            after.push(Event::ConversationsChanged);
        }
        let me = cx.id.account_id;
        let facts = NotifyFacts {
            muted: state.muted,
            busy: cx.live.busy,
            silent: m.content.silent,
            urgent: m.content.urgent,
            urgent_allowed: selfsync::content_settings(cx.c)?
                .urgent_allowed
                .iter()
                .any(|a| a.as_slice() == from.as_slice()),
            mentions_me: view.mentions.iter().any(|x| x.account_id == me),
        };
        if let Some(urgent) = notify_decision(facts) {
            let sender = contacts::display_name(cx.c, &from)?.unwrap_or_default();
            let (title, body) = if m.conv_kind == messages::CONV_GROUP {
                let who = if sender.is_empty() {
                    "Someone"
                } else {
                    &sender
                };
                (
                    messages::conversation_title(cx.c, &m.gid)?.unwrap_or_default(),
                    format!("{who}: {}", messages::preview(&view.body)),
                )
            } else {
                (sender, messages::preview(&view.body))
            };
            let ev = Event::Notify {
                conv: m.gid,
                message_id: mid,
                title,
                body,
                urgent,
            };
            let active = cx.live.want_state == Some(wire::PresenceState::Active);
            match notify_delay_ms(active) {
                0 => after.push(ev),
                delay => cx.live.pending_notify.push(PendingNotify {
                    due: cx.now + delay,
                    conv: m.gid,
                    message: mid,
                    event: ev,
                }),
            }
        }
    }
    cx.evs.push(Event::MessageAdded {
        conv: m.gid,
        message: view,
    });
    cx.evs.extend(after);
    Ok(())
}

fn self_sync(
    cx: &mut Ctx<'_>,
    p: &MlsProvider<'_>,
    m: &Msg<'_>,
    item: Option<self_sync::Item>,
) -> Result<(), MlsError> {
    let c = cx.c;
    match item {
        Some(self_sync::Item::AccountData(ad)) => {
            // The raw snapshot keeps fields of newer clients (rebuilt snapshots
            // carry them on).
            let raw = selfsync::raw_account_data(m.raw);
            let me = cx.id.account_id;
            if selfsync::apply_snapshot_raw(c, &ad, raw.as_deref())? {
                cx.evs.push(Event::ContactsChanged);
                cx.evs.push(Event::ConversationsChanged);
            }
            // Our device's name belongs in the account data: if the other device
            // doesn't know it yet, answer with a snapshot that has it.
            if !cx.id.device_name.trim().is_empty()
                && !selfsync::snapshot_names(&ad, &cx.id.device_id)
            {
                selfsync::ensure_own_device_name(c, cx.id)?;
                selfsync::changed(p, c, &me, cx.now)?;
            }
        }
        Some(self_sync::Item::ReadMarker(r)) => {
            let (Ok(conv), Ok(up_to)) = (
                id_from(&r.group_id, "group"),
                id_from(&r.up_to_id, "message"),
            ) else {
                return Ok(());
            };
            if let Some(seq) = messages::mark_read(c, &conv, &up_to)? {
                // A group marker reflects another device's local inbox order;
                // it doesn't establish which explicit receipts that device sent.
                if messages::conversation_kind(c, &conv)? == Some(messages::CONV_DM) {
                    messages::set_receipt_seq(c, &conv, seq)?;
                }
                cx.evs.push(Event::ConversationsChanged);
                // F153: withdraw notifications the other device made redundant.
                cx.evs.push(Event::NotificationCleared { conv, up_to });
            }
        }
        Some(self_sync::Item::DeleteForMe(d)) => {
            let Ok(conv) = id_from(&d.group_id, "group") else {
                return Ok(());
            };
            let ids: Vec<Id> = d
                .message_ids
                .iter()
                .filter_map(|m| id_from(m, "message").ok())
                .collect();
            for view in messages::delete_messages(c, &conv, &ids)? {
                cx.evs.push(Event::MessageRemoved {
                    conv,
                    message_id: view.id,
                });
            }
            if d.clear_before_ms > 0 {
                for message_id in messages::clear_history_ids(c, &conv, d.clear_before_ms)? {
                    cx.evs.push(Event::MessageRemoved { conv, message_id });
                }
            }
            cx.evs.push(Event::ConversationsChanged);
        }
        Some(self_sync::Item::ChatState(s)) => {
            let Ok(conv) = id_from(&s.group_id, "group") else {
                return Ok(());
            };
            let state = crate::api::types::ChatState {
                archived: s.archived,
                pinned: s.pinned,
                marked_unread: s.marked_unread,
                muted: s.muted,
            };
            if messages::set_chat_state(c, &conv, &state)? {
                cx.evs.push(Event::ConversationsChanged);
            }
        }
        Some(self_sync::Item::DraftState(d)) => {
            if selfsync::apply_draft(c, &d)? {
                cx.evs.push(Event::ConversationsChanged);
            }
        }
        None => tracing::debug!("self sync item from a newer version; ignored"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every combination of the policy inputs against an independent statement of
    /// the rules.
    #[test]
    fn notify_policy_matrix() {
        for bits in 0u32..64 {
            let b = |i: u32| bits & (1 << i) != 0;
            let f = NotifyFacts {
                muted: b(0),
                busy: b(1),
                silent: b(2),
                urgent: b(3),
                urgent_allowed: b(4),
                mentions_me: b(5),
            };
            let expected = if f.silent {
                None
            } else if f.urgent && f.urgent_allowed {
                Some(true)
            } else if f.busy {
                None
            } else if f.muted {
                f.mentions_me.then_some(false)
            } else {
                Some(false)
            };
            assert_eq!(notify_decision(f), expected, "{f:?}");
        }
    }

    #[test]
    fn notify_policy_examples() {
        let n = NotifyFacts::default;
        assert_eq!(notify_decision(n()), Some(false));
        // Silent wins over everything, even an allowed urgent.
        let silent_urgent = NotifyFacts {
            silent: true,
            urgent: true,
            urgent_allowed: true,
            ..n()
        };
        assert_eq!(notify_decision(silent_urgent), None);
        // Allowed urgent breaks through mute and Busy.
        let urgent = NotifyFacts {
            muted: true,
            busy: true,
            urgent: true,
            urgent_allowed: true,
            ..n()
        };
        assert_eq!(notify_decision(urgent), Some(true));
        // Urgent from someone not allowed: a normal message (muted: nothing).
        assert_eq!(
            notify_decision(NotifyFacts {
                urgent_allowed: false,
                ..urgent
            }),
            None
        );
        assert_eq!(
            notify_decision(NotifyFacts {
                urgent: true,
                ..n()
            }),
            Some(false)
        );
        // Mentions bypass mute but not Busy.
        let mention = NotifyFacts {
            muted: true,
            mentions_me: true,
            ..n()
        };
        assert_eq!(notify_decision(mention), Some(false));
        assert_eq!(
            notify_decision(NotifyFacts {
                busy: true,
                ..mention
            }),
            None
        );
        // Only an allowed sender's urgent flag counts.
        assert_eq!(
            notify_decision(NotifyFacts {
                urgent_allowed: true,
                busy: true,
                ..n()
            }),
            None
        );
    }

    #[test]
    fn delay_only_when_not_active() {
        assert_eq!(notify_delay_ms(true), 0);
        assert_eq!(notify_delay_ms(false), NOTIFY_DELAY_MS);
    }
}
