//! Sender-client-only link preview fetcher (F103).
//! The server never fetches URLs; recipients receive previews already encrypted
//! inside the MLS Text message.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use rustls::{ClientConfig, RootCertStore, pki_types::ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::api::types::LinkPreviewView;
use crate::error::{CoreError, Result};

const MAX_HTML_BYTES: usize = 256 << 10;
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REDIRECTS: usize = 3;

/// Returns the first `http://` or `https://` URL in `text`, trimmed of trailing punctuation.
pub fn extract_first_url(text: &str) -> Option<String> {
    for word in text.split_whitespace() {
        let trimmed = word
            .trim_start_matches(['(', '[', '<', '"', '\''])
            .trim_end_matches([')', ']', '>', '"', '\'', '.', ',', ';', '!', '?']);
        if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// Fetches OpenGraph / HTML title & description for `url` directly from the sender client.
/// Blocks private, loopback and link-local IP addresses to prevent SSRF.
pub async fn fetch_link_preview(url: &str) -> Result<Option<LinkPreviewView>> {
    fetch_link_preview_inner(url, false).await
}

async fn fetch_link_preview_inner(
    start_url: &str,
    allow_local: bool,
) -> Result<Option<LinkPreviewView>> {
    let mut current = start_url.trim().to_string();
    for _ in 0..=MAX_REDIRECTS {
        let parsed = parse_http_url(&current)?;
        let addrs: Vec<SocketAddr> = tokio::time::timeout(
            FETCH_TIMEOUT,
            tokio::net::lookup_host((parsed.host.as_str(), parsed.port)),
        )
        .await
        .map_err(|_| CoreError::network("link preview DNS timeout"))??
        .collect();
        let addr = addrs
            .into_iter()
            .find(|a| allow_local || is_public_ip(a.ip()))
            .ok_or_else(|| CoreError::invalid("link preview host is not public"))?;

        let (status, location, content_type, body) = fetch_once(&parsed, addr).await?;
        if (300..400).contains(&status)
            && let Some(loc) = location
        {
            if loc.starts_with("http://") || loc.starts_with("https://") {
                current = loc;
            } else if loc.starts_with('/') {
                let scheme = if parsed.https { "https" } else { "http" };
                current = format!("{scheme}://{}:{}{loc}", parsed.host, parsed.port);
            } else {
                return Ok(None);
            }
            continue;
        }
        if status < 200 || status >= 300 {
            return Ok(None);
        }
        if !content_type.is_empty() && !content_type.to_ascii_lowercase().contains("text/html") {
            return Ok(None);
        }
        let html = String::from_utf8_lossy(&body);
        return Ok(parse_html_preview(&current, &html));
    }
    Ok(None)
}

struct ParsedUrl {
    https: bool,
    host: String,
    port: u16,
    path_and_query: String,
}

fn parse_http_url(url: &str) -> Result<ParsedUrl> {
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(CoreError::invalid("only http and https URLs are supported"));
    };
    let (authority, path_and_query) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, "/".to_string()),
    };
    let authority = authority.split('@').next_back().unwrap_or(authority);
    let (host, port) = if let Some(h) = authority.strip_prefix('[') {
        let (ip, after) = h
            .split_once(']')
            .ok_or_else(|| CoreError::invalid("bad IPv6 host"))?;
        let port = if let Some(p) = after.strip_prefix(':') {
            p.parse().map_err(|_| CoreError::invalid("bad port"))?
        } else if https {
            443
        } else {
            80
        };
        (ip.to_string(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        (
            h.to_string(),
            p.parse().map_err(|_| CoreError::invalid("bad port"))?,
        )
    } else {
        (authority.to_string(), if https { 443 } else { 80 })
    };
    if host.is_empty() {
        return Err(CoreError::invalid("empty host"));
    }
    Ok(ParsedUrl {
        https,
        host,
        port,
        path_and_query,
    })
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !v4.is_private()
                && !v4.is_loopback()
                && !v4.is_link_local()
                && !v4.is_broadcast()
                && !v4.is_unspecified()
                && !v4.is_multicast()
                && !(v4.octets()[0] == 100 && (v4.octets()[1] & 0xC0) == 64)
        }
        IpAddr::V6(v6) => {
            !v6.is_loopback()
                && !v6.is_unspecified()
                && !v6.is_multicast()
                && !v6.is_unique_local()
                && !v6.is_unicast_link_local()
        }
    }
}

