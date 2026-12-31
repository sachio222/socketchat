//! The owner's side: one phone or computer on the signed device list, with
//! every chat it is in. It answers customers, adds and removes devices, and
//! allows websites to use the line.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use socketchat_core::keys::{Key, KeyPair};

use crate::chat::{ready, Chat, Doing, SavedChat, MAX_WAITING};
use crate::link::{admit, compare_code, receive, InboxLink, MadeLink};
use crate::list::{Device as Listed, DeviceList, ListError, Newest, SignedList, DAY, MAX_DEVICES};
use crate::packages::{Kv, Packages, KEEP};
use crate::room::Room;
use crate::session::{Out, Session};
use crate::wire::{
    decode, sign_in, Admission, Ask, LinkUse, Packs, Push, Refusal, Reply, Role, RoomInfo,
    SiteInfo, ToBrowser, WEB_PROTOCOL,
};
use crate::RoomId;

/// This device's keys, list and links.
pub const IDENTITY: &str = "device";
/// The private halves of its key packages.
pub const PACKAGES: &str = "packages";
/// Each chat is a record of its own: `chat/` and the room's ID in hex.
pub const CHAT: &str = "chat/";

/// A list this old is signed again whenever an owner device connects, so
/// customers never meet one near the 30 days.
const RENEW_AFTER: u64 = 7 * DAY;

/// Packages are made again this often, long before they run out.
const REPACK_AFTER: u64 = 30 * DAY;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    Connecting,
    /// This browser made a site key that the server does not have yet.
    Setup,
    /// Waiting for another of the owner's devices to allow this one.
    Waiting,
    Ready,
    /// The list no longer names this device.
    Removed,
    TurnedAway,
    LinkUsed,
    LinkExpired,
    /// Something did not check out, so this device stopped.
    Unsafe(String),
    OldVersion,
    Busy(u32),
}

/// What an owner action came to, for the inbox to put in words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Notice {
    WrongCode,
    /// Another device changed the list first. Doing it again works.
    TryAgain,
    ListFull,
    /// The server refused, or could not save it.
    NotSaved,
}

enum Asked {
    SignIn,
    Make(SignedList),
    Rooms,
    PutPackages,
    PutList(SignedList),
    UseLink,
    MakeLink,
    Answer(Option<SignedList>),
    Alert(bool),
    Viewing,
    Typing,
    Other,
    Chat(RoomId, Doing),
}

pub struct Device {
    site: Key,
    key: KeyPair,
    /// The site's secret key. A new device gets it when it is let in.
    secret: Option<KeyPair>,
    newest: Newest,
    packs: Packages,
    packed_unix: u64,
    links: Vec<MadeLink>,
    /// The link this device came with, until it is let in.
    link: Option<InboxLink>,
    asked_in: Option<LinkUse>,
    code: Option<[u8; 16]>,
    chats: BTreeMap<RoomId, Chat>,
    info: SiteInfo,
    phase: Phase,
    notice: Option<Notice>,
    /// The chat on screen. The server hears it again on each connection.
    viewing: Option<RoomId>,
    changing: bool,
    session: Session<Asked>,
    dirty: bool,
    packs_dirty: bool,
    gone: Vec<RoomId>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    site: Key,
    key: KeyPair,
    secret: Option<KeyPair>,
    list: Option<SignedList>,
    packed_unix: u64,
    links: Vec<MadeLink>,
    link: Option<InboxLink>,
    asked_in: Option<LinkUse>,
    code: Option<[u8; 16]>,
}

fn chat_name(id: &RoomId) -> String {
    let hex: String = id.0.iter().map(|b| format!("{b:02x}")).collect();
    format!("{CHAT}{hex}")
}

impl Device {
    fn with(site: Key, key: KeyPair) -> Device {
        Device {
            site,
            key,
            secret: None,
            newest: Newest::default(),
            packs: Packages::default(),
            packed_unix: 0,
            links: Vec::new(),
            link: None,
            asked_in: None,
            code: None,
            chats: BTreeMap::new(),
            info: SiteInfo::default(),
            phase: Phase::Connecting,
            notice: None,
            viewing: None,
            changing: false,
            session: Session::default(),
            dirty: true,
            packs_dirty: true,
            gone: Vec::new(),
        }
    }

    /// The first device: makes the site key here, in the owner's browser.
    /// `code` is the setup code the server printed when it started.
    pub fn make_site(code: [u8; 16]) -> Device {
        let secret = KeyPair::generate();
        let mut d = Device::with(secret.public(), KeyPair::generate());
        d.secret = Some(secret);
        d.code = Some(code);
        d
    }

