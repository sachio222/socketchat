//! Telling an owner whose inbox is closed that a customer wrote: who is
//! told, how often, and what leaves the server.

mod common;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use common::{World, SHOP};
use futures_util::{SinkExt as _, StreamExt as _};
use ring::signature::{UnparsedPublicKey, ECDSA_P256_SHA256_FIXED};
use socketchat_web::customer::Customer;
use socketchat_web::device::Device;
use socketchat_web::session::Out;
use socketchat_web_server::alerts::{Address, Alert, Alerts, Outcome, Post};
use socketchat_web_server::hub::{Hub, Limits};
use socketchat_web_server::limits::Rate;
use socketchat_web_server::serve::{Config, Files, Server};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

const PHONE: &str = "https://web.push.apple.com/QGuQyavXutnMH-phone";
const LAPTOP: &str = "https://fcm.googleapis.com/fcm/send/laptop:APA91b";

/// A shop whose first device asked for alerts at `LAPTOP`.
fn shop() -> World {
    let mut w = World::shop();
    w.d(0).alert_at(Some(LAPTOP.into()));
    w.run();
    w
}

fn told(w: &mut World) -> Vec<String> {
    std::mem::take(&mut w.alerts)
        .into_iter()
        .map(|a| a.to.url())
        .collect()
}

// ---- Who is told, and how often ----

#[test]
fn a_customers_message_alerts_the_devices_that_asked() {
    let mut w = shop();
    let phone = w.second();
    let quiet = w.second();
    assert!(!w.device(quiet).info().alerts);
    w.d(phone).alert_at(Some(PHONE.into()));
    w.run();
    assert!(w.device(phone).info().alerts);
    let c = w.customer();
    assert!(told(&mut w).is_empty(), "opening the window says nothing");
    w.say(c, "hi");
    let mut to = told(&mut w);
    to.sort();
    assert_eq!(to, [LAPTOP, PHONE]);
}

#[test]
fn one_chat_alerts_once_until_the_owner_opens_it() {
    let mut w = shop();
    let c = w.customer();
    w.say(c, "hi");
    w.say(c, "are you there?");
    w.say(c, "hello?");
    assert_eq!(told(&mut w).len(), 1);
    let room = w.room(0);
    w.d(0).viewing(Some(room));
    w.run();
    w.d(0).viewing(None);
    w.run();
    w.say(c, "one more thing");
    w.say(c, "and another");
    assert_eq!(told(&mut w).len(), 1);
}

#[test]
fn an_open_inbox_that_shows_another_page_is_no_reason_to_stay_quiet() {
    let mut w = shop();
    let c = w.customer();
    w.say(c, "hi");
    // The inbox saved it at once, but nobody has looked.
    assert_eq!(w.device(0).chats().len(), 1);
    w.pass(60);
    w.say(c, "still there?");
    assert_eq!(told(&mut w).len(), 1);
}

#[test]
fn the_chat_on_screen_alerts_nobody_and_another_one_does() {
    let mut w = shop();
    let a = w.customer();
    w.say(a, "hi");
    let room = w.room(0);
    w.d(0).viewing(Some(room));
    w.run();
    told(&mut w);
    w.say(a, "you there?");
    assert!(told(&mut w).is_empty());
    let b = w.customer();
    w.say(b, "me too");
    assert_eq!(told(&mut w).len(), 1);
}

#[test]
fn a_closed_inbox_shows_nothing_and_a_new_connection_says_what_is_on_screen() {
    let mut w = shop();
    let c = w.customer();
    w.say(c, "hi");
    let room = w.room(0);
    w.d(0).viewing(Some(room));
    w.run();
    told(&mut w);
    w.cut(0);
    w.say(c, "gone?");
    assert_eq!(told(&mut w).len(), 1);
    // The page is still open, and the connection came back.
    w.connect(0);
    w.say(c, "back?");
    w.say(c, "good");
    assert!(told(&mut w).is_empty());
}

