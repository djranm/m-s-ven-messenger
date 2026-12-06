//! Untrusted webxdc container validation. A valid package is data, not authorization to run it.
//! Never extract to disk or reopen the original ZIP in a renderer: use the validated bytes only.

use std::collections::{BTreeMap, HashMap};

use miniz_oxide::inflate::{
    TINFLStatus,
    core::{
        DecompressorOxide, decompress, inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
    },
};
use serde::Deserialize;

use crate::error::{CoreError, Result};

pub(crate) mod updates;

pub const MIME_TYPE: &str = "application/x-webxdc";
pub const MAX_PACKAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAX_ENTRIES: usize = 256;
const MAX_MANIFEST_BYTES: usize = 8 * 1024;
const MAX_PATH_BYTES: usize = 240;
const MAX_DEPTH: usize = 12;
const END: u32 = 0x0605_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const LOCAL: u32 = 0x0403_4b50;
const DESCRIPTOR: u32 = 0x0807_4b50;
const HAS_DESCRIPTOR: u16 = 1 << 3;
const UTF8_PATH: u16 = 1 << 11;

/// Returns true only for attachment metadata identifying a webxdc candidate, not a valid ZIP.
pub fn is_package_attachment(filename: &str, mime: &str) -> bool {
    filename
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("xdc"))
        || mime.trim().eq_ignore_ascii_case(MIME_TYPE)
}

pub struct Package {
    files: BTreeMap<String, Vec<u8>>,
    name: Option<String>,
}

impl Package {
    /// A display hint only, never used as a path or an app ID.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Lookup by exact validated package path; no URL decoding or path normalization.
    pub fn file(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(Vec::as_slice)
    }
}

#[derive(Deserialize)]
struct Manifest {
    name: Option<String>,
    // Parse as metadata only; do not plumb URLs to any navigation or networking API.
    #[serde(rename = "source_code_url")]
    _source_code_url: Option<String>,
}

struct Entry<'a> {
    path: &'a str,
    directory: bool,
    flags: u16,
    method: u16,
    crc: u32,
    compressed: usize,
    expanded: usize,
    offset: usize,
}

/// Accept a deliberately constrained ZIP profile: single disk, Store/Deflate, portable
/// paths, matching headers and exact layout. Includes CRC and bounded inflation checks.
pub fn validate(bytes: &[u8]) -> Result<Package> {
    if !(22..=MAX_PACKAGE_BYTES).contains(&bytes.len()) {
        return Err(invalid("package size"));
    }
    let (central, count) = directory(bytes)?;
    let mut entries = Vec::with_capacity(count);
    let mut tree = HashMap::new();
    let mut total = 0;
    let mut cursor = central.start;
    for _ in 0..count {
        let entry = central_entry(&bytes[..central.end], &mut cursor)?;
        check_tree(&mut tree, entry.path, entry.directory)?;
        total += entry.expanded;
        if total > MAX_TOTAL_BYTES {
            return Err(invalid("total expanded size limit"));
        }
        entries.push(entry);
    }
    if cursor != central.end {
        return Err(invalid("central directory length"));
    }
    entries.sort_unstable_by_key(|entry| entry.offset);
    let mut cursor = 0;
    let mut files = BTreeMap::new();
    for (i, entry) in entries.iter().enumerate() {
        let end = entries.get(i + 1).map_or(central.start, |next| next.offset);
        if cursor != entry.offset || end > central.start || end <= cursor {
            return Err(invalid("overlapping or missing local entry"));
        }
        let expanded = local_entry(&bytes[cursor..end], entry)?;
        if !entry.directory {
            files.insert(entry.path.to_owned(), expanded);
        }
        cursor = end;
    }
    let index = files
        .get("index.html")
        .ok_or_else(|| invalid("missing index.html"))?;
    if std::str::from_utf8(index).map_or(true, |s| s.trim().is_empty()) {
        return Err(invalid("index.html must be nonempty UTF-8"));
    }
    let name = if let Some(bytes) = files.get("manifest.toml") {
        let text = std::str::from_utf8(bytes).map_err(|_| invalid("manifest encoding"))?;
        let manifest: Manifest = toml::from_str(text).map_err(|_| invalid("manifest syntax"))?;
        if manifest.name.as_ref().is_some_and(|name| {
            name.len() > 160
                || name.chars().any(|c| {
                    c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                })
        }) {
            return Err(invalid("manifest name"));
        }
        manifest.name.filter(|name| !name.trim().is_empty())
    } else {
        None
    };
    Ok(Package { files, name })
}

