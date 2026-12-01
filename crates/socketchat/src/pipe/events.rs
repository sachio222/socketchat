//! What the pipe prints that nobody asked for: the client's events as
//! lines on stdout, who came and went, and the read marks for what it
//! printed.

use socketchat_core::client::{Client, Event, Verification};
use socketchat_core::files::FileOffer;
use socketchat_core::sanitize::{clean_name, clean_text};
use socketchat_core::settings::WhoCanInvite;
use socketchat_proto::msg::GroupId;

use super::emit;
use super::protocol::Out;
use super::roster::Roster;
use crate::{group_name, Fail};

/// The events the client kept, as events to print, and for each message
/// among them its room and `seq`, to mark read once it is printed. The
/// third list is the rooms that ended. A new room and a new name print
/// before everything else in the batch, so every event after them uses
/// the room's current name.
fn outs(
    c: &Client,
    roster: &mut Roster,
    events: Vec<Event>,
) -> (Vec<Out>, Vec<(GroupId, u64)>, Vec<GroupId>) {
    let mut closed: Vec<GroupId> = Vec::new();
    let mut first = Vec::new();
    let mut outs = Vec::new();
    let mut read = Vec::new();
    // Rooms whose topic or settings already printed in this batch: each
    // prints the room's state now, so once is enough.
    let mut topics: Vec<GroupId> = Vec::new();
    let mut settings: Vec<GroupId> = Vec::new();
    for e in events {
        match e {
            Event::Joined {
                group,
                verification,
            } => {
                roster.entered(c, group);
                first.push(Out::Room {
                    group: group_name(c, group),
                    verified: matches!(verification, Verification::Verified),
                });
            }
            Event::GroupRenamed { group } => {
                if let Some(out) = roster.renamed(c, group) {
                    first.push(out);
                }
            }
            Event::TopicChanged { group } if !topics.contains(&group) => {
                topics.push(group);
                outs.push(Out::Topic {
                    group: group_name(c, group),
                    text: c.topic(group).map(|t| t.text).unwrap_or_default(),
                });
            }
            Event::SettingsChanged { group } if !settings.contains(&group) => {
                settings.push(group);
                if let Some(s) = c.room_settings(group) {
                    outs.push(Out::Settings {
                        group: group_name(c, group),
                        slow_secs: s.slow_secs,
                        invite: match s.invite {
                            WhoCanInvite::Admins => "admins",
                            WhoCanInvite::Anyone => "anyone",
                        }
                        .into(),
                    });
                }
            }
            Event::CloseVote { group, .. } => outs.push(Out::CloseVote {
                group: group_name(c, group),
            }),
            Event::InviteConfirmed { group, inviter } => outs.push(Out::InviteConfirmed {
                group: group_name(c, group),
                name: clean_name(&inviter),
            }),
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
            Event::Left { group, name } if !closed.contains(&group) => {
                closed.push(group);
                outs.push(Out::Closed {
                    group: room_name(&name),
                });
            }
            _ => {}
        }
    }
    first.append(&mut outs);
    (first, read, closed)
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
pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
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
/// printed stays unread. A room that ended is marked read once `closed`
/// printed, since every line the pipe prints for it came before, and its
/// history is deleted then, as the other commands delete it.
pub(super) fn print(c: &mut Client, roster: &mut Roster, events: Vec<Event>) -> Result<(), Fail> {
    for out in roster.links.update(c) {
        emit(&out)?;
    }
    let (outs, read, closed) = outs(c, roster, events);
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
    for &gid in &closed {
        if let Err(e) = c.mark_seen(gid) {
            emit(&Out::Warning {
                text: clean_text(&format!(
                    "Could not mark the messages of a room that ended as read: {e}"
                )),
            })?;
        }
    }
    if !closed.is_empty() {
        purge(c)?;
    }
    for out in roster.update(c) {
        emit(&out)?;
    }
    Ok(())
}

/// Deletes the history of the rooms that ended and were read, as every
/// other command does before it exits, and prints any warning that gives.
pub(super) fn purge(c: &mut Client) -> Result<(), Fail> {
    c.purge_read(None);
    for e in c.take_events() {
        if let Event::Warning(w) = e {
            emit(&Out::Warning {
                text: clean_text(&w),
            })?;
        }
    }
    Ok(())
}

/// Prints what the client has kept, then who came and went.
pub(super) fn announce(c: &mut Client, roster: &mut Roster) -> Result<(), Fail> {
    let events = c.take_events();
    print(c, roster, events)
}
