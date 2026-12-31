//! Tells an owner's phone or computer that a customer wrote, through the
//! push company of its browser. An alert is empty: the company learns that
//! something happened, and nothing else.
//!
//! The address comes from a browser, so this calls only the push companies
//! named here, over HTTPS, and follows no redirect. It runs apart from the
//! chats, so a slow company delays no message.

use std::io::Write as _;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair as _, ECDSA_P256_SHA256_FIXED_SIGNING};
use rustls::pki_types::{CertificateDer, ServerName};
use socketchat_web::Key;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, Semaphore};
use tokio::time::{sleep, timeout};

/// Seconds a company keeps an alert for a device that is switched off.
const KEPT: u32 = 24 * 3600;
const LONGEST_ADDRESS: usize = 2048;
/// Alerts waiting, and calls open at once. Past this new ones are dropped:
/// the chat still waits in the inbox.
const WAITING: usize = 1024;
const CALLS: usize = 256;

/// Google, Mozilla and Apple.
const HOSTS: [&str; 4] = [
    "fcm.googleapis.com",
    "jmt17.google.com",
    "updates.push.services.mozilla.com",
    "web.push.apple.com",
];
/// Apple and Microsoft give each region a name of its own under these.
const UNDER: [&str; 2] = [".push.apple.com", ".notify.windows.com"];

/// Where one browser gets its alerts, at a known push company.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    host: String,
    path: String,
}

impl Address {
    pub fn read(url: &str) -> Option<Address> {
        if url.len() > LONGEST_ADDRESS {
            return None;
        }
        let rest = url.strip_prefix("https://")?;
        let (host, path) = rest.split_at(rest.find('/')?);
        // No port, no user name, nothing that a name cannot hold.
        let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-.".contains(&b);
        let known = HOSTS.contains(&host)
            || UNDER.iter().any(|u| {
                host.strip_suffix(u)
                    .is_some_and(|l| !l.is_empty() && !l.starts_with('.') && !l.contains(".."))
            });
        let clean = path.bytes().all(|b| b.is_ascii_graphic() && b != b'#');
        (host.bytes().all(plain) && known && clean).then(|| Address {
            host: host.into(),
            path: path.into(),
        })
    }

    pub fn url(&self) -> String {
        format!("https://{}{}", self.host, self.path)
    }
}

/// One device to tell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    pub site: Key,
    pub device: Key,
    pub to: Address,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Sent,
    /// The company says that nobody is at this address any more.
    Died,
    Dropped,
}

enum Call {
    Sent,
    Died,
    /// Trying again would not change this answer.
    Refused(String),
    Again(String),
}

pub struct Alerts {
    key: EcdsaKeyPair,
    /// Where a push company finds whoever runs this server.
    contact: String,
    tls: Arc<rustls::ClientConfig>,
    /// Where tests send every call.
    dial: Option<SocketAddr>,
    limit: Duration,
    waits: [Duration; 2],
}

