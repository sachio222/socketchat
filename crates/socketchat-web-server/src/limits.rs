//! How fast one address, one website or one connection may go.

use std::collections::HashMap;
use std::hash::Hash;
use std::net::IpAddr;

/// Refills at `per_sec` up to `burst`.
#[derive(Clone, Copy, Debug)]
pub struct Rate {
    pub burst: f64,
    pub per_sec: f64,
}

impl Rate {
    pub const fn new(burst: u32, per: u32, secs: u32) -> Rate {
        Rate {
            burst: burst as f64,
            per_sec: per as f64 / secs as f64,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Bucket {
    left: f64,
    at: u64,
}

impl Bucket {
    pub fn full(r: Rate, now: u64) -> Bucket {
        Bucket {
            left: r.burst,
            at: now,
        }
    }

    /// Takes one, or says how many seconds until there is one.
    pub fn take(&mut self, r: Rate, now: u64) -> Result<(), u32> {
        let gained = now.saturating_sub(self.at) as f64 * r.per_sec;
        self.left = (self.left + gained).min(r.burst);
        self.at = self.at.max(now);
        if self.left >= 1.0 {
            self.left -= 1.0;
            return Ok(());
        }
        Err(((1.0 - self.left) / r.per_sec).ceil().max(1.0) as u32)
    }

    fn refilled(&self, r: Rate, now: u64) -> bool {
        self.left + now.saturating_sub(self.at) as f64 * r.per_sec >= r.burst
    }
}

/// One bucket for each of many addresses or websites. Kept in memory only.
pub(crate) struct Buckets<K> {
    rate: Rate,
    held: HashMap<K, Bucket>,
}

/// Buckets kept at once. Past this the full ones are dropped, and with none
/// full a newcomer waits: memory stays bounded under a flood.
const MOST: usize = 50_000;

impl<K: Hash + Eq> Buckets<K> {
    pub fn new(rate: Rate) -> Self {
        Buckets {
            rate,
            held: HashMap::new(),
        }
    }

    pub fn take(&mut self, k: K, now: u64) -> Result<(), u32> {
        if self.held.len() >= MOST && !self.held.contains_key(&k) {
            self.sweep(now);
            if self.held.len() >= MOST {
                return Err(60);
            }
        }
        let rate = self.rate;
        self.held
            .entry(k)
            .or_insert_with(|| Bucket::full(rate, now))
            .take(rate, now)
    }

    pub fn sweep(&mut self, now: u64) {
        let rate = self.rate;
        self.held.retain(|_, b| !b.refilled(rate, now));
    }
}

/// The address a limit counts: a whole /64 for IPv6, because one customer
/// line holds that many addresses.
pub(crate) fn counted(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v) => {
            let mut s = v.segments();
            s[4..].fill(0);
            IpAddr::V6(s.into())
        }
        v4 => v4,
    }
}