    /// A new device that opened an inbox link.
    pub fn from_link(link: InboxLink, now: u64) -> Option<Device> {
        let mut d = Device::with(link.site, KeyPair::generate());
        d.asked_in = Some(link.ask(&mut d.packs, &d.key, now).ok()?);
        d.link = Some(link);
        Some(d)
    }

    /// Goes on from what this browser saved. A chat that does not read is
    /// left out; the others go on.
    pub fn restore(records: &[(String, Vec<u8>)]) -> Option<Device> {
        let find = |n: &str| records.iter().find(|(k, _)| k == n).map(|(_, v)| v);
        let s: Saved = postcard::from_bytes(find(IDENTITY)?).ok()?;
        let kv: Kv = postcard::from_bytes(find(PACKAGES)?).ok()?;
        let mut d = Device::with(s.site, s.key);
        d.secret = s.secret;
        d.newest = Newest::restore(&s.site, s.list.as_ref());
        d.packs = Packages::load(kv);
        d.packed_unix = s.packed_unix;
        d.links = s.links;
        d.link = s.link;
        d.asked_in = s.asked_in;
        d.code = s.code;
        d.dirty = false;
        d.packs_dirty = false;
        for (n, v) in records.iter().filter(|(k, _)| k.starts_with(CHAT)) {
            let chat = postcard::from_bytes::<SavedChat>(v)
                .ok()
                .and_then(|c| Chat::load(c, &s.site).ok());
            if let Some(c) = chat.filter(|c| chat_name(&c.id) == *n) {
                d.chats.insert(c.id, c);
            }
        }
        Some(d)
    }

    /// What to save and send now. Call after every other call, and save
    /// before sending.
    pub fn take(&mut self) -> Out {
        let mut out = Out::default();
        if std::mem::take(&mut self.dirty) {
            let s = Saved {
                site: self.site,
                key: self.key.clone(),
                secret: self.secret.clone(),
                list: self.newest.signed().cloned(),
                packed_unix: self.packed_unix,
                links: self.links.clone(),
                link: self.link.clone(),
                asked_in: self.asked_in.clone(),
                code: self.code,
            };
            let b = postcard::to_stdvec(&s).expect("always encodes");
            out.writes.push((IDENTITY.into(), Some(b)));
        }
        if std::mem::take(&mut self.packs_dirty) {
            let b = postcard::to_stdvec(&self.packs.save()).expect("always encodes");
            out.writes.push((PACKAGES.into(), Some(b)));
        }
        for c in self.chats.values_mut() {
            if std::mem::take(&mut c.dirty) {
                let b = postcard::to_stdvec(&c.save()).expect("always encodes");
                out.writes.push((chat_name(&c.id), Some(b)));
            }
        }
        for id in std::mem::take(&mut self.gone) {
            out.writes.push((chat_name(&id), None));
        }
        out.frames = self.session.frames();
        out
    }

    pub fn disconnected(&mut self) {
        self.session.close();
        self.changing = false;
        for c in self.chats.values_mut() {
            c.offline();
        }
        if matches!(self.phase, Phase::Ready | Phase::Busy(_)) {
            self.phase = Phase::Connecting;
        }
    }

    pub fn tick(&mut self, now: u64) {
        self.pump(now);
    }

    pub fn receive(&mut self, bytes: &[u8], now: u64) -> bool {
        let Some(m) = decode::<ToBrowser>(bytes) else {
            return false;
        };
        match m {
            ToBrowser::Hello { version, challenge } => {
                if version != WEB_PROTOCOL {
                    self.phase = Phase::OldVersion;
                    return true;
                }
                self.session.open = true;
                let ask = Ask::SignIn {
                    key: self.key.public(),
                    sig: sign_in(&self.key, &self.site, &challenge),
                };
                self.session.ask(Asked::SignIn, ask);
            }
            ToBrowser::No(r) => self.turned_away(r),
            ToBrowser::Answer { id, answer } => {
                if let Some(what) = self.session.answered(id) {
                    self.answered(what, answer, now);
                }
            }
            ToBrowser::Push(p) => self.pushed(p, now),
        }
        self.pump(now);
        true
    }

    fn turned_away(&mut self, r: Refusal) {
        self.phase = match r {
            Refusal::OldVersion => Phase::OldVersion,
            Refusal::TooMany { retry_secs } => Phase::Busy(retry_secs),
            _ => return,
        };
    }

