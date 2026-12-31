//! The customer's side: an anonymous browser that starts one room with the
//! owner's devices, and nobody else.

use serde::{Deserialize, Serialize};
use socketchat_core::keys::{Key, KeyPair};

use crate::chat::{
    page_message, ready, Chat, Doing, Line, Mark, Note, Queued, SavedChat, Stop, Who, MAX_WAITING,
};
use crate::list::{ListError, Newest, SignedList, DAY};
use crate::room::{Opening, Room};
use crate::session::{Out, Session};
use crate::wire::{
    decode, sign_in, Ask, Locked, MsgId, Push, Refusal, Reply, Role, ToBrowser, WEB_PROTOCOL,
};

/// The one record a customer's browser keeps for a website.
pub const RECORD: &str = "customer";
/// When that record is to be erased, in seconds and as text, so the page can
/// erase it on a visit where nobody opens the chat.
pub const UNTIL: &str = "until";
/// How long an answer nobody has read, or a question nobody has answered,
/// stays here. The server keeps a message no longer than this either.
const WAITS: u64 = 7 * DAY;

/// What the chat window shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Connecting,
    Ready,
    /// The chat could not prove it belongs to this shop. Nothing was sent.
    Unsafe(String),
    /// The owner has not opened the inbox for 30 days.
    Away,
    /// Too many chats at once; try again after this many seconds.
    Busy(u32),
    /// The line belongs to another website, or to none on this server.
    WrongSite,
    /// The page runs a version the server no longer speaks.
    OldVersion,
}

enum Asked {
    SignIn,
    Packages,
    Open,
    Typing,
    Close,
    Chat(Doing),
}

pub struct Customer {
    site: Key,
    key: KeyPair,
    newest: Newest,
    chat: Option<Chat>,
    /// The room was made here but the server has not said it is stored.
    opening: Option<(Opening, Vec<Locked>)>,
    /// Lines from chats the server no longer has.
    earlier: Vec<Line>,
    /// Written before there was a room to send it in.
    waiting: Vec<(Line, Queued)>,
    page: String,
    phase: Phase,
    challenge: Option<[u8; 32]>,
    signed_in: bool,
    asking: bool,
    hold_until: u64,
    session: Session<Asked>,
    dirty: bool,
    /// How long a finished chat stays in this browser.
    keep: u64,
    clock: Clock,
    /// The saved record has to go.
    wiped: bool,
}

/// Counts down to the day this browser forgets the chat. It runs on this
/// browser's own time only, because comparing that with the server's would
/// erase a chat early on a computer whose date is wrong.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Clock {
    /// The newest answer that was on screen.
    read: Option<MsgId>,
    /// The newest message, whether anything is still to come, and since when.
    since: Option<(MsgId, bool, u64)>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    site: Key,
    key: KeyPair,
    list: Option<SignedList>,
    chat: Option<SavedChat>,
    opening: Option<(Opening, Vec<Locked>)>,
    earlier: Vec<Line>,
    waiting: Vec<(Line, Queued)>,
    page: String,
}

impl Customer {
    /// `page` is the part of the address after the website's name.
    pub fn new(site: Key, page: &str) -> Customer {
        Customer {
            site,
            key: KeyPair::generate(),
            newest: Newest::default(),
            chat: None,
            opening: None,
            earlier: Vec::new(),
            waiting: Vec::new(),
            page: page.to_string(),
            phase: Phase::Connecting,
            challenge: None,
            signed_in: false,
            asking: false,
            hold_until: 0,
            session: Session::default(),
            dirty: false,
            keep: DAY,
            clock: Clock::default(),
            wiped: false,
        }
    }

    /// Goes on from what this browser saved. Nothing when the record does
    /// not read or is for another website's line.
    pub fn restore(site: Key, page: &str, record: &[u8]) -> Option<Customer> {
        let (s, rest): (Saved, _) = postcard::take_from_bytes(record).ok()?;
        if s.site != site {
            return None;
        }
        let mut c = Customer::new(site, page);
        c.key = s.key;
        c.newest = Newest::restore(&site, s.list.as_ref());
        c.chat = match s.chat {
            Some(x) => Some(Chat::load(x, &site).ok()?),
            None => None,
        };
        c.opening = s.opening;
        c.earlier = s.earlier;
        c.waiting = s.waiting;
        // Records from before chats erased themselves end here.
        c.clock = postcard::from_bytes(rest).unwrap_or_default();
        if !c.waiting.is_empty() {
            c.page = s.page;
        }
        Some(c)
    }

