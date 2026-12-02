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
| 4a | loop | a task per server that is down, which tries to connect (`Client::dial`) apart from the loop; the loop takes a connection that works with `Client::adopt` | `pipe/links.rs`, socketchat-core |
| 5 | server push | `Client::wait` wakes the loop | socketchat-core |
| 6 | loop | stdout, one JSON event per line | `pipe/mod.rs` |
| 7 | process | exit code (0 normal; 2 when the passphrase does not open the profile; 1 for any other failure to open) | `main.rs` |

## 3. Contracts

### API (stdin and stdout)

The command and event tables are the plan's **Protocol** section, which is authoritative; `pipe/protocol.rs` implements it. Rules that hold for every command:

| Rule | Contract |
|---|---|
| Framing | one UTF-8 JSON object per line, `\n` ends it; blank lines are skipped without an event |
| Line limit | 2 MiB; a longer line, invalid UTF-8 or non-JSON answers `bad-json` and the process continues |
| Correlation | a command's `id`, a string or a number, is echoed as it came on its answer, its `held` and its error; an `id` of any other kind is not one, and the `missing-field` error for it carries none |
| Ordering | commands are answered in the order received |
| Unknown | unknown `op` answers `unknown-op`; a missing field answers `missing-field` |
| Exit | stdin EOF or `quit` ends the process with 0 after the command in flight finishes |
| Open failure | one `error` event, code `failed`, then exit 2 for a passphrase that does not open the profile, or 1 for anything else (no profile, an empty passphrase, the profile open elsewhere); no `ready` |

### Data

| Field | Meaning | Type | Owner |
|---|---|---|---|
| `group` | room name, matched ignoring case like `send --group` | string | profile store |
| `seq` | position of a message in its room's log | u64 | server log |
| `at` | when a message was sent, Unix seconds | integer | sender's app |
| `file` | file id, 32 lowercase hex digits; `save` answers `no-such-file` for anything else, and for an id no file in the room has | string | server file store |
| `path` in `saved` | the file core wrote: a new name in `dir` that never replaces an existing file (`files::publish`) | string | the pipe's computer |
| `from` in `file` | the sender's name as the profile knows it (`Client::shared_files`), "someone" for a sender it does not know | string | profile store |
| `size`, `mime` | bytes as sent; `mime` is the sender's word for the kind of file, not checked by the receiver | u64, string | sender's app |
| `link` | invite link; **holds a secret**: whoever has it can join | string | inviter's app |
| `verified` | whether this profile verified that member (invite or safety number), read from the store when the event is made. A member who joined through this profile's own link is verified once both their profile and their invite proof have arrived (core `take_expected_joiner`, `trust`); a member whose profile has not arrived is never verified | bool | profile store |
| `name` in `joined`, `left`, `status` | the name the member chose, from their profile. `status` lists a member whose profile has not arrived as "someone (…)"; `joined` waits for the profile | string | the member's app, kept in the profile store |

### Event (stdout)

