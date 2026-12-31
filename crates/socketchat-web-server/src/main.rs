use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use clap::Parser;
use socketchat_web_server::alerts::Alerts;
use socketchat_web_server::hub::{Hub, Limits};
use socketchat_web_server::serve::{Config, Files, Server};

/// Runs private live chat for websites. It passes on locked messages and
/// has no key that opens them.
#[derive(Parser)]
#[command(name = "socketchat-web", version)]
struct Args {
    /// Where to listen. Only this computer: your web server takes visitors
    /// over HTTPS and passes them on.
    #[arg(long, default_value = "127.0.0.1:8780")]
    listen: SocketAddr,
    /// The address people use, such as https://chat.marlowe.example
    #[arg(long)]
    public: String,
    /// The folder for the database.
    #[arg(long)]
    data: PathBuf,
    /// The folder with the built pages and scripts.
    #[arg(long)]
    web: PathBuf,
    /// Set this when your web server adds each visitor's address in
    /// X-Forwarded-For. Without it, all visitors share one speed limit.
    #[arg(long)]
    behind_proxy: bool,
    /// Prints another one-time setup link, for one more website.
    #[arg(long)]
    new_site: bool,
}

fn main() {
    if let Err(e) = run(Args::parse()) {
        eprintln!("socketchat-web: {e}");
        std::process::exit(1);
    }
}

fn run(a: Args) -> Result<(), String> {
    if !a.listen.ip().is_loopback() {
        return Err(
            "--listen takes an address on this computer only, such as 127.0.0.1:8780. \
             Browsers need HTTPS, so put a web server such as Caddy in front."
                .into(),
        );
    }
    let public = a.public.trim_end_matches('/').to_string();
    if socketchat_web_server::http::origin_host(&public).is_none() {
        return Err("--public has to be an https address, or http on this computer".into());
    }
    private_folder(&a.data)?;
    let mut hub = Hub::open(Some(&a.data.join("web.db")), Limits::default())?;
    let files = Files::read(&a.web)
        .map_err(|e| format!("could not read the pages in {}: {e}", a.web.display()))?;
    files.allowed_at(&public)?;
    let alerts = Alerts::open(&a.data, &public)?;
    if a.new_site || !hub.has_sites() {
        let code = URL_SAFE_NO_PAD.encode(hub.new_code()?);
        println!("Set up your chat here. The link makes one website's chat, once:");
        println!("{public}/setup#{code}");
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async {
        let l = tokio::net::TcpListener::bind(a.listen)
            .await
            .map_err(|e| format!("could not listen on {}: {e}", a.listen))?;
        println!("Listening on {}", a.listen);
        let cfg = Config {
            public,
            proxied: a.behind_proxy,
        };
        let server = Server::new(hub, cfg, files, Some(alerts));
        tokio::select! {
            _ = server.clone().run(l) => {}
            _ = tokio::signal::ctrl_c() => {
                let n = server.counts();
                println!("Stopped. Alerts sent: {}, dropped: {}.", n.alerts, n.alerts_dropped);
            }
        }
        Ok(())
    })
}

/// Makes the folder, readable by this account only.
fn private_folder(p: &Path) -> Result<(), String> {
    std::fs::create_dir_all(p).map_err(|e| format!("could not make {}: {e}", p.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("could not make {} private: {e}", p.display()))?;
    }
    Ok(())
}