    fn answered(&mut self, what: Asked, answer: Result<Reply, Refusal>, now: u64) {
        match (what, answer) {
            (
                Asked::SignIn,
                Ok(Reply::SignedIn {
                    list,
                    role,
                    admission,
                }),
            ) => {
                if let Some(a) = admission.filter(|_| self.secret.is_none()) {
                    self.admitted(&a, now);
                }
                if !self.list(&list, now) {
                    return;
                }
                match role {
                    Role::Device(info) => self.listed(*info, now),
                    _ if self.secret.is_some() => self.phase = Phase::Removed,
                    _ => self.use_link(),
                }
            }
            (Asked::SignIn, Err(Refusal::NoSite)) if self.secret.is_some() => {
                self.phase = Phase::Setup;
                self.make(now);
            }
            (Asked::SignIn, Err(r)) => self.turned_away(r),
            (Asked::Make(l), Ok(Reply::Done)) => {
                self.changing = false;
                self.code = None;
                self.dirty = true;
                if self.list(&l, now) {
                    self.listed(
                        SiteInfo {
                            packages: KEEP as u32,
                            ..SiteInfo::default()
                        },
                        now,
                    );
                }
            }
            (Asked::Make(_), Err(r)) => {
                self.changing = false;
                self.notice = Some(match r {
                    Refusal::NotAllowed(_) => Notice::WrongCode,
                    _ => Notice::NotSaved,
                });
            }
            (Asked::UseLink, Ok(_)) => self.phase = Phase::Waiting,
            (Asked::UseLink, Err(r)) => {
                self.phase = match r {
                    Refusal::LinkUsed => Phase::LinkUsed,
                    Refusal::LinkExpired | Refusal::NoLink => Phase::LinkExpired,
                    Refusal::TooMany { retry_secs } => Phase::Busy(retry_secs),
                    _ => Phase::TurnedAway,
                }
            }
            (Asked::Rooms, Ok(Reply::Rooms(rooms))) => {
                // Rooms the server let go of stay readable here.
                for r in rooms {
                    self.room(r);
                }
            }
            (Asked::PutPackages, Ok(Reply::Packed { single })) => self.info.packages = single,
            (Asked::PutList(l), Ok(_)) | (Asked::Answer(Some(l)), Ok(_)) => {
                self.changing = false;
                self.list(&l, now);
            }
            (Asked::PutList(_) | Asked::Answer(_), Err(r)) => {
                self.changing = false;
                self.notice = Some(match r {
                    Refusal::OldNumber => Notice::TryAgain,
                    _ => Notice::NotSaved,
                });
            }
            (Asked::MakeLink, Err(_)) => {
                self.links.pop();
                self.dirty = true;
                self.notice = Some(Notice::NotSaved);
            }
            (Asked::Alert(on), Ok(_)) => self.info.alerts = on,
            (Asked::Alert(_) | Asked::Other, Err(_)) => self.notice = Some(Notice::NotSaved),
            (Asked::Chat(room, Doing::Packages), Ok(Reply::Packages { list, packs })) => {
                let ok = self.list(&list, now);
                let n = self.newest.list().map_or(0, |l| l.number);
                let me = self.key.public();
                if let Some(c) = self.chats.get_mut(&room) {
                    c.answered(&me, Doing::Packages, Ok(Reply::Done), now);
                    if ok {
                        let packs = packs.into_iter().map(|p| (p.device, p.bytes)).collect();
                        c.packages(packs, n, now);
                    }
                }
            }
            (Asked::Chat(room, d), answer) => {
                let me = self.key.public();
                if let Some(c) = self.chats.get_mut(&room) {
                    c.answered(&me, d, answer, now);
                }
            }
            (Asked::Answer(None), Ok(_)) => self.changing = false,
            _ => {}
        }
    }

    fn pushed(&mut self, p: Push, now: u64) {
        let me = self.key.public();
        match p {
            Push::Entry { room, entry } => {
                if let Some(c) = self.chats.get_mut(&room) {
                    c.entry(&me, entry);
                }
            }
            Push::Room(r) => self.room(r),
            Push::Closed(room) => {
                if let Some(c) = self.chats.get_mut(&room) {
                    c.close();
                }
            }
            Push::List(l) => {
                self.list(&l, now);
            }
            Push::Site(i) => self.info = *i,
            Push::Admitted(a) => {
                if self.secret.is_none() && self.admitted(&a, now) {
                    self.listed(SiteInfo::default(), now);
                }
            }
            Push::Typing { room, on } => {
                if let Some(c) = self.chats.get_mut(&room) {
                    c.types(on, now);
                }
            }
            Push::TurnedAway => {
                if self.secret.is_none() {
                    self.link = None;
                    self.asked_in = None;
                    self.dirty = true;
                    self.phase = Phase::TurnedAway;
                }
            }
        }
    }

