//! The little HTTP this server needs: a GET with a short head, and the
//! handshake that turns one into a WebSocket. TLS, compression on the fly
//! and everything else belongs to the web server in front.

use std::net::IpAddr;

use base64::Engine as _;
use tokio::io::{AsyncRead, AsyncReadExt as _};

/// A longer head than this is refused.
pub const MAX_HEAD: usize = 8 * 1024;
const MAX_HEADERS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bad {
    /// The other side went away or sent nothing in time.
    Gone,
    Request,
    TooLarge,
    Method,
}

#[derive(Debug, Default)]
pub struct Head {
    pub path: String,
    pub query: String,
    pub only_head: bool,
    headers: Vec<(String, String)>,
}

impl Head {
    /// A header's value, or nothing when it is missing or given twice: two
    /// `Origin` headers are nobody's origin.
    pub fn one(&self, name: &str) -> Option<&str> {
        let mut v = self.headers.iter().filter(|(k, _)| k == name);
        match (v.next(), v.next()) {
            (Some((_, v)), None) => Some(v),
            _ => None,
        }
    }

    fn has(&self, name: &str) -> bool {
        self.headers.iter().any(|(k, _)| k == name)
    }

    fn lists(&self, name: &str, word: &str) -> bool {
        self.headers
            .iter()
            .filter(|(k, _)| k == name)
            .flat_map(|(_, v)| v.split(','))
            .any(|w| w.trim().eq_ignore_ascii_case(word))
    }

    pub fn takes_brotli(&self) -> bool {
        self.headers
            .iter()
            .filter(|(k, _)| k == "accept-encoding")
            .flat_map(|(_, v)| v.split(','))
            .any(|w| {
                let mut p = w.split(';').map(str::trim);
                p.next().is_some_and(|n| n.eq_ignore_ascii_case("br"))
                    && !p.any(|q| matches!(q, "q=0" | "q=0.0" | "q=0.00" | "q=0.000"))
            })
    }

