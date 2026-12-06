//! Encrypted attachment, backup and history blob crypto, metadata stripping,
//! content safeguards and resumable chunked HTTP transfer over PQ TLS
//! (F098, F099, F100, F101, F102, F126, F158).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chacha20poly1305::XChaCha20Poly1305;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use msv_proto::wire::{self, frame::Body};
use rustls::ClientConfig;
use sha2::{Digest, Sha256};

use crate::error::{CoreError, Result};
use crate::keys::{Id, id_from, random_bytes};
use crate::transport::{self, Connection};

const BLOB_MAGIC: &[u8; 4] = b"MSVB";
const BLOB_VERSION: u8 = 1;
const CHUNK_SIZE: usize = 64 << 10; // 64 KiB plaintext chunks
const HEADER_LEN: usize = 4 + 1 + 4 + 16; // magic + ver + chunk_size + base_nonce
const TAG_LEN: usize = 16;
const AAD_PREFIX: &[u8] = b"msv/blob/v1";

/// Padding buckets for total blob ciphertext size (F158).
const BLOB_BUCKETS: [usize; 5] = [4 << 10, 16 << 10, 64 << 10, 256 << 10, 1 << 20];
const BLOB_BUCKET_STEP: usize = 1 << 20;

/// Maximum inline thumbnail bytes allowed inside MLS messages.
pub const MAX_THUMBNAIL_BYTES: usize = 16 << 10;

/// Encrypts `plaintext` with a fresh random 256-bit key using chunked XChaCha20-Poly1305
/// and pads total ciphertext length to a size bucket. Returns `(ciphertext, key, sha256)`.
pub fn encrypt_blob(plaintext: &[u8]) -> Result<(Vec<u8>, [u8; 32], [u8; 32])> {
    let key: [u8; 32] = random_bytes();
    let (ct, sum) = encrypt_blob_with_key(plaintext, &key)?;
    Ok((ct, key, sum))
}

/// Encrypts `plaintext` with `key` and returns `(ciphertext, sha256(ciphertext))`.
pub fn encrypt_blob_with_key(plaintext: &[u8], key: &[u8; 32]) -> Result<(Vec<u8>, [u8; 32])> {
    let base_nonce: [u8; 16] = random_bytes();
    let cipher = XChaCha20Poly1305::new(key.into());

    let full_chunks = if plaintext.is_empty() {
        0
    } else {
        (plaintext.len() - 1) / CHUNK_SIZE
    };
    let tail_start = full_chunks * CHUNK_SIZE;
    let tail = &plaintext[tail_start..];

    // Calculate total size before padding so the final chunk absorbs the bucket padding.
    let target_total = checked_ciphertext_size(plaintext.len())
        .ok_or_else(|| CoreError::invalid("blob ciphertext exceeds platform size limit"))?;
    let non_final_bytes = full_chunks * (CHUNK_SIZE + TAG_LEN);
    let min_total = HEADER_LEN + non_final_bytes + 4 + tail.len() + TAG_LEN;
    let pad_len = target_total - min_total;

    let mut out = Vec::with_capacity(target_total);
    out.extend_from_slice(BLOB_MAGIC);
    out.push(BLOB_VERSION);
    out.extend_from_slice(&(CHUNK_SIZE as u32).to_be_bytes());
    out.extend_from_slice(&base_nonce);

    for idx in 0..full_chunks {
        let slice = &plaintext[idx * CHUNK_SIZE..(idx + 1) * CHUNK_SIZE];
        let nonce = chunk_nonce(&base_nonce, idx as u32, 0);
        let aad = chunk_aad(idx as u32, 0);
        let ct = cipher
            .encrypt(
                (&nonce).into(),
                Payload {
                    msg: slice,
                    aad: &aad,
                },
            )
            .map_err(|_| CoreError::crypto("blob chunk encrypt failed"))?;
        out.extend_from_slice(&ct);
    }

    // Final chunk: u32 BE tail_len || tail || zero padding.
    let mut final_plain = Vec::with_capacity(4 + tail.len() + pad_len);
    final_plain.extend_from_slice(&(tail.len() as u32).to_be_bytes());
    final_plain.extend_from_slice(tail);
    final_plain.resize(4 + tail.len() + pad_len, 0);

    let nonce = chunk_nonce(&base_nonce, full_chunks as u32, 1);
    let aad = chunk_aad(full_chunks as u32, 1);
    let ct = cipher
        .encrypt(
            (&nonce).into(),
            Payload {
                msg: &final_plain,
                aad: &aad,
            },
        )
        .map_err(|_| CoreError::crypto("blob final chunk encrypt failed"))?;
    out.extend_from_slice(&ct);

    let sum: [u8; 32] = Sha256::digest(&out).into();
    Ok((out, sum))
}

