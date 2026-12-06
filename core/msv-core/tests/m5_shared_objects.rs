//! Shared-object integration against a real relay and MLS groups.
mod common;

use common::{Client, Msvd, befriended_pair, link_device, register, wait_for};
use msv_core::{
    ContactState, DeviceKind, KeyStore, MessageBody, MessageStatus, SendText, SharedObjectEdit,
    SharedObjectInit, SharedObjectView, storage::Store,
};

fn local_store(client: &Client) -> Store {
    let key = client.keystore.database_key(client.path()).unwrap();
    Store::open(&client.path().join("msv.db"), &key).unwrap()
}

fn object_state(store: &Store, conv: &[u8; 16], mid: &[u8; 16]) -> Vec<u8> {
    store.conn().query_row(
        "SELECT state FROM shared_objects WHERE conv = ? AND id = ?",
        (conv, mid),
        |r| r.get(0),
    ).unwrap()
}

fn make_repairs_due(store: &Store, conv: &[u8; 16], mid: &[u8; 16]) -> usize {
    store.conn().execute(
        "UPDATE shared_object_repair SET due_at = 0 WHERE conv = ? AND object = ?",
        (conv, mid),
    ).unwrap()
}

fn repair_count(store: &Store) -> i64 {
    store.conn().query_row("SELECT count(*) FROM shared_object_repair", [], |r| r.get(0)).unwrap()
}

fn note() -> SharedObjectInit {
    SharedObjectInit::Note {
        title: "Notebook".into(),
        text: "hello".into(),
    }
}

fn append() -> SharedObjectEdit {
    SharedObjectEdit::NoteSplice {
        start: 5,
        delete: 0,
        insert: " world".into(),
    }
}

