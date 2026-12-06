mod common;

use common::{Client, Msvd, PASSWORD, befriended_pair, link_device, register, wait_for};
use msv_core::{AttachmentKind, ContactState, DeviceKind, MessageBody, SendAttachment};

const WHITEBOARD: &[u8] = include_bytes!("../../../app/assets/webxdc/whiteboard.xdc");

fn whiteboard(data: Vec<u8>) -> SendAttachment {
    SendAttachment {
        kind: AttachmentKind::File,
        file_name: "whiteboard.xdc".into(),
        mime_type: "application/zip".into(),
        data,
        thumbnail: None,
        width: 0,
        height: 0,
        duration_ms: 0,
        waveform: vec![],
        caption: String::new(),
        reply_to: None,
        urgent: false,
        silent: false,
    }
}

#[tokio::test]
async fn bundled_whiteboard_transfers_and_updates_stay_out_of_chat() {
    let srv = Msvd::start();
    let (alice, bob, _, _, dm) = befriended_pair(&srv, srv.options()).await;
    assert!(
        alice
            .core()
            .send_attachment(dm, whiteboard(vec![0; 100]))
            .await
            .is_err()
    );
    let id = alice
        .core()
        .send_attachment(dm, whiteboard(WHITEBOARD.to_vec()))
        .await
        .unwrap();
    wait_for("peer receives webxdc", 10, || async {
        bob.core()
            .messages(dm, None, 50)
            .await
            .unwrap()
            .into_iter()
            .find(|m| m.id == id)
    })
    .await;
    assert_eq!(
        bob.core().download_attachment(dm, id).await.unwrap(),
        WHITEBOARD
    );
    let first = r#"{"stroke":[1,2,10,20]}"#;
    let second = r#"{"stroke":[40,50,100,200]}"#;
    alice
        .core()
        .append_webxdc_update(dm, id, first.into())
        .unwrap();
    bob.core()
        .append_webxdc_update(dm, id, second.into())
        .unwrap();
    let a = wait_for("first device sees both updates", 10, || async {
        let v = alice.core().webxdc_updates(dm, id).unwrap();
        (v.len() == 2).then_some(v)
    })
    .await;
    let b = wait_for("second device sees both updates", 10, || async {
        let v = bob.core().webxdc_updates(dm, id).unwrap();
        (v.len() == 2).then_some(v)
    })
    .await;
    assert_eq!(a, b);
    assert!(a.iter().any(|p| p == first) && a.iter().any(|p| p == second));
    for peer in [&alice, &bob] {
        let messages = peer.core().messages(dm, None, 50).await.unwrap();
        assert!(
            !messages
                .iter()
                .any(|m| matches!(m.body, MessageBody::Unsupported))
        );
        let m = messages.iter().find(|m| m.id == id).unwrap();
        let MessageBody::Attachment(att) = &m.body else {
            panic!("expected package attachment")
        };
        assert_eq!(att.mime_type, "application/x-webxdc");
    }
}

