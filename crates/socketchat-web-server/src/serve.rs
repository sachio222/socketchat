//! Connections: pages and scripts over HTTP, and one WebSocket for each
//! open chat window or inbox.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use futures_util::{SinkExt as _, StreamExt as _};
use socketchat_web::wire::{encode, Refusal, ToBrowser, MAX_ASK};
use socketchat_web::Key;
use tokio::io::AsyncWriteExt as _;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Semaphore};
use tokio::time::{interval, timeout, Instant};
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

use crate::alerts::{Alerts, Outcome, Post};
use crate::http::{origin_host, read_head, Bad, Head};
use crate::hub::{Counts, Deliver, Entrance, Hub, SessionId};

/// Sockets open at once, of any kind.
const SOCKETS: usize = 6000;
/// Messages waiting for one slow browser before it is cut off. It catches
/// up when it connects again.
const WAITING: usize = 256;
const PING: Duration = Duration::from_secs(25);
const SILENT: Duration = Duration::from_secs(70);

pub struct Config {
    /// The address people use, such as `https://chat.marlowe.example`.
    pub public: String,
    /// Whether a web server in front names each visitor's address.
    pub proxied: bool,
}

struct File {
    kind: &'static str,
    body: Vec<u8>,
    brotli: Option<Vec<u8>>,
}

/// The built pages and scripts, read once when the server starts.
#[derive(Default)]
pub struct Files {
    served: HashMap<String, File>,
    /// Whether browsers would trust this build's code on the word of a
    /// throwaway key.
    test_keys: bool,
    /// When the release's signature runs out, in Unix seconds.
    until: Option<u64>,
}

/// Seconds before the end of a signature when the operator hears about it.
const EARLY: u64 = 30 * 86_400;

impl Files {
    pub fn none() -> Files {
        Files::default()
    }

    /// Throwaway keys lie on a developer's disk, so a build that trusts
    /// them never reaches a real address.
    pub fn allowed_at(&self, public: &str) -> Result<(), String> {
        if self.test_keys && public.starts_with("https://") {
            return Err(
                "this build trusts a TEST key, so whoever has that key could change the chat. \
                 Build it with: node web/build.mjs --production"
                    .into(),
            );
        }
        Ok(())
    }

    /// What the operator has to do soon to keep the chat on shops' pages.
    pub fn warning(&self, now: u64) -> Option<String> {
        let again = "Sign one with a higher version: node web/sign.mjs";
        let Some(until) = self.until else {
            return Some(format!(
                "The chat code is not signed, so every shop's button stays hidden. {again}"
            ));
        };
        if until <= now {
            return Some(format!(
                "The signature on the chat code ran out, so every shop's button is hidden. {again}"
            ));
        }
        (until - now < EARLY).then(|| {
            let days = (until - now) / 86_400;
            format!("The signature on the chat code runs out in {days} days. {again}")
        })
    }

    pub fn read(dir: &Path) -> std::io::Result<Files> {
        let mut f = Files::default();
        let mut todo = vec![dir.to_path_buf()];
        while let Some(d) = todo.pop() {
            for e in std::fs::read_dir(d)? {
                let p = e?.path();
                if p.is_dir() {
                    todo.push(p);
                    continue;
                }
                let kind = match p.extension().and_then(|x| x.to_str()) {
                    Some("html") => "text/html; charset=utf-8",
                    Some("js") => "text/javascript; charset=utf-8",
                    Some("css") => "text/css; charset=utf-8",
                    Some("json") => "application/json",
                    Some("wasm") => "application/wasm",
                    Some("svg") => "image/svg+xml",
                    Some("png") => "image/png",
                    Some("woff2") => "font/woff2",
                    Some("webmanifest") => "application/manifest+json",
                    _ => continue,
                };
                let Ok(rel) = p.strip_prefix(dir) else {
                    continue;
                };
                let rel = rel.to_string_lossy().replace('\\', "/");
                let br = p.with_file_name(format!(
                    "{}.br",
                    p.file_name().unwrap_or_default().to_string_lossy()
                ));
                let name = match rel.strip_suffix(".html") {
                    Some(n) => format!("/{n}"),
                    None => format!("/{rel}"),
                };
                let body = std::fs::read(&p)?;
                match name.as_str() {
                    // For the signing command, not for browsers.
                    "/manifest.json" => {
                        let m = serde_json::from_slice::<serde_json::Value>(&body)?;
                        f.test_keys = m["test"] == true;
                        continue;
                    }
                    "/chat/release.json" => f.until = runs_out(&body),
                    _ => {}
                }
                f.served.insert(
                    name,
                    File {
                        kind,
                        body,
                        brotli: std::fs::read(br).ok(),
                    },
                );
            }
        }
        Ok(f)
    }
}

