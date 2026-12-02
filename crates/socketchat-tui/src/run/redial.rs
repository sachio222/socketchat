//! Tries to reach each server whose connection is down, apart from the
//! screen's loop, so a server that does not answer never holds up the rooms
//! on the others or the keys the person types. The pipe does the same with
//! its own `Links`.

use std::collections::{HashMap, HashSet};

use socketchat_core::client::{Client, Dialed};
use socketchat_core::retry::Backoff;
use tokio::task::{Id, JoinSet};

/// The tries under way to reach servers that are down.
pub(super) struct Redial {
    /// Each try, a task of its own.
    tries: JoinSet<Dialed>,
    /// The server each try is for.
    trying: HashMap<Id, i64>,
    /// Servers seen down, so each outage is counted once.
    down: HashSet<i64>,
    /// How long to wait before each server's next try.
    backoff: Backoff,
}

impl Redial {
    pub(super) fn new() -> Redial {
        Redial {
            tries: JoinSet::new(),
            trying: HashMap::new(),
            down: HashSet::new(),
            backoff: Backoff::new(),
        }
    }

    /// The servers a sync leaves out: down, with a try under way to bring
    /// each back. A server that went down without one yet is still tried
    /// by the sync itself, within its short opening limit.
    pub(super) fn skip(&self, c: &Client) -> Vec<i64> {
        c.links()
            .into_iter()
            .filter(|l| !l.alive && self.trying.values().any(|&t| t == l.id))
            .map(|l| l.id)
            .collect()
    }

    /// Starts a try for each server that is down and has none under way,
    /// after that server's wait (`Backoff`: 1 s, doubling after each failed
    /// try, up to 60 s).
    pub(super) fn retry(&mut self, c: &Client) {
        for l in c.links() {
            if l.alive {
                self.down.remove(&l.id);
                continue;
            }
            if self.down.insert(l.id) {
                self.backoff.down(l.id);
            }
            if self.trying.values().any(|&t| t == l.id) {
                continue;
            }
            let Some(dial) = c.dial(l.id) else { continue };
            let wait = self.backoff.delay(l.id);
            let task = self.tries.spawn(async move {
                tokio::time::sleep(wait).await;
                dial.await
            });
            self.trying.insert(task.id(), l.id);
        }
    }

    /// Notes how a try for `id` went: `ok` when its connection was taken.
    pub(super) fn tried(&mut self, id: i64, ok: bool) {
        if ok {
            self.backoff.connected(id);
        } else {
            self.backoff.failed(id);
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
