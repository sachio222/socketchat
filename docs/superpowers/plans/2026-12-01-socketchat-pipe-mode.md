# Socketchat pipe mode Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add `socketchat pipe`, a long-running command that opens a profile once, stays connected, and exchanges one JSON object per line (commands on stdin, events on stdout), and publish a SHA-256 for each Linux binary in releases.

**Architecture:** A new `pipe` module in the `socketchat` binary crate. A `protocol.rs` file holds the serde types for commands and events; `pipe.rs` runs one tokio loop that selects between a line from stdin and `Client::wait(IDLE_PIPE)`, then calls `Client::sync()` and turns `Client::take_events()` into JSON events. No change to `socketchat-core`'s API is planned; if a task needs one, it adds the smallest public method and a core test for it.

**Tech Stack:** Rust 1.98.1, tokio (already a dependency), serde and serde_json (workspace dependencies already in the lockfile), clap, the existing CLI integration test harness in `crates/socketchat/tests/`.

**Spec:** `/Users/jupiter/dev/agent_workspaces/Main/01 Projects/GitHub Pinned/notes/site/socketchat.org/docs/specs/2026-12-01-ephemeral-chat-design.md`, section 6.2, and section 12 (binary checksum). This is plan 1 of 3; the relay and the `/ephemeral/` page have their own plans and consume the protocol defined here.

## Global Constraints

- Toolchain pinned by `rust-toolchain.toml` (1.98.1). Every command uses `--locked`.
- No new crates: `serde` and `serde_json` already sit in the workspace `Cargo.toml`; add them to `crates/socketchat/Cargo.toml` as `.workspace = true` only. `cargo deny check` and `sh scripts/crate-age-check.sh` must still pass.
- Tests come first in every task (CONTRIBUTING.md: "Write tests first").
- stdout carries only JSON event lines, one per line, UTF-8, `\n` endings. Human text, progress and warnings go to stderr or into `warning` events, never as bare stdout lines.
- Bad input never ends the process: a malformed line or an unknown op answers an `error` event and the loop continues. The process exits 0 on stdin EOF or `{"op":"quit"}`.
- Everything that happens is delivered at once: messages, files, join requests, joins and leaves, and room changes reach the loop by server push and are printed as soon as `sync` has read them (Jake, 2026-12-01: no waiting for anyone else to be active). Only a quiet room waits: `IDLE_PIPE` is 60 seconds, the safety check-in when nothing happens (spec 6.2).
- A member who was away gets everything missed, in order, on their next sync.
- The passphrase comes from `SOCKETCHAT_PASSPHRASE` or the terminal prompt, as every other profile command does; `pipe` never reads it from stdin, because stdin is the command stream.
- Reader-facing text (CHANGELOG, README, `--help`) follows the `jake-house-writing` skill (`~/.claude/skills/jake-house-writing/SKILL.md`): load it before drafting and run its ship check.

## Protocol (decided here; plans 2 and 3 depend on these exact names)

Every command may carry an `"id"` (any JSON string); every event that answers a command echoes it as `"id"`. Rooms are named by `"group"` and matched by name, ignoring case, through the existing `group_by_name`.

| Command (stdin) | Answer (stdout) |
|---|---|
| `{"op":"send","group":G,"text":T}` | `{"ev":"sent","group":G,"seq":N}` |
| `{"op":"send_file","group":G,"path":P}` | `{"ev":"sent_file","group":G,"file":ID,"name":NAME,"size":BYTES}` |
| `{"op":"save","group":G,"file":ID,"dir":DIR}` | `{"ev":"saved","group":G,"file":ID,"path":PATH}` |
| `{"op":"invite","group":G}` | `{"ev":"invite","group":G,"link":LINK}` |
| `{"op":"status","group":G}` | `{"ev":"status","group":G,"suite":S,"post_quantum":BOOL,"members":[{"name":N,"verified":BOOL,"admin":BOOL,"you":BOOL}]}` |
| `{"op":"remove","group":G,"member":NAME}` | `{"ev":"removed","group":G,"member":NAME}` |
| `{"op":"quit"}` | process exits 0 |

Unprompted events:

