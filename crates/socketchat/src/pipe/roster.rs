//! Who is in each room, as the last sync left it, and which servers are
//! down: what the pipe compares against to say who came and went, and to
//! say `disconnected` once per outage.

use std::collections::HashMap;
use std::time::Duration;

use socketchat_core::client::{Client, Event};
use socketchat_core::sanitize::clean_name;
use socketchat_proto::msg::{GroupId, Key};
use tokio::time::Instant;

use super::links::Links;
use super::protocol::Out;
use crate::group_name;

/// One member of a room as the last sync left it.
struct Seen {
    key: Key,
    name: String,
    verified: bool,
}

/// How long a new room waits for its name before it prints without one.
/// The member who lets someone in sends the name right after, so it is
/// nearly always here within milliseconds; it can stay away when that
/// member's app stops or the room's posting limit holds it back.
pub(super) const NAME_WAIT: Duration = Duration::from_secs(2);

/// A new room whose name has not come, and its events so far.
struct Unnamed {
    room: GroupId,
    until: Instant,
    events: Vec<Event>,
}

/// The room an event the pipe prints belongs to.
fn room_of(e: &Event) -> Option<GroupId> {
    match e {
        Event::Joined { group, .. }
        | Event::GroupRenamed { group }
        | Event::TopicChanged { group }
        | Event::SettingsChanged { group }
        | Event::CloseVote { group, .. }
        | Event::InviteConfirmed { group, .. }
        | Event::Message { group, .. }
        | Event::FileOffered { group, .. }
        | Event::Closed { group, .. }
        | Event::Left { group, .. } => Some(*group),
        _ => None,
    }
}

/// Whether room `gid` has its name. A direct message never gets one.
fn has_name(c: &Client, gid: GroupId) -> bool {
    c.groups()
        .iter()
        .any(|g| g.id == gid && (g.is_dm || !clean_name(&g.name).is_empty()))
}

/// What the last sync left: who is in each room, so the next can say who
/// came and who went; which servers are down, so that `disconnected`
/// prints once per outage and not once per failed retry; and, after a
/// sync that failed, when the next may start.
pub(super) struct Roster {
    rooms: HashMap<GroupId, Vec<Seen>>,
    /// Each room's name as the pipe last printed it, so a new name prints
    /// once as `renamed`.
    names: HashMap<GroupId, String>,
    /// New rooms that have not printed, because their name has not come.
    unnamed: Vec<Unnamed>,
    pub(super) links: Links,
    /// After a sync that failed, the next waits until then, so a sync that
    /// keeps failing never spins.
    pub(super) rest_until: Option<tokio::time::Instant>,
}

impl Roster {
    /// The members of every room this profile is in, other than itself,
    /// whose profile has arrived. Until it does a member has no name yet
    /// and no verified mark, even one this profile invited, so `joined`
    /// waits for it, and a member who leaves before it arrives was never
    /// announced.
    fn members(c: &Client) -> HashMap<GroupId, Vec<Seen>> {
        c.groups()
            .into_iter()
            .filter(|g| !g.left)
            .map(|g| {
                let people = c
                    .members(g.id)
                    .into_iter()
                    .filter(|m| !m.me && m.introduced)
                    .map(|m| Seen {
                        key: m.key,
                        name: clean_name(&m.name),
                        verified: m.verified,
                    })
                    .collect();
                (g.id, people)
            })
            .collect()
    }

    /// The rooms as they are now, with nothing reported.
    pub(super) fn of(c: &Client) -> Roster {
        Roster {
            rooms: Roster::members(c),
            names: c
                .groups()
                .into_iter()
                .filter(|g| !g.left)
                .map(|g| (g.id, group_name(c, g.id)))
                .collect(),
            unnamed: Vec::new(),
            links: Links::new(),
            rest_until: None,
        }
    }

    /// The `renamed` event for room `gid`, if its name changed since the
    /// pipe last printed it. A room the pipe has not seen yet is taken as
    /// it is.
    pub(super) fn renamed(&mut self, c: &Client, gid: GroupId) -> Option<Out> {
        let now = group_name(c, gid);
        match self.names.insert(gid, now.clone()) {
            Some(old) if old != now => Some(Out::Renamed { group: now, old }),
            _ => None,
        }
    }

    /// The events to print now. A room's name comes in a message of its
    /// own, a moment after the join, so a new room with no name yet keeps
    /// its events, in order, until the name is here, the room has ended or
    /// `NAME_WAIT` is over.
    pub(super) fn settle(&mut self, c: &Client, events: Vec<Event>, now: Instant) -> Vec<Event> {
        // A sync reports a join after the room's first messages, so the new
        // rooms are found before any event is put with its room.
        for e in &events {
            if let Event::Joined { group, .. } = e {
                self.unnamed.push(Unnamed {
                    room: *group,
                    until: now + NAME_WAIT,
                    events: Vec::new(),
                });
            }
        }
        let mut rest = Vec::new();
        for e in events {
            let room = room_of(&e);
            match self.unnamed.iter_mut().find(|w| Some(w.room) == room) {
                Some(w) => w.events.push(e),
                None => rest.push(e),
            }
        }
        let mut ready = Vec::new();
        for w in std::mem::take(&mut self.unnamed) {
            let ended = w
                .events
                .iter()
                .any(|e| matches!(e, Event::Left { .. } | Event::Closed { .. }));
            if ended || now >= w.until || has_name(c, w.room) {
                ready.extend(w.events);
            } else {
                self.unnamed.push(w);
            }
        }
        ready.extend(rest);
        ready
    }

    /// Ends every wait for a name, so the next `settle` gives it all.
    pub(super) fn stop_waiting(&mut self) {
        let now = Instant::now();
        for w in &mut self.unnamed {
            w.until = now;
        }
    }

    /// Whether room `gid` is new and still waits for its name.
    pub(super) fn waits(&self, gid: GroupId) -> bool {
        self.unnamed.iter().any(|w| w.room == gid)
    }

    /// How long the loop may wait for a push: `IDLE_PIPE`, or less when a
    /// new room's wait for its name ends sooner.
    pub(super) fn idle(&self, now: Instant) -> Duration {
        self.unnamed
            .iter()
            .map(|w| w.until.saturating_duration_since(now))
            .fold(super::IDLE_PIPE, Duration::min)
    }

    /// Notes the name a new room is printed with.
    pub(super) fn entered(&mut self, c: &Client, gid: GroupId) {
        self.names.insert(gid, group_name(c, gid));
    }

    /// `joined` and `left` events for what changed since the last call. A
    /// room seen for the first time is taken as it is, with nothing
    /// reported, and a room that is gone is dropped quietly. A new room
    /// that waits for its name keeps its changes until it has printed.
    pub(super) fn update(&mut self, c: &Client) -> Vec<Out> {
        let mut now = Roster::members(c);
        for w in &self.unnamed {
            if let Some(before) = self.rooms.remove(&w.room) {
                now.insert(w.room, before);
            }
        }
        let mut outs = Vec::new();
        for (gid, people) in &now {
            let Some(before) = self.rooms.get(gid) else {
                continue;
            };
            let group = group_name(c, *gid);
            for p in people
                .iter()
                .filter(|p| !before.iter().any(|b| b.key == p.key))
            {
                outs.push(Out::Joined {
                    group: group.clone(),
                    name: p.name.clone(),
                    verified: p.verified,
                });
            }
            for b in before
                .iter()
                .filter(|b| !people.iter().any(|p| p.key == b.key))
            {
                outs.push(Out::Left {
                    group: group.clone(),
                    name: b.name.clone(),
                });
            }
        }
        self.rooms = now;
        outs
    }
}
