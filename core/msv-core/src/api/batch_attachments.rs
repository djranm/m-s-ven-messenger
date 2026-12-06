//! F262: upload individual blobs, then queue one MLS message containing the successful references.

use msv_proto::{
    content::{self, Attachment, BatchAttachments, batch_attachments::Entry, content::Body},
    wire,
};
use zeroize::Zeroizing;

use super::{
    AttachmentKind, BatchAttachmentFailure, BatchAttachmentProgress, BatchAttachmentView,
    ConversationId, Core, MessageId, SendAttachment, SendBatchAttachments,
    SendBatchAttachmentsResult,
};
use crate::{
    blobs,
    error::{CoreError, Result},
    keys::id_from,
    messages, storage, webxdc,
};

pub const MAX_BATCH_FILES: usize = 10;
pub const MAX_BATCH_BYTES: u64 = 100 << 20;
// Keep ten maximum-size metadata entries within the default MLS application limit after padding.
const MAX_CAPTION_BYTES: usize = 1024;
const MAX_WAVEFORM_BARS: usize = 512;
const MAX_MIME_BYTES: usize = 255;
const MAX_FILENAME_BYTES: usize = 128 * 4; // sanitize_filename retains at most 128 characters

fn valid_count(n: usize) -> bool {
    (1..=MAX_BATCH_FILES).contains(&n)
}

fn check_total(sizes: impl IntoIterator<Item = u64>) -> Result<()> {
    sizes.into_iter().try_fold(0u64, |total, size| {
        total
            .checked_add(size)
            .filter(|&n| n <= MAX_BATCH_BYTES)
            .ok_or_else(|| {
                CoreError::invalid("batch attachments exceed the 100 MiB aggregate limit")
            })
    })?;
    Ok(())
}

fn check_metadata(thumbnail: usize, caption: usize, waveform: usize, mime: usize) -> Result<()> {
    if thumbnail > blobs::MAX_THUMBNAIL_BYTES
        || caption > MAX_CAPTION_BYTES
        || waveform > MAX_WAVEFORM_BARS
        || mime > MAX_MIME_BYTES
    {
        return Err(CoreError::invalid(
            "batch attachment metadata exceeds limits",
        ));
    }
    Ok(())
}

pub(crate) fn validate(batch: &BatchAttachments) -> Result<()> {
    if !valid_count(batch.entries.len()) {
        return Err(CoreError::invalid("a batch must contain 1–10 attachments"));
    }
    let mut prev = None;
    let mut blob_ids = Vec::with_capacity(batch.entries.len());
    for entry in &batch.entries {
        if entry.index as usize >= MAX_BATCH_FILES || prev.is_some_and(|p| p >= entry.index) {
            return Err(CoreError::invalid("invalid batch attachment index"));
        }
        prev = Some(entry.index);
        let a = entry
            .attachment
            .as_ref()
            .ok_or_else(|| CoreError::invalid("missing batch attachment reference"))?;
        let blob_id = id_from(&a.blob_id, "blob id")?;
        if a.key.len() != 32 || a.sha256.len() != 32 || blob_ids.contains(&blob_id) {
            return Err(CoreError::invalid(
                "invalid or repeated batch blob reference",
            ));
        }
        blob_ids.push(blob_id);
        check_metadata(
            a.thumbnail.len(),
            a.caption.len(),
            a.waveform.len(),
            a.mime_type.len(),
        )?;
        if a.size == 0
            || a.file_name.len() > MAX_FILENAME_BYTES
            || is_webxdc(&a.file_name, &a.mime_type)
        {
            return Err(CoreError::invalid("invalid batch attachment size or type"));
        }
    }
    check_total(
        batch
            .entries
            .iter()
            .filter_map(|e| e.attachment.as_ref().map(|a| a.size)),
    )
}

pub(crate) fn view(batch: &BatchAttachments) -> Option<Vec<BatchAttachmentView>> {
    validate(batch).ok()?;
    batch
        .entries
        .iter()
        .map(|e| {
            Some(BatchAttachmentView {
                index: e.index,
                attachment: messages::attachment_view(e.attachment.as_ref()?)?,
            })
        })
        .collect()
}

// webxdc uses the dedicated single-attachment pipeline, not an ordinary batch download.
fn is_webxdc(file_name: &str, mime_type: &str) -> bool {
    webxdc::is_package_attachment(&blobs::sanitize_filename(file_name), mime_type)
}

