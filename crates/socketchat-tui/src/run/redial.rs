//! Tries to reach each server whose connection is down, apart from the
//! screen's loop, so a server that does not answer never holds up the rooms
//! on the others or the keys the person types. The pipe does the same with
//! its own `Links`.

use std::collections::HashMap;
use std::time::Duration;

use socketchat_core::client::{Client, Dialed};
use tokio::task::{Id, JoinSet};

/// How long the screen waits before it tries a server that is down again.
pub(super) const RETRY: Duration = Duration::from_secs(1);

/// The tries under way to reach servers that are down.
pub(super) struct Redial {
    /// Each try, a task of its own.
    tries: JoinSet<Dialed>,
    /// The server each try is for.
    trying: HashMap<Id, i64>,
}

impl Redial {
    pub(super) fn new() -> Redial {
        Redial {
            tries: JoinSet::new(),
            trying: HashMap::new(),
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

    /// Starts a try, `RETRY` from now, for each server that is down and has
    /// none under way.
    pub(super) fn retry(&mut self, c: &Client) {
        for l in c.links() {
            if l.alive || self.trying.values().any(|&t| t == l.id) {
                continue;
            }
            let Some(dial) = c.dial(l.id) else { continue };
            let task = self.tries.spawn(async move {
                tokio::time::sleep(RETRY).await;
                dial.await
            });
            self.trying.insert(task.id(), l.id);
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
