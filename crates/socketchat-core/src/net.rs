//! The client's connection to a server: TLS 1.3 pinned to the certificate
//! fingerprint from the invite link, then requests and pushes.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use socketchat_proto::msg::{
    from_body, to_frame, Busy, ClientFrame, Key, Push, Request, Response, ServerFrame,
};
use socketchat_proto::{FrameDecoder, Token, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;
use tokio_rustls::TlsConnector;

use crate::keys::{KeyPair, CTX_AUTH};

/// The longest a whole opening may take (TCP, TLS and the protocol
/// hello together) when nothing else waits on it: a connection made apart
/// from the loop, a join, or a one-shot command.
pub const OPEN_LIMIT: Duration = Duration::from_secs(10);

/// The longest a whole opening may take inside a sync or a command of the
/// chat screen or the pipe, where the rooms on every other server wait for
/// it. A server that misses it is tried again apart from the loop, with
/// [`OPEN_LIMIT`].
pub const QUICK_OPEN: Duration = Duration::from_secs(2);

/// How long a request waits with nothing at all arriving from the server
/// before the connection counts as lost. Bytes of any reply or push reset
/// it, so a large answer on a slow link still arrives.
pub const QUIET: Duration = Duration::from_secs(2);

/// The longest any one request waits for its answer.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The upload speed, in bytes a second, a request is given time for before
/// the quiet wait starts: 128 kbit/s. A request of a few hundred bytes adds
/// nothing worth counting; a 1 MiB message adds 64 s.
const SLOW_UPLINK: u64 = 16 * 1024;

/// How long a connection may take to open, and how long a request may
/// wait in silence, before the connection counts as lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The whole opening: TCP, TLS and the protocol hello, together.
    pub open: Duration,
    /// How long a request waits with nothing arriving from the server
    /// before the connection is dropped. `None` waits up to 30 s and keeps
    /// the connection, as file transfers always do.
    pub quiet: Option<Duration>,
}

impl Limits {
    /// For a program that serves several servers at once: the chat screen
    /// and the pipe. One server's silence costs the others at most
    /// [`QUIET`] or [`QUICK_OPEN`].
    pub const QUICK: Limits = Limits {
        open: QUICK_OPEN,
        quiet: Some(QUIET),
    };

    /// For a one-shot command, which serves nothing else while it waits.
    pub const PATIENT: Limits = Limits {
        open: OPEN_LIMIT,
        quiet: None,
    };
}

/// File uploads and downloads keep the long wait: a chunk is up to 1 MiB
/// and the server may take a while to store or find it.
fn file_transfer(body: &Request) -> bool {
    matches!(
        body,
        Request::FileBegin { .. }
            | Request::FileChunk { .. }
            | Request::FileEnd { .. }
            | Request::FileGet { .. }
            | Request::FileDone { .. }
    )
}

#[derive(Debug, Error)]
pub enum NetError {
    #[error(
        "the server's certificate does not match the invite link; someone may be in the middle"
    )]
    CertMismatch { expected: [u8; 32], got: [u8; 32] },
    #[error("secure connection failed: {0}")]
    Tls(String),
    #[error("could not reach the server: {0}")]
    Io(String),
    #[error("the server speaks protocol {0}; update Socketchat")]
    Version(u16),
    #[error(
        "this server runs an older version of Socketchat that can't do that yet; ask the person who runs it to update it"
    )]
    Unsupported { needs: u16, server: u16 },
    #[error("the connection to the server dropped")]
    Disconnected,
    #[error("the server took too long to answer")]
    Timeout,
    #[error("{}", busy_text(.0))]
    Busy(Busy),
    #[error("{0}")]
    Refused(String),
    /// The server took nothing: this member posted faster than the room
    /// allows. Try again after the wait.
    #[error("This room limits fast posting; try again in {}.", wait_words(*.retry_after_ms))]
    SlowDown { retry_after_ms: u32 },
    #[error("server error: {0}")]
    Server(String),
    #[error("unexpected reply from the server: {0}")]
    Unexpected(String),
}

/// Whole seconds to wait, rounded up, at least one.
pub fn wait_secs(ms: u32) -> u64 {
    u64::from(ms.div_ceil(1000).max(1))
}

/// "4 seconds", "1 second".
pub fn wait_words(ms: u32) -> String {
    match wait_secs(ms) {
        1 => "1 second".into(),
        n => format!("{n} seconds"),
    }
}