fn prepare(att: SendAttachment) -> Result<(Zeroizing<Vec<u8>>, Attachment)> {
    if att.data.is_empty() {
        return Err(CoreError::invalid("attachment is empty"));
    }
    check_metadata(
        att.thumbnail.as_ref().map_or(0, Vec::len),
        att.caption.len(),
        att.waveform.len(),
        att.mime_type.len(),
    )?;
    let file_name = blobs::sanitize_filename(&att.file_name);
    if webxdc::is_package_attachment(&file_name, &att.mime_type) {
        return Err(CoreError::invalid(
            "webxdc packages must be sent individually",
        ));
    }
    let raw = Zeroizing::new(att.data);
    let mime_type = blobs::sniff_mime(&raw, &att.mime_type);
    let data = if att.kind == AttachmentKind::Image
        || mime_type.starts_with("image/")
        || att
            .mime_type
            .get(..6)
            .is_some_and(|s| s.eq_ignore_ascii_case("image/"))
    {
        Zeroizing::new(blobs::strip_image_metadata(&raw))
    } else {
        raw
    };
    let kind = match att.kind {
        AttachmentKind::File => content::attachment::Kind::File,
        AttachmentKind::Image => content::attachment::Kind::Image,
        AttachmentKind::VoiceNote => content::attachment::Kind::VoiceNote,
        AttachmentKind::VideoNote => content::attachment::Kind::VideoNote,
        AttachmentKind::Video => content::attachment::Kind::Video,
    };
    let reference = Attachment {
        mime_type,
        size: data.len() as u64,
        file_name,
        thumbnail: att
            .thumbnail
            .map_or_else(Vec::new, |b| blobs::strip_image_metadata(&b)),
        width: att.width,
        height: att.height,
        kind: kind as i32,
        duration_ms: att.duration_ms,
        waveform: att.waveform.into_iter().map(u32::from).collect(),
        caption: att.caption,
        ..Default::default()
    };
    Ok((data, reference))
}

impl Core {
    /// Sends the successful files as one displayed message. Failed files retain
    /// their original selection indices and are never included in that message.
    pub async fn send_batch_attachments(
        &self,
        conv: ConversationId,
        batch: SendBatchAttachments,
    ) -> Result<SendBatchAttachmentsResult> {
        self.send_batch_attachments_with_progress(conv, batch, |_| {})
            .await
    }

    /// As [`Self::send_batch_attachments`], with per-file upload stages. Files are
    /// processed sequentially to cap transient memory use. `Uploaded` does not
    /// imply delivery: only the final shared message carries the blob keys.
    pub async fn send_batch_attachments_with_progress(
        &self,
        conv: ConversationId,
        batch: SendBatchAttachments,
        mut progress: impl FnMut(BatchAttachmentProgress) + Send,
    ) -> Result<SendBatchAttachmentsResult> {
        if !valid_count(batch.files.len()) {
            return Err(CoreError::invalid("a batch must contain 1–10 attachments"));
        }
        if batch.urgent && batch.silent {
            return Err(CoreError::invalid(
                "a message can't be both urgent and silent",
            ));
        }
        check_total(batch.files.iter().map(|f| f.data.len() as u64))?;
        let (url, max_blob) = {
            let db = self.sh.db()?;
            let c = db.store.conn();
            if messages::conversation_state(c, &conv)? != Some(messages::STATE_ACTIVE) {
                return Err(CoreError::not_found("no such conversation"));
            }
            let pin = storage::load_server_pin(c)?
                .ok_or_else(|| CoreError::invalid("no server pinned"))?;
            (pin.url, db.live.limits.max_blob_bytes)
        };
        let mut entries = Vec::new();
        let mut failures = Vec::new();
        for (index, file) in batch.files.into_iter().enumerate() {
            let index = index as u32;
            let result = match prepare(file) {
                Ok((data, reference)) => {
                    progress(BatchAttachmentProgress::Uploading { index });
                    self.upload_batch_file(&url, max_blob, data, reference)
                        .await
                }
                Err(err) => Err(err),
            };
            match result {
                Ok(attachment) => {
                    progress(BatchAttachmentProgress::Uploaded { index });
                    entries.push(Entry {
                        index,
                        attachment: Some(attachment),
                    });
                }
                Err(err) => {
                    let failure = BatchAttachmentFailure {
                        index,
                        error: err.to_string(),
                    };
                    progress(BatchAttachmentProgress::Failed(failure.clone()));
                    failures.push(failure);
                }
            }
        }
        if entries.is_empty() {
            return Ok(SendBatchAttachmentsResult {
                message_id: None,
                failures,
            });
        }
        let body = BatchAttachments { entries };
        validate(&body)?;
        let mut content = messages::new_content(Body::BatchAttachments(body));
        content.reply_to = batch.reply_to.map(|r| r.to_vec()).unwrap_or_default();
        content.urgent = batch.urgent;
        content.silent = batch.silent;
        let mid = id_from(&content.id, "message id")?;
        let message_id = self.queue_displayed(conv, mid, content, true).await?;
        Ok(SendBatchAttachmentsResult {
            message_id: Some(message_id),
            failures,
        })
    }

