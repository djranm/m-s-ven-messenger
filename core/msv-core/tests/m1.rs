//! M1 (buddy list) end-to-end tests against a real msvd (MSVD_BIN): invites,
//! roster data, profiles, presence and active alerts, typing, nudges, message
//! states, the self group, settings and protocol hygiene.

mod common;

use std::time::Duration;

use common::{
    Client, ManualClock, Msvd, PASSWORD, befriended_pair, link_device, next_event, no_event,
    register, wait_for,
};
use msv_core::{
    BuddyGroup, ChatState, ContactState, CoreOptions, DeviceKind, ErrorKind, Event, LastSeen,
    MessageBody, MessageStatus, PresenceState, ProfileInput, SendText, Settings,
};

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

/// The DM (the only conversation besides "Note to self").
async fn unread(c: &Client) -> (u32, Option<[u8; 16]>) {
    let v = dm_view(c).await;
    (v.unread, v.read_up_to)
}

async fn dm_view(c: &Client) -> msv_core::ConversationView {
    c.core()
        .conversations_filtered(true)
        .await
        .unwrap()
        .into_iter()
        .find(|v| v.kind == msv_core::ConversationKind::Dm)
        .expect("a DM")
}

fn with_clock(opts: CoreOptions, clock: &ManualClock) -> CoreOptions {
    CoreOptions {
        clock: clock.clock(),
        ..opts
    }
}