#[test]
fn a_website_has_a_limit_on_alerts_and_the_chats_still_wait() {
    let mut w = World::with(Limits {
        alerts: Rate::new(2, 2, 3600),
        ..Limits::default()
    });
    w.owner();
    w.d(0).alert_at(Some(LAPTOP.into()));
    w.run();
    for _ in 0..4 {
        let c = w.customer();
        w.say(c, "hi");
    }
    assert_eq!(told(&mut w).len(), 2);
    assert_eq!(w.device(0).chats().len(), 4);
    // One that found the limit alerts later, when the customer writes again.
    w.pass(1900);
    w.say(4, "anyone?");
    assert_eq!(told(&mut w).len(), 1);
}

#[test]
fn a_repeated_or_refused_message_alerts_nobody() {
    let mut w = shop();
    let c = w.customer();
    w.say(c, "hi");
    let room = w.room(0);
    w.d(0).viewing(Some(room));
    w.run();
    w.d(0).viewing(None);
    w.run();
    told(&mut w);
    w.deaf = Some(c);
    w.say(c, "again");
    w.deaf = None;
    assert_eq!(told(&mut w).len(), 1);
    w.d(0).viewing(Some(room));
    w.run();
    w.d(0).viewing(None);
    w.run();
    // It never heard the answer, so it sends the same message again.
    w.cut(c);
    w.connect(c);
    assert!(told(&mut w).is_empty());
}

// ---- Addresses ----