/// Verifies `expected_sha256` and decrypts a blob encrypted with [`encrypt_blob`].
pub fn decrypt_blob(ciphertext: &[u8], key: &[u8; 32], expected_sha256: &[u8]) -> Result<Vec<u8>> {
    if expected_sha256.len() != 32 {
        return Err(CoreError::crypto("invalid blob sha256 length"));
    }
    let actual: [u8; 32] = Sha256::digest(ciphertext).into();
    if actual.as_slice() != expected_sha256 {
        return Err(CoreError::crypto("blob ciphertext sha256 mismatch"));
    }
    if ciphertext.len() < HEADER_LEN + 4 + TAG_LEN {
        return Err(CoreError::crypto("blob ciphertext too short"));
    }
    if &ciphertext[..4] != BLOB_MAGIC || ciphertext[4] != BLOB_VERSION {
        return Err(CoreError::crypto("unknown blob format"));
    }
    let chunk_size = u32::from_be_bytes(ciphertext[5..9].try_into().unwrap()) as usize;
    if chunk_size == 0 || chunk_size > (1 << 20) {
        return Err(CoreError::crypto("invalid blob chunk size"));
    }
    let base_nonce: [u8; 16] = ciphertext[9..25].try_into().unwrap();
    let cipher = XChaCha20Poly1305::new(key.into());

    let mut pos = HEADER_LEN;
    let enc_chunk_len = chunk_size + TAG_LEN;
    let mut idx: u32 = 0;
    let mut out = Vec::new();

    // Try decrypting full non-final chunks while enough bytes remain for a non-final + final chunk.
    while ciphertext.len() - pos > enc_chunk_len {
        let next_pos = pos + enc_chunk_len;
        let nonce = chunk_nonce(&base_nonce, idx, 0);
        let aad = chunk_aad(idx, 0);
        match cipher.decrypt(
            (&nonce).into(),
            Payload {
                msg: &ciphertext[pos..next_pos],
                aad: &aad,
            },
        ) {
            Ok(plain) => {
                out.extend_from_slice(&plain);
                pos = next_pos;
                idx = idx
                    .checked_add(1)
                    .ok_or_else(|| CoreError::crypto("blob chunk overflow"))?;
            }
            Err(_) => {
                // Might be the final padded chunk (which can be larger than chunk_size when padded to a 1 MiB bucket).
                break;
            }
        }
    }

    let nonce = chunk_nonce(&base_nonce, idx, 1);
    let aad = chunk_aad(idx, 1);
    let final_plain = cipher
        .decrypt(
            (&nonce).into(),
            Payload {
                msg: &ciphertext[pos..],
                aad: &aad,
            },
        )
        .map_err(|_| CoreError::crypto("blob decryption failed"))?;
    if final_plain.len() < 4 {
        return Err(CoreError::crypto("blob final chunk truncated"));
    }
    let tail_len = u32::from_be_bytes(final_plain[..4].try_into().unwrap()) as usize;
    if 4 + tail_len > final_plain.len() {
        return Err(CoreError::crypto("blob final length out of range"));
    }
    if final_plain[4 + tail_len..].iter().any(|&b| b != 0) {
        return Err(CoreError::crypto("blob non-zero padding"));
    }
    out.extend_from_slice(&final_plain[4..4 + tail_len]);
    Ok(out)
}

/// Padded ciphertext size expected for a known bounded plaintext size.
pub(crate) fn ciphertext_size(plaintext: usize) -> usize {
    checked_ciphertext_size(plaintext).expect("bounded blob plaintext size")
}

pub(crate) fn checked_ciphertext_size(plaintext: usize) -> Option<usize> {
    let chunks = plaintext.saturating_sub(1) / CHUNK_SIZE + 1;
    let need = (HEADER_LEN + 4)
        .checked_add(plaintext)?
        .checked_add(chunks.checked_mul(TAG_LEN)?)?;
    BLOB_BUCKETS.into_iter().find(|&b| b >= need).or_else(|| {
        need.div_ceil(BLOB_BUCKET_STEP)
            .checked_mul(BLOB_BUCKET_STEP)
    })
}