/// When a release's signature ends. Browsers check the signature itself.
fn runs_out(release: &[u8]) -> Option<u64> {
    let r: serde_json::Value = serde_json::from_slice(release).ok()?;
    let body = STANDARD.decode(r["body"].as_str()?).ok()?;
    serde_json::from_slice::<serde_json::Value>(&body).ok()?["until"].as_u64()
}

/// The hub and the way to each open connection, behind one lock, so that
/// two rooms' messages leave in the order they were stored.
struct Live {
    hub: Hub,
    lines: HashMap<SessionId, mpsc::Sender<Vec<u8>>>,
    post: Option<Post>,
}

impl Live {
    fn deliver(&mut self, all: Vec<Deliver>) {
        for d in all {
            match d {
                Deliver::Frame(id, b) => {
                    let full = self.lines.get(&id).is_some_and(|l| l.try_send(b).is_err());
                    if full {
                        self.end(id);
                    }
                }
                Deliver::Close(id) => self.end(id),
                Deliver::Alert(a) => {
                    if !self.post.as_ref().is_some_and(|p| p.send(a)) {
                        self.hub.counts.alerts_dropped += 1;
                    }
                }
            }
        }
    }

    fn end(&mut self, id: SessionId) {
        self.lines.remove(&id);
        self.hub.disconnect(id);
    }
}

pub struct Server {
    live: Mutex<Live>,
    cfg: Config,
    files: Files,
    alerts: Option<Arc<Alerts>>,
}

pub fn now() -> u64 {
    socketchat_core::now_unix()
}

impl Server {
    pub fn new(mut hub: Hub, cfg: Config, files: Files, alerts: Option<Alerts>) -> Arc<Server> {
        if let Some(a) = &alerts {
            hub.alert_key = a.public().to_vec();
        }
        Arc::new(Server {
            live: Mutex::new(Live {
                hub,
                lines: HashMap::new(),
                post: None,
            }),
            cfg,
            files,
            alerts: alerts.map(Arc::new),
        })
    }

    /// Runs `f` with the hub. Its work is short, and a poisoned lock would
    /// mean a half-done change in memory, so then the server stops.
    fn live<T>(&self, f: impl FnOnce(&mut Live) -> T) -> T {
        tokio::task::block_in_place(|| match self.live.lock() {
            Ok(mut l) => f(&mut l),
            Err(_) => std::process::exit(70),
        })
    }

    pub fn counts(&self) -> Counts {
        self.live(|l| l.hub.counts.clone())
    }

    pub async fn run(self: Arc<Self>, listener: TcpListener) {
        if let Some(a) = &self.alerts {
            let (ask, tell) = (self.clone(), self.clone());
            let post = Post::start(
                a.clone(),
                move |a| ask.live(|l| l.hub.still_wants(a)),
                move |a, end| {
                    tell.live(|l| match end {
                        Outcome::Sent => l.hub.counts.alerts += 1,
                        Outcome::Dropped => l.hub.counts.alerts_dropped += 1,
                        Outcome::Died => {
                            let out = l.hub.address_died(a);
                            l.deliver(out);
                        }
                    })
                },
            );
            self.live(|l| l.post = Some(post));
        }
        let me = self.clone();
        tokio::spawn(async move {
            let mut every = interval(Duration::from_secs(60));
            let mut n = 0u64;
            loop {
                every.tick().await;
                let counts = me.live(|l| {
                    if let Err(e) = l.hub.sweep(now()) {
                        eprintln!("could not delete what ran out: {e}");
                    }
                    l.hub.counts.clone()
                });
                if n % 60 == 59 {
                    println!("{counts:?}");
                }
                if n.is_multiple_of(24 * 60) {
                    if let Some(w) = me.files.warning(now()) {
                        eprintln!("{w}");
                    }
                }
                n += 1;
            }
        });
        let room = Arc::new(Semaphore::new(SOCKETS));
        loop {
            let Ok((s, from)) = listener.accept().await else {
                // Out of file handles, most likely: wait for some to close.
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            };
            let Ok(permit) = room.clone().try_acquire_owned() else {
                continue;
            };
            let me = self.clone();
            tokio::spawn(async move {
                me.serve(s, from).await;
                drop(permit);
            });
        }
    }