#[test]
fn a_removed_device_gets_no_alerts() {
    let mut w = shop();
    let phone = w.second();
    w.d(phone).alert_at(Some(PHONE.into()));
    w.run();
    let (k, now) = (w.device(phone).key(), w.now);
    w.d(0).remove(&k, now);
    w.run();
    let left: i64 = (w.hub.db())
        .query_row("SELECT count(*) FROM alerts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 1);
    let c = w.customer();
    w.say(c, "hi");
    assert_eq!(told(&mut w), [LAPTOP]);
}

#[test]
fn alerts_can_be_turned_off() {
    let mut w = shop();
    w.d(0).alert_at(None);
    w.run();
    assert!(!w.device(0).info().alerts);
    let c = w.customer();
    w.say(c, "hi");
    assert!(told(&mut w).is_empty());
}

#[test]
fn a_dead_address_is_removed_unless_the_device_has_a_new_one() {
    let mut w = shop();
    let c = w.customer();
    w.say(c, "hi");
    let a = w.alerts.pop().unwrap();
    assert!(w.hub.still_wants(&a));
    w.d(0).alert_at(Some(PHONE.into()));
    w.run();
    assert!(!w.hub.still_wants(&a));
    let out = w.hub.address_died(&a);
    w.deliver(out);
    assert!(w.device(0).info().alerts, "the new address stays");
    let b = Alert {
        to: Address::read(PHONE).unwrap(),
        ..a
    };
    let out = w.hub.address_died(&b);
    w.deliver(out);
    assert!(!w.device(0).info().alerts, "the inbox hears that it is off");
}

#[test]
fn only_known_push_companies_are_called() {
    for good in [
        LAPTOP,
        PHONE,
        "https://updates.push.services.mozilla.com/wpush/v2/gAAAA",
        "https://wns2-par02p.notify.windows.com/w/?token=BQYAAA%3d%3d",
        "https://jmt17.google.com/fcm/send/abc",
    ] {
        assert_eq!(Address::read(good).map(|a| a.url()).as_deref(), Some(good));
    }
    for bad in [
        "http://fcm.googleapis.com/fcm/send/x",
        "https://127.0.0.1/x",
        "https://169.254.169.254/latest/meta-data",
        "https://localhost/x",
        "https://fcm.googleapis.com.evil.example/x",
        "https://evil.example/https://fcm.googleapis.com/x",
        "https://evilfcm.googleapis.com/x",
        "https://fcm.googleapis.com@evil.example/x",
        "https://evil.example#fcm.googleapis.com/x",
        "https://evil.example?fcm.googleapis.com/x",
        "https://evil.example\\.notify.windows.com/x",
        "https://fcm.googleapis.com:8443/x",
        "https://fcm.googleapis.com",
        "https://.notify.windows.com/x",
        "https://notify.windows.com/x",
        "https://www.googleapis.com/x",
        "https://fcm.googleapis.com/x y",
        "https://fcm.googleapis.com/x\r\nHost: evil",
        "https://fcm.googleapis.com/\u{e9}",
        "ftp://fcm.googleapis.com/x",
        "",
    ] {
        assert!(Address::read(bad).is_none(), "{bad:?} was taken");
    }
    let long = format!("https://fcm.googleapis.com/{}", "a".repeat(3000));
    assert!(Address::read(&long).is_none());

    let mut w = shop();
    w.d(0).alert_at(Some("https://127.0.0.1/x".into()));
    w.run();
    let kept: String = (w.hub.db())
        .query_row("SELECT address FROM alerts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, LAPTOP);
}

#[test]
fn a_shops_page_cannot_ask_for_alerts() {
    use socketchat_web::wire::{decode, encode, Ask, Refusal, ToBrowser, ToServer};
    let mut w = shop();
    let c = w.customer();
    for ask in [Ask::Alert(Some(PHONE.into())), Ask::Viewing(None)] {
        let m = encode(&ToServer { id: 9000, ask });
        let out = w.hub.receive(w.tabs[c].sid.unwrap(), &m, w.now);
        let common_frame = match &out[0] {
            socketchat_web_server::hub::Deliver::Frame(_, b) => decode::<ToBrowser>(b).unwrap(),
            other => panic!("{other:?}"),
        };
        assert!(matches!(
            common_frame,
            ToBrowser::Answer {
                answer: Err(Refusal::NotAllowed(_)),
                ..
            }
        ));
    }
}

// ---- The key ----

#[test]
fn the_key_is_made_once_and_only_this_account_reads_it() {
    let d = tempfile::tempdir().unwrap();
    let first = Alerts::open(d.path(), HOME).unwrap().public().to_vec();
    assert_eq!(first.len(), 65);
    let f = d.path().join("alerts.key");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = || std::fs::metadata(&f).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(), 0o600);
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(Alerts::open(d.path(), HOME).unwrap().public(), first);
        assert_eq!(mode(), 0o600);
    }
    std::fs::write(&f, "damaged").unwrap();
    // A new key in its place would silence every device without a word.
    assert!(Alerts::open(d.path(), HOME).is_err());
    assert_eq!(std::fs::read(&f).unwrap(), b"damaged");
}

// ---- What leaves the server ----

/// A push company on this computer. It answers each call with the next of
/// `answers`, or says nothing at all when there is none.
struct Company {
    at: SocketAddr,
    root: rustls::pki_types::CertificateDer<'static>,
    heard: Arc<Mutex<Vec<String>>>,
}

async fn company(name: &str, answers: Vec<&'static str>) -> Company {
    let cert = rcgen::generate_simple_self_signed([name.to_string()]).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der()).unwrap();
    let root = cert.cert.der().clone();
    let cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![root.clone()], key)
    .unwrap();
    let tls = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let h = heard.clone();
    tokio::spawn(async move {
        let mut n = 0;
        while let Ok((s, _)) = l.accept().await {
            let answer = answers.get(n).copied();
            n += 1;
            let (tls, h) = (tls.clone(), h.clone());
            tokio::spawn(async move {
                let Ok(mut s) = tls.accept(s).await else {
                    return;
                };
                let mut got = Vec::new();
                let mut b = [0u8; 2048];
                while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b).await {
                        Ok(n) if n > 0 => got.extend_from_slice(&b[..n]),
                        _ => return,
                    }
                }
                h.lock().unwrap().push(String::from_utf8(got).unwrap());
                match answer {
                    Some(a) => {
                        let r = format!("HTTP/1.1 {a}\r\nContent-Length: 0\r\n\r\n");
                        let _ = s.write_all(r.as_bytes()).await;
                        let _ = s.shutdown().await;
                    }
                    None => std::future::pending().await,
                }
            });
        }
    });
    Company { at, root, heard }
}