    fn use_link(&mut self) {
        match &self.asked_in {
            Some(u) => {
                self.phase = Phase::Waiting;
                self.session.ask(Asked::UseLink, Ask::UseLink(u.clone()));
            }
            None => self.phase = Phase::TurnedAway,
        }
    }

    /// Takes the site key from the device that let this one in, once it is
    /// the key the link named.
    fn admitted(&mut self, a: &Admission, now: u64) -> bool {
        match receive(&mut self.packs, &self.key, &self.site, a) {
            Ok(secret) => {
                self.secret = Some(secret);
                self.link = None;
                self.asked_in = None;
                self.dirty = true;
                self.packs_dirty = true;
                self.list(&a.list, now)
            }
            Err(e) => {
                self.phase = Phase::Unsafe(e.to_string());
                false
            }
        }
    }

    fn list(&mut self, l: &SignedList, now: u64) -> bool {
        match self.newest.take_any_age(&self.site, l, now) {
            Ok(new) => {
                self.dirty |= new;
                let on = self
                    .newest
                    .list()
                    .is_some_and(|l| l.has(&self.key.public()));
                if !on && self.secret.is_some() {
                    self.phase = Phase::Removed;
                }
                true
            }
            // Two owner devices signing at once meet here, and the server
            // keeps one of the two lists.
            Err(ListError::Old) => {
                self.notice = Some(Notice::TryAgain);
                false
            }
            Err(e) => {
                self.phase = Phase::Unsafe(e.to_string());
                false
            }
        }
    }

    /// This device is on the list and signed in.
    fn listed(&mut self, info: SiteInfo, now: u64) {
        if self.secret.is_none() {
            self.phase = Phase::Unsafe("this device has no site key".into());
            return;
        }
        self.phase = Phase::Ready;
        self.info = info;
        self.session.ask(Asked::Rooms, Ask::Rooms);
        if self.viewing.is_some() {
            self.session.ask(Asked::Viewing, Ask::Viewing(self.viewing));
        }
        self.links.retain(|l| now <= l.expires_unix);
        if self.info.packages < KEEP as u32 / 2 || now > self.packed_unix + REPACK_AFTER {
            if let Some(packs) = self.pack(now) {
                self.session
                    .ask(Asked::PutPackages, Ask::PutPackages(packs));
            }
        }
        let old = self
            .newest
            .list()
            .is_some_and(|l| now > l.signed_unix + RENEW_AFTER);
        if old && !self.changing {
            let devices = self.newest.list().map(|l| l.devices.clone());
            self.put(devices.unwrap_or_default(), now);
        }
    }

    fn pack(&mut self, now: u64) -> Option<Packs> {
        let mut single = Vec::new();
        for _ in 0..KEEP {
            single.push(self.packs.make(&self.key, now, false).ok()?.into());
        }
        let reusable = Some(self.packs.make(&self.key, now, true).ok()?.into());
        self.packed_unix = now;
        self.packs_dirty = true;
        self.dirty = true;
        Some(Packs { single, reusable })
    }

    fn make(&mut self, now: u64) {
        let Some(code) = self.code else { return };
        if self.changing || !self.session.open {
            return;
        }
        let devices = vec![Listed {
            key: self.key.public(),
            added_unix: now,
        }];
        let (Some(list), Some(packs)) = (self.sign(devices, now), self.pack(now)) else {
            return;
        };
        self.changing = true;
        self.session.ask(
            Asked::Make(list.clone()),
            Ask::MakeSite { code, list, packs },
        );
    }

    /// Tries another setup code, after a wrong one.
    pub fn setup_code(&mut self, code: [u8; 16], now: u64) {
        self.code = Some(code);
        self.dirty = true;
        self.notice = None;
        if self.phase == Phase::Setup {
            self.make(now);
        }
    }

    fn sign(&self, devices: Vec<Listed>, now: u64) -> Option<SignedList> {
        Some(
            DeviceList {
                site: self.site,
                number: self.newest.list().map_or(1, |l| l.number + 1),
                signed_unix: now,
                devices,
            }
            .sign(self.secret.as_ref()?),
        )
    }

