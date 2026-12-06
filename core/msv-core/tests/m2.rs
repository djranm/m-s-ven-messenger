//! M2 (devices & groups) end-to-end tests against a real msvd (MSVD_BIN): QR device
//! linking in both directions, device lists, revocation, the device limit, groups
//! with roles and the client-side commit policy, safety numbers and reactions.

mod common;

use common::{Client, Msvd, link_device, next_event, register, wait_for};
use msv_core::{
    AccountId, AccountSummary, ContactState, ConversationId, ConversationKind, DeviceKind,
    ErrorKind, Event, GroupAdmissionState, GuardianApprovalState, MessageBody, MessageReceipt,
    MessageStatus, ReceiptStatus, Role, SendText, SystemEvent,
};

/// `x` requests `y` (by email), `y` accepts; waits for the DM on both sides.
async fn make_friends(x: &Client, xs: &AccountSummary, y: &Client, ys: &AccountSummary) {
    wait_for("request", 20, || async {
        x.core().request_contact(&ys.email).await.ok()
    })
    .await;
    wait_for("request arrives", 20, || async {
        let cs = y.core().contacts().await.unwrap();
        cs.iter()
            .any(|c| c.account_id == xs.account_id && c.state == ContactState::Incoming)
            .then_some(())
    })
    .await;
    y.core().respond_contact(xs.account_id, true).await.unwrap();
    for (c, other) in [(x, ys.account_id), (y, xs.account_id)] {
        wait_for("DM", 40, || async { c.core().dm_with(other).await.ok() }).await;
    }
}

async fn registered(srv: &Msvd, name: &'static str, email: &str) -> (Client, AccountSummary) {
    let c = Client::new(name, srv.options()).await;
    let s = register(&c, srv, email).await;
    c.core().connect().await.unwrap();
    (c, s)
}

/// Waits until `c` lists conversation `conv` and `pred` holds for it.
async fn wait_conv(
    c: &Client,
    conv: ConversationId,
    what: &str,
    pred: impl Fn(&msv_core::ConversationView) -> bool,
) -> msv_core::ConversationView {
    wait_for(what, 60, || async {
        let v = c.core().conversations().await.unwrap();
        v.into_iter().find(|v| v.id == conv && pred(v))
    })
    .await
}

/// Waits until `conv` on `c` has a system line matching `pred`.
async fn wait_system(
    c: &Client,
    conv: ConversationId,
    what: &str,
    pred: impl Fn(&SystemEvent) -> bool,
) {
    wait_for(what, 60, || async {
        let ms = c.core().messages(conv, None, 1000).await.ok()?;
        ms.iter()
            .any(|m| matches!(&m.body, MessageBody::System(e) if pred(e)))
            .then_some(())
    })
    .await
}

/// Waits until `c` has a text message `body` in `conv`.
async fn wait_text(c: &Client, conv: ConversationId, body: &str) {
    wait_for(&format!("{} gets {body:?}", c.name), 60, || async {
        let ms = c.core().messages(conv, None, 1000).await.ok()?;
        ms.iter()
            .any(|m| matches!(&m.body, MessageBody::Text { body: b, .. } if b == body))
            .then_some(())
    })
    .await
}

async fn member_devices(c: &Client, conv: ConversationId, account: AccountId) -> usize {
    c.core()
        .group_members(conv)
        .await
        .unwrap()
        .iter()
        .find(|m| m.account_id == account)
        .map_or(0, |m| m.devices.len())
}

async fn assert_no_rejections(clients: &[&Client]) {
    for c in clients {
        let r = c.core().debug_rejections().await.unwrap();
        assert!(r.is_empty(), "{} rejected deliveries: {r:?}", c.name);
    }
}