/// What to tell people when a server turns them away.
fn busy_text(why: &Busy) -> &'static str {
    match why {
        Busy::Full => "this server is full right now; try again in a few minutes",
        Busy::Network => {
            "this server has too many connections from your network right now; try again in a few minutes"
        }
    }
}

/// Accepts only the certificate whose SHA-256 matches the pin, and records
/// what it saw so a mismatch can say which certificate showed up.
#[derive(Debug)]
struct Pinned {
    pin: [u8; 32],
    seen: Arc<Mutex<Option<[u8; 32]>>>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let got: [u8; 32] = Sha256::digest(end_entity.as_ref()).into();
        *self.seen.lock().unwrap() = Some(got);
        if got == self.pin {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("certificate pin mismatch".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 is not allowed".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

type Pending = Arc<Mutex<HashMap<u32, oneshot::Sender<Response>>>>;

/// When bytes last arrived on a connection.
struct Heard {
    born: Instant,
    /// Milliseconds after `born`.
    ms: AtomicU64,
}

impl Heard {
    fn new() -> Heard {
        Heard {
            born: Instant::now(),
            ms: AtomicU64::new(0),
        }
    }

    fn now(&self) {
        let ms = u64::try_from(self.born.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.ms.fetch_max(ms, Ordering::SeqCst);
    }

    fn last(&self) -> Instant {
        self.born + Duration::from_millis(self.ms.load(Ordering::SeqCst))
    }
}

/// The TCP stream under TLS, noting when bytes arrive. TLS hands on a
/// record only once all of it is in, up to 16 KiB, which takes seconds on
/// a slow link; the quiet limit counts bytes off the wire instead.
struct Stamped {
    tcp: TcpStream,
    heard: Arc<Heard>,
}

impl AsyncRead for Stamped {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let r = std::pin::Pin::new(&mut self.tcp).poll_read(cx, buf);
        if matches!(r, std::task::Poll::Ready(Ok(()))) && buf.filled().len() > before {
            self.heard.now();
        }
        r
    }
}

impl AsyncWrite for Stamped {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.tcp).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.tcp).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.tcp.is_write_vectored()
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.tcp).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.tcp).poll_shutdown(cx)
    }
}

struct Link {
    out: mpsc::UnboundedSender<Vec<u8>>,
    pending: Pending,
    alive: Arc<AtomicBool>,
    heard: Arc<Heard>,
    reader: AbortHandle,
    writer: AbortHandle,
}

impl Link {
    /// Gives the connection up: every request waiting on it ends as
    /// `Disconnected`, pushes end, and its tasks stop, so a server that
    /// keeps the socket open and silent holds nothing of this app's.
    fn lose(&self) {
        self.alive.store(false, Ordering::SeqCst);
        self.pending.lock().unwrap().clear();
        self.reader.abort();
        self.writer.abort();
    }
}

impl Drop for Link {
    /// A live connection closes politely: the writer sends what is queued
    /// and shuts its half. The reader stops either way, since a silent
    /// server may never close its half.
    fn drop(&mut self) {
        self.reader.abort();
        if !self.alive.load(Ordering::SeqCst) {
            self.writer.abort();
        }
    }
}

/// One connection to one server.
pub struct Conn {
    host: String,
    port: u16,
    fpr: [u8; 32],
    link: Link,
    /// The newest version this app offers when it connects.
    max: u16,
    /// The version agreed with the server.
    protocol: u16,
    /// Whether this TLS 1.3 connection negotiated a post-quantum key exchange
    /// (`X25519MLKEM768`).
    tls_pq: bool,
    pushes: mpsc::UnboundedReceiver<Push>,
    next_id: AtomicU32,
    keys: Mutex<Vec<KeyPair>>,
    limits: Limits,
}

