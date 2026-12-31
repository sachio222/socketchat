//! `socketchat pipe` through the built program: JSON lines in, JSON lines out.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ExitStatus, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

mod common;

use common::{bin, out, pass, restart_server, run, server, server_invite, stop_server, Server};

/// A running `socketchat pipe`. Its stdout is read on a thread, so waiting
/// for an event can time out. Its stderr is kept, and printed if the test
/// fails.
struct PipeProc {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    stderr: std::sync::Arc<std::sync::Mutex<String>>,
}

impl PipeProc {
    fn start(home: &Path) -> PipeProc {
        PipeProc::start_with(home, pass())
    }

    /// Starts the pipe on `home` with `passphrase`.
    fn start_with(home: &Path, passphrase: &str) -> PipeProc {
        let mut child = bin()
            .arg("pipe")
            .env("SOCKETCHAT_HOME", home)
            .env("SOCKETCHAT_PASSPHRASE", passphrase)
            .env("SOCKETCHAT_NAME", home.file_name().unwrap())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let errors = child.stderr.take().unwrap();
        let stderr = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let kept = stderr.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(errors).lines() {
                let Ok(line) = line else { break };
                let mut all = kept.lock().unwrap_or_else(|e| e.into_inner());
                all.push_str(&line);
                all.push('\n');
            }
        });
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        PipeProc {
            child,
            stdin,
            lines,
            stderr,
        }
    }

    /// Writes one command line.
    fn send(&mut self, json: &str) {
        self.send_bytes(format!("{json}\n").as_bytes());
    }

    fn send_bytes(&mut self, bytes: &[u8]) {
        let stdin = self.stdin.as_mut().expect("stdin is closed");
        stdin.write_all(bytes).unwrap();
        stdin.flush().unwrap();
    }

    /// Closes the pipe's stdin, as a page does when its tab closes.
    fn close_stdin(&mut self) {
        self.stdin = None;
    }

    /// The next line the pipe printed, as JSON. Panics when none comes in
    /// time, or when what came is not one JSON object.
    #[track_caller]
    fn next_event(&mut self, within: Duration) -> serde_json::Value {
        match self.lines.recv_timeout(within) {
            Ok(line) => {
                let v: serde_json::Value = serde_json::from_str(&line)
                    .unwrap_or_else(|e| panic!("stdout line is not JSON ({e}): {line:?}"));
                assert!(v.is_object(), "stdout line is not an object: {line:?}");
                v
            }
            Err(RecvTimeoutError::Timeout) => panic!("no event within {within:?}"),
            Err(RecvTimeoutError::Disconnected) => panic!("the pipe closed its stdout"),
        }
    }

    /// The next event whose `ev` is `ev`, skipping others, within `within`
    /// of this call.
    #[track_caller]
    fn wait_for(&mut self, ev: &str, within: Duration) -> serde_json::Value {
        let end = Instant::now() + within;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let v = self.next_event(left);
            if v["ev"] == ev {
                return v;
            }
        }
    }

    /// How the process ended; panics when it is still running after `within`.
    #[track_caller]
    fn exit(&mut self, within: Duration) -> ExitStatus {
        let end = Instant::now() + within;
        loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                return s;
            }
            assert!(Instant::now() < end, "still running after {within:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Whether any line is waiting, without waiting for one.
    fn has_output(&mut self) -> bool {
        self.lines.recv_timeout(Duration::from_millis(100)).is_ok()
    }
}

impl Drop for PipeProc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if std::thread::panicking() {
            let errors = self.stderr.lock().unwrap_or_else(|e| e.into_inner());
            if !errors.is_empty() {
                eprintln!("the pipe's stderr:\n{errors}");
            }
        }
    }
}

/// For events the pipe prints within a set time, such as `disconnected`.
const SECS: Duration = Duration::from_secs(10);

/// For `ready` and the answer to a send, which wait on nothing but the
/// computer. A shared Windows machine can stand still for 15 s. Kept under
/// the pipe's 60 s check-in, which would hide a lost push.
const ANSWER: Duration = Duration::from_secs(30);

/// Ada on a server, with no rooms. Her folder is named `ada`.
fn ada_on_server() -> (Server, tempfile::TempDir, PathBuf) {
    ada_on(server())
}

fn ada_on(s: Server) -> (Server, tempfile::TempDir, PathBuf) {
    let link = server_invite(&s);
    ada_through(s, &link)
}

/// Ada on a server, joined through `link`.
fn ada_through(s: Server, link: &str) -> (Server, tempfile::TempDir, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let ada = home.path().join("ada");
    let o = run(&ada, &["join", link]);
    assert!(o.status.success(), "{}", out(&o));
    (s, home, ada)
}

/// Ada and Bo in a room called Demo.
fn demo_room() -> (Server, tempfile::TempDir, PathBuf, PathBuf) {
    demo_room_on(server())
}

fn demo_room_on(s: Server) -> (Server, tempfile::TempDir, PathBuf, PathBuf) {
    let link = server_invite(&s);
    demo_room_through(s, &link)
}

/// Ada and Bo in a room called Demo, with Ada joined through `link`.
fn demo_room_through(s: Server, link: &str) -> (Server, tempfile::TempDir, PathBuf, PathBuf) {
    let (s, home, ada) = ada_through(s, link);
    let bo = home.path().join("bo");
    let o = run(&ada, &["new", "Demo"]);
    assert!(o.status.success(), "{}", out(&o));
    let o = run(&ada, &["invite", "--group", "Demo"]);
    assert!(o.status.success(), "{}", out(&o));
    let link = String::from_utf8_lossy(&o.stdout).trim().to_string();
    let o = run(&bo, &["join", &link]);
    assert!(o.status.success(), "{}", out(&o));
    assert!(run(&ada, &["sync"]).status.success());
    let o = run(&bo, &["sync"]);
    assert!(out(&o).contains("joined Demo"), "{}", out(&o));
    (s, home, ada, bo)
}

#[test]
fn pipe_starts_with_ready_naming_the_profile() {
    let (_s, _home, ada) = ada_on_server();
    let mut p = PipeProc::start(&ada);
    let first = p.next_event(SECS);
    assert_eq!(
        first,
        serde_json::json!({"ev":"ready","name":"ada","version":env!("CARGO_PKG_VERSION")})
    );
}

