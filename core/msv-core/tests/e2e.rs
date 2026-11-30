//! T03: end-to-end tests against a real msvd (MSVD_BIN).

mod common;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use common::{Client, Msvd, wait_for};
use msv_core::{
    AccountSummary, ConnectionState, ContactState, ConversationId, Core, CoreOptions, DeviceKind,
    ErrorKind, Event, MessageBody, MessageStatus, SendText,
};

const PASSWORD: &str = "correct horse battery staple";

async fn register(c: &Client, srv: &Msvd, email: &str) -> AccountSummary {
    c.core()
        .register(
            &srv.url(),
            &srv.invite(),
            email,
            PASSWORD,
            DeviceKind::Desktop,
            c.name,
        )
        .await
        .unwrap()
}

/// Registers two clients, befriends them and waits for the DM on both sides.
async fn befriended_pair(
    srv: &Msvd,
    opts: CoreOptions,
) -> (
    Client,
    Client,
    AccountSummary,
    AccountSummary,
    ConversationId,
) {
    let alice = Client::new("alice", opts.clone()).await;
    let bob = Client::new("bob", opts).await;
    let a = register(&alice, srv, "alice@example.com").await;
    let b = register(&bob, srv, "bob@example.com").await;
    assert!(alice.core().account().await.unwrap().is_some());
    alice.core().connect().await.unwrap();
    bob.core().connect().await.unwrap();

    wait_for("alice's request", 20, || async {
        alice.core().request_contact("bob@example.com").await.ok()
    })
    .await;
    wait_for("bob sees the request", 20, || async {
        let cs = bob.core().contacts().await.unwrap();
        cs.iter()
            .any(|c| c.account_id == a.account_id && c.state == ContactState::Incoming)
            .then_some(())
    })
    .await;
    bob.core()
        .respond_contact(a.account_id, true)
        .await
        .unwrap();

    let conv_a = wait_for("alice's DM", 30, || async {
        alice.core().dm_with(b.account_id).await.ok()
    })
    .await;
    let conv_b = wait_for("bob's DM", 30, || async {
        bob.core().dm_with(a.account_id).await.ok()
    })
    .await;
    assert_eq!(conv_a, conv_b, "DM id is deterministic");
    assert_eq!(
        conv_a,
        msv_core::mls::dm_group_id(&a.account_id, &b.account_id)
    );
    let contacts = alice.core().contacts().await.unwrap();
    assert_eq!(contacts.len(), 1);
    assert_eq!(contacts[0].state, ContactState::Accepted);
    (alice, bob, a, b, conv_a)
}

fn texts(ms: &[msv_core::MessageView], sender: &[u8; 16]) -> Vec<String> {
    ms.iter()
        .filter(|m| &m.sender == sender)
        .map(|m| match &m.body {
            MessageBody::Text { body, .. } => body.clone(),
            other => format!("{other:?}"),
        })
        .collect()
}