/// Opens a connection and says hello. The caller bounds the whole of it.
async fn open(
    host: &str,
    port: u16,
    fpr: [u8; 32],
    version: u16,
) -> Result<(Link, mpsc::UnboundedReceiver<Push>, u16, bool), NetError> {
    let tcp = TcpStream::connect((host, port))
        .await
        .map_err(|e| NetError::Io(io_reason(&e)))?;
    let _ = tcp.set_nodelay(true);
    let heard = Arc::new(Heard::new());
    let tcp = Stamped {
        tcp,
        heard: heard.clone(),
    };
    let seen = Arc::new(Mutex::new(None));
    let cfg = rustls::ClientConfig::builder_with_provider(crate::tls_pq::crypto_provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| NetError::Tls(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned {
            pin: fpr,
            seen: seen.clone(),
        }))
        .with_no_client_auth();
    let name = ServerName::try_from("socketchat").expect("static name");
    let tls = match TlsConnector::from(Arc::new(cfg)).connect(name, tcp).await {
        Ok(s) => s,
        Err(e) => {
            return Err(match *seen.lock().unwrap() {
                Some(got) if got != fpr => NetError::CertMismatch { expected: fpr, got },
                _ => NetError::Tls(e.to_string()),
            })
        }
    };
    let tls_pq = tls
        .get_ref()
        .1
        .negotiated_key_exchange_group()
        .is_some_and(|g| crate::tls_pq::is_post_quantum(g.name()));
    let (mut rd, mut wr) = tokio::io::split(tls);

    let hello = to_frame(&ClientFrame::Hello { version })
        .map_err(|e| NetError::Unexpected(e.to_string()))?;
    write_frame(&mut wr, &hello)
        .await
        .map_err(|e| NetError::Io(io_reason(&e)))?;
    let mut dec = FrameDecoder::default();
    let mut buf = vec![0u8; 16 * 1024];
    let first = loop {
        if let Some(b) = dec
            .next_frame()
            .map_err(|e| NetError::Unexpected(e.to_string()))?
        {
            break from_body::<ServerFrame>(&b).map_err(|e| NetError::Unexpected(e.to_string()))?;
        }
        let n = rd
            .read(&mut buf)
            .await
            .map_err(|e| NetError::Io(io_reason(&e)))?;
        if n == 0 {
            return Err(NetError::Disconnected);
        }
        dec.push(&buf[..n]);
    };
    let agreed = match first {
        ServerFrame::HelloOk { version: v } if v == version => v,
        ServerFrame::HelloOk { version: v } => {
            return Err(NetError::Unexpected(format!(
                "the server answered with protocol {v} after Hello {version}"
            )))
        }
        ServerFrame::VersionMismatch { server } => return Err(NetError::Version(server)),
        ServerFrame::Busy(why) => return Err(NetError::Busy(why)),
        other => return Err(NetError::Unexpected(format!("{other:?}"))),
    };

    let (out, out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let writer = tokio::spawn(write_frames(out_rx, wr)).abort_handle();

    let pending: Pending = Default::default();
    let alive = Arc::new(AtomicBool::new(true));
    let (push_tx, push_rx) = mpsc::unbounded_channel();
    let (p2, a2) = (pending.clone(), alive.clone());
    let reader = tokio::spawn(async move {
        'read: loop {
            loop {
                match dec.next_frame() {
                    Ok(Some(b)) => match from_body::<ServerFrame>(&b) {
                        Ok(ServerFrame::Resp { id, body }) => {
                            if let Some(tx) = p2.lock().unwrap().remove(&id) {
                                let _ = tx.send(body);
                            }
                        }
                        Ok(ServerFrame::Push(p)) => {
                            let _ = push_tx.send(p);
                        }
                        _ => break 'read,
                    },
                    Ok(None) => break,
                    Err(_) => break 'read,
                }
            }
            match rd.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => dec.push(&buf[..n]),
            }
        }
        a2.store(false, Ordering::SeqCst);
        p2.lock().unwrap().clear();
        drop(push_tx);
    })
    .abort_handle();

    Ok((
        Link {
            out,
            pending,
            alive,
            heard,
            reader,
            writer,
        },
        push_rx,
        agreed,
        tls_pq,
    ))
}

/// Opens a connection at `max`; when the server only speaks an older
/// version this app also knows, opens once more at that version. All of
/// it, both tries included, ends within `limit`: a server that answers a
/// byte at a time cannot stretch it.
async fn open_upto(
    host: &str,
    port: u16,
    fpr: [u8; 32],
    max: u16,
    limit: Duration,
) -> Result<(Link, mpsc::UnboundedReceiver<Push>, u16, bool), NetError> {
    let tries = async {
        match open(host, port, fpr, max).await {
            Err(NetError::Version(server)) if (MIN_PROTOCOL_VERSION..max).contains(&server) => {
                open(host, port, fpr, server).await
            }
            other => other,
        }
    };
    tokio::time::timeout(limit, tries)
        .await
        .map_err(|_| NetError::Timeout)?
}