    /// What to save and send now. Call after every other call, and save
    /// before sending.
    pub fn take(&mut self) -> Out {
        let mut out = Out::default();
        let chat_dirty = self
            .chat
            .as_mut()
            .is_some_and(|c| std::mem::take(&mut c.dirty));
        if std::mem::take(&mut self.wiped) {
            out.writes.push((RECORD.into(), None));
            out.writes.push((UNTIL.into(), None));
        }
        if std::mem::take(&mut self.dirty) || chat_dirty {
            let mut bytes = self.record();
            // At the end, where code from before the clock does not look.
            bytes.extend(postcard::to_stdvec(&self.clock).expect("always encodes"));
            out.writes.push((RECORD.into(), Some(bytes)));
            let until = self.erases().map(|t| t.to_string().into_bytes());
            out.writes.push((UNTIL.into(), until));
        }
        out.frames = self.session.frames();
        out
    }

    fn record(&self) -> Vec<u8> {
        let saved = Saved {
            site: self.site,
            key: self.key.clone(),
            list: self.newest.signed().cloned(),
            chat: self.chat.as_ref().map(Chat::save),
            opening: self.opening.clone(),
            earlier: self.earlier.clone(),
            waiting: self.waiting.clone(),
            page: self.page.clone(),
        };
        postcard::to_stdvec(&saved).expect("always encodes")
    }

    /// Sets how many seconds a finished chat stays in this browser.
    pub fn keep(&mut self, secs: u64) {
        self.keep = secs;
        self.dirty |= self.clock.since.is_some();
    }

    /// The customer has the chat on screen.
    pub fn read(&mut self, now: u64) {
        let newest = self.newest_of(|l| l.who == Who::Them);
        if newest != self.clock.read {
            self.clock.read = newest;
            self.dirty = true;
        }
        self.settle(now);
    }

    /// When this browser forgets the chat, if there is one.
    pub fn erases(&self) -> Option<u64> {
        let (_, done, since) = self.clock.since?;
        let wait = if done {
            self.keep
        } else {
            WAITS.max(self.keep)
        };
        Some(since + wait)
    }

    /// Forgets a chat whose time has come.
    pub fn expire(&mut self, now: u64) {
        if self.erases().is_some_and(|t| t <= now) {
            self.erase();
        }
        self.settle(now);
    }

    /// Forgets the chat and its keys, and goes on as somebody new. The shop
    /// hears that the chat ended, because its answers no longer arrive.
    pub fn erase(&mut self) {
        if let Some(c) = self.chat.take().filter(|c| c.stop.is_none()) {
            if self.signed_in {
                self.session.ask(Asked::Close, Ask::CloseRoom(c.id));
            }
        }
        self.opening = None;
        self.earlier.clear();
        self.waiting.clear();
        self.clock = Clock::default();
        self.new_key();
        self.dirty = false;
        self.wiped = true;
    }

    fn newest_of(&self, f: impl Fn(&Line) -> bool) -> Option<MsgId> {
        let chat = self.chat.iter().flat_map(|c| &c.lines);
        let waiting = self.waiting.iter().map(|(l, _)| l);
        let mut all = self.earlier.iter().chain(chat).chain(waiting);
        all.rfind(|l| f(l)).map(|l| l.id)
    }

    /// Starts the clock again when there is a new message, when it was read,
    /// and when the shop closed the chat.
    fn settle(&mut self, now: u64) {
        let newest = self.newest_of(|l| matches!(l.who, Who::Me | Who::Them));
        let answer = self.newest_of(|l| l.who == Who::Them);
        let read = answer == self.clock.read;
        let ended = self.waiting.is_empty() && self.chat.as_ref().is_some_and(|c| c.stop.is_some());
        let done = read && (ended || answer == newest);
        let same = |(id, d, _): (MsgId, bool, u64)| Some(id) == newest && d == done;
        if self.clock.since.map_or(newest.is_none(), same) {
            return;
        }
        self.clock.since = newest.map(|id| (id, done, now));
        self.dirty = true;
    }

