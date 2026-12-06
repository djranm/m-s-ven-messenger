mod common;

use common::{Msvd, befriended_pair, wait_for};
use msv_core::{
    AttachmentKind, BatchAttachmentProgress as Progress, ErrorKind, MessageBody, SendAttachment,
    SendBatchAttachments, blobs,
};

fn file(file_name: &str, data: &[u8]) -> SendAttachment {
    SendAttachment {
        kind: AttachmentKind::File,
        file_name: file_name.into(),
        mime_type: "text/plain".into(),
        data: data.to_vec(),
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
async fn delivers_one_batch_with_independent_blobs_and_selective_download() {
    let srv = Msvd::start();
    let (alice, bob, a, _, dm) = befriended_pair(&srv, srv.options()).await;
    let payload = b"identical file contents";
    let mut progress = Vec::new();
    let sent = alice
        .core()
        .send_batch_attachments_with_progress(
            dm,
            SendBatchAttachments {
                files: vec![
                    file("../first.txt", payload),
                    file("empty.txt", b""),
                    file("second.sh", payload),
                ],
                ..Default::default()
            },
            |event| progress.push(event),
        )
        .await
        .unwrap();
    let mid = sent.message_id.unwrap();
    assert_eq!(sent.failures.len(), 1);
    assert_eq!(sent.failures[0].index, 1);
    assert_eq!(
        progress,
        [
            Progress::Uploading { index: 0 },
            Progress::Uploaded { index: 0 },
            Progress::Failed(sent.failures[0].clone()),
            Progress::Uploading { index: 2 },
            Progress::Uploaded { index: 2 },
        ]
    );

    let received = wait_for("the batch", 10, || async {
        let messages = bob.core().messages(dm, None, 20).await.unwrap();
        messages.iter().any(|m| m.id == mid).then_some(messages)
    })
    .await;
    let sent_messages: Vec<_> = received
        .iter()
        .filter(|m| {
            m.sender == a.account_id
                && matches!(
                    m.body,
                    MessageBody::BatchAttachments(_) | MessageBody::Attachment(_)
                )
        })
        .collect();
    assert_eq!(sent_messages.len(), 1);
    let MessageBody::BatchAttachments(files) = &sent_messages[0].body else {
        panic!("expected one batch message");
    };
    assert_eq!(files.iter().map(|f| f.index).collect::<Vec<_>>(), [0, 2]);
    let first = &files[0].attachment;
    let second = &files[1].attachment;
    assert_eq!(first.file_name, "first.txt");
    assert_eq!(second.file_name, "second.sh");
    assert!(second.dangerous);
    assert_ne!(first.blob_id, second.blob_id);
    let blob_dir = srv.dir.path().join("data/blobs");
    let first_path = blob_dir.join(hex::encode(first.blob_id));
    let first_ct = std::fs::read(&first_path).unwrap();
    let second_ct = std::fs::read(blob_dir.join(hex::encode(second.blob_id))).unwrap();
    assert_ne!(first_ct, second_ct);
    assert!(!first_ct.windows(payload.len()).any(|w| w == payload));

    // An unavailable blob doesn't prevent downloading another, and neither the
    // missing index nor the unselected file can populate a local cache entry.
    std::fs::remove_file(&first_path).unwrap();
    assert!(
        bob.core()
            .download_batch_attachment(dm, mid, 0)
            .await
            .is_err()
    );
    assert_eq!(
        bob.core()
            .download_batch_attachment(dm, mid, 1)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );
    assert_eq!(
        bob.core()
            .download_batch_attachment(dm, mid, 2)
            .await
            .unwrap(),
        payload
    );
    assert!(!blobs::is_cached(bob.path(), &first.blob_id));
    assert!(blobs::is_cached(bob.path(), &second.blob_id));
    std::fs::write(first_path, first_ct).unwrap();
    assert_eq!(
        bob.core()
            .download_batch_attachment(dm, mid, 0)
            .await
            .unwrap(),
        payload
    );
    assert!(bob.core().download_attachment(dm, mid).await.is_err());

    let failed = alice
        .core()
        .send_batch_attachments(
            dm,
            SendBatchAttachments {
                files: vec![
                    file("empty.txt", b""),
                    file("package.xdc", b"not a webxdc package"),
                ],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(failed.message_id, None);
    assert_eq!(
        failed.failures.iter().map(|f| f.index).collect::<Vec<_>>(),
        [0, 1]
    );
    let own = alice.core().messages(dm, None, 20).await.unwrap();
    assert_eq!(
        own.iter()
            .filter(|m| matches!(m.body, MessageBody::BatchAttachments(_)))
            .count(),
        1
    );

    // Cached ciphertext alone does not permit opening a locally deleted message.
    bob.core().delete_for_me(dm, vec![mid]).await.unwrap();
    assert_eq!(
        bob.core()
            .download_batch_attachment(dm, mid, 2)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );
}
