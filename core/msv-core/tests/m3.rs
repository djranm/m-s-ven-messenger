//! M3 (messaging essentials) end-to-end tests against a real msvd (MSVD_BIN):
//! replies, edits, deletes for everyone, mentions, markdown, search, permalinks,
//! notifications (urgent/silent/mute/Busy/mentions, delayed on devices that aren't
//! ACTIVE, cleared by another device), note to self, archive, disappearing
//! messages, group profiles of non-contacts, routing cross-checks, email change,
//! synced pins/verification/device names, and DEVICE_REVOKED with a local wipe.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use common::{
    Client, ManualClock, Msvd, PASSWORD, befriend, link_device, next_event, no_event, register,
    wait_for,
};
use msv_core::{
    AccountSummary, Anchor, ChatState, Clock, ContactState, ConversationId, ConversationKind,
    CoreOptions, DeviceKind, ErrorKind, Event, Mention, MessageBody, MessageId, MessageView,
    PresenceState, ProfileInput, SendText, SystemEvent,
};

/// A clock that only moves when advanced (so "within 3 s" doesn't depend on the
/// machine's speed).
#[derive(Clone)]
struct FrozenClock(Arc<AtomicI64>);

impl FrozenClock {
    fn new() -> Self {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        Self(Arc::new(AtomicI64::new(now)))
    }
    fn clock(&self) -> Clock {
        let t = self.0.clone();
        Clock::from_fn(move || t.load(Ordering::SeqCst))
    }
    fn advance(&self, d: Duration) {
        self.0.fetch_add(d.as_millis() as i64, Ordering::SeqCst);
    }
}

fn with_clock(opts: CoreOptions, clock: Clock) -> CoreOptions {
    CoreOptions { clock, ..opts }
}

async fn registered(srv: &Msvd, name: &'static str, email: &str) -> (Client, AccountSummary) {
    let c = Client::new(name, srv.options()).await;
    let s = register(&c, srv, email).await;
    c.core().connect().await.unwrap();
    (c, s)
}

/// `x` requests `y` (by email), `y` accepts; waits for the DM on both sides.
async fn make_friends(
    x: &Client,
    xs: &AccountSummary,
    y: &Client,
    ys: &AccountSummary,
) -> ConversationId {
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
    wait_for("DM", 40, || async {
        y.core().dm_with(xs.account_id).await.ok()
    })
    .await;
    wait_for("DM", 40, || async {
        x.core().dm_with(ys.account_id).await.ok()
    })
    .await
}

/// Waits until `c` has message `id` in `conv` and `pred` holds for it.
async fn wait_msg(
    c: &Client,
    conv: ConversationId,
    id: MessageId,
    what: &str,
    pred: impl Fn(&MessageView) -> bool,
) -> MessageView {
    wait_for(&format!("{}: {what}", c.name), 60, || async {
        let ms = c.core().messages(conv, None, 1000).await.ok()?;
        ms.into_iter().find(|m| m.id == id && pred(m))
    })
    .await
}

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

fn text_of(m: &MessageView) -> &str {
    match &m.body {
        MessageBody::Text { body, .. } => body,
        _ => "",
    }
}

fn is_text(body: &'static str) -> impl Fn(&Event) -> bool {
    move |e| matches!(e, Event::MessageAdded { message, .. } if text_of(message) == body)
}

fn notify(e: &Event) -> bool {
    matches!(e, Event::Notify { .. })
}

/// Whether `conv` is in `c`'s default conversation list.
async fn listed(c: &Client, conv: ConversationId) -> bool {
    c.core()
        .conversations()
        .await
        .unwrap()
        .iter()
        .any(|v| v.id == conv)
}

async fn assert_no_rejections(clients: &[&Client]) {
    for c in clients {
        let r = c.core().debug_rejections().await.unwrap();
        assert!(r.is_empty(), "{} rejected deliveries: {r:?}", c.name);
    }
}

