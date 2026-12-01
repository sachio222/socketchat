//! The connection to each server: which are down, as the pipe has said,
//! and the tries to reach them again. A server that is down is tried apart
//! from the loop, so one that does not answer never holds up the rooms on
//! the others.

use std::collections::HashMap;
use std::time::Duration;

use socketchat_core::client::{Client, Dialed};
use tokio::task::{Id, JoinSet};

use super::protocol::Out;

/// How long the pipe waits before it tries a server that is down again.
pub(super) const RETRY: Duration = Duration::from_secs(1);

/// Which servers are down, and the tries under way to reach them.
pub(super) struct Links {
    /// Servers the pipe said `disconnected` for, by id, with their names.
    down: HashMap<i64, String>,
    /// Tries to reach a server that is down, each a task of its own.
    tries: JoinSet<Dialed>,
    /// The server each try is for.
    trying: HashMap<Id, i64>,
}

impl Links {
    pub(super) fn new() -> Links {
        Links {
            down: HashMap::new(),
            tries: JoinSet::new(),
            trying: HashMap::new(),
        }
    }

    /// The servers whose connection is not alive: a sync leaves them out,
    /// and a try made apart from it brings each back.
    pub(super) fn skip(c: &Client) -> Vec<i64> {
        c.links()
            .into_iter()
            .filter(|l| !l.alive)
            .map(|l| l.id)
            .collect()
    }

    /// The `disconnected` and `reconnected` events for what changed since
    /// the last call, once per change and per server.
    pub(super) fn update(&mut self, c: &Client) -> Vec<Out> {
        let mut outs = Vec::new();
        for l in c.links() {
            if l.alive {
                if let Some(text) = self.down.remove(&l.id) {
                    outs.push(Out::Reconnected { server: Some(text) });
                }
            } else if let std::collections::hash_map::Entry::Vacant(e) = self.down.entry(l.id) {
                e.insert(l.text.clone());
                outs.push(Out::Disconnected {
                    server: Some(l.text),
                });
            }
        }
        outs
    }

    /// Starts a try, `RETRY` from now, for each server that is down and has
    /// none under way.
    pub(super) fn retry(&mut self, c: &Client) {
        for &id in self.down.keys() {
            if self.trying.values().any(|&t| t == id) {
                continue;
            }
            let Some(dial) = c.dial(id) else { continue };
            let task = self.tries.spawn(async move {
                tokio::time::sleep(RETRY).await;
                dial.await
            });
            self.trying.insert(task.id(), id);
        }
    }

    /// The next try that ended. Never ends while none is under way.
    pub(super) async fn next(&mut self) -> Dialed {
        loop {
            match self.tries.join_next_with_id().await {
                Some(Ok((task, d))) => {
                    self.trying.remove(&task);
                    return d;
                }
                // A try that panicked is started again on the next turn.
                Some(Err(e)) => {
                    self.trying.remove(&e.id());
                }
                None => std::future::pending::<()>().await,
            }
        }
    }
}
