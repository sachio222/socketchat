//! `socketchat pipe`: JSON lines in on stdin, JSON lines out on stdout.
//!
//! The profile opens once and stays connected. One command per line comes in
//! on stdin; each is answered with one event on stdout, in the order the
//! commands came. Events nobody asked for, such as a message from someone
//! else, print as soon as the server pushes them.

mod input;
mod links;
pub mod protocol;
mod roster;

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use socketchat_core::client::{
    connection_lost, post_outcome_unknown, suite_text, Client, Event, HeldEnd, SendOutcome,
};
use socketchat_core::files::FileOffer;
use socketchat_core::net::NetError;
use socketchat_core::sanitize::{clean_name, clean_text};
use socketchat_core::settings::WhoCanInvite;
use socketchat_core::CoreError;
use socketchat_proto::msg::{FileId, GroupId};

use crate::{group_by_name, group_name, Fail};
use input::{split_lines, Input, MAX_LINE};
use links::Links;
use protocol::{parse, Command, ErrorCode, MemberStatus, Out};
use roster::Roster;

/// How long the loop waits for the server before it syncs anyway. A push
/// ends the wait at once, so a quiet room costs nothing.
const IDLE_PIPE: Duration = Duration::from_secs(60);

/// How long the loop rests after a sync that failed before it syncs again.
const FAILED_SYNC_REST: Duration = Duration::from_secs(1);

/// Prints one event as one line.
fn emit(out: &Out) -> Result<(), Fail> {
    let text = protocol::line(out);
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
        .map_err(|e| Fail(1, format!("Could not write to standard output: {e}")))
}

/// Says why the profile did not open, as the one event a program reading
/// stdout sees. The caller still ends with the failure's exit code.
pub fn report_open_failure(text: &str) {
    // The failure itself is what the caller reports next.
    let _ = emit(&Out::error(None, None, ErrorCode::Failed, clean_text(text)));
}

/// The events the client kept, as events to print, and for each message
/// among them its room and `seq`, to mark read once it is printed.
fn outs(c: &Client, events: Vec<Event>) -> (Vec<Out>, Vec<(GroupId, u64)>) {
    let mut closed: Vec<GroupId> = Vec::new();
    let mut outs = Vec::new();
    let mut read = Vec::new();
    for e in events {
        match e {
            Event::Message { group, line } => {
                read.push((group, line.seq));
                outs.push(Out::Message {
                    group: group_name(c, group),
                    from: clean_name(&line.sender),
                    text: clean_text(&line.text),
                    at: i64::try_from(line.sent_unix).unwrap_or(i64::MAX),
                    seq: line.seq,
                    notice: line.notice,
                });
            }
            Event::FileOffered { group, file, seq } => {
                read.push((group, seq));
                outs.push(Out::File {
                    group: group_name(c, group),
                    from: clean_name(&sender_of(c, group, &file)),
                    file: hex(&file.id.0),
                    name: clean_text(&file.name),
                    size: file.size,
                    mime: clean_text(&file.mime),
                });
            }
            Event::Warning(w) => outs.push(Out::Warning {
                text: clean_text(&w),
            }),
            // Each server's connection is read from the client after the
            // sync (`Links::update`), which names the server.
            Event::Disconnected | Event::Reconnected => {}
            // A closed room is followed by `Left`; say it once.
            Event::Closed { group, name, .. } => {
                closed.push(group);
                outs.push(Out::Closed {
                    group: room_name(&name),
                });
            }
            Event::Left { group, name } if !closed.contains(&group) => outs.push(Out::Closed {
                group: room_name(&name),
            }),
            _ => {}
        }
    }
    (outs, read)
}

/// Who offered `file` in room `gid`, as the profile names them.
fn sender_of(c: &Client, gid: GroupId, file: &FileOffer) -> String {
    c.shared_files(gid)
        .into_iter()
        .find(|f| f.offer.id == file.id)
        .map(|f| f.from)
        .unwrap_or_else(|| "someone".into())
}

/// A file id as the events write it: lowercase hex.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The file id a command names, or None when `text` is not 32 lowercase
/// hex digits.
fn file_id(text: &str) -> Option<FileId> {
    let digit = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    if text.len() != 32 || !text.bytes().all(digit) {
        return None;
    }
    let mut id = [0u8; 16];
    for (i, b) in id.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(FileId(id))
}