    async fn serve(&self, mut s: TcpStream, from: SocketAddr) {
        let _ = s.set_nodelay(true);
        let (head, rest) = match timeout(Duration::from_secs(10), read_head(&mut s)).await {
            Ok(Ok(x)) => x,
            Err(_) | Ok(Err(Bad::Gone)) => return,
            Ok(Err(e)) => {
                let code = match e {
                    Bad::Method => "405 Method Not Allowed",
                    Bad::TooLarge => "431 Request Header Fields Too Large",
                    _ => "400 Bad Request",
                };
                return send(s, code, "", &[], false).await;
            }
        };
        let ip = if self.cfg.proxied {
            head.forwarded_for().unwrap_or(from.ip())
        } else {
            from.ip()
        };
        if head.path == "/chat/1/ws" {
            return self.socket(s, head, rest, ip).await;
        }
        let work = async {
            if let Some(site) = head.path.strip_prefix("/chat/1/site/") {
                return self.knock(&mut s, &head, site, ip).await;
            }
            self.file(&mut s, &head).await
        };
        let _ = timeout(Duration::from_secs(60), work).await;
        let _ = timeout(Duration::from_secs(5), s.shutdown()).await;
    }

    /// Tells a loader whether its button may show. The first website to ask
    /// becomes the line's home.
    async fn knock(&self, s: &mut TcpStream, h: &Head, site: &str, ip: IpAddr) {
        let origin = h.one("origin").unwrap_or_default();
        let r = match (site_key(site), origin_host(origin)) {
            (Some(k), Some(host)) => self.live(|l| {
                let (r, out) = l.hub.knock(&k, host, ip, now());
                l.deliver(out);
                r
            }),
            _ => Err(Refusal::WrongSite),
        };
        let body = match r {
            Ok(()) => r#"{"ok":true}"#,
            Err(Refusal::ListExpired) => r#"{"ok":false,"why":"away"}"#,
            Err(Refusal::NoSite) => r#"{"ok":false,"why":"no_site"}"#,
            Err(Refusal::WrongSite) => r#"{"ok":false,"why":"other_site"}"#,
            Err(_) => r#"{"ok":false,"why":"busy"}"#,
        };
        let head = format!(
            "content-type: application/json\r\ncache-control: no-store\r\n\
             access-control-allow-origin: {}\r\nvary: Origin\r\n",
            if origin_host(origin).is_some() {
                origin
            } else {
                "null"
            }
        );
        send(s, "200 OK", &head, body.as_bytes(), h.only_head).await;
    }