/// Writes one encoded frame and flushes it. When the socket is full, a TLS
/// stream keeps the last records of a write in its own buffer and sends
/// them only on the next write or a flush; a request with nothing after it
/// would never arrive whole.
async fn write_frame<W: AsyncWrite + Unpin>(wr: &mut W, bytes: &[u8]) -> std::io::Result<()> {
    wr.write_all(bytes).await?;
    wr.flush().await
}

/// Writes encoded frames from the queue until it closes or a write fails.
async fn write_frames<W: AsyncWrite + Unpin>(mut rx: mpsc::UnboundedReceiver<Vec<u8>>, mut wr: W) {
    while let Some(bytes) = rx.recv().await {
        if write_frame(&mut wr, &bytes).await.is_err() {
            break;
        }
    }
    let _ = wr.shutdown().await;
}

impl Conn {
    /// Connects with [`Limits::QUICK`].
    pub async fn connect(host: &str, port: u16, fpr: [u8; 32]) -> Result<Conn, NetError> {
        Self::connect_upto(host, port, fpr, PROTOCOL_VERSION).await
    }

    /// Connects offering protocol versions up to `max`, with
    /// [`Limits::QUICK`].
    pub async fn connect_upto(
        host: &str,
        port: u16,
        fpr: [u8; 32],
        max: u16,
    ) -> Result<Conn, NetError> {
        Self::connect_with(host, port, fpr, max, Limits::QUICK).await
    }

    /// Connects offering protocol versions up to `max`, within `limits`.
    pub async fn connect_with(
        host: &str,
        port: u16,
        fpr: [u8; 32],
        max: u16,
        limits: Limits,
    ) -> Result<Conn, NetError> {
        let (link, pushes, protocol, tls_pq) = open_upto(host, port, fpr, max, limits.open).await?;
        Ok(Conn {
            host: host.to_string(),
            port,
            fpr,
            link,
            max,
            protocol,
            tls_pq,
            pushes,
            next_id: AtomicU32::new(1),
            keys: Mutex::new(vec![]),
            limits,
        })
    }

    /// Whether this connection's TLS 1.3 handshake negotiated post-quantum
    /// hybrid key exchange (`X25519MLKEM768`).
    pub fn tls_post_quantum(&self) -> bool {
        self.tls_pq
    }

    /// The limits this connection keeps to.
    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// Changes how long this connection's requests wait in silence. The
    /// opening limit is used by [`Conn::reconnect`].
    pub fn set_limits(&mut self, limits: Limits) {
        self.limits = limits;
    }

    /// The protocol version agreed with the server.
    pub fn protocol(&self) -> u16 {
        self.protocol
    }

    pub fn is_alive(&self) -> bool {
        self.link.alive.load(Ordering::SeqCst)
    }

    /// Sends a request and waits for its reply.
    pub async fn request(&self, body: Request) -> Result<Response, NetError> {
        if !self.is_alive() {
            return Err(NetError::Disconnected);
        }
        if body.min_version() > self.protocol {
            return Err(NetError::Unsupported {
                needs: body.min_version(),
                server: self.protocol,
            });
        }
        let quiet = self.limits.quiet.filter(|_| !file_transfer(&body));
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        // Encoded here, so a request too large to encode is refused before
        // anything goes out, and its size sets its wait.
        let frame = to_frame(&ClientFrame::Req { id, body })
            .map_err(|e| NetError::Unexpected(e.to_string()))?;
        let size = frame.len() as u64;
        let (tx, mut rx) = oneshot::channel();
        self.link.pending.lock().unwrap().insert(id, tx);
        let sent = Instant::now();
        if self.link.out.send(frame).is_err() {
            self.link.pending.lock().unwrap().remove(&id);
            return Err(NetError::Disconnected);
        }
        let answer = match quiet {
            None => tokio::time::timeout(REQUEST_TIMEOUT, rx).await.ok(),
            Some(quiet) => {
                // The server has the request once it could have crossed a
                // slow uplink; from then on, any byte from it shows the
                // connection is alive.
                let arrived = sent + Duration::from_millis(size * 1000 / SLOW_UPLINK);
                let cap = sent + REQUEST_TIMEOUT.max(arrived - sent + quiet);
                loop {
                    let due = (self.link.heard.last().max(arrived) + quiet).min(cap);
                    match tokio::time::timeout_at(due.into(), &mut rx).await {
                        Ok(r) => break Some(r),
                        Err(_) => {
                            let now = Instant::now();
                            if now < cap && self.link.heard.last().max(arrived) + quiet > now {
                                continue;
                            }
                            // Silent too long: the connection is lost, for
                            // every request on it and for the next sync.
                            self.link.lose();
                            break None;
                        }
                    }
                }
            }
        };
        match answer {
            None => {
                self.link.pending.lock().unwrap().remove(&id);
                Err(NetError::Timeout)
            }
            Some(Err(_)) => Err(NetError::Disconnected),
            // The server's own words reach people's screens: no escape codes.
            Some(Ok(Response::Error(e))) => Err(NetError::Server(crate::sanitize::clean_text(&e))),
            Some(Ok(Response::Refused(why))) => {
                Ok(Response::Refused(crate::sanitize::clean_text(&why)))
            }
            Some(Ok(Response::SlowDown { retry_after_ms })) => {
                Err(NetError::SlowDown { retry_after_ms })
            }
            Some(Ok(r)) => Ok(r),
        }
    }