| Event | When |
|---|---|
| `{"ev":"ready","name":NAME,"version":VERSION}` | first line, once the profile is open |
| `{"ev":"message","group":G,"from":NAME,"text":T,"at":UNIX,"seq":N,"notice":BOOL}` | `Event::Message` (others' messages and notices) |
| `{"ev":"file","group":G,"from":NAME,"file":ID,"name":NAME,"size":BYTES,"mime":MIME}` | `Event::FileOffered` |
| `{"ev":"joined","group":G,"name":NAME,"verified":BOOL}` | a member appears in `Client::members(g)` who was not there before |
| `{"ev":"left","group":G,"name":NAME}` | a member disappears from `Client::members(g)` |
| `{"ev":"warning","text":T}` | `Event::Warning` |
| `{"ev":"disconnected"}` / `{"ev":"reconnected"}` | `Event::Disconnected` / `Event::Reconnected` |
| `{"ev":"closed","group":G}` | `Event::Closed` or `Event::Left` for a room this profile was in |
| `{"ev":"error","id":ID?,"op":OP?,"code":CODE,"text":T}` | any failure |

`ID` for files is the file id as lowercase hex. Error codes: `bad-json`, `unknown-op`, `missing-field`, `no-such-group`, `no-such-member`, `no-such-file`, `file-too-large`, `not-allowed`, `outcome-unknown`, `failed`. `text` is the human sentence the CLI would print for the same failure.

## Review Focus

- **A message arrives while the pipe is mid-way through answering a command** (for example during a file upload): the message event still prints as soon as that command finishes, not after the next 60 s wait. Test `pipe_message_during_a_command_is_not_held` in Task 4: Bo sends while Ada uploads a 2 MB file; Ada's `message` event follows her `sent_file` within 3 s.
- **stdin closes while a send is in flight** (the page's tab closes): the send finishes or fails, then the process exits 0, and no partial JSON line is printed.
- **A line of 1 MB or more, or invalid UTF-8**: answers `bad-json`, stays alive, memory stays bounded (read lines through a reader capped at 2 MiB per line).
- **A group name that differs only in case or has surrounding spaces**: matched the way `send --group` matches today; no new matching rules.
- **The profile is already open in another app** (profile lock): `pipe` prints one `error` event with code `failed` and the lock sentence, then exits 1, before any `ready`.
- **Two commands sent back to back without waiting**: both are answered, in order, each with its own `id`.

Each item has a test in the task that owns it (Tasks 2 and 4).

## File Structure

- Create `crates/socketchat/src/pipe/mod.rs`: `pub async fn run(c: Client) -> Result<(), Fail>`, the loop.
- Create `crates/socketchat/src/pipe/protocol.rs`: `Command`, `Event` (named `Out` to avoid clashing with `socketchat_core::Event`), `ErrorCode`, parsing and serialising.
- Modify `crates/socketchat/src/main.rs`: `Cmd::Pipe` variant, dispatch, `mod pipe;`.
- Modify `crates/socketchat/Cargo.toml`: `serde.workspace = true`, `serde_json.workspace = true`.
- Create `crates/socketchat/tests/pipe.rs`: integration tests, reusing the helpers in `tests/cli.rs` (move `server()`, `server_invite()`, `run()`, `pass()` into `tests/common/mod.rs` so both files share them).
- Create `scripts/binary-sha256.sh`, modify `.github/workflows/release.yml`.
- Modify `CHANGELOG.md`, `README.md`.

---

### Task 1: Protocol types

**Files:**
- Create: `crates/socketchat/src/pipe/protocol.rs`, `crates/socketchat/src/pipe/mod.rs` (only `pub mod protocol;` for now)
- Modify: `crates/socketchat/src/main.rs` (add `mod pipe;`), `crates/socketchat/Cargo.toml`

**Interfaces:**
- Produces: `pub enum Command { Send{id:Option<String>,group:String,text:String}, SendFile{id,group,path:PathBuf}, Save{id,group,file:String,dir:PathBuf}, Invite{id,group}, Status{id,group}, Remove{id,group,member:String}, Quit }` with `#[serde(tag = "op", rename_all = "snake_case")]`; `pub enum Out` with `#[serde(tag = "ev", rename_all = "snake_case")]` and one variant per event in the tables above, field names exactly as in the tables, `id` skipped when `None`; `pub enum ErrorCode` serialised kebab-case; `pub fn parse(line: &str) -> Result<Command, Out>` (an `Out::Error` with `bad-json`, `unknown-op` or `missing-field`); `pub fn line(out: &Out) -> String` (compact JSON plus `\n`).

- [ ] **Step 1: Write the failing tests** in `protocol.rs` `#[cfg(test)] mod tests`:

```rust
#[test]
fn parses_send_with_id() {
    let c = parse(r#"{"op":"send","id":"7","group":"Ada and Bo","text":"hi"}"#).unwrap();
    assert_eq!(c, Command::Send { id: Some("7".into()), group: "Ada and Bo".into(), text: "hi".into() });
}
#[test]
fn bad_json_and_unknown_op_and_missing_field_are_error_events() {
    assert_eq!(code(parse("not json")), "bad-json");
    assert_eq!(code(parse(r#"{"op":"dance"}"#)), "unknown-op");
    assert_eq!(code(parse(r#"{"op":"send","group":"x"}"#)), "missing-field");
}
#[test]
fn events_serialise_exactly() {
    assert_eq!(line(&Out::Ready { name: "Ada".into(), version: "0.7.0".into() }),
               "{\"ev\":\"ready\",\"name\":\"Ada\",\"version\":\"0.7.0\"}\n");
    assert_eq!(line(&Out::Sent { id: None, group: "g".into(), seq: 4 }),
               "{\"ev\":\"sent\",\"group\":\"g\",\"seq\":4}\n");
}
#[test]
fn error_event_echoes_id_and_op() {
    let e = Out::error(Some("9".into()), Some("save"), ErrorCode::NoSuchFile, "No file with that id.");
    assert_eq!(line(&e), "{\"ev\":\"error\",\"id\":\"9\",\"op\":\"save\",\"code\":\"no-such-file\",\"text\":\"No file with that id.\"}\n");
}
```
(`code` is a test helper returning the `code` string of an `Out::Error`.)

- [ ] **Step 2: Run** `cargo test --locked -p socketchat --bin socketchat pipe::protocol` — expected: FAIL (module empty).
- [ ] **Step 3: Implement** the types and `parse`/`line`/`Out::error`. Telling `unknown-op` from `missing-field`: parse to `serde_json::Value` first, check `op` against the known names, then deserialise.
- [ ] **Step 4: Run** the same command — expected: PASS. Then `cargo clippy --locked -p socketchat --all-targets -- -D warnings` clean.
- [ ] **Step 5: Commit** `pipe: JSON line protocol types`.

### Task 2: The loop, send, incoming messages, errors and exit

**Files:**
- Modify: `crates/socketchat/src/pipe/mod.rs`, `crates/socketchat/src/main.rs` (`Cmd::Pipe` with doc comment "Stay connected and exchange JSON lines on stdin and stdout (for programs, such as a web page or an agent).", dispatched like `Cmd::Sync` through `open()`), `crates/socketchat/tests/common/mod.rs` (shared helpers)
- Test: `crates/socketchat/tests/pipe.rs`

**Interfaces:**
- Consumes: Task 1 (`parse`, `line`, `Out`, `Command`); `open()`, `group_by_name(&Client,&str)`, `Fail` in `main.rs`; `Client::{wait, sync, take_events, send_text, display_name, members}`.
- Produces: `pub async fn run(c: Client) -> Result<(), Fail>`; `const IDLE_PIPE: Duration = Duration::from_secs(60);`; test helper `PipeProc { fn start(home:&Path) -> PipeProc; fn send(&mut self, json:&str); fn next_event(&mut self, within: Duration) -> serde_json::Value; fn wait_for(&mut self, ev:&str, within: Duration) -> serde_json::Value }` in `tests/pipe.rs`.

- [ ] **Step 1: Move** `server()`, `server_invite()`, `run()`, `pass()`, `out()` and `Server` from `tests/cli.rs` into `tests/common/mod.rs` (`pub`), update `cli.rs` to use them, and run `cargo test --locked -p socketchat --test cli` — expected: PASS, unchanged count.
- [ ] **Step 2: Write the failing tests** in `tests/pipe.rs`:
  - `pipe_starts_with_ready_naming_the_profile`: Ada joins a server with `run(..["join", link])`; `PipeProc::start` for Ada; first event is `{"ev":"ready","name":"ada","version":env!("CARGO_PKG_VERSION")}`.
  - `pipe_send_reaches_the_room`: Ada makes room "Demo" and Bo joins it (CLI); Ada's pipe gets `{"op":"send","id":"1","group":"demo","text":"hello Bo"}`; answer is `sent` with `id:"1"`; Bo's `run(["log","--group","Demo"])` prints `ada: hello Bo`.
  - `pipe_reports_a_message_within_seconds_by_push`: Ada's pipe running; Bo runs `send --group Demo "from Bo"`; Ada's pipe yields `{"ev":"message","from":"bo","text":"from Bo",...}` within 3 s of Bo's command returning (proves the server's push wakes the 60 s wait at once; Jake's requirement: incoming chats show with no delay).
  - `pipe_survives_bad_lines`: send `not json`, `{"op":"dance"}`, a 3 MiB line, and invalid UTF-8 bytes; expect error events `bad-json`, `unknown-op`, `bad-json`, `bad-json` in order; then a valid `send` is answered `sent`.
  - `pipe_answers_back_to_back_commands_in_order`: write two `send` lines in one write with ids `a` and `b`; answers arrive `sent a` then `sent b`.
  - `pipe_unknown_group_is_an_error_event`: `send` to group `nope` answers `{"ev":"error","code":"no-such-group",...}`.
  - `pipe_exits_zero_on_eof_and_on_quit`: closing stdin ends the child with status 0 within 5 s; a second child given `{"op":"quit"}` also exits 0.
  - `pipe_exits_one_when_the_profile_is_open_elsewhere`: hold the profile with a first pipe; a second `pipe` on the same home prints one `error` event (code `failed`) and exits 1, with no `ready`.
- [ ] **Step 3: Run** `cargo test --locked -p socketchat --test pipe` — expected: FAIL (`pipe` is not a subcommand).
- [ ] **Step 4: Implement** `Cmd::Pipe` and `run`. Read stdin with `tokio::io::BufReader` and a per-line cap of 2 MiB (discard the rest of an over-long line and answer `bad-json`); `tokio::select!` between the next line and `c.wait(IDLE_PIPE)`; after a wake, `c.sync()` then map `take_events()` to `Out` and print each with one `write_all` + `flush` on locked stdout. Track each group's member names after every sync to emit `joined`/`left` (Task 3 tests them; build the bookkeeping here). On a profile-open failure, print the `error` event before returning `Fail(1, …)`.
- [ ] **Step 5: Run** `cargo test --locked -p socketchat --test pipe` — expected: PASS; then the whole crate `cargo test --locked -p socketchat` — expected: PASS.
- [ ] **Step 6: Unit test** `idle_wait_lets_a_quiet_room_rest` in `pipe/mod.rs`: `assert!(IDLE_PIPE >= Duration::from_secs(60));`. Run, PASS.
- [ ] **Step 7: Commit** `pipe: stay connected and exchange JSON lines`.

### Task 3: Invites, members, status and remove

**Files:**
- Modify: `crates/socketchat/src/pipe/mod.rs`
- Test: `crates/socketchat/tests/pipe.rs`

**Interfaces:**
- Consumes: Task 2 loop; `Client::{invite(Some(gid), false), members, room_suite, mark_verified?, remove_member, details}`; `group_by_name`.
- Produces: handling for `invite`, `status`, `remove`; `joined`/`left` events.

- [ ] **Step 1: Write the failing tests:**
  - `pipe_invite_lets_a_new_member_in_verified`: Ada's pipe sends `{"op":"invite","id":"i","group":"Demo"}`; answer `invite` with a `link` starting `socketchat://`; Bo runs `join <link> < /dev/null`; Ada's pipe emits `{"ev":"joined","group":"Demo","name":"bo","verified":true}` within 5 s of Bo's `join` returning, without any further command (the join request reaches Ada by push); Bo's `sync` then prints "You joined Demo".
  - `pipe_status_names_the_post_quantum_suite`: `status` answers `suite` = `"MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519 (0x004F)"`, `post_quantum: true`, and `members` with Ada `you: true, admin: true`.
  - `pipe_remove_takes_a_member_out`: after Bo joined, `{"op":"remove","group":"Demo","member":"bo"}` answers `removed`; Ada's pipe emits `left` for `bo`; Bo's `sync` reports leaving the room.
  - `pipe_remove_unknown_member_is_an_error`: `member: "zed"` answers code `no-such-member`.
- [ ] **Step 2: Run** `cargo test --locked -p socketchat --test pipe invite status remove` — expected: FAIL.
- [ ] **Step 3: Implement** the three ops. The suite string is the same one `status --group` prints (`crates/socketchat-core/src/client/status.rs`); reuse that formatting, do not copy it. Member lookup for `remove` uses the name matching `invite --group <room> <name>` already uses.
- [ ] **Step 4: Run** — expected: PASS.
- [ ] **Step 5: Commit** `pipe: invites, members, status and remove`.

### Task 4: Files

**Files:**
- Modify: `crates/socketchat/src/pipe/mod.rs`
- Test: `crates/socketchat/tests/pipe.rs`

**Interfaces:**
- Consumes: `Client::{send_file(gid, path, as_is_ok: true), save_file(gid, FileId, dir)}`, `Event::FileOffered`.
- Produces: `send_file` and `save` handling; `file` events; error code `file-too-large` when the server refuses for size.

- [ ] **Step 1: Write the failing tests:**
  - `pipe_file_round_trip`: Ada's pipe `send_file` a 200 KB random file; answer `sent_file` with `size: 204800`; Bo's pipe emits `file` with the same `name`, `size` and an `id`; Bo's pipe `save` into a temp dir answers `saved` with a `path` whose bytes equal the original.
  - `pipe_file_over_the_server_limit_is_refused`: server started with `max_file_mb = 1` (via `server_with_config`); a 2 MB file answers `{"ev":"error","code":"file-too-large",...}` and the pipe keeps running.
  - `pipe_save_unknown_file_is_an_error`: `file: "00"` answers code `no-such-file`.
  - `pipe_message_during_a_command_is_not_held`: while Ada's pipe uploads a 2 MB file, Bo runs `send --group Demo "during"`; Ada's pipe prints `sent_file`, then the `message` from Bo within 3 s of the upload finishing.
- [ ] **Step 2: Run** — expected: FAIL.
- [ ] **Step 3: Implement.** `as_is_ok: true` because a program sends what it was given (the page itself warns about photo metadata). Map the server's size refusal to `file-too-large` by its `CoreError` variant, not by matching text.
- [ ] **Step 4: Run** `cargo test --locked -p socketchat --test pipe` — expected: PASS.
- [ ] **Step 5: Commit** `pipe: send and save files`.

### Task 5: Checksums for the bare Linux binaries in releases

**Files:**
- Create: `scripts/binary-sha256.sh`
- Modify: `.github/workflows/release.yml` (a step in the `host` job, after the release is created, before attestation)

**Interfaces:**
- Produces: release assets `socketchat-<target>.binary.sha256` for `aarch64-unknown-linux-gnu` and `x86_64-unknown-linux-gnu`, each one line `<64 hex>  socketchat`; `scripts/binary-sha256.sh <archive.tar.xz> <out-file>`.

- [ ] **Step 1: Write the check first:** run `sh scripts/binary-sha256.sh` on the v0.6.2 `socketchat-aarch64-unknown-linux-gnu.tar.xz` (download with `gh release download v0.6.2 -p 'socketchat-aarch64-unknown-linux-gnu.tar.xz'` into a temp dir) — expected before the script exists: "No such file".
- [ ] **Step 2: Implement** the script: extract only `*/socketchat` from the archive to a temp dir, write `sha256  socketchat`, exit non-zero if the binary is missing.
- [ ] **Step 3: Verify:** its output for v0.6.2 equals `shasum -a 256` of the extracted binary (the same file the site serves, gunzipped, from `/try/sc/socketchat.gz`).
- [ ] **Step 4: Add the workflow step** in `host`: for each Linux target, run the script on the built archive and upload the result with `gh release upload "$TAG" <file>`. Keep the hand edits listed at the top of `release.yml`, and pin any new action by full commit as `dist-workspace.toml` requires.
- [ ] **Step 5: Run** `sh scripts/workflow-check.sh .github/workflows/*.yml` — expected: "Workflows follow the release rules."
- [ ] **Step 6: Commit** `release: publish a SHA-256 for each Linux binary`.

### Task 6: Docs, changelog and version

**Files:**
- Modify: `CHANGELOG.md` (new `## 0.7.0 - <date>` section replacing `## Unreleased`, keeping its jiff and advisory entries), `README.md` (the agents and scripts paragraph gains `socketchat pipe`), workspace `version` in `Cargo.toml` to `0.7.0`, version-only snapshots (`cargo insta` for `crates/socketchat-tui/tests/snapshots/*` that show the version).

- [ ] **Step 1:** Load `jake-house-writing` and draft the CHANGELOG entry: lead sentence names `socketchat pipe` and who it is for (programs such as a web page or an agent that want to stay connected); list the commands and events by name; say a quiet connection checks in once a minute. Run the ship check.
- [ ] **Step 2:** Bump the version; run `cargo test --locked --workspace`; accept only snapshot changes that differ by the version string (`cargo insta review`), as commit `bc5dac0` did for 0.6.2.
- [ ] **Step 3: Run** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo deny check`, `sh scripts/crate-age-check.sh --since <Cargo.lock from main>` — expected: all clean.
- [ ] **Step 4: Commit** `0.7.0: version, changelog and version-only snapshots`. Tagging `v0.7.0` (which runs the release workflow and the Homebrew publish) is Jake's step; the plan stops here.