/// A room's name for an event after the room is gone.
fn room_name(name: &str) -> String {
    let name = clean_name(name);
    if name.is_empty() {
        "a chat".into()
    } else {
        name
    }
}

/// Prints `events`, then who came and went. The messages printed are
/// marked read in the profile, as the chat screen marks what it shows: the
/// program reading stdout is the reader. A message that could not be
/// printed stays unread.
fn print(c: &mut Client, roster: &mut Roster, events: Vec<Event>) -> Result<(), Fail> {
    for out in roster.links.update(c) {
        emit(&out)?;
    }
    let (outs, read) = outs(c, events);
    for out in outs {
        emit(&out)?;
    }
    for (gid, seq) in read {
        if let Err(e) = c.mark_seen_upto(gid, seq) {
            emit(&Out::Warning {
                text: clean_text(&format!(
                    "Could not mark the messages in {} as read: {e}",
                    group_name(c, gid)
                )),
            })?;
        }
    }
    for out in roster.update(c) {
        emit(&out)?;
    }
    Ok(())
}

/// Prints what the client has kept, then who came and went.
fn announce(c: &mut Client, roster: &mut Roster) -> Result<(), Fail> {
    let events = c.take_events();
    print(c, roster, events)
}

/// What a sync found that a waiting send cares about.
struct Pumped {
    /// How the texts held for the watched room ended in this sync, oldest
    /// first.
    ends: Vec<HeldEnd>,
}

/// Syncs the servers that are connected and prints what came in. A server
/// that is down is left to its own try (`Links::retry`), so the sync never
/// waits on it. A failed sync is an `error` event, not the end: the next
/// waits `FAILED_SYNC_REST` and tries again.
async fn pump(c: &mut Client, roster: &mut Roster, watch: Option<GroupId>) -> Result<Pumped, Fail> {
    let started = tokio::time::Instant::now();
    let skip = Links::skip(c);
    match c.sync_except(&skip).await {
        Ok(()) => roster.rest_until = None,
        Err(e) => {
            roster.rest_until = Some(started + FAILED_SYNC_REST);
            emit(&Out::error(
                None,
                None,
                ErrorCode::Failed,
                clean_text(&Fail::from(e).1),
            ))?;
        }
    }
    let dropped = c.take_events();
    let ends = dropped
        .iter()
        .filter_map(|e| match e {
            Event::HeldEnded { group, end } if Some(*group) == watch => Some(end.clone()),
            _ => None,
        })
        .collect();
    print(c, roster, dropped)?;
    Ok(Pumped { ends })
}

/// Waits for a push, a held text falling due, or `max`. After a sync that
/// failed it waits out the rest instead, so a sync that keeps failing runs
/// at most once a second.
async fn rest(c: &mut Client, until: Option<tokio::time::Instant>, max: Duration) {
    match until {
        Some(t) => tokio::time::sleep_until(t).await,
        None => {
            c.wait(max).await;
        }
    }
}

/// An `error` event for a command, from the sentence the CLI would print.
fn failed(id: Option<String>, op: &str, code: ErrorCode, text: &str) -> Out {
    Out::error(id, Some(op), code, clean_text(text))
}

/// A command that finds a connection gone says so before its answer, as
/// the next sync would, so the loop does not wait a minute for a push.
fn note_lost(c: &Client, roster: &mut Roster, e: &CoreError) -> Result<(), Fail> {
    if connection_lost(e) {
        for out in roster.links.update(c) {
            emit(&out)?;
        }
    }
    Ok(())
}

/// The answer for a room command that failed. `unknown` is the sentence
/// for a request that went out and whose answer never came; a refusal from
/// the server is `not-allowed`.
fn command_failed(
    c: &Client,
    roster: &mut Roster,
    id: Option<String>,
    op: &str,
    e: CoreError,
    unknown: &str,
) -> Result<Out, Fail> {
    note_lost(c, roster, &e)?;
    if post_outcome_unknown(&e) {
        return Ok(failed(id, op, ErrorCode::OutcomeUnknown, unknown));
    }
    let code = match e {
        CoreError::Net(NetError::Refused(_)) => ErrorCode::NotAllowed,
        _ => ErrorCode::Failed,
    };
    Ok(failed(id, op, code, &Fail::from(e).1))
}

