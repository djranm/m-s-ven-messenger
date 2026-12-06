//! F057: a dedicated MLS content body, with one successful open per receiving device.

use msv_proto::content::{Content, ViewOnce, content::Body, view_once::Kind};
use openmls::prelude::{ExtensionType, MlsGroup};
use prost::{Message as _, encoding};
use rusqlite::{Connection, OptionalExtension as _, params};
use zeroize::Zeroizing;

use crate::api::types::{AttachmentKind, OpenedViewOnce, ViewOnceView};
use crate::error::{CoreError, Result};
use crate::keys::Id;
use crate::storage::mls::MlsProvider;
use crate::sync::Db;
use crate::{blobs, messages, mls};

const BODY_TAG: u32 = 40;
pub(crate) const OUTBOX_INTENT: &str = "view_once";
// Videos use the same cap as photos: both are held entirely in memory.
const MAX_MEDIA_BYTES: usize = 20 << 20;

/// Inspect the raw envelope: a later oneof field could hide tag 40 after decoding,
/// while backups would still preserve that tag and its secret in the raw bytes.
pub(crate) fn has_view_once_tag(mut raw: &[u8]) -> Result<bool> {
    while !raw.is_empty() {
        let (tag, wire_type) = encoding::decode_key(&mut raw)?;
        if tag == BODY_TAG {
            return Ok(true);
        }
        encoding::skip_field(wire_type, tag, &mut raw, encoding::DecodeContext::default())?;
    }
    Ok(false)
}

pub(crate) fn require_support(group: &MlsGroup) -> Result<()> {
    let tree = group.export_ratchet_tree();
    let cap = ExtensionType::Unknown(mls::VIEW_ONCE_CAPABILITY);
    if !group.is_active()
        || tree.leaves().next().is_none()
        || !tree
            .leaves()
            .all(|l| l.capabilities().extensions().contains(&cap))
    {
        return Err(CoreError::forbidden(
            "view-once media requires support from every device in the conversation",
        ));
    }
    Ok(())
}

pub(crate) fn check_conversation(db: &Db, conv: &Id) -> Result<()> {
    let c = db.store.conn();
    if messages::conversation_state(c, conv)? != Some(messages::STATE_ACTIVE)
        || messages::conversation_kind(c, conv)? == Some(messages::CONV_SELF)
    {
        return Err(CoreError::not_found("no such view-once conversation"));
    }
    let p = MlsProvider::new(&db.crypto, c);
    let group = mls::load_group(&p, conv)?
        .ok_or_else(|| CoreError::not_found("no local MLS group for this conversation"))?;
    require_support(&group)
}

fn media_kind(mime: &str) -> Option<(Kind, AttachmentKind)> {
    match mime {
        "image/jpeg" | "image/png" | "image/gif" | "image/webp" => {
            Some((Kind::Image, AttachmentKind::Image))
        }
        "video/mp4" | "video/webm" => Some((Kind::Video, AttachmentKind::Video)),
        _ => None,
    }
}

pub(crate) fn prepare(data: Vec<u8>) -> Result<(Vec<u8>, String, Kind)> {
    // Check the original length before metadata stripping can copy the input.
    if data.len() > MAX_MEDIA_BYTES {
        return Err(CoreError::invalid(
            "view-once media exceeds the 20 MiB limit",
        ));
    }
    let mime = blobs::sniff_mime(&data, "");
    let (kind, _) = media_kind(&mime)
        .ok_or_else(|| CoreError::invalid("view-once media must be a supported image or video"))?;
    let data = if kind == Kind::Image {
        blobs::strip_image_metadata(&data)
    } else {
        data
    };
    Ok((data, mime, kind))
}

pub(crate) fn ciphertext_size(size: usize) -> Option<usize> {
    if !(1..=MAX_MEDIA_BYTES).contains(&size) {
        return None;
    }
    blobs::checked_ciphertext_size(size)
}

fn payload_media(v: &ViewOnce) -> Option<(AttachmentKind, usize, usize)> {
    let (wire_kind, kind) = media_kind(&v.mime_type)?;
    if v.kind != wire_kind as i32 {
        return None;
    }
    let size = usize::try_from(v.size).ok()?;
    Some((kind, size, ciphertext_size(size)?))
}

pub(crate) fn valid_payload(v: &ViewOnce) -> bool {
    v.blob_id.len() == 16 && v.key.len() == 32 && v.sha256.len() == 32 && payload_media(v).is_some()
}

