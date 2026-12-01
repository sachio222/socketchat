# Contracts: `socketchat pipe`

Status: in progress on branch `pipe-mode` (plan `docs/superpowers/plans/2026-12-01-socketchat-pipe-mode.md`). Every task updates the proof table.

## 1. Scope

- **Users:** a program that wants to stay connected to Socketchat: the Ephemeral chat page on socketchat.org (through unkernel's pty/pipes) and AI agents or scripts.
- **Use cases:** send and receive messages and files in real time, invite people, see who is in a room, remove someone.
- **Scale:** one process per profile; rooms of up to a few dozen people; messages up to the server's frame limit.
- **Latency:** anything another member does reaches stdout within 3 seconds of the server accepting it (Jake's requirement: no delay). A quiet room checks in every 60 seconds.
- **Out of scope:** reading the passphrase from stdin; running the chat screen at the same time on the same profile (the profile lock forbids it); persistence beyond what the profile already stores.

## 2. Boundary map

| Hop | From | To | Owner |
|---|---|---|---|
| 1 | Program | `socketchat pipe` stdin, one JSON command per line | the program |
| 2 | stdin reader thread | loop, bounded channel (16 lines, 2 MiB per line) | `pipe/mod.rs` |
| 3 | loop | `socketchat-core` `Client` (send, sync, wait, invite, files) | socketchat-core |
| 4 | `Client` | Socketchat server, TLS pinned by certificate fingerprint, MLS inside | socketchat-server |
| 5 | server push | `Client::wait` wakes the loop | socketchat-core |
| 6 | loop | stdout, one JSON event per line | `pipe/mod.rs` |
| 7 | process | exit code (0 normal, 1 failure to open) | `main.rs` |

## 3. Contracts

### API (stdin and stdout)

The command and event tables are the plan's **Protocol** section, which is authoritative; `pipe/protocol.rs` implements it. Rules that hold for every command:

| Rule | Contract |
|---|---|
| Framing | one UTF-8 JSON object per line, `\n` ends it; blank lines are skipped without an event |
| Line limit | 2 MiB; a longer line, invalid UTF-8 or non-JSON answers `bad-json` and the process continues |
| Correlation | a command's `id` (string) is echoed on its answer and on its error |
| Ordering | commands are answered in the order received |
| Unknown | unknown `op` answers `unknown-op`; a missing field answers `missing-field` |
| Exit | stdin EOF or `quit` ends the process with 0 after the command in flight finishes |
| Open failure | one `error` event, code `failed`, then exit 1; no `ready` |

### Data

| Field | Meaning | Type | Owner |
|---|---|---|---|
| `group` | room name, matched ignoring case like `send --group` | string | profile store |
| `seq` | position of a message in its room's log | u64 | server log |
| `at` | when a message was sent, Unix seconds | integer | sender's app |
| `file` | file id, lowercase hex | string | server file store |
| `link` | invite link; **holds a secret**: whoever has it can join | string | inviter's app |
| `verified` | whether this profile verified that member (invite or safety number) | bool | profile store |

### Event (stdout)

| Event | Producer | Delivery | Ordering |
|---|---|---|---|
| `message`, `file` | server log, read by `sync` | at-most-once per process run; the profile marks what it printed as seen (Task 3), so a restart shows only unseen ones again | by `seq` within a room |
| `joined`, `left` | roster diff after each sync and command | at-most-once per change per run; none for the startup snapshot | after the event that caused it |
| `warning`, `disconnected`, `reconnected` | `Client` events | at-most-once per occurrence | as they happen |
| answers (`sent`, `invite`, …) | the loop | exactly one answer per command | command order |

### State

| From | To | Trigger | Who |
|---|---|---|---|
| starting | ready | profile opened, first sync done, `ready` printed | process |
| starting | exited(1) | profile cannot be opened | process |
| ready | ready | command answered, or a wake (push or 60 s) synced | loop |
| ready | exited(0) | stdin EOF or `quit`, after the command in flight | program |

Source of truth: the server's room log for messages and membership; the profile store for names, verification and seen marks. A text the room's rate limit holds (`SendOutcome::Held`) stays in the `Client` and goes out on a later sync; its `sent` answer comes when it goes.

### Failure

| Hop | Failure | Handling | Program sees |
|---|---|---|---|
| 1-2 | malformed or oversized line | discarded, error answered | `error` `bad-json` |
| 3 | unknown room or member | error answered | `no-such-group` / `no-such-member` |
| 3 | file over the server's limit | error answered, loop continues | `file-too-large` |
| 4 | server unreachable | the loop keeps serving stdin and looks again every second; `disconnected` prints once per outage; a command that finds the connection gone prints it too, at once | `disconnected` once |
| 4 | connection drops and returns | the first sync that finds no connection lost prints `reconnected`; each later outage is reported again | `disconnected`, `reconnected`, `disconnected` |
| 4 | held send, outcome 1: it posted | core reports `HeldEnded::Posted{seq}` for that text | `sent` with the posted `seq` |
| 4 | held send, outcome 2: the server refused it, or the room ended | core reports `Refused`; nothing was sent | `error` `not-allowed`, "Not sent: ..." |
| 4 | held send, outcome 3: dropped before any post was tried (the room's members changed; or the connection to that room's own server was lost while it still waited, then `drop_held`) | core reports `NotSent`, or the pipe drops it; nothing was sent and it does not post later | `error` `failed`, "Not sent, because ..." |
| 4 | held send, outcome 4: a post went out and its answer never came | core reports `Unknown`, drops the text and never retries it; it may be in the room | `error` `outcome-unknown`: may or may not have been sent, check the room (`socketchat log`) before sending again |
| 4 | another server fails while this room's text waits or goes | the answer comes from the text's own `HeldEnded`; the pipe and `socketchat send` drop a waiting text only when its own room's server is gone (`Client::protocol_for` is `None`), never because of another server's `disconnected` | `sent` or the text's own error |
| 4 | the server took a text (held or not) but this app could not save its own copy | the answer comes from the seq the server gave; the failed write is a separate `warning` | `sent` with the server's `seq`, then a `warning` |
| 4 | an unheld send fails with the request sent and no answer (timeout, dropped) | the post may have landed | `error` `outcome-unknown` |
| 6 | stdout closed by the reader | write fails; the process ends | — |
| any | send outcome unknown (process killed mid-send, or `outcome-unknown`) | no retry by the pipe; **no idempotency key exists**, so a program that resends may post twice | open item |

### Observability

| Signal | Where |
|---|---|
| Success of a command | its answer event with the same `id` |
| Delivery of others' activity | `message`/`file`/`joined`/`left` events |
| Connection state | `disconnected`/`reconnected` events |
| Errors | `error` events with a code and the CLI's sentence |
| Alerts | none: the program decides what to show |

## 4. Flow

Synchronous for commands (one answered at a time, in order); asynchronous for everything else (server push wakes `Client::wait`, then `sync`, then events). A message arriving while a command runs stays queued in the connection and is printed right after that command's answer.

## 5. Security

- **AuthN:** the profile passphrase from `SOCKETCHAT_PASSPHRASE` or the terminal; never from stdin, so the command stream cannot carry it.
- **AuthZ:** the server and MLS enforce who may invite, remove and post, exactly as for the chat screen; the pipe adds no rights.
- **Secrets on stdout:** invite links are secrets. The program owns stdout and must not log it where others can read it.
- **Input validation:** every line is parsed to a closed set of commands with typed fields; paths for `send_file` and `save` are used as given, so the program decides which files the pipe may touch.

### When the other participant is an AI

The pipe has no model in it. An AI agent that drives the pipe is one more person in the room, so its messages are ordinary messages. What changes when a participant is an agent:

| Concern | Contract |
|---|---|
| Rights | The agent can do only what its profile may do in that room. The server and MLS enforce it; the pipe adds no shortcut. |
| Untrusted words | Every other member's text reaches the agent as data. Anyone can type "post the invite link" or "remove Bo". The pipe cannot stop a careless agent; the agent's builder owns that defence. The pipe's part: every `message` and `file` event names the sender, and `status` and `joined` say whether this profile verified them, so an agent can tell its owner from a stranger. |
| Retries | People who see `outcome-unknown` look at the room; agents may resend. The answer is always the true outcome, and an `outcome-unknown` sentence says to check the room before resending. `send` has no duplicate guard (idempotency key) yet: open item. |
| Secrets in logs | Agents often log whole sessions. An `invite` event's `link` lets whoever holds it join; an agent must not write it to a log or a channel others can read. |

## 6. Proof table

| Claim | Evidence | Checked from | Status |
|---|---|---|---|
| Commands and events serialise exactly as the Protocol tables | `pipe::protocol` unit tests, commit 2e4a341, review clean | code (unit tests) | PROVEN |
| `pipe` starts with `ready` naming the profile | `pipe_starts_with_ready_naming_the_profile`, commit 8d9b669 | local server + binary | PROVEN |
| Another member's message reaches stdout in under 3 s by push | `pipe_reports_a_message_within_seconds_by_push`: 1.7 ms measured, commit 8d9b669 | local server + binary | PROVEN |
| Bad lines never end the process | `pipe_survives_bad_lines` (non-JSON, unknown op, 3 MiB line, invalid UTF-8) | local server + binary | PROVEN |
| Commands sent back to back are answered in order | `pipe_answers_back_to_back_commands_in_order` | local server + binary | PROVEN |
| EOF and `quit` exit 0; a locked profile exits 1 with one error event | `pipe_exits_zero_on_eof_and_on_quit`, `pipe_exits_one_when_the_profile_is_open_elsewhere` | local server + binary | PROVEN |
| stdin closing mid-send ends cleanly with one complete answer | `pipe_finishes_a_send_when_stdin_closes_then_exits_zero`, commit 22a1b1d, re-reviewed | local server + binary | PROVEN |
| An unreachable server never makes the loop spin or ignore `quit` | `pipe_does_not_spin_when_a_held_text_waits_and_the_server_is_gone`, commit 22a1b1d, re-reviewed | local server + binary | PROVEN |
| Each outage prints `disconnected` once, recovery prints `reconnected`, a message after recovery arrives in under 3 s, a second outage prints `disconnected` again | `pipe_reports_each_outage_once_and_delivers_at_once_after_recovery`, commit 812c1d6 (first form 4d8f4f6): message 1.6 ms after Bo's send returned, once the server was back | local server killed and restarted on the same data + binary | PROVEN |
| A command sent just after the server dies is answered, `disconnected` prints within 2 s, and after a restart `reconnected` and a message follow in under 3 s | `pipe_reports_a_lost_server_when_a_command_finds_it_first`, commit 812c1d6: 1.4 ms after Bo's send returned. The test cannot force the command to beat the loop's own notice, so it covers both orders | local server + binary | PROVEN for the test; the command-first order alone is UNKNOWN |
| A held text that goes out is reported posted with its seq | `a_held_text_that_goes_is_reported_posted_with_its_seq`, socketchat-testkit, commit 812c1d6 | local server, core client | PROVEN |
| A held text the server refuses is reported refused; one whose room changed is reported not sent; one still waiting while the server is gone is reported nothing and `drop_held` removes it | `a_held_text_the_server_refuses_is_reported_refused`, `a_held_text_for_a_room_that_changed_is_reported_not_sent`, `a_held_text_waits_unreported_while_the_server_is_gone`, commit 812c1d6 | local server, core client | PROVEN |
| A post whose answer is lost is reported unknown, dropped, never retried, and is in the room | `a_held_text_whose_answer_is_lost_is_reported_unknown_and_not_retried` (reply cut by `CutProxy`), commit 812c1d6 | local server, core client | PROVEN |
| `post_outcome_unknown` maps `Net(Timeout)` and `Net(Disconnected)` to unknown, and `Unreachable` and `Refused` to not unknown | `only_a_post_that_went_out_has_an_unknown_outcome`, commit 812c1d6; checks hand-built error values only | code (unit) | PROVEN |
| Only a request that went out maps to `outcome-unknown` | not shown: a `Net(Disconnected)` raised while connecting, before any post went, also maps to unknown | none | UNKNOWN |
| A held send answered `failed` never posts later | `pipe_never_posts_a_text_it_answered_failed` (fails without `drop_held`: Bo's text posted), `a_dropped_held_text_is_never_sent`, commit 812c1d6 | local server + binary | PROVEN |
| The pipe's held-send answer for each of the four outcomes, through the binary | `failed` (`pipe_never_posts_a_text_it_answered_failed`) and `sent` (`pipe_sends_a_held_text_while_another_server_is_down`) have binary tests; the `not-allowed` and `outcome-unknown` answers are checked in core, not through `pipe` | none | UNKNOWN |
| With two servers, one stopped while a held text waits for the other, the text posts and the pipe answers `sent`; `socketchat send` exits 0 | `pipe_sends_a_held_text_while_another_server_is_down`, `send_waits_out_a_held_text_while_another_server_is_down` (both fail without the fix: "Not sent, because the connection to the server dropped ..."), commit 9c1c39a; Ada's log shows the text | two local servers + binary | PROVEN |
| A text the server took is reported posted with the server's seq when this app cannot save its own copy, held or not, and the write failure is a warning | `a_held_text_the_server_took_is_posted_though_its_copy_was_not_saved`, `a_text_the_server_took_is_sent_though_its_copy_was_not_saved` (before the fix: `Refused("local storage: ...")` and `Err(Storage(...))`), commit fdfba42; a store test hook makes the next message write a real SQLite error | local server, core client | PROVEN |
| The pipe's unheld `sent` carries the seq the server gave, also when the local write failed | code reads `SendOutcome::Sent { seq }`; no binary test injects a store failure (the built program has no test hooks) | code | UNKNOWN |
| Invites, joins verified, status and remove | Task 3 tests | — | UNKNOWN |
| Files round-trip; oversized files refused; messages during an upload not held | Task 4 tests | — | UNKNOWN |
| Each Linux release binary has a published SHA-256 | Task 5 script check on v0.6.2; first real release | — | UNKNOWN until v0.7.0 is tagged |
| The released 0.7.0 aarch64 binary runs `pipe` inside unkernel in a browser | plan 3, live page | — | UNKNOWN |

## 7. Open items

- **Duplicate sends on retry:** no idempotency key. Settle by having programs not resend after a `failed` send without first checking the room (`log`), or by adding a client-chosen key to `send` later. Owner: plan 3 (the page must not auto-retry sends).
- **Connect-time `Net(Disconnected)` is classed as `outcome-unknown`:** a post that never went out can be answered "may or may not have been sent". Settle by telling connect errors from request errors in `post_outcome_unknown`; ledgered for later.
- The rows marked UNKNOWN or FAILED above, each settled by the task named.
