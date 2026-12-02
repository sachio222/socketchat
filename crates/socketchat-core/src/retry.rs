//! How long to wait before trying a server that is down again: 1 s after
//! it goes down, then twice as long after each failed try, up to 60 s,
//! each wait a fifth longer or shorter at random so that many apps cut off
//! from one server at once do not all come back at the same moment.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use rand_core::{OsRng, RngCore};

/// The wait before the first try.
pub const FIRST: Duration = Duration::from_secs(1);

/// The longest wait between tries.
pub const MOST: Duration = Duration::from_secs(60);

/// A server that stays connected this long counts as back: the next time
/// it goes down, the waits start again from [`FIRST`]. One that drops
/// sooner counts as another failed try.
pub const STEADY: Duration = Duration::from_secs(60);

/// The waits for each server, by its id.
#[derive(Debug, Default)]
pub struct Backoff {
    /// Failed tries since the server last stayed up for [`STEADY`].
    fails: HashMap<i64, u32>,
    /// When a try last connected, for each server that is up.
    up_since: HashMap<i64, Instant>,
}

impl Backoff {
    pub fn new() -> Backoff {
        Backoff::default()
    }

    /// The wait before the next try for `id`, without the random part.
    pub fn base(&self, id: i64) -> Duration {
        let n = self.fails.get(&id).copied().unwrap_or(0).min(16);
        FIRST.saturating_mul(1 << n).min(MOST)
    }

    /// The wait before the next try for `id`: [`Backoff::base`], a fifth
    /// longer or shorter at random.
    pub fn delay(&self, id: i64) -> Duration {
        let base = self.base(id);
        // 0..=400 thousandths, then 800..=1200: from 0.8 to 1.2 times.
        let per_mille = 800 + u64::from(OsRng.next_u32() % 401);
        Duration::from_millis(
            u64::try_from(base.as_millis()).unwrap_or(u64::MAX) * per_mille / 1000,
        )
    }

    /// A try to reach `id` failed.
    pub fn failed(&mut self, id: i64) {
        *self.fails.entry(id).or_default() += 1;
    }

    /// A try to reach `id` connected and signed in.
    pub fn connected(&mut self, id: i64) {
        self.up_since.insert(id, Instant::now());
    }

    /// `id` is down again. After [`STEADY`] up, the waits start over; a
    /// server that drops sooner counts the drop as another failed try.
    pub fn down(&mut self, id: i64) {
        match self.up_since.remove(&id) {
            Some(t) if t.elapsed() >= STEADY => {
                self.fails.remove(&id);
            }
            Some(_) => self.failed(id),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1, 2, 4 ... seconds after each failed try, at most 60.
    #[test]
    fn waits_double_after_each_failed_try_up_to_a_minute() {
        let mut b = Backoff::new();
        let mut seen = vec![b.base(7)];
        for _ in 0..8 {
            b.failed(7);
            seen.push(b.base(7));
        }
        let secs: Vec<u64> = seen.iter().map(Duration::as_secs).collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(b.base(8), FIRST, "another server has its own count");
    }

    /// Each wait is within a fifth of its base, and they are not all the
    /// same.
    #[test]
    fn each_wait_is_within_a_fifth_of_its_base() {
        let mut b = Backoff::new();
        b.failed(1);
        let waits: Vec<Duration> = (0..200).map(|_| b.delay(1)).collect();
        for w in &waits {
            assert!(
                (Duration::from_millis(1600)..=Duration::from_millis(2400)).contains(w),
                "{w:?}"
            );
        }
        assert!(waits.iter().any(|w| *w != waits[0]), "no jitter");
    }

    /// A server that connects and drops at once counts that as a failed
    /// try; one that stayed up long enough starts again from one second.
    #[test]
    fn a_quick_drop_counts_as_a_failed_try() {
        let mut b = Backoff::new();
        b.failed(3);
        b.connected(3);
        b.down(3);
        assert_eq!(b.base(3), Duration::from_secs(4));
        b.up_since.insert(3, Instant::now() - STEADY);
        b.down(3);
        assert_eq!(b.base(3), FIRST);
    }
}
