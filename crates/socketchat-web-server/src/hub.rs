//! What the server does with each request, apart from the network: every
//! function takes the time and returns what to send to whom.
//!
//! The server checks signatures, membership and order. It holds no key
//! that opens a message.

use std::collections::HashMap;
use std::net::IpAddr;

use openmls::messages::group_info::VerifiableGroupInfo;
use openmls::prelude::tls_codec::Deserialize as _;
use openmls::prelude::*;
use openmls_rust_crypto::{MemoryStorage, RustCrypto};
use rand_core::{OsRng, RngCore};
use rusqlite::{params, Connection, OptionalExtension as _};
use sha2::{Digest as _, Sha256};
use socketchat_web::link::link_use_ok;
use socketchat_web::list::{Newest, SignedList, DAY, GOOD_FOR};
use socketchat_web::packages::check_package;
use socketchat_web::room::{check_change, check_room, Change, Opening};
use socketchat_web::wire::{
    decode, encode, sign_in_ok, Admission, Ask, Entry, LinkUse, Locked, MsgId, Pack, Packs, Push,
    Refusal, Reply, Role, RoomInfo, SiteInfo, ToBrowser, ToServer, MAX_ASK, MAX_LOCKED,
    WEB_PROTOCOL,
};
use socketchat_web::{Key, RoomId};

use crate::alerts::{Address, Alert};
use crate::limits::{counted, Bucket, Buckets, Rate};
use crate::store::{self, Groups};

pub type SessionId = u64;
type Answer = Result<Reply, Refusal>;

/// Days a locked message waits for a device that has not fetched it.
pub const MESSAGE_DAYS: u64 = 7;
/// Days a change to a room's keys waits. Longer, because a member that
/// misses one can never read that room again.
pub const CHANGE_DAYS: u64 = 30;
/// Messages held in one room at once.
const ROOM_HOLDS: i64 = 1000;
const LARGEST_ENTRY: usize = MAX_ASK - 16 * 1024;
const FETCH_MOST: usize = 200;
const FETCH_BYTES: usize = 512 * 1024;
/// Other websites the owner is asked about at once.
const ASKING_MOST: i64 = 10;
const LINKS_MOST: i64 = 5;
const HOMES_MOST: i64 = 50;
const PACKS_MOST: usize = 40;
const LARGEST_PACK: usize = 8 * 1024;

#[derive(Clone, Debug)]
pub struct Limits {
    pub connections: usize,
    pub connections_per_site: usize,
    pub connections_per_address: usize,
    /// New connections from one address.
    pub connect: Rate,
    /// Pages asking whether the button may show, from one address.
    pub knock: Rate,
    /// Requests on one connection.
    pub customer_asks: Rate,
    pub device_asks: Rate,
    /// Messages in one room from one member.
    pub sends: Rate,
    /// "Is typing" from one connection.
    pub typing: Rate,
    pub rooms_per_address: Rate,
    pub rooms_per_site: Rate,
    /// Setup codes and inbox links tried from one address.
    pub tries: Rate,
    /// Alerts for one website. Someone who opens many chats at once cannot
    /// keep the owner's phone buzzing.
    pub alerts: Rate,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            connections: 4000,
            connections_per_site: 1000,
            connections_per_address: 30,
            connect: Rate::new(60, 60, 60),
            knock: Rate::new(300, 300, 60),
            customer_asks: Rate::new(60, 5, 1),
            device_asks: Rate::new(600, 50, 1),
            sends: Rate::new(20, 1, 2),
            typing: Rate::new(8, 1, 2),
            rooms_per_address: Rate::new(5, 5, 600),
            rooms_per_site: Rate::new(60, 120, 3600),
            tries: Rate::new(10, 10, 600),
            alerts: Rate::new(20, 20, 3600),
        }
    }
}

/// Where a connection comes from, by the `Origin` the browser named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entrance {
    /// The server's own pages: the inbox and the setup page.
    Inbox,
    /// A website, by its host.
    Shop(String),
}

struct Session {
    site: Key,
    ip: IpAddr,
    entrance: Entrance,
    challenge: [u8; 32],
    /// The key this connection proved it holds.
    key: Option<Key>,
    asks: Bucket,
    sends: Bucket,
    typing: Bucket,
    /// The chat an owner's device has on screen.
    viewing: Option<RoomId>,
}

#[derive(Default, Debug, Clone)]
pub struct Counts {
    pub sites: u64,
    pub connections: u64,
    pub rooms: u64,
    pub messages: u64,
    pub refused: u64,
    pub alerts: u64,
    /// Alerts that no push company took.
    pub alerts_dropped: u64,
}

/// A frame for one connection or its end, or an alert for a device.
#[derive(Debug, PartialEq, Eq)]
pub enum Deliver {
    Frame(SessionId, Vec<u8>),
    Close(SessionId),
    Alert(Alert),
}

pub struct Hub {
    db: Connection,
    crypto: RustCrypto,
    sessions: HashMap<SessionId, Session>,
    next: SessionId,
    limits: Limits,
    connects: Buckets<IpAddr>,
    knocks: Buckets<IpAddr>,
    rooms_by_ip: Buckets<IpAddr>,
    rooms_by_site: Buckets<Key>,
    tries: Buckets<IpAddr>,
    alerts: Buckets<Key>,
    /// The key browsers need for alerts, empty without alerts.
    pub alert_key: Vec<u8>,
    pub counts: Counts,
}

fn trouble(e: impl std::fmt::Display) -> Refusal {
    // The cause goes to the operator's log. It names no key and no address.
    eprintln!("could not save: {e}");
    Refusal::Trouble
}

fn no(why: &str) -> Refusal {
    Refusal::NotAllowed(why.into())
}

fn key(b: Vec<u8>) -> rusqlite::Result<Key> {
    b.try_into()
        .map(Key)
        .map_err(|_| rusqlite::Error::InvalidQuery)
}

fn mls_id(r: &RoomId) -> GroupId {
    GroupId::from_slice(&r.0)
}

/// `www.` and the bare name count as one website.
fn home_of(host: &str) -> String {
    let h = host.to_ascii_lowercase();
    h.strip_prefix("www.").unwrap_or(&h).to_string()
}

struct RoomRow {
    site: Key,
    customer: Key,
    number: u32,
    opened: u64,
    closed: bool,
    epoch: u64,
    last: u64,
}

impl Hub {
    pub fn open(path: Option<&std::path::Path>, limits: Limits) -> Result<Hub, String> {
        Ok(Hub {
            db: store::open(path)?,
            crypto: RustCrypto::default(),
            sessions: HashMap::new(),
            next: 1,
            connects: Buckets::new(limits.connect),
            knocks: Buckets::new(limits.knock),
            rooms_by_ip: Buckets::new(limits.rooms_per_address),
            rooms_by_site: Buckets::new(limits.rooms_per_site),
            tries: Buckets::new(limits.tries),
            alerts: Buckets::new(limits.alerts),
            alert_key: Vec::new(),
            limits,
            counts: Counts::default(),
        })
    }

    /// A one-time code that lets one browser make one site here. Only its
    /// hash is stored.
    pub fn new_code(&mut self) -> Result<[u8; 16], String> {
        let mut c = [0u8; 16];
        OsRng.fill_bytes(&mut c);
        self.db
            .execute(
                "INSERT INTO codes (hash) VALUES (?1)",
                [Sha256::digest(c).as_slice()],
            )
            .map_err(|e| e.to_string())?;
        Ok(c)
    }

    pub fn has_sites(&self) -> bool {
        self.db
            .query_row("SELECT EXISTS(SELECT 1 FROM sites)", [], |r| r.get(0))
            .unwrap_or(false)
    }

    // ---- Websites ----