    fn put(&mut self, devices: Vec<Listed>, now: u64) {
        if self.changing {
            self.notice = Some(Notice::TryAgain);
            return;
        }
        if let Some(l) = self.sign(devices, now) {
            self.changing = true;
            self.session.ask(Asked::PutList(l.clone()), Ask::PutList(l));
        }
    }

    /// Learns of a room: joins it when it is new here.
    fn room(&mut self, r: RoomInfo) {
        if let Some(c) = self.chats.get_mut(&r.id) {
            c.number = r.number;
            if r.closed {
                c.close();
            }
            return;
        }
        let Some(w) = &r.welcome else { return };
        let joined = Room::join(&mut self.packs, &self.key, &self.site, w);
        self.packs_dirty = true;
        // A room that breaks the rules, or that this device cannot open, is
        // left alone: nothing is shown and nothing is sent there.
        if let Ok(room) = joined {
            if room.id() == r.id {
                self.info.packages = self.info.packages.saturating_sub(1);
                let mut c = Chat::new(room, r.number, r.opened_unix, r.from_seq);
                if r.closed {
                    c.close();
                }
                self.chats.insert(r.id, c);
            }
        }
    }

    fn pump(&mut self, now: u64) {
        if !self.session.open || self.phase != Phase::Ready {
            return;
        }
        for (id, c) in &mut self.chats {
            while let Some((doing, ask)) = c.next(&self.key, &self.newest, now) {
                self.session.ask(Asked::Chat(*id, doing), ask);
            }
        }
    }

    // What the owner does.

    /// Answers a customer. False when the text is empty, too long, or the
    /// chat has ended.
    pub fn say(&mut self, room: &RoomId, text: &str, now: u64) -> bool {
        let Some(text) = ready(text) else {
            return false;
        };
        let Some(c) = self.chats.get_mut(room) else {
            return false;
        };
        if c.stop.is_some() || c.queue.len() >= MAX_WAITING {
            return false;
        }
        c.say(text, now);
        self.pump(now);
        true
    }

    pub fn close_room(&mut self, room: RoomId) {
        if self.phase == Phase::Ready {
            self.session.ask(Asked::Other, Ask::CloseRoom(room));
        }
    }

    /// Deletes a finished chat from this device.
    pub fn forget(&mut self, room: &RoomId) {
        if self.chats.get(room).is_some_and(|c| c.stop.is_some()) {
            self.chats.remove(room);
            self.gone.push(*room);
        }
    }

    /// Deletes chats that ended at least this many days ago. What nobody
    /// needs any more should not be there when this device is stolen.
    pub fn tidy(&mut self, days: u64, now: u64) {
        let old = |c: &Chat| c.last_unix().saturating_add(days * DAY) <= now;
        let ids: Vec<RoomId> = self
            .chats
            .values()
            .filter(|c| old(c))
            .map(Chat::id)
            .collect();
        // Only those that ended: `forget` keeps the rest.
        ids.iter().for_each(|id| self.forget(id));
    }

    /// Makes a one-time link for a new phone or computer.
    pub fn make_link(&mut self, now: u64) -> Option<InboxLink> {
        if self.phase != Phase::Ready {
            return None;
        }
        if self.newest.list()?.devices.len() >= MAX_DEVICES {
            self.notice = Some(Notice::ListFull);
            return None;
        }
        let (link, made) = InboxLink::new(&self.site, now);
        self.session.ask(
            Asked::MakeLink,
            Ask::MakeLink {
                link: made.link,
                key: made.key,
                expires_unix: made.expires_unix,
            },
        );
        self.links.push(made);
        self.dirty = true;
        Some(link)
    }

    /// Requests made with links from this device, once they check out here.
    /// The code is for the owner to compare with the new device's screen.
    pub fn requests(&self, now: u64) -> Vec<(Key, String)> {
        self.info
            .waiting
            .iter()
            .filter(|u| self.good(u, now))
            .map(|u| (u.device, compare_code(&u.device)))
            .collect()
    }

    fn good(&self, u: &LinkUse, now: u64) -> bool {
        self.links
            .iter()
            .any(|l| l.link == u.link && l.check(u, now).is_ok())
    }

