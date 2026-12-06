use msv_proto::content::{Content, GiphyGif, SharedLocation, content::Body};

use msv_proto::wire::frame::Body as FrameBody;
use prost::Message as _;
use rusqlite::Connection as Sql;

use super::{ConversationId, Core, Event, LocationView, MessageId, MessageStatus};
use crate::{
    error::{CoreError, Result},
    group_ops,
    keys::{Id, id_from},
    messages,
    storage::now_ms,
    sync,
};

const MAX_LIVE_MS: i64 = 60 * 60 * 1000;
pub(crate) const LIVE_LOCATION_INTENT: &str = "live_location";

pub(crate) fn is_live_location(content: &Content) -> bool {
    matches!(&content.body, Some(Body::SharedLocation(location)) if !location.session_id.is_empty())
}

/// Discard old durable live fixes on open, even if not yet expired or the group
/// has a pending commit. The process that was sharing them is no longer running.
pub(crate) fn discard_legacy_live_locations(c: &Sql) -> Result<()> {
    c.execute(
        "DELETE FROM messages WHERE outgoing = 1 AND group_seq IS NULL AND (conv, id) IN
         (SELECT group_id, message_id FROM outbox WHERE intent = ?)",
        [LIVE_LOCATION_INTENT],
    )?;
    c.execute(
        "DELETE FROM outbox WHERE intent = ?",
        [LIVE_LOCATION_INTENT],
    )?;
    Ok(())
}

pub(crate) fn valid_gif_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|c| c.is_ascii_alphanumeric())
}

pub(crate) fn location_view(location: &SharedLocation) -> Option<LocationView> {
    if !(-900_000_000..=900_000_000).contains(&location.latitude_e7)
        || !(-1_800_000_000..=1_800_000_000).contains(&location.longitude_e7)
    {
        return None;
    }
    let (session_id, expires_at) = match (&location.session_id[..], location.expires_at_ms) {
        ([], 0) => (None, None),
        (id, expires) if expires > 0 => {
            (Some(id_from(id, "location session").ok()?), Some(expires))
        }
        _ => return None,
    };
    Some(LocationView {
        latitude_e7: location.latitude_e7,
        longitude_e7: location.longitude_e7,
        session_id,
        expires_at,
    })
}

pub(crate) fn live_expiry(
    location: &SharedLocation,
    sent_at: i64,
    received_at: i64,
) -> Option<i64> {
    let ends = location_view(location)?.expires_at?;
    Some(ends.min(sent_at.min(received_at).saturating_add(MAX_LIVE_MS)))
}

fn location_payload(
    lat: f64,
    lon: f64,
    session: Option<Id>,
    expires: Option<i64>,
    now: i64,
) -> Result<SharedLocation> {
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err(CoreError::invalid("invalid coordinates"));
    }
    match (session, expires) {
        (None, None) => {}
        (Some(_), Some(ends)) if ends > now && ends <= now.saturating_add(MAX_LIVE_MS) => {}
        _ => {
            return Err(CoreError::invalid(
                "a live location must expire within one hour",
            ));
        }
    }
    Ok(SharedLocation {
        latitude_e7: (lat * 1e7).round() as i32,
        longitude_e7: (lon * 1e7).round() as i32,
        session_id: session.map(|id| id.to_vec()).unwrap_or_default(),
        expires_at_ms: expires.unwrap_or(0),
    })
}

impl Core {
    pub async fn send_giphy_gif(&self, conv: ConversationId, gif_id: String) -> Result<MessageId> {
        if !valid_gif_id(&gif_id) {
            return Err(CoreError::invalid("invalid GIPHY GIF ID"));
        }
        let content = messages::new_content(Body::GiphyGif(GiphyGif { id: gif_id }));
        let id = id_from(&content.id, "message id")?;
        self.queue_displayed(conv, id, content, true).await
    }