    /// Takes a text to send. False when it is empty, too long, or too many
    /// already wait.
    pub fn say(&mut self, text: &str, now: u64) -> bool {
        let Some(text) = ready(text) else {
            return false;
        };
        let live = self.chat.as_mut().filter(|c| c.stop.is_none());
        let held = live.as_ref().map_or(self.waiting.len(), |c| c.queue.len());
        if held >= MAX_WAITING {
            return false;
        }
        match live {
            Some(c) => c.say(text, now),
            None => {
                let id = MsgId::random();
                let q = Queued::new(
                    id,
                    &socketchat_core::appmsg::AppMsg::Text { body: text.clone() },
                );
                self.waiting.push((
                    Line {
                        id,
                        who: Who::Me,
                        text,
                        at_unix: now,
                        mark: Mark::Waiting,
                    },
                    q,
                ));
                self.dirty = true;
            }
        }
        self.pump(now);
        self.settle(now);
        true
    }

    /// Says that the customer types, or stopped. Before the first message
    /// there is no chat, so nobody hears of a draft that is never sent.
    pub fn tell_typing(&mut self, on: bool) {
        if !self.signed_in || self.phase != Phase::Ready || self.opening.is_some() {
            return;
        }
        if let Some(c) = self.chat.as_ref().filter(|c| c.stop.is_none()) {
            self.session
                .ask(Asked::Typing, Ask::Typing { room: c.id, on });
        }
    }

    /// The connection ended.
    pub fn disconnected(&mut self) {
        self.session.close();
        self.signed_in = false;
        self.asking = false;
        self.challenge = None;
        if let Some(c) = &mut self.chat {
            c.offline();
        }
        if matches!(self.phase, Phase::Ready) {
            self.phase = Phase::Connecting;
        }
    }

    /// Lets waits that have ended go on. Call every few seconds.
    pub fn tick(&mut self, now: u64) {
        self.expire(now);
        self.pump(now);
    }

