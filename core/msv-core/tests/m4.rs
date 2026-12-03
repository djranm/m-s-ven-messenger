//! M4 end-to-end tests against a real msvd (MSVD_BIN):
//! - E2EE attachments, EXIF stripping, content safeguards, voice/video notes, gallery
//! - Sender-only link previews
//! - Linking history transfer (reusing BackupArchive format)
//! - Encrypted backups, 24-word recovery key, restore + MLS external-commit rejoin
//! - Identity reset, account deletion, UnifiedPush built-in registration

mod common;

use common::{Client, Msvd, PASSWORD, befriended_pair, link_device, wait_for};
use msv_core::{
    AttachmentKind, DeviceKind, Event, LinkPreviewView, MediaFilter, MessageBody, PushConfig,
    PushMode, SendAttachment, SendText,
};

#[tokio::test]
async fn attachments_exif_safeguards_notes_gallery_and_link_preview() {
    let srv = Msvd::start();
    let (alice, bob, _, _, dm) = befriended_pair(&srv, srv.options()).await;

    // JPEG with EXIF APP1 segment: client strips EXIF before encrypting.
    let mut jpg = vec![0xFF, 0xD8];
    jpg.extend_from_slice(&[0xFF, 0xE1, 0x00, 0x0A, b'E', b'x', b'i', b'f', 0, 0, 1, 2]);
    jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x02, 0xAA, 0xBB, 0xFF, 0xD9]);
    let img_id = alice
        .core()
        .send_attachment(
            dm,
            SendAttachment {
                kind: AttachmentKind::Image,
                file_name: "../../secret/photo.jpg".into(),
                mime_type: "image/jpeg".into(),
                data: jpg,
                thumbnail: Some(vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
                width: 640,
                height: 480,
                duration_ms: 0,
                waveform: vec![],
                caption: "Vacation photo".into(),
                reply_to: None,
                urgent: false,
                silent: false,
            },
        )
        .await
        .unwrap();

    // Voice note (F104) and dangerous file safeguard (F126).
    let voice_id = alice
        .core()
        .send_attachment(
            dm,
            SendAttachment {
                kind: AttachmentKind::VoiceNote,
                file_name: "note.ogg".into(),
                mime_type: "audio/ogg".into(),
                data: b"OggS-fake-opus-payload".to_vec(),
                thumbnail: None,
                width: 0,
                height: 0,
                duration_ms: 4200,
                waveform: vec![10, 80, 200, 120, 40],
                caption: String::new(),
                reply_to: None,
                urgent: false,
                silent: false,
            },
        )
        .await
        .unwrap();

    let script_id = alice
        .core()
        .send_attachment(
            dm,
            SendAttachment {
                kind: AttachmentKind::File,
                file_name: "install.sh".into(),
                mime_type: "text/plain".into(),
                data: b"#!/bin/sh\necho hi\n".to_vec(),
                thumbnail: None,
                width: 0,
                height: 0,
                duration_ms: 0,
                waveform: vec![],
                caption: String::new(),
                reply_to: None,
                urgent: false,
                silent: false,
            },
        )
        .await
        .unwrap();

    // Text with sender-generated link preview (F103).
    let lp_id = alice
        .core()
        .send_text(
            dm,
            SendText {
                body: "See https://example.org".into(),
                markdown: true,
                link_preview: Some(LinkPreviewView {
                    url: "https://example.org".into(),
                    title: "Example Domain".into(),
                    description: "Illustrative examples".into(),
                    site_name: "Example".into(),
                    thumbnail: None,
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    wait_for("bob receives attachments and link preview", 10, || async {
        let msgs = bob.core().messages(dm, None, 50).await.unwrap();
        let ok = msgs.iter().any(|m| m.id == lp_id)
            && msgs.iter().any(|m| m.id == img_id)
            && msgs.iter().any(|m| m.id == voice_id)
            && msgs.iter().any(|m| m.id == script_id);
        ok.then_some(msgs)
    })
    .await;

    let msgs = bob.core().messages(dm, None, 50).await.unwrap();
    let img_msg = msgs.iter().find(|m| m.id == img_id).unwrap();
    let MessageBody::Attachment(ref att) = img_msg.body else {
        panic!("expected attachment body");
    };
    assert_eq!(att.file_name, "photo.jpg", "path traversal sanitized");
    assert_eq!(att.mime_type, "image/jpeg");
    assert!(!att.dangerous);

    // Bob downloads and decrypts the photo; EXIF must be gone.
    let img_bytes = bob.core().download_attachment(dm, img_id).await.unwrap();
    assert!(!img_bytes.windows(4).any(|w| w == b"Exif"));
    assert!(img_bytes.starts_with(&[0xFF, 0xD8, 0xFF, 0xDA]));

    let script_msg = msgs.iter().find(|m| m.id == script_id).unwrap();
    let MessageBody::Attachment(ref script_att) = script_msg.body else {
        panic!("expected script attachment");
    };
    assert!(script_att.dangerous, "executable extension flagged");

    let lp_msg = msgs.iter().find(|m| m.id == lp_id).unwrap();
    let MessageBody::Text {
        link_preview: Some(ref lp),
        ..
    } = lp_msg.body
    else {
        panic!("expected link preview inside E2EE text");
    };
    assert_eq!(lp.title, "Example Domain");

    // Per-conversation gallery filters (F127).
    let media = bob
        .core()
        .conversation_media(dm, MediaFilter::Media, 50)
        .await
        .unwrap();
    assert_eq!(media.len(), 1);
    assert_eq!(media[0].id, img_id);
    let voices = bob
        .core()
        .conversation_media(dm, MediaFilter::Voice, 50)
        .await
        .unwrap();
    assert_eq!(voices.len(), 1);
    assert_eq!(voices[0].id, voice_id);
    let files = bob
        .core()
        .conversation_media(dm, MediaFilter::Files, 50)
        .await
        .unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].id, script_id);
}

#[tokio::test]
async fn linking_history_backup_restore_rejoin_push_and_delete() {
    let srv = Msvd::start();
    let (mut alice, bob, alice_sum, bob_sum, dm) = befriended_pair(&srv, srv.options()).await;

    let msg_id = alice
        .core()
        .send_text(dm, SendText::plain("remember this history"))
        .await
        .unwrap();
    wait_for("bob receives message", 10, || async {
        bob.core()
            .messages(dm, None, 20)
            .await
            .unwrap()
            .iter()
            .any(|m| m.id == msg_id)
            .then_some(())
    })
    .await;

    // F167: Linking transfers history archive to the newly linked device.
    let mut alice2 = Client::new("alice2", srv.options()).await;
    link_device(&srv, &mut alice, &mut alice2, DeviceKind::Desktop, false).await;
    let hist = alice2.core().messages(dm, None, 20).await.unwrap();
    assert!(
        hist.iter().any(|m| m.id == msg_id),
        "newly linked device received history archive"
    );

    // F219: UnifiedPush built-in config + third-party app registration.
    let pinfo = alice
        .core()
        .set_push_config(PushConfig {
            mode: PushMode::BuiltIn,
            endpoint: String::new(),
            p256dh: vec![],
            auth: vec![],
        })
        .await
        .unwrap();
    assert_eq!(pinfo.mode, PushMode::BuiltIn);
    assert!(!pinfo.vapid_public_key.is_empty());
    let up = alice
        .core()
        .register_up_app("org.example.app", "client-tok-1")
        .await
        .unwrap();
    assert!(up.endpoint.starts_with("/v1/up/"));
    alice
        .core()
        .unregister_up_app("client-tok-1")
        .await
        .unwrap();

    // F149 + F166: 24-word recovery key, encrypted backup on server, restore on fresh device,
    // and rejoin DM via MLS external commit (without needing old devices!).
    let words = alice.core().recovery_key().await.unwrap();
    assert_eq!(words.split_whitespace().count(), 24);
    let binfo = alice.core().create_backup().await.unwrap();
    assert!(binfo.size > 0);

    let export_path = alice.core().data_dir().join("exported.msvbak");
    let einfo = alice.core().export_backup_file(&export_path).await.unwrap();
    assert!(einfo.size > 0);

    // Disconnect Alice's old devices so restore relies purely on server backup + external commit.
    alice.core().disconnect().await.unwrap();
    alice2.core().disconnect().await.unwrap();

    let restored = Client::new("alice-restored", srv.options()).await;
    let sum = restored
        .core()
        .restore_from_server(
            &srv.url(),
            &alice_sum.email,
            PASSWORD,
            &words,
            DeviceKind::Phone,
            "Restored Phone",
        )
        .await
        .unwrap();
    assert_eq!(sum.email, alice_sum.email);
    let restored_msgs = restored.core().messages(dm, None, 20).await.unwrap();
    assert!(restored_msgs.iter().any(|m| m.id == msg_id));

    // Connect triggers MLS external-commit rejoin; then restored device can chat with Bob!
    restored.core().connect().await.unwrap();
    wait_for("restored device rejoins and chats with bob", 15, || async {
        let _ = restored
            .core()
            .send_text(dm, SendText::plain("back from backup"))
            .await;
        bob.core()
            .messages(dm, None, 50)
            .await
            .unwrap()
            .iter()
            .any(
                |m| matches!(&m.body, MessageBody::Text { body, .. } if body == "back from backup"),
            )
            .then_some(())
    })
    .await;

    // F019: Hard delete account + local wipe.
    restored.core().delete_account(PASSWORD).await.unwrap();
    assert!(restored.core().account().await.unwrap().is_none());

    // F166: Identity reset on Bob (lost devices & recovery key).
    bob.core().disconnect().await.unwrap();
    let bob_reset = Client::new("bob-reset", srv.options()).await;
    let reset_sum = bob_reset
        .core()
        .reset_identity(
            &srv.url(),
            &bob_sum.email,
            PASSWORD,
            DeviceKind::Phone,
            "Fresh Phone",
        )
        .await
        .unwrap();
    assert_eq!(reset_sum.email, bob_sum.email);
    bob_reset.core().connect().await.unwrap();
    let _ = Event::AccountDeleted;
}