    /// Static points are queued normally. Live fixes are sent once on the current
    /// connection, with no offline fanout or retries. Success means relay acceptance,
    /// not delivery to every device; an error after submission can be ambiguous.
    pub async fn send_location(
        &self,
        conv: ConversationId,
        latitude: f64,
        longitude: f64,
        session_id: Option<Id>,
        expires_at: Option<i64>,
    ) -> Result<MessageId> {
        let location = location_payload(latitude, longitude, session_id, expires_at, now_ms())?;
        let mut content = messages::new_content(Body::SharedLocation(location));
        let mid = id_from(&content.id, "message id")?;
        let Some(expires_at) = expires_at else {
            return self.queue_displayed(conv, mid, content, true).await;
        };

        let conn = self.sh.connection()?;
        let (submit, account_id, device_id, discard_at) = {
            let db = self.sh.db()?;
            let c = db.store.conn();
            if messages::conversation_state(c, &conv)? != Some(messages::STATE_ACTIVE) {
                return Err(CoreError::not_found("no such conversation"));
            }
            // Do not jump ahead of a queued membership change, wait for it, or
            // clear any MLS state to make a time-sensitive fix sendable.
            if group_ops::has_ops(c, &conv)? {
                return Err(CoreError::network("group operation pending"));
            }
            let id = db.ident()?;
            content.disappear_after_s = messages::disappear_after(c, &conv)?;
            let discard_at = if content.disappear_after_s == 0 {
                expires_at
            } else {
                expires_at.min(content.sent_at_ms + i64::from(content.disappear_after_s) * 1000)
            };
            let submit = sync::prepare_ephemeral(&db, &conv, &content)?
                .ok_or_else(|| CoreError::network("group not ready to send a live location"))?;
            sync::check_limits(&db.live.limits, &submit)?;
            (submit, id.account_id, id.device_id, discard_at)
        };
        if now_ms() >= discard_at {
            return Err(CoreError::network(
                "live location expired before submission",
            ));
        }
        // A request already handed to this connection cannot be recalled. In
        // particular, a lost response must never cause it to be sent again.
        if !matches!(
            conn.request(FrameBody::Submit(submit)).await?,
            FrameBody::Accepted(_)
        ) {
            return Err(CoreError::network("expected accepted"));
        }

        let ev = {
            let mut db = self.sh.db()?;
            let c = db.store.conn();
            if now_ms() >= discard_at
                || db
                    .identity
                    .as_ref()
                    .is_none_or(|id| id.device_id != device_id)
                || messages::conversation_state(c, &conv)? != Some(messages::STATE_ACTIVE)
            {
                return Ok(mid);
            }
            db.live.typing_out.remove(&conv);
            db.store.tx(|c| {
                messages::insert_message(
                    c,
                    &messages::NewMessage {
                        id: &mid,
                        conv: &conv,
                        sender_account: &account_id,
                        sender_device: &device_id,
                        outgoing: true,
                        sent_at: content.sent_at_ms,
                        content: &content.encode_to_vec(),
                        status: MessageStatus::Sent,
                        group_seq: None,
                        unread: false,
                    },
                )?;
                messages::get_message(c, &conv, &mid)
            })?
        };
        if let Some(message) = ev {
            self.sh.emit(Event::MessageAdded { conv, message });
        }
        Ok(mid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gif_ids_are_not_urls_or_paths() {
        assert!(valid_gif_id("xT4uQulxzV39haRFjG"));
        for id in ["", "x/../z", "x?q=secret", "https://giphy.com/", "🌵"] {
            assert!(!valid_gif_id(id));
        }
    }

    #[test]
    fn live_location_requires_a_bounded_expiry() {
        let session = [1; 16];
        let point = location_payload(90.0, -180.0, None, None, 1).unwrap();
        assert!(location_view(&point).is_some());
        assert_eq!(live_expiry(&point, 1, 1), None);
        assert!(location_payload(f64::NAN, 0.0, None, None, 1).is_err());
        assert!(location_payload(0.0, 181.0, None, None, 1).is_err());
        assert!(location_payload(0.0, 0.0, Some(session), Some(1), 1).is_err());
        assert!(location_payload(0.0, 0.0, Some(session), Some(MAX_LIVE_MS + 2), 1).is_err());
        let live = location_payload(0.0, 0.0, Some(session), Some(MAX_LIVE_MS + 100), 100).unwrap();
        assert_eq!(live_expiry(&live, 100, 50), Some(MAX_LIVE_MS + 50));
    }

    #[test]
    fn transient_encryption_does_not_disturb_pending_mls_state() {
        use crate::{
            keys::{AccountKey, DeviceKey, make_device_cert},
            mls,
            storage::{Identity, Store, mls::MlsProvider},
            sync::{Db, Live},
        };
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("test.db"), &[0; 32]).unwrap();
        let aik = AccountKey::generate();
        let device = DeviceKey::generate();
        let (me, device_id, conv) = ([1; 16], [2; 16], [3; 16]);
        let kind = msv_proto::wire::DeviceKind::Desktop;
        let cert =
            make_device_cert(&aik, &me, &device_id, &device.public_key(), kind, now_ms()).unwrap();
        let db = Db {
            store,
            crypto: crate::storage::mls::new_crypto().unwrap(),
            my_aik: aik.public_key(),
            identity: Some(Identity {
                account_id: me,
                device_id,
                email: String::new(),
                aik,
                device,
                device_kind: kind,
                device_name: String::new(),
                cert,
                display_name: String::new(),
            }),
            live: Live::default(),
        };
        let c = db.store.conn();
        let p = MlsProvider::new(&db.crypto, c);
        let id = db.ident().unwrap();
        let mut group = mls::create_group(&p, id, &conv, &mls::dm_meta()).unwrap();
        let fix = location_payload(1.0, 2.0, Some([4; 16]), Some(1000), 1).unwrap();
        let content = messages::new_content(Body::SharedLocation(fix));

        mls::self_update(&p, &mut group, id).unwrap();
        assert!(
            sync::prepare_ephemeral(&db, &conv, &content)
                .unwrap()
                .is_none()
        );
        let mut group = mls::load_group(&p, &conv).unwrap().unwrap();
        assert!(group.pending_commit().is_some());
        mls::merge_pending(&p, &mut group).unwrap();

        mls::propose_leave(&p, &mut group, id).unwrap();
        assert!(
            sync::prepare_ephemeral(&db, &conv, &content)
                .unwrap()
                .is_none()
        );
        let group = mls::load_group(&p, &conv).unwrap().unwrap();
        assert!(group.pending_proposals().next().is_some());
        assert_eq!(sync::outbox_len(c).unwrap(), 0);
    }
}