fn directory(bytes: &[u8]) -> Result<(std::ops::Range<usize>, usize)> {
    // Search only the maximum possible end-comment range; reject ambiguous trailers.
    let last = bytes.len() - 22;
    let mut end = None;
    for i in (last.saturating_sub(u16::MAX as usize)..=last).rev() {
        let tail = &bytes[i..];
        if u32at(tail, 0) == END && u16at(tail, 20) as usize == last - i {
            if end.replace(i).is_some() {
                return Err(invalid("ambiguous ZIP end record"));
            }
        }
    }
    let pos = end.ok_or_else(|| invalid("missing ZIP end record"))?;
    let end = &bytes[pos..];
    let count = u16at(end, 10) as usize;
    let start = u32at(end, 16) as usize;
    if u16at(end, 4) != 0
        || u16at(end, 6) != 0
        || u16at(end, 8) as usize != count
        || !(1..=MAX_ENTRIES).contains(&count)
        || start.checked_add(u32at(end, 12) as usize) != Some(pos)
    {
        return Err(invalid(
            "central directory bounds or unsupported ZIP layout",
        ));
    }
    Ok((start..pos, count))
}

fn central_entry<'a>(bytes: &'a [u8], cursor: &mut usize) -> Result<Entry<'a>> {
    let rest = bytes
        .get(*cursor..)
        .ok_or_else(|| invalid("central entry offset"))?;
    if rest.len() < 46 || u32at(rest, 0) != CENTRAL {
        return Err(invalid("central entry header"));
    }
    let flags = u16at(rest, 8);
    let method = u16at(rest, 10);
    let compressed = u32at(rest, 20) as usize;
    let expanded = u32at(rest, 24) as usize;
    let name_end = 46 + u16at(rest, 28) as usize;
    let extra_end = name_end + u16at(rest, 30) as usize;
    let end = extra_end + u16at(rest, 32) as usize;
    let attrs = u32at(rest, 38);
    let file_type = (attrs >> 16) & 0xf000;
    // Permit only the data descriptor, UTF-8, and Deflate compression-level flags.
    let allowed = HAS_DESCRIPTOR | UTF8_PATH | if method == 8 { 6 } else { 0 };
    if end > rest.len()
        || u16at(rest, 6) > 20
        || u16at(rest, 34) != 0
        || flags & !allowed != 0
        || !matches!(method, 0 | 8)
        || compressed > MAX_PACKAGE_BYTES
        || expanded > MAX_FILE_BYTES
        || (method == 0 && compressed != expanded)
        || attrs & 0x408 != 0 // DOS/Windows volume label or reparse point
        || !matches!(file_type, 0 | 0x4000 | 0x8000)
    {
        return Err(invalid("unsupported ZIP entry or file size"));
    }
    let path = std::str::from_utf8(&rest[46..name_end]).map_err(|_| invalid("path encoding"))?;
    let directory = path.ends_with('/');
    if (directory && (expanded != 0 || file_type == 0x8000))
        || (!directory && (file_type == 0x4000 || attrs & 0x10 != 0))
    {
        return Err(invalid("directory entry type"));
    }
    let path = path.strip_suffix('/').unwrap_or(path);
    check_path(path)?;
    if path.eq_ignore_ascii_case("webxdc.js")
        || (path.eq_ignore_ascii_case("manifest.toml")
            && (directory || expanded > MAX_MANIFEST_BYTES))
    {
        return Err(invalid("reserved entry or manifest size"));
    }
    check_extra(&rest[name_end..extra_end])?;
    *cursor += end;
    Ok(Entry {
        path,
        directory,
        flags,
        method,
        crc: u32at(rest, 16),
        compressed,
        expanded,
        offset: u32at(rest, 42) as usize,
    })
}