/// The answer for a text that is known not to have gone out.
fn not_sent(id: Option<String>, why: &str) -> Out {
    failed(
        id,
        "send",
        ErrorCode::Failed,
        &format!("Not sent, because {why}. Send it again if you still want to."),
    )
}

/// The answer for a text whose post may have reached the room.
fn outcome_unknown(id: Option<String>) -> Out {
    failed(
        id,
        "send",
        ErrorCode::OutcomeUnknown,
        "The connection dropped while the message was going, so it may or may not have been sent. It will not be tried again. Check the room (socketchat log) before you send it again.",
    )
}

/// Sends a text. A room that limits fast posting holds it; this waits, as
/// `socketchat send` does, until the text's own outcome is known, and
/// answers with that outcome and no other.
async fn send(
    c: &mut Client,
    roster: &mut Roster,
    id: Option<String>,
    group: &str,
    text: &str,
) -> Result<Out, Fail> {
    let gid = match group_by_name(c, group) {
        Ok(g) => g,
        Err(Fail(_, msg)) => return Ok(failed(id, "send", ErrorCode::NoSuchGroup, &msg)),
    };
    if clean_text(text).trim().is_empty() {
        return Ok(failed(
            id,
            "send",
            ErrorCode::Failed,
            "There is no text to send.",
        ));
    }
    match c.send_text(gid, text).await {
        // The seq the server gave, not the newest stored line: the
        // profile's own copy may not have been written.
        Ok(SendOutcome::Sent { seq: Some(seq) }) => Ok(Out::Sent {
            id,
            group: group_name(c, gid),
            seq,
        }),
        Ok(SendOutcome::Sent { seq: None }) => Ok(failed(
            id,
            "send",
            ErrorCode::Failed,
            "There is no text to send.",
        )),
        Ok(SendOutcome::Held { .. }) => {
            let mut end = None;
            while c.held(gid) > 0 {
                rest(c, roster.rest_until, IDLE_PIPE).await;
                let seen = pump(c, roster, Some(gid)).await?;
                if let Some(last) = seen.ends.last() {
                    end = Some(last.clone());
                }
                // Only this room's own server matters: another server's
                // outage says nothing about this text. A text that went, or
                // was refused, has its own end above; one still waiting
                // while its server is gone was not tried.
                if c.held(gid) > 0 && c.protocol_for(gid).is_none() {
                    c.drop_held(gid);
                    end = Some(HeldEnd::NotSent(
                        "the connection to the server dropped before the message went".into(),
                    ));
                }
            }
            Ok(match end {
                Some(HeldEnd::Posted { seq }) => Out::Sent {
                    id,
                    group: group_name(c, gid),
                    seq,
                },
                Some(HeldEnd::Refused(why)) => failed(
                    id,
                    "send",
                    ErrorCode::NotAllowed,
                    &format!("Not sent: {why}"),
                ),
                Some(HeldEnd::NotSent(why)) => not_sent(id, &why),
                Some(HeldEnd::Unknown) | None => outcome_unknown(id),
            })
        }
        Err(e) => {
            note_lost(c, roster, &e)?;
            if post_outcome_unknown(&e) {
                return Ok(outcome_unknown(id));
            }
            Ok(failed(id, "send", ErrorCode::Failed, &Fail::from(e).1))
        }
    }
}

/// The room `group` names, or the `no-such-group` answer for `op`.
// The error is the answer to print, so the caller prints it as it is.
#[allow(clippy::result_large_err)]
fn room(c: &Client, id: &Option<String>, op: &str, group: &str) -> Result<GroupId, Out> {
    group_by_name(c, group)
        .map_err(|Fail(_, msg)| failed(id.clone(), op, ErrorCode::NoSuchGroup, &msg))
}

/// Whether this profile is an admin of room `gid`.
fn is_admin(c: &Client, gid: GroupId) -> bool {
    c.members(gid).iter().any(|m| m.me && m.admin)
}

