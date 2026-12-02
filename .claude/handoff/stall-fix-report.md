# Stall fix: a slow or silent server holds up its own rooms only

Branch `stall-fix`. Not pushed, merged or tagged. No new crates, no Cargo.toml or Cargo.lock change. Toolchain 1.98.1.

Commits on top of the RED commit d09e463:

| Commit | What |
|---|---|
| 7f83893 | core, pipe, chat screen: the fix, the three un-ignored tests, five new tests |
| 5f8e006 | docs: pipe.md, contracts (Failure rows, attacker tables, proof rows naming 7f83893, open item narrowed), CHANGELOG `## Unreleased` |
| 4d9ecbe | chat screen follow-ups: words that come back to the box go after words already there (tests first) |

## Design and why

The shape from the brief, with one change to how the request deadline is measured.

1. **Quiet limit per request, not a fixed short total** (`net.rs`, `Conn::request`). A request now fails when it reads **no byte at all** from its server for `QUIET` = 2 s. The reader task stamps every read (`Heard`). Two refinements keep slow but honest links working:
   - any byte read (reply or push) starts the 2 s again, so a 900 KiB fetch page (the server's `REPLY_BYTES`) on a slow link still arrives;
   - the 2 s start only once the request could have crossed a 128 kbit/s uplink (`SLOW_UPLINK` = 16 KiB/s), so a large post on a slow uplink is not cut while the server is still receiving it.
   The total cap stays `REQUEST_TIMEOUT` 30 s (raised to allowance + 2 s for a very large body).
   Why not a fixed 2 s total, as the brief's shape suggests: a fixed 2 s total cuts any reply larger than about 450 KB on a 2 Mbit/s link. A client catching up a room would then time out, reconnect and time out again without end. The tests below show both refinements are needed: with either one taken out, its test fails at 2.00 s.
2. **A missed quiet limit counts as a lost connection** (`Link::lose`): alive goes false, every pending request ends `Disconnected`, pushes end, and the reader and writer tasks are aborted, so a socket a silent server holds open is not leaked. Dropping a `Link` also aborts its reader; the writer is aborted only when the link is dead, so a live connection still closes politely. Core's existing `connection_lost` path then drops the server from the sync (`Event::Disconnected`), and the pipe's `Links` and the screen's new `Redial` try it again apart from the loop.
3. **Whole-handshake limit** (`open_upto`): one deadline covers TCP connect, TLS and the `HelloOk` read, including the second try at an older protocol version. The per-stage 10 s limits and the per-read 10 s are gone. `Limits.open` is 2 s (`QUICK_OPEN`) for connections opened inside a sync or command, and 10 s (`OPEN_LIMIT`) for `Client::dial` (background tries), for a join (`redeem`, repin), and in patient mode.
4. **File transfers** (`FileBegin`, `FileChunk`, `FileEnd`, `FileGet`, `FileDone`) keep the old fixed 30 s with no quiet limit, as the brief asks.
5. **One-shot CLI commands keep the old limits**: `Client::set_patient(true)` in `main.rs` for `send`, `log`, `sync`, `status`, `invite`, `invites`, `topic`, `new`, `servers` and `join`. Each gets 10 s to open and 30 s per request with no quiet limit. Nothing else waits on a one-shot command, and this avoids failing a one-shot command on a very slow network. `join` calls `set_patient(false)` before it starts the chat screen. The pipe and the chat screen use the default, `Limits::QUICK`.
6. **Chat screen retries in the background** (`crates/socketchat-tui/src/run/redial.rs`, which copies the pipe's `Links` pattern):
   - `Screen::sync` calls `sync_except(skip)`. `skip` lists the servers that are down **and** have a try under way, so a server that just dropped, with no try yet, still gets one inline try at 2 s.
   - The loop calls `s.redial()` every turn after the first sync and selects on `s.redial.next()`, then calls `Screen::reached`, which adopts the connection and syncs.
   - The header's `connected` comes from `Screen::online()`: every server in `links()` is alive (true before the first sync). `report()` and `dropped.rs` keep the old `client.connected()` rule. Switching them to `online()` made `servers_list_and_forget_by_number` fail, because unrelated errors were replaced by the offline note.
7. MLS and store changes stay single-threaded and in the same order. Concurrency exists only in background dials, which already existed in the pipe. Timeouts surface at request boundaries exactly as the old 30 s timeout did.
8. `outcome-unknown` stays honest. A quiet-limit miss returns `NetError::Timeout`, and other requests on the killed link return `Disconnected`; `post_outcome_unknown` maps both to unknown. A request too large to encode is now refused up front as `Unexpected`, before anything goes out. Before, the writer task broke and the link died.

## Deadlines and why

| Limit | Value | Why safe for slow, honest networks | Test margin |
|---|---|---|---|
| `QUIET` | 2 s with no byte after the request could have arrived | Fires only on total silence. Large replies keep it alive byte by byte, and large requests get upload time at 128 kbit/s first. An honest server answers small requests in one RTT plus milliseconds. | measured 2.004 to 2.012 s against the 3 s test limit |
| `QUICK_OPEN` | 2 s for TCP + TLS + HelloOk, inside a sync or command | Three round trips fit up to about 660 ms RTT. A network slower than that misses it inline, but the background try (10 s) then gets in, and one-shot commands use 10 s. | 2.006 s vs 3 s |
| `OPEN_LIMIT` | 10 s whole opening: background dial, join, one-shot | Same total as the old per-stage limit, now covering the whole opening | n/a |
| `REQUEST_TIMEOUT` | 30 s cap (file transfers and one-shot: fixed, no quiet limit) | unchanged | n/a |
| `SLOW_UPLINK` | 16 KiB/s allowance before the quiet limit starts | A 1 MiB post gets 64 s; a request of a few hundred bytes gets about 0 | n/a |

## Changes per file

- `crates/socketchat-core/src/net.rs`: `Limits` (`QUICK`, `PATIENT`), `OPEN_LIMIT`, `QUICK_OPEN`, `QUIET`, `SLOW_UPLINK`, `file_transfer`, `Heard`, and `Link` gains `heard`, `reader`, `writer` plus `lose()` and `Drop`. `open()` lost its per-stage timeouts. `open_upto(.., limit)` applies one overall deadline. The writer channel now carries encoded bytes. `Conn::connect_with`, `limits`, `set_limits`. `Conn::request` has the quiet loop. `connect` and `connect_upto` keep their signatures and use `QUICK`.
- `crates/socketchat-core/src/client.rs`: `limits` field (default `QUICK`), `set_patient`, `conn_within`. `dial` uses `OPEN_LIMIT`; join (redeem and repin) uses `OPEN_LIMIT`.
- `crates/socketchat-tui/src/run.rs`: `redial` and `synced` fields; `online()`, `redial()`, `reached()`. `sync()` uses `sync_except(redial.skip)`. The loop calls `redial()` every turn and has a `redial.next()` select branch. The header uses `online()`.
- `crates/socketchat-tui/src/run/redial.rs` (new) and `run/tests/stalls.rs` (new: 2 tests).
- `crates/socketchat/src/main.rs`: `set_patient(true)` for one-shot commands and join, and `false` before the chat screen.
- `crates/socketchat-testkit/src/lib.rs`: `TrickleProxy` (passes server bytes slowly).
- Tests: `#[ignore]` removed from the three stall tests (servers.rs, pipe.rs). New tests in servers.rs (`a_slow_link_that_keeps_sending_is_not_cut_off`), net.rs (`a_large_request_on_a_slow_uplink_is_not_cut_off`, `a_silent_server_loses_the_connection_after_the_quiet_limit`) and tui stalls.rs (2).
- Docs (5f8e006): docs/pipe.md (connection paragraph, attacker table, gaps), docs/contracts/pipe-mode.md (Failure rows for unreachable, start, slow/silent, new one-shot row, unheld send; attacker table; gaps; proof row 155 reworded; 8 new proof rows; open items narrowed), CHANGELOG.md `## Unreleased` / Security.
- Follow-ups (4d9ecbe): run.rs gains `NOT_SENT_AFTER`, `BACK_AFTER` and `error_line()` (taken out of `report()`). The generic `Err(e)` branch of `send_text` appends to a non-empty box and shows the error line plus `BACK_AFTER`. `Event::NotSent` for the open room appends to a non-empty box and says `NOT_SENT_AFTER`. Existing test `a_text_not_sent_comes_back_to_the_box` encoded the old drop; its last assertion now expects `typing\nanother` and `NOT_SENT_AFTER`. Contract row on box words and a CHANGELOG Unreleased "Changed" entry were updated.

## GREEN evidence (measured)

| Test | Before (RED) | After |
|---|---|---|
| `a_silent_server_does_not_hold_up_a_sync_of_the_others` | 30.0 s | 2.004 s (re-runs 2.006, 2.005, 2.005) |
| `a_server_slow_to_say_hello_does_not_hold_up_a_sync_of_the_others` | 75.0 s | 2.006 s (re-runs 2.006, 2.005, 2.006) |
| `pipe_keeps_rooms_and_commands_moving_while_a_connected_server_goes_silent` | message 30.0 s | message 2.004 s, status 1.07 ms, `disconnected` named B (re-runs 2.012 s/2.8 ms, 2.007 s/2.5 ms, 2.006 s/0.9 ms) |
| `a_silent_server_holds_up_only_its_own_rooms_on_the_chat_screen` (new) | run against the old screen code with the new core: second sync 2.01 s, header not offline (FAILED) | first sync 2.005 s, second 2.5 ms, header offline |
| `the_chat_screen_takes_a_server_back_once_it_answers` (new) | n/a (uses new API) | pass |
| `a_silent_server_loses_the_connection_after_the_quiet_limit` (new) | n/a | Timeout at 2.002 s, link dead, pushes end |
| `a_slow_link_that_keeps_sending_is_not_cut_off` (new) | probe with byte reset removed: cut at 2.00 s, link dead (FAILED) | sync 5.94 s, all 8 texts, link alive |
| `a_large_request_on_a_slow_uplink_is_not_cut_off` (new) | probe with upload allowance removed: Timeout at 2.00 s (FAILED) | answered after 3.84 s, link alive |
| follow-up tests `text_that_fails_to_send_goes_after_words_already_in_the_box`, `a_held_text_not_sent_goes_after_words_already_in_the_box` | box kept only `draft words` / `new words` (FAILED) | pass |

The chat-screen test is at screen level (`Screen::sync`, `Screen::reached`, `view().connected`). It does not drive the terminal loop's select branch; the contract marks that branch UNKNOWN.

## Suite, clippy, fmt

- Before commit 7f83893: `cargo fmt --all --check` OK; `cargo clippy --locked --workspace --all-targets -- -D warnings` clean (also clean with `--all-features`); `cargo test --locked --workspace`: 1,224 passed, 0 failed, 0 ignored across 55 test binaries, exit 0.
- Before 4d9ecbe: fmt OK, clippy clean, 1,226 passed, 0 failed, 0 ignored across 55 binaries, exit 0.

## Flake runs

Three extra runs of the three stall tests and the whole pipe suite: all passed (pipe 39/39 each run, about 36 s each). Times are in the table above.

One flake seen once, not in the stall tests: `a_new_text_stopped_behind_two_held_texts_keeps_both_words` (socketchat-tui) failed its setup check `held(g) == 2` at run.rs:2510 while the flake runs loaded the machine. That check runs before any code changed here. The test passed alone right after. It sleeps the room's wait plus 1 s, so it is timing-sensitive under load.

## Proof rows changed (docs/contracts/pipe-mode.md)

- Row 155 (listener that never sends a byte) no longer points at the open item; it points at the new rows.
- New PROVEN rows citing 7f83893: core silent sync; slow HelloOk; pipe silent server; quiet limit drops the connection; slow link and slow uplink not cut off; chat screen silent server; chat screen takes a server back.
- New UNKNOWN row: the chat screen's terminal loop waits on the tries beside keys and pushes (code only).
- Open item "A slow or silent server stalls every room" narrowed to "A server that keeps answering, but slowly, still holds up every room". "A packet-dropping server at start" changed from 10 s to 2 s per such server.

## Concerns

1. **Residual attack, documented as the open item.** Syncs still run servers one after another. A server that trickles a byte at least every 2 s holds every room up to 30 s per request, after each reconnect too. One that answers each request just inside 2 s adds up to 2 s per request, a few per room per sync. Sign-in after a background try (`adopt`) runs in the loop under the same limits. Closing this needs concurrent per-server network phases with ordered apply; that is a large client.rs refactor and was not attempted.
2. **A 2 s silence drops honest connections in rare cases**: bufferbloat RTT over 2 s, or TCP retransmit backoff on a lossy link. The result is `disconnected`, a background reconnect within about 1 s, and `outcome-unknown` for a send in flight. A request with a large body to a silent server waits its upload allowance first (about 3 s for 50 KB, plus 2 s).
3. **Public API**: `Conn::connect` and `connect_upto` now use `Limits::QUICK` (2 s open, quiet limit). Before they had 10 s per stage and 30 s per request. Server and testkit tests pass. New public items: `net::Limits`, `QUIET`, `QUICK_OPEN`, `OPEN_LIMIT`, `Conn::connect_with`, `Conn::limits`, `Conn::set_limits`, `Client::set_patient`.
4. **Chat screen `/join`** uses the 10 s opening, so a join to a silent server can block the screen loop for up to 10 s (it was 10 s or more before). It is a person's deliberate action on a server not yet in the profile.
5. **Header cost**: `Screen::online()` calls `client.links()` on every draw, which reads the store's server list. That is cheap with a few servers but not measured.
6. **Stray build copy**: during the flake runs I copied `target/debug/deps` to `target/flake` by mistake (1.7 GB, gitignored, logged in ~/.claude/file-ops.log.jsonl). The command guard blocked `rm -rf`. Please delete `target/flake` by hand.
7. Living docs (WORKSTATE etc.) were not touched.

# Fix round 1

Commits on top of 4d9ecbe; not pushed, merged or tagged; no new crates, no lockfile change; no build copies made (the `target/flake` copy from the first round is still there for you to delete).

| Commit | Items |
|---|---|
| f63b393 | 1 (bytes counted off TCP), 2 (sign-in in the background try, backoff with jitter), 4 (pipe test asserts `disconnected` names B) |
| e6f2cac | 3 (server cleanup in batches on a blocking thread) |
| 8c53c9e | 5 (held text in another room is named and kept for Up), 9 (older words above newer) |
| 8b08729 | docs: 6, 7, 10, CHANGELOG split, "2 seconds once" sentences, trade-off rows, proof rows |

## Item 1: the quiet clock counted TLS records, not bytes

- Fix: `Stamped` wraps the `TcpStream` under `TlsConnector` and stamps `Heard` on every raw read that returns bytes. `Heard` is made before the handshake and moved into `Link`; the reader task no longer stamps.
- RED: `a_slow_link_that_keeps_sending_is_not_cut_off` at 1 KiB per 250 ms, two 15 KB texts, joins and setup through the same relay. The connection dropped, with the sync returning after 3.52 s.
- GREEN: sync 15.18 s, connection alive, both texts in. The three extra runs took 15.17, 15.14 and 15.13 s. The reviewer measured 15.2 s on main.
- "Any byte from the server starts the 2 seconds again" is true again, so the sentence stays. The contract now says bytes are counted off TCP.

## Item 2: a server that opens fine and then goes silent

- Fix, sign-in: `Client::dial` now signs in with every key in the background task (`SignIn::on`, the same refusal rules as before). `Dialed` carries the keys tried, and `adopt` signs in only with keys added since the try began.
- Fix, backoff: `socketchat_core::retry::Backoff`, used by the pipe's `Links` and the screen's `Redial`. The wait is 1 s after the server goes down and doubles after each failed try, up to 60 s. Each wait is 0.8 to 1.2 times its base (from `OsRng`). A drop within 60 s of connecting counts as a failed try; staying up 60 s resets the count.
- RED: `pipe_is_not_held_up_by_a_server_that_says_hello_then_nothing` (new; uses a listener with B's certificate that answers Hello and nothing else). Four of five messages waited 0.74 to 0.86 s. A 1 s threshold passed on the old code, so the threshold is 300 ms; messages print in microseconds otherwise.
- GREEN: waits from 0.013 ms to 7 ms over four runs; B was said hello to 2 or 3 times in about 15 s.
- Unit tests `retry::tests` (3) cover the doubling, the jitter range and the quick-drop rule.
- What stays true: a server that lets a try sign in and then goes quiet on the sync still costs 2 s, after a wait that doubles each time. The docs now say so and no longer say "2 seconds once".

## Item 3: server cleanup

- Fix: `retention::sweep` deletes 500 rows per batch and takes the lock per batch. Log batches go by rowid with each room's byte count, one transaction per batch. Welcomes, joins, invites and mailboxes are deleted by rowid subselect. Rooms and files are deleted one per lock. After each batch it sleeps 2 ms. The hourly task runs it via `spawn_blocking`; `sweep_now` stays synchronous.
- Why the pause: with batches alone, the slowest request still waited 0.88 s. Probes showed no batch over 50 ms and a 0.6 ms checkpoint, so waiters were losing the unfair std mutex to the sweep thread, which re-took it at once.
- RED: `requests_are_answered_while_the_sweep_runs` (new, `crates/socketchat-testkit/tests/sweep.rs`: 2,000,000 expired entries, a probe signing in with unknown keys in a loop). The slowest request waited 1.99 s, the whole sweep.
- GREEN: slowest 77, 92, 111, 109 and 57 ms over five runs, with 37,000 to 47,000 requests answered during each sweep.
- Cost: the sweep of 2M rows now takes 15 to 17 s instead of 2 s, on a background thread once an hour.
- Remaining: a room deleted whole (nobody left in it) still goes in one transaction.
- Trade-off rows say: an honest server that sends nothing for 2 s drops its clients, who come back on their own after 1 s or more, and a send in flight answers outcome-unknown.

## Item 4

`pipe_keeps_rooms_and_commands_moving_while_a_connected_server_goes_silent` now asserts a `disconnected` event whose `server` is `127.0.0.1:<relay port>`. It passed in all runs, and the proof row says "asserted since f63b393".

## Item 5 and item 9

- The screen has no per-room drafts. So for a held text that ends `NotSent` in a room that is not open, the status line names the room and quotes the first line (40 characters): `Not sent in Back room, because the people there changed while it waited: "…". Open Back room and press Up to get it back.` The words are also added to that room's Up lines (`App::keep_for_up`); the open room's box is not touched.
- In the open room with words in the box, the held text now goes above them (`NOT_SENT_ABOVE`), since it is older.
- RED and GREEN:
  - `a_text_not_sent_comes_back_to_the_box` had `typing\nanother` on top-down order; it now gets `another\ntyping`.
  - `a_held_text_not_sent_goes_above_words_already_in_the_box` (renamed from `..._goes_after_...`): same reversal.
  - `a_held_text_not_sent_in_another_room_is_named_and_kept_for_up` (new): failed on the old status line; it now passes, and Up brings the words back.
- CHANGELOG "Changed" says exactly this.

## Items 6, 7, 10 and the CHANGELOG split

- Item 6: pipe.md and the contract say that a non-file request of a few hundred KB on an uplink under 128 kbit/s can run past its upload time plus 2 s and is cut off.
- Item 7: pipe.md and the contract say that lossy or congested links see more `disconnected`/`reconnected` and more `outcome-unknown` than before.
- Item 10: the one-shot row says the opening now has one overall 10 s limit; before, TCP, TLS and each `HelloOk` read had 10 s each.
- The CHANGELOG Security entry is now three bullets: what changed, the limits, what remains.

## Gates

- Before f63b393: fmt OK, clippy clean, workspace 1,230 passed, 0 failed, 0 ignored (55 binaries). In the three extra runs, every listed test passed except one failure of `pipe_invite_lets_a_new_member_in_verified` in extra run 3. The grep kept no panic text, so the cause is unknown. It then passed 6 times alone and in 3 more full pipe-suite runs (40/40 each), and in the next gate's suite run and its three extra runs.
- Before e6f2cac and 8c53c9e (one gate over the final tree, which includes both): fmt OK, clippy clean, workspace 1,232 passed, 0 failed, 0 ignored (56 binaries). Three extra runs of the stall tests, the new tests (slow link, slow uplink, quiet limit, sweep, chat screen) and the pipe suite all passed. The tree of e6f2cac alone, without 8c53c9e's chat-screen change, was not gated separately.
- Extra-run times:
  - core silent: 2.003 to 2.007 s;
  - slow hello: 2.003 to 2.005 s;
  - pipe silent: message 2.003 to 2.009 s, status 0.85 to 1.11 ms;
  - quiet limit: 2.001 to 2.003 s;
  - slow uplink: 3.86 to 3.94 s.

## Concerns after round 1

1. The pipe suite failure seen once (`pipe_invite_lets_a_new_member_in_verified`) is unexplained; it could be load timing or a 2 s cut under 40 parallel tests. The next two gates did not show it.
2. A server that answers sign-in and then goes silent on the sync still costs the loop 2 s per adopt. Backoff spreads that out, and it is documented; closing it needs the concurrent per-server sync from the open item.
3. The sweep test takes about 20 s, and the slow-link test about 35 s.

# Re-review of round 1 (diff 4d9ecbe..8b08729)

All nine items from review round 1 are addressed, and the diff adds no new breakage that blocks a merge. Checked on Linux (x86_64, 4 cores) with toolchain 1.98.1: fmt clean, clippy clean, workspace 1,231 passed, 0 failed, 0 ignored across 56 binaries. The builder's 1,232 includes `a_mode_that_cannot_change_is_a_warning`, which runs on macOS only.

| Item | Verdict | Where |
|---|---|---|
| 1. Quiet clock counted TLS records | ADDRESSED | `Stamped` under TLS stamps each raw TCP read (crates/socketchat-core/src/net.rs:234, wired at :351); the reader task no longer stamps. `a_slow_link_that_keeps_sending_is_not_cut_off` at 1 KiB per 250 ms: sync 15.12 to 15.13 s over three runs, connection up. |
| 2. Hello-then-silent server cost 2 s of every 3 s | ADDRESSED | Sign-in runs in the background try (`SignIn`, client.rs:386, :419; `dial` :1460; `adopt` signs in only with keys added since, :1486). `retry::Backoff` (retry.rs:24) is used by the pipe (pipe/mod.rs:129) and the chat screen (run.rs:372). `pipe_is_not_held_up_by_a_server_that_says_hello_then_nothing`: waits 0.03 to 4 ms over three runs, B said hello to 2 or 3 times. Docs no longer say "once". |
| 3. Retention sweep held the DB mutex | ADDRESSED | Batches of 500 with a 2 ms pause (retention.rs:18, :23, :112, :150), hourly run on `spawn_blocking` (server lib.rs:311). All swept tables are rowid tables and `log.mls` is NOT NULL, so the rowid batching matches the old statements. `requests_are_answered_while_the_sweep_runs`: slowest request 155 to 181 ms over three runs (limit 300 ms), sweep 19 to 21 s. Trade-off stated in the Failure row (contract line 119). |
| 4. PROVEN row without an assertion | ADDRESSED | `disconnected` with `server` = B asserted (crates/socketchat/tests/pipe.rs:1556). |
| 5. CHANGELOG said a held text in another room returns to the box | ADDRESSED | Status line names the room and quotes the words, `App::keep_for_up` keeps them for Up (run.rs:829, app.rs:1213); CHANGELOG line 9 matches. |
| 6. Large non-file requests on slow uplinks | ADDRESSED | docs/pipe.md:91, contract line 119. |
| 7. More disconnects and outcome-unknown on lossy links | ADDRESSED | docs/pipe.md:91, contract line 119, CHANGELOG line 15. |
| 8. Older words above newer | ADDRESSED | run.rs:838. Every path that puts words back traced: older words end above newer in each. |
| 9. One overall 10 s CLI opening | ADDRESSED | Contract line 120. |

Extra runs (three each): pipe suite 40/40; core silent sync 2.010 to 2.011 s; slow hello 2.010 s; chat screen first sync 2.013 to 2.017 s, second 9 to 11 ms; quiet limit 2.001 s; slow uplink 5.02 to 5.04 s (3.84 to 3.94 s on the builder's machine; still under its limit).

Minor findings in the diff, none blocking:

- CHANGELOG line 15 says Socketchat gives a server 2 seconds to open a connection; the background try gets 10 seconds. docs/pipe.md says both.
- Contract line 221 says the sweep was measured over four runs; the report above lists five.
- `quota::sweep_counts` still deletes its two counter tables in one statement each. Those tables are bounded by the quota window, so this is small.
- No test checks rooms' byte counts after a sweep that spans several 500-row batches; `expired_messages_free_space` covers the single-batch case.
- `Client::dial` returns no try when reading pending joins fails (`sign_in_keys(..).ok()?`), so such a server is not retried until the next loop turn.
- In the chat screen, a held text for a room that no longer has a summary says "Open this room and press Up", which a person cannot act on.

# Flaky test: pipe_invite_lets_a_new_member_in_verified

Cause: a race in the test, not in socketchat. When a join needs someone to let the joiner in, `socketchat join` syncs three times before it exits (`sync_and_report`, crates/socketchat/src/main.rs:913). Under load, Ada's pipe sometimes lets Bo in before those syncs end, so the join itself prints "You joined Demo", and every later `socketchat sync` prints nothing. The test read only the later syncs, so after 20 tries it failed at the assertion with an empty message, which is why no panic text was kept.

Evidence: 0 of 20 runs failed alone, 1 of 120 with 8 copies at once, 4 of 300 with 12 at once. With each step's output printed, all four failures showed the join's output containing "You joined Demo. The person who invited you is verified.", every sync after it empty, and Ada's pipe printing the expected `joined` event.

Fix: the test reads the join's output first and syncs only while that has not said Bo is in. After the fix: 300 of 300 passed with 12 at once.

A separate failure appeared once with 8 copies at once: "server did not start" in `server_with_config` (crates/socketchat/tests/common/mod.rs:97). `free_port` binds port 0 and lets it go before the server binds it, so another test can take it first. Same class as the known port reuse in `restart_server` and `blackhole`.