fn check_extra(mut data: &[u8]) -> Result<()> {
    while !data.is_empty() {
        if data.len() < 4 || !matches!(u16at(data, 0), 0x5455 | 0x7875 | 0x000a) {
            // In particular, no ZIP64 or alternate filenames/Unix links.
            return Err(invalid("unsupported ZIP extra field"));
        }
        data = data
            .get(4 + u16at(data, 2) as usize..)
            .ok_or_else(|| invalid("truncated ZIP extra field"))?;
    }
    Ok(())
}

fn check_path(path: &str) -> Result<()> {
    if path.len() > MAX_PATH_BYTES || path.split('/').count() > MAX_DEPTH {
        return Err(invalid("path limit"));
    }
    for part in path.split('/') {
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.as_bytes()[3].is_ascii_digit());
        if part.is_empty()
            || part.ends_with('.')
            || device
            || !part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err(invalid("nonportable or unsafe path"));
        }
    }
    Ok(())
}

fn check_tree<'a>(
    tree: &mut HashMap<String, (&'a str, bool, bool)>,
    path: &'a str,
    directory: bool,
) -> Result<()> {
    // Also reserve implicit ancestors; reject case aliases and file/directory shadowing.
    for end in path
        .match_indices('/')
        .map(|(i, _)| i)
        .chain(std::iter::once(path.len()))
    {
        let prefix = &path[..end];
        let explicit = end == path.len();
        let is_dir = !explicit || directory;
        let old = tree
            .entry(prefix.to_ascii_lowercase())
            .or_insert((prefix, is_dir, false));
        if old.0 != prefix || old.1 != is_dir || (explicit && old.2) {
            return Err(invalid("duplicate or conflicting path"));
        }
        old.2 |= explicit;
    }
    Ok(())
}

fn local_entry(data: &[u8], entry: &Entry<'_>) -> Result<Vec<u8>> {
    if data.len() < 30
        || u32at(data, 0) != LOCAL
        || u16at(data, 4) > 20
        || u16at(data, 6) != entry.flags
        || u16at(data, 8) != entry.method
    {
        return Err(invalid("local header mismatch"));
    }
    let name_end = 30 + u16at(data, 26) as usize;
    let extra_end = name_end + u16at(data, 28) as usize;
    let body_end = extra_end + entry.compressed;
    let local_name = data
        .get(30..name_end)
        .ok_or_else(|| invalid("local path length"))?;
    let expected_name = if entry.directory {
        local_name.strip_suffix(b"/")
    } else {
        Some(local_name)
    };
    if expected_name != Some(entry.path.as_bytes()) || body_end > data.len() {
        return Err(invalid("local path or size mismatch"));
    }
    check_extra(&data[name_end..extra_end])?;
    let expected = [entry.crc, entry.compressed as u32, entry.expanded as u32];
    let local = [u32at(data, 14), u32at(data, 18), u32at(data, 22)];
    let trailing = &data[body_end..];
    if entry.flags & HAS_DESCRIPTOR == 0 {
        if local != expected || !trailing.is_empty() {
            return Err(invalid("local length or CRC mismatch"));
        }
    } else {
        let descriptor = match trailing.len() {
            12 => trailing,
            16 if u32at(trailing, 0) == DESCRIPTOR => &trailing[4..],
            _ => return Err(invalid("missing ZIP descriptor")),
        };
        let actual = [
            u32at(descriptor, 0),
            u32at(descriptor, 4),
            u32at(descriptor, 8),
        ];
        if actual != expected || local.iter().zip(expected).any(|(&l, e)| l != 0 && l != e) {
            return Err(invalid("ZIP descriptor mismatch"));
        }
    }
    let body = &data[extra_end..body_end];
    let expanded = if entry.method == 0 {
        body.to_vec()
    } else {
        // One extra byte lets the decoder finish even when exactly at the claimed size,
        // while we reject a stream that produces even one byte more than advertised.
        let mut out = vec![0; entry.expanded + 1];
        let (status, consumed, written) = decompress(
            &mut DecompressorOxide::new(),
            body,
            &mut out,
            0,
            TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
        );
        if status != TINFLStatus::Done || consumed != body.len() || written != entry.expanded {
            return Err(invalid("Deflate stream length"));
        }
        out.truncate(written);
        out
    };
    if crc32fast::hash(&expanded) != entry.crc {
        return Err(invalid("ZIP CRC mismatch"));
    }
    Ok(expanded)
}