/// #155: the server's live Delivered event is lost while every sender device
/// is offline. The MLS receipt must arrive after reconnect without any mark_read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn group_delivered_survives_all_sender_devices_offline() {
    let srv = Msvd::start();
    let (mut alice, bob, a, b, _) = common::befriended_pair(&srv, srv.options()).await;
    let mut alice2 = Client::new("alice2", srv.options()).await;
    link_device(&srv, &mut alice, &mut alice2, DeviceKind::Desktop, false).await;
    let g = alice
        .core()
        .create_group("Delivery".into(), vec![b.account_id])
        .await
        .unwrap();
    wait_conv(&alice2, g, "second sender device joins", |_| true).await;
    wait_conv(&bob, g, "recipient joins", |_| true).await;
    wait_for("both sender devices are MLS members", 15, || async {
        (member_devices(&bob, g, a.account_id).await == 2).then_some(())
    })
    .await;
    let mut settings = bob.core().settings().await.unwrap();
    settings.read_receipts = false;
    bob.core().update_settings(settings).await.unwrap();
    bob.core().disconnect().await.unwrap();

    let mid = alice
        .core()
        .send_text(g, SendText::plain("offline delivery"))
        .await
        .unwrap();
    wait_for("relay accepted the outgoing message", 15, || async {
        alice
            .core()
            .messages(g, None, 20)
            .await
            .unwrap()
            .iter()
            .any(|m| m.id == mid && m.status == MessageStatus::Sent)
            .then_some(())
    })
    .await;
    alice.core().disconnect().await.unwrap();
    alice2.core().disconnect().await.unwrap();
    assert!(
        alice
            .core()
            .message_receipts(g, mid)
            .await
            .unwrap()
            .is_empty()
    );

    bob.core().connect().await.unwrap();
    wait_text(&bob, g, "offline delivery").await;
    let relay_db = rusqlite::Connection::open(srv.dir.path().join("data/msvd.sqlite")).unwrap();
    relay_db
        .busy_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    wait_for(
        "relay processed Bob's ACK while both sender devices are offline",
        15,
        || async {
            let pending: i64 = relay_db
                .query_row(
                    "SELECT count(*) FROM inbox i JOIN messages m ON m.id = i.message_id
             WHERE i.queue_id = ? AND m.group_id = ? AND m.sender_account = ?",
                    rusqlite::params![
                        b.device_id.as_slice(),
                        g.as_slice(),
                        a.account_id.as_slice()
                    ],
                    |row| row.get(0),
                )
                .unwrap();
            (pending == 0).then_some(())
        },
    )
    .await;
    bob.core().disconnect().await.unwrap();
    assert!(
        alice
            .core()
            .message_receipts(g, mid)
            .await
            .unwrap()
            .is_empty()
    );

    for sender in [&alice, &alice2] {
        sender.core().connect().await.unwrap();
        wait_for("Delivered after reconnect, without Read", 15, || async {
            let receipts = sender.core().message_receipts(g, mid).await.unwrap();
            (receipts
                == [MessageReceipt {
                    account_id: b.account_id,
                    status: ReceiptStatus::Delivered,
                }])
            .then_some(())
        })
        .await;
        let views = sender.core().messages(g, None, 20).await.unwrap();
        assert_eq!(
            views.iter().find(|m| m.id == mid).unwrap().status,
            MessageStatus::Delivered
        );
    }
}

