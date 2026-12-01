//! `socketchat pipe`: JSON lines in on stdin, JSON lines out on stdout.
//!
//! The profile opens once and stays connected. One command per line comes in
//! on stdin; each is answered with one event on stdout, in the order the
//! commands came. Events nobody asked for, such as a message from someone
//! else, print as soon as the server pushes them.

mod input;
pub mod protocol;
mod roster;

use std::io::Write;
use std::time::Duration;

use socketchat_core::client::{
    connection_lost, post_outcome_unknown, Client, Event, HeldEnd, SendOutcome,
};
use socketchat_core::sanitize::{clean_name, clean_text};
use socketchat_proto::msg::GroupId;

use crate::{group_by_name, group_name, Fail};
use input::{split_lines, Input, MAX_LINE};
use protocol::{parse, Command, ErrorCode, Out};
use roster::Roster;

/// How long the loop waits for the server before it syncs anyway. A push
/// ends the wait at once, so a quiet room costs nothing.
const IDLE_PIPE: Duration = Duration::from_secs(60);

/// How long the loop rests between tries while the server is out of reach.
/// A command waits at most this long to be read.
const OFFLINE_RETRY: Duration = Duration::from_secs(1);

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

/// The events the client kept, as events to print.
fn outs(c: &Client, events: Vec<Event>) -> Vec<Out> {
    let mut closed: Vec<GroupId> = Vec::new();
    let mut outs = Vec::new();
    for e in events {
        match e {
            Event::Message { group, line } => outs.push(Out::Message {
                group: group_name(c, group),
                from: clean_name(&line.sender),
                text: clean_text(&line.text),
                at: i64::try_from(line.sent_unix).unwrap_or(i64::MAX),
                seq: line.seq,
                notice: line.notice,
            }),
            Event::Warning(w) => outs.push(Out::Warning {
                text: clean_text(&w),
            }),
            Event::Disconnected => outs.push(Out::Disconnected),
            Event::Reconnected => outs.push(Out::Reconnected),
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
    outs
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

/// Prints what the client has kept, then who came and went.
fn announce(c: &mut Client, roster: &mut Roster, synced: bool) -> Result<(), Fail> {
    let events = c.take_events();
    for out in roster.link(outs(c, events), synced) {
        emit(&out)?;
    }
    for out in roster.update(c) {
        emit(&out)?;
    }
    Ok(())
}

/// What a sync found that a waiting send cares about.
struct Pumped {
    /// How the texts held for the watched room ended in this sync, oldest
    /// first.
    ends: Vec<HeldEnd>,
}

/// Syncs and prints what came in. A failed sync is an `error` event, not
/// the end: the connection may come back.
async fn pump(c: &mut Client, roster: &mut Roster, watch: Option<GroupId>) -> Result<Pumped, Fail> {
    let synced = match c.sync().await {
        Ok(()) => true,
        Err(e) => {
            emit(&Out::error(
                None,
                None,
                ErrorCode::Failed,
                clean_text(&Fail::from(e).1),
            ))?;
            false
        }
    };
    let dropped = c.take_events();
    let ends = dropped
        .iter()
        .filter_map(|e| match e {
            Event::HeldEnded { group, end } if Some(*group) == watch => Some(end.clone()),
            _ => None,
        })
        .collect();
    for out in roster.link(outs(c, dropped), synced) {
        emit(&out)?;
    }
    for out in roster.update(c) {
        emit(&out)?;
    }
    Ok(Pumped { ends })
}

/// An `error` event for a command, from the sentence the CLI would print.
fn failed(id: Option<String>, op: &str, code: ErrorCode, text: &str) -> Out {
    Out::error(id, Some(op), code, clean_text(text))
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
                c.wait(IDLE_PIPE).await;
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
            // A command that finds the connection gone says so, as the next
            // sync would, so the loop does not wait a minute for a push.
            if connection_lost(&e) {
                if let Some(out) = roster.went_offline() {
                    emit(&out)?;
                }
            }
            if post_outcome_unknown(&e) {
                return Ok(outcome_unknown(id));
            }
            Ok(failed(id, "send", ErrorCode::Failed, &Fail::from(e).1))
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
        // The other commands arrive with the file and room commands.
        Ok(
            Command::SendFile { id, .. }
            | Command::Save { id, .. }
            | Command::Invite { id, .. }
            | Command::Status { id, .. }
            | Command::Remove { id, .. },
        ) => Out::error(
            id,
            None,
            ErrorCode::Failed,
            "That command is not available yet.",
        ),
    };
    emit(&out)?;
    // Whatever the command left behind, and anything that came in meanwhile,
    // goes out now, not after the next wait.
    announce(c, roster, false)?;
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
    let first = c.sync().await;
    let synced = first.is_ok();
    let mut roster = Roster::of(&c);
    if let Err(e) = first {
        emit(&Out::error(
            None,
            None,
            ErrorCode::Failed,
            clean_text(&Fail::from(e).1),
        ))?;
    }
    announce(&mut c, &mut roster, synced)?;
    loop {
        // With the server out of reach there is no push to wait for, and a
        // held text is always due: look again every second, never faster.
        let offline = roster.offline;
        tokio::select! {
            input = lines.recv() => {
                let Some(input) = input else { return Ok(()) };
                if let Flow::Quit = answer(&mut c, &mut roster, input).await? {
                    return Ok(());
                }
            }
            _ = async {
                if offline {
                    tokio::time::sleep(OFFLINE_RETRY).await;
                } else {
                    c.wait(IDLE_PIPE).await;
                }
            } => {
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
}