/// Waits until `c` holds exactly the expected texts from each sender, in order, with
/// no duplicates, and all of `own`'s messages are Sent (or better).
async fn wait_converged(
    c: &Client,
    conv: ConversationId,
    own: &[u8; 16],
    peer: &[u8; 16],
    own_texts: &[String],
    peer_texts: &[String],
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let last = loop {
        let ms = c.core().messages(conv, None, 10_000).await.unwrap();
        let done = texts(&ms, own) == own_texts
            && texts(&ms, peer) == peer_texts
            && ms
                .iter()
                .filter(|m| &m.sender == own)
                .all(|m| m.status != MessageStatus::Queued);
        if done {
            break ms;
        }
        if std::time::Instant::now() > deadline {
            let st = c.core().debug_stats().await.unwrap();
            let queued = ms
                .iter()
                .filter(|m| m.status == MessageStatus::Queued)
                .count();
            panic!(
                "{} did not converge: own {:?}\npeer {:?}\nqueued {queued} stats {st:?}",
                c.name,
                texts(&ms, own),
                texts(&ms, peer)
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let ids: HashSet<_> = last.iter().map(|m| m.id).collect();
    assert_eq!(ids.len(), last.len(), "duplicate message ids at {}", c.name);
    assert_eq!(
        last.len(),
        own_texts.len() + peer_texts.len(),
        "unexpected extra messages at {}",
        c.name
    );
    assert!(
        last.iter().all(|m| m.status != MessageStatus::Failed),
        "failed messages at {}",
        c.name
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t03_dm_survives_server_and_client_restarts() {
    let mut srv = Msvd::start();
    let (mut alice, mut bob, a, b, conv) = befriended_pair(&srv, srv.options()).await;
    let (mut sent_a, mut sent_b) = (Vec::<String>::new(), Vec::<String>::new());

    async fn send(c: &Client, conv: ConversationId, log: &mut Vec<String>, text: String) {
        c.core()
            .send_text(conv, SendText::plain(text.clone()))
            .await
            .unwrap();
        log.push(text);
    }

    // Round 1: both ways, online.
    for i in 0..5 {
        send(&alice, conv, &mut sent_a, format!("a{i}")).await;
        send(&bob, conv, &mut sent_b, format!("b{i}")).await;
    }
    wait_converged(&alice, conv, &a.account_id, &b.account_id, &sent_a, &sent_b).await;
    wait_converged(&bob, conv, &b.account_id, &a.account_id, &sent_b, &sent_a).await;
    let evs = common::drain(bob.events.as_mut().unwrap());
    assert!(
        evs.contains(&Event::Connection(ConnectionState::Online)),
        "{evs:?}"
    );
    assert!(evs.contains(&Event::ContactsChanged));
    assert!(evs.contains(&Event::ConversationsChanged));
    let added = evs.iter().filter(|e| matches!(e, Event::MessageAdded { conv: c, message } if *c == conv && message.sender == a.account_id)).count();
    assert_eq!(added, 5, "one MessageAdded per incoming message");
    assert!(
        evs.iter()
            .any(|e| matches!(e, Event::Notify { title, .. } if title == "alice@example.com"))
    );
    assert!(evs.iter().any(|e| matches!(e, Event::MessageUpdated { message, .. } if message.status == MessageStatus::Sent)));

    // Round 2: kill msvd mid-conversation (some messages in flight), queue more while
    // it's down, restart it, and drop/restart clients along the way.
    for i in 5..10 {
        send(&alice, conv, &mut sent_a, format!("a{i}")).await;
    }
    srv.kill();
    for i in 10..15 {
        send(&alice, conv, &mut sent_a, format!("a{i}")).await;
        send(&bob, conv, &mut sent_b, format!("b{i}")).await;
    }
    bob.restart().await; // client restart while the server is down
    tokio::time::sleep(Duration::from_millis(300)).await;
    srv.restart();
    for i in 15..20 {
        send(&bob, conv, &mut sent_b, format!("b{i}")).await;
    }
    alice.core().debug_drop_connection(); // network drop
    for i in 20..25 {
        send(&alice, conv, &mut sent_a, format!("a{i}")).await;
    }
    alice.restart().await;
    bob.core().debug_drop_connection();
    for i in 25..30 {
        send(&bob, conv, &mut sent_b, format!("b{i}")).await;
        send(&alice, conv, &mut sent_a, format!("a{i}")).await;
    }

    wait_converged(&alice, conv, &a.account_id, &b.account_id, &sent_a, &sent_b).await;
    wait_converged(&bob, conv, &b.account_id, &a.account_id, &sent_b, &sent_a).await;

    for c in [&alice, &bob] {
        let s = wait_for("outbox drained", 20, || async {
            let s = c.core().debug_stats().await.unwrap();
            (s.outbox_len == 0).then_some(s)
        })
        .await;
        assert_eq!(s.rejected, 0, "{} rejected deliveries", c.name);
        let convs = c.core().conversations().await.unwrap();
        assert_eq!(convs.len(), 1);
        assert!(convs[0].last_message.is_some());
    }
    // A cold restart sees the same history (everything was persisted).
    alice.restart().await;
    let ms = alice.core().messages(conv, None, 10_000).await.unwrap();
    assert_eq!(ms.len(), sent_a.len() + sent_b.len());
    // Pagination: `before` is exclusive, newest last.
    let page = alice
        .core()
        .messages(conv, Some(ms[10].id), 5)
        .await
        .unwrap();
    assert_eq!(
        page.iter().map(|m| m.id).collect::<Vec<_>>(),
        ms[5..10].iter().map(|m| m.id).collect::<Vec<_>>()
    );
    // Stubs answer with a milestone, not a panic.
    let e = alice
        .core()
        .create_group("x".into(), vec![])
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unimplemented { milestone: "M2" });
}

/// Both sides run frequent self-update commits while chatting: commits race
/// (EPOCH_CONFLICT, F228) and application messages cross epochs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn self_updates_race_with_messages() {
    let srv = Msvd::start();
    let opts = CoreOptions {
        self_update_interval: Duration::from_millis(300),
        maintenance_interval: Duration::from_millis(150),
        ..srv.options()
    };
    let (alice, bob, a, b, conv) = befriended_pair(&srv, opts).await;
    let (mut sent_a, mut sent_b) = (Vec::new(), Vec::new());
    for i in 0..30 {
        let (ta, tb) = (format!("a{i}"), format!("b{i}"));
        alice
            .core()
            .send_text(conv, SendText::plain(ta.clone()))
            .await
            .unwrap();
        bob.core()
            .send_text(conv, SendText::plain(tb.clone()))
            .await
            .unwrap();
        sent_a.push(ta);
        sent_b.push(tb);
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    wait_converged(&alice, conv, &a.account_id, &b.account_id, &sent_a, &sent_b).await;
    wait_converged(&bob, conv, &b.account_id, &a.account_id, &sent_b, &sent_a).await;
    for c in [&alice, &bob] {
        assert_eq!(
            c.core().debug_stats().await.unwrap().rejected,
            0,
            "{} rejected deliveries",
            c.name
        );
    }
}

/// F228: both sides queue a commit for the same epoch while offline, plus messages
/// behind it. On reconnect one commit wins; the loser gets EPOCH_CONFLICT, processes
/// the winner, and its messages still go out (re-encrypted in the new epoch).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_commits_epoch_conflict() {
    let srv = Msvd::start();
    let (alice, bob, a, b, conv) = befriended_pair(&srv, srv.options()).await;
    alice.core().disconnect().await.unwrap();
    bob.core().disconnect().await.unwrap();
    let (mut sent_a, mut sent_b) = (Vec::new(), Vec::new());
    assert!(alice.core().debug_self_update(conv).await.unwrap());
    assert!(bob.core().debug_self_update(conv).await.unwrap());
    for i in 0..3 {
        alice
            .core()
            .send_text(conv, SendText::plain(format!("a{i}")))
            .await
            .unwrap();
        bob.core()
            .send_text(conv, SendText::plain(format!("b{i}")))
            .await
            .unwrap();
        sent_a.push(format!("a{i}"));
        sent_b.push(format!("b{i}"));
    }
    alice.core().connect().await.unwrap();
    bob.core().connect().await.unwrap();
    wait_converged(&alice, conv, &a.account_id, &b.account_id, &sent_a, &sent_b).await;
    wait_converged(&bob, conv, &b.account_id, &a.account_id, &sent_b, &sent_a).await;
    let (sa, sb) = (
        alice.core().debug_stats().await.unwrap(),
        bob.core().debug_stats().await.unwrap(),
    );
    assert_eq!(
        sa.epoch_conflicts + sb.epoch_conflicts,
        1,
        "exactly one commit loses: {sa:?} {sb:?}"
    );
    assert_eq!((sa.rejected, sb.rejected), (0, 0));
    // The group still works afterwards.
    alice
        .core()
        .send_text(conv, SendText::plain("after"))
        .await
        .unwrap();
    sent_a.push("after".into());
    wait_converged(&bob, conv, &b.account_id, &a.account_id, &sent_b, &sent_a).await;
}

/// Invariant 4: a client offering only classical key exchange is refused by msvd,
/// while ours (X25519MLKEM768 only) gets through the full msv handshake.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classical_only_client_is_refused() {
    let srv = Msvd::start();
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(rustls::pki_types::CertificateDer::from(srv.ca_der.clone()))
        .unwrap();

    let mut classical = rustls::crypto::aws_lc_rs::default_provider();
    classical.kx_groups = vec![
        rustls::crypto::aws_lc_rs::kx_group::X25519,
        rustls::crypto::aws_lc_rs::kx_group::SECP256R1,
    ];
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(classical))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", srv.port))
        .await
        .unwrap();
    let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let res = tokio_rustls::TlsConnector::from(Arc::new(cfg))
        .connect(name, tcp)
        .await;
    assert!(res.is_err(), "classical-only TLS handshake must fail");

    // Our client config through msv-core's transport (also used by Core).
    let pq = msv_core::transport::client_config(&srv.options().tls).unwrap();
    let (conn, _events) = msv_core::transport::connect(&srv.url(), pq.clone(), None)
        .await
        .unwrap();
    assert_eq!(
        conn.hello.server_public_key.len(),
        msv_core::keys::ACCOUNT_PUBLIC_KEY_LEN
    );
    assert_eq!(conn.binding().len(), 32);

    // A wrong pinned server key is refused.
    let err = msv_core::transport::connect(&srv.url(), pq, Some(&[0u8; 1952]))
        .await
        .err()
        .unwrap();
    assert_eq!(err.kind, ErrorKind::Crypto);
}

/// Registration errors surface as typed errors, and a registered core reopens.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn register_errors_and_reopen() {
    let srv = Msvd::start();
    let c = Client::new("carol", srv.options()).await;
    let err = c
        .core()
        .register(
            &srv.url(),
            "not-a-code",
            "carol@example.com",
            PASSWORD,
            DeviceKind::Phone,
            "p",
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Forbidden);
    assert!(c.core().account().await.unwrap().is_none());
    let acct = register(&c, &srv, "carol@example.com").await;
    let stats = c.core().debug_stats().await.unwrap();
    assert_eq!(stats.key_packages_outstanding, 100);
    let reopened = Core::open_with(c.path(), c.keystore.clone(), srv.options()).await;
    // The first Core still holds the database; SQLite allows a second connection.
    let reopened = reopened.unwrap();
    assert_eq!(reopened.account().await.unwrap().unwrap(), acct);
    // The wrong key can't open it.
    let wrong = Arc::new(msv_core::InMemoryKeyStore::with_key([9u8; 32]));
    assert_eq!(
        Core::open_with(c.path(), wrong, srv.options())
            .await
            .err()
            .unwrap()
            .kind,
        ErrorKind::Storage
    );
}