    /// Lets the device `key` in, or turns it away.
    pub fn answer_request(&mut self, key: &Key, yes: bool, now: u64) {
        let Some(u) = self
            .info
            .waiting
            .iter()
            .find(|u| u.device == *key && self.good(u, now))
            .cloned()
        else {
            return;
        };
        if self.changing || self.phase != Phase::Ready {
            self.notice = Some(Notice::TryAgain);
            return;
        }
        let admission = if yes {
            let Some(mut devices) = self.newest.list().map(|l| l.devices.clone()) else {
                return;
            };
            if devices.len() >= MAX_DEVICES {
                self.notice = Some(Notice::ListFull);
                return;
            }
            devices.push(Listed {
                key: u.device,
                added_unix: now,
            });
            let (Some(list), Some(secret)) = (self.sign(devices, now), &self.secret) else {
                return;
            };
            match admit(secret, &self.key, list, &u) {
                Ok(a) => Some(Box::new(a)),
                Err(_) => {
                    self.notice = Some(Notice::NotSaved);
                    return;
                }
            }
        } else {
            None
        };
        self.changing = true;
        let list = admission.as_ref().map(|a| a.list.clone());
        self.session.ask(
            Asked::Answer(list),
            Ask::AnswerLink {
                link: u.link,
                admit: admission,
            },
        );
        self.info.waiting.retain(|w| w.device != u.device);
    }

    /// Takes a device off the list. Every open chat then changes its keys
    /// without it.
    pub fn remove(&mut self, key: &Key, now: u64) {
        let Some(l) = self.newest.list() else { return };
        if self.phase != Phase::Ready || *key == self.key.public() || !l.has(key) {
            return;
        }
        let left = l
            .devices
            .iter()
            .filter(|d| d.key != *key)
            .copied()
            .collect();
        self.put(left, now);
    }

    pub fn answer_host(&mut self, host: &str, allow: bool) {
        if self.phase == Phase::Ready {
            let host = host.to_string();
            self.session
                .ask(Asked::Other, Ask::AnswerHost { host, allow });
        }
    }

    /// Asks for alerts at a push company's address, or for none.
    pub fn alert_at(&mut self, address: Option<String>) {
        if self.phase == Phase::Ready {
            let on = address.is_some();
            self.session.ask(Asked::Alert(on), Ask::Alert(address));
        }
    }

    /// Says which chat the owner has on screen, so nobody is alerted about
    /// a message they are looking at.
    pub fn viewing(&mut self, room: Option<RoomId>) {
        if self.viewing == room {
            return;
        }
        self.viewing = room;
        if self.phase == Phase::Ready {
            self.session.ask(Asked::Viewing, Ask::Viewing(room));
        }
    }

    /// Tells a customer that someone here types an answer, or stopped.
    pub fn tell_typing(&mut self, room: &RoomId, on: bool) {
        let open = self.chats.get(room).is_some_and(|c| c.stop.is_none());
        if self.phase == Phase::Ready && open {
            self.session
                .ask(Asked::Typing, Ask::Typing { room: *room, on });
        }
    }

    // What the inbox shows.

    pub fn site(&self) -> &Key {
        &self.site
    }

    pub fn key(&self) -> Key {
        self.key.public()
    }

    /// The code this new device shows while it waits.
    pub fn code(&self) -> String {
        compare_code(&self.key.public())
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub fn notice(&mut self) -> Option<Notice> {
        self.notice.take()
    }

    pub fn info(&self) -> &SiteInfo {
        &self.info
    }

    pub fn devices(&self) -> Vec<Listed> {
        self.newest
            .list()
            .map(|l| l.devices.clone())
            .unwrap_or_default()
    }

    /// The chats, those waiting longest first, then the most recent.
    pub fn chats(&self) -> Vec<&Chat> {
        let mut v: Vec<&Chat> = self.chats.values().collect();
        v.sort_by_key(|c| match c.waiting_since() {
            Some(t) => (0, t, c.number),
            None => (1, u64::MAX - c.last_unix(), c.number),
        });
        v
    }

    pub fn chat(&self, id: &RoomId) -> Option<&Chat> {
        self.chats.get(id)
    }

    /// For tests that act as a device whose app breaks the rules.
    #[cfg(feature = "test-hooks")]
    pub fn chat_mut(&mut self, id: &RoomId) -> Option<&mut Chat> {
        self.chats.get_mut(id)
    }

    #[cfg(feature = "test-hooks")]
    pub fn secret(&self) -> Option<&KeyPair> {
        self.secret.as_ref()
    }

    #[cfg(feature = "test-hooks")]
    pub fn key_pair(&self) -> &KeyPair {
        &self.key
    }
}