fn chunk_nonce(base: &[u8; 16], idx: u32, flags: u32) -> [u8; 24] {
    let mut n = [0u8; 24];
    n[..16].copy_from_slice(base);
    n[16..20].copy_from_slice(&idx.to_be_bytes());
    n[20..24].copy_from_slice(&flags.to_be_bytes());
    n
}

fn chunk_aad(idx: u32, flags: u32) -> [u8; 19] {
    let mut a = [0u8; 19];
    a[..11].copy_from_slice(AAD_PREFIX);
    a[11..15].copy_from_slice(&idx.to_be_bytes());
    a[15..19].copy_from_slice(&flags.to_be_bytes());
    a
}

// ---------------------------------------------------------------------------
// Image metadata / EXIF stripping (F098)

/// Strips EXIF, XMP, GPS, comments and ancillary text metadata from JPEG, PNG and WebP.
/// Other formats are returned untouched.
pub fn strip_image_metadata(bytes: &[u8]) -> Vec<u8> {
    if bytes.starts_with(&[0xFF, 0xD8]) {
        strip_jpeg(bytes).unwrap_or_else(|| bytes.to_vec())
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        strip_png(bytes).unwrap_or_else(|| bytes.to_vec())
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        strip_webp(bytes).unwrap_or_else(|| bytes.to_vec())
    } else {
        bytes.to_vec()
    }
}

fn strip_jpeg(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&[0xFF, 0xD8]);
    let mut i = 2;
    while i + 1 < data.len() {
        if data[i] != 0xFF {
            return None;
        }
        while i < data.len() && data[i] == 0xFF {
            i += 1;
        }
        if i >= data.len() {
            break;
        }
        let marker = data[i];
        i += 1;
        // Start of Scan (0xDA): rest of file is entropy-coded data until EOI.
        if marker == 0xDA {
            out.push(0xFF);
            out.push(marker);
            out.extend_from_slice(&data[i..]);
            return Some(out);
        }
        // Standalone markers (RST0..RST7, SOI, EOI, TEM).
        if marker == 0xD9 {
            out.extend_from_slice(&[0xFF, 0xD9]);
            return Some(out);
        }
        if (0xD0..=0xD8).contains(&marker) || marker == 0x01 {
            out.push(0xFF);
            out.push(marker);
            continue;
        }
        if i + 2 > data.len() {
            return None;
        }
        let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > data.len() {
            return None;
        }
        // Drop APP1..APP15 (0xE1..=0xEF: EXIF/XMP/IPTC/ICC) and COM (0xFE). Keep APP0 (JFIF).
        let drop = (0xE1..=0xEF).contains(&marker) || marker == 0xFE;
        if !drop {
            out.push(0xFF);
            out.push(marker);
            out.extend_from_slice(&data[i..i + seg_len]);
        }
        i += seg_len;
    }
    Some(out)
}

fn strip_png(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&data[..8]);
    let mut i = 8;
    while i + 12 <= data.len() {
        let len = u32::from_be_bytes(data[i..i + 4].try_into().ok()?) as usize;
        let kind = &data[i + 4..i + 8];
        let total = 12usize.checked_add(len)?;
        if i + total > data.len() {
            return None;
        }
        let keep = matches!(
            kind,
            b"IHDR" | b"PLTE" | b"IDAT" | b"IEND" | b"tRNS" | b"gAMA" | b"cHRM" | b"sRGB" | b"pHYs"
        );
        if keep {
            out.extend_from_slice(&data[i..i + total]);
        }
        i += total;
        if kind == b"IEND" {
            break;
        }
    }
    Some(out)
}

fn strip_webp(data: &[u8]) -> Option<Vec<u8>> {
    let mut body = Vec::with_capacity(data.len());
    body.extend_from_slice(b"WEBP");
    let mut i = 12;
    while i + 8 <= data.len() {
        let tag = &data[i..i + 4];
        let len = u32::from_le_bytes(data[i + 4..i + 8].try_into().ok()?) as usize;
        let padded = len + (len & 1);
        if i + 8 + padded > data.len() {
            return None;
        }
        if tag != b"EXIF" && tag != b"XMP " {
            let start = body.len();
            body.extend_from_slice(&data[i..i + 8 + padded]);
            if tag == b"VP8X" && len >= 4 {
                // Clear EXIF (bit 3) and XMP (bit 2) flags in VP8X header.
                body[start + 8] &= !(0x08 | 0x04);
            }
        }
        i += 8 + padded;
    }
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    Some(out)
}

// ---------------------------------------------------------------------------
// Attachment safeguards (F126): content sniffing, filename sanitizing

