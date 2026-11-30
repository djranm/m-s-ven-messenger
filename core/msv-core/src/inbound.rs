//! Incoming application content (after MLS decryption and sender verification):
//! messages, nudges (F027), typing (F026), read receipts (F070), profile keys and
//! self-group sync. Runs inside the delivery's transaction.

use msv_proto::content::{Content, receipt, self_sync};
use msv_proto::wire;
use rusqlite::Connection as Sql;

use crate::api::types::{Event, MessageStatus};
use crate::contacts;
use crate::keys::{Id, VerifiedCert, id_from};
use crate::messages::{self, Kind, NewMessage};
use crate::mls::MlsError;
use crate::profile;
use crate::selfsync;
use crate::storage::Identity;
use crate::sync::Live;

/// Typing indicators expire this long after the last refresh.
pub const TYPING_TTL_MS: i64 = 8_000;
/// Nudges from one sender closer together than this are ignored.
pub const NUDGE_MIN_INTERVAL_MS: i64 = 10_000;

/// Whether an incoming message raises a notification. The core decides so that every
/// app behaves the same.
///
/// M3 (F051) hook: an `urgent` message from a sender in `settings.urgent_allowed` will
/// override mute and Busy here; until then `urgent` is only passed through.
pub fn should_notify(muted: bool, busy: bool, silent: bool, _urgent: bool) -> bool {
    !silent && !muted && !busy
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
}

fn rejected(e: crate::error::CoreError) -> MlsError {
    MlsError::Rejected(e.message)
}

pub(crate) fn application(cx: &mut Ctx<'_>, m: &Msg<'_>) -> Result<(), MlsError> {
    let me = cx.id.account_id;
    let from = m.sender.account_id;
    let outgoing = from == me;
    let in_self = m.conv_kind == messages::CONV_SELF;
    // The server already drops application messages from accounts we blocked.
    if !outgoing && contacts::state_of(cx.c, &from)? == Some(wire::ContactState::Blocked) {
        tracing::debug!("dropping content from a blocked account");
        return Ok(());
    }
    match messages::classify(m.content) {
        Kind::Typing(started) => {
            if !outgoing && !in_self {
                typing(cx, m.gid, from, started);
            }
        }
        Kind::Receipt(r) => {
            let settings = selfsync::content_settings(cx.c)?;
            // Reciprocal (F070): with our read receipts off we don't show others'.
            if !outgoing
                && !in_self
                && r.r#type == receipt::Type::Read as i32
                && settings.read_receipts
                && let Ok(up_to) = id_from(&r.up_to_id, "receipt")
            {
                for view in messages::apply_receipt(cx.c, &m.gid, &up_to)? {
                    cx.evs.push(Event::MessageUpdated {
                        conv: m.gid,
                        message: view,
                    });
                }
            }
        }
        Kind::ProfileKey(k) => {
            if outgoing {
                if in_self && profile::adopt_my_key(cx.c, &k.key, k.version)? {
                    cx.live.fetch_profiles.insert(me);
                }
            } else if m.peer == Some(from)
                && profile::store_contact_key(cx.c, &from, &k.key, k.version)?
            {
                cx.live.fetch_profiles.insert(from);
                if profile::refresh_contact(cx.c, &from)? {
                    cx.evs.push(Event::ContactsChanged);
                }
            }
        }
        Kind::SelfSync(s) => {
            if outgoing && in_self {
                self_sync(cx, s.item)?;
            } else {
                tracing::warn!("self sync outside our self group; ignored");
            }
        }
        Kind::Ignored => tracing::debug!("content type not handled yet"),
        k @ (Kind::Displayed | Kind::Nudge) => {
            if in_self {
                tracing::debug!("chat content in the self group; ignored");
                return Ok(());
            }
            let nudge = matches!(k, Kind::Nudge);
            if nudge && !outgoing && !accept_nudge(cx, from)? {
                return Ok(());
            }
            displayed(cx, m, outgoing, nudge)?;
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
    let mid = id_from(&m.content.id, "content id").map_err(rejected)?;
    let from = m.sender.account_id;
    let inserted = messages::insert_message(
        cx.c,
        &NewMessage {
            id: &mid,
            conv: &m.gid,
            sender_account: &from,
            sender_device: &m.sender.device_id,
            outgoing,
            sent_at: m.content.sent_at_ms,
            content: m.raw,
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
        let muted = messages::chat_state(cx.c, &m.gid)?.is_some_and(|s| s.muted);
        if should_notify(muted, cx.live.busy, m.content.silent, m.content.urgent) {
            after.push(Event::Notify {
                conv: m.gid,
                message_id: mid,
                title: contacts::display_name(cx.c, &from)?.unwrap_or_default(),
                body: messages::preview(&view.body),
                urgent: m.content.urgent,
            });
        }
    }
    cx.evs.push(Event::MessageAdded {
        conv: m.gid,
        message: view,
    });
    cx.evs.extend(after);
    Ok(())
}

fn self_sync(cx: &mut Ctx<'_>, item: Option<self_sync::Item>) -> Result<(), MlsError> {
    let c = cx.c;
    match item {
        Some(self_sync::Item::AccountData(ad)) => {
            if selfsync::apply_snapshot(c, &ad)? {
                cx.evs.push(Event::ContactsChanged);
                cx.evs.push(Event::ConversationsChanged);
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
                // The device that read it sent any receipt.
                messages::set_receipt_seq(c, &conv, seq)?;
                cx.evs.push(Event::ConversationsChanged);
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
                cx.evs.push(Event::MessageUpdated {
                    conv,
                    message: view,
                });
            }
            if d.clear_before_ms > 0 {
                messages::clear_history(c, &conv, d.clear_before_ms)?;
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
        None => tracing::debug!("self sync item from a newer version; ignored"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_policy() {
        assert!(should_notify(false, false, false, false));
        assert!(!should_notify(true, false, false, false));
        assert!(!should_notify(false, true, false, false));
        assert!(!should_notify(false, false, true, true));
    }
}