impl Company {
    fn calls(&self) -> Vec<String> {
        self.heard.lock().unwrap().clone()
    }
    /// The real sender, except that every call goes to this computer and
    /// the waits are short.
    fn alerts(&self) -> Alerts {
        let d = tempfile::tempdir().unwrap();
        Alerts::open(d.path(), HOME).unwrap().stand_in(
            self.at,
            self.root.clone(),
            Duration::from_millis(300),
        )
    }
}

fn header<'a>(r: &'a str, name: &str) -> Option<&'a str> {
    r.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

#[test]
fn a_server_tried_out_at_home_names_the_project_because_the_rules_ask_for_https() {
    let d = tempfile::tempdir().unwrap();
    let named = |home| Alerts::open(d.path(), home).unwrap().contact().to_string();
    assert_eq!(named(HOME), HOME);
    assert_eq!(named("http://127.0.0.1:8780"), "https://socketchat.org");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_alert_is_empty_and_signed_and_names_no_person() {
    let c = company("fcm.googleapis.com", vec!["201 Created"]).await;
    let a = c.alerts();
    let to = Address::read(LAPTOP).unwrap();
    assert_eq!(a.deliver(&to, || true).await, Outcome::Sent);
    let calls = c.calls();
    let r = &calls[0];
    assert!(r.starts_with("POST /fcm/send/laptop:APA91b HTTP/1.1\r\n"));
    assert!(r.ends_with("\r\n\r\n"), "an alert has no body");
    assert_eq!(header(r, "host"), Some("fcm.googleapis.com"));
    assert_eq!(header(r, "content-length"), Some("0"));
    assert!(header(r, "ttl").unwrap().parse::<u32>().unwrap() > 0);
    let auth = header(r, "authorization").unwrap();
    let (t, k) = auth
        .strip_prefix("vapid t=")
        .unwrap()
        .split_once(", k=")
        .unwrap();
    assert_eq!(URL_SAFE_NO_PAD.decode(k).unwrap(), a.public());
    let (signed, sig) = t.rsplit_once('.').unwrap();
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, a.public())
        .verify(signed.as_bytes(), &URL_SAFE_NO_PAD.decode(sig).unwrap())
        .unwrap();
    let claims = URL_SAFE_NO_PAD
        .decode(signed.split_once('.').unwrap().1)
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&claims).unwrap();
    assert_eq!(v["aud"], "https://fcm.googleapis.com");
    // Whoever runs this server answers for its alerts.
    assert_eq!(v["sub"], HOME);
    let left = v["exp"].as_u64().unwrap() - socketchat_core::now_unix();
    assert!((3600..=86_400).contains(&left), "{left}");
    assert_eq!(v.as_object().unwrap().len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn three_tries_and_then_it_is_dropped() {
    let to = Address::read(LAPTOP).unwrap();
    let busy = "503 Service Unavailable";
    let c = company("fcm.googleapis.com", vec![busy, "429 Slow", "201 Created"]).await;
    assert_eq!(c.alerts().deliver(&to, || true).await, Outcome::Sent);
    assert_eq!(c.calls().len(), 3);
    let c = company("fcm.googleapis.com", vec![busy; 9]).await;
    assert_eq!(c.alerts().deliver(&to, || true).await, Outcome::Dropped);
    assert_eq!(c.calls().len(), 3);
    // One that takes the call and then says nothing.
    let c = company("fcm.googleapis.com", vec![]).await;
    let t = Instant::now();
    assert_eq!(c.alerts().deliver(&to, || true).await, Outcome::Dropped);
    assert_eq!(c.calls().len(), 3);
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_or_a_refusal_ends_it() {
    let to = Address::read(LAPTOP).unwrap();
    for (answer, want) in [
        (
            "302 Found\r\nLocation: https://127.0.0.1/x",
            Outcome::Dropped,
        ),
        ("400 Bad Request", Outcome::Dropped),
        ("403 Forbidden", Outcome::Dropped),
    ] {
        let c = company("fcm.googleapis.com", vec![answer; 3]).await;
        assert_eq!(c.alerts().deliver(&to, || true).await, want, "{answer}");
        assert_eq!(c.calls().len(), 1, "{answer}");
    }
}

/// Google says "gone" about an address it gave out seconds ago, and takes
/// it a little later.
#[tokio::test(flavor = "multi_thread")]
async fn an_address_is_dead_only_when_the_last_try_says_so_too() {
    let to = Address::read(LAPTOP).unwrap();
    for gone in ["404 Not Found", "410 Gone"] {
        let c = company("fcm.googleapis.com", vec![gone, gone, "201 Created"]).await;
        assert_eq!(c.alerts().deliver(&to, || true).await, Outcome::Sent);
        let c = company("fcm.googleapis.com", vec![gone; 4]).await;
        assert_eq!(c.alerts().deliver(&to, || true).await, Outcome::Died);
        assert_eq!(c.calls().len(), 3);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_said_to_a_server_with_another_name_or_after_a_removal() {
    let to = Address::read(LAPTOP).unwrap();
    let c = company("evil.example", vec!["201 Created"; 3]).await;
    assert_eq!(c.alerts().deliver(&to, || true).await, Outcome::Dropped);
    assert!(c.calls().is_empty());
    let c = company("fcm.googleapis.com", vec!["201 Created"; 3]).await;
    assert_eq!(c.alerts().deliver(&to, || false).await, Outcome::Dropped);
    assert!(c.calls().is_empty());
}

// ---- All of it together ----

/// One browser's code over a real connection to the real server.
struct Live<E> {
    engine: E,
    ws: WebSocketStream<TcpStream>,
}

trait Engine {
    fn out(&mut self) -> Out;
    fn hear(&mut self, b: &[u8]);
}
impl Engine for Device {
    fn out(&mut self) -> Out {
        self.take()
    }
    fn hear(&mut self, b: &[u8]) {
        assert!(self.receive(b, socketchat_core::now_unix()));
    }
}
impl Engine for Customer {
    fn out(&mut self) -> Out {
        self.take()
    }
    fn hear(&mut self, b: &[u8]) {
        assert!(self.receive(b, socketchat_core::now_unix()));
    }
}

impl<E: Engine> Live<E> {
    async fn new(engine: E, at: SocketAddr, site: &[u8; 32], origin: &str) -> Live<E> {
        let mut s = TcpStream::connect(at).await.unwrap();
        let site = URL_SAFE_NO_PAD.encode(site);
        let up = format!(
            "GET /chat/1/ws?site={site} HTTP/1.1\r\nHost: x\r\nOrigin: {origin}\r\n\
             Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
        );
        s.write_all(up.as_bytes()).await.unwrap();
        let mut got = Vec::new();
        while !got.ends_with(b"\r\n\r\n") {
            got.push(s.read_u8().await.unwrap());
        }
        assert!(got.starts_with(b"HTTP/1.1 101"));
        let ws = WebSocketStream::from_raw_socket(s, Role::Client, None).await;
        Live { engine, ws }
    }

    /// Talks to the server until `done`, or for five seconds.
    async fn until(&mut self, what: &str, done: impl Fn(&E) -> bool) {
        let end = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            for f in self.engine.out().frames {
                self.ws.send(Message::binary(f)).await.unwrap();
            }
            if done(&self.engine) {
                return;
            }
            let m = tokio::time::timeout_at(end, self.ws.next()).await;
            match m {
                Ok(Some(Ok(Message::Binary(b)))) => self.engine.hear(&b),
                Ok(Some(Ok(_))) => {}
                other => panic!("waited for {what}: {other:?}"),
            }
        }
    }
}

const HOME: &str = "https://chat.marlowe.example";

async fn live(alerts: Alerts) -> (SocketAddr, [u8; 16]) {
    let mut hub = Hub::open(None, Limits::default()).unwrap();
    let code = hub.new_code().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    let cfg = Config {
        public: HOME.into(),
        proxied: false,
    };
    tokio::spawn(Server::new(hub, cfg, Files::none(), Some(alerts)).run(l));
    (at, code)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_silent_push_company_never_delays_a_message() {
    let c = company("fcm.googleapis.com", vec![]).await;
    let (at, code) = live(c.alerts()).await;
    let d = Device::make_site(code);
    let site = d.site().0;
    let mut owner = Live::new(d, at, &site, HOME).await;
    let ready = |d: &Device| *d.phase() == socketchat_web::device::Phase::Ready;
    owner.until("the inbox", ready).await;
    // The first device needs the key too, right after it made the site.
    owner
        .until("the key", |d| d.info().alert_key.len() == 65)
        .await;
    owner.engine.alert_at(Some(LAPTOP.into()));
    owner.until("alerts", |d| d.info().alerts).await;

    let shop = format!("https://{SHOP}");
    let cust = Customer::new(*owner.engine.site(), "/rings");
    let mut cust = Live::new(cust, at, &site, &shop).await;
    for n in 1..=5usize {
        let t = Instant::now();
        assert!(cust
            .engine
            .say(&format!("message {n}"), socketchat_core::now_unix()));
        let sent = |c: &Customer| {
            let l = c.lines();
            l.len() == n && l.iter().all(|l| l.mark == socketchat_web::chat::Mark::Sent)
        };
        cust.until("the answer", sent).await;
        // The company takes 300 ms to time out. No message waits for that.
        assert!(
            t.elapsed() < Duration::from_millis(250),
            "{:?}",
            t.elapsed()
        );
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(c.calls().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_address_is_forgotten_and_the_inbox_hears_it() {
    let c = company("fcm.googleapis.com", vec!["410 Gone"; 3]).await;
    let (at, code) = live(c.alerts()).await;
    let d = Device::make_site(code);
    let site = d.site().0;
    let mut owner = Live::new(d, at, &site, HOME).await;
    let ready = |d: &Device| *d.phase() == socketchat_web::device::Phase::Ready;
    owner.until("the inbox", ready).await;
    owner.engine.alert_at(Some(LAPTOP.into()));
    owner.until("alerts", |d| d.info().alerts).await;
    let shop = format!("https://{SHOP}");
    let cust = Customer::new(*owner.engine.site(), "/rings");
    let mut cust = Live::new(cust, at, &site, &shop).await;
    assert!(cust.engine.say("hi", socketchat_core::now_unix()));
    cust.until("the answer", |c| {
        c.lines()
            .iter()
            .any(|l| l.mark == socketchat_web::chat::Mark::Sent)
    })
    .await;
    owner.until("alerts to go off", |d| !d.info().alerts).await;
    assert_eq!(c.calls().len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_flood_of_alerts_is_bounded_and_never_waits() {
    let c = company("fcm.googleapis.com", vec![]).await;
    let post = Post::start(Arc::new(c.alerts()), |_| true, |_, _| {});
    let w = World::shop();
    let a = Alert {
        site: w.site(),
        device: w.device(0).key(),
        to: Address::read(LAPTOP).unwrap(),
    };
    let t = Instant::now();
    let taken = (0..20_000).filter(|_| post.send(a.clone())).count();
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    assert!(taken < 5_000, "{taken} were held in memory");
}