/// Sniffs actual MIME type from magic bytes; falls back to a safe claimed MIME or octet-stream.
pub fn sniff_mime(bytes: &[u8], claimed: &str) -> String {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return "image/png".into();
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg".into();
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return "image/gif".into();
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp".into();
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return "audio/wav".into();
    }
    if bytes.starts_with(b"OggS") {
        return "audio/ogg".into();
    }
    if bytes.starts_with(b"fLaC") {
        return "audio/flac".into();
    }
    if bytes.starts_with(b"ID3")
        || (bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0)
    {
        return "audio/mpeg".into();
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        if claimed.starts_with("audio/") || &bytes[8..12] == b"M4A " {
            return "audio/mp4".into();
        }
        return "video/mp4".into();
    }
    if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        if claimed.starts_with("audio/") {
            return "audio/webm".into();
        }
        return "video/webm".into();
    }
    if bytes.starts_with(b"%PDF-") {
        return "application/pdf".into();
    }
    if bytes.starts_with(&[0x50, 0x4B, 0x03, 0x04]) {
        return "application/zip".into();
    }
    let clean_claimed = claimed.trim().to_ascii_lowercase();
    if clean_claimed.starts_with("text/plain")
        && std::str::from_utf8(&bytes[..bytes.len().min(4096)]).is_ok()
    {
        return "text/plain".into();
    }
    "application/octet-stream".into()
}

/// Strips directory traversal, path separators and control characters from a filename.
pub fn sanitize_filename(name: &str) -> String {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .trim_start_matches('.');
    let mut clean: String = base
        .chars()
        .filter(|c| !c.is_control() && *c != '/' && *c != '\\' && *c != '\0')
        .take(128)
        .collect();
    clean = clean.replace("..", "_");
    if clean.is_empty() {
        "attachment".into()
    } else {
        clean
    }
}

/// Flags executable or script file extensions so clients require explicit caution and never auto-open.
pub fn is_dangerous_filename(name: &str) -> bool {
    let lower = sanitize_filename(name).to_ascii_lowercase();
    const BAD: &[&str] = &[
        ".exe",
        ".bat",
        ".cmd",
        ".com",
        ".msi",
        ".scr",
        ".pif",
        ".vbs",
        ".vbe",
        ".js",
        ".jse",
        ".wsf",
        ".ps1",
        ".hta",
        ".lnk",
        ".sh",
        ".bash",
        ".zsh",
        ".csh",
        ".apk",
        ".dex",
        ".jar",
        ".dmg",
        ".pkg",
        ".appimage",
        ".desktop",
        ".dll",
        ".so",
        ".dylib",
    ];
    BAD.iter().any(|ext| lower.ends_with(ext))
}

// ---------------------------------------------------------------------------
// Local encrypted blob cache (<data_dir>/attachments/<hex>)

pub fn cache_path(data_dir: &Path, blob_id: &Id) -> PathBuf {
    data_dir.join("attachments").join(hex::encode(blob_id))
}

pub fn is_cached(data_dir: &Path, blob_id: &Id) -> bool {
    cache_path(data_dir, blob_id).is_file()
}

pub fn write_cache(data_dir: &Path, blob_id: &Id, ciphertext: &[u8]) -> Result<()> {
    let p = cache_path(data_dir, blob_id);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, ciphertext)?;
    std::fs::rename(tmp, p)?;
    Ok(())
}

pub fn read_cache(data_dir: &Path, blob_id: &Id) -> Result<Option<Vec<u8>>> {
    read_cache_bounded(data_dir, blob_id, None)
}

pub(crate) fn read_cache_bounded(
    data_dir: &Path,
    blob_id: &Id,
    expected_size: Option<usize>,
) -> Result<Option<Vec<u8>>> {
    use std::io::Read;

    let mut file = match std::fs::File::open(cache_path(data_dir, blob_id)) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut b = Vec::new();
    if let Some(expected_size) = expected_size {
        file.take(expected_size as u64 + 1).read_to_end(&mut b)?;
        if b.len() != expected_size {
            return Err(CoreError::invalid("unexpected cached webxdc blob size"));
        }
    } else {
        file.read_to_end(&mut b)?;
    }
    Ok(Some(b))
}

// ---------------------------------------------------------------------------
// Resumable chunked upload & range download over PQ TLS