    fn newest(&self, site: &Key) -> Result<Newest, Refusal> {
        let row: Option<(Vec<u8>, Vec<u8>)> = self
            .db
            .query_row(
                "SELECT body, sig FROM sites WHERE key = ?1",
                [site.0.as_slice()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(trouble)?;
        let (body, sig) = row.ok_or(Refusal::NoSite)?;
        let sig = sig.try_into().map_err(|_| Refusal::Trouble)?;
        let s = SignedList {
            body,
            sig: socketchat_web::Sig(sig),
        };
        let n = Newest::restore(site, Some(&s));
        if n.list().is_none() {
            return Err(Refusal::Trouble);
        }
        Ok(n)
    }

    fn is_device(&self, site: &Key, k: &Key) -> bool {
        self.newest(site)
            .is_ok_and(|n| n.list().is_some_and(|l| l.has(k)))
    }

    /// Whether the line for `site` may run on `host`. The first website
    /// that loads it becomes its home; later ones wait for the owner.
    pub fn knock(
        &mut self,
        site: &Key,
        host: &str,
        ip: IpAddr,
        now: u64,
    ) -> (Result<(), Refusal>, Vec<Deliver>) {
        let mut out = Vec::new();
        if let Err(retry_secs) = self.knocks.take(counted(ip), now) {
            return (Err(Refusal::TooMany { retry_secs }), out);
        }
        let r = self.knock_in(site, host, now, &mut out);
        (r, out)
    }

    fn knock_in(
        &mut self,
        site: &Key,
        host: &str,
        now: u64,
        out: &mut Vec<Deliver>,
    ) -> Result<(), Refusal> {
        let newest = self.newest(site)?;
        let host = home_of(host);
        if host.is_empty() || host.len() > 253 {
            return Err(Refusal::WrongSite);
        }
        let known: Option<bool> = self
            .db
            .query_row(
                "SELECT allowed FROM hosts WHERE site = ?1 AND host = ?2",
                params![site.0.as_slice(), host],
                |r| r.get(0),
            )
            .optional()
            .map_err(trouble)?;
        let homes = self.count_hosts(site, true)?;
        let allowed = known == Some(true) || homes == 0;
        if known.is_none() && (homes == 0 || self.count_hosts(site, false)? < ASKING_MOST) {
            self.db
                .execute(
                    "INSERT INTO hosts (site, host, allowed) VALUES (?1, ?2, ?3)",
                    params![site.0.as_slice(), host, allowed],
                )
                .map_err(trouble)?;
            self.tell_devices(site, out);
        }
        if !allowed {
            return Err(Refusal::WrongSite);
        }
        if !newest.fresh(now) {
            return Err(Refusal::ListExpired);
        }
        Ok(())
    }

    fn count_hosts(&self, site: &Key, allowed: bool) -> Result<i64, Refusal> {
        self.db
            .query_row(
                "SELECT count(*) FROM hosts WHERE site = ?1 AND allowed = ?2",
                params![site.0.as_slice(), allowed],
                |r| r.get(0),
            )
            .map_err(trouble)
    }

    fn hosts(&self, site: &Key, allowed: bool) -> Vec<String> {
        let mut q = match self
            .db
            .prepare("SELECT host FROM hosts WHERE site = ?1 AND allowed = ?2 ORDER BY rowid")
        {
            Ok(q) => q,
            Err(_) => return Vec::new(),
        };
        q.query_map(params![site.0.as_slice(), allowed], |r| r.get(0))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    fn info(&self, site: &Key, device: &Key) -> SiteInfo {
        let waiting = self
            .db
            .prepare("SELECT ask FROM links WHERE site = ?1 AND state = 1 AND ask IS NOT NULL")
            .and_then(|mut q| {
                q.query_map([site.0.as_slice()], |r| r.get::<_, Vec<u8>>(0))
                    .map(|rows| rows.flatten().filter_map(|b| decode(&b)).collect())
            })
            .unwrap_or_default();
        SiteInfo {
            homes: self.hosts(site, true),
            asking: self.hosts(site, false),
            packages: self.singles(site, device).unwrap_or(0),
            waiting,
            alert_key: self.alert_key.clone(),
            alerts: self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM alerts WHERE site = ?1 AND device = ?2)",
                    params![site.0.as_slice(), device.0.as_slice()],
                    |r| r.get(0),
                )
                .unwrap_or(false),
        }
    }

    fn singles(&self, site: &Key, device: &Key) -> Result<u32, Refusal> {
        self.db
            .query_row(
                "SELECT count(*) FROM packs WHERE site = ?1 AND device = ?2 AND reusable = 0",
                params![site.0.as_slice(), device.0.as_slice()],
                |r| r.get(0),
            )
            .map_err(trouble)
    }

    // ---- Connections ----

    /// Opens a connection for `site`, or says why not. Either way there may
    /// be something to tell the owner's devices.
    #[allow(clippy::type_complexity)]
    pub fn connect(
        &mut self,
        site: Key,
        entrance: Entrance,
        ip: IpAddr,
        now: u64,
    ) -> (Result<(SessionId, Vec<u8>), Refusal>, Vec<Deliver>) {
        let mut out = Vec::new();
        let r = self.connect_in(site, entrance, ip, now, &mut out);
        (r, out)
    }

    fn connect_in(
        &mut self,
        site: Key,
        entrance: Entrance,
        ip: IpAddr,
        now: u64,
        out: &mut Vec<Deliver>,
    ) -> Result<(SessionId, Vec<u8>), Refusal> {
        let ip = counted(ip);
        self.connects
            .take(ip, now)
            .map_err(|retry_secs| Refusal::TooMany { retry_secs })?;
        let busy = Refusal::TooMany { retry_secs: 60 };
        let from_here = self.sessions.values().filter(|s| s.ip == ip).count();
        if from_here >= self.limits.connections_per_address {
            return Err(busy);
        }
        // The owner can always get in, however many customers there are.
        if let Entrance::Shop(_) = entrance {
            let at_site = self.sessions.values().filter(|s| s.site == site).count();
            if self.sessions.len() >= self.limits.connections
                || at_site >= self.limits.connections_per_site
            {
                return Err(busy);
            }
        }
        if let Entrance::Shop(host) = &entrance {
            self.knock_in(&site, host, now, out)?;
        }
        let rate = match entrance {
            Entrance::Inbox => self.limits.device_asks,
            Entrance::Shop(_) => self.limits.customer_asks,
        };
        let mut challenge = [0u8; 32];
        OsRng.fill_bytes(&mut challenge);
        let id = self.next;
        self.next += 1;
        self.counts.connections += 1;
        self.sessions.insert(
            id,
            Session {
                site,
                ip,
                entrance,
                challenge,
                key: None,
                asks: Bucket::full(rate, now),
                sends: Bucket::full(self.limits.sends, now),
                typing: Bucket::full(self.limits.typing, now),
                viewing: None,
            },
        );
        let hello = ToBrowser::Hello {
            version: WEB_PROTOCOL,
            challenge,
        };
        Ok((id, encode(&hello)))
    }

    pub fn disconnect(&mut self, id: SessionId) {
        self.sessions.remove(&id);
    }

    fn push(&self, site: &Key, to: &[Key], p: &Push, but: SessionId, out: &mut Vec<Deliver>) {
        let bytes = encode(&ToBrowser::Push(p.clone()));
        for (id, s) in &self.sessions {
            if *id != but && s.site == *site && s.key.is_some_and(|k| to.contains(&k)) {
                out.push(Deliver::Frame(*id, bytes.clone()));
            }
        }
    }

    /// Sends each owner device what its inbox shows about the line.
    fn tell_devices(&self, site: &Key, out: &mut Vec<Deliver>) {
        let Ok(n) = self.newest(site) else { return };
        for k in n.list().map(|l| l.keys()).unwrap_or_default() {
            let p = Push::Site(Box::new(self.info(site, &k)));
            self.push(site, &[k], &p, 0, out);
        }
    }

    // ---- Requests ----

    /// Handles one message from a browser. Everything it changes in the
    /// database is saved together or not at all.
    pub fn receive(&mut self, id: SessionId, bytes: &[u8], now: u64) -> Vec<Deliver> {
        let mut out = Vec::new();
        let rate = match self.sessions.get(&id).map(|s| &s.entrance) {
            Some(Entrance::Inbox) => self.limits.device_asks,
            Some(Entrance::Shop(_)) => self.limits.customer_asks,
            None => return out,
        };
        let Some(m) = (bytes.len() <= MAX_ASK)
            .then(|| decode::<ToServer>(bytes))
            .flatten()
        else {
            // No browser running this code sends that.
            self.counts.refused += 1;
            self.sessions.remove(&id);
            return vec![Deliver::Close(id)];
        };
        let slow = self
            .sessions
            .get_mut(&id)
            .and_then(|s| s.asks.take(rate, now).err());
        let answer = match slow {
            Some(retry_secs) => Err(Refusal::TooMany { retry_secs }),
            None => self.in_one(id, m.ask, now, &mut out),
        };
        if answer.is_err() {
            self.counts.refused += 1;
        }
        let reply = encode(&ToBrowser::Answer { id: m.id, answer });
        out.insert(0, Deliver::Frame(id, reply));
        out
    }

    fn in_one(&mut self, id: SessionId, ask: Ask, now: u64, out: &mut Vec<Deliver>) -> Answer {
        self.db.execute_batch("BEGIN IMMEDIATE").map_err(trouble)?;
        let r = self.ask(id, ask, now, out);
        let end = if r.is_ok() { "COMMIT" } else { "ROLLBACK" };
        if let Err(e) = self.db.execute_batch(end) {
            let _ = self.db.execute_batch("ROLLBACK");
            out.clear();
            return Err(trouble(e));
        }
        if r.is_err() {
            out.clear();
        }
        r
    }

    fn ask(&mut self, id: SessionId, ask: Ask, now: u64, out: &mut Vec<Deliver>) -> Answer {
        let s = self.sessions.get(&id).ok_or(Refusal::SignInFirst)?;
        let (site, ip, inbox) = (s.site, s.ip, s.entrance == Entrance::Inbox);
        if let Ask::SignIn { key, sig } = &ask {
            if !sign_in_ok(key, &site, &s.challenge, sig) {
                return Err(Refusal::BadSignature);
            }
            return self.sign_in(id, &site, *key, inbox);
        }
        let me = s.key.ok_or(Refusal::SignInFirst);
        // Each entrance has its own requests. A script on the shop's page
        // cannot act as the inbox, even with an owner device's key.
        match (&ask, inbox) {
            (Ask::TakePackages { .. }, _)
            | (Ask::Send { .. }, _)
            | (Ask::Change { .. }, _)
            | (Ask::Fetch { .. }, _)
            | (Ask::Seen { .. }, _)
            | (Ask::Typing { .. }, _)
            | (Ask::CloseRoom(_), _)
            | (Ask::OpenRoom { .. }, false) => {}
            (Ask::OpenRoom { .. }, true) => return Err(no("open a chat from the website")),
            (_, true) => {}
            (_, false) => return Err(no("use the inbox for that")),
        }
        match ask {
            Ask::SignIn { .. } => Err(Refusal::Trouble),
            Ask::MakeSite { code, list, packs } => {
                self.try_once(ip, now)?;
                let done = self.make_site(id, &site, code, list, packs, now)?;
                self.tell_devices(&site, out);
                Ok(done)
            }
            Ask::UseLink(u) => {
                self.try_once(ip, now)?;
                self.use_link(&site, me?, u, now, out)
            }
            Ask::TakePackages { only } => self.take_packages(&site, me?, ip, only, now),
            Ask::OpenRoom { opening, first } => {
                self.open_room(&site, me?, opening, first, now, out)
            }
            Ask::Send { room, message } => self.send(id, &site, me?, room, message, now, out),
            Ask::Change {
                room,
                id: m,
                change,
            } => self.change(id, &site, me?, room, m, change, now, out),
            Ask::Fetch { room, after } => self.fetch(&site, me?, room, after),
            Ask::Seen { room, seq } => self.seen(&site, me?, room, seq),
            Ask::Rooms => {
                let me = self.device(&site, me?)?;
                self.rooms(&site, &me)
            }
            Ask::PutList(l) => {
                let me = self.device(&site, me?)?;
                self.put_list(id, &site, &me, l, now, out)
            }
            Ask::PutPackages(p) => {
                let me = self.device(&site, me?)?;
                self.put_packages(&site, &me, p, now)
            }
            Ask::MakeLink {
                link,
                key,
                expires_unix,
            } => {
                self.device(&site, me?)?;
                self.make_link(&site, link, key, expires_unix, now)
            }
            Ask::AnswerLink { link, admit } => {
                let me = self.device(&site, me?)?;
                self.answer_link(id, &site, &me, link, admit, now, out)
            }
            Ask::AnswerHost { host, allow } => {
                self.device(&site, me?)?;
                self.answer_host(&site, &host, allow, out)
            }
            // An owner device closes any chat, and a customer only their own,
            // when they erase it: `close` checks who is in the room.
            Ask::CloseRoom(room) => self.close(&site, &me?, room, now, out),
            Ask::Alert(address) => {
                let me = self.device(&site, me?)?;
                self.alert_at(&site, &me, address)
            }
            Ask::Typing { room, on } => self.typing(id, &site, me?, room, on, now, out),
            Ask::Viewing(room) => {
                let me = self.device(&site, me?)?;
                self.viewing(id, &site, &me, room)
            }
        }
    }

    fn try_once(&mut self, ip: IpAddr, now: u64) -> Result<(), Refusal> {
        self.tries
            .take(ip, now)
            .map_err(|retry_secs| Refusal::TooMany { retry_secs })
    }

    fn device(&self, site: &Key, me: Key) -> Result<Key, Refusal> {
        self.newest(site)?;
        self.is_device(site, &me)
            .then_some(me)
            .ok_or(Refusal::NotListed)
    }

    fn sign_in(&mut self, id: SessionId, site: &Key, me: Key, inbox: bool) -> Answer {
        let newest = self.newest(site);
        let listed = newest
            .as_ref()
            .is_ok_and(|n| n.list().is_some_and(|l| l.has(&me)));
        if listed && !inbox {
            return Err(no("use the inbox for that"));
        }
        if let Some(s) = self.sessions.get_mut(&id) {
            s.key = Some(me);
        }
        let newest = newest?;
        let list = newest.signed().cloned().ok_or(Refusal::Trouble)?;
        let admission = self
            .db
            .query_row(
                "SELECT admission FROM links WHERE site = ?1 AND device = ?2 AND state = 2",
                params![site.0.as_slice(), me.0.as_slice()],
                |r| r.get::<_, Option<Vec<u8>>>(0),
            )
            .optional()
            .map_err(trouble)?
            .flatten()
            .and_then(|b| decode::<Admission>(&b))
            .map(Box::new);
        let role = if listed {
            Role::Device(Box::new(self.info(site, &me)))
        } else {
            let room: Option<Vec<u8>> = self
                .db
                .query_row(
                    "SELECT id FROM rooms WHERE site = ?1 AND customer = ?2",
                    params![site.0.as_slice(), me.0.as_slice()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(trouble)?;
            match room.and_then(|b| b.try_into().ok()) {
                Some(r) => Role::Customer(self.room_info(&RoomId(r), &me)?),
                None => Role::New,
            }
        };
        Ok(Reply::SignedIn {
            list,
            role,
            admission,
        })
    }

    fn make_site(
        &mut self,
        id: SessionId,
        site: &Key,
        code: [u8; 16],
        list: SignedList,
        packs: Packs,
        now: u64,
    ) -> Answer {
        let me = self
            .sessions
            .get(&id)
            .and_then(|s| s.key)
            .ok_or(Refusal::SignInFirst)?;
        if let Ok(n) = self.newest(site) {
            // The same request again, after its answer was lost.
            return if n.signed() == Some(&list) {
                Ok(Reply::Done)
            } else {
                Err(no("that site is already made"))
            };
        }
        let mut n = Newest::default();
        n.take(site, &list, now)
            .map_err(|_| Refusal::BadSignature)?;
        let l = n.list().ok_or(Refusal::Trouble)?;
        if l.keys() != [me] || l.number != 1 {
            return Err(no("the first list names the first device"));
        }
        let used = self
            .db
            .execute(
                "UPDATE codes SET used = 1 WHERE hash = ?1 AND used = 0",
                [Sha256::digest(code).as_slice()],
            )
            .map_err(trouble)?;
        if used != 1 {
            return Err(no("that setup code is wrong or was already used"));
        }
        self.db
            .execute(
                "INSERT INTO sites (key, body, sig) VALUES (?1, ?2, ?3)",
                params![site.0.as_slice(), list.body, list.sig.0.as_slice()],
            )
            .map_err(trouble)?;
        self.put_packages(site, &me, packs, now)?;
        self.counts.sites += 1;
        Ok(Reply::Done)
    }

    // ---- Devices ----

    /// Stores the next list. Its number is one higher than the last, so of
    /// two devices that sign at once, one is told to look again.
    #[allow(clippy::too_many_arguments)]
    fn put_list(
        &mut self,
        id: SessionId,
        site: &Key,
        me: &Key,
        list: SignedList,
        now: u64,
        out: &mut Vec<Deliver>,
    ) -> Answer {
        let mut n = self.newest(site)?;
        if n.signed() == Some(&list) {
            return Ok(Reply::Done);
        }
        let old = n.list().cloned().ok_or(Refusal::Trouble)?;
        let new = list.open(site).map_err(|_| Refusal::BadSignature)?;
        if new.number != old.number + 1 {
            return Err(Refusal::OldNumber);
        }
        n.take(site, &list, now)
            .map_err(|_| no("the list's date is wrong"))?;
        if !new.has(me) {
            return Err(no("a device cannot take itself off the list"));
        }
        self.db
            .execute(
                "UPDATE sites SET body = ?2, sig = ?3 WHERE key = ?1",
                params![site.0.as_slice(), list.body, list.sig.0.as_slice()],
            )
            .map_err(trouble)?;
        let bytes = encode(&ToBrowser::Push(Push::List(list)));
        for (sid, s) in &self.sessions {
            if *sid != id && s.site == *site && s.key.is_some() {
                out.push(Deliver::Frame(*sid, bytes.clone()));
            }
        }
        for gone in old.keys().iter().filter(|k| !new.has(k)) {
            for q in [
                "DELETE FROM packs WHERE site = ?1 AND device = ?2",
                "DELETE FROM alerts WHERE site = ?1 AND device = ?2",
            ] {
                self.db
                    .execute(q, params![site.0.as_slice(), gone.0.as_slice()])
                    .map_err(trouble)?;
            }
            for (sid, s) in &self.sessions {
                if s.site == *site && s.key == Some(*gone) {
                    out.push(Deliver::Close(*sid));
                }
            }
        }
        Ok(Reply::Done)
    }

    fn put_packages(&mut self, site: &Key, me: &Key, p: Packs, now: u64) -> Answer {
        if p.single.len() > PACKS_MOST {
            return Err(Refusal::TooLarge);
        }
        let all = p
            .single
            .iter()
            .map(|b| (false, b))
            .chain(p.reusable.iter().map(|b| (true, b)));
        let mut checked = Vec::new();
        for (reusable, b) in all {
            if b.len() > LARGEST_PACK {
                return Err(Refusal::TooLarge);
            }
            let kp = check_package(&self.crypto, me, b).map_err(|_| Refusal::BadSignature)?;
            if kp.last_resort() != reusable {
                return Err(Refusal::BadSignature);
            }
            checked.push((reusable, b));
        }
        let keys = params![site.0.as_slice(), me.0.as_slice()];
        // The device holds the newest set's private halves, so the set
        // before it goes.
        self.db
            .execute("DELETE FROM packs WHERE site = ?1 AND device = ?2", keys)
            .map_err(trouble)?;
        for (reusable, b) in checked {
            self.db
                .execute(
                    "INSERT INTO packs (site, device, reusable, made, bytes)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        site.0.as_slice(),
                        me.0.as_slice(),
                        reusable,
                        now as i64,
                        b.as_slice()
                    ],
                )
                .map_err(trouble)?;
        }
        // It has the site key now, so the locked copy goes too.
        self.db
            .execute(
                "UPDATE links SET admission = NULL, ask = NULL WHERE site = ?1 AND device = ?2",
                keys,
            )
            .map_err(trouble)?;
        Ok(Reply::Packed {
            single: self.singles(site, me)?,
        })
    }

    fn make_link(
        &mut self,
        site: &Key,
        link: [u8; 16],
        key: Key,
        expires: u64,
        now: u64,
    ) -> Answer {
        if expires <= now || expires > now + DAY + 600 {
            return Err(no("a link lasts a day at most"));
        }
        let open: i64 = self
            .db
            .query_row(
                "SELECT count(*) FROM links WHERE site = ?1 AND state < 2 AND expires >= ?2",
                params![site.0.as_slice(), now as i64],
                |r| r.get(0),
            )
            .map_err(trouble)?;
        if open >= LINKS_MOST {
            // The oldest makes way, so a lost link never blocks a new one.
            self.db
                .execute(
                    "DELETE FROM links WHERE id = (SELECT id FROM links
                     WHERE site = ?1 AND state < 2 ORDER BY expires LIMIT 1)",
                    [site.0.as_slice()],
                )
                .map_err(trouble)?;
        }
        self.db
            .execute(
                "INSERT INTO links (id, site, key, expires) VALUES (?1, ?2, ?3, ?4)",
                params![
                    link.as_slice(),
                    site.0.as_slice(),
                    key.0.as_slice(),
                    expires as i64
                ],
            )
            .map_err(|_| no("that link exists"))?;
        Ok(Reply::Done)
    }

    fn use_link(
        &mut self,
        site: &Key,
        me: Key,
        u: LinkUse,
        now: u64,
        out: &mut Vec<Deliver>,
    ) -> Answer {
        if u.device != me || u.package.len() > LARGEST_PACK {
            return Err(Refusal::BadSignature);
        }
        type Row = (Vec<u8>, i64, i64, Option<Vec<u8>>);
        let row: Option<Row> = self
            .db
            .query_row(
                "SELECT key, expires, state, device FROM links WHERE id = ?1 AND site = ?2",
                params![u.link.as_slice(), site.0.as_slice()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(trouble)?;
        let (k, expires, state, device) = row.ok_or(Refusal::NoLink)?;
        if !link_use_ok(&key(k).map_err(trouble)?, site, &u) {
            return Err(Refusal::BadSignature);
        }
        if state != 0 {
            // The same device again, after a lost answer or a reload.
            return if device.as_deref() == Some(me.0.as_slice()) && state < 3 {
                Ok(Reply::Done)
            } else {
                Err(Refusal::LinkUsed)
            };
        }
        if now as i64 > expires {
            return Err(Refusal::LinkExpired);
        }
        check_package(&self.crypto, &me, &u.package).map_err(|_| Refusal::BadSignature)?;
        self.db
            .execute(
                "UPDATE links SET state = 1, device = ?2, ask = ?3 WHERE id = ?1",
                params![u.link.as_slice(), me.0.as_slice(), encode(&u)],
            )
            .map_err(trouble)?;
        self.tell_devices(site, out);
        Ok(Reply::Done)
    }

    #[allow(clippy::too_many_arguments)]
    fn answer_link(
        &mut self,
        id: SessionId,
        site: &Key,
        me: &Key,
        link: [u8; 16],
        admit: Option<Box<Admission>>,
        now: u64,
        out: &mut Vec<Deliver>,
    ) -> Answer {
        let device: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT device FROM links WHERE id = ?1 AND site = ?2 AND state = 1",
                params![link.as_slice(), site.0.as_slice()],
                |r| r.get(0),
            )
            .optional()
            .map_err(trouble)?
            .flatten();
        let device = key(device.ok_or(Refusal::NoLink)?).map_err(trouble)?;
        let (state, saved, push) = match admit {
            Some(a) => {
                let l = a.list.open(site).map_err(|_| Refusal::BadSignature)?;
                if !l.has(&device) {
                    return Err(no("the list leaves out the device it lets in"));
                }
                self.put_list(id, site, me, a.list.clone(), now, out)?;
                (2, Some(encode(&*a)), Push::Admitted(a))
            }
            None => (3, None, Push::TurnedAway),
        };
        self.db
            .execute(
                "UPDATE links SET state = ?2, ask = NULL, admission = ?3 WHERE id = ?1",
                params![link.as_slice(), state, saved],
            )
            .map_err(trouble)?;
        self.push(site, &[device], &push, 0, out);
        self.tell_devices(site, out);
        Ok(Reply::Done)
    }

    fn answer_host(
        &mut self,
        site: &Key,
        host: &str,
        allow: bool,
        out: &mut Vec<Deliver>,
    ) -> Answer {
        let host = home_of(host);
        let k = params![site.0.as_slice(), host];
        if allow {
            if self.count_hosts(site, true)? >= HOMES_MOST {
                return Err(no("that is as many websites as one line takes"));
            }
            self.db
                .execute(
                    "UPDATE hosts SET allowed = 1 WHERE site = ?1 AND host = ?2",
                    k,
                )
                .map_err(trouble)?;
        } else {
            self.db
                .execute("DELETE FROM hosts WHERE site = ?1 AND host = ?2", k)
                .map_err(trouble)?;
            for (sid, s) in &self.sessions {
                if s.site == *site && matches!(&s.entrance, Entrance::Shop(h) if home_of(h) == host)
                {
                    out.push(Deliver::Close(*sid));
                }
            }
        }
        self.tell_devices(site, out);
        Ok(Reply::Done)
    }

    // ---- Rooms ----

    fn take_packages(
        &mut self,
        site: &Key,
        me: Key,
        ip: IpAddr,
        only: Vec<Key>,
        now: u64,
    ) -> Answer {
        let n = self.newest(site)?;
        if !n.fresh(now) && !self.is_device(site, &me) {
            return Err(Refusal::ListExpired);
        }
        let member = self.is_device(site, &me)
            || self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM rooms WHERE site = ?1 AND customer = ?2)",
                    params![site.0.as_slice(), me.0.as_slice()],
                    |r| r.get(0),
                )
                .map_err(trouble)?;
        if !member {
            // A new chat. Counted here, before it can use up packages.
            let busy = |retry_secs| Refusal::TooMany { retry_secs };
            self.rooms_by_ip.take(ip, now).map_err(busy)?;
            self.rooms_by_site.take(*site, now).map_err(busy)?;
        }
        let list = n.signed().cloned().ok_or(Refusal::Trouble)?;
        let mut packs = Vec::new();
        for device in n.list().map(|l| l.keys()).unwrap_or_default() {
            if !only.is_empty() && !only.contains(&device) {
                continue;
            }
            let row: Option<(i64, bool, Vec<u8>)> = self
                .db
                .query_row(
                    "SELECT id, reusable, bytes FROM packs
                     WHERE site = ?1 AND device = ?2 AND made > ?3
                     ORDER BY reusable, id LIMIT 1",
                    params![
                        site.0.as_slice(),
                        device.0.as_slice(),
                        now.saturating_sub(75 * DAY) as i64
                    ],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(trouble)?;
            if let Some((id, reusable, bytes)) = row {
                if !reusable {
                    self.db
                        .execute("DELETE FROM packs WHERE id = ?1", [id])
                        .map_err(trouble)?;
                }
                packs.push(Pack { device, bytes });
            }
        }
        Ok(Reply::Packages { list, packs })
    }

    #[allow(clippy::too_many_arguments)]
    fn open_room(
        &mut self,
        site: &Key,
        me: Key,
        o: Opening,
        first: Vec<Locked>,
        now: u64,
        out: &mut Vec<Deliver>,
    ) -> Answer {
        let n = self.newest(site)?;
        if !n.fresh(now) {
            return Err(Refusal::ListExpired);
        }
        if first.len() > socketchat_web::chat::MAX_WAITING + 1 {
            return Err(Refusal::TooLarge);
        }
        let bad = |_| no("that room does not read");
        let MlsMessageBodyIn::GroupInfo(vgi) = MlsMessageIn::tls_deserialize_exact(&o.group_info)
            .map_err(bad)?
            .extract()
        else {
            return Err(no("that room does not read"));
        };
        let vgi: VerifiableGroupInfo = vgi;
        let tree = RatchetTreeIn::tls_deserialize_exact(&o.tree).map_err(bad)?;
        let id: [u8; 16] = vgi
            .group_id()
            .as_slice()
            .try_into()
            .map_err(|_| no("that room does not read"))?;
        let id = RoomId(id);
        let have: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT id FROM rooms WHERE id = ?1 OR (site = ?2 AND customer = ?3)",
                params![id.0.as_slice(), site.0.as_slice(), me.0.as_slice()],
                |r| r.get(0),
            )
            .optional()
            .map_err(trouble)?;
        if let Some(b) = have {
            let r = self.room(&RoomId(b.try_into().map_err(|_| Refusal::Trouble)?))?;
            return if r.customer == me && r.site == *site {
                // The same room again, after its answer was lost.
                Ok(Reply::Stored {
                    seq: first.len() as u64,
                    at_unix: r.opened,
                })
            } else {
                Err(no("that room exists"))
            };
        }
        // Checked in memory first: nothing is stored for a room that
        // breaks a rule.
        let (pg, _) = PublicGroup::from_external(
            &self.crypto,
            &MemoryStorage::default(),
            tree.clone(),
            vgi.clone(),
            ProposalStore::new(),
        )
        .map_err(|_| no("that room does not check out"))?;
        let f = check_room(
            pg.ciphersuite(),
            pg.group_context().extensions(),
            pg.members(),
            site,
        )
        .map_err(|e| no(&e.to_string()))?;
        if f.customer != me {
            return Err(no("a customer opens their own room"));
        }
        if Some(&f.signed) != n.signed() {
            return Err(Refusal::Behind);
        }
        welcome_reads(&o.welcome)?;
        let epoch = pg.group_context().epoch().as_u64();
        let devices: Vec<Key> = pg
            .members()
            .filter_map(|m| m.signature_key.try_into().ok().map(Key))
            .filter(|k| *k != me)
            .collect();
        let groups = Groups::new(&self.db);
        PublicGroup::from_external(&self.crypto, &groups, tree, vgi, ProposalStore::new())
            .map_err(trouble)?;
        let number: i64 = self
            .db
            .query_row(
                "UPDATE sites SET customers = customers + 1 WHERE key = ?1 RETURNING customers",
                [site.0.as_slice()],
                |r| r.get(0),
            )
            .map_err(trouble)?;
        self.db
            .execute(
                "INSERT INTO rooms (id, site, number, customer, opened, active, epoch, last)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7)",
                params![
                    id.0.as_slice(),
                    site.0.as_slice(),
                    number,
                    me.0.as_slice(),
                    now as i64,
                    epoch as i64,
                    first.len() as i64
                ],
            )
            .map_err(trouble)?;
        self.add_member(&id, &me, 0, first.len() as u64, None)?;
        for d in &devices {
            self.add_member(&id, d, 0, 0, Some(&o.welcome))?;
        }
        for (i, m) in first.iter().enumerate() {
            check_locked(&id, epoch, &m.mls)?;
            self.put_entry(&id, i as u64 + 1, m.id, &me, now, false, &m.mls)?;
        }
        self.counts.rooms += 1;
        self.counts.messages += first.len() as u64;
        for d in &devices {
            let p = Push::Room(self.room_info(&id, d)?);
            self.push(site, &[*d], &p, 0, out);
        }
        if !first.is_empty() {
            self.alert(site, &id, now, out)?;
        }
        Ok(Reply::Stored {
            seq: first.len() as u64,
            at_unix: now,
        })
    }

