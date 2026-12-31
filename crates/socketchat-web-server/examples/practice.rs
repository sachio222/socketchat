//! The chat server for the browser tests. It differs from the real one in
//! one thing: every alert goes to a stand-in on this computer, which prints
//! what it was asked, so a test never calls a push company.
//!
//! It takes the same options as the real server. The stand-in answers 410
//! to an address that ends in "gone", and 201 to any other.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use clap::Parser;
use socketchat_web_server::alerts::Alerts;
use socketchat_web_server::hub::{Hub, Limits};
use socketchat_web_server::serve::{Config, Files, Server};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

#[derive(Parser)]
struct Args {
    #[arg(long)]
    listen: SocketAddr,
    #[arg(long)]
    public: String,
    #[arg(long)]
    data: PathBuf,
    #[arg(long)]
    web: PathBuf,
}

#[tokio::main]
async fn main() {
    let a = Args::parse();
    std::fs::create_dir_all(&a.data).unwrap();
    let mut hub = Hub::open(Some(&a.data.join("web.db")), Limits::default()).unwrap();
    if !hub.has_sites() {
        let code = URL_SAFE_NO_PAD.encode(hub.new_code().unwrap());
        println!("{}/setup#{code}", a.public);
    }
    let (at, root) = company().await;
    let alerts =
        Alerts::open(&a.data, &a.public)
            .unwrap()
            .stand_in(at, root, Duration::from_millis(500));
    let files = Files::read(&a.web).unwrap();
    let cfg = Config {
        public: a.public,
        proxied: false,
    };
    let l = TcpListener::bind(a.listen).await.unwrap();
    tokio::select! {
        _ = Server::new(hub, cfg, files, Some(alerts)).run(l) => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

async fn company() -> (SocketAddr, rustls::pki_types::CertificateDer<'static>) {
    let cert = rcgen::generate_simple_self_signed(["fcm.googleapis.com".to_string()]).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der()).unwrap();
    let root = cert.cert.der().clone();
    let ring = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(ring)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![root.clone()], key)
        .unwrap();
    let tls = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            let Ok(mut s) = tls.accept(s).await else {
                continue;
            };
            let mut got = Vec::new();
            while !got.ends_with(b"\r\n\r\n") {
                let Ok(b) = s.read_u8().await else { break };
                got.push(b);
            }
            let got = String::from_utf8_lossy(&got);
            let path = got.split(' ').nth(1).unwrap_or_default().to_string();
            let answer = if path.ends_with("gone") {
                "410 Gone"
            } else {
                "201 Created"
            };
            println!("ALERT {path}");
            let _ = s
                .write_all(format!("HTTP/1.1 {answer}\r\nContent-Length: 0\r\n\r\n").as_bytes())
                .await;
            let _ = s.shutdown().await;
        }
    });
    (at, root)
}