/// F043 replies, F047 edits, F048 delete for everyone, F045 mentions, F039/F066
/// markdown and spoilers, F128 search, F129 permalinks and jumping.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replies_edits_deletes_mentions_and_search() {
    let srv = Msvd::start();
    let (alice, bob, a, b, dm) = common::befriended_pair(&srv, srv.options()).await;
    let body = "hi @bob, **look** ||secret||";
    let mention = Mention {
        account_id: b.account_id,
        start: 3,
        length: 4,
    };
    // Bad input is refused before anything is sent.
    let bad = alice
        .core()
        .send_text(
            dm,
            SendText {
                body: body.into(),
                mentions: vec![Mention {
                    start: 20,
                    length: 50,
                    ..mention.clone()
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(bad.kind, ErrorKind::InvalidInput);
    let bad = alice
        .core()
        .send_text(
            dm,
            SendText {
                body: "re".into(),
                reply_to: Some([9; 16]),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(bad.kind, ErrorKind::NotFound);

    let m1 = alice
        .core()
        .send_text(
            dm,
            SendText {
                body: body.into(),
                markdown: true,
                mentions: vec![mention.clone()],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let v = wait_msg(&bob, dm, m1, "the markdown message", |_| true).await;
    assert_eq!(
        v.body,
        MessageBody::Text {
            body: body.into(),
            markdown: true
        },
        "stored as sent; rendering is the app's"
    );
    assert_eq!(v.mentions, vec![mention.clone()]);

    // A reply quotes the original (markdown stripped, spoiler hidden).
    let r = bob
        .core()
        .send_text(
            dm,
            SendText {
                body: "re: that".into(),
                reply_to: Some(m1),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let v = wait_msg(&alice, dm, r, "the reply", |_| true).await;
    let q = v.reply_to.unwrap();
    assert_eq!((q.id, q.sender), (m1, a.account_id));
    assert_eq!(q.preview, "hi @bob, look ▒▒▒");
    assert!(!q.deleted && !q.unavailable);

    // Search: plain text without markers; user input is never FTS syntax.
    let ids =
        |hits: Vec<msv_core::SearchHit>| hits.iter().map(|h| h.message.id).collect::<Vec<_>>();
    assert_eq!(
        ids(bob.core().search("look", None, 10).await.unwrap()),
        vec![m1]
    );
    assert_eq!(
        ids(bob.core().search("secr", Some(dm), 10).await.unwrap()),
        vec![m1]
    );
    assert!(bob.core().search("**", None, 10).await.unwrap().is_empty());
    assert!(
        bob.core()
            .search("\" OR *", None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        bob.core()
            .search("look", Some([1; 16]), 10)
            .await
            .unwrap()
            .is_empty()
    );

    // Edits: only the sender; mentions move along; the history is kept.
    let e = bob.core().edit(dm, m1, "hijack".into()).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Forbidden);
    alice
        .core()
        .edit(dm, m1, "oh hi @bob, look again".into())
        .await
        .unwrap();
    let v = wait_msg(&bob, dm, m1, "the edit", |m| m.edited).await;
    assert_eq!(text_of(&v), "oh hi @bob, look again");
    assert_eq!(
        v.mentions,
        vec![Mention {
            start: 6,
            ..mention.clone()
        }]
    );
    let h = bob.core().edit_history(dm, m1).await.unwrap();
    assert_eq!(
        h.iter().map(|e| e.body.as_str()).collect::<Vec<_>>(),
        vec![body, "oh hi @bob, look again"]
    );
    assert_eq!(
        ids(bob.core().search("again", None, 10).await.unwrap()),
        vec![m1]
    );
    assert!(
        bob.core()
            .search("secret", None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    let q = wait_msg(&alice, dm, r, "quote follows the edit", |m| {
        m.reply_to
            .as_ref()
            .is_some_and(|q| q.preview.contains("again"))
    })
    .await;
    assert!(q.reply_to.unwrap().preview.starts_with("oh hi"));

    // Delete for everyone: only the sender; a tombstone everywhere.
    let e = bob.core().delete_for_everyone(dm, m1).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Forbidden);
    alice.core().react(dm, r, "👍".into(), false).await.unwrap();
    alice.core().delete_for_everyone(dm, m1).await.unwrap();
    let v = wait_msg(&bob, dm, m1, "the tombstone", |m| m.deleted).await;
    assert_eq!(text_of(&v), "");
    assert!(v.mentions.is_empty() && !v.edited);
    let v = wait_msg(&bob, dm, r, "quote of a deleted message", |m| {
        m.reply_to.as_ref().is_some_and(|q| q.deleted)
    })
    .await;
    assert_eq!(v.reactions.len(), 1, "the reply keeps its reaction");
    assert!(
        bob.core()
            .search("again", None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    let e = alice.core().edit(dm, m1, "back".into()).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidInput);

    // Permalinks and jumping (F129).
    let link = bob.core().permalink(dm, r).await.unwrap();
    assert!(link.starts_with("msv://m/"), "{link}");
    assert_eq!(
        alice.core().resolve_permalink(&link).await.unwrap(),
        Some((dm, r))
    );
    let unknown = link.rsplit_once('/').unwrap().0.to_string() + "/AAAAAAAAAAAAAAAAAAAAAA";
    assert_eq!(bob.core().resolve_permalink(&unknown).await.unwrap(), None);
    assert_eq!(
        bob.core()
            .resolve_permalink("msv://x")
            .await
            .unwrap_err()
            .kind,
        ErrorKind::InvalidInput
    );
    for i in 0..6 {
        alice
            .core()
            .send_text(dm, SendText::plain(format!("filler {i}")))
            .await
            .unwrap();
    }
    wait_for("fillers", 60, || async {
        let n = bob.core().search("filler", None, 100).await.unwrap().len();
        (n == 6).then_some(())
    })
    .await;
    let around = bob
        .core()
        .messages_around(dm, Anchor::Message(r), 3)
        .await
        .unwrap();
    assert_eq!(around.len(), 3);
    assert_eq!(around[1].id, r, "{around:?}");
    let all = bob
        .core()
        .messages_around(dm, Anchor::Time(0), 1000)
        .await
        .unwrap();
    assert_eq!(all, bob.core().messages(dm, None, 1000).await.unwrap());
    assert_no_rejections(&[&alice, &bob]).await;
}

/// F051 urgent/silent, F045 mentions bypassing mute, Busy; F150/F153 notification
/// coordination between devices; F038 note to self; F131 archive.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn notifications_notes_and_archive() {
    let srv = Msvd::start();
    let clock = FrozenClock::new();
    let alice = Client::new("alice", srv.options()).await;
    let bob1 = Client::new("bob", with_clock(srv.options(), clock.clock())).await;
    let (alice, mut bob1, a, b, dm) = befriend(&srv, alice, bob1).await;
    let mut bob2 = Client::new("bob2", srv.options()).await;
    link_device(&srv, &mut bob1, &mut bob2, DeviceKind::Phone, true).await;
    wait_for("bob2 in the DM", 60, || async {
        bob2.core().dm_with(a.account_id).await.ok()
    })
    .await;
    wait_for("alice sees both of bob's devices", 60, || async {
        let ms = alice.core().group_members(dm).await.ok()?;
        (ms.iter()
            .find(|m| m.account_id == b.account_id)?
            .devices
            .len()
            == 2)
            .then_some(())
    })
    .await;
    // bob2 is in use (ACTIVE); bob1 isn't, so it holds notifications back.
    bob2.core()
        .set_presence(PresenceState::Active)
        .await
        .unwrap();
    let send = |body: &'static str, f: fn(SendText) -> SendText| {
        let core = alice.core();
        async move { core.send_text(dm, f(SendText::plain(body))).await.unwrap() }
    };

    // 1. Read on the ACTIVE device first: bob1 withdraws and never notifies.
    let m = send("first", |s| s).await;
    next_event(bob2.ev(), "first", 30, is_text("first")).await;
    let e = next_event(bob2.ev(), "notify", 5, notify).await;
    assert!(
        matches!(&e, Event::Notify { message_id, urgent: false, body, .. } if *message_id == m && body == "first"),
        "{e:?}"
    );
    next_event(bob1.ev(), "first on bob1", 30, is_text("first")).await;
    no_event(bob1.ev(), "early notify", 500, notify).await;
    bob2.core().mark_read(dm, m).await.unwrap();
    next_event(
        bob1.ev(),
        "cleared",
        30,
        |e| matches!(e, Event::NotificationCleared { conv, up_to } if *conv == dm && *up_to == m),
    )
    .await;
    clock.advance(Duration::from_secs(5));
    no_event(bob1.ev(), "notify after read", 1000, notify).await;

    // 2. Nobody reads it: bob1 notifies after the delay.
    let m = send("second", |s| s).await;
    next_event(bob1.ev(), "second", 30, is_text("second")).await;
    no_event(bob1.ev(), "early notify", 500, notify).await;
    clock.advance(Duration::from_secs(4));
    let e = next_event(bob1.ev(), "delayed notify", 10, notify).await;
    assert!(matches!(&e, Event::Notify { message_id, .. } if *message_id == m));
    bob2.core().mark_read(dm, m).await.unwrap();

    // 3. Muted: only mentions of us; silent never; urgent only from allowed senders.
    bob2.core()
        .set_chat_state(
            dm,
            ChatState {
                muted: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let plain: fn(SendText) -> SendText = |s| s;
    let urgent: fn(SendText) -> SendText = |s| SendText { urgent: true, ..s };
    for (body, f) in [("muted", plain), ("urgent but not allowed", urgent)] {
        send(body, f).await;
        next_event(bob2.ev(), body, 30, is_text(body)).await;
        no_event(bob2.ev(), "notify while muted", 300, notify).await;
    }
    let mention = alice
        .core()
        .send_text(
            dm,
            SendText {
                body: "ping @bob".into(),
                mentions: vec![Mention {
                    account_id: b.account_id,
                    start: 5,
                    length: 4,
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let e = next_event(bob2.ev(), "mention notifies", 30, notify).await;
    assert!(
        matches!(&e, Event::Notify { message_id, urgent: false, .. } if *message_id == mention)
    );
    bob2.core().allow_urgent(a.account_id, true).await.unwrap();
    wait_for("urgent_allowed synced", 30, || async {
        let cs = bob1.core().contacts().await.unwrap();
        cs.iter()
            .any(|c| c.account_id == a.account_id && c.urgent_allowed)
            .then_some(())
    })
    .await;
    bob2.core().set_busy(true).await.unwrap();
    send("silent", |s| SendText { silent: true, ..s }).await;
    next_event(bob2.ev(), "silent", 30, is_text("silent")).await;
    no_event(bob2.ev(), "notify for silent", 300, notify).await;
    let u = send("URGENT", |s| SendText { urgent: true, ..s }).await;
    let e = next_event(
        bob2.ev(),
        "urgent notifies through mute and Busy",
        30,
        notify,
    )
    .await;
    assert!(matches!(&e, Event::Notify { message_id, urgent: true, .. } if *message_id == u));
    let v = wait_msg(&bob2, dm, u, "urgent flag", |_| true).await;
    assert!(v.urgent);
    send("busy now", |s| s).await;
    next_event(bob2.ev(), "busy", 30, is_text("busy now")).await;
    no_event(bob2.ev(), "notify while Busy", 300, notify).await;
    bob2.core().set_busy(false).await.unwrap();

    // 4. Note to self: listed, synced between our devices, no notifications.
    let note = bob2.core().note_to_self().await.unwrap();
    let v = bob2.core().conversations().await.unwrap();
    let n = v.iter().find(|v| v.id == note).unwrap();
    assert_eq!(
        (n.kind, n.title.as_str(), n.members),
        (ConversationKind::SelfGroup, "Note to self", 1)
    );
    let milk = bob2
        .core()
        .send_text(note, SendText::plain("remember milk"))
        .await
        .unwrap();
    wait_msg(&bob1, note, milk, "the note on bob1", |_| true).await;
    bob1.core()
        .edit(note, milk, "remember oat milk".into())
        .await
        .unwrap();
    wait_msg(&bob2, note, milk, "the edited note", |m| {
        text_of(m) == "remember oat milk"
    })
    .await;
    assert_eq!(
        bob1.core().nudge(note).await.unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert_eq!(
        bob1.core()
            .search("oat", Some(note), 10)
            .await
            .unwrap()
            .len(),
        1
    );

    // 5. Archive: hidden from the default list, back on news (not muted).
    bob2.core()
        .set_chat_state(
            dm,
            ChatState {
                archived: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!listed(&bob2, dm).await);
    assert!(
        bob2.core()
            .conversations_filtered(true)
            .await
            .unwrap()
            .iter()
            .any(|v| v.id == dm && v.state.archived)
    );
    wait_for("archived on bob1", 30, || async {
        (!listed(&bob1, dm).await).then_some(())
    })
    .await;
    send("news", |s| s).await;
    for c in [&bob1, &bob2] {
        wait_for("unarchived by news", 30, || async {
            listed(c, dm).await.then_some(())
        })
        .await;
    }
    assert_no_rejections(&[&alice, &bob1, &bob2]).await;
}

/// F056 disappearing messages (DM: either side; groups: admins), group members
/// who aren't contacts see each other's profiles, §5.3 routing cross-checks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disappearing_group_profiles_and_routing() {
    let srv = Msvd::start();
    let clock = ManualClock::default();
    let mut alice = Client::new("alice", with_clock(srv.options(), clock.clock())).await;
    let a = register(&alice, &srv, "alice@example.com").await;
    alice.core().connect().await.unwrap();
    let (mut bob, b) = registered(&srv, "bob", "bob@example.com").await;
    let (carol, cs) = registered(&srv, "carol", "carol@example.com").await;
    let dm = make_friends(&alice, &a, &bob, &b).await;
    make_friends(&alice, &a, &carol, &cs).await;
    for (c, name) in [(&bob, "Bob B."), (&carol, "Carol C.")] {
        c.core()
            .set_profile(ProfileInput {
                display_name: name.into(),
                ..Default::default()
            })
            .await
            .unwrap();
    }

    // Bob and Carol aren't contacts; in a shared group they see each other's names.
    let g = alice
        .core()
        .create_group("Trio".into(), vec![b.account_id, cs.account_id])
        .await
        .unwrap();
    for (c, other, name) in [
        (&bob, cs.account_id, "Carol C."),
        (&carol, b.account_id, "Bob B."),
    ] {
        wait_for(&format!("{} sees {name}", c.name), 60, || async {
            let ms = c.core().group_members(g).await.ok()?;
            (ms.iter()
                .find(|m| m.account_id == other)?
                .display_name
                .as_deref()
                == Some(name))
            .then_some(())
        })
        .await;
    }
    assert!(
        !bob.core()
            .contacts()
            .await
            .unwrap()
            .iter()
            .any(|c| c.account_id == cs.account_id),
        "group members don't become contacts"
    );

    // DM: either side sets it; both see it; messages carry an expiry.
    bob.core().set_disappearing(dm, 60).await.unwrap();
    for c in [&alice, &bob] {
        wait_system(c, dm, "disappearing on", |e| {
            *e == SystemEvent::DisappearingChanged {
                by: b.account_id,
                seconds: 60,
            }
        })
        .await;
        wait_for("conversation setting", 30, || async {
            let v = c.core().conversations().await.unwrap();
            (v.iter().find(|v| v.id == dm)?.disappear_after_s == 60).then_some(())
        })
        .await;
    }
    let poof = alice
        .core()
        .send_text(dm, SendText::plain("poof soon"))
        .await
        .unwrap();
    let v = wait_msg(&bob, dm, poof, "a disappearing message", |_| true).await;
    let exp = v.expires_at.expect("expires");
    assert!(
        exp > v.received_at && exp <= v.received_at + 61_000,
        "{v:?}"
    );
    let mine = alice.core().messages(dm, None, 100).await.unwrap();
    assert!(
        mine.iter()
            .find(|m| m.id == poof)
            .unwrap()
            .expires_at
            .is_some()
    );
    let mut aev = alice.events.take().unwrap();
    common::drain(&mut aev);
    clock.advance(Duration::from_secs(120));
    next_event(&mut aev, "expired", 10, |e| {
        matches!(e, Event::MessageRemoved { conv, message_id } if *conv == dm && *message_id == poof)
    })
    .await;
    assert!(
        !alice
            .core()
            .messages(dm, None, 100)
            .await
            .unwrap()
            .iter()
            .any(|m| m.id == poof)
    );
    assert!(
        alice
            .core()
            .search("poof", None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    // Off again.
    alice.core().set_disappearing(dm, 0).await.unwrap();
    wait_system(&bob, dm, "disappearing off", |e| {
        *e == SystemEvent::DisappearingChanged {
            by: a.account_id,
            seconds: 0,
        }
    })
    .await;

    // Groups: admins only.
    let e = bob.core().set_disappearing(g, 30).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Forbidden);
    alice.core().set_disappearing(g, 30).await.unwrap();
    for c in [&bob, &carol] {
        wait_system(c, g, "group disappearing", |e| {
            *e == SystemEvent::DisappearingChanged {
                by: a.account_id,
                seconds: 30,
            }
        })
        .await;
    }
    let m = carol
        .core()
        .send_text(g, SendText::plain("short-lived"))
        .await
        .unwrap();
    let v = wait_msg(&bob, g, m, "group message with expiry", |_| true).await;
    assert!(v.expires_at.is_some());

    // §5.3: a commit whose Routing lies is applied but flagged.
    let mut bev = bob.events.take().unwrap();
    common::drain(&mut bev);
    alice.core().debug_set_lying_routing(true).unwrap();
    assert!(alice.core().debug_self_update(g).await.unwrap());
    next_event(
        &mut bev,
        "integrity warning",
        30,
        |e| matches!(e, Event::IntegrityWarning { conv, .. } if *conv == g),
    )
    .await;
    assert_eq!(bob.core().debug_routing_mismatches().await.unwrap(), 1);
    alice.core().debug_set_lying_routing(false).unwrap();
    alice
        .core()
        .send_text(g, SendText::plain("after the commit"))
        .await
        .unwrap();
    for c in [&bob, &carol] {
        wait_for("message after the flagged commit", 60, || async {
            let ms = c.core().messages(g, None, 100).await.ok()?;
            ms.iter()
                .any(|m| text_of(m) == "after the commit")
                .then_some(())
        })
        .await;
    }
    assert_eq!(carol.core().debug_routing_mismatches().await.unwrap(), 1);
    assert_no_rejections(&[&alice, &bob, &carol]).await;
}

/// F005 email change; a linked device starts with the pins/verification of the
/// others and device names sync (AccountData); DEVICE_REVOKED stops the engine,
/// raises an event and the device can wipe itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn email_change_synced_identity_and_revocation() {
    let srv = Msvd::start();
    let (mut alice1, bob, a, b, _dm) = common::befriended_pair(&srv, srv.options()).await;
    alice1
        .core()
        .mark_verified(b.account_id, true)
        .await
        .unwrap();

    // Email change: the password confirms it; contacts see the new address.
    assert!(
        alice1
            .core()
            .change_email("alice.new@example.com", "wrong password")
            .await
            .is_err()
    );
    assert!(
        alice1
            .core()
            .change_email("not an email", PASSWORD)
            .await
            .is_err()
    );
    alice1
        .core()
        .change_email("Alice.New@example.com", PASSWORD)
        .await
        .unwrap();
    assert_eq!(
        alice1.core().account().await.unwrap().unwrap().email,
        "alice.new@example.com"
    );
    wait_for("bob sees the new email", 30, || async {
        let cs = bob.core().contacts().await.unwrap();
        cs.iter()
            .any(|c| c.account_id == a.account_id && c.email == "alice.new@example.com")
            .then_some(())
    })
    .await;
    alice1.restart().await;
    assert_eq!(
        alice1.core().account().await.unwrap().unwrap().email,
        "alice.new@example.com"
    );

    // A new device: pins and verification come along; names sync both ways.
    let mut alice2 = Client::new("alice-phone", srv.options()).await;
    let s2 = link_device(&srv, &mut alice1, &mut alice2, DeviceKind::Phone, false).await;
    assert_eq!(s2.email, "alice.new@example.com");

    // A later change reaches the other device live (msvd pushes AccountInfo).
    alice1
        .core()
        .change_email("alice.newer@example.com", PASSWORD)
        .await
        .unwrap();
    wait_for(
        "alice2 sees the newer email without reconnecting",
        30,
        || async {
            let acc = alice2.core().account().await.ok()??;
            (acc.email == "alice.newer@example.com").then_some(())
        },
    )
    .await;
    wait_for("bob verified on alice2", 30, || async {
        let cs = alice2.core().contacts().await.unwrap();
        cs.iter()
            .any(|c| c.account_id == b.account_id && c.verified && !c.key_changed)
            .then_some(())
    })
    .await;
    for (c, dev, name) in [
        (&alice1, s2.device_id, "alice-phone"),
        (&alice2, a.device_id, "alice"),
    ] {
        wait_for(&format!("{} knows the name {name}", c.name), 60, || async {
            let ds = c.core().devices().await.ok()?;
            (ds.iter().find(|d| d.device_id == dev)?.name == name).then_some(())
        })
        .await;
    }
    // Un-verifying on one device syncs too.
    alice2
        .core()
        .mark_verified(b.account_id, false)
        .await
        .unwrap();
    wait_for("unverified on alice1", 30, || async {
        let cs = alice1.core().contacts().await.unwrap();
        cs.iter()
            .any(|c| c.account_id == b.account_id && !c.verified)
            .then_some(())
    })
    .await;

    // Revocation: the revoked device learns it on its next login and stops.
    alice1.core().revoke_device(s2.device_id).await.unwrap();
    next_event(alice2.ev(), "device revoked", 60, |e| {
        matches!(e, Event::DeviceRevoked)
    })
    .await;
    let e = alice2.core().connect().await.unwrap_err();
    assert!(
        e.is_server(msv_proto::wire::ErrorCode::DeviceRevoked),
        "{e:?}"
    );
    alice2.core().wipe_local_data().await.unwrap();
    assert!(alice2.core().account().await.unwrap().is_none());
    assert!(alice2.core().conversations().await.unwrap().is_empty());
    assert!(alice2.core().contacts().await.unwrap().is_empty());
    // The wiped core stays empty after a restart: it could register or link again.
    drop(alice2.core.take());
    alice2.open().await;
    assert!(alice2.core().account().await.unwrap().is_none());
}