| Event | Producer | Delivery | Ordering |
|---|---|---|---|
| `message`, `file` | server log, read by `sync` while the pipe runs; at start, the profile store (`events::catch_up`, `Client::unseen_lines`) | at-most-once: once a `message` or `file` line is written, the profile marks its room read up to its `seq` (`mark_seen_upto`; a file's seq comes from `Event::FileOffered`), so the next start's catch-up does not print it again; a line that could not be written stays unread and the next start prints it. At start, every room's unread messages and files print once, whoever stored them (the first sync, the chat screen, `socketchat sync`, a pipe stopped between storing and printing); a room that had ended prints `closed` after its lines. This profile's own lines and room notices never print, live or at start | by `seq` within a room; the catch-up comes after any `room` and before the first command's answer |
| `joined`, `left` | roster diff after each sync and command, over members whose profile has arrived (`MemberView::introduced`) | at-most-once per change per run; none for the startup snapshot. `joined` prints when the member's profile arrives, which needs the joiner's app to sync once after it is let in; a member who leaves before then gets neither event | after the event that caused it |
| `warning` | `Client` events | at-most-once per occurrence | as they happen |
| `room` | `Event::Joined` (a join that was waiting completes, at start or while the pipe runs); `verified` is `Verification::Verified` | once per room | first in its batch, before anything else from that room |
| `renamed` | `Event::GroupRenamed`, compared with the name the roster last printed (`Roster::renamed`); a room the pipe has not printed yet is taken as it is | once per new name | first in its batch, so every later event uses the new name |
| `topic`, `settings` | `Event::TopicChanged`, `Event::SettingsChanged`, read back from `Client::topic` and `Client::room_settings` | once per room per batch, with the state after the batch | as they happen |
| `close_vote` | `Event::CloseVote`; core does not say who voted, only who asked | once per vote | as they happen |
| `invite_confirmed` | `Event::InviteConfirmed`, naming the inviter | once | as they happen |
| any | — | consumers skip an `ev` they do not know and ignore fields they do not know, so events and fields can be added without breaking anyone (docs/pipe.md) | — |
| `disconnected`, `reconnected` | `Links::update`, after each sync and command, from `Client::links` (whether each server's connection is alive); each carries `server`, the host as the profile writes it (`server_text`) | once per change per server: `disconnected` when a server's connection is found not alive, `reconnected` when it is alive again | before the other events of that sync |
| answers (`sent`, `invite`, …) | the loop | exactly one answer per command | command order |
| `held` | the loop, when `Client::send_text` returns `SendOutcome::Held` | once per held `send`, at once, with the command's `id`, its room and `wait_secs`; the command's answer follows later | before that command's answer |

### State

| From | To | Trigger | Who |
|---|---|---|---|
| starting | ready | profile opened and `ready` printed, before the first sync; the first sync then runs, the catch-up prints every room's unread messages and files, and the loop reads commands only once that is done | process |
| starting | exited(2) | the passphrase does not open the profile | process |
| starting | exited(1) | the profile cannot be opened for another reason | process |
| ready | ready | command answered, or a wake (push or 60 s) synced | loop |
| ready | holding | a `send` held by the room's posting limit; `held` printed | loop |
| holding | ready | the held text's own end: `sent`, or its `error` | loop |
| ready | exited(0) | stdin EOF or `quit`, after the command in flight | program |

Source of truth: the server's room log for messages and membership; the profile store for names, verification and seen marks. A text the room's rate limit holds (`SendOutcome::Held`) stays in the `Client` and goes out on a later sync; `held` prints at once and its answer comes when it goes or fails. While holding, the loop reads no command: later commands wait their turn, for as long as the room's slow mode lasts (up to six hours, `MAX_SLOW_SECS`), and stdin closing does not cancel the held text, so the process exits only after its answer. Messages and other events still print while it waits, and a server that is down is tried again and taken back in exactly as in the main loop (`Links::retry`, `Links::next`, `Client::adopt`), so its rooms come back during the hold.

### Failure

| Hop | Failure | Handling | Program sees |
|---|---|---|---|
| 1-2 | malformed or oversized line | discarded, error answered | `error` `bad-json` |
| 3 | unknown room or member, or a room name more than one room has | error answered | `no-such-group` / `no-such-member` |
| 3 | `remove` names more than one member | nothing sent; the sentence asks for the name with the start of the key, as `bo#1a2b` (the `invite --group <room> <name>` rule, `Client::members_named`) | `error` `failed` |
| 3 | `remove` by a member who is not an admin of the room | refused before anything is sent; the server would refuse the commit too ("removing someone needs an admin") | `error` `not-allowed` |
| 3 | `invite` in a room that lets only admins invite, by a member who is not one | core refuses before anything is sent, in its own words | `error` `not-allowed` |
| 4 | the server refuses an `invite` or `remove` (`NetError::Refused`) | nothing changed | `error` `not-allowed` |
| 4 | the server refuses an unheld `send` (`NetError::Refused`), for example a room over its message quota | nothing was posted | `error` `not-allowed` with the server's reason |
| 4 | `remove` whose commit the server took, but this app could not update its own member list or notes | core reports the removal done (`remove_member`, `post_commit`) and emits a warning | `removed`, then a `warning` |
| 4 | a command (`send`, `invite`, `remove`, `send_file`, `save`) finds a connection gone | `disconnected` prints once for each server found not alive, before the answer (`note_lost`, `Links::update`), and that server is tried again apart from the loop every second | `disconnected`, then the command's `error` |
| 4 | `invite` whose request went out and whose answer never came | the server may hold the invite, but no link came back, so nobody can use it; the pipe does not retry | `error` `outcome-unknown`: send `invite` again for a new link |
| 4 | `remove` whose commit went out and whose answer never came | the commit stays staged and a later sync settles it; if it landed, `left` prints then | `error` `outcome-unknown`: check `status` before trying again |
| 4 | someone joins through a link and their app ends before it syncs again (a CLI `join` that returns before the inviter lets them in) | they are in the room, but their name and identity have not arrived; `status` lists them as "someone (…)", unverified | `joined` once their app next syncs |
| 3 | `send_file` path is not a file | nothing sent | `error` `failed`, "There is no file at ..." |
| 4 | `send_file` over the server's size limit | the server refuses before any byte is uploaded, with only a sentence; core reads that sentence back as `CoreError::FileTooLarge { limit_mb }` (the protocol has no code for it), and the pipe maps the variant, never the text | `error` `file-too-large`, "this file is larger than this server's limit of N MB"; loop continues |
| 4 | the server refuses the upload for another reason (not a member, a room or member storage quota) | nothing reaches the room | `error` `not-allowed`, the server's reason |
| 4 | the connection drops during the upload, after a request went out and before its answer | the offer is posted only after the last chunk and `FileEnd`, so the room has no file; the server keeps an unfinished upload, which it drops once the member has started `OPEN_UPLOADS` (3) newer ones. The pipe cannot tell this stage from the offer stage below, so it answers unknown and does not retry; `disconnected` prints once | `disconnected`, then `error` `outcome-unknown` |
| 4 | the connection drops while the offer is posted, after the upload finished | the room may hold the offer; if it does, members get `file` and can save it, since the bytes are complete on the server, and this profile has no line for it. If not, the finished upload sits on the server unoffered | `error` `outcome-unknown`: sending again may give the room two copies |
| 4 | the room limits fast posting when the offer goes (`SlowDown`) | the bytes are uploaded but no offer is posted, so the room sees nothing | `error` `failed`, "This room limits fast posting; try again in ..." |
| 4 | the offer is in the room but this app could not save its own line for it | core reports the offer sent and emits a warning | `sent_file`, then a `warning` |
| 3 | `save` names an id that is not 32 lowercase hex digits, or that no file in the room has | nothing fetched | `error` `no-such-file` |
| 3 | `save` names a folder that does not exist | nothing fetched; the pipe makes no folder (core's `save_file` would, so the pipe checks first) | `error` `failed`, "There is no folder at ..." |
| 4 | `save` loses the connection, the server refuses a chunk, or a chunk fails its check | core deletes the partial file; saving only reads, so trying again is safe; a lost connection prints `disconnected` once | `error` `not-allowed` for a refusal (`NetError::Refused`), `failed` otherwise, with core's sentence |
| 4 | a server unreachable (refused, or dropping packets) | every sync after the first leaves out each server whose connection is not alive (`Client::sync_except`), so the loop never waits on a connect; a task per down server tries it 1 s after its last try ended (`Links::retry`, `Client::dial`), and a try against a host that drops packets takes up to 10 s (`CONNECT_TIMEOUT`) in that task only. Rooms on the other servers stay on push. A command for a room on the down server connects by itself and can take up to 10 s | `disconnected` once for that server; messages in other rooms as they come |
| 4 | at start, a server that drops packets | the first sync tries every server and waits up to 10 s for that one before the catch-up and the first command | a late first answer |
| 4 | a connection drops and returns | the try that connects is taken in (`Client::adopt`), a sync follows at once, and `reconnected` prints for that server; each later outage is reported again | `disconnected`, `reconnected`, `disconnected`, each with `server` |
| 4 | another server is down when a `send` is held, or drops during the hold | the held loop starts the same tries as the main loop (`Links::retry`) and waits on them beside its rest (`Links::next`, then `Client::adopt` and a sync, in `reached`), so the server comes back during a hold of up to six hours, and messages in its rooms print as they come | `disconnected`, `reconnected` and that server's messages, then the held send's answer |
| 4 | one server's sync round fails for a reason other than the connection | core gives every other server its round and returns the first such error at the end (`Client::sync_except`); the pipe prints it and starts the next sync no sooner than 1 s after the failed one started (`Roster::rest_until`), even with a held text past due | `error` `failed`, at most one a second |
| 4 | a server takes the connection, then answers slowly or not at all | `pump` awaits `Client::sync_except`, which syncs servers one after another; each request waits up to `REQUEST_TIMEOUT` (30 s) and nothing checks an open connection for silence, so no event prints and no command is answered meanwhile. A timed-out request drops the connection (`disconnected`), and after each reconnect the next request can wait 30 s again. A server that answers each request just under 30 s holds the pipe without limit. One that sends its handshake slowly does the same wherever a connect runs inline: the first sync at start, and a command aimed at its rooms (`Client::conn`); the loop's own tries run apart (`Links::retry`). The TLS handshake gets 10 s in all, but each read of the server's `HelloOk` gets 10 s with no overall limit | late events and answers; open item |
| 3 | a `send` is held by the room's posting limit | the pipe prints `held` at once and waits for the text's own end; it reads no other command meanwhile (a multiplexed loop is a later decision) | `held`, then the answer |
| 4 | held send, outcome 1: it posted | core reports `HeldEnded::Posted{seq}` for that text | `sent` with the posted `seq` |
| 4 | held send, outcome 2: the server refused it, or the room ended | core reports `Refused`; nothing was sent | `error` `not-allowed`, "Not sent: ..." |
| 4 | held send, outcome 3: dropped before any post was tried (the room's members changed; or the connection to that room's own server was lost while it still waited, then `drop_held`) | core reports `NotSent`, or the pipe drops it; nothing was sent and it does not post later | `error` `failed`, "Not sent, because ..." |
| 4 | held send, outcome 4: a post went out and its answer never came | core reports `Unknown`, drops the text and never retries it; it may be in the room. The pipe cannot settle it: it never prints this profile's own messages, and `socketchat log` cannot open the profile while the pipe holds it | `error` `outcome-unknown`: the sentence says no later event shows it, and to look at the room in the chat screen or with `socketchat log` after the pipe exits, or to ask another member |
| 4 | a held text's wait ends with no end reported for it | the pipe and `socketchat send` both answer as for outcome 4: it may or may not have been sent (`socketchat send` exits 1) | `error` `outcome-unknown` |
| 3 | `send_text` returns an earlier held text's error (it sends a room's due held texts first) | cannot happen in the pipe or `socketchat send`: both answer a held send only once nothing is held in its room, and run one command at a time (doc comments on `Client::send_text` and the pipe's `send`). The chat screen sends at once instead: it reads an unknown outcome as the new text's own when nothing was held in the room before the call, or when the call reported no `HeldEnded::Unknown` for the room; otherwise the new text never went, so its words go back in the message box, and the earlier text's own warning says it may or may not have arrived. When the box already holds words (an earlier held text that ended `NotSent` in the same call puts its words in the empty box first), the new words go on the line after them, and the status line says so | the text's own answer |
| 4 | another server fails while this room's text waits or goes | the answer comes from the text's own `HeldEnded`; the pipe and `socketchat send` drop a waiting text only when its own room's server is gone (`Client::protocol_for` is `None`), never because of another server's `disconnected` | `sent` or the text's own error |
| 4 | the server took a text (held or not) but this app could not save its own copy | the answer comes from the seq the server gave; the failed write is a separate `warning` | `sent` with the server's `seq`, then a `warning` |
| 4 | an unheld send fails with the request sent and no answer (timeout, dropped) | the post may have landed; the same sentence as a held text's outcome 4 | `error` `outcome-unknown` |
| 6 | stdout closed by the reader | write fails; the process ends | — |
| 3 | a room ends while the pipe runs (closed, or this profile removed) | after `closed` prints, the pipe marks the room read (every `message` and `file` for it printed before `closed`) and runs `Client::purge_read(None)`, which deletes the ended room's keys and messages as every other command does; `purge_read` runs again when the pipe exits on EOF or `quit` | `closed`; the room's history is gone from the profile |
| any | send outcome unknown (process killed mid-send, or `outcome-unknown`) | no retry by the pipe; **no idempotency key exists**, so a program that resends may post twice | open item |

### Observability

| Signal | Where |
|---|---|
| Success of a command | its answer event with the same `id` |
| Delivery of others' activity | `message`/`file`/`joined`/`left` events |
| Connection state | `disconnected`/`reconnected` events, each naming its server |
| Errors | `error` events with a code and the CLI's sentence |
| Alerts | none: the program decides what to show |

## 4. Flow

At start: `ready`, the first sync, the catch-up of unread messages and files, then commands. Synchronous for commands (one answered at a time, in order; a held `send` prints `held` first and keeps the next command waiting until its answer); asynchronous for everything else (server push wakes `Client::wait`, then `sync`, then events). A message arriving while a command runs stays queued in the connection and is printed right after that command's answer.

## 5. Security

- **AuthN:** the profile passphrase from `SOCKETCHAT_PASSPHRASE` or the terminal; never from stdin, so the command stream cannot carry it.
- **AuthZ:** the server and MLS enforce who may invite, remove and post, exactly as for the chat screen; the pipe adds no rights.
- **Secrets on stdout:** invite links are secrets. The program owns stdout and must not log it where others can read it.
- **Input validation:** every line is parsed to a closed set of commands with typed fields; paths for `send_file` and `save` are used as given, so the program decides which files the pipe may touch. `send_file` sends a file as it is (`as_is_ok: true`): a photo Socketchat can clean still loses its location and device data, but a video, or a photo it cannot clean, keeps them, and the pipe does not ask first. The program owns that warning. `save` never makes a folder and never replaces an existing file.

### What an attacker can cause

Encryption keeps messages private, but a program can still be misled when a server or network fails. Anyone who controls a server in your profile, or the network between you and it, can cause those failures on purpose. Here is what the pipe does in each case.

| Someone causes | What the pipe does |
|---|---|
| The connection drops after a message went out | Answers `outcome-unknown` and never sends that message again, so a cut connection cannot make it post twice. |
| A server answers every request with an error | Tries that server once a second, and keeps serving rooms on other servers. |
| A server, or the network to it, drops packets before a connection opens | Rooms on your other servers keep printing. At start, and for a command aimed at one of its rooms, the pipe waits up to 10 seconds for the connection attempt to time out. |
| A server takes the connection, then answers slowly or not at all | Every room and every command waits, because the pipe syncs servers one after another and waits up to 30 seconds for each answer. A server that goes quiet costs about 30 seconds each time it does, after a reconnect too. One that answers each request just under 30 seconds holds the pipe up for as long as it keeps doing so, at start too. One that sends its handshake slowly does the same at start and for a command aimed at one of its rooms. |
| A room is renamed | Prints `renamed` with the old and new name, and every later event uses the new name. Whether a program stops using the old name in its commands is up to the program. |
| Two of your rooms share a name | Refuses commands that use that name with `no-such-group`, instead of choosing one. |
| A very long line or invalid input | Answers `bad-json` for a line that is not a JSON object, is too long or is not valid UTF-8, `unknown-op` for an `op` it does not know, and `missing-field` for a missing field or one of the wrong kind. It drops the line and keeps running. A line over 2 MiB is discarded as it is read. |
| A file name such as `../../.ssh/authorized_keys` | Saves the file inside the folder you named, under its last name part only. |
| Messages sent while the pipe was not running | Prints them at start, before reading any command, and only then marks them read. |

Two gaps are open (see Open items). Someone who can cut connections can turn a send into `outcome-unknown`, and the pipe has no way to look up whether that message reached the room, so a program has to wait for a person or another member to check. A server that takes the connection and then answers slowly or not at all holds up every room and every command, as the table says.

### When the other participant is an AI

The pipe has no model in it. An AI agent that drives the pipe is one more person in the room, so its messages are ordinary messages. What changes when a participant is an agent:

| Concern | Contract |
|---|---|
| Rights | The agent can do only what its profile may do in that room. The server and MLS enforce it; the pipe adds no shortcut. |
| Untrusted words | Every other member's text reaches the agent as data. Anyone can type "post the invite link" or "remove Bo". The pipe cannot stop a careless agent; the agent's builder owns that defence. The pipe's part: every `message` and `file` event names the sender, and `status` and `joined` say whether this profile verified them, so an agent can tell its owner from a stranger. |
| Retries | People who see `outcome-unknown` look at the room; agents may resend. The answer is always the true outcome. A `send` answered `outcome-unknown` cannot be settled from inside the pipe, so its sentence says where a person can look; an `invite` answered so can be repeated without harm. `send` has no duplicate guard (idempotency key): open item. |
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
| A passphrase that does not open the profile exits 2 with one error event | `pipe_exits_two_on_a_wrong_passphrase` (commit 5ef7947) | local server + binary | PROVEN |
| A join that completes while the pipe runs prints `room`; a rename prints `renamed` with the old name and every later event uses the new one; a topic and a slow-mode change print `topic` and `settings` | `pipe_reports_a_new_room_and_its_changes` (commit 88b6abb): Bo's join waits, his pipe starts, Ada's `sync` lets him in and `room` prints; Ada renames through core and `renamed` prints `{"group":"Readers","old":"Book club"}`; her `topic` and slow mode of 30 s print; her next message prints with `group` "Readers". Without the mapping, no `room` within 10 s. When `room` says `verified:false`, the test waits for `invite_confirmed` | local server + binary, room changes made through core as the CLI has no command for them | PROVEN |
| A command's `id` given as a JSON number is echoed as a number, on its answer and on its error | `pipe_echoes_a_number_id_as_a_number` (commit a42262b): `status` with `"id":7` answers `"id":7`, a `send` to an unknown room with `"id":8` errors with `"id":8`; before, the `status` answer never came (the command was `missing-field` with no id); unit `a_number_id_is_echoed_as_a_number` | local server + binary | PROVEN |
| A held text whose wait ends with no end reported answers `outcome-unknown`, in the pipe and in `socketchat send` | code: both map `None` with `HeldEnd::Unknown`; no test makes the wait end without an end | code | UNKNOWN |
| In the chat screen, when a held text sent ahead of a new one ends unknown, the new words go back in the message box, the status line says the new message was not sent, and the earlier text's warning says it may or may not have arrived | `a_held_text_lost_before_a_new_send_gives_the_new_words_back` (socketchat-tui, commit 148c870): a held text falls due, and a `CutProxy` drops the answer to its post as the new text is sent. Before the fix the box stayed empty and the status line said the new message "may or may not have arrived" | local server behind a relay, chat screen code | PROVEN |
| In the chat screen, when the held texts ahead of a new one end without an unknown outcome and the new text's own answer is lost, its words stay out of the box and the status line says it may or may not have arrived | `a_new_send_lost_after_a_held_text_ended_keeps_its_words_out` (socketchat-tui, commit 148c870): the held text ends not sent because Ada removed Bo while it waited, then the relay drops the answer to the new text's post; the held text's words come back with its "Not sent" line, and the new text's do not. Under the rule "its own only when nothing was held before the call" the new words went back in the box and the test failed | local server behind a relay, chat screen code | PROVEN |
| In the chat screen, when an earlier held text ends not sent and puts its words in the message box, and a later held text then ends unknown, the new text's words go on the line after the earlier words and the status line says so | `a_new_text_stopped_behind_two_held_texts_keeps_both_words` (socketchat-tui, commit eb8e256): the first held text was typed while Bo was in the room and Ada removes him, the second is typed after, and a `CutProxy` drops the answer to the second's post as the new text is sent. The box holds `m0`, a line break and `hello there`, and the status line ends "on the line after the words already there". Before the fix the box held only `m0` and the status line said the new message was "back in the message box" | local server behind a relay, chat screen code | PROVEN |
| In the chat screen, an unheld send whose answer is lost keeps its words out of the message box and says it may or may not have arrived | `a_send_whose_answer_is_lost_keeps_the_words_out_of_the_box` (socketchat-tui, commit a42262b; before: the words went back in the box): a `CutProxy` drops the post's answer | local server behind a relay, chat screen code | PROVEN |
| `close_vote` and `invite_confirmed` print through the binary | serialisation unit test only; no binary test has two admins vote, and `invite_confirmed` shows only when Ada's confirmation lands after Bo's join is reported | code (unit) | UNKNOWN |
| An unheld `send` the server refuses answers `not-allowed` with the server's reason | `pipe_send_the_server_refuses_is_not_allowed` (commit 5ef7947): with `max_room_messages_mb = 1`, the 60th text of 16 KiB is refused "this room holds this server's limit of 1 MB of messages ..."; before the fix the answer was `failed` | local server + binary | PROVEN |
| `save` answers `not-allowed` when the server refuses it | code maps `NetError::Refused`; no test makes the server refuse a `save` | code | UNKNOWN |
| A removal the server took is reported done, with a warning, when this app cannot update its member list | `a_removal_the_server_took_is_done_though_the_local_write_failed` (socketchat-testkit, commit 5ef7947; before: `Err(Storage("no such table: no_such_table"))`); a store hook makes the write fail. The pipe answers `removed` from `Ok`, not checked through the binary (no test hooks there) | local server, core client | PROVEN in core; through the binary UNKNOWN |
| stdin closing mid-send ends cleanly with one complete answer | `pipe_finishes_a_send_when_stdin_closes_then_exits_zero`, commit 22a1b1d, re-reviewed | local server + binary | PROVEN |
| One server's failed round does not stop the other servers' rounds; the error comes back at the end | `one_server_failing_does_not_stop_the_others_round` (socketchat-testkit), commit 8218b82; before the fix the second server's message never arrived (`left: []`) | local servers, core client | PROVEN |
| A sync that keeps failing runs at most once a second, even with a held text past due | `pipe::tests::a_sync_that_keeps_failing_runs_at_most_once_a_second`, commit 8218b82: 3 syncs and 3 `error` lines in 3 s; with the rest taken out, 1,132 syncs in 3 s | local server, the pipe's loop functions, core test hook | PROVEN |
| A server that is down is left out of the sync, tried apart from the loop and taken back in | `a_dead_server_is_skipped_then_dialled_and_adopted` (socketchat-testkit), commit 8218b82 | local servers, core client | PROVEN |
| While one server's address is held by a listener that takes connections and never sends a byte, messages in a room on another server print within 3 s, `disconnected` names the dead server, and `reconnected` names it only once it is back. This covers a server that never answers from the first byte, not one that answers slowly or goes quiet on an open connection (open item) | `pipe_keeps_rooms_on_push_while_another_server_does_not_answer`, commit 8218b82: three messages over 15 s, each printed within 46 ms of Ada's `send` returning, over four runs; with every sync trying every server, `disconnected` did not print within 10 s | two local servers, one stopped after the pipe started and its port held by a listener that never sends a byte, + binary | PROVEN |
| An unreachable server never makes the loop spin or ignore `quit` | `pipe_does_not_spin_when_a_held_text_waits_and_the_server_is_gone`, commit 22a1b1d, re-reviewed | local server + binary | PROVEN |
| Each outage prints `disconnected` once, recovery prints `reconnected`, a message after recovery arrives in under 3 s, a second outage prints `disconnected` again | `pipe_reports_each_outage_once_and_delivers_at_once_after_recovery`, commit 812c1d6 (first form 4d8f4f6): message 1.6 ms after Bo's send returned, once the server was back | local server killed and restarted on the same data + binary | PROVEN |
| A command sent just after the server dies is answered, `disconnected` prints within 2 s, and after a restart `reconnected` and a message follow in under 3 s | `pipe_reports_a_lost_server_when_a_command_finds_it_first`, commit 812c1d6: 1.4 ms after Bo's send returned. The test cannot force the command to beat the loop's own notice, so it covers both orders | local server + binary | PROVEN for the test; the command-first order alone is UNKNOWN |
| A held text that goes out is reported posted with its seq | `a_held_text_that_goes_is_reported_posted_with_its_seq`, socketchat-testkit, commit 812c1d6 | local server, core client | PROVEN |
| A held text the server refuses is reported refused; one whose room changed is reported not sent; one still waiting while the server is gone is reported nothing and `drop_held` removes it | `a_held_text_the_server_refuses_is_reported_refused`, `a_held_text_for_a_room_that_changed_is_reported_not_sent`, `a_held_text_waits_unreported_while_the_server_is_gone`, commit 812c1d6 | local server, core client | PROVEN |
| A post whose answer is lost is reported unknown, dropped, never retried, and is in the room | `a_held_text_whose_answer_is_lost_is_reported_unknown_and_not_retried` (reply cut by `CutProxy`), commit 812c1d6 | local server, core client | PROVEN |
| `post_outcome_unknown` maps `Net(Timeout)` and `Net(Disconnected)` to unknown, and `Unreachable` and `Refused` to not unknown | `only_a_post_that_went_out_has_an_unknown_outcome`, commit 812c1d6; checks hand-built error values only | code (unit) | PROVEN |
| Only a request that went out maps to `outcome-unknown` | not shown: a `Net(Disconnected)` raised while connecting, before any post went, also maps to unknown | none | UNKNOWN |
| A held `send` prints `held` at once with its `id`, room and `wait_secs`, and stdin closing during the hold still gets the held text's answer before exit 0 | `pipe_finishes_a_held_send_when_stdin_closes` (commit b15f4fb): `sent` came 5.0 s after stdin closed and Ada's log shows the text; the tests that need a held text (`pipe_does_not_spin_when_a_held_text_waits_and_the_server_is_gone`, `pipe_never_posts_a_text_it_answered_failed`, `pipe_sends_a_held_text_while_another_server_is_down`) now find it by its `held` event (`send_until_held`), not by 1.5 s of silence; without the event, the three of these run that way failed ("no event within 2 s"): this test, `pipe_does_not_spin_...` and `pipe_sends_a_held_text_...` | local server + binary | PROVEN |
| A held send answered `failed` never posts later | `pipe_never_posts_a_text_it_answered_failed` (fails without `drop_held`: Bo's text posted), `a_dropped_held_text_is_never_sent`, commit 812c1d6 | local server + binary | PROVEN |
| The pipe's held-send answer for each of the four outcomes, through the binary | `failed` (`pipe_never_posts_a_text_it_answered_failed`) and `sent` (`pipe_sends_a_held_text_while_another_server_is_down`) have binary tests; the `not-allowed` and `outcome-unknown` answers are checked in core, not through `pipe` | none | UNKNOWN |
| With two servers, server B stopped and restarted while a send is held in a room on server A, `reconnected` for B and a message from another member in B's room print before the held send's answer, which is `sent` | `pipe_reconnects_another_server_while_a_send_is_held`, commit 2c3f8ff: the hold starts with its `held` event (`send_until_held`), B stops, the test restarts it on `disconnected`, Cy sends in B's room on `reconnected`; the order before the answer is `disconnected`, `reconnected`, `message`, and Ada's log shows the held text. Before the fix the answer came first ("B never came back before the held send's answer") | two local servers + binary, the other member's log | PROVEN |
| With two servers, one stopped while a held text waits for the other, the text posts and the pipe answers `sent`; `socketchat send` exits 0 | `pipe_sends_a_held_text_while_another_server_is_down`, `send_waits_out_a_held_text_while_another_server_is_down` (both fail without the fix: "Not sent, because the connection to the server dropped ..."), commit 9c1c39a; Ada's log shows the text | two local servers + binary | PROVEN |
| A text the server took is reported posted with the server's seq when this app cannot save its own copy, held or not, and the write failure is a warning | `a_held_text_the_server_took_is_posted_though_its_copy_was_not_saved`, `a_text_the_server_took_is_sent_though_its_copy_was_not_saved` (before the fix: `Refused("local storage: ...")` and `Err(Storage(...))`), commit fdfba42; a store test hook makes the next message write a real SQLite error | local server, core client | PROVEN |
| The pipe's unheld `sent` carries the seq the server gave, also when the local write failed | code reads `SendOutcome::Sent { seq }`; no binary test injects a store failure (the built program has no test hooks) | code | UNKNOWN |
| `invite` answers a `socketchat://` link; the person who joins with it is announced by push as `joined` with their name and `verified:true`, with no command to the pipe | `pipe_invite_lets_a_new_member_in_verified`, commit ecb6282: `joined` printed 141 to 294 ms after Bo's `join` returned over four runs, with Bo's `sync` in between (the sync that sends his profile); Bo's own app says "You joined Demo" | local server + binary | PROVEN |
| `joined` waits for the member's profile; before it arrives core reports the member unintroduced, unnamed and unverified | `a_member_is_introduced_once_their_profile_arrives` (socketchat-testkit), commit ecb6282; `pipe_invite_lets_a_new_member_in_verified` fails without the roster change: `{"name":"someone (fc713b)","verified":false}` | local server, core client and binary | PROVEN |
| A joiner whose app ends before it syncs again is announced by `joined` within 5 s of their `join` returning | not shown: the `joined` needs the joiner's profile, which a CLI `join` that returns before the inviter lets them in sends only on its next sync | none | UNKNOWN (core design; see open items) |
| `status` names the post-quantum suite as `status --group` does, and lists members with `you` and `admin` | `pipe_status_names_the_post_quantum_suite`, commit ecb6282; the suite string comes from core `suite_text` | local server + binary | PROVEN |
| `remove` answers `removed`, the pipe prints `left`, and the removed member's own app says they are out | `pipe_remove_takes_a_member_out`, commit ecb6282; checked from Bo's `sync`: "You are no longer in Demo." | local server + binary, removed member's app | PROVEN |
| An unknown member is `no-such-member`; a member who is not an admin gets `not-allowed` and the room keeps the admin | `pipe_remove_unknown_member_is_an_error`, `pipe_remove_by_a_member_who_is_not_an_admin_is_not_allowed` (Ada posts afterwards and Bo reads it), commit ecb6282 | local server + binary | PROVEN |
| An unknown room is `no-such-group` for `status`, `invite` and `remove`, echoing `id` and `op` | `pipe_status_of_an_unknown_room_is_no_such_group`, commit ecb6282 | local server + binary | PROVEN |
| `invite` and `remove` sent after the server dies are each answered, in order, and `disconnected` prints once | `pipe_invite_and_remove_report_a_lost_server_once`, commit ecb6282; the test accepts `failed` or `outcome-unknown`, since it cannot fix whether the request had gone out | local server stopped + binary | PROVEN |
| `invite` and `remove` answer `outcome-unknown` when the request went out and the answer was lost | code maps `post_outcome_unknown`; no binary test cuts a reply in the middle of these requests | code | UNKNOWN |
| `invite` in a room that lets only admins invite answers `not-allowed` | code only; the CLI cannot set that room setting, and no test drives it | code | UNKNOWN |
| `remove` with a name two members share answers `failed` with the `name#1a2b` hint | code only; no test has two members with one name | code | UNKNOWN |
| At start, the pipe prints each room's unread messages and files once, in order, before the first command's answer, and a second start prints none | `pipe_prints_lines_stored_but_unread_once_at_start` (commit 63fff5d): Bo's text and file reach Ada's profile through `socketchat sync`, which stores without marking read; Ada's pipe prints `message` and `file` after `ready` and before the `status` answer; a second start prints nothing in 2 s and answers `status` first. Before the catch-up the `status` answer came first and nothing printed | local server + binary | PROVEN |
| Messages the pipe prints are marked read in the profile | `pipe_marks_what_it_printed_as_read`, commit ecb6282: after the pipe printed "first" and "second", `log --limit 1` shows "bo: second" (it shows "bo: first" without the change). A restarted pipe also printed no `message` in 2 s, which it would not have either way | local server + binary, profile store through `log` | PROVEN |
| A file sent through one pipe arrives in another as `file` with the sender, name, size, id and mime, and `save` writes the same bytes | `pipe_file_round_trip`, commit 1462956: 200 KiB random file, `sent_file` `size:204800`, Bo's `saved` path holds identical bytes | local server + two binaries, file on disk | PROVEN |
| A file over the server's limit answers `file-too-large` with core's sentence and the pipe keeps going | `pipe_file_over_the_server_limit_is_refused` (`max_file_mb = 1`, 2 MiB file; a `send` after it answers `sent`), commit 1462956; core: `oversize_file_refused_before_upload` (`FileTooLarge { limit_mb: 1 }`, no chunk stored on the server; before: `Net(Refused(...))`), `other_upload_refusals_are_not_called_too_large`, `size_refusal_tests`, commit 34c0a6b | local server + binary; local server + core client | PROVEN |
| An upload whose request went out and whose answer was lost answers `outcome-unknown`, prints `disconnected` once, and the room has no file | `pipe_upload_whose_answer_is_lost_is_outcome_unknown`, commit 1462956: a relay passes 300 KiB of the upload, drops every answer and closes; Bo's `log` has no line for the file after the pipe reconnects. Fails when the pipe maps the error to `failed` | local server behind a relay + binary, other member's log | PROVEN |
| An offer post whose answer was lost answers `outcome-unknown` | code: same `command_failed` path; no test cuts the connection between `FileEnd` and the offer post | code | UNKNOWN |
| A message sent while the pipe uploads prints within 3 s of the upload finishing | `pipe_message_during_a_command_is_not_held` (commit 5ef7947): Ada's requests pass a relay that lets 512 KiB a second through, so the 2 MiB upload took 4.70 to 4.85 s; the test asserts Bo's `send` returned before the upload finished (4.54 to 4.71 s before, over three runs); `message` printed 5.5 to 6.0 ms after `sent_file` | local server behind a slow relay + binary | PROVEN |
| `file` lines the pipe printed are marked read | `pipe_marks_printed_files_as_read`, commit 1462956: after two files, Bo's `log --limit 1` shows "second.bin"; without the marking it shows "ada sent first.bin (1 KB)" | local server + binary, profile store through `log` | PROVEN |
| A room that ends while the pipe runs leaves no history in the profile after `quit` | `pipe_deletes_a_room_that_ends_while_it_runs`, commit 68cdb50: Ada's pipe removes Bo, Bo's pipe prints the message before it and `closed`, and after `quit` Bo's store (read with `Store::open`, which deletes nothing) holds no ended room; without the purge it holds `("Demo", 1)` | local server + two binaries, profile store | PROVEN |
| `save` answers `no-such-file` for a malformed or unknown id and `failed` for a missing folder without making it; `send_file` answers `failed` for a missing path; both answer `no-such-group` for an unknown room, with `id` and `op` | `pipe_save_unknown_file_is_an_error`, `pipe_save_checks_the_file_id_and_the_folder`, commit 1462956; unit `file_ids_are_32_lowercase_hex_digits_both_ways` | local server + binary | PROVEN |
| A file whose offer the room took is reported sent when this app cannot keep its own line, with a warning | `a_file_the_server_took_is_sent_though_its_copy_was_not_saved`, commit 34c0a6b (before: `Err(Storage("no such table: no_such_table"))`); the pipe answers `sent_file` from `Ok`, not checked through the binary (no test hooks there) | local server, core client | PROVEN in core; through the binary UNKNOWN |
| Each Linux release binary has a published SHA-256 | Task 5 script check on v0.6.2; first real release | — | UNKNOWN until v0.7.0 is tagged |
| The released 0.7.0 aarch64 binary runs `pipe` inside unkernel in a browser | plan 3, live page | — | UNKNOWN |

## 7. Open items

- **Duplicate sends on retry, and `outcome-unknown` someone can cause:** `send` has no idempotency key, and the pipe cannot look up whether a message reached the room. Someone who can cut connections can turn any send into `outcome-unknown`; a program that resends may post twice. Settle with a `history` command or a client-chosen key on `send`. Owner: plan 3 (the page must not auto-retry sends).
- **Connect-time `Net(Disconnected)` is classed as `outcome-unknown`:** a post that never went out can be answered "may or may not have been sent". Settle by telling connect errors from request errors in `post_outcome_unknown`; ledgered for later.
- **`joined` depends on the joiner's app:** the name and the verified mark come from the joiner's profile, which their app sends on its first sync after being let in. A joiner whose app stays open (chat screen, pipe) sends it at once; one who ran `socketchat join` and closed it sends it on their next `sync`. Settle, if it matters, by having `join` wait for the add; core's call, not the pipe's.
- **Marking read passes over notices:** `mark_seen_upto(seq)` marks every line up to the printed one. Since the catch-up prints every unread message and file at start, the only lines it passes over are room notices and this profile's own lines, which the pipe never prints. A notice-only change (a member renamed, a setting changed) reaches the program as its own event instead.
- **The size refusal is read from the server's sentence:** the protocol carries no code for it, so core matches "this file is larger than this server's limit of N MB" from `socketchat-server` `files::begin`. If the server's words change, the refusal falls back to `not-allowed` with the server's sentence, and `oversize_file_refused_before_upload` fails. Settle with a protocol response that carries the limit; core and server owners.
- **Unknown file outcomes do not say which stage failed:** a lost upload answer (the room has nothing) and a lost offer answer (the room may have the file) both answer `outcome-unknown`. Settle by having core report the stage; ledgered.
- **Unproven error paths:** `invite` and `remove` `outcome-unknown`, `invite` `not-allowed` in an admins-only room, and `remove` with a shared name have code but no test. Settle with a core test hook or a `CutProxy` binary test.
- **Unproven answers added in the final fix wave:** `save` answering `not-allowed` for a server refusal, a held wait that ends with no end reported answering `outcome-unknown`, and `close_vote` and `invite_confirmed` through the binary have code or unit tests only. Settle with a server that refuses a `save`, a core hook that ends a hold silently, and a room with two admins.
- **A packet-dropping server at start:** the first sync tries every server, so one that drops packets holds the first command for up to 10 s. Settle, if it matters, by starting with the servers that answer and trying the others apart, as the loop already does after the first sync.
- **A slow or silent server stalls every room:** `pump` awaits `Client::sync_except`, which syncs servers one after another; each request waits up to `REQUEST_TIMEOUT` (30 s); the TLS handshake gets 10 s in all, but each read of the server's `HelloOk` gets 10 s with no overall limit; and nothing checks whether an open connection went quiet. A server that takes the connection and then answers slowly or not at all holds up every room and every command: about 30 s per request each time it goes quiet, and again after each reconnect. One that answers each request just under 30 s holds them up without limit; one that sends its handshake slowly does the same at start and on a command aimed at its rooms. This also affects the chat screen, which syncs the same way. Settle in core by syncing servers concurrently with a per-server deadline, and by checking open connections for silence. Owner: core.
- The rows marked UNKNOWN or FAILED above, each settled by the task named.