/// F165 both directions, F268, safety numbers: a new device shows the QR, the
/// existing one scans; then that new device shows a QR for a third one. Every
/// conversation (self group, DM, groups) gets the new devices; the contact sees
/// "device added" and no key change. Revoking the *first* device leaves the others
/// fully working (nothing depends on a primary device).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn linking_revocation_and_safety_numbers() {
    let srv = Msvd::start();
    let (mut alice1, mut bob, a, b, dm) = common::befriended_pair(&srv, srv.options()).await;
    let sn = bob.core().safety_number(a.account_id).await.unwrap();
    assert_eq!(sn.digits.len(), 60);
    assert_eq!(sn, alice1.core().safety_number(b.account_id).await.unwrap());
    bob.core().mark_verified(a.account_id, true).await.unwrap();
    assert!(bob.core().contacts().await.unwrap()[0].verified);

    // A group that exists before linking.
    let g = alice1
        .core()
        .create_group("Before".into(), vec![b.account_id])
        .await
        .unwrap();
    wait_conv(&bob, g, "bob joins the group", |v| v.members == 2).await;

    // 1. The new device shows the QR, the existing one scans it.
    let mut alice2 = Client::new("alice2", srv.options()).await;
    let s2 = link_device(&srv, &mut alice1, &mut alice2, DeviceKind::Phone, true).await;
    assert_eq!(s2.account_id, a.account_id);
    assert_eq!(s2.email, a.email);
    assert_ne!(s2.device_id, a.device_id);
    for conv in [dm, g] {
        wait_conv(&alice2, conv, "alice2 in every conversation", |_| true).await;
        wait_system(&bob, conv, "bob sees the new device", |e| {
            *e == SystemEvent::DeviceAdded {
                who: a.account_id,
                kind: DeviceKind::Phone,
            }
        })
        .await;
        wait_for("both of alice's devices", 30, || async {
            (member_devices(&bob, conv, a.account_id).await == 2).then_some(())
        })
        .await;
    }
    // Same AIK: no key change, safety number unchanged, still verified.
    let bc = bob.core().contacts().await.unwrap();
    assert!(!bc[0].key_changed && bc[0].verified);
    assert_eq!(bob.core().safety_number(a.account_id).await.unwrap(), sn);
    assert_eq!(alice2.core().safety_number(b.account_id).await.unwrap(), sn);
    assert!(
        !common::drain(bob.ev())
            .iter()
            .any(|e| matches!(e, Event::KeyChanged { .. }))
    );

    alice2
        .core()
        .send_text(dm, SendText::plain("from the phone"))
        .await
        .unwrap();
    wait_text(&bob, dm, "from the phone").await;
    wait_text(&alice1, dm, "from the phone").await;
    bob.core()
        .send_text(g, SendText::plain("hi both"))
        .await
        .unwrap();
    wait_text(&alice1, g, "hi both").await;
    wait_text(&alice2, g, "hi both").await;

    // 2. The existing device (the one linked last) shows the QR, the new one scans.
    let mut alice3 = Client::new("alice3", srv.options()).await;
    link_device(&srv, &mut alice2, &mut alice3, DeviceKind::Desktop, false).await;
    for conv in [dm, g] {
        wait_conv(&alice3, conv, "alice3 in every conversation", |v| v.members > 0).await;
    }
    let devs = alice3.core().devices().await.unwrap();
    assert_eq!(devs.len(), 3);
    assert_eq!(devs.iter().filter(|d| d.this_device).count(), 1);
    let me3 = devs.iter().find(|d| d.this_device).unwrap();
    assert_eq!(
        (me3.kind, me3.name.as_str()),
        (DeviceKind::Desktop, "alice3")
    );
    assert!(devs.iter().any(|d| d.kind == DeviceKind::Phone));

    // Revoking needs another device; revoking the original works from any of them.
    assert_eq!(
        alice3
            .core()
            .revoke_device(me3.device_id)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::InvalidInput
    );
    alice3.core().revoke_device(a.device_id).await.unwrap();
    wait_for("2 devices", 30, || async {
        (alice2.core().devices().await.ok()?.len() == 2).then_some(())
    })
    .await;
    for conv in [dm, g] {
        wait_for("alice1 removed from the conversation", 60, || async {
            (member_devices(&bob, conv, a.account_id).await == 2).then_some(())
        })
        .await;
    }
    wait_for("alice1 out of the self group", 60, || async {
        (alice2.core().debug_self_group_members().await.unwrap() == 2).then_some(())
    })
    .await;
    bob.core()
        .send_text(dm, SendText::plain("after the revocation"))
        .await
        .unwrap();
    wait_text(&alice2, dm, "after the revocation").await;
    wait_text(&alice3, dm, "after the revocation").await;

    // A group created on a linked device includes our other devices.
    let g2 = alice2
        .core()
        .create_group("After".into(), vec![b.account_id])
        .await
        .unwrap();
    wait_conv(&alice3, g2, "alice3 in the new group", |v| v.members == 2).await;
    wait_conv(&bob, g2, "bob in the new group", |v| v.title == "After").await;
    alice3
        .core()
        .send_text(g2, SendText::plain("desktop here"))
        .await
        .unwrap();
    wait_text(&bob, g2, "desktop here").await;
    wait_text(&alice2, g2, "desktop here").await;

    // Leaving from one device takes the whole account out (F082): our own commit
    // removes alice3, bob commits alice2's removal proposal and succeeds as admin.
    alice2.core().leave(g2).await.unwrap();
    for x in [&alice2, &alice3] {
        wait_conv(x, g2, "left on every device of alice", |v| v.members == 0).await;
    }
    wait_conv(&bob, g2, "bob alone, admin", |v| {
        v.members == 1 && v.my_role == Role::Admin
    })
    .await;
    wait_system(&bob, g2, "alice left", |e| {
        *e == SystemEvent::MemberLeft { who: a.account_id }
    })
    .await;
    // The other conversations are unaffected.
    alice3
        .core()
        .send_text(dm, SendText::plain("still in the DM"))
        .await
        .unwrap();
    wait_text(&bob, dm, "still in the DM").await;
    drop(alice1);
    assert_no_rejections(&[&bob, &alice2, &alice3]).await;
}