    /// Sends a request whose only good reply is `Ok`.
    pub async fn request_ok(&self, body: Request) -> Result<(), NetError> {
        match self.request(body).await? {
            Response::Ok => Ok(()),
            Response::Refused(why) => Err(NetError::Refused(why)),
            other => Err(NetError::Unexpected(format!("{other:?}"))),
        }
    }

    async fn signed_challenge(
        &self,
        key: &KeyPair,
    ) -> Result<socketchat_proto::msg::Sig, NetError> {
        let Response::Challenge(c) = self.request(Request::Challenge).await? else {
            return Err(NetError::Unexpected("no challenge".into()));
        };
        Ok(key.sign(CTX_AUTH, &[c.as_slice(), &key.public().0].concat()))
    }

    fn remember(&self, key: &KeyPair) {
        let mut keys = self.keys.lock().unwrap();
        if !keys.iter().any(|k| k.public() == key.public()) {
            keys.push(key.clone());
        }
    }

    /// Signs in with a key the server already knows.
    pub async fn prove(&self, key: &KeyPair) -> Result<(), NetError> {
        let sig = self.signed_challenge(key).await?;
        self.request_ok(Request::Prove {
            key: key.public(),
            sig,
        })
        .await?;
        self.remember(key);
        Ok(())
    }

    /// Registers a server account key with an invite token.
    pub async fn register_account(&self, token: Token, key: &KeyPair) -> Result<(), NetError> {
        let sig = self.signed_challenge(key).await?;
        self.request_ok(Request::RegisterAccount {
            token,
            key: key.public(),
            sig,
        })
        .await?;
        self.remember(key);
        Ok(())
    }

    /// Registers a group key's mailbox: under a group invite, or (with
    /// `None`) for a group this connection's account is about to create.
    pub async fn register_mailbox(
        &self,
        token: Option<Token>,
        key: &KeyPair,
    ) -> Result<(), NetError> {
        let sig = self.signed_challenge(key).await?;
        self.request_ok(Request::RegisterMailbox {
            token,
            key: key.public(),
            sig,
        })
        .await?;
        self.remember(key);
        Ok(())
    }

    /// Keys this connection has signed in with.
    pub fn proven(&self) -> Vec<Key> {
        self.keys
            .lock()
            .unwrap()
            .iter()
            .map(|k| k.public())
            .collect()
    }

    /// Forgets a key, for example after leaving its group.
    pub fn forget(&self, key: &Key) {
        self.keys.lock().unwrap().retain(|k| &k.public() != key);
    }

    /// Marks the connection dropped without closing it.
    #[cfg(feature = "test-hooks")]
    pub fn test_mark_dead(&self) {
        self.link.alive.store(false, Ordering::SeqCst);
    }

    /// How many pushes have arrived and wait to be read.
    #[cfg(feature = "test-hooks")]
    pub fn test_pushes_waiting(&self) -> usize {
        self.pushes.len()
    }

    /// A push that already arrived, without waiting.
    pub fn try_push(&mut self) -> Option<Push> {
        self.pushes.try_recv().ok()
    }

