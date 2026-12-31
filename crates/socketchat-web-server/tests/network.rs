//! The server over a real socket: who gets in, and what the pages carry.

use std::net::SocketAddr;
use std::time::Duration;

use base64::Engine as _;
use socketchat_web::device::Device;
use socketchat_web_server::hub::{Hub, Limits};
use socketchat_web_server::serve::{Config, Files, Server};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

const HOME: &str = "https://chat.marlowe.example";
const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

async fn start() -> SocketAddr {
    let dir = tempfile::tempdir().unwrap();
    for (name, body) in [
        ("inbox.html", "the inbox"),
        ("chat/1.js", "the loader"),
        ("chat/1.js.br", "squeezed"),
        ("chat/f/core.wasm", "the core"),
        ("chat/release.json", "{}"),
        ("worker.js", "the worker"),
        ("app/inbox.webmanifest", "{}"),
        ("manifest.json", r#"{"test":true}"#),
    ] {
        let p = dir.path().join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }
    let files = Files::read(dir.path()).unwrap();
    let hub = Hub::open(None, Limits::default()).unwrap();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    let cfg = Config {
        public: HOME.into(),
        proxied: true,
    };
    tokio::spawn(Server::new(hub, cfg, files, None).run(l));
    at
}

/// Sends bytes and gives what comes back, up to `most` bytes.
async fn raw(at: SocketAddr, bytes: &[u8], most: usize) -> String {
    let mut s = TcpStream::connect(at).await.unwrap();
    let _ = s.write_all(bytes).await;
    let mut got = Vec::new();
    let mut b = [0u8; 4096];
    while got.len() < most {
        match tokio::time::timeout(Duration::from_secs(3), s.read(&mut b)).await {
            Ok(Ok(n)) if n > 0 => got.extend_from_slice(&b[..n]),
            _ => break,
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

async fn get(at: SocketAddr, path: &str, more: &str) -> String {
    let r = format!("GET {path} HTTP/1.1\r\nHost: x\r\n{more}\r\n");
    raw(at, r.as_bytes(), usize::MAX).await
}

fn a_site() -> String {
    let d = Device::make_site([1; 16]);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(d.site().0)
}

async fn upgrade(at: SocketAddr, site: &str, origin: &str) -> String {
    let r = format!(
        "GET /chat/1/ws?site={site} HTTP/1.1\r\nHost: x\r\n{origin}Upgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {KEY}\r\n\r\n"
    );
    raw(at, r.as_bytes(), 130).await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_inbox_page_runs_only_its_own_scripts_and_cannot_be_framed() {
    let at = start().await;
    let r = get(at, "/inbox", "").await;
    assert!(r.starts_with("HTTP/1.1 200"), "{r}");
    assert!(r.ends_with("the inbox"));
    for h in [
        "default-src 'none'",
        "script-src 'self' 'wasm-unsafe-eval'",
        "connect-src 'self' wss://chat.marlowe.example",
        "frame-ancestors 'none'",
        "worker-src 'self'",
        "manifest-src 'self'",
        "x-content-type-options: nosniff",
        "referrer-policy: no-referrer",
        "strict-transport-security: max-age=31536000",
    ] {
        assert!(r.contains(h), "{h} is missing: {r}");
    }
    assert!(!r.contains("access-control-allow-origin"));
}

#[tokio::test(flavor = "multi_thread")]
async fn shops_may_load_the_chat_files_squeezed_when_they_can_read_that() {
    let at = start().await;
    let r = get(at, "/chat/1.js", "Accept-Encoding: gzip, br\r\n").await;
    assert!(r.contains("access-control-allow-origin: *"));
    assert!(r.contains("content-encoding: br") && r.ends_with("squeezed"));
    let r = get(at, "/chat/1.js", "Accept-Encoding: gzip, br;q=0\r\n").await;
    assert!(!r.contains("content-encoding") && r.ends_with("the loader"));
    let r = get(at, "/chat/f/core.wasm", "").await;
    assert!(r.contains("application/wasm") && r.contains("immutable"));
}

#[tokio::test(flavor = "multi_thread")]
async fn browsers_ask_for_the_release_and_the_worker_every_time() {
    let at = start().await;
    let r = get(at, "/chat/release.json", "").await;
    assert!(r.contains("cache-control: no-cache"), "{r}");
    assert!(r.contains("access-control-allow-origin: *"), "{r}");
    let r = get(at, "/worker.js", "").await;
    assert!(r.contains("cache-control: no-cache"), "{r}");
    let r = get(at, "/app/inbox.webmanifest", "").await;
    assert!(r.contains("application/manifest+json"), "{r}");
}

/// A build whose release runs out at `until`, or an unsigned one.
fn build(test_keys: bool, until: Option<u64>) -> Files {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("chat")).unwrap();
    let m = format!(r#"{{"test":{test_keys}}}"#);
    std::fs::write(dir.path().join("manifest.json"), m).unwrap();
    if let Some(u) = until {
        let body = format!(r#"{{"version":3,"until":{u}}}"#);
        let body = base64::engine::general_purpose::STANDARD.encode(body);
        let r = format!(r#"{{"key":0,"sig":"","body":"{body}"}}"#);
        std::fs::write(dir.path().join("chat/release.json"), r).unwrap();
    }
    Files::read(dir.path()).unwrap()
}

#[test]
fn a_build_with_test_keys_stays_on_this_computer() {
    let f = build(true, Some(2_000_000_000));
    assert!(f.allowed_at("http://127.0.0.1:8780").is_ok());
    assert!(f.allowed_at(HOME).unwrap_err().contains("TEST key"));
    let f = build(false, Some(2_000_000_000));
    assert!(f.allowed_at(HOME).is_ok());
}

#[test]
fn the_operator_hears_early_that_a_signature_runs_out() {
    let end = 2_000_000_000;
    let day = 86_400;
    let f = build(false, Some(end));
    assert_eq!(f.warning(end - 31 * day), None);
    assert!(f.warning(end - 29 * day).unwrap().contains("29 days"));
    assert!(f.warning(end + 1).unwrap().contains("ran out"));
    assert!(build(false, None)
        .warning(0)
        .unwrap()
        .contains("not signed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_built_files_are_served() {
    let at = start().await;
    for p in [
        "/../web.db",
        "/..%2fweb.db",
        "/web.db",
        "/chat/1.js.br",
        "/manifest.json",
        "//etc/passwd",
    ] {
        let r = get(at, p, "").await;
        assert!(r.starts_with("HTTP/1.1 404"), "{p}: {r}");
    }
    let r = raw(at, b"POST /inbox HTTP/1.1\r\n\r\n", usize::MAX).await;
    assert!(r.starts_with("HTTP/1.1 405"), "{r}");
    let long = format!("GET /{} HTTP/1.1\r\n\r\n", "a".repeat(20_000));
    let r = raw(at, long.as_bytes(), usize::MAX).await;
    assert!(r.is_empty() || r.starts_with("HTTP/1.1 431"), "{r}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_needs_a_secure_page_and_a_real_line() {
    let at = start().await;
    let site = a_site();
    for origin in [
        "",
        "Origin: null\r\n",
        "Origin: http://marlowe.example\r\n",
        "Origin: https://a.example\r\nOrigin: https://b.example\r\n",
    ] {
        let r = upgrade(at, &site, origin).await;
        assert!(r.starts_with("HTTP/1.1 403"), "{origin}: {r}");
    }
    let r = upgrade(at, "short", "Origin: https://a.example\r\n").await;
    assert!(r.starts_with("HTTP/1.1 403"), "{r}");
    let r = upgrade(at, &site, "Origin: https://a.example\r\n").await;
    assert!(r.starts_with("HTTP/1.1 101"), "{r}");
    assert!(r.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="), "{r}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_line_shows_no_button() {
    let at = start().await;
    let path = format!("/chat/1/site/{}", a_site());
    let r = get(at, &path, "Origin: https://a.example\r\n").await;
    assert!(r.contains(r#"{"ok":false,"why":"no_site"}"#), "{r}");
    assert!(r.contains("access-control-allow-origin: https://a.example"));
    assert!(r.contains("cache-control: no-store"));
}

#[tokio::test(flavor = "multi_thread")]
async fn one_address_is_slowed_and_another_is_not() {
    let at = start().await;
    let path = format!("/chat/1/site/{}", a_site());
    let from = |ip: &str| format!("Origin: https://a.example\r\nX-Forwarded-For: {ip}\r\n");
    let mut busy = 0;
    for _ in 0..320 {
        let r = get(at, &path, &from("6.6.6.6, 203.0.113.9")).await;
        busy += usize::from(r.contains("busy"));
    }
    assert!((1..=20).contains(&busy), "{busy} were slowed");
    let r = get(at, &path, &from("203.0.113.10")).await;
    assert!(r.contains("no_site"), "{r}");
}