pub(crate) fn view(v: &ViewOnce) -> Option<ViewOnceView> {
    let kind = match Kind::try_from(v.kind).ok()? {
        Kind::Image => AttachmentKind::Image,
        Kind::Video => AttachmentKind::Video,
        Kind::Unspecified => return None,
    };
    Some(ViewOnceView {
        kind,
        available: valid_payload(v),
    })
}

pub(crate) fn is_body(c: &Content) -> bool {
    matches!(c.body, Some(Body::ViewOnce(_)))
}

pub(crate) fn placeholder(c: &Content) -> Option<Content> {
    let Some(Body::ViewOnce(v)) = &c.body else {
        return None;
    };
    Some(Content {
        id: c.id.clone(),
        sent_at_ms: c.sent_at_ms,
        urgent: c.urgent,
        silent: c.silent,
        disappear_after_s: c.disappear_after_s,
        body: Some(Body::ViewOnce(ViewOnce {
            kind: v.kind,
            ..Default::default()
        })),
        ..Default::default()
    })
}

/// A resend (even with a new MLS message) cannot resurrect a removed local copy.
pub(crate) fn remember_received(c: &Connection, conv: &Id, id: &Id) -> Result<bool> {
    Ok(c.execute(
        "INSERT OR IGNORE INTO view_once_received(conv, id) VALUES (?, ?)",
        params![conv.as_slice(), id.as_slice()],
    )? == 1)
}

pub(crate) fn queued_message_exists(c: &Connection, conv: &Id, id: &Id, now: i64) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM messages WHERE conv = ? AND id = ? AND outgoing = 1
         AND deleted = 0 AND (expires_at IS NULL OR expires_at > ?))",
        params![conv.as_slice(), id.as_slice(), now],
        |r| r.get(0),
    )?)
}

pub(crate) struct PendingOpen {
    pub blob_id: Id,
    pub sha256: [u8; 32],
    pub ciphertext_size: usize,
    raw: Zeroizing<Vec<u8>>,
    key: Zeroizing<[u8; 32]>,
    kind: AttachmentKind,
    mime_type: String,
    size: usize,
    placeholder: Vec<u8>,
}