#[tokio::test]
async fn webxdc_history_restores_and_links_for_the_same_account() {
    let srv = Msvd::start();
    let (mut alice, bob, alice_id, _, dm) = befriended_pair(&srv, srv.options()).await;
    let mut boards = Vec::new();
    for n in 0..2 {
        let id = alice
            .core()
            .send_attachment(dm, whiteboard(WHITEBOARD.to_vec()))
            .await
            .unwrap();
        let payload = format!(r#"{{"stroke":[{n},2,3,4]}}"#);
        alice
            .core()
            .append_webxdc_update(dm, id, payload.clone())
            .unwrap();
        wait_for("Bob receives Alice's stroke", 10, || async {
            (bob.core().webxdc_updates(dm, id).ok()?.as_slice() == [payload.as_str()]).then_some(())
        })
        .await;
        boards.push((id, payload));
    }
    let (kept, ref sent) = boards[0];
    let deleted = boards[1].0;
    let received = r#"{"stroke":[5,6,7,8]}"#;
    bob.core()
        .append_webxdc_update(dm, kept, received.into())
        .unwrap();
    let expected = wait_for("Alice receives Bob's stroke", 10, || async {
        let rows = alice.core().webxdc_updates(dm, kept).ok()?;
        (rows.len() == 2 && rows.contains(sent) && rows.iter().any(|p| p == received))
            .then_some(rows)
    })
    .await;
    alice.core().delete_for_everyone(dm, deleted).await.unwrap();
    wait_for("Bob sees deleted board", 10, || async {
        bob.core()
            .webxdc_updates(dm, deleted)
            .is_err()
            .then_some(())
    })
    .await;

    // A local optimistic stroke is visible on Alice but was never accepted by the relay.
    alice.core().disconnect().await.unwrap();
    wait_for("append local-only stroke while offline", 5, || async {
        alice
            .core()
            .append_webxdc_update(dm, kept, "null".into())
            .ok()
    })
    .await;
    let words = alice.core().recovery_key().await.unwrap();
    let path = alice.path().join("whiteboard.msvbak");
    alice.core().export_backup_file(&path).await.unwrap();
    let sealed = std::fs::read(&path).unwrap();
    assert!(!sealed.windows(sent.len()).any(|w| w == sent.as_bytes()));
    let restored = Client::new("restored", srv.options()).await;
    restored
        .core()
        .restore_from_file(&path, &words, DeviceKind::Phone, "Restored")
        .await
        .unwrap();
    assert_eq!(restored.core().webxdc_updates(dm, kept).unwrap(), expected);
    assert!(restored.core().webxdc_updates(dm, deleted).is_err());

    alice.core().connect().await.unwrap();
    let linked_history = wait_for("queued stroke is delivered", 10, || async {
        let rows = bob.core().webxdc_updates(dm, kept).ok()?;
        (rows.len() == 3).then_some(rows)
    })
    .await;
    let mut linked = Client::new("linked", srv.options()).await;
    link_device(&srv, &mut alice, &mut linked, DeviceKind::Desktop, false).await;
    assert_eq!(
        linked.core().webxdc_updates(dm, kept).unwrap(),
        linked_history
    );
    assert!(linked.core().webxdc_updates(dm, deleted).is_err());
    assert_eq!(
        linked.core().download_attachment(dm, kept).await.unwrap(),
        WHITEBOARD
    );

    alice.core().create_backup().await.unwrap();
    let server_restored = Client::new("server-restored", srv.options()).await;
    server_restored
        .core()
        .restore_from_server(
            &srv.url(),
            &alice_id.email,
            PASSWORD,
            &words,
            DeviceKind::Phone,
            "Server restored",
        )
        .await
        .unwrap();
    assert_eq!(
        server_restored.core().webxdc_updates(dm, kept).unwrap(),
        linked_history
    );
}

#[tokio::test]
async fn webxdc_history_stays_out_of_new_memberships() {
    let srv = Msvd::start();
    let (alice, bob, alice_id, bob_id, _) = befriended_pair(&srv, srv.options()).await;
    let carol = Client::new("carol", srv.options()).await;
    let carol_id = register(&carol, &srv, "carol@example.com").await;
    carol.core().connect().await.unwrap();
    wait_for("request contact with Carol", 20, || async {
        alice.core().request_contact(&carol_id.email).await.ok()
    })
    .await;
    wait_for("Carol sees request", 20, || async {
        carol
            .core()
            .contacts()
            .await
            .ok()?
            .iter()
            .any(|c| c.account_id == alice_id.account_id && c.state == ContactState::Incoming)
            .then_some(())
    })
    .await;
    carol
        .core()
        .respond_contact(alice_id.account_id, true)
        .await
        .unwrap();
    wait_for("Alice can add Carol", 20, || async {
        alice.core().dm_with(carol_id.account_id).await.ok()
    })
    .await;

    let group = alice
        .core()
        .create_group("Whiteboard history".into(), vec![bob_id.account_id])
        .await
        .unwrap();
    wait_for("Bob joins the group", 20, || async {
        bob.core()
            .group_members(group)
            .await
            .ok()
            .filter(|m| m.len() == 2)
    })
    .await;
    let old = alice
        .core()
        .send_attachment(group, whiteboard(WHITEBOARD.to_vec()))
        .await
        .unwrap();
    alice
        .core()
        .append_webxdc_update(group, old, "1".into())
        .unwrap();
    wait_for("Bob has old history", 15, || async {
        (bob.core().webxdc_updates(group, old).ok()?.len() == 1).then_some(())
    })
    .await;
    alice
        .core()
        .add_members(group, vec![carol_id.account_id])
        .await
        .unwrap();
    wait_for("Carol joins the group", 20, || async {
        carol
            .core()
            .group_members(group)
            .await
            .ok()
            .filter(|m| m.len() == 3)
    })
    .await;
    wait_for("Alice appends to the old board", 5, || async {
        alice
            .core()
            .append_webxdc_update(group, old, "2".into())
            .ok()
    })
    .await;
    wait_for("Bob can still update old history", 15, || async {
        (bob.core().webxdc_updates(group, old).ok()?.as_slice() == ["1", "2"]).then_some(())
    })
    .await;
    let new = alice
        .core()
        .send_attachment(group, whiteboard(WHITEBOARD.to_vec()))
        .await
        .unwrap();
    alice
        .core()
        .append_webxdc_update(group, new, "3".into())
        .unwrap();
    wait_for("Carol receives the new board and stroke", 15, || async {
        (carol.core().webxdc_updates(group, new).ok()?.as_slice() == ["3"]).then_some(())
    })
    .await;
    assert!(carol.core().webxdc_updates(group, old).is_err());
    assert!(
        carol
            .core()
            .messages(group, None, 50)
            .await
            .unwrap()
            .iter()
            .all(|m| m.id != old)
    );
}