fn u16at(data: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([data[i], data[i + 1]])
}

fn u32at(data: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]])
}

fn invalid(reason: &str) -> CoreError {
    CoreError::invalid(format!("invalid webxdc package: {reason}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use miniz_oxide::deflate::compress_to_vec;

    #[derive(Clone, Copy)]
    struct File<'a> {
        name: &'a str,
        body: &'a [u8],
        deflate: bool,
        descriptor: bool,
        attrs: u32,
    }

    const INDEX: File<'static> = file("index.html", b"<!doctype html><p>Offline</p>");

    const fn file<'a>(name: &'a str, body: &'a [u8]) -> File<'a> {
        File {
            name,
            body,
            deflate: false,
            descriptor: false,
            attrs: 0,
        }
    }

    // Tiny ZIP fixture builder, so tests explicitly control both records and descriptors.
    fn zip(files: &[File<'_>]) -> Vec<u8> {
        fn h(out: &mut Vec<u8>, n: u16) {
            out.extend(n.to_le_bytes());
        }
        fn w(out: &mut Vec<u8>, n: u32) {
            out.extend(n.to_le_bytes());
        }
        let mut local = Vec::new();
        let mut dir = Vec::new();
        for f in files {
            let raw = if f.deflate {
                compress_to_vec(f.body, 6)
            } else {
                f.body.to_vec()
            };
            let lengths = [
                crc32fast::hash(f.body),
                raw.len() as u32,
                f.body.len() as u32,
            ];
            let offset = local.len() as u32;
            let flags = if f.descriptor { HAS_DESCRIPTOR } else { 0 };
            let method = if f.deflate { 8 } else { 0 };
            w(&mut local, LOCAL);
            h(&mut local, 20);
            h(&mut local, flags);
            h(&mut local, method);
            w(&mut local, 0);
            for n in lengths {
                w(&mut local, if f.descriptor { 0 } else { n });
            }
            h(&mut local, f.name.len() as u16);
            h(&mut local, 0);
            local.extend(f.name.as_bytes());
            local.extend(raw);
            if f.descriptor {
                w(&mut local, DESCRIPTOR);
                for n in lengths {
                    w(&mut local, n);
                }
            }
            w(&mut dir, CENTRAL);
            h(&mut dir, 0x0314);
            h(&mut dir, 20);
            h(&mut dir, flags);
            h(&mut dir, method);
            w(&mut dir, 0);
            for n in lengths {
                w(&mut dir, n);
            }
            h(&mut dir, f.name.len() as u16);
            for _ in 0..4 {
                h(&mut dir, 0);
            }
            w(&mut dir, f.attrs);
            w(&mut dir, offset);
            dir.extend(f.name.as_bytes());
        }
        let start = local.len() as u32;
        let size = dir.len() as u32;
        local.extend(dir);
        w(&mut local, END);
        w(&mut local, 0);
        h(&mut local, files.len() as u16);
        h(&mut local, files.len() as u16);
        w(&mut local, size);
        w(&mut local, start);
        h(&mut local, 0);
        local
    }

    #[test]
    fn stored_deflated_and_descriptor_entries() {
        let js = File {
            deflate: true,
            descriptor: true,
            ..file("assets/app.js", b"void 0;")
        };
        let archive = zip(&[
            INDEX,
            file("assets/", b""),
            js,
            file(
                "manifest.toml",
                b"name = 'Board'\nsource_code_url = 'https://ignored.invalid'",
            ),
        ]);
        let package = validate(&archive).unwrap();
        assert_eq!(package.name(), Some("Board"));
        assert_eq!(package.file("index.html"), Some(INDEX.body));
        assert_eq!(package.file("assets/app.js"), Some(js.body));
        assert_eq!(package.file("ASSETS/app.js"), None);
        assert_eq!(package.file("assets"), None);
        assert!(is_package_attachment("board.XDC", "application/zip"));
        assert!(!is_package_attachment("board.zip", "application/zip"));
    }

    #[test]
    fn bundled_whiteboard_validates() {
        let p = validate(include_bytes!("../../../app/assets/webxdc/whiteboard.xdc")).unwrap();
        assert_eq!(p.name(), Some("Whiteboard"));
        assert!(p.file("board.js").is_some());
        assert!(p.file("webxdc.js").is_none());
        for (name, source) in [
            (
                "index.html",
                include_bytes!("../../../app/assets/webxdc/whiteboard/index.html").as_slice(),
            ),
            (
                "manifest.toml",
                include_bytes!("../../../app/assets/webxdc/whiteboard/manifest.toml").as_slice(),
            ),
            (
                "board.js",
                include_bytes!("../../../app/assets/webxdc/whiteboard/board.js").as_slice(),
            ),
        ] {
            assert_eq!(p.file(name), Some(source));
        }
    }

    #[test]
    fn rejects_nonportable_paths_and_collisions() {
        for path in [
            "../x",
            "a/../x",
            "/x",
            "a//b",
            "a/./b",
            "C:x",
            "a\\b",
            "%2e/x",
            "aux.js",
            "trailing.",
            "a\0x",
            "webxdc.js",
        ] {
            assert!(
                validate(&zip(&[INDEX, file(path, b"x")])).is_err(),
                "{path}"
            );
        }
        for names in [
            ["index.html", "x"],
            ["INDEX.HTML", "x"],
            ["a", "a/b"],
            ["a/b", "A/c"],
            ["a/", "a/"],
        ] {
            let entries = names.map(|name| file(name, b""));
            assert!(
                validate(&zip(&[INDEX, entries[0], entries[1]])).is_err(),
                "{names:?}"
            );
        }
        for attrs in [0xa1ff_0000, 0x1000_0000, 0x400, 0x08] {
            assert!(
                validate(&zip(&[
                    INDEX,
                    File {
                        attrs,
                        ..file("obj", b"x")
                    }
                ]))
                .is_err()
            );
        }
    }

    #[test]
    fn rejects_truncation_crc_and_mismatched_headers() {
        let archive = zip(&[INDEX]);
        for i in 0..archive.len() {
            assert!(
                validate(&archive[..i]).is_err(),
                "accepted prefix length {i}"
            );
        }
        for offset in [6, 8, 14, 18, 22, 30, 30 + INDEX.name.len()] {
            let mut changed = archive.clone();
            changed[offset] ^= 1;
            assert!(
                validate(&changed).is_err(),
                "accepted changed offset {offset}"
            );
        }
        let mut appended = archive.clone();
        appended.push(0);
        assert!(validate(&appended).is_err());
        let mut shared = zip(&[INDEX, file("other", b"a")]);
        let central = u32at(&shared, shared.len() - 6) as usize;
        let second_offset = central + 46 + INDEX.name.len() + 42;
        shared[second_offset..second_offset + 4].fill(0);
        assert!(validate(&shared).is_err());
    }

    #[test]
    fn bounds_expansion_count_and_manifest() {
        let large = vec![b'x'; MAX_FILE_BYTES + 1];
        let compressed = File {
            deflate: true,
            ..file("large", &large)
        };
        let mut bytes = zip(&[INDEX, compressed]);
        assert!(validate(&bytes).is_err());
        let local = 30 + INDEX.name.len() + INDEX.body.len();
        let central = u32at(&bytes, bytes.len() - 6) as usize + 46 + INDEX.name.len();
        for offset in [local + 22, central + 24] {
            bytes[offset..offset + 4].copy_from_slice(&1u32.to_le_bytes());
        }
        assert!(validate(&bytes).is_err());
        let entries = [INDEX, file("manifest.toml", b"name=[]")];
        assert!(validate(&zip(&entries)).is_err());
        let many: Vec<_> = (0..MAX_ENTRIES).map(|n| format!("file{n}")).collect();
        let entries: Vec<_> = [INDEX]
            .into_iter()
            .chain(many.iter().map(|s| file(s, b"")))
            .collect();
        assert!(validate(&zip(&entries)).is_err());
        let large = &large[..MAX_FILE_BYTES];
        let mut files = Vec::with_capacity(5);
        files.push(INDEX);
        files.extend(["a", "b", "c", "d"].map(|name| File {
            deflate: true,
            ..file(name, large)
        }));
        assert!(validate(&zip(&files)).is_err());
    }
}