impl PendingOpen {
    pub(crate) fn load(c: &Connection, conv: &Id, id: &Id, now: i64) -> Result<Self> {
        let raw: Vec<u8> = c
            .query_row(
                "SELECT content FROM messages WHERE conv = ? AND id = ? AND outgoing = 0
             AND deleted = 0 AND (expires_at IS NULL OR expires_at > ?)",
                params![conv.as_slice(), id.as_slice(), now],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(unavailable)?;
        let raw = Zeroizing::new(raw);
        let c = Content::decode(raw.as_slice())?;
        let placeholder = placeholder(&c).ok_or_else(unavailable)?.encode_to_vec();
        let Some(Body::ViewOnce(v)) = c.body else {
            return Err(unavailable());
        };
        let media = payload_media(&v);
        let key = Zeroizing::new(v.key);
        let (kind, size, ciphertext_size) = media.ok_or_else(unavailable)?;
        let (Ok(blob_id), Ok(sha256), Ok(k)) = (
            v.blob_id.as_slice().try_into(),
            v.sha256.as_slice().try_into(),
            <[u8; 32]>::try_from(key.as_slice()),
        ) else {
            return Err(unavailable());
        };
        Ok(Self {
            blob_id,
            sha256,
            ciphertext_size,
            raw,
            key: Zeroizing::new(k),
            kind,
            mime_type: v.mime_type,
            size,
            placeholder,
        })
    }

    pub(crate) fn decrypt(&self, ct: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        if ct.len() != self.ciphertext_size {
            return Err(CoreError::crypto("unexpected view-once ciphertext size"));
        }
        let plain = Zeroizing::new(blobs::decrypt_blob(ct, &self.key, &self.sha256)?);
        if plain.len() != self.size || blobs::sniff_mime(&plain, "") != self.mime_type {
            return Err(CoreError::crypto(
                "view-once media does not match its descriptor",
            ));
        }
        Ok(plain)
    }

    /// Commit the irreversible transition before returning bytes to the caller.
    /// Compare the original raw content to guard concurrent opens and deletions.
    pub(crate) fn finish(
        self,
        c: &Connection,
        conv: &Id,
        id: &Id,
        now: i64,
        mut plain: Zeroizing<Vec<u8>>,
    ) -> Result<OpenedViewOnce> {
        let n = c.execute(
            "UPDATE messages SET content = ?1 WHERE conv = ?2 AND id = ?3 AND outgoing = 0
             AND deleted = 0 AND (expires_at IS NULL OR expires_at > ?4) AND content = ?5",
            params![
                self.placeholder,
                conv.as_slice(),
                id.as_slice(),
                now,
                self.raw.as_slice()
            ],
        )?;
        if n != 1 {
            return Err(unavailable());
        }
        Ok(OpenedViewOnce {
            data: std::mem::take(&mut *plain),
            kind: self.kind,
            mime_type: self.mime_type,
        })
    }
}

fn unavailable() -> CoreError {
    CoreError::not_found("view-once media is not available")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;
    use crate::api::types::{MessageBody, MessageStatus};
    use crate::storage::Store;

    #[test]
    fn prepare_caps_images_and_videos_before_processing() {
        for (header, mime, kind) in [
            (b"GIF89a".as_slice(), "image/gif", Kind::Image),
            (b"\0\0\0\x18ftypisom".as_slice(), "video/mp4", Kind::Video),
        ] {
            let mut data = vec![0; MAX_MEDIA_BYTES + 1];
            data[..header.len()].copy_from_slice(header);
            let err = prepare(data).unwrap_err();
            assert_eq!(err.kind, ErrorKind::InvalidInput);
            assert!(err.message.contains("20 MiB"));

            let mut data = vec![0; MAX_MEDIA_BYTES];
            data[..header.len()].copy_from_slice(header);
            let (prepared, actual_mime, actual_kind) = prepare(data).unwrap();
            assert_eq!(prepared.len(), MAX_MEDIA_BYTES);
            assert_eq!(actual_mime, mime);
            assert_eq!(actual_kind, kind);
        }
    }

    #[test]
    fn descriptors_require_a_bounded_nonempty_plaintext() {
        for (mime, kind) in [("image/gif", Kind::Image), ("video/mp4", Kind::Video)] {
            let mut v = ViewOnce {
                kind: kind as i32,
                blob_id: vec![5; 16],
                key: vec![6; 32],
                sha256: vec![7; 32],
                mime_type: mime.into(),
                size: 1,
            };
            for size in [1, MAX_MEDIA_BYTES as u64] {
                v.size = size;
                assert!(valid_payload(&v));
                assert!(view(&v).unwrap().available);
            }
            for size in [0, MAX_MEDIA_BYTES as u64 + 1, u64::MAX] {
                v.size = size;
                assert!(!valid_payload(&v));
                assert!(!view(&v).unwrap().available);
            }
        }
    }

    #[test]
    fn tag_scan_finds_view_once_overwritten_by_later_body() {
        let mut raw = messages::new_content(Body::ViewOnce(ViewOnce::default())).encode_to_vec();
        raw.extend(
            Content {
                body: Some(Body::Text(Default::default())),
                ..Default::default()
            }
            .encode_to_vec(),
        );
        assert!(matches!(
            Content::decode(raw.as_slice()).unwrap().body,
            Some(Body::Text(_))
        ));
        assert!(has_view_once_tag(&raw).unwrap());
        // A tag encoded inside a normal attachment does not identify the envelope.
        let raw = messages::new_content(Body::Attachment(msv_proto::content::Attachment {
            key: vec![0xc2, 0x02, 0x00],
            ..Default::default()
        }))
        .encode_to_vec();
        assert!(!has_view_once_tag(&raw).unwrap());
    }

    #[test]
    fn required_capability_rejects_mixed_version_roster() {
        use crate::keys::{AccountKey, DeviceKey, make_device_cert};
        use crate::storage::{Identity, mls::new_crypto};
        use msv_proto::{content::GroupMeta, wire};
        use openmls::prelude::{Capabilities, CredentialType, KeyPackage};

        fn device(account: Id) -> Identity {
            let aik = AccountKey::generate();
            let device = DeviceKey::generate();
            let device_id = [account[0] + 4; 16];
            let device_kind = wire::DeviceKind::Desktop;
            let cert = make_device_cert(
                &aik,
                &account,
                &device_id,
                &device.public_key(),
                device_kind,
                1,
            )
            .unwrap();
            Identity {
                account_id: account,
                device_id,
                email: String::new(),
                aik,
                device,
                device_kind,
                device_name: String::new(),
                cert,
                display_name: String::new(),
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let st = Store::open(&dir.path().join("mls.db"), &[4; 32]).unwrap();
        let crypto = new_crypto().unwrap();
        let p = MlsProvider::new(&crypto, st.conn());
        let sender = device([1; 16]);
        let legacy = device([2; 16]);
        let mut group = mls::create_group(&p, &sender, &[3; 16], &GroupMeta::default()).unwrap();
        require_support(&group).unwrap();

        let legacy_capabilities = Capabilities::builder()
            .ciphersuites(vec![mls::CIPHERSUITE])
            .credentials(vec![CredentialType::Basic])
            .extensions(vec![
                ExtensionType::Unknown(mls::GROUP_META_EXTENSION),
                ExtensionType::LastResort,
            ])
            .build();
        let kp = KeyPackage::builder()
            .leaf_node_capabilities(legacy_capabilities)
            .build(
                mls::CIPHERSUITE,
                &p,
                &legacy.device.signature_key_pair(),
                mls::credential_with_key(&legacy),
            )
            .unwrap();
        mls::add_members(&p, &mut group, &sender, &[kp.key_package().clone()]).unwrap();
        mls::merge_pending(&p, &mut group).unwrap();
        let err = require_support(&group).unwrap_err();
        assert_eq!(err.kind, crate::ErrorKind::Forbidden);
    }

    #[test]
    fn only_one_verified_open_can_commit_and_key_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("view.db");
        let st = Store::open(&path, &[6; 32]).unwrap();
        let c = st.conn();
        let (conv, id) = ([1; 16], [2; 16]);
        let data = b"GIF89a test image";
        let (ct, key, sha) = blobs::encrypt_blob(data).unwrap();
        messages::insert_conversation(
            c,
            &conv,
            messages::CONV_GROUP,
            None,
            "group",
            messages::STATE_ACTIVE,
        )
        .unwrap();
        let mut content = messages::new_content(Body::ViewOnce(ViewOnce {
            kind: Kind::Image as i32,
            blob_id: vec![5; 16],
            key: key.to_vec(),
            sha256: sha.to_vec(),
            mime_type: "image/gif".into(),
            size: data.len() as u64,
        }));
        content.id = id.to_vec();
        assert!(remember_received(c, &conv, &id).unwrap());
        assert!(
            messages::insert_message(
                c,
                &messages::NewMessage {
                    id: &id,
                    conv: &conv,
                    sender_account: &[3; 16],
                    sender_device: &[4; 16],
                    outgoing: false,
                    sent_at: 1,
                    content: &content.encode_to_vec(),
                    status: MessageStatus::Delivered,
                    group_seq: Some(1),
                    unread: false,
                }
            )
            .unwrap()
        );
        assert!(messages::attachment_proto(c, &conv, &id).unwrap().is_none());

        // An invalid descriptor already in storage must not reach the downloader.
        let with_size = |size| {
            let mut content = content.clone();
            let Some(Body::ViewOnce(ref mut v)) = content.body else {
                unreachable!();
            };
            v.size = size;
            c.execute("UPDATE messages SET content = ?", [content.encode_to_vec()])
                .unwrap();
        };
        with_size(MAX_MEDIA_BYTES as u64 + 1);
        assert!(matches!(
            PendingOpen::load(c, &conv, &id, 2),
            Err(err) if err.kind == ErrorKind::NotFound
        ));
        // Different plaintext sizes can share a padded ciphertext bucket.
        with_size(data.len() as u64 + 1);
        let wrong = PendingOpen::load(c, &conv, &id, 2).unwrap();
        assert_eq!(wrong.ciphertext_size, ct.len());
        assert!(wrong.decrypt(&ct).is_err());

        with_size(data.len() as u64);
        let a = PendingOpen::load(c, &conv, &id, 2).unwrap();
        assert_eq!(a.ciphertext_size, ct.len());
        let err = a.decrypt(b"bad ciphertext").unwrap_err();
        assert_eq!(err.message, "unexpected view-once ciphertext size");
        let b = PendingOpen::load(c, &conv, &id, 2).unwrap();
        let plain_a = a.decrypt(&ct).unwrap();
        let plain_b = b.decrypt(&ct).unwrap();
        assert_eq!(a.finish(c, &conv, &id, 2, plain_a).unwrap().data, data);
        assert!(b.finish(c, &conv, &id, 2, plain_b).is_err());
        drop(st);

        let st = Store::open(&path, &[6; 32]).unwrap();
        let c = st.conn();
        assert!(PendingOpen::load(c, &conv, &id, 2).is_err());
        let m = messages::get_message(c, &conv, &id).unwrap().unwrap();
        assert_eq!(
            m.body,
            MessageBody::ViewOnce(ViewOnceView {
                kind: AttachmentKind::Image,
                available: false
            })
        );
        let raw: Vec<u8> = c
            .query_row("SELECT content FROM messages", [], |r| r.get(0))
            .unwrap();
        assert!(!raw.windows(key.len()).any(|w| w == key));
        assert!(!raw.windows(sha.len()).any(|w| w == sha));
        messages::delete_messages(c, &conv, &[id]).unwrap();
        assert!(!remember_received(c, &conv, &id).unwrap());
    }
}
