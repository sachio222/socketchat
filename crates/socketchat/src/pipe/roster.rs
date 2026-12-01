//! Who is in each room, as the last sync left it, and which servers are
//! down: what the pipe compares against to say who came and went, and to
//! say `disconnected` once per outage.

use std::collections::HashMap;

use socketchat_core::client::Client;
use socketchat_core::sanitize::clean_name;
use socketchat_proto::msg::{GroupId, Key};

use super::links::Links;
use super::protocol::Out;
use crate::group_name;

/// One member of a room as the last sync left it.
struct Seen {
    key: Key,
    name: String,
    verified: bool,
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

    /// Notes the name a new room is printed with.
    pub(super) fn entered(&mut self, c: &Client, gid: GroupId) {
        self.names.insert(gid, group_name(c, gid));
    }

    /// `joined` and `left` events for what changed since the last call. A
    /// room seen for the first time is taken as it is, with nothing
    /// reported, and a room that is gone is dropped quietly.
    pub(super) fn update(&mut self, c: &Client) -> Vec<Out> {
        let now = Roster::members(c);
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