    async fn upload_batch_file(
        &self,
        url: &str,
        max_blob: u64,
        data: Zeroizing<Vec<u8>>,
        mut reference: Attachment,
    ) -> Result<Attachment> {
        let size = blobs::ciphertext_size(data.len()) as u64;
        if max_blob > 0 && size > max_blob {
            return Err(CoreError::invalid("attachment exceeds server limit"));
        }
        let conn = self.sh.connection()?;
        let (ct, key, sha) = blobs::encrypt_blob(&data)?;
        let key = Zeroizing::new(key);
        drop(data);
        let id = blobs::upload_blob(
            &conn,
            &self.sh.tls,
            url,
            wire::BlobKind::Attachment,
            &ct,
            &sha,
            None,
        )
        .await?;
        let _ = blobs::write_cache(&self.data_dir, &id, &ct);
        reference.blob_id = id.to_vec();
        reference.key = key.to_vec();
        reference.sha256 = sha.to_vec();
        Ok(reference)
    }

    /// Downloads only the attachment with the given stable index. Other files
    /// are not fetched, even if this file is unavailable or fails verification.
    pub async fn download_batch_attachment(
        &self,
        conv: ConversationId,
        message_id: MessageId,
        index: u32,
    ) -> Result<Vec<u8>> {
        let (a, url) = {
            let db = self.sh.db()?;
            let c = db.store.conn();
            let a = messages::batch_attachment_proto(c, &conv, &message_id, index, self.sh.now())?;
            (a, storage::load_server_pin(c)?.map(|p| p.url))
        };
        let blob_id = id_from(&a.blob_id, "blob id")?;
        let key = Zeroizing::new(
            <[u8; 32]>::try_from(a.key.as_slice())
                .map_err(|_| CoreError::crypto("malformed batch attachment key"))?,
        );
        let expected_size = Some(blobs::ciphertext_size(a.size as usize)); // validated aggregate
        let cached = blobs::read_cache_bounded(&self.data_dir, &blob_id, expected_size)?;
        let was_cached = cached.is_some();
        let ct = match cached {
            Some(ct) => ct,
            None => {
                let conn = self.sh.connection()?;
                let url = url.ok_or_else(|| CoreError::invalid("no server pinned"))?;
                blobs::download_blob_bounded(
                    &conn,
                    &self.sh.tls,
                    &url,
                    &blob_id,
                    &a.sha256,
                    expected_size,
                )
                .await?
            }
        };
        let data = blobs::decrypt_blob(&ct, &key, &a.sha256)?;
        if data.len() as u64 != a.size {
            return Err(CoreError::crypto(
                "batch attachment plaintext size mismatch",
            ));
        }
        // The message might have disappeared or been deleted during a network fetch.
        let db = self.sh.db()?;
        messages::batch_attachment_proto(
            db.store.conn(),
            &conv,
            &message_id,
            index,
            self.sh.now(),
        )?;
        drop(db);
        if !was_cached {
            let _ = blobs::write_cache(&self.data_dir, &blob_id, &ct);
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(index: u32, size: u64) -> Entry {
        Entry {
            index,
            attachment: Some(Attachment {
                blob_id: vec![index as u8; 16],
                key: vec![1; 32],
                sha256: vec![2; 32],
                size,
                ..Default::default()
            }),
        }
    }

    #[test]
    fn validates_count_aggregate_and_stable_indices() {
        let batch = |entries| BatchAttachments { entries };
        assert!(validate(&batch(vec![entry(0, 1), entry(3, MAX_BATCH_BYTES - 1)])).is_ok());
        for entries in [
            vec![],
            vec![entry(0, 1); MAX_BATCH_FILES + 1],
            vec![entry(0, 1), entry(1, MAX_BATCH_BYTES)],
            vec![entry(0, 1), entry(1, u64::MAX)],
            vec![entry(0, 0)],
            vec![entry(1, 1), entry(0, 1)],
            vec![entry(2, 1), entry(2, 1)],
            vec![entry(MAX_BATCH_FILES as u32, 1)],
            vec![Entry {
                index: 0,
                attachment: None,
            }],
        ] {
            assert!(validate(&batch(entries)).is_err());
        }
        let mut repeated_blob = entry(0, 1);
        repeated_blob.index = 1;
        assert!(validate(&batch(vec![entry(0, 1), repeated_blob])).is_err());
    }
}
