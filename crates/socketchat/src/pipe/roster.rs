//! Who is in each room, as the last sync left it, and whether the server
//! connection is down: what the pipe compares against to say who came and
//! went, and to say `disconnected` once per outage.

use std::collections::HashMap;

use socketchat_core::client::Client;
use socketchat_core::sanitize::clean_name;
use socketchat_proto::msg::{GroupId, Key};

use super::protocol::Out;
use crate::group_name;

/// One member of a room as the last sync left it.
struct Seen {
    key: Key,
    name: String,
    verified: bool,
}

/// What the last sync left: who is in each room, so the next can say who
/// came and who went, and whether the server connection is down, so that
/// `disconnected` prints once per outage and not once per failed retry.
pub(super) struct Roster {
    rooms: HashMap<GroupId, Vec<Seen>>,
    pub(super) offline: bool,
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
            offline: false,
        }
    }

    /// Turns what the client reported into the connection events to print,
    /// once per change. `synced` is whether a sync ran and ended without
    /// error. A lost connection prints `disconnected` the first time; a sync
    /// that then finds none lost prints `reconnected`. (The client says
    /// `reconnected` only for a connection it still held, which a sync
    /// that saw the loss has already dropped, so its word is not used.)
    pub(super) fn link(&mut self, outs: Vec<Out>, synced: bool) -> Vec<Out> {
        let lost = outs.iter().any(|o| matches!(o, Out::Disconnected));
        let mut rest: Vec<Out> = outs
            .into_iter()
            .filter(|o| !matches!(o, Out::Disconnected | Out::Reconnected))
            .collect();
        if lost && !self.offline {
            self.offline = true;
            rest.insert(0, Out::Disconnected);
        } else if !lost && synced && self.offline {
            self.offline = false;
            rest.insert(0, Out::Reconnected);
        }
        rest
    }

    /// Notes that a command found the server out of reach before any sync
    /// did, and gives the `disconnected` to print, once per outage.
    pub(super) fn went_offline(&mut self) -> Option<Out> {
        (!std::mem::replace(&mut self.offline, true)).then_some(Out::Disconnected)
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