/// F012: invite links register (auto-befriending) or befriend existing accounts;
/// nicknames, buddy groups, active-alert toggles; block/unblock in the views.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invites_roster_and_blocking() {
    let srv = Msvd::start();
    let mut alice = Client::new("alice", srv.options()).await;
    let a = register(&alice, &srv, "alice@example.com").await;
    alice.core().connect().await.unwrap();
    let link = wait_for("invite", 20, || async {
        alice.core().create_invite().await.ok()
    })
    .await;
    assert!(
        link.url
            .starts_with(&format!("msv://invite?s=localhost:{}&c=", srv.port)),
        "{}",
        link.url
    );
    assert!(link.expires_at > now_ms());

    // A link naming another server key is refused: links pin the server (no TOFU).
    let carol = Client::new("carol", srv.options()).await;
    let (head, _) = link.url.split_once("&k=").unwrap();
    let forged = format!("{head}&k={}", "00".repeat(32));
    let err = carol
        .core()
        .register(
            "",
            &forged,
            "carol@example.com",
            PASSWORD,
            DeviceKind::Phone,
            "c",
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Crypto);
    // Registering through the link needs no server URL and befriends the inviter.
    let c = carol
        .core()
        .register(
            "",
            &link.url,
            "carol@example.com",
            PASSWORD,
            DeviceKind::Phone,
            "c",
        )
        .await
        .unwrap();
    carol.core().connect().await.unwrap();
    let dm_ac = wait_for("alice-carol DM", 30, || async {
        alice.core().dm_with(c.account_id).await.ok()
    })
    .await;
    wait_for("carol's DM", 30, || async {
        carol.core().dm_with(a.account_id).await.ok()
    })
    .await;
    // Used once only.
    let dave = Client::new("dave", srv.options()).await;
    let d = register(&dave, &srv, "dave@example.com").await;
    dave.core().connect().await.unwrap();
    let err = wait_for("redeem attempt", 20, || async {
        let e = dave.core().redeem_invite(&link.url).await.err()?;
        (e.kind != ErrorKind::Network).then_some(e) // not connected yet
    })
    .await;
    assert_eq!(err.kind, ErrorKind::Forbidden);
    // An existing account redeems a fresh invite (here as a bare code).
    let link2 = alice.core().create_invite().await.unwrap();
    let code = link2
        .url
        .split("&c=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    dave.core().redeem_invite(code).await.unwrap();
    wait_for("alice-dave DM", 30, || async {
        alice.core().dm_with(d.account_id).await.ok()
    })
    .await;
    // Invites for another server are refused locally.
    let other = link2.url.replace("s=localhost", "s=elsewhere.example");
    assert_eq!(
        dave.core().redeem_invite(&other).await.unwrap_err().kind,
        ErrorKind::InvalidInput
    );

    // Roster data: nickname (also the DM title), buddy groups, active alerts.
    common::drain(alice.ev());
    let cs = alice.core().contacts().await.unwrap();
    assert_eq!(cs.len(), 2);
    assert!(
        cs.iter()
            .all(|c| c.active_alerts && c.state == ContactState::Accepted)
    );
    alice
        .core()
        .set_nickname(c.account_id, Some("  Caro  ".into()))
        .await
        .unwrap();
    next_event(alice.ev(), "ContactsChanged", 5, |e| {
        *e == Event::ContactsChanged
    })
    .await;
    let groups = vec![
        BuddyGroup {
            id: [1; 16],
            name: "Friends".into(),
            members: vec![c.account_id],
            position: 0,
        },
        BuddyGroup {
            id: [2; 16],
            name: "Work".into(),
            members: vec![d.account_id],
            position: 1,
        },
    ];
    alice.core().set_buddy_groups(groups.clone()).await.unwrap();
    alice
        .core()
        .set_active_alerts(d.account_id, false)
        .await
        .unwrap();
    assert_eq!(alice.core().buddy_groups().await.unwrap(), groups);
    let cs = alice.core().contacts().await.unwrap();
    let caro = cs.iter().find(|x| x.account_id == c.account_id).unwrap();
    assert_eq!(caro.nickname.as_deref(), Some("Caro"));
    assert!(
        !cs.iter()
            .find(|x| x.account_id == d.account_id)
            .unwrap()
            .active_alerts
    );
    let convs = alice.core().conversations().await.unwrap();
    assert_eq!(convs.iter().find(|v| v.id == dm_ac).unwrap().title, "Caro");
    assert!(
        alice.core().debug_account_data_version().await.unwrap() > 0,
        "account data version bumped"
    );
    assert_eq!(
        alice
            .core()
            .set_nickname([9; 16], Some("x".into()))
            .await
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );

    // Block: shown as Blocked (no presence/profile); for dave alice just disappears.
    alice.core().block(d.account_id).await.unwrap();
    // (The server's NONE-then-BLOCKED updates may still be on their way.)
    let dv = wait_for("dave blocked", 20, || async {
        let cs = alice.core().contacts().await.unwrap();
        cs.into_iter()
            .find(|x| x.account_id == d.account_id && x.state == ContactState::Blocked)
    })
    .await;
    assert_eq!(dv.presence.overall, PresenceState::Offline);
    assert!(dv.profile.is_none());
    wait_for("dave loses alice", 20, || async {
        let cs = dave.core().contacts().await.unwrap();
        (!cs.iter().any(|x| x.account_id == a.account_id)).then_some(())
    })
    .await;
    // Unblock: no relationship any more.
    alice.core().unblock(d.account_id).await.unwrap();
    wait_for("dave gone from alice", 20, || async {
        let cs = alice.core().contacts().await.unwrap();
        (!cs.iter().any(|x| x.account_id == d.account_id)).then_some(())
    })
    .await;

    // Discoverable (F010) is a server-side setting.
    assert!(alice.core().settings().await.unwrap().discoverable);
    alice
        .core()
        .update_settings(Settings {
            discoverable: false,
            ..Settings::default()
        })
        .await
        .unwrap();
    assert!(!alice.core().settings().await.unwrap().discoverable);
    assert_eq!(
        dave.core()
            .request_contact("alice@example.com")
            .await
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );
    alice
        .core()
        .update_settings(Settings::default())
        .await
        .unwrap();
    dave.core()
        .request_contact("alice@example.com")
        .await
        .unwrap();
    assert_eq!(alice.core().debug_stats().await.unwrap().rejected, 0);
}