pub async fn upload_blob(
    conn: &Connection,
    tls: &Arc<ClientConfig>,
    server_url: &str,
    kind: wire::BlobKind,
    ciphertext: &[u8],
    sha256: &[u8; 32],
    resume_id: Option<Id>,
) -> Result<Id> {
    let resp = conn
        .request(Body::BlobInitUpload(wire::BlobInitUpload {
            blob_id: resume_id.map(|id| id.to_vec()).unwrap_or_default(),
            kind: kind as i32,
            total_size: ciphertext.len() as u64,
        }))
        .await?;
    let Body::BlobUploadReady(ready) = resp else {
        return Err(CoreError::network("expected blob_upload_ready"));
    };
    let blob_id = id_from(&ready.blob_id, "blob id")?;
    let max_chunk = (ready.max_chunk_bytes as usize).clamp(4096, 4 << 20);
    let path = format!("/v1/blobs/{}", hex::encode(blob_id));
    let mut offset = ready.offset as usize;
    let total = ciphertext.len();

    while offset < total {
        let end = (offset + max_chunk).min(total);
        let chunk = &ciphertext[offset..end];
        let resp = transport::http_request(
            server_url,
            tls,
            "PATCH",
            &path,
            &[
                ("Authorization", &format!("Bearer {}", ready.token)),
                ("Content-Type", "application/octet-stream"),
                ("Upload-Offset", &offset.to_string()),
            ],
            chunk,
        )
        .await?;
        if resp.status == 409 {
            // Sync offset from server and resume.
            if let Some(off_str) = resp.header("upload-offset")
                && let Ok(srv_off) = off_str.parse::<usize>()
                && srv_off <= total
            {
                offset = srv_off;
                continue;
            }
            return Err(CoreError::network("blob upload offset conflict"));
        }
        if resp.status != 200 {
            return Err(CoreError::network(format!(
                "blob chunk upload failed with HTTP {}",
                resp.status
            )));
        }
        offset = end;
    }

    conn.request_ok(Body::BlobFinishUpload(wire::BlobFinishUpload {
        blob_id: blob_id.to_vec(),
        sha256: sha256.to_vec(),
    }))
    .await?;
    Ok(blob_id)
}

pub async fn download_blob(
    conn: &Connection,
    tls: &Arc<ClientConfig>,
    server_url: &str,
    blob_id: &Id,
    expected_sha256: &[u8],
) -> Result<Vec<u8>> {
    download_blob_bounded(conn, tls, server_url, blob_id, expected_sha256, None).await
}

pub(crate) async fn download_blob_bounded(
    conn: &Connection,
    tls: &Arc<ClientConfig>,
    server_url: &str,
    blob_id: &Id,
    expected_sha256: &[u8],
    expected_size: Option<usize>,
) -> Result<Vec<u8>> {
    let resp = conn
        .request(Body::BlobInitDownload(wire::BlobInitDownload {
            blob_id: blob_id.to_vec(),
        }))
        .await?;
    let Body::BlobDownloadReady(ready) = resp else {
        return Err(CoreError::network("expected blob_download_ready"));
    };
    let ready_size = usize::try_from(ready.size)
        .map_err(|_| CoreError::network("blob size exceeds platform limit"))?;
    if expected_size.is_some_and(|size| size != ready_size) {
        return Err(CoreError::invalid("unexpected blob size"));
    }
    download_blob_with_token_bounded(
        tls,
        server_url,
        blob_id,
        &ready.token,
        ready_size,
        expected_sha256,
        expected_size.is_some(),
    )
    .await
}

pub async fn download_blob_with_token(
    tls: &Arc<ClientConfig>,
    server_url: &str,
    blob_id: &Id,
    token: &str,
    expected_size: usize,
    expected_sha256: &[u8],
) -> Result<Vec<u8>> {
    download_blob_with_token_bounded(
        tls,
        server_url,
        blob_id,
        token,
        expected_size,
        expected_sha256,
        false,
    )
    .await
}

