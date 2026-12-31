//! What the pipe prints that nobody asked for: the client's events as
//! lines on stdout, who came and went, and the read marks for what it
//! printed.

use socketchat_core::client::{Client, Event, Verification};
use socketchat_core::files::FileOffer;
use socketchat_core::sanitize::{clean_name, clean_text};
use socketchat_core::settings::WhoCanInvite;
use socketchat_proto::msg::GroupId;
use tokio::time::Instant;

use super::emit;
use super::protocol::Out;
use super::roster::Roster;
use crate::{group_name, Fail};

/// The client's events as lines to print.
struct Outs {
    /// New rooms and new names, which print before everything else in the
    /// batch, so every event after them uses the room's current name.
    first: Vec<Out>,
    /// The rest, in the order they came.
    rest: Vec<Out>,
    /// For each message and file among them, its room and `seq`, to mark
    /// read once it is printed.
    read: Vec<(GroupId, u64)>,
    /// The rooms that ended.
    closed: Vec<GroupId>,
}

/// The events the client kept, as lines to print.
fn outs(c: &Client, roster: &mut Roster, events: Vec<Event>) -> Outs {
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
    Outs {
        first,
        rest: outs,
        read,
        closed,
    }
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
    print_with(c, roster, events, false)
}

/// [`print`], with the catch-up when `catch_up` is set: the stored lines
/// nobody has read go out after any new room and before everything else.
fn print_with(
    c: &mut Client,
    roster: &mut Roster,
    events: Vec<Event>,
    catch_up: bool,
) -> Result<(), Fail> {
    for out in roster.links.update(c) {
        emit(&out)?;
    }
    let mut events = roster.settle(c, events, Instant::now());
    if catch_up {
        // The first sync's messages and files are stored and unread: the
        // catch-up prints them with the rest, in order, and only once.
        events.retain(|e| !matches!(e, Event::Message { .. } | Event::FileOffered { .. }));
    }
    let Outs {
        first,
        rest,
        mut read,
        mut closed,
    } = outs(c, roster, events);
    for out in first {
        emit(&out)?;
    }
    if catch_up {
        // A room that ended while nobody listened says so after its lines.
        for gid in unread(c, roster, &mut read)? {
            if !closed.contains(&gid) {
                emit(&Out::Closed {
                    group: group_name(c, gid),
                })?;
                closed.push(gid);
            }
        }
    }
    for out in rest {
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

/// Prints, after the first sync, what came while nobody listened: every
/// message and file each room holds that nobody has read, in `seq` order,
/// whether the first sync fetched it or something earlier did (the chat
/// screen, `socketchat sync`, or a pipe stopped before it printed). Each
/// line prints once, and is marked read only once it has printed.
pub(super) fn catch_up(c: &mut Client, roster: &mut Roster) -> Result<(), Fail> {
    let events = c.take_events();
    print_with(c, roster, events, true)
}

/// Ends the pipe: a new room still waiting for its name prints without
/// it, because the next pipe would not know that the room is new. Then
/// the history of the rooms that ended goes, as `purge` does it.
pub(super) fn finish(c: &mut Client, roster: &mut Roster) -> Result<(), Fail> {
    roster.stop_waiting();
    announce(c, roster)?;
    purge(c)
}

/// Prints the unread messages and files of every room, oldest first in
/// each, adding each to `read`. Gives the rooms that had already ended
/// and had lines to print, so `closed` can follow them. A room's own
/// lines and its notices are left out, as the live events leave them out.
/// A new room that waits for its name keeps its lines until it prints.
fn unread(
    c: &Client,
    roster: &Roster,
    read: &mut Vec<(GroupId, u64)>,
) -> Result<Vec<GroupId>, Fail> {
    let mut ended = Vec::new();
    for g in c.groups().into_iter().filter(|g| !roster.waits(g.id)) {
        let me = c.my_group_key(g.id);
        let mut printed = false;
        for line in c.unseen_lines(g.id) {
            let mine = line.sender_key.is_some() && line.sender_key == me;
            let out = match line.file {
                _ if mine || line.topic => None,
                Some(fid) if line.notice => c
                    .shared_files(g.id)
                    .into_iter()
                    .find(|f| f.offer.id == fid)
                    .map(|f| Out::File {
                        group: group_name(c, g.id),
                        from: clean_name(&f.from),
                        file: hex(&f.offer.id.0),
                        name: clean_text(&f.offer.name),
                        size: f.offer.size,
                        mime: clean_text(&f.offer.mime),
                    }),
                None if !line.notice => Some(Out::Message {
                    group: group_name(c, g.id),
                    from: clean_name(&line.sender),
                    text: clean_text(&line.text),
                    at: i64::try_from(line.sent_unix).unwrap_or(i64::MAX),
                    seq: line.seq,
                    notice: false,
                }),
                _ => None,
            };
            if let Some(out) = out {
                emit(&out)?;
                read.push((g.id, line.seq));
                printed = true;
            }
        }
        if printed && g.left {
            ended.push(g.id);
        }
    }
    Ok(ended)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Ada's room, with Bo's join waiting for her app. Her app lets him in
    /// but fails before it shares the room's name, which goes on her next
    /// sync.
    struct Late {
        server: socketchat_server::ServerHandle,
        _dirs: Vec<tempfile::TempDir>,
        ada: Client,
        bo: Client,
        room: GroupId,
        roster: Roster,
    }

    async fn late() -> Late {
        let data = tempfile::tempdir().unwrap();
        socketchat_server::init(data.path(), "127.0.0.1").unwrap();
        let mut cfg = socketchat_server::Config::load(data.path()).unwrap();
        cfg.listen = "127.0.0.1:0".parse().unwrap();
        let server = socketchat_server::Server::start(cfg.clone()).await.unwrap();
        cfg.listen = server.addr;
        cfg.save().unwrap();
        let link = socketchat_server::make_server_invite(data.path()).unwrap();
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut ada = Client::create_profile(a.path(), "a test passphrase", "Ada")
            .await
            .unwrap();
        ada.join(&link).await.unwrap();
        let room = ada.create_group("Book club").await.unwrap();
        let invite = ada.invite(Some(room), false).await.unwrap().0;
        let mut bo = Client::create_profile(b.path(), "a test passphrase", "Bo")
            .await
            .unwrap();
        bo.join(&invite).await.unwrap();
        bo.take_events();
        let roster = Roster::of(&bo);
        ada.test_fail_next_after_add(room);
        let _ = ada.sync().await;
        bo.sync().await.unwrap();
        Late {
            server,
            _dirs: vec![data, a, b],
            ada,
            bo,
            room,
            roster,
        }
    }

    /// What the pipe prints for the events Bo's app has kept, as JSON.
    fn printed(l: &mut Late, now: Instant) -> Vec<serde_json::Value> {
        let events = l.bo.take_events();
        let events = l.roster.settle(&l.bo, events, now);
        let o = outs(&l.bo, &mut l.roster, events);
        let mut all: Vec<Out> = o.first;
        all.extend(o.rest);
        all.extend(l.roster.update(&l.bo));
        all.iter()
            .map(|o| serde_json::to_value(o).unwrap())
            .collect()
    }

    fn kinds(all: &[serde_json::Value]) -> Vec<&str> {
        all.iter().map(|v| v["ev"].as_str().unwrap()).collect()
    }

    #[tokio::test]
    async fn a_new_room_prints_once_its_name_is_here() {
        let mut l = late().await;
        let now = Instant::now();
        assert_eq!(printed(&mut l, now), Vec::<serde_json::Value>::new());
        // Ada's next sync shares the name; she writes at once too.
        l.ada.sync().await.unwrap();
        l.ada.send_text(l.room, "welcome").await.unwrap();
        l.bo.sync().await.unwrap();
        let all = printed(&mut l, now);
        assert_eq!(all[0]["ev"], "room", "{all:?}");
        assert!(all.iter().any(|v| v["text"] == "welcome"), "{all:?}");
        assert!(!kinds(&all).contains(&"renamed"), "{all:?}");
        for v in all.iter().filter(|v| v.get("group").is_some()) {
            assert_eq!(v["group"], "Book club", "{all:?}");
        }
        l.server.shutdown();
    }

    #[tokio::test]
    async fn a_room_whose_name_is_late_prints_without_it_then_says_the_name() {
        let mut l = late().await;
        let now = Instant::now();
        assert!(printed(&mut l, now).is_empty());
        // A message is not held longer than the wait for the name.
        assert!(l.roster.idle(now) <= Duration::from_secs(2));
        let later = now + Duration::from_secs(2);
        let all = printed(&mut l, later);
        assert_eq!(all[0]["ev"], "room", "{all:?}");
        assert_eq!(all[0]["group"], "a chat", "{all:?}");
        assert!(l.roster.idle(later) >= Duration::from_secs(60));
        l.ada.sync().await.unwrap();
        l.bo.sync().await.unwrap();
        let all = printed(&mut l, later);
        assert_eq!(
            all[0],
            serde_json::json!({"ev":"renamed","group":"Book club","old":"a chat"}),
            "{all:?}"
        );
        assert!(!kinds(&all).contains(&"room"), "{all:?}");
        l.server.shutdown();
    }

    #[tokio::test]
    async fn a_room_that_ends_before_its_name_came_still_prints() {
        let mut l = late().await;
        let now = Instant::now();
        assert!(printed(&mut l, now).is_empty());
        let bo = l.ada.members(l.room).into_iter().find(|m| !m.me).unwrap();
        l.ada.remove_member(l.room, &bo.key).await.unwrap();
        let _ = l.bo.sync().await;
        let all = printed(&mut l, now);
        let kinds = kinds(&all);
        assert_eq!(kinds.first(), Some(&"room"), "{all:?}");
        assert_eq!(
            kinds.iter().filter(|k| **k == "closed").count(),
            1,
            "{all:?}"
        );
        l.server.shutdown();
    }
}