/// Makes an invite link for a room, as `socketchat invite --group` does.
/// The link is a secret: whoever holds it can join.
async fn invite(
    c: &mut Client,
    roster: &mut Roster,
    id: Option<String>,
    group: &str,
) -> Result<Out, Fail> {
    let gid = match room(c, &id, "invite", group) {
        Ok(g) => g,
        Err(out) => return Ok(out),
    };
    // A room that lets only admins invite refuses everyone else before
    // anything is sent; core says why in its own words.
    let admins_only = c
        .room_settings(gid)
        .is_some_and(|s| s.invite == WhoCanInvite::Admins);
    let refused_here = admins_only && !is_admin(c, gid);
    match c.invite(Some(gid), false).await {
        Ok((link, _)) => Ok(Out::Invite {
            id,
            group: group_name(c, gid),
            link: link.to_string(),
        }),
        Err(e) if refused_here => Ok(failed(
            id,
            "invite",
            ErrorCode::NotAllowed,
            &Fail::from(e).1,
        )),
        Err(e) => command_failed(c, roster, id, "invite", e, INVITE_UNKNOWN),
    }
}

/// The answer for an invite whose request went out and whose answer never
/// came.
const INVITE_UNKNOWN: &str = "The connection dropped while the invite was being made, so the server may or may not hold it. No link came back, so nobody can use it. Send invite again for a new link.";

/// A room's members and encryption, as `socketchat status --group` reads
/// them from this profile.
fn status(c: &Client, id: Option<String>, group: &str) -> Out {
    let gid = match room(c, &id, "status", group) {
        Ok(g) => g,
        Err(out) => return out,
    };
    let suite = c.room_suite(gid);
    Out::Status {
        id,
        group: group_name(c, gid),
        suite: suite.map(suite_text).unwrap_or_default(),
        post_quantum: suite.is_some_and(socketchat_core::suite::post_quantum),
        members: c
            .members(gid)
            .into_iter()
            .map(|m| MemberStatus {
                name: clean_name(&m.name),
                verified: m.verified,
                admin: m.admin,
                you: m.me,
            })
            .collect(),
    }
}

/// Removes a member from a room. Only an admin may; the server refuses
/// anyone else too.
async fn remove(
    c: &mut Client,
    roster: &mut Roster,
    id: Option<String>,
    group: &str,
    member: &str,
) -> Result<Out, Fail> {
    let gid = match room(c, &id, "remove", group) {
        Ok(g) => g,
        Err(out) => return Ok(out),
    };
    let room = group_name(c, gid);
    let them = match c.members_named(gid, member).as_slice() {
        [m] => m.clone(),
        [] => {
            return Ok(failed(
                id,
                "remove",
                ErrorCode::NoSuchMember,
                &format!("Nobody called {member} is in {room}."),
            ))
        }
        [m, ..] => {
            let tag: String = m.key.0[..2].iter().map(|b| format!("{b:02x}")).collect();
            return Ok(failed(
                id,
                "remove",
                ErrorCode::Failed,
                &format!(
                    "More than one person in {room} is called {member}. Add the start of their key, like {member}#{tag}."
                ),
            ));
        }
    };
    let name = clean_name(&them.name);
    if !is_admin(c, gid) {
        return Ok(failed(
            id,
            "remove",
            ErrorCode::NotAllowed,
            &format!("Only an admin can remove people from {room}."),
        ));
    }
    match c.remove_member(gid, &them.key).await {
        Ok(()) => Ok(Out::Removed {
            id,
            group: room,
            member: name,
        }),
        Err(e) => command_failed(
            c,
            roster,
            id,
            "remove",
            e,
            &format!(
                "The connection dropped while {name} was being removed, so {name} may or may not still be in {room}. Check with status before you try again."
            ),
        ),
    }
}

/// The answer for a file whose upload or offer went out and whose answer
/// never came.
const SEND_FILE_UNKNOWN: &str = "The connection dropped while the file was going, so the room may or may not have it. It will not be tried again, and sending it again may give the room two copies.";