fn has_text(view: Option<SharedObjectView>, want: &str) -> bool {
    matches!(view, Some(SharedObjectView::Note { text, .. }) if text == want)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_object_converges_and_survives_reopen_recovery_and_linking() {
    let srv = Msvd::start();
    let (mut alice, mut bob, _, _, dm) = befriended_pair(&srv, srv.options()).await;
    let mid = alice.core().create_shared_object(dm, note()).unwrap();
    wait_for("Bob's shared object card", 20, || async {
        has_text(bob.core().shared_object(dm, mid).unwrap(), "hello").then_some(())
    })
    .await;
    let self_conv = alice.core().note_to_self().await.unwrap();
    assert_eq!(alice.core().shared_object(self_conv, mid).unwrap(), None);
    assert!(
        alice
            .core()
            .edit_shared_object(self_conv, mid, append())
            .is_err()
    );
    assert!(
        alice
            .core()
            .forward_message(dm, mid, self_conv)
            .await
            .is_err()
    );

    alice
        .core()
        .edit_shared_object(
            dm,
            mid,
            SharedObjectEdit::Rename {
                title: "Trip".into(),
            },
        )
        .unwrap();
    bob.core().edit_shared_object(dm, mid, append()).unwrap();
    let merged = Some(SharedObjectView::Note {
        title: "Trip".into(),
        text: "hello world".into(),
    });
    wait_for("both concurrent edits committed", 20, || async {
        (alice.core().shared_object(dm, mid).unwrap() == merged
            && bob.core().shared_object(dm, mid).unwrap() == merged
            && alice.core().debug_stats().await.unwrap().outbox_len == 0
            && bob.core().debug_stats().await.unwrap().outbox_len == 0)
            .then_some(())
    })
    .await;
    let msgs = bob.core().messages(dm, None, 100).await.unwrap();
    assert_eq!(msgs.len(), 1, "hidden edits must not be in the timeline");
    assert_eq!(msgs[0].body, MessageBody::SharedObject);
    assert_eq!(msgs[0].id, mid);
    bob.restart().await;
    assert_eq!(bob.core().shared_object(dm, mid).unwrap(), merged);

    let mut linked = Client::new("linked", srv.options()).await;
    link_device(&srv, &mut alice, &mut linked, DeviceKind::Desktop, false).await;
    assert_eq!(linked.core().shared_object(dm, mid).unwrap(), merged);
    let words = alice.core().recovery_key().await.unwrap();
    let path = alice.core().data_dir().join("shared.msvbak");
    alice.core().export_backup_file(&path).await.unwrap();
    let restored = Client::new("restored", srv.options()).await;
    restored
        .core()
        .restore_from_file(&path, &words, DeviceKind::Phone, "Restored")
        .await
        .unwrap();
    assert_eq!(restored.core().shared_object(dm, mid).unwrap(), merged);

    alice.core().delete_for_everyone(dm, mid).await.unwrap();
    wait_for("Bob's shared object is deleted", 20, || async {
        bob.core()
            .shared_object(dm, mid)
            .unwrap()
            .is_none()
            .then_some(())
    })
    .await;
    assert!(bob.core().edit_shared_object(dm, mid, append()).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn current_epoch_repair_restores_confirmed_edits_without_timeline_entries() {
    let srv = Msvd::start();
    let (alice, bob, _, _, dm) = befriended_pair(&srv, srv.options()).await;
    let mid = alice.core().create_shared_object(dm, note()).unwrap();
    wait_for("Bob receives genesis", 20, || async {
        has_text(bob.core().shared_object(dm, mid).unwrap(), "hello").then_some(())
    }).await;
    let bob_store = local_store(&bob);
    let genesis = object_state(&bob_store, &dm, &mid);
    alice.core().edit_shared_object(dm, mid, append()).unwrap();
    alice.core().edit_shared_object(dm, mid, SharedObjectEdit::NoteSplice {
        start: 11, delete: 0, insert: "!".into(),
    }).unwrap();
    wait_for("both devices see the original edits", 20, || async {
        (has_text(bob.core().shared_object(dm, mid).unwrap(), "hello world!")
            && alice.core().debug_stats().await.unwrap().outbox_len == 0).then_some(())
    }).await;

    // Model losing the two edits, while keeping the eligible card and the MLS
    // ratchet/inbox cursor advanced. The originals cannot simply be redelivered.
    bob_store.conn().execute(
        "UPDATE shared_objects SET state = ? WHERE conv = ? AND id = ?", (&genesis, &dm, &mid),
    ).unwrap();
    assert!(has_text(bob.core().shared_object(dm, mid).unwrap(), "hello"));
    assert_eq!(repair_count(&bob_store), 0);
    assert_eq!(make_repairs_due(&local_store(&alice), &dm, &mid), 2);
    wait_for("maintenance replays Alice's causal edits", 20, || async {
        has_text(bob.core().shared_object(dm, mid).unwrap(), "hello world!").then_some(())
    }).await;
    let rows = bob.core().messages(dm, None, 100).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].id, &rows[0].body), (mid, &MessageBody::SharedObject));
    assert_eq!(repair_count(&bob_store), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_object_does_not_catch_up_new_members_or_reencrypt_stale_operations() {
    let srv = Msvd::start();
    let (alice, bob, _, bob_id, _) = befriended_pair(&srv, srv.options()).await;
    let carol = Client::new("carol", srv.options()).await;
    let carol_id = register(&carol, &srv, "carol@example.com").await;
    carol.core().connect().await.unwrap();
    let alice_id = alice.core().account().await.unwrap().unwrap().account_id;
    wait_for("friend request to Carol", 20, || async {
        alice.core().request_contact(&carol_id.email).await.ok()
    })
    .await;
    wait_for("Carol can accept Alice", 20, || async {
        carol
            .core()
            .contacts()
            .await
            .unwrap()
            .iter()
            .any(|c| c.account_id == alice_id && c.state == ContactState::Incoming)
            .then_some(())
    })
    .await;
    carol.core().respond_contact(alice_id, true).await.unwrap();
    wait_for("Carol is an accepted contact", 20, || async {
        alice.core().dm_with(carol_id.account_id).await.ok()
    })
    .await;

    let conv = alice
        .core()
        .create_group("History boundary".into(), vec![bob_id.account_id])
        .await
        .unwrap();
    wait_for("Bob is in group", 20, || async {
        bob.core()
            .group_members(conv)
            .await
            .ok()
            .filter(|m| m.len() == 2)
    })
    .await;
    let mid = alice.core().create_shared_object(conv, note()).unwrap();
    wait_for("Bob has old history", 20, || async {
        has_text(bob.core().shared_object(conv, mid).unwrap(), "hello").then_some(())
    })
    .await;
    alice.core().edit_shared_object(conv, mid, SharedObjectEdit::Rename {
        title: "Old epoch".into(),
    }).unwrap();
    let bob_store = local_store(&bob);
    wait_for("Bob and Alice have confirmed the old-epoch edit", 20, || async {
        (matches!(bob.core().shared_object(conv, mid).unwrap(), Some(SharedObjectView::Note { title, .. }) if title == "Old epoch")
            && alice.core().debug_stats().await.unwrap().outbox_len == 0).then_some(())
    }).await;
    let before_append = object_state(&bob_store, &conv, &mid);
    alice
        .core()
        .add_members(conv, vec![carol_id.account_id])
        .await
        .unwrap();
    wait_for("Carol joins, Alice has new epoch", 20, || async {
        let len = |v: Vec<msv_core::MemberView>| v.len() == 3;
        (alice.core().group_members(conv).await.ok().is_some_and(len)
            && carol.core().group_members(conv).await.ok().is_some_and(len))
        .then_some(())
    })
    .await;
    alice
        .core()
        .edit_shared_object(conv, mid, append())
        .unwrap();
    wait_for("Bob receives edit after membership change", 20, || async {
        (has_text(bob.core().shared_object(conv, mid).unwrap(), "hello world")
            && alice.core().debug_stats().await.unwrap().outbox_len == 0).then_some(())
    })
    .await;
    bob_store.conn().execute(
        "UPDATE shared_objects SET state = ? WHERE conv = ? AND id = ?", (&before_append, &conv, &mid),
    ).unwrap();
    let alice_store = local_store(&alice);
    assert_eq!(make_repairs_due(&alice_store, &conv, &mid), 2);
    wait_for("only the current edit is repaired", 20, || async {
        has_text(bob.core().shared_object(conv, mid).unwrap(), "hello world").then_some(())
    }).await;
    assert_eq!(repair_count(&alice_store), 1, "old epoch provenance should be dropped");
    assert_eq!(carol.core().shared_object(conv, mid).unwrap(), None);
    assert!(
        carol
            .core()
            .edit_shared_object(conv, mid, append())
            .is_err()
    );

    // Queue an edit and create while offline, then change the MLS membership/epoch.
    // Reconnecting must not re-encrypt the signed old drafts.
    bob.core().disconnect().await.unwrap();
    let confirmed = bob.core().shared_object(conv, mid).unwrap();
    bob.core()
        .edit_shared_object(
            conv,
            mid,
            SharedObjectEdit::Rename {
                title: "Stale".into(),
            },
        )
        .unwrap();
    let stale = bob.core().create_shared_object(conv, note()).unwrap();
    alice
        .core()
        .remove_member(conv, carol_id.account_id)
        .await
        .unwrap();
    wait_for("Alice commits Carol's removal", 20, || async {
        alice
            .core()
            .group_members(conv)
            .await
            .ok()
            .filter(|m| m.len() == 2)
    })
    .await;
    bob.core().connect().await.unwrap();
    wait_for("stale outbox card fails", 20, || async {
        bob.core()
            .messages(conv, None, 50)
            .await
            .ok()?
            .iter()
            .any(|m| m.id == stale && m.status == MessageStatus::Failed)
            .then_some(())
    })
    .await;
    assert_eq!(bob.core().shared_object(conv, mid).unwrap(), confirmed);
    bob.core()
        .send_text(conv, SendText::plain("barrier"))
        .await
        .unwrap();
    wait_for("Alice receives a later message", 20, || async {
        alice
            .core()
            .messages(conv, None, 50)
            .await
            .ok()?
            .iter()
            .any(|m| matches!(&m.body, MessageBody::Text { body, .. } if body == "barrier"))
            .then_some(())
    })
    .await;
    assert_eq!(alice.core().shared_object(conv, mid).unwrap(), confirmed);
    assert_eq!(alice.core().shared_object(conv, stale).unwrap(), None);
}