    /// The answer's `Sec-WebSocket-Accept`, when this asks for a WebSocket.
    pub fn accept_key(&self) -> Option<String> {
        if !self.lists("upgrade", "websocket")
            || !self.lists("connection", "upgrade")
            || self.one("sec-websocket-version") != Some("13")
        {
            return None;
        }
        let k = self.one("sec-websocket-key")?;
        let b64 = base64::engine::general_purpose::STANDARD;
        if b64.decode(k).ok()?.len() != 16 {
            return None;
        }
        // RFC 6455 asks for SHA-1 here. It guards nothing; it only shows
        // that the server speaks WebSocket.
        let h = ring::digest::digest(
            &ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
            format!("{k}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
        );
        Some(b64.encode(h))
    }

    /// The address the web server in front says it is passing on: the last
    /// one in the list, which that server added itself.
    pub fn forwarded_for(&self) -> Option<IpAddr> {
        self.headers
            .iter()
            .rfind(|(k, _)| k == "x-forwarded-for")
            .and_then(|(_, v)| v.rsplit(',').next())
            .and_then(|a| a.trim().parse().ok())
    }
}

/// Reads a request's head and whatever came after it.
pub async fn read_head(s: &mut (impl AsyncRead + Unpin)) -> Result<(Head, Vec<u8>), Bad> {
    let mut buf = Vec::with_capacity(1024);
    loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(end + 4);
            buf.truncate(end);
            return Ok((parse(&buf)?, rest));
        }
        if buf.len() >= MAX_HEAD {
            return Err(Bad::TooLarge);
        }
        let mut chunk = [0u8; 1024];
        match s.read(&mut chunk).await {
            Ok(0) | Err(_) => return Err(Bad::Gone),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

fn parse(b: &[u8]) -> Result<Head, Bad> {
    let s = std::str::from_utf8(b).map_err(|_| Bad::Request)?;
    let mut lines = s.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (method, target, version, more) = (first.next(), first.next(), first.next(), first.next());
    let only_head = match method {
        Some("GET") => false,
        Some("HEAD") => true,
        _ => return Err(Bad::Method),
    };
    if version != Some("HTTP/1.1") || more.is_some() {
        return Err(Bad::Request);
    }
    let target = target.filter(|t| t.starts_with('/')).ok_or(Bad::Request)?;
    if !target.bytes().all(|c| c.is_ascii_graphic()) {
        return Err(Bad::Request);
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut h = Head {
        path: path.into(),
        query: query.into(),
        only_head,
        headers: Vec::new(),
    };
    for l in lines {
        let (k, v) = l.split_once(':').ok_or(Bad::Request)?;
        let named = !k.is_empty()
            && k.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_');
        if !named || v.bytes().any(|c| c < 0x20 && c != b'\t' || c == 0x7f) {
            return Err(Bad::Request);
        }
        if h.headers.len() == MAX_HEADERS {
            return Err(Bad::TooLarge);
        }
        h.headers.push((k.to_ascii_lowercase(), v.trim().into()));
    }
    // No request here has a body, and one that claims to could hide a
    // second request in it.
    if h.has("transfer-encoding")
        || h.headers
            .iter()
            .any(|(k, v)| k == "content-length" && v != "0")
    {
        return Err(Bad::Request);
    }
    Ok(h)
}

/// The host of a web origin that browsers call secure: `https`, or this
/// computer itself. On any other page the browser hides the functions the
/// chat needs.
pub fn origin_host(origin: &str) -> Option<&str> {
    let (scheme, host) = origin.split_once("://")?;
    let ok = !host.is_empty()
        && host.len() <= 253
        && host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-:[]_".contains(&c));
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next()?,
        None => host.split(':').next()?,
    };
    let here = matches!(name, "localhost" | "127.0.0.1" | "::1");
    (ok && (scheme == "https" || (scheme == "http" && here))).then_some(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(s: &str) -> Result<Head, Bad> {
        parse(s.replace('\n', "\r\n").as_bytes())
    }

    #[test]
    fn a_plain_get_reads() {
        let h = get("GET /chat/1/ws?site=ab HTTP/1.1\nHost: x\nOrigin: https://a.example").unwrap();
        assert_eq!(
            (h.path.as_str(), h.query.as_str()),
            ("/chat/1/ws", "site=ab")
        );
        assert_eq!(h.one("origin"), Some("https://a.example"));
    }

    #[test]
    fn requests_with_two_meanings_are_refused() {
        for (s, e) in [
            ("POST / HTTP/1.1", Bad::Method),
            ("GET http://x/ HTTP/1.1", Bad::Request),
            ("GET / HTTP/1.1 x", Bad::Request),
            ("GET / HTTP/1.0", Bad::Request),
            ("GET / HTTP/1.1\nContent-Length: 5", Bad::Request),
            ("GET / HTTP/1.1\nTransfer-Encoding: chunked", Bad::Request),
            ("GET / HTTP/1.1\nHost : x", Bad::Request),
            ("GET / HTTP/1.1\n folded: x", Bad::Request),
            ("GET / HTTP/1.1\nno colon", Bad::Request),
        ] {
            assert_eq!(get(s).err(), Some(e), "{s}");
        }
        let two = get("GET / HTTP/1.1\nOrigin: https://a.example\nOrigin: https://b.example");
        assert_eq!(two.unwrap().one("origin"), None);
    }

    #[test]
    fn the_handshake_answer_is_the_one_in_the_standard() {
        let h = get("GET /chat HTTP/1.1\nUpgrade: websocket\nConnection: keep-alive, Upgrade\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\nSec-WebSocket-Version: 13").unwrap();
        assert_eq!(
            h.accept_key().as_deref(),
            Some("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=")
        );
        assert_eq!(
            get("GET / HTTP/1.1\nUpgrade: websocket")
                .unwrap()
                .accept_key(),
            None
        );
    }

    #[test]
    fn only_secure_pages_have_a_host() {
        for (o, h) in [
            ("https://marlowe.example", Some("marlowe.example")),
            ("https://marlowe.example:8443", Some("marlowe.example:8443")),
            ("http://127.0.0.1:8781", Some("127.0.0.1:8781")),
            ("http://[::1]:80", Some("[::1]:80")),
            ("http://marlowe.example", None),
            ("http://127.0.0.1.evil.example", None),
            ("null", None),
            ("https://", None),
            ("https://a/b", None),
            ("file://x", None),
        ] {
            assert_eq!(origin_host(o), h, "{o}");
        }
    }

    #[test]
    fn the_address_comes_from_the_web_server_in_front() {
        let h = get("GET / HTTP/1.1\nX-Forwarded-For: 6.6.6.6, 9.9.9.9").unwrap();
        assert_eq!(h.forwarded_for(), Some("9.9.9.9".parse().unwrap()));
    }
}