    /// Takes one message from the server. False when it does not read.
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
                self.challenge = Some(challenge);
                self.session.open = true;
                self.phase = Phase::Connecting;
                self.sign_in();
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
        self.settle(now);
        true
    }

    fn sign_in(&mut self) {
        let Some(ch) = self.challenge else { return };
        self.signed_in = false;
        let ask = Ask::SignIn {
            key: self.key.public(),
            sig: sign_in(&self.key, &self.site, &ch),
        };
        self.session.ask(Asked::SignIn, ask);
    }

    fn turned_away(&mut self, r: Refusal) {
        self.phase = match r {
            Refusal::WrongSite | Refusal::NoSite => Phase::WrongSite,
            Refusal::OldVersion => Phase::OldVersion,
            Refusal::ListExpired => Phase::Away,
            Refusal::TooMany { retry_secs } => Phase::Busy(retry_secs),
            _ => return,
        };
    }

    /// Checks a device list from the server. An old or forged one closes
    /// the chat before anything is sent.
    fn list(&mut self, l: &SignedList, now: u64) -> bool {
        match self.newest.take(&self.site, l, now) {
            Ok(new) => {
                self.dirty |= new && self.chat.is_some();
                true
            }
            Err(ListError::Expired) => {
                self.phase = Phase::Away;
                false
            }
            Err(e) => {
                self.phase = Phase::Unsafe(e.to_string());
                false
            }
        }
    }

    fn answered(&mut self, what: Asked, answer: Result<Reply, Refusal>, now: u64) {
        match (what, answer) {
            (Asked::SignIn, Ok(Reply::SignedIn { list, role, .. })) => {
                if !self.list(&list, now) {
                    return;
                }
                self.phase = Phase::Ready;
                self.signed_in = true;
                match role {
                    Role::Customer(info) => {
                        if info.closed {
                            if let Some(c) = &mut self.chat {
                                c.close();
                            }
                        } else if let Some((_, first)) = self.opening.take() {
                            // The room was stored and the answer was lost.
                            if let Some(c) = &mut self.chat {
                                c.opened(&first, first.len() as u64, info.opened_unix);
                            }
                            self.dirty = true;
                        }
                    }
                    Role::New if self.opening.is_some() => self.undo_opening(),
                    Role::New if self.chat.as_ref().is_some_and(|c| c.stop.is_none()) => {
                        self.start_again(now);
                    }
                    _ => {}
                }
            }
            (Asked::SignIn, Err(r)) => self.turned_away(r),
            (Asked::Packages, Ok(Reply::Packages { list, packs })) => {
                self.asking = false;
                // Nothing waits any more when the chat was erased meanwhile.
                if self.list(&list, now) && !self.waiting.is_empty() {
                    let packs: Vec<_> = packs.into_iter().map(|p| (p.device, p.bytes)).collect();
                    self.open_room(&packs, now);
                }
            }
            (Asked::Open, Ok(Reply::Stored { seq, at_unix })) => {
                self.asking = false;
                if let (Some((_, first)), Some(c)) = (self.opening.take(), &mut self.chat) {
                    self.dirty = true;
                    c.opened(&first, seq, at_unix);
                }
            }
            (Asked::Open, Err(Refusal::Behind)) => {
                self.asking = false;
                if self.opening.is_some() {
                    self.undo_opening();
                }
            }
            (Asked::Packages | Asked::Open, Err(Refusal::TooMany { retry_secs })) => {
                self.asking = false;
                self.hold_until = now + u64::from(retry_secs.clamp(1, 3600));
                self.phase = Phase::Busy(retry_secs);
            }
            (Asked::Packages | Asked::Open, Err(Refusal::ListExpired)) => {
                self.asking = false;
                self.phase = Phase::Away;
            }
            (Asked::Packages | Asked::Open, _) => {
                self.asking = false;
                self.hold_until = now + 10;
            }
            (Asked::Chat(Doing::Packages), Ok(Reply::Packages { list, packs })) => {
                let ok = self.list(&list, now);
                let n = self.newest.list().map_or(0, |l| l.number);
                let me = self.key.public();
                if let Some(c) = &mut self.chat {
                    c.answered(&me, Doing::Packages, Ok(Reply::Done), now);
                    if ok {
                        let packs = packs.into_iter().map(|p| (p.device, p.bytes)).collect();
                        c.packages(packs, n, now);
                    }
                }
            }
            (Asked::Chat(d), answer) => {
                let me = self.key.public();
                if let Some(c) = &mut self.chat {
                    c.answered(&me, d, answer, now);
                }
            }
            // Nobody misses a hint that did not arrive.
            (Asked::Typing | Asked::Close, _) => {}
            (_, Ok(_)) => {}
        }
        self.stopped(now);
    }

    fn pushed(&mut self, p: Push, now: u64) {
        let me = self.key.public();
        match p {
            Push::Entry { room, entry } => {
                if let Some(c) = self.chat.as_mut().filter(|c| c.id == room) {
                    c.entry(&me, entry);
                }
            }
            Push::Closed(room) => {
                if let Some(c) = self.chat.as_mut().filter(|c| c.id == room) {
                    c.close();
                }
            }
            Push::List(l) => {
                self.list(&l, now);
            }
            Push::Typing { room, on } => {
                if let Some(c) = self.chat.as_mut().filter(|c| c.id == room) {
                    c.types(on, now);
                }
            }
            _ => {}
        }
        self.stopped(now);
    }

    /// Follows up a chat that just stopped.
    fn stopped(&mut self, now: u64) {
        match self.chat.as_ref().and_then(|c| c.stop.clone()) {
            Some(Stop::Gone) => self.start_again(now),
            Some(Stop::Unsafe(why)) => self.phase = Phase::Unsafe(why),
            _ => {}
        }
    }

    /// The server no longer has this chat. Its text stays on screen, and
    /// what was not sent goes into a new room under a new key.
    fn start_again(&mut self, now: u64) {
        let Some(c) = self.chat.take() else { return };
        self.earlier
            .extend(c.lines.iter().filter(|l| l.mark != Mark::Waiting).cloned());
        self.earlier.push(Line::note(Note::NewChat, now));
        self.requeue(c);
        self.new_key();
    }

    /// The room made here never reached the server, or was for a list that
    /// has changed since: make it again with what the server has now.
    fn undo_opening(&mut self) {
        self.opening = None;
        if let Some(c) = self.chat.take() {
            self.requeue(c);
        }
        self.new_key();
    }

    fn requeue(&mut self, mut c: Chat) {
        self.waiting.append(&mut c.unsent());
        self.dirty = true;
    }

    fn new_key(&mut self) {
        self.key = KeyPair::generate();
        self.dirty = true;
        if self.session.open {
            self.sign_in();
        }
    }

    fn pump(&mut self, now: u64) {
        if !self.session.open || !self.signed_in {
            return;
        }
        if matches!(self.phase, Phase::Busy(_)) && now >= self.hold_until {
            self.phase = Phase::Ready;
        }
        if self.phase != Phase::Ready || now < self.hold_until {
            return;
        }
        if let Some(c) = self.chat.as_mut().filter(|c| c.stop == Some(Stop::Closed)) {
            // Written while the chat ended: it goes into the next one.
            self.waiting.append(&mut c.unsent());
        }
        // A closed chat makes way for a new one when the customer writes.
        if !self.waiting.is_empty() && self.chat.as_ref().is_some_and(|c| c.stop.is_some()) {
            if let Some(c) = self.chat.take() {
                self.earlier.extend(c.lines);
            }
            self.new_key();
            return;
        }
        if self.chat.is_none() || self.opening.is_some() {
            if self.asking {
                return;
            }
            if let Some((opening, first)) = self.opening.clone() {
                self.asking = true;
                self.session
                    .ask(Asked::Open, Ask::OpenRoom { opening, first });
            } else if !self.waiting.is_empty() {
                if !self.newest.fresh(now) {
                    self.phase = Phase::Away;
                    return;
                }
                self.asking = true;
                self.session
                    .ask(Asked::Packages, Ask::TakePackages { only: vec![] });
            }
            return;
        }
        let Some(c) = &mut self.chat else { return };
        while let Some((doing, ask)) = c.next(&self.key, &self.newest, now) {
            self.session.ask(Asked::Chat(doing), ask);
        }
        if c.stop == Some(Stop::Closed) && !c.queue.is_empty() {
            return self.pump(now);
        }
        if let Some(Stop::Unsafe(why)) = &c.stop {
            self.phase = Phase::Unsafe(why.clone());
        }
    }

    /// Makes the room with the packages the server handed out. One that is
    /// not from a listed device stops everything.
    fn open_room(&mut self, packs: &[(Key, Vec<u8>)], now: u64) {
        let Some(list) = self.newest.signed().cloned() else {
            return;
        };
        let made = Room::start(&self.key, &self.site, &list, packs);
        let (room, opening) = match made {
            Ok(x) => x,
            Err(crate::room::RoomError::NoDevice) => {
                self.hold_until = now + 30;
                return;
            }
            Err(e) => {
                self.phase = Phase::Unsafe(e.to_string());
                return;
            }
        };
        let mut c = Chat::new(room, 0, now, 0);
        c.queue
            .push(Queued::new(MsgId::random(), &page_message(&self.page)));
        for (l, q) in std::mem::take(&mut self.waiting) {
            c.lines.push(l);
            c.queue.push(q);
        }
        match c.seal_all(&self.key) {
            Ok(first) => {
                self.chat = Some(c);
                self.opening = Some((opening, first));
                self.dirty = true;
            }
            Err(e) => self.phase = Phase::Unsafe(e.to_string()),
        }
    }

    pub fn site(&self) -> Key {
        self.site
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    /// Everything to show, oldest first.
    pub fn lines(&self) -> Vec<Line> {
        let mut v = self.earlier.clone();
        if let Some(c) = &self.chat {
            v.extend(c.lines.iter().cloned());
        }
        v.extend(self.waiting.iter().map(|(l, _)| l.clone()));
        v
    }

    /// Whether the shop is typing.
    pub fn typing(&self, now: u64) -> bool {
        self.chat.as_ref().is_some_and(|c| c.typing(now))
    }

    pub fn chat(&self) -> Option<&Chat> {
        self.chat.as_ref()
    }

    /// For tests that act as a customer whose app breaks the rules.
    #[cfg(feature = "test-hooks")]
    pub fn chat_mut(&mut self) -> Option<&mut Chat> {
        self.chat.as_mut()
    }

    #[cfg(feature = "test-hooks")]
    pub fn newest_list(&self) -> Option<&SignedList> {
        self.newest.signed()
    }

    /// The record as it was before it had a clock.
    #[cfg(feature = "test-hooks")]
    pub fn record_without_clock(&self) -> Vec<u8> {
        self.record()
    }

    #[cfg(feature = "test-hooks")]
    pub fn key(&self) -> &KeyPair {
        &self.key
    }
}