/// F179: at most five devices; the sixth is refused with a clear error before any
/// linking happens.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn device_limit() {
    let srv = Msvd::start();
    let opts = msv_core::CoreOptions {
        key_package_target: 8,
        key_package_low_water: 4,
        ..srv.options()
    };
    let mut alice = Client::new("alice1", opts.clone()).await;
    register(&alice, &srv, "alice@example.com").await;
    alice.core().connect().await.unwrap();
    let names = ["alice2", "alice3", "alice4", "alice5"];
    let mut others = Vec::new();
    for (i, name) in names.into_iter().enumerate() {
        let mut c = Client::new(name, opts.clone()).await;
        link_device(&srv, &mut alice, &mut c, DeviceKind::Desktop, i % 2 == 0).await;
        others.push(c);
    }
    wait_for("5 devices in the self group", 60, || async {
        (alice.core().debug_self_group_members().await.unwrap() == 5).then_some(())
    })
    .await;
    let err = alice.core().link_existing_show_qr().await.unwrap_err();
    assert!(err.message.contains("device limit"), "{err}");
    let sixth = Client::new("alice6", opts).await;
    let s = sixth
        .core()
        .link_new_device_show_qr(&srv.url())
        .await
        .unwrap();
    let err = others[0]
        .core()
        .link_existing_scan(&s.qr)
        .await
        .unwrap_err();
    assert!(err.message.contains("device limit"), "{err}");
    assert_eq!(alice.core().devices().await.unwrap().len(), 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guardian_denial_unblocks_group_messages() {
    let srv = Msvd::start();
    let (mut alice, a) = registered(&srv, "alice", "alice@example.com").await;
    let (bob, b) = registered(&srv, "bob", "bob@example.com").await;
    let (carol, c) = registered(&srv, "carol", "carol@example.com").await;
    let (guardian, g) = registered(&srv, "guardian", "guardian@example.com").await;
    make_friends(&alice, &a, &bob, &b).await;
    make_friends(&alice, &a, &carol, &c).await;
    let group = alice
        .core()
        .create_group("Team".into(), vec![b.account_id])
        .await
        .unwrap();
    wait_conv(&bob, group, "existing group", |v| v.members == 2).await;
    srv.supervise(c.account_id, g.account_id);

    alice
        .core()
        .add_members(group, vec![c.account_id])
        .await
        .unwrap();
    let approval = wait_for("pending group admission", 30, || async {
        guardian
            .core()
            .guardian_approvals(None)
            .await
            .ok()?
            .approvals
            .into_iter()
            .find(|p| p.group_id == Some(group) && p.state == GuardianApprovalState::Pending)
    })
    .await;
    assert_eq!(approval.added_account_ids, [c.account_id]);
    let pending = wait_conv(&alice, group, "requester waiting for guardian", |v| {
        v.group_admission
            .as_ref()
            .is_some_and(|a| a.state == GroupAdmissionState::Waiting)
    })
    .await
    .group_admission
    .unwrap();
    assert!(
        bob.core()
            .conversations()
            .await
            .unwrap()
            .iter()
            .find(|v| v.id == group)
            .unwrap()
            .group_admission
            .is_none()
    );
    alice.restart().await;
    wait_conv(&alice, group, "pending survives restart", |v| {
        v.group_admission.as_ref() == Some(&pending)
    })
    .await;

    let queued = alice
        .core()
        .send_text(group, SendText::plain("send after denial"))
        .await
        .unwrap();
    assert!(
        alice
            .core()
            .messages(group, None, 100)
            .await
            .unwrap()
            .iter()
            .any(|m| m.id == queued && m.status == MessageStatus::Queued)
    );
    guardian
        .core()
        .decide_guardian_approval(approval.id, false)
        .await
        .unwrap();
    next_event(
        alice.ev(),
        "guardian denied the group add",
        30,
        |e| matches!(e, Event::GuardianApprovalDenied { conv } if *conv == group),
    )
    .await;
    wait_text(&bob, group, "send after denial").await;
    alice.restart().await;
    wait_conv(&alice, group, "denial survives restart", |v| {
        v.group_admission
            .as_ref()
            .is_some_and(|a| a.token == pending.token && a.state == GroupAdmissionState::Denied)
    })
    .await;
    assert_eq!(alice.core().group_members(group).await.unwrap().len(), 2);
    assert!(
        !carol
            .core()
            .conversations()
            .await
            .unwrap()
            .iter()
            .any(|v| v.id == group)
    );

    // A subsequent commit can be staged and delivered, too.
    alice
        .core()
        .rename_group(group, "Still active".into())
        .await
        .unwrap();
    wait_conv(&bob, group, "rename after denial", |v| {
        v.title == "Still active"
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guardian_cancellation_then_approved_group_add() {
    let srv = Msvd::start();
    let (alice, a) = registered(&srv, "alice", "alice@example.com").await;
    let (bob, b) = registered(&srv, "bob", "bob@example.com").await;
    let (carol, c) = registered(&srv, "carol", "carol@example.com").await;
    let (guardian, g) = registered(&srv, "guardian", "guardian@example.com").await;
    make_friends(&alice, &a, &bob, &b).await;
    make_friends(&alice, &a, &carol, &c).await;
    let group = alice
        .core()
        .create_group("Team".into(), vec![b.account_id])
        .await
        .unwrap();
    wait_conv(&bob, group, "existing group", |v| v.members == 2).await;
    srv.supervise(c.account_id, g.account_id);
    alice
        .core()
        .add_members(group, vec![c.account_id])
        .await
        .unwrap();
    let pending = wait_conv(&alice, group, "requester waiting for guardian", |v| {
        v.group_admission
            .as_ref()
            .is_some_and(|a| a.state == GroupAdmissionState::Waiting)
    })
    .await
    .group_admission
    .unwrap();
    assert!(
        alice
            .core()
            .cancel_group_admission(group, "0".into())
            .await
            .is_err()
    );
    alice
        .core()
        .send_text(group, SendText::plain("send after cancellation"))
        .await
        .unwrap();
    alice
        .core()
        .cancel_group_admission(group, pending.token)
        .await
        .unwrap();
    wait_conv(&alice, group, "cancellation clears status", |v| {
        v.group_admission.is_none()
    })
    .await;
    wait_text(&bob, group, "send after cancellation").await;

    // The local cancellation did not withdraw or consume the relay request.
    let approval = guardian
        .core()
        .guardian_approvals(None)
        .await
        .unwrap()
        .approvals
        .into_iter()
        .find(|a| a.group_id == Some(group))
        .unwrap();
    assert_eq!(approval.state, GuardianApprovalState::Pending);
    alice
        .core()
        .set_admin(group, b.account_id, true)
        .await
        .unwrap();
    wait_conv(&bob, group, "bob is admin", |v| v.my_role == Role::Admin).await;
    alice
        .core()
        .add_members(group, vec![c.account_id])
        .await
        .unwrap();
    let pending_again = wait_conv(&alice, group, "second add waiting", |v| {
        v.group_admission
            .as_ref()
            .is_some_and(|a| a.state == GroupAdmissionState::Waiting)
    })
    .await
    .group_admission
    .unwrap();
    // An unrelated commit may win the epoch. The requester re-plans the same
    // add, while the unchanged account roster keeps the relay approval valid.
    bob.core()
        .rename_group(group, "Renamed while adding".into())
        .await
        .unwrap();
    wait_conv(&alice, group, "pending add replanned", |v| {
        v.title == "Renamed while adding" && v.group_admission.as_ref() == Some(&pending_again)
    })
    .await;
    guardian
        .core()
        .decide_guardian_approval(approval.id, true)
        .await
        .unwrap();
    wait_conv(&carol, group, "approved group welcome", |v| v.members == 3).await;
    wait_conv(&alice, group, "successful add clears status", |v| {
        v.members == 3 && v.group_admission.is_none()
    })
    .await;
    alice
        .core()
        .send_text(group, SendText::plain("send after approval"))
        .await
        .unwrap();
    wait_text(&carol, group, "send after approval").await;
}

/// Groups (F073, F157, F081, F082, F084, F187, F086, F087): roles, renaming, the
/// picture, removal and re-adding, leaving with admin succession, members who aren't
/// each other's contacts, reactions.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn groups_roles_and_membership() {
    let srv = Msvd::start();
    let (mut alice, a) = registered(&srv, "alice", "alice@example.com").await;
    let (mut bob, b) = registered(&srv, "bob", "bob@example.com").await;
    let (mut carol, c) = registered(&srv, "carol", "carol@example.com").await;
    make_friends(&alice, &a, &bob, &b).await;
    make_friends(&alice, &a, &carol, &c).await;
    // Bob and carol are not contacts: adding a stranger is refused.
    let err = bob
        .core()
        .create_group("x".into(), vec![c.account_id])
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Forbidden);

    let g = alice
        .core()
        .create_group("Team".into(), vec![b.account_id, c.account_id])
        .await
        .unwrap();
    for x in [&alice, &bob, &carol] {
        let v = wait_conv(x, g, "group with 3 members", |v| v.members == 3).await;
        assert_eq!(v.kind, ConversationKind::Group);
        assert_eq!(v.title, "Team");
        assert_eq!(v.peer, None);
    }
    assert_eq!(
        wait_conv(&alice, g, "", |_| true).await.my_role,
        Role::Admin
    );
    assert_eq!(wait_conv(&bob, g, "", |_| true).await.my_role, Role::Member);
    wait_system(&carol, g, "carol was added", |e| {
        *e == SystemEvent::MemberAdded {
            by: a.account_id,
            who: c.account_id,
        }
    })
    .await;
    // Members in tenure order; strangers have no name.
    let ms = bob.core().group_members(g).await.unwrap();
    assert_eq!(ms[0].account_id, a.account_id);
    assert_eq!(ms[0].role, Role::Admin);
    assert_eq!(ms[0].display_name.as_deref(), Some("alice@example.com"));
    let carol_seen_by_bob = ms.iter().find(|m| m.account_id == c.account_id).unwrap();
    assert_eq!(carol_seen_by_bob.display_name, None);
    assert_eq!(carol_seen_by_bob.devices, vec![DeviceKind::Desktop]);

    // Strangers' devices verify (their AIK is pinned on first sight).
    let hello = bob
        .core()
        .send_text(g, SendText::plain("hello team"))
        .await
        .unwrap();
    wait_text(&carol, g, "hello team").await;
    wait_text(&alice, g, "hello team").await;
    assert!(carol.core().safety_number(b.account_id).await.is_ok());

    // Reactions (F042): aggregated per emoji.
    alice
        .core()
        .react(g, hello, "👍".into(), false)
        .await
        .unwrap();
    carol
        .core()
        .react(g, hello, "👍".into(), false)
        .await
        .unwrap();
    carol
        .core()
        .react(g, hello, "🎉".into(), false)
        .await
        .unwrap();
    carol
        .core()
        .react(g, hello, "🎉".into(), true)
        .await
        .unwrap();
    next_event(bob.ev(), "reaction update", 30, |e| {
        matches!(e, Event::MessageUpdated { message, .. } if message.id == hello && !message.reactions.is_empty())
    })
    .await;
    wait_for("two thumbs on bob's side", 30, || async {
        let m = bob.core().messages(g, None, 100).await.ok()?;
        let m = m.iter().find(|m| m.id == hello)?;
        (m.reactions.len() == 1
            && m.reactions[0].emoji == "👍"
            && m.reactions[0].accounts.len() == 2)
            .then_some(())
    })
    .await;

    // Only admins rename, change the picture, add or remove (checked locally first).
    let e = bob.core().rename_group(g, "Mine".into()).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Forbidden);
    assert_eq!(
        bob.core()
            .remove_member(g, c.account_id)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Forbidden
    );
    alice.core().rename_group(g, "Team 2".into()).await.unwrap();
    for x in [&bob, &carol] {
        wait_conv(x, g, "renamed", |v| v.title == "Team 2").await;
        wait_system(x, g, "rename line", |e| {
            *e == SystemEvent::Renamed {
                by: a.account_id,
                name: "Team 2".into(),
            }
        })
        .await;
    }
    let picture = vec![0x89, b'P', b'N', b'G', 1, 2, 3];
    alice
        .core()
        .set_group_avatar(g, picture.clone())
        .await
        .unwrap();
    for x in [&alice, &bob, &carol] {
        wait_conv(x, g, "group picture", |v| {
            v.avatar.as_ref() == Some(&picture)
        })
        .await;
    }
    wait_system(&bob, g, "picture line", |e| {
        *e == SystemEvent::AvatarChanged { by: a.account_id }
    })
    .await;
    assert!(
        alice
            .core()
            .set_group_avatar(g, vec![0; 64 * 1024 + 1])
            .await
            .is_err()
    );

    // Bob becomes admin; then he can rename.
    alice.core().set_admin(g, b.account_id, true).await.unwrap();
    wait_conv(&bob, g, "bob is admin", |v| v.my_role == Role::Admin).await;
    wait_system(&carol, g, "admin line", |e| {
        *e == SystemEvent::AdminChanged {
            by: a.account_id,
            who: b.account_id,
            admin: true,
        }
    })
    .await;
    bob.core().rename_group(g, "Bob's".into()).await.unwrap();
    wait_conv(&carol, g, "renamed by bob", |v| v.title == "Bob's").await;

    // Removal (F187): carol is out, keeps her history read-only.
    alice.core().remove_member(g, c.account_id).await.unwrap();
    wait_conv(&carol, g, "carol removed", |v| v.members == 0).await;
    wait_system(&carol, g, "removal line", |e| {
        *e == SystemEvent::MemberRemoved {
            by: a.account_id,
            who: c.account_id,
        }
    })
    .await;
    assert!(
        carol
            .core()
            .send_text(g, SendText::plain("still here?"))
            .await
            .is_err()
    );
    wait_conv(&bob, g, "2 left", |v| v.members == 2).await;
    alice
        .core()
        .send_text(g, SendText::plain("carol can't read this"))
        .await
        .unwrap();
    wait_text(&bob, g, "carol can't read this").await;

    // Re-added: history visibility is MLS-inherent (from joining onward).
    alice
        .core()
        .add_members(g, vec![c.account_id])
        .await
        .unwrap();
    wait_conv(&carol, g, "carol back", |v| v.members == 3).await;
    alice
        .core()
        .send_text(g, SendText::plain("welcome back"))
        .await
        .unwrap();
    wait_text(&carol, g, "welcome back").await;
    let cm = carol.core().messages(g, None, 1000).await.unwrap();
    assert!(!cm.iter().any(
        |m| matches!(&m.body, MessageBody::Text { body, .. } if body == "carol can't read this")
    ));

    // Leaving with admin succession (F082): alice makes bob a member again, then
    // leaves as the only admin; bob (longest-standing) becomes admin.
    alice
        .core()
        .set_admin(g, b.account_id, false)
        .await
        .unwrap();
    wait_conv(&bob, g, "bob not admin", |v| v.my_role == Role::Member).await;
    assert_eq!(
        alice
            .core()
            .set_admin(g, a.account_id, false)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::InvalidInput
    );
    alice.core().leave(g).await.unwrap();
    wait_conv(&alice, g, "alice left", |v| v.members == 0).await;
    for x in [&bob, &carol] {
        wait_conv(x, g, "two left", |v| v.members == 2).await;
        wait_system(x, g, "left line", |e| {
            *e == SystemEvent::MemberLeft { who: a.account_id }
        })
        .await;
    }
    wait_conv(&bob, g, "bob succeeds", |v| v.my_role == Role::Admin).await;
    assert_eq!(
        wait_conv(&carol, g, "", |_| true).await.my_role,
        Role::Member
    );
    bob.core()
        .send_text(g, SendText::plain("just us"))
        .await
        .unwrap();
    wait_text(&carol, g, "just us").await;
    assert!(alice.core().messages(g, None, 1000).await.is_ok());

    for x in [&mut alice, &mut bob, &mut carol] {
        assert!(
            !common::drain(x.ev())
                .iter()
                .any(|e| matches!(e, Event::KeyChanged { .. }))
        );
    }
    assert_no_rejections(&[&alice, &bob, &carol]).await;
}

/// Receivers enforce the commit policy: commits by a non-admin that rename the
/// group or remove another member are rejected, whatever the server accepted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unauthorised_commits_are_rejected() {
    let srv = Msvd::start();
    let (alice, a) = registered(&srv, "alice", "alice@example.com").await;
    let (bob, b) = registered(&srv, "bob", "bob@example.com").await;
    let (carol, c) = registered(&srv, "carol", "carol@example.com").await;
    make_friends(&alice, &a, &bob, &b).await;
    make_friends(&alice, &a, &carol, &c).await;
    let g1 = alice
        .core()
        .create_group("One".into(), vec![b.account_id, c.account_id])
        .await
        .unwrap();
    let g2 = alice
        .core()
        .create_group("Two".into(), vec![b.account_id, c.account_id])
        .await
        .unwrap();
    for g in [g1, g2] {
        for x in [&alice, &bob, &carol] {
            wait_conv(x, g, "group of 3", |v| v.members == 3).await;
        }
    }
    // Bob (not an admin) skips his own checks and the server takes his commits.
    bob.core().debug_set_unchecked(true).unwrap();
    bob.core()
        .rename_group(g1, "Hijacked".into())
        .await
        .unwrap();
    wait_conv(&bob, g1, "bob's own view", |v| v.title == "Hijacked").await;
    for x in [&alice, &carol] {
        wait_for("rename rejected", 30, || async {
            let r = x.core().debug_rejections().await.unwrap();
            r.iter()
                .any(|r| r.contains("only admins change"))
                .then_some(())
        })
        .await;
        assert_eq!(wait_conv(x, g1, "", |_| true).await.title, "One");
    }
    bob.core().remove_member(g2, c.account_id).await.unwrap();
    for x in [&alice, &carol] {
        wait_for("kick rejected", 30, || async {
            let r = x.core().debug_rejections().await.unwrap();
            r.iter()
                .any(|r| r.contains("without being an admin"))
                .then_some(())
        })
        .await;
        assert_eq!(wait_conv(x, g2, "", |_| true).await.members, 3);
    }
    assert_eq!(
        wait_conv(&carol, g2, "", |_| true).await.members,
        3,
        "carol still considers herself a member"
    );
}

