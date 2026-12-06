mod common;

use common::{ManualClock, Msvd, befriended_pair, wait_for};
use msv_core::{ErrorKind, KeyStore, MessageBody, MessageStatus, messages, storage};
use msv_proto::content::{SharedLocation, content::Body};
use prost::Message as _;
use std::time::Duration;

#[tokio::test]
async fn gif_references_and_location_are_mls_messages() {
    let srv = Msvd::start();
    let clock = ManualClock::default();
    let mut opts = srv.options();
    opts.clock = clock.clock();
    let (alice, bob, a, _, dm) = befriended_pair(&srv, opts).await;
    let ac = alice.core();
    let bc = bob.core();
    let error = ac
        .send_giphy_gif(dm, "https://example.org/gif".into())
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidInput);
    assert!(ac.send_location(dm, 91.0, 20.0, None, None).await.is_err());

    let gif = ac
        .send_giphy_gif(dm, "xT4uQulxzV39haRFjG".into())
        .await
        .unwrap();
    let point = ac
        .send_location(dm, 12.3456789, -98.7654321, None, None)
        .await
        .unwrap();
    let session = [0xAB; 16];
    let expiry = msv_core::storage::now_ms() + 120_000;
    let live = ac
        .send_location(dm, -2.0000001, 179.0, Some(session), Some(expiry))
        .await
        .unwrap();

    let messages = wait_for("encrypted GIF and location messages", 10, || async {
        let messages = bc.messages(dm, None, 20).await.unwrap();
        [gif, point, live]
            .iter()
            .all(|id| messages.iter().any(|m| &m.id == id))
            .then_some(messages)
    })
    .await;
    let find = |id| messages.iter().find(|m| m.id == id).unwrap();
    assert_eq!(find(gif).sender, a.account_id);
    assert_eq!(
        find(gif).body,
        MessageBody::GiphyGif("xT4uQulxzV39haRFjG".into())
    );
    let MessageBody::Location(point) = &find(point).body else {
        panic!("expected point")
    };
    assert_eq!(
        (point.latitude_e7, point.longitude_e7),
        (123456789, -987654321)
    );
    assert_eq!(point.session_id, None);
    let update = find(live);
    let MessageBody::Location(location) = &update.body else {
        panic!("expected live location")
    };
    assert_eq!(location.session_id, Some(session));
    assert_eq!(location.expires_at, Some(expiry));
    assert_eq!(update.expires_at, Some(expiry));
    assert!(ac.messages(dm, None, 20).await.unwrap().iter().any(|m| {
        m.id == live && m.status == MessageStatus::Sent && m.expires_at == Some(expiry)
    }));

    clock.advance(Duration::from_secs(121));
    for core in [ac, bc] {
        let messages = core.messages(dm, None, 20).await.unwrap();
        assert!(!messages.iter().any(|m| m.id == live));
        assert!(messages.iter().any(|m| matches!(
            &m.body,
            MessageBody::Location(point) if point.session_id.is_none()
        )));
    }
}

#[tokio::test]
async fn offline_live_fix_is_dropped_and_legacy_queue_is_purged_on_restart() {
    let srv = Msvd::start();
    let (mut alice, bob, a, _, dm) = befriended_pair(&srv, srv.options()).await;
    alice.core().disconnect().await.unwrap();
    let baseline = alice.core().debug_stats().await.unwrap().outbox_len;
    let session = [0xCD; 16];
    let expiry = storage::now_ms() + 120_000;
    let error = alice
        .core()
        .send_location(dm, 42.0, -71.0, Some(session), Some(expiry))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Network);
    assert_eq!(
        alice.core().debug_stats().await.unwrap().outbox_len,
        baseline
    );
    assert!(!alice.core().messages(dm, None, 20).await.unwrap().iter().any(|m| {
        matches!(&m.body, MessageBody::Location(location) if location.session_id == Some(session))
    }));

    // Model a stopped share persisted by the old implementation, before expiry.
    // A newer static pin behind it must still survive reconnect/restart.
    let device = a.device_id;
    let legacy = messages::new_content(Body::SharedLocation(SharedLocation {
        latitude_e7: 420_000_000,
        longitude_e7: -710_000_000,
        session_id: session.to_vec(),
        expires_at_ms: expiry,
    }));
    let legacy_id = msv_core::keys::id_from(&legacy.id, "legacy message").unwrap();
    let raw = legacy.encode_to_vec();
    {
        let key = alice.keystore.database_key(alice.path()).unwrap();
        let store = storage::Store::open(&alice.path().join("msv.db"), &key).unwrap();
        messages::insert_message(
            store.conn(),
            &messages::NewMessage {
                id: &legacy_id,
                conv: &dm,
                sender_account: &a.account_id,
                sender_device: &device,
                outgoing: true,
                sent_at: legacy.sent_at_ms,
                content: &raw,
                status: MessageStatus::Queued,
                group_seq: None,
                unread: false,
            },
        )
        .unwrap();
        store.conn().execute(
            "INSERT INTO outbox(client_msg_id, group_id, kind, intent, payload, message_id, created_at)
             VALUES (?, ?, ?, 'live_location', ?, ?, ?)",
            rusqlite::params![
                legacy.id, dm.as_slice(), msv_proto::wire::MessageKind::Application as i32,
                messages::pad(&raw).unwrap(), legacy_id.as_slice(), legacy.sent_at_ms,
            ],
        ).unwrap();
    }
    let point = alice
        .core()
        .send_location(dm, 43.0, -72.0, None, None)
        .await
        .unwrap();
    assert_eq!(
        alice.core().debug_stats().await.unwrap().outbox_len,
        baseline + 2
    );

    alice.restart().await;
    let received = wait_for("static location survives sender restart", 10, || async {
        let messages = bob.core().messages(dm, None, 20).await.unwrap();
        messages.iter().any(|m| m.id == point).then_some(messages)
    })
    .await;
    assert!(storage::now_ms() < expiry);
    assert!(!received.iter().any(|m| m.id == legacy_id));
    assert!(
        !alice
            .core()
            .messages(dm, None, 20)
            .await
            .unwrap()
            .iter()
            .any(|m| m.id == legacy_id)
    );
}

#[tokio::test]
async fn live_fix_is_not_saved_for_an_offline_recipient() {
    let srv = Msvd::start();
    let (alice, mut bob, _, _, dm) = befriended_pair(&srv, srv.options()).await;
    bob.core().disconnect().await.unwrap();
    let expiry = storage::now_ms() + 120_000;
    let live = alice
        .core()
        .send_location(dm, 1.0, 2.0, Some([3; 16]), Some(expiry))
        .await
        .unwrap();
    let point = alice
        .core()
        .send_location(dm, 1.0, 2.0, None, None)
        .await
        .unwrap();
    bob.restart().await;
    let received = wait_for("static location survives recipient restart", 10, || async {
        let messages = bob.core().messages(dm, None, 20).await.unwrap();
        messages.iter().any(|m| m.id == point).then_some(messages)
    })
    .await;
    assert!(storage::now_ms() < expiry);
    assert!(!received.iter().any(|m| m.id == live));
}