/// Sends a file to a room as it is: a program sends what it was given, so
/// photos and videos keep their location and device data.
async fn send_file(
    c: &mut Client,
    roster: &mut Roster,
    id: Option<String>,
    group: &str,
    path: &Path,
) -> Result<Out, Fail> {
    let gid = match room(c, &id, "send_file", group) {
        Ok(g) => g,
        Err(out) => return Ok(out),
    };
    if !path.is_file() {
        return Ok(failed(
            id,
            "send_file",
            ErrorCode::Failed,
            &format!("There is no file at {}. Nothing was sent.", path.display()),
        ));
    }
    match c.send_file(gid, path, true).await {
        Ok(offer) => Ok(Out::SentFile {
            id,
            group: group_name(c, gid),
            file: hex(&offer.id.0),
            name: clean_text(&offer.name),
            size: offer.size,
        }),
        Err(e @ CoreError::FileTooLarge { .. }) => Ok(failed(
            id,
            "send_file",
            ErrorCode::FileTooLarge,
            &Fail::from(e).1,
        )),
        Err(e) => command_failed(c, roster, id, "send_file", e, SEND_FILE_UNKNOWN),
    }
}

/// Saves a file someone offered in a room as a new file in `dir`, which
/// must already exist. Saving only reads from the server, so a failure
/// leaves nothing behind and can be tried again.
async fn save(
    c: &mut Client,
    roster: &mut Roster,
    id: Option<String>,
    group: &str,
    file: &str,
    dir: &Path,
) -> Result<Out, Fail> {
    let gid = match room(c, &id, "save", group) {
        Ok(g) => g,
        Err(out) => return Ok(out),
    };
    let room = group_name(c, gid);
    let Some(fid) = file_id(file).filter(|f| c.files(gid).iter().any(|o| o.id == *f)) else {
        return Ok(failed(
            id,
            "save",
            ErrorCode::NoSuchFile,
            &format!("No file in {room} has the id {file}."),
        ));
    };
    if !dir.is_dir() {
        return Ok(failed(
            id,
            "save",
            ErrorCode::Failed,
            &format!(
                "There is no folder at {}. Nothing was saved.",
                dir.display()
            ),
        ));
    }
    match c.save_file(gid, fid, dir).await {
        Ok(path) => Ok(Out::Saved {
            id,
            group: room,
            file: hex(&fid.0),
            path,
        }),
        Err(e) => {
            note_lost(c, roster, &e)?;
            Ok(failed(id, "save", ErrorCode::Failed, &Fail::from(e).1))
        }
    }
}

/// What a line on stdin asks the loop to do next.
enum Flow {
    Go,
    Quit,
}

/// Answers one line.
async fn answer(c: &mut Client, roster: &mut Roster, input: Input) -> Result<Flow, Fail> {
    let line = match input {
        Input::Line(bytes) => match String::from_utf8(bytes) {
            Ok(line) => line,
            Err(_) => {
                emit(&Out::error(
                    None,
                    None,
                    ErrorCode::BadJson,
                    "That line is not valid UTF-8.",
                ))?;
                return Ok(Flow::Go);
            }
        },
        Input::TooLong => {
            emit(&Out::error(
                None,
                None,
                ErrorCode::BadJson,
                "That line is longer than 2 MiB.",
            ))?;
            return Ok(Flow::Go);
        }
    };
    if line.trim().is_empty() {
        return Ok(Flow::Go);
    }
    let out = match parse(&line) {
        Err(out) => out,
        Ok(Command::Quit) => return Ok(Flow::Quit),
        Ok(Command::Send { id, group, text }) => send(c, roster, id, &group, &text).await?,
        Ok(Command::Invite { id, group }) => invite(c, roster, id, &group).await?,
        Ok(Command::Status { id, group }) => status(c, id, &group),
        Ok(Command::Remove { id, group, member }) => remove(c, roster, id, &group, &member).await?,
        Ok(Command::SendFile { id, group, path }) => {
            send_file(c, roster, id, &group, &path).await?
        }
        Ok(Command::Save {
            id,
            group,
            file,
            dir,
        }) => save(c, roster, id, &group, &file, &dir).await?,
    };
    emit(&out)?;
    // Whatever the command left behind, and anything that came in meanwhile,
    // goes out now, not after the next wait.
    announce(c, roster)?;
    Ok(Flow::Go)
}