/// F017/F018: encrypted profiles, the profile key inside the DM, key rotation on block.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn profiles_and_key_rotation_on_block() {
    let srv = Msvd::start();
    let (mut alice, bob, a, b, conv) = befriended_pair(&srv, srv.options()).await;
    let carol = Client::new("carol", srv.options()).await;
    let c = register(&carol, &srv, "carol@example.com").await;
    carol.core().connect().await.unwrap();
    let link = alice.core().create_invite().await.unwrap();
    wait_for("carol redeems", 20, || async {
        carol.core().redeem_invite(&link.url).await.ok()
    })
    .await;
    wait_for("alice-carol DM", 30, || async {
        carol.core().dm_with(a.account_id).await.ok()
    })
    .await;

    let avatar = vec![7u8; 2000];
    alice
        .core()
        .set_profile(ProfileInput {
            display_name: "Alice A.".into(),
            avatar: Some(avatar.clone()),
            personal_message: "listening to: the radio".into(),
            away_message: String::new(),
        })
        .await
        .unwrap();
    assert_eq!(
        alice.core().account().await.unwrap().unwrap().display_name,
        "Alice A."
    );
    for (who, cl) in [("bob", &bob), ("carol", &carol)] {
        wait_for(&format!("{who} sees alice's profile"), 30, || async {
            let cs = cl.core().contacts().await.unwrap();
            let p = cs
                .iter()
                .find(|x| x.account_id == a.account_id)?
                .profile
                .clone()?;
            (p.display_name == "Alice A."
                && p.avatar.as_deref() == Some(avatar.as_slice())
                && p.personal_message == "listening to: the radio")
                .then_some(())
        })
        .await;
    }
    // Titles use the profile name (no nickname set).
    let convs = bob.core().conversations().await.unwrap();
    assert_eq!(
        convs.iter().find(|v| v.id == conv).unwrap().title,
        "Alice A."
    );
    // Too large for F018.
    let err = alice
        .core()
        .set_profile(ProfileInput {
            avatar: Some(vec![0; 65 << 10]),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidInput);

    // Block bob: the key rotates; carol gets the new key and keeps decrypting.
    alice.core().block(b.account_id).await.unwrap();
    alice
        .core()
        .set_profile(ProfileInput {
            display_name: "Alice (new)".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for("carol sees the re-keyed profile", 30, || async {
        let cs = carol.core().contacts().await.unwrap();
        let p = cs
            .iter()
            .find(|x| x.account_id == a.account_id)?
            .profile
            .clone()?;
        (p.display_name == "Alice (new)").then_some(())
    })
    .await;
    // Bob no longer sees alice at all.
    wait_for("bob loses alice", 20, || async {
        let cs = bob.core().contacts().await.unwrap();
        (!cs.iter().any(|x| x.account_id == a.account_id)).then_some(())
    })
    .await;
    common::drain(alice.ev());
    for cl in [&alice, &bob, &carol] {
        assert_eq!(
            cl.core().debug_stats().await.unwrap().rejected,
            0,
            "{}",
            cl.name
        );
    }
    let _ = c;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn last_seen_requires_reciprocal_sharing_and_clears_on_opt_out() {
    let srv = Msvd::start();
    let (alice, mut bob, a, _b, _conv) = befriended_pair(&srv, srv.options()).await;
    assert!(!alice.core().last_seen_sharing().await.unwrap());
    assert!(!bob.core().last_seen_sharing().await.unwrap());
    alice.core().set_last_seen_sharing(true).await.unwrap();
    let changed = |state, seen| {
        move |event: &Event| matches!(event, Event::PresenceChanged { account_id, presence }
            if *account_id == a.account_id && presence.overall == state && presence.last_seen == seen)
    };
    for state in [PresenceState::Active, PresenceState::Idle] {
        alice.core().set_presence(state).await.unwrap();
        next_event(bob.ev(), "unshared presence", 20, changed(state, None)).await;
    }
    bob.core().set_last_seen_sharing(true).await.unwrap();
    next_event(
        bob.ev(),
        "coarse reciprocal last seen",
        20,
        changed(PresenceState::Idle, Some(LastSeen::Today)),
    )
    .await;
    bob.core().set_last_seen_sharing(false).await.unwrap();
    assert!(!bob.core().last_seen_sharing().await.unwrap());
    let contacts = bob.core().contacts().await.unwrap();
    assert_eq!(contacts[0].presence.last_seen, None);
    assert_eq!(contacts[0].presence.overall, PresenceState::Idle);
}

/// §5.5 / F029: presence views and active alerts with an injected clock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn presence_and_active_alerts() {
    let srv = Msvd::start();
    let clock = ManualClock::default();
    let opts = with_clock(srv.options(), &clock);
    let (alice, mut bob, a, _b, _conv) = befriended_pair(&srv, opts).await;
    let aid = a.account_id;
    let is_alice = move |e: &Event, s: PresenceState| matches!(e, Event::PresenceChanged { account_id, presence } if *account_id == aid && presence.overall == s);
    let alert =
        move |e: &Event| matches!(e, Event::ActiveAlert { account_id, .. } if *account_id == aid);

    alice
        .core()
        .set_presence(PresenceState::Active)
        .await
        .unwrap();
    next_event(bob.ev(), "alice active", 20, |e| {
        is_alice(e, PresenceState::Active)
    })
    .await;
    let cs = bob.core().contacts().await.unwrap();
    assert_eq!(cs[0].presence.device, Some(DeviceKind::Desktop));
    assert_eq!(
        alice
            .core()
            .set_presence(PresenceState::Offline)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::InvalidInput
    );

    // Quiet for 16 minutes, then active: one alert naming the device.
    alice
        .core()
        .set_presence(PresenceState::Idle)
        .await
        .unwrap();
    next_event(bob.ev(), "alice idle", 20, |e| {
        is_alice(e, PresenceState::Idle)
    })
    .await;
    clock.advance(Duration::from_secs(16 * 60));
    alice
        .core()
        .set_presence(PresenceState::Active)
        .await
        .unwrap();
    let e = next_event(bob.ev(), "active alert", 20, alert).await;
    assert_eq!(
        e,
        Event::ActiveAlert {
            account_id: a.account_id,
            device: DeviceKind::Desktop
        }
    );

    // Short break: no alert.
    alice
        .core()
        .set_presence(PresenceState::Idle)
        .await
        .unwrap();
    next_event(bob.ev(), "alice idle", 20, |e| {
        is_alice(e, PresenceState::Idle)
    })
    .await;
    clock.advance(Duration::from_secs(60));
    alice
        .core()
        .set_presence(PresenceState::Active)
        .await
        .unwrap();
    next_event(bob.ev(), "alice active", 20, |e| {
        is_alice(e, PresenceState::Active)
    })
    .await;
    no_event(bob.ev(), "alert", 300, alert).await;

    // Toggle off: no alert even after a long break.
    bob.core()
        .set_active_alerts(a.account_id, false)
        .await
        .unwrap();
    alice
        .core()
        .set_presence(PresenceState::Idle)
        .await
        .unwrap();
    next_event(bob.ev(), "alice idle", 20, |e| {
        is_alice(e, PresenceState::Idle)
    })
    .await;
    clock.advance(Duration::from_secs(20 * 60));
    alice
        .core()
        .set_presence(PresenceState::Active)
        .await
        .unwrap();
    next_event(bob.ev(), "alice active", 20, |e| {
        is_alice(e, PresenceState::Active)
    })
    .await;
    no_event(bob.ev(), "alert", 300, alert).await;

    // Busy is account-wide and visible.
    alice.core().set_busy(true).await.unwrap();
    next_event(
        bob.ev(),
        "alice busy",
        20,
        |e| matches!(e, Event::PresenceChanged { presence, .. } if presence.busy),
    )
    .await;
    // Offline when alice's only device disconnects.
    alice.core().disconnect().await.unwrap();
    next_event(bob.ev(), "alice offline", 20, |e| {
        is_alice(e, PresenceState::Offline)
    })
    .await;
    // Busy persists across reconnects (server side); the device starts idle and
    // re-reports its last state.
    alice.core().connect().await.unwrap();
    let e = next_event(bob.ev(), "alice back", 20, |e| {
        is_alice(e, PresenceState::Active)
    })
    .await;
    assert!(matches!(e, Event::PresenceChanged { presence, .. } if presence.busy));
}

/// F026 typing (throttled, expiring, setting) and F027 nudges (rate limit, setting).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn typing_and_nudges() {
    let srv = Msvd::start();
    let (ca, cb) = (ManualClock::default(), ManualClock::default());
    let alice = Client::new("alice", with_clock(srv.options(), &ca)).await;
    let bob = Client::new("bob", with_clock(srv.options(), &cb)).await;
    let (mut alice, mut bob, a, _b, conv) = common::befriend(&srv, alice, bob).await;
    let aid = a.account_id;
    let typing = move |t: bool| move |e: &Event| matches!(e, Event::Typing { account_id, typing, .. } if *account_id == aid && *typing == t);

    alice.core().set_typing(conv, true).await.unwrap();
    next_event(bob.ev(), "typing", 20, typing(true)).await;
    // No refresh for 8 s: expires at bob.
    cb.advance(Duration::from_secs(9));
    next_event(bob.ev(), "typing expired", 5, typing(false)).await;
    // Throttled: a second "started" within 5 s isn't sent.
    ca.advance(Duration::from_secs(1));
    alice.core().set_typing(conv, true).await.unwrap();
    no_event(bob.ev(), "typing", 500, typing(true)).await;
    ca.advance(Duration::from_secs(5));
    alice.core().set_typing(conv, true).await.unwrap();
    next_event(bob.ev(), "typing again", 20, typing(true)).await;
    alice.core().set_typing(conv, false).await.unwrap();
    next_event(bob.ev(), "typing stopped", 20, typing(false)).await;
    // Off in settings: nothing is sent.
    alice
        .core()
        .update_settings(Settings {
            typing_indicators: false,
            ..alice.core().settings().await.unwrap()
        })
        .await
        .unwrap();
    ca.advance(Duration::from_secs(6));
    alice.core().set_typing(conv, true).await.unwrap();
    no_event(bob.ev(), "typing", 500, typing(true)).await;

    // Nudges.
    let nudge = move |e: &Event| matches!(e, Event::Nudge { account_id, .. } if *account_id == aid);
    let marker = |n: u32| move |e: &Event| matches!(e, Event::MessageAdded { message, .. } if message.body == MessageBody::Text { body: format!("m{n}"), markdown: false, link_preview: None });
    alice.core().nudge(conv).await.unwrap();
    next_event(bob.ev(), "nudge", 20, nudge).await;
    // Again right away: ignored by bob.
    alice.core().nudge(conv).await.unwrap();
    alice
        .core()
        .send_text(conv, SendText::plain("m1"))
        .await
        .unwrap();
    let mut got = false;
    next_event(bob.ev(), "m1", 20, |e| {
        got |= nudge(e);
        marker(1)(e)
    })
    .await;
    assert!(!got, "second nudge within 10 s must be ignored");
    cb.advance(Duration::from_secs(11));
    alice.core().nudge(conv).await.unwrap();
    next_event(bob.ev(), "nudge after 10 s", 20, nudge).await;
    // Bob switches nudges off.
    bob.core()
        .update_settings(Settings {
            nudges: false,
            ..bob.core().settings().await.unwrap()
        })
        .await
        .unwrap();
    cb.advance(Duration::from_secs(11));
    alice.core().nudge(conv).await.unwrap();
    alice
        .core()
        .send_text(conv, SendText::plain("m2"))
        .await
        .unwrap();
    let mut got = false;
    next_event(bob.ev(), "m2", 20, |e| {
        got |= nudge(e);
        marker(2)(e)
    })
    .await;
    assert!(!got, "nudges are off");
    let at_bob = bob.core().messages(conv, None, 100).await.unwrap();
    let at_alice = alice.core().messages(conv, None, 100).await.unwrap();
    let count =
        |ms: &[msv_core::MessageView]| ms.iter().filter(|m| m.body == MessageBody::Nudge).count();
    assert_eq!((count(&at_alice), count(&at_bob)), (4, 2));
    common::drain(alice.ev());
}

/// F054/F070/F212/F033/F069: Sent → Delivered → Read, reciprocal receipts, unread
/// counts and read position, Failed + retry, rate limiting, notifications.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn message_states_receipts_and_notifications() {
    let srv = Msvd::start();
    let (mut alice, mut bob, a, _b, conv) = befriended_pair(&srv, srv.options()).await;
    let mut ids = vec![];
    for i in 0..3 {
        ids.push(
            alice
                .core()
                .send_text(conv, SendText::plain(format!("hi {i}")))
                .await
                .unwrap(),
        );
    }
    wait_for("delivered", 30, || async {
        let ms = alice.core().messages(conv, None, 10).await.unwrap();
        (ms.len() == 3 && ms.iter().all(|m| m.status == MessageStatus::Delivered)).then_some(())
    })
    .await;
    assert_eq!(unread(&bob).await, (3, None));
    bob.core().mark_read(conv, ids[1]).await.unwrap();
    assert_eq!(unread(&bob).await, (1, Some(ids[1])));
    wait_for("read", 30, || async {
        let ms = alice.core().messages(conv, None, 10).await.unwrap();
        (ms[0].status == MessageStatus::Read
            && ms[1].status == MessageStatus::Read
            && ms[2].status == MessageStatus::Delivered)
            .then_some(())
    })
    .await;
    assert_eq!(
        bob.core().mark_read(conv, [3; 16]).await.unwrap_err().kind,
        ErrorKind::NotFound
    );

    // Bob turns read receipts off: no receipt for the last one.
    let off = Settings {
        read_receipts: false,
        ..bob.core().settings().await.unwrap()
    };
    bob.core().update_settings(off).await.unwrap();
    bob.core().mark_read(conv, ids[2]).await.unwrap();
    assert_eq!(unread(&bob).await, (0, Some(ids[2])));
    bob.core()
        .send_text(conv, SendText::plain("sync1"))
        .await
        .unwrap();
    wait_for("sync1", 30, || async {
        let ms = alice.core().messages(conv, None, 10).await.unwrap();
        (ms.len() == 4).then_some(())
    })
    .await;
    let ms = alice.core().messages(conv, None, 10).await.unwrap();
    assert_eq!(ms[2].status, MessageStatus::Delivered);
    // Reciprocal: with her own receipts off, alice doesn't show bob's read state.
    bob.core()
        .update_settings(Settings::default())
        .await
        .unwrap();
    alice
        .core()
        .update_settings(Settings {
            read_receipts: false,
            ..Settings::default()
        })
        .await
        .unwrap();
    let m4 = alice
        .core()
        .send_text(conv, SendText::plain("m4"))
        .await
        .unwrap();
    wait_for("bob has m4", 30, || async {
        let ms = bob.core().messages(conv, None, 10).await.unwrap();
        ms.iter().any(|m| m.id == m4).then_some(())
    })
    .await;
    bob.core().mark_read(conv, m4).await.unwrap();
    bob.core()
        .send_text(conv, SendText::plain("sync2"))
        .await
        .unwrap();
    // Bob's receipt precedes sync2 in the DM, so once sync2 is here it was handled.
    let m = wait_for("sync2", 30, || async {
        let ms = alice.core().messages(conv, None, 10).await.unwrap();
        let m = ms.iter().find(|m| m.id == m4)?.clone();
        (ms.len() == 6 && m.status != MessageStatus::Sent).then_some(m)
    })
    .await;
    assert_eq!(m.status, MessageStatus::Delivered, "reciprocal opt-out");

    // Notifications: muted chat, Busy, silent messages don't notify.
    // An ACTIVE device notifies at once (others wait, F150; see tests/m3.rs).
    bob.core()
        .set_presence(PresenceState::Active)
        .await
        .unwrap();
    let notify = move |e: &Event| matches!(e, Event::Notify { .. });
    let text_added = |t: &'static str| move |e: &Event| matches!(e, Event::MessageAdded { message, .. } if message.body == MessageBody::Text { body: t.into(), markdown: false, link_preview: None });
    common::drain(bob.ev());
    alice
        .core()
        .send_text(conv, SendText::plain("loud"))
        .await
        .unwrap();
    next_event(bob.ev(), "loud", 20, text_added("loud")).await;
    let e = next_event(bob.ev(), "notify", 5, notify).await;
    assert!(
        matches!(e, Event::Notify { title, body, urgent: false, .. } if title == "alice@example.com" && body == "loud")
    );
    bob.core()
        .set_chat_state(
            conv,
            ChatState {
                muted: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    alice
        .core()
        .send_text(conv, SendText::plain("muted"))
        .await
        .unwrap();
    next_event(bob.ev(), "muted", 20, text_added("muted")).await;
    no_event(bob.ev(), "notify", 300, notify).await;
    bob.core()
        .set_chat_state(conv, ChatState::default())
        .await
        .unwrap();
    bob.core().set_busy(true).await.unwrap();
    alice
        .core()
        .send_text(conv, SendText::plain("busy"))
        .await
        .unwrap();
    next_event(bob.ev(), "busy", 20, text_added("busy")).await;
    no_event(bob.ev(), "notify", 300, notify).await;
    bob.core().set_busy(false).await.unwrap();
    alice
        .core()
        .send_text(
            conv,
            SendText {
                silent: true,
                ..SendText::plain("silent")
            },
        )
        .await
        .unwrap();
    next_event(bob.ev(), "silent", 20, text_added("silent")).await;
    no_event(bob.ev(), "notify", 300, notify).await;

    // Client-side limits: a message over max_application_bytes fails without
    // reaching the server; retry sends it once the limit allows.
    alice.core().debug_set_max_application_bytes(1000).unwrap();
    let big = alice
        .core()
        .send_text(conv, SendText::plain("x".repeat(2000)))
        .await
        .unwrap();
    let failed = next_event(alice.ev(), "failed", 20, |e| {
        matches!(e, Event::MessageUpdated { message, .. } if message.id == big && message.status == MessageStatus::Failed)
    })
    .await;
    let _ = failed;
    alice.core().debug_set_max_application_bytes(0).unwrap();
    alice.core().retry_message(conv, big).await.unwrap();
    wait_for("retried", 30, || async {
        let ms = bob.core().messages(conv, None, 100).await.unwrap();
        ms.iter().any(|m| m.id == big).then_some(())
    })
    .await;
    assert_eq!(
        alice
            .core()
            .retry_message(conv, big)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );

    // A burst of messages: nothing lost or failed. (msvd's default Submit limit,
    // 60 burst + 30/s, isn't reachable by one sequential outbox, so RATE_LIMITED
    // handling is covered by the `retry_delay` unit test.)
    let mut burst = vec![];
    for i in 0..60 {
        burst.push(
            alice
                .core()
                .send_text(conv, SendText::plain(format!("burst {i}")))
                .await
                .unwrap(),
        );
    }
    wait_for("burst delivered", 60, || async {
        let ms = bob.core().messages(conv, None, 1000).await.unwrap();
        burst
            .iter()
            .all(|id| ms.iter().any(|m| m.id == *id))
            .then_some(())
    })
    .await;
    let st = alice.core().debug_stats().await.unwrap();
    let ms = alice.core().messages(conv, None, 1000).await.unwrap();
    assert!(ms.iter().all(|m| m.status != MessageStatus::Failed));
    assert_eq!(st.rejected, 0);
    let _ = a;
}

/// §5.1: the self group syncs account data, read markers, delete-for-me / clear
/// history, chat state and profile between devices of one account.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn self_group_syncs_devices() {
    let srv = Msvd::start();
    let mut alice1 = Client::new("alice1", srv.options()).await;
    let mut alice2 = Client::new("alice2", srv.options()).await;
    let bob = Client::new("bob", srv.options()).await;
    let a = register(&alice1, &srv, "alice@example.com").await;
    let b = register(&bob, &srv, "bob@example.com").await;
    alice1.core().connect().await.unwrap();
    bob.core().connect().await.unwrap();
    wait_for("self group", 20, || async {
        (alice1.core().debug_self_group_members().await.unwrap() == 1).then_some(())
    })
    .await;
    // State that exists before the second device: delivered when it joins.
    let custom = Settings {
        sounds: false,
        ..Settings::default()
    };
    alice1.core().update_settings(custom.clone()).await.unwrap();

    let s2 = link_device(&srv, &mut alice1, &mut alice2, DeviceKind::Phone, true).await;
    assert_eq!(s2.account_id, a.account_id);
    assert_ne!(s2.device_id, a.device_id);
    alice2.core().connect().await.unwrap();
    for c in [&alice1, &alice2] {
        wait_for("self group has 2 devices", 30, || async {
            (c.core().debug_self_group_members().await.unwrap() == 2).then_some(())
        })
        .await;
    }
    wait_for("settings synced on join", 30, || async {
        (alice2.core().settings().await.unwrap() == custom).then_some(())
    })
    .await;
    let v = alice2.core().conversations().await.unwrap();
    assert_eq!(v.len(), 1, "only note to self: {v:?}");
    assert_eq!(v[0].kind, msv_core::ConversationKind::SelfGroup);

    // Befriend bob: the DM includes both of alice's devices.
    wait_for("request", 20, || async {
        alice1.core().request_contact("bob@example.com").await.ok()
    })
    .await;
    wait_for("bob sees request", 20, || async {
        let cs = bob.core().contacts().await.unwrap();
        cs.iter()
            .any(|c| c.state == ContactState::Incoming)
            .then_some(())
    })
    .await;
    bob.core()
        .respond_contact(a.account_id, true)
        .await
        .unwrap();
    let conv = wait_for("alice2's DM", 40, || async {
        alice2.core().dm_with(b.account_id).await.ok()
    })
    .await;
    wait_for("alice1's DM", 40, || async {
        alice1.core().dm_with(b.account_id).await.ok()
    })
    .await;
    wait_for("bob's DM", 40, || async {
        bob.core().dm_with(a.account_id).await.ok()
    })
    .await;

    // Account data: nickname, buddy groups, active alerts.
    alice1
        .core()
        .set_nickname(b.account_id, Some("Bobby".into()))
        .await
        .unwrap();
    alice1
        .core()
        .set_active_alerts(b.account_id, false)
        .await
        .unwrap();
    let groups = vec![BuddyGroup {
        id: [4; 16],
        name: "Pals".into(),
        members: vec![b.account_id],
        position: 0,
    }];
    alice1
        .core()
        .set_buddy_groups(groups.clone())
        .await
        .unwrap();
    // Three snapshots in a row; the last (highest version) has everything.
    let v1 = alice1.core().debug_account_data_version().await.unwrap();
    wait_for("account data on alice2", 30, || async {
        (alice2.core().debug_account_data_version().await.unwrap() == v1).then_some(())
    })
    .await;
    let cs = alice2.core().contacts().await.unwrap();
    let c = cs.iter().find(|c| c.account_id == b.account_id).unwrap();
    assert_eq!(c.nickname.as_deref(), Some("Bobby"));
    assert!(!c.active_alerts);
    assert_eq!(alice2.core().buddy_groups().await.unwrap(), groups);

    // Read markers.
    let mut ids = vec![];
    for i in 0..3 {
        ids.push(
            bob.core()
                .send_text(conv, SendText::plain(format!("b{i}")))
                .await
                .unwrap(),
        );
    }
    for c in [&alice1, &alice2] {
        wait_for("3 unread", 30, || async {
            (unread(c).await.0 == 3).then_some(())
        })
        .await;
    }
    alice1.core().mark_read(conv, ids[2]).await.unwrap();
    wait_for("read on alice2", 30, || async {
        (unread(&alice2).await == (0, Some(ids[2]))).then_some(())
    })
    .await;

    // Chat state.
    let st = ChatState {
        pinned: true,
        archived: true,
        marked_unread: false,
        muted: true,
    };
    alice1.core().set_chat_state(conv, st).await.unwrap();
    wait_for("chat state on alice2", 30, || async {
        (dm_view(&alice2).await.state == st).then_some(())
    })
    .await;
    // Archived: left out of the default list (F131).
    assert!(
        !alice2
            .core()
            .conversations()
            .await
            .unwrap()
            .iter()
            .any(|v| v.id == conv)
    );

    // Delete for me, then clear history.
    alice1
        .core()
        .delete_for_me(conv, vec![ids[0]])
        .await
        .unwrap();
    wait_for("deleted on alice2", 30, || async {
        let ms = alice2.core().messages(conv, None, 100).await.unwrap();
        (ms.len() == 2 && !ms.iter().any(|m| m.id == ids[0])).then_some(())
    })
    .await;
    assert_eq!(bob.core().messages(conv, None, 100).await.unwrap().len(), 3);
    alice1.core().clear_history(conv).await.unwrap();
    wait_for("cleared on alice2", 30, || async {
        alice2
            .core()
            .messages(conv, None, 100)
            .await
            .unwrap()
            .is_empty()
            .then_some(())
    })
    .await;
    assert!(
        alice1
            .core()
            .messages(conv, None, 100)
            .await
            .unwrap()
            .is_empty()
    );

    // Profile set on one device shows on the other.
    alice2
        .core()
        .set_profile(ProfileInput {
            display_name: "Alice on phone".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for("own profile on alice1", 30, || async {
        let s = alice1.core().account().await.unwrap()?;
        (s.display_name == "Alice on phone").then_some(())
    })
    .await;
    wait_for("bob sees it", 30, || async {
        let cs = bob.core().contacts().await.unwrap();
        let p = cs.first()?.profile.clone()?;
        (p.display_name == "Alice on phone").then_some(())
    })
    .await;
    for c in [&alice1, &alice2, &bob] {
        assert_eq!(
            c.core().debug_stats().await.unwrap().rejected,
            0,
            "{}",
            c.name
        );
    }
}

/// KeyPackage hygiene: top-up from the server's count and the 4-weekly rotation
/// with replace_all plus a new last-resort package.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn key_package_top_up_and_rotation() {
    let srv = Msvd::start();
    let clock = ManualClock::default();
    let opts = CoreOptions {
        key_package_low_water: 100,
        ..with_clock(srv.options(), &clock)
    };
    let (alice, _bob, _a, _b, _conv) = befriended_pair(&srv, opts).await;
    // The DM consumed packages; maintenance tops them up to the target.
    wait_for("topped up", 30, || async {
        (alice.core().debug_key_package_status().await.ok()? == (100, true)).then_some(())
    })
    .await;
    let before = alice
        .core()
        .debug_stats()
        .await
        .unwrap()
        .key_packages_rotated_at;
    assert!(before > 0);
    clock.advance(Duration::from_secs(29 * 24 * 3600));
    let after = wait_for("rotated", 30, || async {
        let t = alice
            .core()
            .debug_stats()
            .await
            .ok()?
            .key_packages_rotated_at;
        (t > before).then_some(t)
    })
    .await;
    assert!(after as i64 - before as i64 >= 28 * 24 * 3600 * 1000);
    // replace_all: still exactly the target held, not twice as many.
    assert_eq!(
        alice.core().debug_key_package_status().await.unwrap(),
        (100, true)
    );
}