    /// Polls for the next push; `Ready(None)` means the connection dropped.
    pub fn poll_push(&mut self, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<Push>> {
        self.pushes.poll_recv(cx)
    }

    /// The next push from the server. `None` means the connection dropped.
    pub async fn next_push(&mut self) -> Option<Push> {
        self.pushes.recv().await
    }

    /// Opens a fresh connection to the same server and signs in again with
    /// every key used before.
    pub async fn reconnect(&mut self) -> Result<(), NetError> {
        let (link, pushes, protocol, tls_pq) =
            open_upto(&self.host, self.port, self.fpr, self.max, self.limits.open).await?;
        self.protocol = protocol;
        self.tls_pq = tls_pq;
        self.link = link;
        self.pushes = pushes;
        let keys: Vec<KeyPair> = self.keys.lock().unwrap().clone();
        for k in &keys {
            self.prove(k).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A writer that keeps bytes until flushed, as TLS does when the socket
    /// is full, still delivers a lone request: the writer flushes each one.
    #[tokio::test]
    async fn each_frame_is_flushed() {
        let (near, mut far) = tokio::io::duplex(64 * 1024);
        let (tx, rx) = mpsc::unbounded_channel();
        let w = tokio::spawn(write_frames(rx, tokio::io::BufWriter::new(near)));
        let f = ClientFrame::Req {
            id: 1,
            body: Request::Challenge,
        };
        let bytes = to_frame(&f).unwrap();
        tx.send(bytes.clone()).unwrap();
        let mut got = vec![0u8; bytes.len()];
        tokio::time::timeout(Duration::from_secs(2), far.read_exact(&mut got))
            .await
            .expect("the request stayed in the writer's buffer")
            .unwrap();
        assert_eq!(got, bytes);
        drop(tx);
        w.await.unwrap();
    }

    /// The Hello goes out whole on its own, with nothing written after it.
    #[tokio::test]
    async fn hello_is_flushed() {
        let (near, mut far) = tokio::io::duplex(64 * 1024);
        let mut wr = tokio::io::BufWriter::new(near);
        let hello = to_frame(&ClientFrame::Hello {
            version: PROTOCOL_VERSION,
        })
        .unwrap();
        write_frame(&mut wr, &hello).await.unwrap();
        let mut got = vec![0u8; hello.len()];
        tokio::time::timeout(Duration::from_secs(2), far.read_exact(&mut got))
            .await
            .expect("the Hello stayed in the writer's buffer")
            .unwrap();
        assert_eq!(got, hello);
    }
}

/// Why a connection failed, in the same plain words on every system: a
/// refused connection reads "connection refused" on Windows too. Other
/// reasons keep the system's text without its error number or full stop.
pub(crate) fn io_reason(e: &std::io::Error) -> String {
    use std::io::ErrorKind;
    let plain = match e.kind() {
        ErrorKind::ConnectionRefused => Some("connection refused"),
        ErrorKind::ConnectionReset => Some("the connection was reset"),
        ErrorKind::ConnectionAborted => Some("the connection was closed"),
        ErrorKind::TimedOut => Some("it took too long to answer"),
        ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable => {
            Some("that address can't be reached from this network")
        }
        _ => None,
    };
    if let Some(p) = plain {
        return p.to_string();
    }
    let text = e.to_string();
    let mut s = match text.rfind(" (os error ") {
        Some(i) if text.ends_with(')') => &text[..i],
        _ => text.as_str(),
    };
    s = s.trim_end().trim_end_matches('.');
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_lowercase().chain(c).collect(),
        None => "no reason given".into(),
    }
}

#[cfg(test)]
mod reason_tests {
    use super::io_reason;
    use std::io::{Error, ErrorKind};

    /// Each system words a refused connection its own way; people see the
    /// same plain reason everywhere.
    #[test]
    fn a_refused_connection_reads_the_same_on_every_system() {
        for text in [
            "Connection refused (os error 61)",
            "Connection refused (os error 111)",
            "No connection could be made because the target machine actively refused it. (os error 10061)",
        ] {
            let e = Error::new(ErrorKind::ConnectionRefused, text);
            assert_eq!(io_reason(&e), "connection refused", "{text}");
        }
    }

    /// A reason with no plain wording keeps the system's text, without the
    /// error number or a closing full stop.
    #[test]
    fn other_reasons_lose_the_error_number_and_full_stop() {
        let e = Error::other("Something odd happened. (os error 99)");
        assert_eq!(io_reason(&e), "something odd happened");
    }
}