async fn download_blob_with_token_bounded(
    tls: &Arc<ClientConfig>,
    server_url: &str,
    blob_id: &Id,
    token: &str,
    expected_size: usize,
    expected_sha256: &[u8],
    bounded: bool,
) -> Result<Vec<u8>> {
    let path = format!("/v1/blobs/{}", hex::encode(blob_id));
    let mut out = Vec::with_capacity(expected_size);
    let auth = format!("Bearer {token}");

    for _attempt in 0..4 {
        let resp = if out.is_empty() {
            transport::http_request_bounded(
                server_url,
                tls,
                "GET",
                &path,
                &[("Authorization", &auth)],
                &[],
                bounded.then_some(expected_size),
            )
            .await?
        } else {
            let range = format!("bytes={}-", out.len());
            transport::http_request_bounded(
                server_url,
                tls,
                "GET",
                &path,
                &[("Authorization", &auth), ("Range", &range)],
                &[],
                bounded.then_some(expected_size),
            )
            .await?
        };
        if resp.status == 200 {
            out = resp.body;
        } else if resp.status == 206 {
            if bounded && resp.body.len() > expected_size.saturating_sub(out.len()) {
                return Err(CoreError::network("blob range exceeds size limit"));
            }
            out.extend_from_slice(&resp.body);
        } else {
            return Err(CoreError::network(format!(
                "blob download failed with HTTP {}",
                resp.status
            )));
        }
        if out.len() >= expected_size {
            break;
        }
    }
    if out.len() != expected_size {
        return Err(CoreError::network("blob download incomplete"));
    }
    let actual: [u8; 32] = Sha256::digest(&out).into();
    if actual.as_slice() != expected_sha256 {
        return Err(CoreError::crypto("downloaded blob sha256 mismatch"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ciphertext_size_checks_arithmetic() {
        // First overflow in overhead, then one where only the padding overflows.
        assert_eq!(checked_ciphertext_size(usize::MAX), None);
        let largest_bucket = usize::MAX & !(BLOB_BUCKET_STEP - 1);
        let chunks = largest_bucket / (CHUNK_SIZE + TAG_LEN) + 1;
        assert_eq!(checked_ciphertext_size(chunks * CHUNK_SIZE), None);
    }

    #[test]
    fn blob_encrypt_decrypt_roundtrip_and_padding() {
        for len in [
            0usize,
            1,
            100,
            CHUNK_SIZE,
            CHUNK_SIZE + 1,
            CHUNK_SIZE * 2 + 77,
        ] {
            let plain: Vec<u8> = (0..len).map(|i| (i * 31) as u8).collect();
            let (ct, key, sum) = encrypt_blob(&plain).unwrap();
            assert_eq!(checked_ciphertext_size(len), Some(ct.len()));
            assert!(
                BLOB_BUCKETS.contains(&ct.len()) || ct.len() % BLOB_BUCKET_STEP == 0,
                "unpadded len {}",
                ct.len()
            );
            let dec = decrypt_blob(&ct, &key, &sum).unwrap();
            assert_eq!(dec, plain);
            let mut bad_sum = sum;
            bad_sum[0] ^= 1;
            assert!(decrypt_blob(&ct, &key, &bad_sum).is_err());
        }
    }

    #[test]
    fn strip_jpeg_and_png_metadata() {
        // Minimal JPEG with APP1 (EXIF) + COM + SOS.
        let mut jpg = vec![0xFF, 0xD8];
        jpg.extend_from_slice(&[0xFF, 0xE1, 0x00, 0x08, b'E', b'x', b'i', b'f', 0, 0]);
        jpg.extend_from_slice(&[0xFF, 0xFE, 0x00, 0x05, b'a', b'b', b'c']);
        jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x02, 0x11, 0x22, 0xFF, 0xD9]);
        let stripped = strip_image_metadata(&jpg);
        assert!(!stripped.windows(4).any(|w| w == b"Exif"));
        assert!(stripped.starts_with(&[0xFF, 0xD8, 0xFF, 0xDA]));

        // Minimal PNG with tEXt chunk.
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let add_chunk = |buf: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]| {
            buf.extend_from_slice(&(data.len() as u32).to_be_bytes());
            buf.extend_from_slice(tag);
            buf.extend_from_slice(data);
            buf.extend_from_slice(&[0, 0, 0, 0]);
        };
        add_chunk(&mut png, b"IHDR", &[0; 13]);
        add_chunk(&mut png, b"tEXt", b"Author\0Secret");
        add_chunk(&mut png, b"IEND", &[]);
        let stripped = strip_image_metadata(&png);
        assert!(!stripped.windows(6).any(|w| w == b"Secret"));
        assert!(stripped.windows(4).any(|w| w == b"IHDR"));
        assert!(stripped.windows(4).any(|w| w == b"IEND"));
    }

    #[test]
    fn safeguards_mime_and_filename() {
        assert_eq!(
            sniff_mime(
                &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
                "application/pdf"
            ),
            "image/png"
        );
        assert_eq!(sanitize_filename("../../evil/foo.sh"), "foo.sh");
        assert!(is_dangerous_filename("update.apk"));
        assert!(is_dangerous_filename("run.sh"));
        assert!(!is_dangerous_filename("photo.jpg"));
    }
}
