//! What the tests that run the program share.
#![allow(dead_code)]

use std::ffi::OsStr;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

/// The main-thread stack Windows gives a program, in KiB. macOS and Linux
/// give 8 MiB, so a command that needs more than this would pass there and
/// crash on Windows.
pub const WINDOWS_MAIN_STACK_KIB: u32 = 1024;

/// Runs `program` with the main-thread stack Windows gives it, on every
/// system. On Windows that is already the case.
pub fn windows_stack(program: impl AsRef<OsStr>) -> Command {
    #[cfg(unix)]
    {
        let mut c = Command::new("sh");
        c.arg("-c")
            .arg(format!(
                "ulimit -s {WINDOWS_MAIN_STACK_KIB} && exec \"$0\" \"$@\""
            ))
            .arg(program);
        c
    }
    #[cfg(not(unix))]
    Command::new(program)
}

pub const BIN: &str = env!("CARGO_BIN_EXE_socketchat");

/// The program, with the 1 MiB main-thread stack Windows gives it, so a
/// command that needs more fails here on every system.
pub fn bin() -> Command {
    windows_stack(BIN)
}

/// The passphrase for every temporary profile in these tests: 16 random bytes
/// in hex, made once per run so every command opens the same profiles.
pub fn pass() -> &'static str {
    static PASS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PASS.get_or_init(|| {
        let mut bytes = [0u8; 16];
        rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut bytes);
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    })
}

pub fn run(home: &Path, args: &[&str]) -> Output {
    bin()
        .args(args)
        .env("SOCKETCHAT_HOME", home)
        .env("SOCKETCHAT_PASSPHRASE", pass())
        .env("SOCKETCHAT_NAME", home.file_name().unwrap())
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

pub fn out(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

pub struct Server {
    pub child: Child,
    pub dir: tempfile::TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn server() -> Server {
    server_with_config(|c| c)
}

/// A server whose config file `edit` rewrites between init and run.
pub fn server_with_config(edit: impl FnOnce(String) -> String) -> Server {
    let listen = format!("127.0.0.1:{}", free_port());
    server_at(&listen, edit).expect("server did not start")
}

/// A server set up fresh, with a new certificate, listening on `listen`.
/// None when it could not start there.
pub fn server_at(listen: &str, edit: impl FnOnce(String) -> String) -> Option<Server> {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_str().unwrap();
    let o = bin()
        .args([
            "server",
            "init",
            "--data-dir",
            d,
            "--host",
            "127.0.0.1",
            "--listen",
            listen,
        ])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", out(&o));
    let cfg = dir.path().join("socketchat-server.toml");
    std::fs::write(&cfg, edit(std::fs::read_to_string(&cfg).unwrap())).unwrap();
    let mut child = bin()
        .args(["server", "run", "--data-dir", d])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut first = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut first)
        .unwrap();
    let s = Server { child, dir };
    first.contains("listening").then_some(s)
}

pub fn server_invite(s: &Server) -> String {
    let o = bin()
        .args([
            "server",
            "invite",
            "--data-dir",
            s.dir.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", out(&o));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// Stops a server, as a crash would.
pub fn stop_server(s: &mut Server) {
    let _ = s.child.kill();
    let _ = s.child.wait();
}

/// Starts a stopped server again on the same address, with the data it had,
/// so clients find the same certificate and accounts.
pub fn restart_server(s: &mut Server) {
    let d = s.dir.path().to_str().unwrap().to_string();
    // The port can take a moment to come free.
    for _ in 0..50 {
        let mut child = bin()
            .args(["server", "run", "--data-dir", &d])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut first = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut first)
            .unwrap();
        if first.contains("listening") {
            s.child = child;
            return;
        }
        let _ = child.wait();
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the server did not start again");
}