/// Runs the pipe until stdin closes or a `quit` command comes: 0 either way.
pub async fn run(mut c: Client) -> Result<(), Fail> {
    emit(&Out::Ready {
        name: clean_name(c.display_name()),
        version: env!("CARGO_PKG_VERSION").into(),
    })?;
    // Stdin is read on a thread of its own, so that waiting for a line never
    // keeps the program from ending, and a long line never costs more than
    // the cap.
    let (tx, mut lines) = tokio::sync::mpsc::channel(16);
    std::thread::spawn(move || {
        split_lines(std::io::stdin().lock(), MAX_LINE, |i| {
            tx.blocking_send(i).is_ok()
        });
    });
    // The first sync connects, and picks up what came while nobody listened.
    // Who is in each room at this point is not news.
    let started = tokio::time::Instant::now();
    let first = c.sync().await;
    let mut roster = Roster::of(&c);
    if let Err(e) = first {
        roster.rest_until = Some(started + FAILED_SYNC_REST);
        emit(&Out::error(
            None,
            None,
            ErrorCode::Failed,
            clean_text(&Fail::from(e).1),
        ))?;
    }
    announce(&mut c, &mut roster)?;
    loop {
        // A server that is down is tried again apart from the loop, so the
        // rooms on the others stay on push meanwhile.
        roster.links.retry(&c);
        let until = roster.rest_until;
        tokio::select! {
            input = lines.recv() => {
                let Some(input) = input else { return Ok(()) };
                if let Flow::Quit = answer(&mut c, &mut roster, input).await? {
                    return Ok(());
                }
            }
            tried = roster.links.next() => {
                // A server that answered is synced at once: what came while
                // it was down prints now, and so does `reconnected`.
                if c.adopt(tried).await.is_ok() {
                    pump(&mut c, &mut roster, None).await?;
                } else {
                    announce(&mut c, &mut roster)?;
                }
            }
            _ = rest(&mut c, until, IDLE_PIPE) => {
                pump(&mut c, &mut roster, None).await?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_wait_lets_a_quiet_room_rest() {
        assert!(IDLE_PIPE >= Duration::from_secs(60));
    }

    /// A sync that fails for a reason other than the connection, every
    /// time, runs at most once a second, even with a held text past due,
    /// which ends every wait at once: the loop never spins on it. Each
    /// failure prints one `error` line on this test's stdout.
    #[tokio::test]
    async fn a_sync_that_keeps_failing_runs_at_most_once_a_second() {
        let data = tempfile::tempdir().unwrap();
        socketchat_server::init(data.path(), "127.0.0.1").unwrap();
        let mut cfg = socketchat_server::Config::load(data.path()).unwrap();
        cfg.listen = "127.0.0.1:0".parse().unwrap();
        cfg.rate_burst_messages = 1;
        cfg.rate_seconds_per_message = 1;
        let server = socketchat_server::Server::start(cfg.clone()).await.unwrap();
        cfg.listen = server.addr;
        cfg.save().unwrap();
        let link = socketchat_server::make_server_invite(data.path()).unwrap();
        let home = tempfile::tempdir().unwrap();
        let mut c = Client::create_profile(home.path(), "a test passphrase", "Ada")
            .await
            .unwrap();
        c.join(&link).await.unwrap();
        let g = c.create_group("Demo").await.unwrap();
        // An admin gets ten times a member's pace: a burst of ten.
        let mut held = false;
        for n in 0..30 {
            if let SendOutcome::Held { .. } = c.send_text(g, &format!("m{n}")).await.unwrap() {
                held = true;
                break;
            }
        }
        assert!(held, "the server never held a text");
        c.test_fail_rounds_on(g);
        let mut roster = Roster::of(&c);
        let started = std::time::Instant::now();
        let mut syncs = 0;
        while started.elapsed() < Duration::from_secs(3) {
            assert!(pump(&mut c, &mut roster, None).await.is_ok());
            syncs += 1;
            rest(&mut c, roster.rest_until, IDLE_PIPE).await;
        }
        assert!((3..=4).contains(&syncs), "{syncs} syncs in 3 s");
        server.shutdown();
    }

    #[test]
    fn file_ids_are_32_lowercase_hex_digits_both_ways() {
        let id = FileId([0xab; 16]);
        assert_eq!(hex(&id.0), "ab".repeat(16));
        assert_eq!(file_id(&"ab".repeat(16)), Some(id));
        for bad in [
            "00".to_string(),
            "AB".repeat(16),
            format!("+f{}", "0".repeat(30)),
            format!("{}g", "0".repeat(31)),
            format!("é{}", "0".repeat(30)),
            "0".repeat(33),
        ] {
            assert_eq!(file_id(&bad), None, "{bad}");
        }
    }
}