    async fn file(&self, s: &mut TcpStream, h: &Head) {
        let secure = self.cfg.public.starts_with("https://");
        let hsts = if secure {
            "strict-transport-security: max-age=31536000\r\n"
        } else {
            ""
        };
        if h.path == "/" {
            let to = format!("location: /inbox\r\n{hsts}");
            return send(s, "302 Found", &to, &[], false).await;
        }
        let Some(f) = self.files.served.get(&h.path) else {
            return send(s, "404 Not Found", hsts, b"Not found", h.only_head).await;
        };
        let chat = h.path.starts_with("/chat/");
        // These names hold a hash of the file, and the loader's address
        // holds a version whose contents never change.
        let kept = h.path.starts_with("/chat/f/") || (h.path == "/chat/1.js" && secure);
        let cache = if kept {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        let rules = if chat {
            // Shops' pages load these from their own address.
            "access-control-allow-origin: *\r\ncross-origin-resource-policy: cross-origin\r\n"
                .to_string()
        } else {
            let ws = self.cfg.public.replacen("http", "ws", 1);
            format!(
                "content-security-policy: default-src 'none'; script-src 'self' \
                 'wasm-unsafe-eval'; style-src 'self'; font-src 'self'; img-src 'self' data:; \
                 connect-src 'self' {ws}; worker-src 'self'; manifest-src 'self'; \
                 base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\nx-frame-options: DENY\r\n\
                 cross-origin-opener-policy: same-origin\r\n\
                 cross-origin-resource-policy: same-origin\r\n"
            )
        };
        let br = f.brotli.as_ref().filter(|_| h.takes_brotli());
        let (body, enc) = match br {
            Some(b) => (b, "content-encoding: br\r\n"),
            None => (&f.body, ""),
        };
        let head = format!(
            "content-type: {}\r\ncache-control: {cache}\r\nvary: Accept-Encoding\r\n\
             x-content-type-options: nosniff\r\nreferrer-policy: no-referrer\r\n{enc}{rules}{hsts}",
            f.kind
        );
        send(s, "200 OK", &head, body, h.only_head).await;
    }

    async fn socket(&self, mut s: TcpStream, h: Head, rest: Vec<u8>, ip: IpAddr) {
        let Some(accept) = h.accept_key() else {
            return send(s, "400 Bad Request", "", &[], false).await;
        };
        let site = h.query.strip_prefix("site=").and_then(site_key);
        let origin = h.one("origin").unwrap_or_default();
        let entrance = if origin == self.cfg.public {
            Some(Entrance::Inbox)
        } else {
            origin_host(origin).map(|h| Entrance::Shop(h.into()))
        };
        let (Some(site), Some(entrance)) = (site, entrance) else {
            return send(s, "403 Forbidden", "", &[], false).await;
        };
        let up = format!(
            "HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\n\
             sec-websocket-accept: {accept}\r\n\r\n"
        );
        if s.write_all(up.as_bytes()).await.is_err() {
            return;
        }
        let cfg = WebSocketConfig::default()
            .max_message_size(Some(MAX_ASK + 1024))
            .max_frame_size(Some(MAX_ASK + 1024));
        let mut ws = WebSocketStream::from_partially_read(s, rest, Role::Server, Some(cfg)).await;
        let (tx, rx) = mpsc::channel(WAITING);
        let opened = self.live(|l| {
            let (r, out) = l.hub.connect(site, entrance, ip, now());
            l.deliver(out);
            let (id, hello) = r?;
            l.lines.insert(id, tx);
            l.deliver(vec![Deliver::Frame(id, hello)]);
            Ok::<_, Refusal>(id)
        });
        match opened {
            Ok(id) => {
                self.talk(&mut ws, id, rx).await;
                self.live(|l| l.end(id));
            }
            Err(r) => {
                let no = Message::binary(encode(&ToBrowser::No(r)));
                let _ = timeout(Duration::from_secs(5), ws.send(no)).await;
            }
        }
        let _ = timeout(Duration::from_secs(5), ws.close(None)).await;
    }

    async fn talk(
        &self,
        ws: &mut WebSocketStream<TcpStream>,
        id: SessionId,
        mut rx: mpsc::Receiver<Vec<u8>>,
    ) {
        let mut ping = interval(PING);
        let mut heard = Instant::now();
        loop {
            tokio::select! {
                // What is waiting to go out goes first, so a browser that
                // keeps asking still has to read its answers.
                biased;
                out = rx.recv() => {
                    let Some(b) = out else { return };
                    let sent = timeout(Duration::from_secs(20), ws.send(Message::binary(b))).await;
                    if !matches!(sent, Ok(Ok(()))) {
                        return;
                    }
                }
                _ = ping.tick() => {
                    let p = ws.send(Message::Ping(Default::default()));
                    let sent = timeout(Duration::from_secs(20), p).await;
                    if heard.elapsed() > SILENT || !matches!(sent, Ok(Ok(()))) {
                        return;
                    }
                }
                m = ws.next() => {
                    heard = Instant::now();
                    match m {
                        Some(Ok(Message::Binary(b))) => self.live(|l| {
                            let out = l.hub.receive(id, &b, now());
                            l.deliver(out);
                        }),
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                        _ => return,
                    }
                }
            }
        }
    }
}

fn site_key(s: &str) -> Option<Key> {
    let b: [u8; 32] = URL_SAFE_NO_PAD.decode(s).ok()?.try_into().ok()?;
    Some(Key(b))
}

async fn send(
    mut s: impl tokio::io::AsyncWrite + Unpin,
    code: &str,
    head: &str,
    body: &[u8],
    only_head: bool,
) {
    let h = format!(
        "HTTP/1.1 {code}\r\ncontent-length: {}\r\nconnection: close\r\n{head}\r\n",
        body.len()
    );
    let mut all = h.into_bytes();
    if !only_head {
        all.extend_from_slice(body);
    }
    let _ = s.write_all(&all).await;
    let _ = s.flush().await;
}