async fn fetch_once(
    u: &ParsedUrl,
    addr: SocketAddr,
) -> Result<(u16, Option<String>, String, Vec<u8>)> {
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: msv-link-preview/1.0\r\nAccept: text/html\r\nConnection: close\r\n\r\n",
        u.path_and_query, u.host
    );
    let tcp = tokio::time::timeout(FETCH_TIMEOUT, TcpStream::connect(addr))
        .await
        .map_err(|_| CoreError::network("link preview connect timeout"))??;
    let raw = if u.https {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let cfg = Arc::new(
            ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        );
        let name = ServerName::try_from(u.host.clone())
            .map_err(|e| CoreError::invalid(format!("server name: {e}")))?;
        let mut s = tokio::time::timeout(FETCH_TIMEOUT, TlsConnector::from(cfg).connect(name, tcp))
            .await
            .map_err(|_| CoreError::network("link preview TLS timeout"))?
            .map_err(|e| CoreError::network(format!("link preview TLS: {e}")))?;
        s.write_all(req.as_bytes()).await?;
        read_bounded(&mut s, MAX_HTML_BYTES + 16384).await?
    } else {
        let mut s = tcp;
        s.write_all(req.as_bytes()).await?;
        read_bounded(&mut s, MAX_HTML_BYTES + 16384).await?
    };

    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err(CoreError::network("malformed HTTP response"));
    };
    let hdr_text = String::from_utf8_lossy(&raw[..split]);
    let mut lines = hdr_text.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| CoreError::network("bad HTTP status"))?;
    let mut location = None;
    let mut content_type = String::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "location" => location = Some(v.trim().to_string()),
                "content-type" => content_type = v.trim().to_string(),
                _ => {}
            }
        }
    }
    let body = raw[split + 4..]
        .iter()
        .take(MAX_HTML_BYTES)
        .copied()
        .collect();
    Ok((status, location, content_type, body))
}

async fn read_bounded<S: tokio::io::AsyncRead + Unpin>(s: &mut S, max: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    let res = tokio::time::timeout(FETCH_TIMEOUT, async {
        while out.len() < max {
            let n = s.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            let take = n.min(max - out.len());
            out.extend_from_slice(&buf[..take]);
        }
        Ok::<_, std::io::Error>(())
    })
    .await;
    match res {
        Ok(Ok(())) => Ok(out),
        Ok(Err(e)) if !out.is_empty() => {
            let _ = e;
            Ok(out)
        }
        Ok(Err(e)) => Err(e.into()),
        Err(_) if !out.is_empty() => Ok(out),
        Err(_) => Err(CoreError::network("link preview read timeout")),
    }
}

/// Parses OpenGraph / HTML metadata from an HTML document.
pub fn parse_html_preview(url: &str, html: &str) -> Option<LinkPreviewView> {
    let mut title = meta_content(html, "og:title").or_else(|| meta_content(html, "twitter:title"));
    if title.is_none() {
        title = tag_text(html, "title");
    }
    let description = meta_content(html, "og:description")
        .or_else(|| meta_content(html, "description"))
        .unwrap_or_default();
    let site_name = meta_content(html, "og:site_name").unwrap_or_default();
    let title = title.unwrap_or_default();
    if title.is_empty() && description.is_empty() {
        return None;
    }
    Some(LinkPreviewView {
        url: url.to_string(),
        title: truncate_chars(&decode_entities(&title), 200),
        description: truncate_chars(&decode_entities(&description), 400),
        site_name: truncate_chars(&decode_entities(&site_name), 100),
        thumbnail: None,
    })
}

fn tag_text(html: &str, tag: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let open = format!("<{tag}");
    let start = lower.find(&open)?;
    let gt = lower[start..].find('>')? + start + 1;
    let close = format!("</{tag}");
    let end = lower[gt..].find(&close)? + gt;
    let text = html[gt..end].trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn meta_content(html: &str, target: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("<meta") {
        let start = pos + rel;
        let end = match lower[start..].find('>') {
            Some(e) => start + e + 1,
            None => break,
        };
        let slice = &html[start..end];
        let key = attr_value(slice, "property").or_else(|| attr_value(slice, "name"));
        if key.is_some_and(|k| k.eq_ignore_ascii_case(target))
            && let Some(val) = attr_value(slice, "content")
            && !val.trim().is_empty()
        {
            return Some(val.trim().to_string());
        }
        pos = end;
    }
    None
}

fn attr_value(tag: &str, attr: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let pat = format!("{attr}=");
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find(&pat) {
        let i = pos + rel;
        if i > 0 && !tag.as_bytes()[i - 1].is_ascii_whitespace() {
            pos = i + pat.len();
            continue;
        }
        let val_start = i + pat.len();
        let rest = &tag[val_start..];
        let first = rest.as_bytes().first().copied()?;
        if first == b'"' || first == b'\'' {
            let inner = &rest[1..];
            let end = inner.find(first as char)?;
            return Some(inner[..end].to_string());
        }
        let end = rest
            .find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
            .unwrap_or(rest.len());
        return Some(rest[..end].to_string());
    }
    None
}

fn decode_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_og_and_fallback() {
        let html = r#"<html><head>
            <title>Fallback Title</title>
            <meta property="og:title" content="Hello &amp; World">
            <meta property="og:description" content="A nice page">
            <meta property="og:site_name" content="Example">
        </head></html>"#;
        let p = parse_html_preview("https://example.org", html).unwrap();
        assert_eq!(p.title, "Hello & World");
        assert_eq!(p.description, "A nice page");
        assert_eq!(p.site_name, "Example");
        assert_eq!(
            extract_first_url("check out (https://example.org/a?b=1)."),
            Some("https://example.org/a?b=1".into())
        );
    }

    #[test]
    fn rejects_private_ips() {
        assert!(!is_public_ip("127.0.0.1".parse().unwrap()));
        assert!(!is_public_ip("10.0.0.1".parse().unwrap()));
        assert!(!is_public_ip("192.168.1.5".parse().unwrap()));
        assert!(!is_public_ip("::1".parse().unwrap()));
        assert!(is_public_ip("93.184.216.34".parse().unwrap()));
    }
}