    fn add_member(
        &self,
        room: &RoomId,
        k: &Key,
        from: u64,
        seen: u64,
        welcome: Option<&[u8]>,
    ) -> Result<(), Refusal> {
        self.db
            .execute(
                "INSERT INTO members (room, key, from_seq, seen, welcome)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    room.0.as_slice(),
                    k.0.as_slice(),
                    from as i64,
                    seen as i64,
                    welcome
                ],
            )
            .map_err(trouble)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn put_entry(
        &self,
        room: &RoomId,
        seq: u64,
        id: MsgId,
        from: &Key,
        now: u64,
        change: bool,
        mls: &[u8],
    ) -> Result<(), Refusal> {
        self.db
            .execute(
                "INSERT INTO entries (room, seq, id, sender, at, change, mls)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    room.0.as_slice(),
                    seq as i64,
                    id.0.as_slice(),
                    from.0.as_slice(),
                    now as i64,
                    change,
                    mls
                ],
            )
            .map_err(|_| no("two messages have one ID"))?;
        Ok(())
    }

    fn room(&self, id: &RoomId) -> Result<RoomRow, Refusal> {
        self.db
            .query_row(
                "SELECT site, customer, number, opened, closed, epoch, last
                 FROM rooms WHERE id = ?1",
                [id.0.as_slice()],
                |r| {
                    Ok(RoomRow {
                        site: key(r.get(0)?)?,
                        customer: key(r.get(1)?)?,
                        number: r.get(2)?,
                        opened: r.get::<_, i64>(3)? as u64,
                        closed: r.get(4)?,
                        epoch: r.get::<_, i64>(5)? as u64,
                        last: r.get::<_, i64>(6)? as u64,
                    })
                },
            )
            .optional()
            .map_err(trouble)?
            .ok_or(Refusal::Gone)
    }

    /// The room, once `me` is a member who may still be there: the
    /// customer, or a device on the newest list. Anyone else hears the
    /// same answer as for a room that does not exist.
    fn my_room(&self, site: &Key, me: &Key, id: &RoomId) -> Result<RoomRow, Refusal> {
        let r = self.room(id)?;
        let member = self.members(id)?.contains(me);
        let may = *me == r.customer || self.is_device(site, me);
        if r.site != *site || !member || !may {
            return Err(Refusal::Gone);
        }
        Ok(r)
    }

    fn members(&self, id: &RoomId) -> Result<Vec<Key>, Refusal> {
        let mut q = self
            .db
            .prepare_cached("SELECT key FROM members WHERE room = ?1")
            .map_err(trouble)?;
        let rows = q
            .query_map([id.0.as_slice()], |r| key(r.get(0)?))
            .map_err(trouble)?;
        rows.collect::<Result<_, _>>().map_err(trouble)
    }

    /// Members a message goes to: those the newest list still allows.
    fn readers(&self, site: &Key, r: &RoomRow, id: &RoomId) -> Result<Vec<Key>, Refusal> {
        let n = self.newest(site)?;
        let l = n.list().ok_or(Refusal::Trouble)?;
        let mut m = self.members(id)?;
        m.retain(|k| *k == r.customer || l.has(k));
        Ok(m)
    }

    fn room_info(&self, id: &RoomId, me: &Key) -> Result<RoomInfo, Refusal> {
        let r = self.room(id)?;
        let (from, welcome): (i64, Option<Vec<u8>>) = self
            .db
            .query_row(
                "SELECT from_seq, welcome FROM members WHERE room = ?1 AND key = ?2",
                params![id.0.as_slice(), me.0.as_slice()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(trouble)?
            .ok_or(Refusal::Gone)?;
        Ok(RoomInfo {
            id: *id,
            number: r.number,
            opened_unix: r.opened,
            closed: r.closed,
            from_seq: from as u64,
            welcome: welcome.map(Into::into),
        })
    }

    fn rooms(&self, site: &Key, me: &Key) -> Answer {
        let mut q = self
            .db
            .prepare(
                "SELECT r.id FROM rooms r JOIN members m ON m.room = r.id
                 WHERE r.site = ?1 AND m.key = ?2 ORDER BY r.number DESC LIMIT 500",
            )
            .map_err(trouble)?;
        let ids: Vec<Vec<u8>> = q
            .query_map(params![site.0.as_slice(), me.0.as_slice()], |r| r.get(0))
            .and_then(|rows| rows.collect())
            .map_err(trouble)?;
        let mut v = Vec::new();
        for b in ids {
            let id = RoomId(b.try_into().map_err(|_| Refusal::Trouble)?);
            v.push(self.room_info(&id, me)?);
        }
        Ok(Reply::Rooms(v))
    }

    /// The answer the first copy of this message got.
    fn already(&self, room: &RoomId, id: &MsgId, me: &Key) -> Result<Option<Reply>, Refusal> {
        let row: Option<(i64, i64, Vec<u8>)> = self
            .db
            .query_row(
                "SELECT seq, at, sender FROM entries WHERE room = ?1 AND id = ?2",
                params![room.0.as_slice(), id.0.as_slice()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(trouble)?;
        match row {
            None => Ok(None),
            Some((seq, at, sender)) if sender == me.0 => Ok(Some(Reply::Stored {
                seq: seq as u64,
                at_unix: at as u64,
            })),
            Some(_) => Err(no("two messages have one ID")),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn append(
        &mut self,
        room: &RoomId,
        r: &RoomRow,
        id: MsgId,
        me: &Key,
        now: u64,
        change: bool,
        mls: Vec<u8>,
    ) -> Result<Entry, Refusal> {
        let seq = r.last + 1;
        self.put_entry(room, seq, id, me, now, change, &mls)?;
        self.db
            .execute(
                "UPDATE rooms SET last = ?2, active = ?3 WHERE id = ?1",
                params![room.0.as_slice(), seq as i64, now as i64],
            )
            .map_err(trouble)?;
        // The sender has its own message, when it had everything before it.
        self.db
            .execute(
                "UPDATE members SET seen = ?3 WHERE room = ?1 AND key = ?2 AND seen = ?3 - 1",
                params![room.0.as_slice(), me.0.as_slice(), seq as i64],
            )
            .map_err(trouble)?;
        self.counts.messages += 1;
        Ok(Entry {
            seq,
            id,
            from: *me,
            at_unix: now,
            change,
            mls,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn send(
        &mut self,
        sid: SessionId,
        site: &Key,
        me: Key,
        room: RoomId,
        m: Locked,
        now: u64,
        out: &mut Vec<Deliver>,
    ) -> Answer {
        let r = self.my_room(site, &me, &room)?;
        if let Some(a) = self.already(&room, &m.id, &me)? {
            return Ok(a);
        }
        if r.closed {
            return Err(Refusal::Closed);
        }
        let rate = self.limits.sends;
        if me == r.customer {
            if let Some(s) = self.sessions.get_mut(&sid) {
                s.sends
                    .take(rate, now)
                    .map_err(|retry_secs| Refusal::TooMany { retry_secs })?;
            }
        }
        let held: i64 = self
            .db
            .query_row(
                "SELECT count(*) FROM entries WHERE room = ?1 AND length(mls) > 0",
                [room.0.as_slice()],
                |r| r.get(0),
            )
            .map_err(trouble)?;
        if held >= ROOM_HOLDS {
            return Err(Refusal::TooMany { retry_secs: 600 });
        }
        check_locked(&room, r.epoch, &m.mls)?;
        let readers = self.readers(site, &r, &room)?;
        if readers.len() != self.members(&room)?.len() {
            // A device that was taken off the list still holds the room's
            // keys. They have to change before anything else is said.
            return Err(Refusal::Behind);
        }
        let entry = self.append(&room, &r, m.id, &me, now, false, m.mls)?;
        let (seq, at_unix) = (entry.seq, entry.at_unix);
        self.push(site, &readers, &Push::Entry { room, entry }, sid, out);
        if me == r.customer {
            self.alert(site, &room, now, out)?;
        }
        Ok(Reply::Stored { seq, at_unix })
    }

    /// Passes on that someone types. The customer's goes to every owner
    /// device, and an owner device's only to the customer. Nothing is kept.
    #[allow(clippy::too_many_arguments)]
    fn typing(
        &mut self,
        sid: SessionId,
        site: &Key,
        me: Key,
        room: RoomId,
        on: bool,
        now: u64,
        out: &mut Vec<Deliver>,
    ) -> Answer {
        let r = self.my_room(site, &me, &room)?;
        if r.closed {
            return Err(Refusal::Closed);
        }
        let rate = self.limits.typing;
        if let Some(s) = self.sessions.get_mut(&sid) {
            s.typing
                .take(rate, now)
                .map_err(|retry_secs| Refusal::TooMany { retry_secs })?;
        }
        let to = if me == r.customer {
            let mut all = self.readers(site, &r, &room)?;
            all.retain(|k| *k != me);
            all
        } else {
            vec![r.customer]
        };
        self.push(site, &to, &Push::Typing { room, on }, sid, out);
        Ok(Reply::Done)
    }

    #[allow(clippy::too_many_arguments)]
    fn change(
        &mut self,
        sid: SessionId,
        site: &Key,
        me: Key,
        room: RoomId,
        id: MsgId,
        c: Change,
        now: u64,
        out: &mut Vec<Deliver>,
    ) -> Answer {
        let r = self.my_room(site, &me, &room)?;
        if let Some(a) = self.already(&room, &id, &me)? {
            return Ok(a);
        }
        if r.closed {
            return Err(Refusal::Closed);
        }
        if c.commit.len() > LARGEST_ENTRY {
            return Err(Refusal::TooLarge);
        }
        let pm = protocol(&room, r.epoch, &c.commit)?;
        if pm.content_type() != ContentType::Commit
            || !matches!(pm, ProtocolMessage::PublicMessage(_))
        {
            return Err(no("that is not a change the server can check"));
        }
        let groups = Groups::new(&self.db);
        let mut pg = PublicGroup::load(&groups, &mls_id(&room))
            .map_err(trouble)?
            .ok_or(Refusal::Trouble)?;
        let done = pg
            .process_message(&self.crypto, pm)
            .map_err(|e| no(&e.to_string()))?;
        let sender = done.sender().clone();
        let who = BasicCredential::try_from(done.credential().clone())
            .ok()
            .and_then(|b| b.identity().try_into().ok().map(Key));
        if who != Some(me) {
            return Err(no("a member sends their own changes"));
        }
        let ProcessedMessageContent::StagedCommitMessage(sc) = done.into_content() else {
            return Err(no("that is not a change the server can check"));
        };
        let after = check_change(
            pg.group_context().extensions(),
            pg.members(),
            site,
            &sender,
            &sc,
        )
        .map_err(|e| no(&e.to_string()))?;
        if Some(&after.signed) != self.newest(site)?.signed() {
            return Err(Refusal::Behind);
        }
        pg.merge_commit(&groups, *sc).map_err(trouble)?;
        let epoch = pg.group_context().epoch().as_u64();
        let new: Vec<Key> = pg
            .members()
            .filter_map(|m| m.signature_key.try_into().ok().map(Key))
            .collect();
        let old = self.members(&room)?;
        let entry = self.append(&room, &r, id, &me, now, true, c.commit)?;
        self.db
            .execute(
                "UPDATE rooms SET epoch = ?2 WHERE id = ?1",
                params![room.0.as_slice(), epoch as i64],
            )
            .map_err(trouble)?;
        for k in old.iter().filter(|k| !new.contains(k)) {
            self.db
                .execute(
                    "DELETE FROM members WHERE room = ?1 AND key = ?2",
                    params![room.0.as_slice(), k.0.as_slice()],
                )
                .map_err(trouble)?;
        }
        let (seq, at_unix) = (entry.seq, entry.at_unix);
        let stay: Vec<Key> = old.iter().filter(|k| new.contains(k)).copied().collect();
        self.push(site, &stay, &Push::Entry { room, entry }, sid, out);
        for k in new.iter().filter(|k| !old.contains(k)) {
            let w = c
                .welcome
                .as_ref()
                .ok_or(no("a new device has no welcome"))?;
            welcome_reads(w)?;
            self.add_member(&room, k, seq, seq, Some(w))?;
            let p = Push::Room(self.room_info(&room, k)?);
            self.push(site, &[*k], &p, 0, out);
        }
        Ok(Reply::Stored { seq, at_unix })
    }

    fn fetch(&mut self, site: &Key, me: Key, room: RoomId, after: u64) -> Answer {
        self.my_room(site, &me, &room)?;
        // Asking for entries means this device saved the room it joined.
        self.db
            .execute(
                "UPDATE members SET welcome = NULL WHERE room = ?1 AND key = ?2",
                params![room.0.as_slice(), me.0.as_slice()],
            )
            .map_err(trouble)?;
        let from: i64 = self
            .db
            .query_row(
                "SELECT from_seq FROM members WHERE room = ?1 AND key = ?2",
                params![room.0.as_slice(), me.0.as_slice()],
                |r| r.get(0),
            )
            .map_err(trouble)?;
        let after = from.max(i64::try_from(after).unwrap_or(i64::MAX));
        let mut q = self
            .db
            .prepare_cached(
                "SELECT seq, id, sender, at, change, mls FROM entries
                 WHERE room = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
            )
            .map_err(trouble)?;
        let rows = q
            .query_map(
                params![room.0.as_slice(), after, FETCH_MOST as i64 + 1],
                |r| {
                    Ok(Entry {
                        seq: r.get::<_, i64>(0)? as u64,
                        id: MsgId(
                            r.get::<_, Vec<u8>>(1)?
                                .try_into()
                                .map_err(|_| rusqlite::Error::InvalidQuery)?,
                        ),
                        from: key(r.get(2)?)?,
                        at_unix: r.get::<_, i64>(3)? as u64,
                        change: r.get(4)?,
                        mls: r.get(5)?,
                    })
                },
            )
            .map_err(trouble)?;
        let (mut entries, mut bytes, mut more) = (Vec::new(), 0, false);
        for e in rows {
            let e = e.map_err(trouble)?;
            bytes += e.mls.len();
            if entries.len() == FETCH_MOST || (bytes > FETCH_BYTES && !entries.is_empty()) {
                more = true;
                break;
            }
            entries.push(e);
        }
        Ok(Reply::Entries { entries, more })
    }

    /// Notes what a member has. A message every member has is deleted.
    fn seen(&mut self, site: &Key, me: Key, room: RoomId, seq: u64) -> Answer {
        let r = self.my_room(site, &me, &room)?;
        let seq = seq.min(r.last) as i64;
        self.db
            .execute(
                "UPDATE members SET seen = max(seen, ?3), welcome = NULL
                 WHERE room = ?1 AND key = ?2",
                params![room.0.as_slice(), me.0.as_slice(), seq],
            )
            .map_err(trouble)?;
        self.db
            .execute(
                "UPDATE entries SET mls = x'' WHERE room = ?1 AND length(mls) > 0
                 AND seq <= (SELECT min(seen) FROM members WHERE room = ?1)",
                [room.0.as_slice()],
            )
            .map_err(trouble)?;
        Ok(Reply::Done)
    }

    fn close(
        &mut self,
        site: &Key,
        me: &Key,
        room: RoomId,
        now: u64,
        out: &mut Vec<Deliver>,
    ) -> Answer {
        let r = self.my_room(site, me, &room)?;
        self.db
            .execute(
                "UPDATE rooms SET closed = 1, active = ?2 WHERE id = ?1",
                params![room.0.as_slice(), now as i64],
            )
            .map_err(trouble)?;
        let to = self.readers(site, &r, &room)?;
        self.push(site, &to, &Push::Closed(room), 0, out);
        Ok(Reply::Done)
    }

    // ---- Alerts ----

    fn alert_at(&mut self, site: &Key, me: &Key, address: Option<String>) -> Answer {
        let k = params![site.0.as_slice(), me.0.as_slice()];
        match address {
            Some(a) => {
                let a = Address::read(&a).ok_or(no("that is no push company known here"))?;
                self.db.execute(
                    "INSERT OR REPLACE INTO alerts (site, device, address) VALUES (?1, ?2, ?3)",
                    params![site.0.as_slice(), me.0.as_slice(), a.url()],
                )
            }
            None => self
                .db
                .execute("DELETE FROM alerts WHERE site = ?1 AND device = ?2", k),
        }
        .map_err(trouble)?;
        Ok(Reply::Done)
    }

    /// The owner opened a chat, or left it. Opening one means it may alert
    /// again later.
    fn viewing(&mut self, id: SessionId, site: &Key, me: &Key, room: Option<RoomId>) -> Answer {
        if let Some(r) = &room {
            self.my_room(site, me, r)?;
            self.db
                .execute("DELETE FROM alerted WHERE room = ?1", [r.0.as_slice()])
                .map_err(trouble)?;
        }
        if let Some(s) = self.sessions.get_mut(&id) {
            s.viewing = room;
        }
        Ok(Reply::Done)
    }

    /// Alerts the devices that asked for it, unless the owner has the chat
    /// on screen or was already told about it.
    fn alert(
        &mut self,
        site: &Key,
        room: &RoomId,
        now: u64,
        out: &mut Vec<Deliver>,
    ) -> Result<(), Refusal> {
        let watched = |s: &Session| s.site == *site && s.viewing == Some(*room);
        let told: bool = self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM alerted WHERE room = ?1)",
                [room.0.as_slice()],
                |r| r.get(0),
            )
            .map_err(trouble)?;
        if told || self.sessions.values().any(watched) {
            return Ok(());
        }
        let to: Vec<Alert> = self
            .db
            .prepare_cached("SELECT device, address FROM alerts WHERE site = ?1")
            .and_then(|mut q| {
                q.query_map([site.0.as_slice()], |r| {
                    Ok((key(r.get(0)?)?, r.get::<_, String>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()
            })
            .map_err(trouble)?
            .into_iter()
            .filter_map(|(device, a)| {
                Some(Alert {
                    site: *site,
                    device,
                    to: Address::read(&a)?,
                })
            })
            .collect();
        // Past the limit the chat is not marked, so it can alert later.
        if to.is_empty() || self.alerts.take(*site, now).is_err() {
            return Ok(());
        }
        self.db
            .execute(
                "INSERT INTO alerted (room) VALUES (?1)",
                [room.0.as_slice()],
            )
            .map_err(trouble)?;
        out.extend(to.into_iter().map(Deliver::Alert));
        Ok(())
    }

    /// Whether the device still asks for alerts at that address.
    pub fn still_wants(&self, a: &Alert) -> bool {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM alerts
                 WHERE site = ?1 AND device = ?2 AND address = ?3)",
                params![a.site.0.as_slice(), a.device.0.as_slice(), a.to.url()],
                |r| r.get(0),
            )
            .unwrap_or(false)
    }

    /// The push company said that nobody is at that address any more.
    pub fn address_died(&mut self, a: &Alert) -> Vec<Deliver> {
        let mut out = Vec::new();
        let gone = self.db.execute(
            "DELETE FROM alerts WHERE site = ?1 AND device = ?2 AND address = ?3",
            params![a.site.0.as_slice(), a.device.0.as_slice(), a.to.url()],
        );
        if gone.is_ok_and(|n| n > 0) {
            self.tell_devices(&a.site, &mut out);
        }
        out
    }

    // ---- Time ----

    /// Deletes what has run out. Called every minute.
    pub fn sweep(&mut self, now: u64) -> Result<(), String> {
        let days = |d: u64| now.saturating_sub(d * DAY) as i64;
        let e = |e: rusqlite::Error| e.to_string();
        self.db
            .execute(
                "UPDATE entries SET mls = x'' WHERE length(mls) > 0
                 AND at < CASE change WHEN 0 THEN ?1 ELSE ?2 END",
                [days(MESSAGE_DAYS), days(CHANGE_DAYS)],
            )
            .map_err(e)?;
        self.db
            .execute(
                "DELETE FROM links WHERE expires < ?1",
                [days(GOOD_FOR / DAY)],
            )
            .map_err(e)?;
        self.db
            .execute("DELETE FROM packs WHERE made < ?1", [days(75)])
            .map_err(e)?;
        let old: Vec<Vec<u8>> = self
            .db
            .prepare("SELECT id FROM rooms WHERE active < ?1 LIMIT 200")
            .and_then(|mut q| {
                q.query_map([days(CHANGE_DAYS)], |r| r.get(0))
                    .and_then(|r| r.collect())
            })
            .map_err(e)?;
        for id in old {
            let t = self.db.unchecked_transaction().map_err(e)?;
            PublicGroup::delete(&Groups::new(&t), &GroupId::from_slice(&id))
                .map_err(|e| e.to_string())?;
            t.execute("DELETE FROM rooms WHERE id = ?1", [&id])
                .map_err(e)?;
            t.commit().map_err(e)?;
        }
        self.connects.sweep(now);
        self.knocks.sweep(now);
        self.rooms_by_ip.sweep(now);
        self.rooms_by_site.sweep(now);
        self.tries.sweep(now);
        self.alerts.sweep(now);
        Ok(())
    }

    /// The database, for tests that look at what the server holds.
    pub fn db(&self) -> &Connection {
        &self.db
    }
}

fn protocol(room: &RoomId, epoch: u64, bytes: &[u8]) -> Result<ProtocolMessage, Refusal> {
    let bad = || no("that message does not read");
    let pm = MlsMessageIn::tls_deserialize_exact(bytes)
        .map_err(|_| bad())?
        .try_into_protocol_message()
        .map_err(|_| bad())?;
    if pm.group_id().as_slice() != room.0 {
        return Err(no("that message is for another room"));
    }
    if pm.epoch().as_u64() != epoch {
        return Err(Refusal::Behind);
    }
    Ok(pm)
}

/// Whether these are a locked message for the room's present keys. What is
/// inside only the members can tell.
fn check_locked(room: &RoomId, epoch: u64, mls: &[u8]) -> Result<(), Refusal> {
    if mls.len() > MAX_LOCKED {
        return Err(Refusal::TooLarge);
    }
    let pm = protocol(room, epoch, mls)?;
    if pm.content_type() != ContentType::Application
        || !matches!(pm, ProtocolMessage::PrivateMessage(_))
    {
        return Err(no("only locked messages are stored"));
    }
    Ok(())
}

fn welcome_reads(b: &[u8]) -> Result<(), Refusal> {
    match MlsMessageIn::tls_deserialize_exact(b).map(|m| m.extract()) {
        Ok(MlsMessageBodyIn::Welcome(_)) => Ok(()),
        _ => Err(no("the welcome does not read")),
    }
}