impl Alerts {
    /// Uses the key in `dir`, or makes one on the first start. A browser
    /// ties its address to this key, so a lost key means that every device
    /// has to turn its alerts on again. `home` is this server's own address.
    pub fn open(dir: &Path, home: &str) -> Result<Alerts, String> {
        let file = dir.join("alerts.key");
        let at = |e: std::io::Error| format!("{}: {e}", file.display());
        let made = match std::fs::read(&file) {
            Ok(b) => {
                own(&file).map_err(at)?;
                b
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let k = EcdsaKeyPair::generate_pkcs8(
                    &ECDSA_P256_SHA256_FIXED_SIGNING,
                    &SystemRandom::new(),
                )
                .map_err(|_| "could not make a key for alerts")?;
                let mut o = std::fs::OpenOptions::new();
                o.write(true).create_new(true);
                #[cfg(unix)]
                std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
                let mut f = o.open(&file).map_err(at)?;
                f.write_all(k.as_ref())
                    .and_then(|()| f.sync_all())
                    .map_err(at)?;
                k.as_ref().to_vec()
            }
            Err(e) => return Err(at(e)),
        };
        let key = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            &made,
            &SystemRandom::new(),
        )
        .map_err(|_| {
            format!(
                "{} is damaged. Bring it back from a backup. Without one, delete it, and every \
                 device has to turn its alerts on again.",
                file.display()
            )
        })?;
        let mut roots = rustls::RootCertStore::empty();
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        if roots.is_empty() {
            eprintln!("This computer has no list of certificates, so no alert can be sent.");
        }
        Ok(Alerts {
            key,
            // RFC 8292 asks for https, which a try on this computer has not.
            contact: if home.starts_with("https://") {
                home
            } else {
                "https://socketchat.org"
            }
            .into(),
            tls: tls(roots)?,
            dial: None,
            limit: Duration::from_secs(10),
            waits: [Duration::from_secs(5), Duration::from_secs(60)],
        })
    }

    /// Whom a push company may ask about these alerts.
    pub fn contact(&self) -> &str {
        &self.contact
    }

    /// Sends every call to `at` instead, for tests. The rules about names
    /// and certificates stay.
    #[doc(hidden)]
    pub fn stand_in(self, at: SocketAddr, root: CertificateDer<'static>, limit: Duration) -> Self {
        let mut roots = rustls::RootCertStore::empty();
        roots.add_parsable_certificates([root]);
        Alerts {
            tls: tls(roots).expect("a test certificate"),
            dial: Some(at),
            limit,
            waits: [limit / 10; 2],
            ..self
        }
    }

    /// The key a browser asks for before it gives out an address.
    pub fn public(&self) -> &[u8] {
        self.key.public_key().as_ref()
    }

    /// Tries three times. Before each one, `wanted` says whether the device
    /// still asks for alerts here.
    pub async fn deliver(&self, to: &Address, wanted: impl Fn() -> bool) -> Outcome {
        let mut why = String::new();
        let mut gone = false;
        for n in 0..=self.waits.len() {
            if n > 0 {
                sleep(self.waits[n - 1]).await;
            }
            if !wanted() {
                return Outcome::Dropped;
            }
            let answer = timeout(self.limit, self.call(to)).await;
            // Google calls an address gone for its first seconds, so only
            // the last try decides that.
            gone = matches!(answer, Ok(Ok(Call::Died)));
            match answer {
                Ok(Ok(Call::Sent)) => return Outcome::Sent,
                Ok(Ok(Call::Died)) => {}
                Ok(Ok(Call::Refused(w))) => {
                    why = w;
                    break;
                }
                Ok(Ok(Call::Again(w))) => why = w,
                Ok(Err(e)) => why = e.to_string(),
                Err(_) => why = "no answer in time".into(),
            }
        }
        if gone {
            return Outcome::Died;
        }
        // Without the address, which would let anyone alert that device.
        eprintln!("An alert was dropped by {}: {why}", to.host);
        Outcome::Dropped
    }

    async fn call(&self, to: &Address) -> std::io::Result<Call> {
        let s = match self.dial {
            Some(at) => TcpStream::connect(at).await?,
            None => TcpStream::connect((to.host.as_str(), 443)).await?,
        };
        let name = ServerName::try_from(to.host.clone()).map_err(std::io::Error::other)?;
        let mut s = tokio_rustls::TlsConnector::from(self.tls.clone())
            .connect(name, s)
            .await?;
        // The topic lets a company keep one alert for a device that is off,
        // and not one for each chat.
        let r = format!(
            "POST {} HTTP/1.1\r\nHost: {}\r\nAuthorization: vapid t={}, k={}\r\nTTL: {KEPT}\r\n\
             Urgency: high\r\nTopic: customer\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            to.path,
            to.host,
            self.token(&to.host)?,
            URL_SAFE_NO_PAD.encode(self.public()),
        );
        s.write_all(r.as_bytes()).await?;
        s.flush().await?;
        let mut got = [0u8; 64];
        let mut n = 0;
        while n < 12 {
            match s.read(&mut got[n..]).await? {
                0 => return Ok(Call::Again("no answer".into())),
                more => n += more,
            }
        }
        let code = std::str::from_utf8(&got[..12])
            .ok()
            .and_then(|l| l.strip_prefix("HTTP/1.")?.get(2..)?.parse::<u16>().ok());
        Ok(match code {
            Some(200..=299) => Call::Sent,
            Some(404 | 410) => Call::Died,
            Some(n @ (429 | 500..=599)) => Call::Again(format!("it answered {n}")),
            // A redirect ends here too.
            Some(n) => Call::Refused(format!("it answered {n}")),
            None => Call::Again("it did not answer in HTTP".into()),
        })
    }

    /// Proves to the company that this server is the one the browser chose.
    fn token(&self, host: &str) -> std::io::Result<String> {
        let exp = socketchat_core::now_unix() + 12 * 3600;
        let head = URL_SAFE_NO_PAD.encode(r#"{"typ":"JWT","alg":"ES256"}"#);
        let claims = URL_SAFE_NO_PAD.encode(format!(
            r#"{{"aud":"https://{host}","exp":{exp},"sub":"{}"}}"#,
            self.contact
        ));
        let signed = format!("{head}.{claims}");
        let sig = self
            .key
            .sign(&SystemRandom::new(), signed.as_bytes())
            .map_err(|_| std::io::Error::other("could not sign"))?;
        Ok(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(sig)))
    }
}

fn tls(roots: rustls::RootCertStore) -> Result<Arc<rustls::ClientConfig>, String> {
    let ring = Arc::new(rustls::crypto::ring::default_provider());
    let mut c = rustls::ClientConfig::builder_with_provider(ring)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    c.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(c))
}

/// Makes the file readable by this account only.
fn own(_file: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(_file, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// The way out for alerts. Handing one over never waits.
pub struct Post(mpsc::Sender<Alert>);

impl Post {
    /// `wanted` says whether a device still asks for alerts at an address,
    /// and `done` hears how each alert ended.
    pub fn start(
        alerts: Arc<Alerts>,
        wanted: impl Fn(&Alert) -> bool + Send + Sync + 'static,
        done: impl Fn(&Alert, Outcome) + Send + Sync + 'static,
    ) -> Post {
        let (tx, mut rx) = mpsc::channel::<Alert>(WAITING);
        let (wanted, done) = (Arc::new(wanted), Arc::new(done));
        let calls = Arc::new(Semaphore::new(CALLS));
        tokio::spawn(async move {
            while let Some(a) = rx.recv().await {
                let Ok(permit) = calls.clone().acquire_owned().await else {
                    return;
                };
                let (alerts, wanted, done) = (alerts.clone(), wanted.clone(), done.clone());
                tokio::spawn(async move {
                    let o = alerts.deliver(&a.to, || wanted(&a)).await;
                    done(&a, o);
                    drop(permit);
                });
            }
        });
        Post(tx)
    }

    /// False when too many wait already, and this one is dropped.
    pub fn send(&self, a: Alert) -> bool {
        self.0.try_send(a).is_ok()
    }
}