/// v1.1 views: DM peer, own profile and Busy, removal events (F049).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn v11_views_and_dm_reactions() {
    let srv = Msvd::start();
    let (mut alice, mut bob, a, b, dm) = common::befriended_pair(&srv, srv.options()).await;
    let v = alice.core().conversations().await.unwrap();
    let v = v.iter().find(|v| v.id == dm).unwrap();
    assert_eq!(v.peer, Some(b.account_id));
    assert_eq!(alice.core().my_profile().await.unwrap().display_name, "");
    alice
        .core()
        .set_profile(msv_core::ProfileInput {
            display_name: "Alice".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        alice.core().my_profile().await.unwrap().display_name,
        "Alice"
    );
    assert!(!alice.core().busy().await.unwrap());
    alice.core().set_busy(true).await.unwrap();
    assert!(alice.core().busy().await.unwrap());
    assert!(!alice.core().contacts().await.unwrap()[0].urgent_allowed);

    let m = bob
        .core()
        .send_text(dm, SendText::plain("react to me"))
        .await
        .unwrap();
    wait_text(&alice, dm, "react to me").await;
    alice.core().react(dm, m, "❤️".into(), false).await.unwrap();
    next_event(bob.ev(), "reaction", 30, |e| {
        matches!(e, Event::MessageUpdated { message, .. }
            if message.id == m && message.reactions.first().is_some_and(|r| r.accounts == [a.account_id]))
    })
    .await;
    assert_eq!(
        alice
            .core()
            .react(dm, [9; 16], "x".into(), false)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );
    common::drain(alice.ev());
    alice.core().delete_for_me(dm, vec![m]).await.unwrap();
    next_event(alice.ev(), "removed", 5, |e| {
        matches!(e, Event::MessageRemoved { conv, message_id } if *conv == dm && *message_id == m)
    })
    .await;
    bob.core()
        .send_text(dm, SendText::plain("again"))
        .await
        .unwrap();
    wait_text(&alice, dm, "again").await;
    common::drain(alice.ev());
    alice.core().clear_history(dm).await.unwrap();
    next_event(
        alice.ev(),
        "cleared",
        5,
        |e| matches!(e, Event::MessageRemoved { conv, .. } if *conv == dm),
    )
    .await;
    assert!(
        alice
            .core()
            .messages(dm, None, 10)
            .await
            .unwrap()
            .is_empty()
    );
}