#[test]
fn pipe_send_reaches_the_room() {
    let (_s, _home, ada, bo) = demo_room();
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    p.send(r#"{"op":"send","id":"1","group":"demo","text":"hello Bo"}"#);
    let sent = p.wait_for("sent", ANSWER);
    assert_eq!(sent["id"], "1");
    assert_eq!(sent["group"], "Demo");
    assert!(sent["seq"].as_u64().is_some(), "{sent}");
    let o = run(&bo, &["log", "--group", "Demo"]);
    assert!(out(&o).contains("ada: hello Bo"), "{}", out(&o));
}

#[test]
fn pipe_reports_a_message_within_seconds_by_push() {
    let (_s, _home, ada, bo) = demo_room();
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    // Let the pipe finish its first sync and settle into its long wait.
    std::thread::sleep(Duration::from_secs(2));
    let o = run(&bo, &["send", "--group", "Demo", "from Bo"]);
    assert!(o.status.success(), "{}", out(&o));
    let sent_at = Instant::now();
    let m = p.wait_for("message", Duration::from_secs(3));
    let took = sent_at.elapsed();
    println!("message arrived {took:?} after Bo's command returned");
    assert_eq!(m["from"], "bo", "{m}");
    assert_eq!(m["text"], "from Bo", "{m}");
    assert_eq!(m["group"], "Demo", "{m}");
    assert_eq!(m["notice"], false, "{m}");
    assert!(m["at"].as_i64().unwrap() > 0, "{m}");
    assert!(m["seq"].as_u64().is_some(), "{m}");
}

#[test]
fn pipe_survives_bad_lines() {
    let (_s, _home, ada, _bo) = demo_room();
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    p.send("not json");
    p.send(r#"{"op":"dance"}"#);
    let mut long = vec![b'x'; 3 * 1024 * 1024];
    long.push(b'\n');
    p.send_bytes(&long);
    p.send_bytes(b"\xff\xfe{\"op\":\"quit\"}\n");
    for code in ["bad-json", "unknown-op", "bad-json", "bad-json"] {
        let e = p.next_event(SECS);
        assert_eq!(e["ev"], "error", "{e}");
        assert_eq!(e["code"], code, "{e}");
    }
    p.send(r#"{"op":"send","id":"after","group":"demo","text":"still here"}"#);
    let sent = p.wait_for("sent", ANSWER);
    assert_eq!(sent["id"], "after");
}

#[test]
fn pipe_answers_back_to_back_commands_in_order() {
    let (_s, _home, ada, _bo) = demo_room();
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    p.send_bytes(
        concat!(
            r#"{"op":"send","id":"a","group":"demo","text":"one"}"#,
            "\n",
            r#"{"op":"send","id":"b","group":"demo","text":"two"}"#,
            "\n"
        )
        .as_bytes(),
    );
    let first = p.wait_for("sent", ANSWER);
    let second = p.wait_for("sent", ANSWER);
    assert_eq!(first["id"], "a");
    assert_eq!(second["id"], "b");
    assert!(first["seq"].as_u64() < second["seq"].as_u64());
}

#[test]
fn pipe_echoes_a_number_id_as_a_number() {
    let (_s, _home, ada, _bo) = demo_room();
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    p.send(r#"{"op":"status","id":7,"group":"Demo"}"#);
    let st = p.wait_for("status", SECS);
    assert_eq!(st["id"], 7, "{st}");
    p.send(r#"{"op":"send","id":8,"group":"nope","text":"x"}"#);
    let e = p.wait_for("error", SECS);
    assert_eq!(e["id"], 8, "{e}");
    assert_eq!(e["code"], "no-such-group", "{e}");
}

#[test]
fn pipe_unknown_group_is_an_error_event() {
    let (_s, _home, ada, _bo) = demo_room();
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    p.send(r#"{"op":"send","id":"9","group":"nope","text":"x"}"#);
    let e = p.wait_for("error", SECS);
    assert_eq!(e["code"], "no-such-group", "{e}");
    assert_eq!(e["id"], "9", "{e}");
    assert_eq!(e["op"], "send", "{e}");
    assert!(e["text"].as_str().unwrap().contains("nope"), "{e}");
}

#[test]
fn pipe_exits_zero_on_eof_and_on_quit() {
    let (_s, _home, ada) = ada_on_server();
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    p.close_stdin();
    assert_eq!(p.exit(Duration::from_secs(5)).code(), Some(0));

    let mut q = PipeProc::start(&ada);
    q.wait_for("ready", ANSWER);
    q.send(r#"{"op":"quit"}"#);
    assert_eq!(q.exit(Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn pipe_exits_one_when_the_profile_is_open_elsewhere() {
    let (_s, _home, ada) = ada_on_server();
    let mut first = PipeProc::start(&ada);
    first.wait_for("ready", ANSWER);
    let mut second = PipeProc::start(&ada);
    let e = second.next_event(SECS);
    assert_eq!(e["ev"], "error", "{e}");
    assert_eq!(e["code"], "failed", "{e}");
    assert!(
        e["text"]
            .as_str()
            .unwrap()
            .contains("Socketchat is already open on this profile."),
        "{e}"
    );
    assert_eq!(second.exit(Duration::from_secs(5)).code(), Some(1));
    assert!(!second.has_output(), "more output after the error");
}

#[test]
fn pipe_exits_two_on_a_wrong_passphrase() {
    let (_s, _home, ada) = ada_on_server();
    let mut p = PipeProc::start_with(&ada, "not the passphrase");
    let e = p.next_event(SECS);
    assert_eq!(e["ev"], "error", "{e}");
    assert_eq!(e["code"], "failed", "{e}");
    assert!(
        e["text"]
            .as_str()
            .unwrap()
            .contains("That passphrase does not open this profile."),
        "{e}"
    );
    assert_eq!(p.exit(Duration::from_secs(5)).code(), Some(2));
    assert!(!p.has_output(), "more output after the error");
}

#[test]
fn pipe_finishes_a_send_when_stdin_closes_then_exits_zero() {
    let (_s, _home, ada, bo) = demo_room();
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    p.send(r#"{"op":"send","id":"last","group":"demo","text":"on my way out"}"#);
    p.close_stdin();
    let sent = p.next_event(SECS);
    assert_eq!(sent["ev"], "sent", "{sent}");
    assert_eq!(sent["id"], "last");
    assert_eq!(p.exit(Duration::from_secs(5)).code(), Some(0));
    // Everything after it was whole lines: next_event parsed each one.
    while let Ok(line) = p.lines.try_recv() {
        serde_json::from_str::<serde_json::Value>(&line).expect("a partial line");
    }
    let o = run(&bo, &["log", "--group", "Demo"]);
    assert!(out(&o).contains("ada: on my way out"), "{}", out(&o));
}

/// Sends texts m1, m2, ... to Demo until the room holds one back, and
/// gives its id, read from the `held` event that says so at once.
#[track_caller]
fn send_until_held(p: &mut PipeProc) -> String {
    for n in 1..=10 {
        let id = n.to_string();
        p.send(&format!(
            r#"{{"op":"send","id":"{n}","group":"demo","text":"m{n}"}}"#
        ));
        // A `held` that came only after the hold is caught by the test
        // whose hold is ten minutes.
        let e = answer_to(p, &id, ANSWER);
        match e["ev"].as_str() {
            Some("sent") => continue,
            Some("held") => {
                assert_eq!(e["group"], "Demo", "{e}");
                assert!(e["wait_secs"].as_u64().is_some_and(|w| w > 0), "{e}");
                return id;
            }
            _ => panic!("neither sent nor held: {e}"),
        }
    }
    panic!("the room never held a text");
}

#[test]
fn pipe_does_not_spin_when_a_held_text_waits_and_the_server_is_gone() {
    // Bo is not an admin, so the room's pace applies to him: one message in
    // a burst, then one every ten minutes.
    let s = common::server_with_config(|c| {
        c.lines()
            .map(|l| match l.split('=').next().map(str::trim) {
                Some("rate_burst_messages") => "rate_burst_messages = 2".to_string(),
                Some("rate_seconds_per_message") => "rate_seconds_per_message = 600".to_string(),
                _ => l.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    });
    let (mut s, _home, _ada, bo) = demo_room_on(s);
    let mut p = PipeProc::start(&bo);
    p.wait_for("ready", ANSWER);
    // Send until the room holds one: an answer that does not come at once.
    let held = send_until_held(&mut p);
    stop_server(&mut s);
    let e = p.wait_for("error", SECS);
    assert_eq!(e["id"], held.as_str(), "{e}");
    assert!(e["text"].as_str().unwrap().contains("connection"), "{e}");
    // Quiet for a while, then `quit` is still heard.
    let mut disconnects = 0;
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        if let Ok(line) = p.lines.recv_timeout(Duration::from_millis(100)) {
            if line.contains("\"disconnected\"") {
                disconnects += 1;
            }
        }
    }
    assert!(disconnects <= 1, "{disconnects} disconnected events");
    p.send(r#"{"op":"quit"}"#);
    assert_eq!(p.exit(Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn pipe_finishes_a_held_send_when_stdin_closes() {
    // Bo is not an admin: two texts in a burst, then one every 5 s.
    let s = common::server_with_config(|c| {
        c.lines()
            .map(|l| match l.split('=').next().map(str::trim) {
                Some("rate_burst_messages") => "rate_burst_messages = 2".to_string(),
                Some("rate_seconds_per_message") => "rate_seconds_per_message = 5".to_string(),
                _ => l.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    });
    let (_s, _home, ada, bo) = demo_room_on(s);
    let mut p = PipeProc::start(&bo);
    p.wait_for("ready", ANSWER);
    let held = send_until_held(&mut p);
    let closed = Instant::now();
    p.close_stdin();
    let e = answer_to(&mut p, &held, Duration::from_secs(20));
    println!(
        "the held text was answered {:?} after stdin closed",
        closed.elapsed()
    );
    assert_eq!(e["ev"], "sent", "{e}");
    assert_eq!(p.exit(Duration::from_secs(5)).code(), Some(0));
    let o = run(&ada, &["log", "--group", "Demo"]);
    assert!(out(&o).contains(&format!("bo: m{held}")), "{}", out(&o));
}

/// Reads events for `secs` seconds and counts those named `ev`.
fn count_for(p: &mut PipeProc, ev: &str, secs: u64) -> usize {
    let end = Instant::now() + Duration::from_secs(secs);
    let mut n = 0;
    while Instant::now() < end {
        if let Ok(line) = p.lines.recv_timeout(Duration::from_millis(100)) {
            if line.contains(&format!("\"ev\":\"{ev}\"")) {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn pipe_reports_each_outage_once_and_delivers_at_once_after_recovery() {
    let (mut s, _home, ada, bo) = demo_room();
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    stop_server(&mut s);
    p.wait_for("disconnected", SECS);
    assert_eq!(count_for(&mut p, "disconnected", 3), 0, "repeated");
    restart_server(&mut s);
    p.wait_for("reconnected", SECS);
    let o = run(&bo, &["send", "--group", "Demo", "after the outage"]);
    assert!(o.status.success(), "{}", out(&o));
    let back = Instant::now();
    let m = p.wait_for("message", Duration::from_secs(3));
    println!(
        "message arrived {:?} after Bo's send returned",
        back.elapsed()
    );
    assert_eq!(m["text"], "after the outage", "{m}");
    // A second outage is reported too.
    stop_server(&mut s);
    p.wait_for("disconnected", SECS);
}

#[test]
fn pipe_never_posts_a_text_it_answered_failed() {
    let s = common::server_with_config(|c| {
        c.lines()
            .map(|l| match l.split('=').next().map(str::trim) {
                Some("rate_burst_messages") => "rate_burst_messages = 2".to_string(),
                Some("rate_seconds_per_message") => "rate_seconds_per_message = 5".to_string(),
                _ => l.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    });
    let (mut s, _home, ada, bo) = demo_room_on(s);
    let mut p = PipeProc::start(&bo);
    p.wait_for("ready", ANSWER);
    let held = send_until_held(&mut p);
    stop_server(&mut s);
    let e = p.wait_for("error", SECS);
    assert_eq!(e["code"], "failed", "{e}");
    restart_server(&mut s);
    p.wait_for("reconnected", SECS);
    // Long enough for the room's pace to allow the text, if it were kept.
    std::thread::sleep(Duration::from_secs(8));
    // A text sent after the outage shows the log is readable, and that the
    // held one is not in it.
    p.send(r#"{"op":"quit"}"#);
    p.exit(Duration::from_secs(5));
    let o = run(&bo, &["send", "--group", "Demo", "control"]);
    assert!(o.status.success(), "{}", out(&o));
    let o = run(&ada, &["log", "--group", "Demo"]);
    let log = out(&o);
    assert!(log.contains("bo: control"), "{log}");
    assert!(!log.contains(&format!("m{held}")), "{log}");
}

#[test]
fn pipe_reports_a_lost_server_when_a_command_finds_it_first() {
    let (mut s, _home, ada, bo) = demo_room();
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    stop_server(&mut s);
    // At once, before anything else could have noticed.
    p.send(r#"{"op":"send","id":"x","group":"demo","text":"into the void"}"#);
    let end = Instant::now() + Duration::from_secs(5);
    let (mut saw_disconnect, mut saw_answer) = (false, false);
    while !(saw_disconnect && saw_answer) {
        let left = end.saturating_duration_since(Instant::now());
        let e = p.next_event(left);
        match e["ev"].as_str().unwrap() {
            "disconnected" => saw_disconnect = true,
            "error" if e["id"] == "x" => {
                assert!(
                    e["code"] == "failed" || e["code"] == "outcome-unknown",
                    "{e}"
                );
                saw_answer = true;
            }
            _ => {}
        }
    }
    restart_server(&mut s);
    p.wait_for("reconnected", SECS);
    let o = run(&bo, &["send", "--group", "Demo", "back again"]);
    assert!(o.status.success(), "{}", out(&o));
    let back = Instant::now();
    let m = p.wait_for("message", Duration::from_secs(3));
    println!(
        "message arrived {:?} after Bo's send returned",
        back.elapsed()
    );
    assert_eq!(m["text"], "back again", "{m}");
}

#[test]
fn pipe_sends_a_held_text_while_another_server_is_down() {
    // Demo is on server A, whose pace holds Bo's third text for ten
    // seconds. Bo also has a room of his own on server B.
    let a = common::server_with_config(|c| {
        c.lines()
            .map(|l| match l.split('=').next().map(str::trim) {
                Some("rate_burst_messages") => "rate_burst_messages = 2".to_string(),
                Some("rate_seconds_per_message") => "rate_seconds_per_message = 10".to_string(),
                _ => l.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    });
    let (_a, _home, ada, bo) = demo_room_on(a);
    let mut b = server();
    let o = run(&bo, &["join", &server_invite(&b)]);
    assert!(o.status.success(), "{}", out(&o));
    let o = run(&bo, &["new", "Solo"]);
    assert!(o.status.success(), "{}", out(&o));
    let mut p = PipeProc::start(&bo);
    p.wait_for("ready", ANSWER);
    let held = send_until_held(&mut p);
    // Server B goes while Demo's text still waits; its loss wakes the pipe
    // long before the text is due.
    stop_server(&mut b);
    let end = Instant::now() + Duration::from_secs(20);
    let answer = loop {
        let e = p.next_event(end.saturating_duration_since(Instant::now()));
        if e["id"] == held.as_str() {
            break e;
        }
    };
    assert_eq!(answer["ev"], "sent", "{answer}");
    assert_eq!(answer["group"], "Demo", "{answer}");
    p.send(r#"{"op":"quit"}"#);
    p.exit(Duration::from_secs(5));
    let o = run(&ada, &["log", "--group", "Demo"]);
    assert!(out(&o).contains(&format!("bo: m{held}")), "{}", out(&o));
}

#[test]
fn pipe_reconnects_another_server_while_a_send_is_held() {
    // Demo is on server A, whose pace holds Bo's third text for thirty
    // seconds. Bo also has a room, Side, on server B, with Cy in it.
    let a = common::server_with_config(|c| {
        c.lines()
            .map(|l| match l.split('=').next().map(str::trim) {
                Some("rate_burst_messages") => "rate_burst_messages = 2".to_string(),
                Some("rate_seconds_per_message") => "rate_seconds_per_message = 30".to_string(),
                _ => l.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    });
    let (_a, home, ada, bo) = demo_room_on(a);
    let mut b = server();
    let link = server_invite(&b);
    let name = format!("127.0.0.1:{}", port_of(&link));
    let o = run(&bo, &["join", &link]);
    assert!(o.status.success(), "{}", out(&o));
    let o = run(&bo, &["new", "Side"]);
    assert!(o.status.success(), "{}", out(&o));
    let o = run(&bo, &["invite", "--group", "Side"]);
    assert!(o.status.success(), "{}", out(&o));
    let invite = String::from_utf8_lossy(&o.stdout).trim().to_string();
    let cy = home.path().join("cy");
    let o = run(&cy, &["join", &invite]);
    assert!(o.status.success(), "{}", out(&o));
    assert!(run(&bo, &["sync"]).status.success());
    assert!(run(&cy, &["sync"]).status.success());
    let mut p = PipeProc::start(&bo);
    p.wait_for("ready", ANSWER);
    // The hold starts with its `held` event; B goes and comes back during
    // it.
    let held = send_until_held(&mut p);
    stop_server(&mut b);
    let mut order = Vec::new();
    let mut restarted = false;
    let mut cy_sent = false;
    let end = Instant::now() + Duration::from_secs(60);
    let answer = loop {
        let e = p.next_event(end.saturating_duration_since(Instant::now()));
        if e["id"] == held.as_str() {
            break e;
        }
        match e["ev"].as_str() {
            Some("disconnected") if e["server"] == name.as_str() && !restarted => {
                order.push("disconnected");
                restart_server(&mut b);
                restarted = true;
            }
            Some("reconnected") if e["server"] == name.as_str() => {
                order.push("reconnected");
                let o = run(&cy, &["send", "--group", "Side", "while Demo waits"]);
                assert!(o.status.success(), "{}", out(&o));
                cy_sent = true;
            }
            Some("message") if e["group"] == "Side" => {
                assert_eq!(e["from"], "cy", "{e}");
                assert_eq!(e["text"], "while Demo waits", "{e}");
                order.push("message");
            }
            _ => {}
        }
    };
    assert!(cy_sent, "B never came back before the held send's answer");
    assert_eq!(
        order,
        ["disconnected", "reconnected", "message"],
        "before the held send's answer: {answer}"
    );
    assert_eq!(answer["ev"], "sent", "{answer}");
    assert_eq!(answer["group"], "Demo", "{answer}");
    p.send(r#"{"op":"quit"}"#);
    p.exit(Duration::from_secs(5));
    let o = run(&ada, &["log", "--group", "Demo"]);
    assert!(out(&o).contains(&format!("bo: m{held}")), "{}", out(&o));
}

/// The port in a server invite link.
fn port_of(link: &str) -> u16 {
    link.trim_start_matches("socketchat://127.0.0.1:")
        .split('/')
        .next()
        .and_then(|p| p.parse().ok())
        .unwrap_or_else(|| panic!("no port in {link}"))
}

/// A listener on `port` that takes connections and never answers, as a
/// host that drops what it is sent would: each try to reach it waits out
/// the client's full connect timeout (10 s).
fn blackhole(port: u16) -> std::net::TcpListener {
    for _ in 0..50 {
        if let Ok(l) = std::net::TcpListener::bind(("127.0.0.1", port)) {
            return l;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("port {port} did not come free");
}

#[test]
fn pipe_keeps_rooms_on_push_while_another_server_does_not_answer() {
    // Demo is on server A. Bo also has a room of his own on server B,
    // which stops and then takes connections without answering.
    let (_a, _home, ada, bo) = demo_room();
    let mut b = server();
    let link = server_invite(&b);
    let port = port_of(&link);
    let o = run(&bo, &["join", &link]);
    assert!(o.status.success(), "{}", out(&o));
    let o = run(&bo, &["new", "Solo"]);
    assert!(o.status.success(), "{}", out(&o));
    let mut p = PipeProc::start(&bo);
    p.wait_for("ready", ANSWER);
    // Commands are read after the first sync, which reaches both servers.
    p.send(r#"{"op":"status","group":"Solo"}"#);
    p.wait_for("status", SECS);
    stop_server(&mut b);
    let hole = blackhole(port);
    let d = p.wait_for("disconnected", SECS);
    let name = format!("127.0.0.1:{port}");
    assert_eq!(d["server"], name.as_str(), "{d}");
    // Three messages over about 15 s: a try to reach B, which takes 10 s,
    // is under way for at least one of them.
    for n in 1..=3 {
        let text = format!("ping {n}");
        let o = run(&ada, &["send", "--group", "Demo", &text]);
        assert!(o.status.success(), "{}", out(&o));
        let sent = Instant::now();
        let end = sent + Duration::from_secs(3);
        let m = loop {
            let e = p.next_event(end.saturating_duration_since(Instant::now()));
            assert_ne!(e["ev"], "reconnected", "B is still down: {e}");
            if e["ev"] == "message" {
                break e;
            }
        };
        println!(
            "{text} printed {:?} after Ada's send returned",
            sent.elapsed()
        );
        assert_eq!(m["text"], text.as_str(), "{m}");
        assert_eq!(m["group"], "Demo", "{m}");
        std::thread::sleep(Duration::from_secs(4));
    }
    drop(hole);
    restart_server(&mut b);
    let r = p.wait_for("reconnected", Duration::from_secs(15));
    assert_eq!(r["server"], name.as_str(), "{r}");
}

/// Ada on a server with a room called Demo that only she is in.
fn ada_alone_in_demo() -> (Server, tempfile::TempDir, PathBuf) {
    let (s, home, ada) = ada_on_server();
    let o = run(&ada, &["new", "Demo"]);
    assert!(o.status.success(), "{}", out(&o));
    (s, home, ada)
}

#[test]
fn pipe_invite_lets_a_new_member_in_verified() {
    let (_s, home, ada) = ada_alone_in_demo();
    let bo = home.path().join("bo");
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    p.send(r#"{"op":"invite","id":"i","group":"Demo"}"#);
    let inv = p.wait_for("invite", SECS);
    assert_eq!(inv["id"], "i", "{inv}");
    assert_eq!(inv["group"], "Demo", "{inv}");
    let link = inv["link"].as_str().unwrap().to_string();
    assert!(link.starts_with("socketchat://"), "{inv}");
    // `run` gives Bo's join no stdin, as `join <link> < /dev/null` does.
    let o = run(&bo, &["join", &link]);
    assert!(o.status.success(), "{}", out(&o));
    // Ada's pipe lets Bo in by push. Bo's name and identity reach Ada only
    // from Bo's app, once it has seen Ada confirm the invite: the sync
    // that tells him he is in. `join` syncs a few times itself, so when
    // Ada's pipe is quick, the join says so and later syncs say nothing.
    // On a busy machine Ada's pipe may not have let him in yet, and a
    // later sync says so.
    let mut said = out(&o);
    for n in 0..20 {
        if said.contains("You joined Demo") {
            break;
        }
        if n > 0 {
            std::thread::sleep(Duration::from_millis(250));
        }
        said = out(&run(&bo, &["sync"]));
    }
    assert!(said.contains("You joined Demo"), "{said:?}");
    let synced_at = Instant::now();
    // Timed from here: the commands above take seconds on a slow machine.
    // The first `joined` names him and carries the verified mark: none
    // prints for a member whose profile has not arrived.
    let j = p.wait_for("joined", Duration::from_secs(5));
    println!(
        "joined printed {:?} after Bo was told he is in",
        synced_at.elapsed()
    );
    assert_eq!(
        j,
        serde_json::json!({"ev":"joined","group":"Demo","name":"bo","verified":true})
    );
    assert_eq!(count_for(&mut p, "joined", 1), 0, "a second joined");
}

#[test]
fn pipe_status_names_the_post_quantum_suite() {
    let (_s, _home, ada, _bo) = demo_room();
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    p.send(r#"{"op":"status","id":"s","group":"demo"}"#);
    let st = p.wait_for("status", SECS);
    assert_eq!(st["id"], "s", "{st}");
    assert_eq!(st["group"], "Demo", "{st}");
    assert_eq!(
        st["suite"], "MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519 (0x004F)",
        "{st}"
    );
    assert_eq!(st["post_quantum"], true, "{st}");
    let members = st["members"].as_array().unwrap();
    let me = members.iter().find(|m| m["name"] == "ada").expect("Ada");
    assert_eq!(me["you"], true, "{st}");
    assert_eq!(me["admin"], true, "{st}");
    let bo = members.iter().find(|m| m["name"] == "bo").expect("Bo");
    assert_eq!(bo["you"], false, "{st}");
    assert_eq!(bo["admin"], false, "{st}");
    assert_eq!(members.len(), 2, "{st}");
}

#[test]
fn pipe_status_of_an_unknown_room_is_no_such_group() {
    let (_s, _home, ada) = ada_alone_in_demo();
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    for op in ["status", "invite"] {
        p.send(&format!(r#"{{"op":"{op}","id":"{op}","group":"nope"}}"#));
        let e = p.wait_for("error", SECS);
        assert_eq!(e["code"], "no-such-group", "{e}");
        assert_eq!(e["id"], op, "{e}");
        assert_eq!(e["op"], op, "{e}");
    }
    p.send(r#"{"op":"remove","id":"r","group":"nope","member":"bo"}"#);
    let e = p.wait_for("error", SECS);
    assert_eq!(e["code"], "no-such-group", "{e}");
    assert_eq!(e["op"], "remove", "{e}");
}

#[test]
fn pipe_remove_takes_a_member_out() {
    let (_s, _home, ada, bo) = demo_room();
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    p.send(r#"{"op":"remove","id":"r","group":"Demo","member":"Bo"}"#);
    let r = p.wait_for("removed", SECS);
    assert_eq!(
        r,
        serde_json::json!({"ev":"removed","id":"r","group":"Demo","member":"bo"})
    );
    let left = p.wait_for("left", SECS);
    assert_eq!(
        left,
        serde_json::json!({"ev":"left","group":"Demo","name":"bo"})
    );
    let o = run(&bo, &["sync"]);
    assert!(
        out(&o).contains("You are no longer in Demo."),
        "{}",
        out(&o)
    );
}

#[test]
fn pipe_remove_unknown_member_is_an_error() {
    let (_s, _home, ada, _bo) = demo_room();
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    p.send(r#"{"op":"remove","id":"z","group":"Demo","member":"zed"}"#);
    let e = p.wait_for("error", SECS);
    assert_eq!(e["code"], "no-such-member", "{e}");
    assert_eq!(e["id"], "z", "{e}");
    assert_eq!(e["op"], "remove", "{e}");
    assert!(e["text"].as_str().unwrap().contains("zed"), "{e}");
}

#[test]
fn pipe_remove_by_a_member_who_is_not_an_admin_is_not_allowed() {
    let (_s, _home, ada, bo) = demo_room();
    let mut p = PipeProc::start(&bo);
    p.wait_for("ready", ANSWER);
    p.send(r#"{"op":"remove","id":"n","group":"Demo","member":"ada"}"#);
    let e = p.wait_for("error", SECS);
    assert_eq!(e["code"], "not-allowed", "{e}");
    assert_eq!(e["id"], "n", "{e}");
    assert_eq!(e["op"], "remove", "{e}");
    p.send(r#"{"op":"quit"}"#);
    p.exit(Duration::from_secs(5));
    // Ada is still in the room: she can post, and Bo reads it.
    let o = run(&ada, &["send", "--group", "Demo", "still here"]);
    assert!(o.status.success(), "{}", out(&o));
    let o = run(&bo, &["log", "--group", "Demo"]);
    assert!(out(&o).contains("ada: still here"), "{}", out(&o));
}

#[test]
fn pipe_invite_and_remove_report_a_lost_server_once() {
    let (mut s, _home, ada, _bo) = demo_room();
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    // Commands are read after the first sync, which brings Bo's name.
    p.send(r#"{"op":"status","group":"Demo"}"#);
    let st = p.wait_for("status", SECS);
    assert!(st.to_string().contains(r#""name":"bo""#), "{st}");
    stop_server(&mut s);
    p.send(r#"{"op":"invite","id":"i","group":"Demo"}"#);
    p.send(r#"{"op":"remove","id":"r","group":"Demo","member":"bo"}"#);
    let end = Instant::now() + Duration::from_secs(5);
    let (mut disconnects, mut answered) = (0, Vec::new());
    while answered.len() < 2 {
        let e = p.next_event(end.saturating_duration_since(Instant::now()));
        match e["ev"].as_str().unwrap() {
            "disconnected" => disconnects += 1,
            "error" if e["id"] == "i" || e["id"] == "r" => {
                assert!(
                    e["code"] == "failed" || e["code"] == "outcome-unknown",
                    "{e}"
                );
                answered.push(e["op"].as_str().unwrap().to_string());
            }
            _ => {}
        }
    }
    assert_eq!(answered, ["invite", "remove"]);
    disconnects += count_for(&mut p, "disconnected", 2);
    assert_eq!(disconnects, 1, "disconnected printed {disconnects} times");
}

#[test]
fn pipe_marks_what_it_printed_as_read() {
    let (_s, _home, ada, bo) = demo_room();
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    for text in ["first", "second"] {
        let o = run(&bo, &["send", "--group", "Demo", text]);
        assert!(o.status.success(), "{}", out(&o));
        let m = p.wait_for("message", SECS);
        assert_eq!(m["text"], text, "{m}");
    }
    p.send(r#"{"op":"quit"}"#);
    assert_eq!(p.exit(Duration::from_secs(5)).code(), Some(0));
    // A restart prints neither again.
    let mut again = PipeProc::start(&ada);
    again.wait_for("ready", ANSWER);
    assert_eq!(count_for(&mut again, "message", 2), 0, "printed again");
    again.send(r#"{"op":"quit"}"#);
    again.exit(Duration::from_secs(5));
    // `log` shows the oldest unread lines when more are unread than its
    // limit, and the newest when none are: with both read, the newest.
    let o = run(&ada, &["log", "--group", "Demo", "--limit", "1"]);
    let log = out(&o);
    assert!(log.contains("bo: second"), "{log}");
    assert!(!log.contains("first"), "{log}");
}

/// `len` random bytes in a file called `name` in `dir`.
fn random_file(dir: &Path, name: &str, len: usize) -> (PathBuf, Vec<u8>) {
    let mut bytes = vec![0u8; len];
    rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut bytes);
    let path = dir.join(name);
    std::fs::write(&path, &bytes).unwrap();
    (path, bytes)
}

/// A command line with `path` as a JSON string, whatever it holds.
fn send_file_line(id: &str, path: &Path) -> String {
    serde_json::json!({"op":"send_file","id":id,"group":"demo","path":path}).to_string()
}

fn save_line(id: &str, file: &str, dir: &Path) -> String {
    serde_json::json!({"op":"save","id":id,"group":"demo","file":file,"dir":dir}).to_string()
}

#[test]
fn pipe_file_round_trip() {
    let (_s, home, ada, bo) = demo_room();
    let mut pa = PipeProc::start(&ada);
    pa.wait_for("ready", ANSWER);
    let mut pb = PipeProc::start(&bo);
    pb.wait_for("ready", ANSWER);
    let files = tempfile::tempdir().unwrap();
    let (path, bytes) = random_file(files.path(), "random.bin", 200 * 1024);
    pa.send(&send_file_line("f", &path));
    let sent = pa.wait_for("sent_file", SECS);
    assert_eq!(sent["id"], "f", "{sent}");
    assert_eq!(sent["group"], "Demo", "{sent}");
    assert_eq!(sent["name"], "random.bin", "{sent}");
    assert_eq!(sent["size"], 204800, "{sent}");
    let id = sent["file"].as_str().unwrap().to_string();
    assert_eq!(id.len(), 32, "{sent}");
    assert!(
        id.chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
        "{sent}"
    );
    let offered = pb.wait_for("file", SECS);
    assert_eq!(
        offered,
        serde_json::json!({"ev":"file","group":"Demo","from":"ada","file":id,"name":"random.bin","size":204800,"mime":"application/octet-stream"})
    );
    let into = home.path().join("saved");
    std::fs::create_dir(&into).unwrap();
    pb.send(&save_line("s", &id, &into));
    let saved = pb.wait_for("saved", SECS);
    assert_eq!(saved["id"], "s", "{saved}");
    assert_eq!(saved["group"], "Demo", "{saved}");
    assert_eq!(saved["file"], id.as_str(), "{saved}");
    let at = PathBuf::from(saved["path"].as_str().unwrap());
    assert_eq!(at.parent(), Some(into.as_path()), "{saved}");
    assert_eq!(std::fs::read(&at).unwrap(), bytes);
}

#[test]
fn pipe_marks_printed_files_as_read() {
    let (_s, _home, ada, bo) = demo_room();
    let mut pa = PipeProc::start(&ada);
    pa.wait_for("ready", ANSWER);
    let mut pb = PipeProc::start(&bo);
    pb.wait_for("ready", ANSWER);
    let files = tempfile::tempdir().unwrap();
    for name in ["first.bin", "second.bin"] {
        let (path, _) = random_file(files.path(), name, 1000);
        pa.send(&send_file_line(name, &path));
        pa.wait_for("sent_file", SECS);
        let f = pb.wait_for("file", SECS);
        assert_eq!(f["name"], name, "{f}");
    }
    pb.send(r#"{"op":"quit"}"#);
    assert_eq!(pb.exit(Duration::from_secs(5)).code(), Some(0));
    // `log` shows the oldest unread line when any is unread, and the newest
    // when none is: with both read, the second file's line.
    let o = run(&bo, &["log", "--group", "Demo", "--limit", "1"]);
    let log = out(&o);
    assert!(log.contains("second.bin"), "{log}");
    assert!(!log.contains("first.bin"), "{log}");
}

#[test]
fn pipe_file_over_the_server_limit_is_refused() {
    let s = common::server_with_config(|c| {
        c.lines()
            .map(|l| match l.split('=').next().map(str::trim) {
                Some("max_file_mb") => "max_file_mb = 1".to_string(),
                _ => l.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    });
    let (_s, home, ada, _bo) = demo_room_on(s);
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    let (path, _) = random_file(home.path(), "big.bin", 2 * 1024 * 1024);
    p.send(&send_file_line("big", &path));
    let e = p.wait_for("error", SECS);
    assert_eq!(e["code"], "file-too-large", "{e}");
    assert_eq!(e["id"], "big", "{e}");
    assert_eq!(e["op"], "send_file", "{e}");
    assert_eq!(
        e["text"], "this file is larger than this server's limit of 1 MB",
        "{e}"
    );
    // The pipe keeps going.
    p.send(r#"{"op":"send","id":"after","group":"demo","text":"still here"}"#);
    let sent = p.wait_for("sent", ANSWER);
    assert_eq!(sent["id"], "after", "{sent}");
}

#[test]
fn pipe_save_unknown_file_is_an_error() {
    let (_s, home, ada, _bo) = demo_room();
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    p.send(&save_line("u", "00", home.path()));
    let e = p.wait_for("error", SECS);
    assert_eq!(e["code"], "no-such-file", "{e}");
    assert_eq!(e["id"], "u", "{e}");
    assert_eq!(e["op"], "save", "{e}");
}

#[test]
fn pipe_save_checks_the_file_id_and_the_folder() {
    let (_s, home, ada, bo) = demo_room();
    let mut pa = PipeProc::start(&ada);
    pa.wait_for("ready", ANSWER);
    let mut pb = PipeProc::start(&bo);
    pb.wait_for("ready", ANSWER);
    let (path, _) = random_file(home.path(), "notes.bin", 1000);
    pa.send(&send_file_line("f", &path));
    let id = pa.wait_for("sent_file", SECS)["file"]
        .as_str()
        .unwrap()
        .to_string();
    pb.wait_for("file", SECS);
    // Not hex, hex of the wrong length, and an id no file in the room has.
    for (n, bad) in ["zz", "abc", &"0".repeat(32)].into_iter().enumerate() {
        let tag = format!("bad{n}");
        pb.send(&save_line(&tag, bad, home.path()));
        let e = pb.wait_for("error", SECS);
        assert_eq!(e["code"], "no-such-file", "{bad}: {e}");
        assert_eq!(e["id"], tag.as_str(), "{e}");
        assert_eq!(e["op"], "save", "{e}");
    }
    // A folder that is not there is not made.
    let missing = home.path().join("not-here");
    pb.send(&save_line("d", &id, &missing));
    let e = pb.wait_for("error", SECS);
    assert_eq!(e["code"], "failed", "{e}");
    assert_eq!(e["id"], "d", "{e}");
    assert_eq!(e["op"], "save", "{e}");
    assert!(!missing.exists(), "the pipe made {missing:?}");
    // A path with no file behind it is not sent.
    pa.send(&send_file_line("g", &home.path().join("nothing.bin")));
    let e = pa.wait_for("error", SECS);
    assert_eq!(e["code"], "failed", "{e}");
    assert_eq!(e["id"], "g", "{e}");
    assert_eq!(e["op"], "send_file", "{e}");
    // An unknown room, for both.
    pa.send(
        &serde_json::json!({"op":"send_file","id":"r1","group":"nope","path":path}).to_string(),
    );
    let e = pa.wait_for("error", SECS);
    assert_eq!(e["code"], "no-such-group", "{e}");
    assert_eq!(e["op"], "send_file", "{e}");
    pb.send(
        &serde_json::json!({"op":"save","id":"r2","group":"nope","file":id,"dir":home.path()})
            .to_string(),
    );
    let e = pb.wait_for("error", SECS);
    assert_eq!(e["code"], "no-such-group", "{e}");
    assert_eq!(e["op"], "save", "{e}");
}

#[test]
fn pipe_message_during_a_command_is_not_held() {
    // Ada's requests pass through a relay that, once armed, lets 512 KiB a
    // second through: her 2 MiB upload takes about four seconds, and Bo's
    // text lands in the room while it runs.
    let s = server();
    let link = server_invite(&s);
    let target = port_of(&link);
    let relay = SlowRelay::start(target, 512 * 1024);
    let through = link.replace(&format!(":{target}/"), &format!(":{}/", relay.port));
    let (_s, home, ada, bo) = demo_room_through(s, &through);
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    // Commands are read after the first sync; then the pipe waits.
    p.send(r#"{"op":"status","group":"Demo"}"#);
    p.wait_for("status", SECS);
    let (path, _) = random_file(home.path(), "big.bin", 2 * 1024 * 1024);
    relay.arm();
    p.send(&send_file_line("up", &path));
    let asked = Instant::now();
    let bo_send = std::thread::spawn(move || {
        let o = run(&bo, &["send", "--group", "Demo", "during"]);
        assert!(o.status.success(), "{}", out(&o));
        Instant::now()
    });
    let sent = p.next_event(Duration::from_secs(30));
    let uploaded = Instant::now();
    assert_eq!(sent["ev"], "sent_file", "{sent}");
    assert_eq!(sent["id"], "up", "{sent}");
    let bo_done = bo_send.join().unwrap();
    assert!(
        bo_done < uploaded,
        "Bo's send returned {:?} after the upload finished",
        bo_done - uploaded
    );
    println!(
        "upload took {:?}; Bo's send returned {:?} before it finished",
        uploaded - asked,
        uploaded - bo_done
    );
    let m = p.wait_for(
        "message",
        // A held text would wait for the pipe's 60 s check-in.
        ANSWER.saturating_sub(uploaded.elapsed()),
    );
    println!(
        "message printed {:?} after the upload finished",
        uploaded.elapsed()
    );
    assert_eq!(m["from"], "bo", "{m}");
    assert_eq!(m["text"], "during", "{m}");
}

/// A relay in front of a server that, once armed, passes what clients send
/// at `rate` bytes a second, and answers at full speed.
struct SlowRelay {
    port: u16,
    armed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl SlowRelay {
    fn start(target: u16, rate: usize) -> SlowRelay {
        use std::io::Read;
        use std::net::{TcpListener, TcpStream};
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        use std::sync::Arc;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let armed = Arc::new(AtomicBool::new(false));
        let armed_here = armed.clone();
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let Ok(client) = client else { continue };
                let Ok(server) = TcpStream::connect(("127.0.0.1", target)) else {
                    continue;
                };
                let (mut from_server, mut to_client) =
                    (server.try_clone().unwrap(), client.try_clone().unwrap());
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut from_server, &mut to_client);
                });
                let (mut from_client, mut to_server) = (client, server);
                let armed = armed_here.clone();
                std::thread::spawn(move || {
                    let mut buf = vec![0u8; 16 * 1024];
                    while let Ok(n @ 1..) = from_client.read(&mut buf) {
                        if to_server.write_all(&buf[..n]).is_err() {
                            break;
                        }
                        if armed.load(SeqCst) {
                            std::thread::sleep(Duration::from_secs_f64(n as f64 / rate as f64));
                        }
                    }
                    let _ = to_server.shutdown(std::net::Shutdown::Write);
                });
            }
        });
        SlowRelay { port, armed }
    }

    fn arm(&self) {
        self.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// A relay in front of a server. Once armed, it lets `after` bytes of the
/// client's requests through, then passes the request that crosses that
/// mark to the server, drops every answer and closes both sides: a request
/// that went out and whose answer never came. It disarms itself, so the
/// next connection goes through whole.
struct CutRelay {
    port: u16,
    armed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl CutRelay {
    fn start(target: u16, after: usize) -> CutRelay {
        use std::io::Read;
        use std::net::{Shutdown, TcpListener, TcpStream};
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        use std::sync::Arc;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let armed = Arc::new(AtomicBool::new(false));
        let armed_here = armed.clone();
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let Ok(client) = client else { continue };
                let Ok(server) = TcpStream::connect(("127.0.0.1", target)) else {
                    continue;
                };
                let cut = Arc::new(AtomicBool::new(false));
                let (mut from_server, mut to_client) =
                    (server.try_clone().unwrap(), client.try_clone().unwrap());
                let cut_answers = cut.clone();
                std::thread::spawn(move || {
                    let mut buf = vec![0u8; 64 * 1024];
                    while let Ok(n @ 1..) = from_server.read(&mut buf) {
                        if cut_answers.load(SeqCst) || to_client.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                });
                let (mut from_client, mut to_server) = (client, server);
                let armed = armed_here.clone();
                std::thread::spawn(move || {
                    let mut buf = vec![0u8; 64 * 1024];
                    let mut since_armed = 0;
                    while let Ok(n @ 1..) = from_client.read(&mut buf) {
                        let last = armed.load(SeqCst) && {
                            since_armed += n;
                            since_armed > after
                        };
                        if last {
                            armed.store(false, SeqCst);
                            cut.store(true, SeqCst);
                        }
                        if to_server.write_all(&buf[..n]).is_err() {
                            break;
                        }
                        if last {
                            std::thread::sleep(Duration::from_millis(200));
                            let _ = to_server.shutdown(Shutdown::Both);
                            let _ = from_client.shutdown(Shutdown::Both);
                            break;
                        }
                    }
                });
            }
        });
        CutRelay { port, armed }
    }

    fn arm(&self) {
        self.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[test]
fn pipe_upload_whose_answer_is_lost_is_outcome_unknown() {
    let s = server();
    let link = server_invite(&s);
    let target: u16 = link
        .trim_start_matches("socketchat://127.0.0.1:")
        .split('/')
        .next()
        .and_then(|p| p.parse().ok())
        .unwrap_or_else(|| panic!("no port in {link}"));
    let relay = CutRelay::start(target, 300 * 1024);
    let through = link.replace(&format!(":{target}/"), &format!(":{}/", relay.port));
    let (_s, home, ada, bo) = demo_room_through(s, &through);
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    let (path, _) = random_file(home.path(), "cut.bin", 2 * 1024 * 1024);
    relay.arm();
    p.send(&send_file_line("up", &path));
    let end = Instant::now() + SECS;
    let (mut disconnects, mut answer) = (0, None);
    while answer.is_none() || disconnects == 0 {
        let e = p.next_event(end.saturating_duration_since(Instant::now()));
        match e["ev"].as_str().unwrap() {
            "disconnected" => disconnects += 1,
            "error" if e["id"] == "up" => answer = Some(e),
            "sent_file" => panic!("the upload was answered sent: {e}"),
            _ => {}
        }
    }
    let e = answer.unwrap();
    assert_eq!(e["code"], "outcome-unknown", "{e}");
    assert_eq!(e["op"], "send_file", "{e}");
    assert_eq!(disconnects, 1);
    // The cut came before the offer, so the room has no file, and the pipe
    // does not try again once the connection is back.
    p.wait_for("reconnected", SECS);
    p.send(r#"{"op":"quit"}"#);
    p.exit(Duration::from_secs(5));
    let o = run(&bo, &["log", "--group", "Demo"]);
    assert!(o.status.success(), "{}", out(&o));
    assert!(!out(&o).contains("cut.bin"), "{}", out(&o));
}

/// A relay in front of a server that can go quiet. Until `go_quiet` it
/// passes bytes both ways. After it, it keeps every connection open and
/// reads whatever either side sends, but passes nothing on and closes
/// nothing, as a server that took the connection and then stopped
/// answering would. Connections made after that are taken and never
/// answered.
struct QuietRelay {
    port: u16,
    quiet: std::sync::Arc<std::sync::atomic::AtomicBool>,
    swallowed: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl QuietRelay {
    fn start(target: u16) -> QuietRelay {
        use std::net::{TcpListener, TcpStream};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
        use std::sync::Arc;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let quiet = Arc::new(AtomicBool::new(false));
        let swallowed = Arc::new(AtomicUsize::new(0));
        let (q, sw) = (quiet.clone(), swallowed.clone());
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let Ok(client) = client else { continue };
                if q.load(SeqCst) {
                    let (q, sw) = (q.clone(), sw.clone());
                    std::thread::spawn(move || pass_until_quiet(client, None, &q, Some(&sw)));
                    continue;
                }
                let Ok(server) = TcpStream::connect(("127.0.0.1", target)) else {
                    continue;
                };
                let (from_server, to_client) =
                    (server.try_clone().unwrap(), client.try_clone().unwrap());
                let q2 = q.clone();
                std::thread::spawn(move || {
                    pass_until_quiet(from_server, Some(to_client), &q2, None)
                });
                let (q, sw) = (q.clone(), sw.clone());
                std::thread::spawn(move || pass_until_quiet(client, Some(server), &q, Some(&sw)));
            }
        });
        QuietRelay {
            port,
            quiet,
            swallowed,
        }
    }

    /// From now on nothing passes either way, and no connection closes.
    fn go_quiet(&self) {
        self.quiet.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Bytes clients sent toward the server after `go_quiet`, which the
    /// relay kept from it.
    fn swallowed(&self) -> usize {
        self.swallowed.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Copies `from` to `to` until `quiet`, then reads and drops, counting what
/// it dropped in `swallowed`. Once quiet it never ends the other side: the
/// socket stays open while the other direction's copy holds it.
fn pass_until_quiet(
    mut from: std::net::TcpStream,
    mut to: Option<std::net::TcpStream>,
    quiet: &std::sync::atomic::AtomicBool,
    swallowed: Option<&std::sync::atomic::AtomicUsize>,
) {
    use std::io::Read;
    use std::sync::atomic::Ordering::SeqCst;
    let mut buf = vec![0u8; 64 * 1024];
    while let Ok(n @ 1..) = from.read(&mut buf) {
        if quiet.load(SeqCst) {
            if let Some(s) = swallowed {
                s.fetch_add(n, SeqCst);
            }
            continue;
        }
        let Some(t) = to.as_mut() else { break };
        if t.write_all(&buf[..n]).is_err() {
            break;
        }
    }
    if !quiet.load(SeqCst) {
        if let Some(t) = to {
            let _ = t.shutdown(std::net::Shutdown::Write);
        }
    }
}

/// The first event `wanted` picks among what `p` prints before `end`, with
/// when it came; the events passed over are added to `seen`.
fn first_before(
    p: &mut PipeProc,
    end: Instant,
    seen: &mut Vec<serde_json::Value>,
    wanted: impl Fn(&serde_json::Value) -> bool,
) -> Option<(serde_json::Value, Instant)> {
    loop {
        let line = p
            .lines
            .recv_timeout(end.saturating_duration_since(Instant::now()))
            .ok()?;
        let v: serde_json::Value = serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("stdout line is not JSON ({e}): {line:?}"));
        if wanted(&v) {
            return Some((v, Instant::now()));
        }
        seen.push(v);
    }
}

/// Ada's pipe is in Demo on server A and in Solo, a room of her own on
/// server B, which she reaches through a relay. Once the pipe has synced
/// both, B goes silent: its connection stays open and nothing comes back.
/// Bo's text in Demo still prints within 3 s of his send, and a `status`
/// for Demo still answers within 3 s. Today the pipe's sync waits out B's
/// request timeout (30 s) before it prints anything or reads a command.
#[test]
fn pipe_keeps_rooms_and_commands_moving_while_a_connected_server_goes_silent() {
    const LIMIT: Duration = Duration::from_secs(3);
    let (_a, _home, ada, bo) = demo_room();
    let b = server();
    let link = server_invite(&b);
    let target = port_of(&link);
    let relay = QuietRelay::start(target);
    let through = link.replace(&format!(":{target}/"), &format!(":{}/", relay.port));
    let o = run(&ada, &["join", &through]);
    assert!(o.status.success(), "{}", out(&o));
    // New rooms go on the server joined last: B.
    let o = run(&ada, &["new", "Solo"]);
    assert!(o.status.success(), "{}", out(&o));
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    // Commands are read after the first sync, which reaches both servers.
    p.send(r#"{"op":"status","group":"Solo"}"#);
    p.wait_for("status", SECS);
    relay.go_quiet();
    let o = run(&bo, &["send", "--group", "Demo", "while B is silent"]);
    assert!(o.status.success(), "{}", out(&o));
    let sent = Instant::now();
    let mut seen = Vec::new();
    let message = first_before(&mut p, sent + LIMIT, &mut seen, |e| e["ev"] == "message");
    p.send(r#"{"op":"status","id":"s","group":"Demo"}"#);
    let asked = Instant::now();
    let status = first_before(&mut p, asked + LIMIT, &mut seen, |e| {
        e["ev"] == "status" && e["id"] == "s"
    });
    println!(
        "message: {:?} after Bo's send returned; status: {:?} after it was asked \
         (limit {LIMIT:?} each); B was sent {} bytes it never answered; other events: {seen:?}",
        message.as_ref().map(|(_, at)| *at - sent),
        status.as_ref().map(|(_, at)| *at - asked),
        relay.swallowed()
    );
    let (m, _) = message.unwrap_or_else(|| {
        panic!("Bo's message did not print within {LIMIT:?} while server B was silent")
    });
    assert_eq!(m["group"], "Demo", "{m}");
    assert_eq!(m["from"], "bo", "{m}");
    assert_eq!(m["text"], "while B is silent", "{m}");
    let (st, _) = status.unwrap_or_else(|| {
        panic!("the status for Demo did not answer within {LIMIT:?} while server B was silent")
    });
    assert_eq!(st["group"], "Demo", "{st}");
    assert!(relay.swallowed() > 0, "the pipe never asked B anything");
    // The pipe says which server it gave up on: B, as Ada reaches it.
    let b_name = format!("127.0.0.1:{}", relay.port);
    assert!(
        seen.iter()
            .any(|e| e["ev"] == "disconnected" && e["server"] == b_name.as_str()),
        "no disconnected for {b_name}: {seen:?}"
    );
}

/// The ended rooms a profile still holds, with how many lines each keeps,
/// read from its store directly: opening it as a client would delete the
/// read ones first.
fn ended_on_disk(home: &Path) -> Vec<(String, usize)> {
    let (store, _) = socketchat_core::store::Store::open(home, pass()).unwrap();
    store
        .ended_rooms()
        .unwrap()
        .into_iter()
        .map(|e| {
            let lines = store.messages(&e.id, 1000).unwrap().len();
            (e.name, lines)
        })
        .collect()
}

#[test]
fn pipe_deletes_a_room_that_ends_while_it_runs() {
    let (_s, _home, ada, bo) = demo_room();
    let mut pb = PipeProc::start(&bo);
    pb.wait_for("ready", ANSWER);
    let mut pa = PipeProc::start(&ada);
    pa.wait_for("ready", ANSWER);
    pa.send(r#"{"op":"send","group":"Demo","text":"before the end"}"#);
    pa.wait_for("sent", ANSWER);
    let m = pb.wait_for("message", SECS);
    assert_eq!(m["text"], "before the end", "{m}");
    pa.send(r#"{"op":"remove","id":"r","group":"Demo","member":"bo"}"#);
    pa.wait_for("removed", SECS);
    let closed = pb.wait_for("closed", SECS);
    assert_eq!(closed["group"], "Demo", "{closed}");
    pb.send(r#"{"op":"quit"}"#);
    assert_eq!(pb.exit(Duration::from_secs(5)).code(), Some(0));
    let ended = ended_on_disk(&bo);
    assert!(ended.is_empty(), "Bo's profile still holds {ended:?}");
}

/// The answer with `id`, skipping other events, within `within`.
#[track_caller]
fn answer_to(p: &mut PipeProc, id: &str, within: Duration) -> serde_json::Value {
    let end = Instant::now() + within;
    loop {
        let e = p.next_event(end.saturating_duration_since(Instant::now()));
        if e["id"] == id {
            return e;
        }
    }
}

#[test]
fn pipe_send_the_server_refuses_is_not_allowed() {
    // A room may keep 1 MB of messages here; texts of 16 KiB fill it.
    let s = common::server_with_config(|c| {
        c.lines()
            .map(|l| match l.split('=').next().map(str::trim) {
                Some("max_room_messages_mb") => "max_room_messages_mb = 1".to_string(),
                _ => l.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    });
    let (_s, _home, ada, _bo) = demo_room_on(s);
    let mut p = PipeProc::start(&ada);
    p.wait_for("ready", ANSWER);
    let text = "x".repeat(16 * 1024);
    for n in 1..=200 {
        let id = n.to_string();
        p.send(&serde_json::json!({"op":"send","id":id,"group":"Demo","text":text}).to_string());
        let e = answer_to(&mut p, &id, SECS);
        if e["ev"] == "sent" {
            continue;
        }
        assert_eq!(e["ev"], "error", "{e}");
        assert_eq!(e["code"], "not-allowed", "{e}");
        assert_eq!(e["op"], "send", "{e}");
        println!("text {n} was refused: {}", e["text"]);
        return;
    }
    panic!("the room never filled");
}

/// What a room change done through core, as the CLI cannot, asks for.
enum Change<'a> {
    Rename(&'a str),
    SlowMode(u32),
}

/// Makes `change` to room `room` as the profile in `home`, through core:
/// the CLI has no command for it.
fn change_as(home: &Path, room: &str, change: Change) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let mut c = socketchat_core::client::Client::open(home, pass())
            .await
            .unwrap();
        c.sync().await.unwrap();
        let gid = c
            .groups()
            .into_iter()
            .find(|g| g.name == room)
            .unwrap_or_else(|| panic!("no room called {room}"))
            .id;
        match change {
            Change::Rename(to) => c.rename_room(gid, to).await.unwrap(),
            Change::SlowMode(secs) => c.set_slow_mode(gid, secs).await.unwrap(),
        }
    });
}

#[test]
fn pipe_reports_a_new_room_and_its_changes() {
    let (_s, home, ada) = ada_on_server();
    let o = run(&ada, &["new", "Book club"]);
    assert!(o.status.success(), "{}", out(&o));
    let o = run(&ada, &["invite", "--group", "Book club"]);
    assert!(o.status.success(), "{}", out(&o));
    let link = String::from_utf8_lossy(&o.stdout).trim().to_string();
    // Bo asks to join; Ada's app lets him in while his pipe runs.
    let bo = home.path().join("bo");
    let o = run(&bo, &["join", &link]);
    assert!(o.status.success(), "{}", out(&o));
    let mut p = PipeProc::start(&bo);
    p.wait_for("ready", ANSWER);
    // Commands are read after the first sync.
    p.send(r#"{"op":"status","id":"s","group":"Book club"}"#);
    let e = answer_to(&mut p, "s", SECS);
    assert_eq!(e["code"], "no-such-group", "not in yet: {e}");
    let o = run(&ada, &["sync"]);
    assert!(o.status.success(), "{}", out(&o));
    let room = p.wait_for("room", SECS);
    assert_eq!(room["group"], "Book club", "{room}");
    // Ada's app confirms the invite once it sees Bo's profile, which can
    // be before or after Bo's app reports the join.
    if room["verified"] == false {
        let c = p.wait_for("invite_confirmed", SECS);
        assert_eq!(
            c,
            serde_json::json!({"ev":"invite_confirmed","group":"Book club","name":"ada"})
        );
    } else {
        assert_eq!(room["verified"], true, "{room}");
    }
    change_as(&ada, "Book club", Change::Rename("Readers"));
    let r = p.wait_for("renamed", SECS);
    assert_eq!(
        r,
        serde_json::json!({"ev":"renamed","group":"Readers","old":"Book club"})
    );
    let o = run(
        &ada,
        &["topic", "--group", "Readers", "Chapter 3 on Friday"],
    );
    assert!(o.status.success(), "{}", out(&o));
    let t = p.wait_for("topic", SECS);
    assert_eq!(
        t,
        serde_json::json!({"ev":"topic","group":"Readers","text":"Chapter 3 on Friday"})
    );
    change_as(&ada, "Readers", Change::SlowMode(30));
    let st = p.wait_for("settings", SECS);
    assert_eq!(
        st,
        serde_json::json!({"ev":"settings","group":"Readers","slow_secs":30,"invite":"anyone"})
    );
    // Every later event uses the new name.
    let o = run(&ada, &["send", "--group", "Readers", "see you there"]);
    assert!(o.status.success(), "{}", out(&o));
    let m = p.wait_for("message", SECS);
    assert_eq!(m["group"], "Readers", "{m}");
}

/// Bo's pipe, in a room his app was let into and whose name never came:
/// Ada's app stopped before it sent the name.
fn pipe_in_a_room_without_its_name() -> (Server, tempfile::TempDir, PipeProc) {
    let (s, home, ada) = ada_on_server();
    let o = run(&ada, &["new", "Book club"]);
    assert!(o.status.success(), "{}", out(&o));
    let o = run(&ada, &["invite", "--group", "Book club"]);
    assert!(o.status.success(), "{}", out(&o));
    let link = String::from_utf8_lossy(&o.stdout).trim().to_string();
    let bo = home.path().join("bo");
    let o = run(&bo, &["join", &link]);
    assert!(o.status.success(), "{}", out(&o));
    let mut p = PipeProc::start(&bo);
    p.wait_for("ready", ANSWER);
    p.send(r#"{"op":"status","id":"s","group":"Book club"}"#);
    let e = answer_to(&mut p, "s", SECS);
    assert_eq!(e["code"], "no-such-group", "not in yet: {e}");
    let_in_without_the_name(&ada, None);
    (s, home, p)
}

/// Ada's app lets in whoever waits, stops before it sends the room's
/// name, and sends `text` when there is one.
fn let_in_without_the_name(ada: &Path, text: Option<&str>) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let mut c = socketchat_core::client::Client::open(ada, pass())
            .await
            .unwrap();
        let gid = c.groups()[0].id;
        c.test_fail_next_after_add(gid);
        let _ = c.sync().await;
        if let Some(text) = text {
            c.send_text(gid, text).await.unwrap();
        }
    });
}

#[test]
fn pipe_prints_a_new_room_before_its_messages_when_the_name_is_late_at_start() {
    let (_s, home, ada) = ada_on_server();
    let o = run(&ada, &["new", "Book club"]);
    assert!(o.status.success(), "{}", out(&o));
    let o = run(&ada, &["invite", "--group", "Book club"]);
    assert!(o.status.success(), "{}", out(&o));
    let link = String::from_utf8_lossy(&o.stdout).trim().to_string();
    let bo = home.path().join("bo");
    let o = run(&bo, &["join", &link]);
    assert!(o.status.success(), "{}", out(&o));
    let_in_without_the_name(&ada, Some("welcome"));
    let mut p = PipeProc::start(&bo);
    let mut seen = Vec::new();
    while !seen.iter().any(|e: &serde_json::Value| e["ev"] == "room") {
        seen.push(p.next_event(SECS));
    }
    assert!(!seen.iter().any(|e| e["ev"] == "message"), "{seen:?}");
    let m = p.wait_for("message", SECS);
    assert_eq!(m["text"], "welcome", "{m}");
    // It printed once.
    p.send(r#"{"op":"status","id":"s","group":"nowhere"}"#);
    loop {
        let e = p.next_event(SECS);
        assert_ne!(e["ev"], "message", "{e}");
        if e["id"] == "s" {
            break;
        }
    }
}

#[test]
fn pipe_reports_a_room_whose_name_never_comes() {
    let (_s, _home, mut p) = pipe_in_a_room_without_its_name();
    // Well before the next idle sync, a minute away.
    let room = p.wait_for("room", SECS);
    assert_eq!(room["group"], "a chat", "{room}");
}

#[test]
fn pipe_reports_a_room_that_waits_for_its_name_before_it_quits() {
    let (_s, _home, mut p) = pipe_in_a_room_without_its_name();
    std::thread::sleep(Duration::from_millis(500));
    p.send(r#"{"op":"quit"}"#);
    let room = p.wait_for("room", SECS);
    assert_eq!(room["group"], "a chat", "{room}");
    p.exit(Duration::from_secs(5));
}

#[test]
fn pipe_prints_lines_stored_but_unread_once_at_start() {
    let (_s, home, ada, bo) = demo_room();
    // Bo writes and sends a file while Ada's pipe is not running.
    let mut pb = PipeProc::start(&bo);
    pb.wait_for("ready", ANSWER);
    pb.send(r#"{"op":"send","group":"Demo","text":"while you were away"}"#);
    pb.wait_for("sent", ANSWER);
    let (path, _) = random_file(home.path(), "notes.bin", 1000);
    pb.send(&send_file_line("f", &path));
    let file = pb.wait_for("sent_file", SECS)["file"]
        .as_str()
        .unwrap()
        .to_string();
    pb.send(r#"{"op":"quit"}"#);
    pb.exit(Duration::from_secs(5));
    // `sync` stores both lines in Ada's profile and marks neither read.
    let o = run(&ada, &["sync"]);
    assert!(out(&o).contains("bo: while you were away"), "{}", out(&o));
    let mut p = PipeProc::start(&ada);
    assert_eq!(p.next_event(SECS)["ev"], "ready");
    p.send(r#"{"op":"status","id":"s","group":"Demo"}"#);
    let m = p.next_event(SECS);
    assert_eq!(m["ev"], "message", "{m}");
    assert_eq!(m["from"], "bo", "{m}");
    assert_eq!(m["text"], "while you were away", "{m}");
    let f = p.next_event(SECS);
    assert_eq!(f["ev"], "file", "{f}");
    assert_eq!(f["file"], file.as_str(), "{f}");
    assert_eq!(f["name"], "notes.bin", "{f}");
    assert_eq!(p.next_event(SECS)["id"], "s", "the answer comes after");
    p.send(r#"{"op":"quit"}"#);
    p.exit(Duration::from_secs(5));
    // A second start prints neither again.
    let mut again = PipeProc::start(&ada);
    again.wait_for("ready", ANSWER);
    assert_eq!(count_for(&mut again, "message", 2), 0, "printed again");
    again.send(r#"{"op":"status","id":"s","group":"Demo"}"#);
    let e = again.next_event(SECS);
    assert_eq!(e["id"], "s", "nothing before the answer: {e}");
}

/// A listener on `port` with the certificate of the server whose data is
/// in `dir`: it answers each Hello with `HelloOk` and then never answers
/// anything else, keeping the connection open. Gives the number of
/// connections it said hello on.
fn hello_then_silent(
    dir: &std::path::Path,
    port: u16,
) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
    use socketchat_proto::msg::{from_body, to_frame, ClientFrame, ServerFrame};
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let acceptor = socketchat_server::tls::acceptor(dir).unwrap();
    let listener = blackhole(port);
    listener.set_nonblocking(true).unwrap();
    let hellos = std::sync::Arc::new(AtomicUsize::new(0));
    let seen = hellos.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            while let Ok((tcp, _)) = listener.accept().await {
                let (acceptor, seen) = (acceptor.clone(), seen.clone());
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut dec = socketchat_proto::FrameDecoder::default();
                    let mut buf = vec![0u8; 4096];
                    loop {
                        while let Ok(Some(b)) = dec.next_frame() {
                            if let Ok(ClientFrame::Hello { version }) = from_body::<ClientFrame>(&b)
                            {
                                seen.fetch_add(1, SeqCst);
                                let ok = to_frame(&ServerFrame::HelloOk { version }).unwrap();
                                if tls.write_all(&ok).await.is_err() || tls.flush().await.is_err() {
                                    return;
                                }
                            }
                        }
                        match tls.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => dec.push(&buf[..n]),
                        }
                    }
                });
            }
        });
    });
    hellos
}

/// Server B stops, and a listener with its certificate takes its port: it
/// says hello and then answers nothing. The pipe keeps trying B apart from
/// the loop, and the room on A is never held up by those tries: over about
/// 15 s, each of Ada's messages prints within 3 s, and at most one waits
/// longer than 300 ms (a message prints within milliseconds otherwise).
#[test]
fn pipe_is_not_held_up_by_a_server_that_says_hello_then_nothing() {
    let (_a, _home, ada, bo) = demo_room();
    let mut b = server();
    let link = server_invite(&b);
    let port = port_of(&link);
    let o = run(&bo, &["join", &link]);
    assert!(o.status.success(), "{}", out(&o));
    let o = run(&bo, &["new", "Solo"]);
    assert!(o.status.success(), "{}", out(&o));
    let mut p = PipeProc::start(&bo);
    p.wait_for("ready", ANSWER);
    p.send(r#"{"op":"status","group":"Solo"}"#);
    p.wait_for("status", SECS);
    stop_server(&mut b);
    let hellos = hello_then_silent(b.dir.path(), port);
    let d = p.wait_for("disconnected", SECS);
    assert_eq!(d["server"], format!("127.0.0.1:{port}").as_str(), "{d}");
    let mut waits = Vec::new();
    for n in 1..=5 {
        let text = format!("ping {n}");
        let o = run(&ada, &["send", "--group", "Demo", &text]);
        assert!(o.status.success(), "{}", out(&o));
        let sent = Instant::now();
        let end = sent + Duration::from_secs(3);
        let m = loop {
            let e = p.next_event(end.saturating_duration_since(Instant::now()));
            assert_ne!(e["ev"], "reconnected", "B never signs anyone in: {e}");
            if e["ev"] == "message" {
                break e;
            }
        };
        waits.push(sent.elapsed());
        assert_eq!(m["text"], text.as_str(), "{m}");
        std::thread::sleep(Duration::from_secs(2));
    }
    let tried = hellos.load(std::sync::atomic::Ordering::SeqCst);
    println!("waits: {waits:?}; B said hello {tried} times");
    assert!(tried > 0, "the pipe never tried B again");
    let slow = waits
        .iter()
        .filter(|w| **w > Duration::from_millis(300))
        .count();
    assert!(slow <= 1, "{slow} messages waited over 300 ms: {waits:?}");
}
