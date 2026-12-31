//! One chat as one member holds it: the room, what was said, what is still
//! to be sent, and the next thing to ask the server. The customer's window
//! and the owner's inbox run on this same code.
//!
//! Nothing here does I/O. The caller saves a chat before it sends what the
//! chat asked for, so a crash never reuses a key or loses a message.

use serde::{Deserialize, Serialize};
use socketchat_core::appmsg::{AppMsg, Extension};
use socketchat_core::keys::{Key, KeyPair};
use socketchat_core::sanitize::{clean_summary, clean_text};

use crate::list::Newest;
use crate::room::{Change, Opened, Room, RoomError};
use crate::wire::{Ask, Entry, Locked, MsgId, Refusal, Reply};
use crate::RoomId;

/// Longest message a person may send, in characters.
pub const MAX_CHARS: usize = 4000;
/// Messages waiting to be sent in one chat.
pub const MAX_WAITING: usize = 50;

const NAMESPACE: &str = "web";
const PAGE: &str = "page";
/// Seconds before a device that had left no packages is tried again.
const TRY_AGAIN: u64 = 5;
/// Seconds the other side counts as typing after it last said so. The page
/// says it again every 3 seconds.
const TYPES_FOR: u64 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Who {
    /// This side of the counter: for an owner device, any owner device.
    Me,
    Them,
    Note(Note),
}

/// Something that happened in the chat, for the window to put in words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Note {
    /// A message ran out on the server before this browser fetched it.
    Expired,
    /// A message did not open.
    Unreadable,
    /// The server no longer has the earlier chat, so a new one started.
    NewChat,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mark {
    /// Not yet confirmed by the server.
    Waiting,
    /// The server says it is stored.
    Sent,
    /// The server will not take it.
    Refused,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    pub id: MsgId,
    pub who: Who,
    pub text: String,
    pub at_unix: u64,
    pub mark: Mark,
}

impl Line {
    pub(crate) fn note(n: Note, at_unix: u64) -> Line {
        Line {
            id: MsgId::random(),
            who: Who::Note(n),
            text: String::new(),
            at_unix,
            mark: Mark::Sent,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Queued {
    pub id: MsgId,
    #[serde(with = "serde_bytes")]
    body: Vec<u8>,
    /// Locked for the room's keys at this epoch.
    sealed: Option<(u64, serde_bytes::ByteBuf)>,
}

impl Queued {
    pub fn new(id: MsgId, m: &AppMsg) -> Queued {
        Queued {
            id,
            body: m.encode(),
            sealed: None,
        }
    }
}

/// The page of the website the customer writes from, as a message only the
/// owner's devices can open.
pub(crate) fn page_message(page: &str) -> AppMsg {
    AppMsg::Extension(Extension {
        namespace: NAMESPACE.into(),
        kind: PAGE.into(),
        version: 1,
        body: clean_summary(page).into_bytes(),
        summary: None,
    })
}

/// A person's text made ready to send, or nothing when it is empty or too
/// long.
pub(crate) fn ready(text: &str) -> Option<String> {
    let t = clean_text(text).trim().to_string();
    (!t.is_empty() && t.chars().count() <= MAX_CHARS).then_some(t)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Doing {
    Fetch,
    Send(MsgId),
    Change,
    Packages,
    Seen,
}

/// Why a chat stopped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stop {
    /// Something broke the room's rules, so nothing more is sent here.
    Unsafe(String),
    /// The server no longer has what this browser needs to go on.
    Gone,
    Closed,
}

pub struct Chat {
    pub(crate) id: RoomId,
    pub(crate) number: u32,
    pub(crate) opened_unix: u64,
    pub(crate) room: Room,
    /// Everything up to this position has been read.
    pub(crate) seen: u64,
    acked: u64,
    pub(crate) lines: Vec<Line>,
    pub(crate) queue: Vec<Queued>,
    pending: Option<(MsgId, Change)>,
    pub(crate) page: Option<String>,
    pub(crate) stop: Option<Stop>,
    pub(crate) dirty: bool,
    // For this connection only.
    busy: Option<Doing>,
    caught_up: bool,
    /// The chat is over on the server, and ends here once it is read.
    closing: bool,
    /// The last position the server has spoken of.
    told: u64,
    /// The list number for which this chat already tried to add devices.
    tried: u64,
    /// When to try again for a device that had left no packages yet.
    again: Option<u64>,
    /// How many devices the last request for packages named.
    asked: usize,
    packs: Vec<(Key, Vec<u8>)>,
    hold_until: u64,
    /// When the other side stops counting as typing.
    types_until: u64,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SavedChat {
    id: RoomId,
    number: u32,
    opened_unix: u64,
    #[serde(with = "serde_bytes")]
    room: Vec<u8>,
    seen: u64,
    lines: Vec<Line>,
    queue: Vec<Queued>,
    pending: Option<(MsgId, Change)>,
    page: Option<String>,
    stop: Option<Stop>,
}

impl Chat {
    pub(crate) fn new(room: Room, number: u32, opened_unix: u64, seen: u64) -> Chat {
        Chat {
            id: room.id(),
            number,
            opened_unix,
            room,
            seen,
            acked: seen,
            lines: Vec::new(),
            queue: Vec::new(),
            pending: None,
            page: None,
            stop: None,
            dirty: true,
            busy: None,
            caught_up: false,
            closing: false,
            told: seen,
            tried: 0,
            again: None,
            asked: 0,
            packs: Vec::new(),
            hold_until: 0,
            types_until: 0,
        }
    }

    pub(crate) fn save(&self) -> SavedChat {
        SavedChat {
            id: self.id,
            number: self.number,
            opened_unix: self.opened_unix,
            room: self.room.save(),
            seen: self.seen,
            lines: self.lines.clone(),
            queue: self.queue.clone(),
            pending: self.pending.clone(),
            page: self.page.clone(),
            stop: self.stop.clone(),
        }
    }

    pub(crate) fn load(s: SavedChat, site: &Key) -> Result<Chat, RoomError> {
        let mut c = Chat::new(Room::load(&s.room, site)?, s.number, s.opened_unix, s.seen);
        c.lines = s.lines;
        c.queue = s.queue;
        c.pending = s.pending;
        c.page = s.page;
        c.stop = s.stop;
        c.dirty = false;
        Ok(c)
    }

    /// The connection ended: what was asked may or may not have happened,
    /// so the next one starts by catching up.
    pub(crate) fn offline(&mut self) {
        self.busy = None;
        self.caught_up = false;
        self.acked = 0;
        self.packs.clear();
        self.hold_until = 0;
        self.tried = 0;
        self.again = None;
        self.types_until = 0;
    }

    /// Adds a text to send. The caller has cleaned it with [`ready`].
    pub(crate) fn say(&mut self, text: String, now: u64) {
        let id = MsgId::random();
        self.queue
            .push(Queued::new(id, &AppMsg::Text { body: text.clone() }));
        self.lines.push(Line {
            id,
            who: Who::Me,
            text,
            at_unix: now,
            mark: Mark::Waiting,
        });
        self.dirty = true;
    }

    /// The first messages of a new room, locked and kept in the queue
    /// until the server has them.
    pub(crate) fn seal_all(&mut self, me: &KeyPair) -> Result<Vec<Locked>, RoomError> {
        let mut out = Vec::new();
        for i in 0..self.queue.len() {
            let mls = self.seal(me, i)?;
            out.push(Locked {
                id: self.queue[i].id,
                mls,
            });
        }
        Ok(out)
    }

    fn seal(&mut self, me: &KeyPair, i: usize) -> Result<Vec<u8>, RoomError> {
        let epoch = self.room.epoch();
        if let Some((e, b)) = &self.queue[i].sealed {
            if *e == epoch {
                return Ok(b.to_vec());
            }
        }
        let m = AppMsg::decode(&self.queue[i].body).ok_or(RoomError::NotAllowed)?;
        let b = self.room.seal(me, &m)?;
        self.queue[i].sealed = Some((epoch, b.clone().into()));
        self.dirty = true;
        Ok(b)
    }

    /// The server stored the room with `first` in its first `n` positions.
    /// Anything written since stays in the queue.
    pub(crate) fn opened(&mut self, first: &[Locked], n: u64, at: u64) {
        for m in first {
            self.stored(m.id, at);
        }
        self.seen = n;
        self.told = self.told.max(n);
        self.caught_up = self.seen >= self.told;
        self.dirty = true;
    }

    fn stored(&mut self, id: MsgId, at: u64) {
        self.queue.retain(|q| q.id != id);
        if let Some(l) = self.lines.iter_mut().find(|l| l.id == id) {
            l.mark = Mark::Sent;
            l.at_unix = at;
        }
        self.dirty = true;
    }

    fn halt(&mut self, s: Stop) {
        if self.stop.is_none() {
            self.stop = Some(s);
            self.dirty = true;
        }
        self.busy = None;
    }

    /// The chat is over. What was written before that is read first, or an
    /// answer sent just before the end would never be seen.
    pub(crate) fn close(&mut self) {
        self.closing = true;
    }

    /// Takes out what the server never got, to send it in another chat.
    pub(crate) fn unsent(&mut self) -> Vec<(Line, Queued)> {
        self.queue.clear();
        self.dirty = true;
        let waits = |l: &mut Line| l.mark == Mark::Waiting;
        let lines = self.lines.extract_if(.., waits);
        lines
            .map(|l| {
                let body = l.text.clone();
                let q = Queued::new(l.id, &AppMsg::Text { body });
                (l, q)
            })
            .collect()
    }

    /// Nothing more can be sent here.
    pub(crate) fn closed(&mut self, now: u64) {
        if self.stop.is_none() {
            self.lines.push(Line::note(Note::Closed, now));
        }
        self.halt(Stop::Closed);
    }

    /// The next thing to ask the server for this chat, if anything.
    pub(crate) fn next(&mut self, me: &KeyPair, newest: &Newest, now: u64) -> Option<(Doing, Ask)> {
        if self.busy.is_some() || self.stop.is_some() || now < self.hold_until {
            return None;
        }
        if self.closing && self.caught_up {
            self.closed(now);
            return None;
        }
        let (doing, ask) = self.work(me, newest, now)?;
        self.busy = Some(doing);
        Some((doing, ask))
    }

    fn work(&mut self, me: &KeyPair, newest: &Newest, now: u64) -> Option<(Doing, Ask)> {
        let room = self.id;
        if !self.caught_up {
            return Some((
                Doing::Fetch,
                Ask::Fetch {
                    room,
                    after: self.seen,
                },
            ));
        }
        if let Some((id, change)) = self.pending.clone() {
            return Some((Doing::Change, Ask::Change { room, id, change }));
        }
        if newest.fresh(now) {
            let (signed, list) = (newest.signed()?.clone(), newest.list()?.clone());
            let gone = self.room.has_removed(&list);
            let missing = self.room.missing(&list);
            let due = self.tried < list.number
                || !self.packs.is_empty()
                || self.again.is_some_and(|t| now >= t);
            let add = !missing.is_empty() && !self.queue.is_empty() && due;
            if add && self.packs.is_empty() {
                self.asked = missing.len();
                return Some((Doing::Packages, Ask::TakePackages { only: missing }));
            }
            if gone || add {
                self.tried = list.number;
                let packs = std::mem::take(&mut self.packs);
                let made = self
                    .room
                    .change(me, &signed, &packs)
                    // A bad package leaves its device out, never the rest.
                    .or_else(|_| self.room.change(me, &signed, &[]));
                match made {
                    Ok(change) => {
                        let id = MsgId::random();
                        self.pending = Some((id, change.clone()));
                        self.dirty = true;
                        return Some((Doing::Change, Ask::Change { room, id, change }));
                    }
                    Err(e) => {
                        self.halt(Stop::Unsafe(e.to_string()));
                        return None;
                    }
                }
            }
            if let Some(id) = self.queue.first().map(|q| q.id) {
                match self.seal(me, 0) {
                    Ok(mls) => {
                        let message = Locked { id, mls };
                        return Some((Doing::Send(id), Ask::Send { room, message }));
                    }
                    Err(e) => {
                        self.halt(Stop::Unsafe(e.to_string()));
                        return None;
                    }
                }
            }
        }
        if self.seen > self.acked {
            self.acked = self.seen;
            return Some((
                Doing::Seen,
                Ask::Seen {
                    room,
                    seq: self.seen,
                },
            ));
        }
        None
    }

    /// Takes the server's answer to what [`Chat::next`] asked.
    pub(crate) fn answered(
        &mut self,
        me: &Key,
        doing: Doing,
        answer: Result<Reply, Refusal>,
        now: u64,
    ) {
        self.busy = None;
        match (doing, answer) {
            (Doing::Send(id), Ok(Reply::Stored { seq, at_unix })) => {
                self.stored(id, at_unix);
                self.at(seq);
            }
            (Doing::Change, Ok(Reply::Stored { seq, .. })) => {
                // Anything stored before the change has to be read with the
                // keys the change replaces, so with a gap this waits to
                // meet its own change in order.
                if seq == self.seen + 1 {
                    self.confirm();
                }
                self.at(seq);
            }
            (Doing::Fetch, Ok(Reply::Entries { entries, more })) => {
                for e in entries {
                    self.entry(me, e);
                }
                self.caught_up = !more && self.seen >= self.told;
            }
            // `Packages` went through the engine, which checks the list.
            (Doing::Packages | Doing::Seen, Ok(_)) => {}
            (_, Err(Refusal::Behind)) => {
                if doing == Doing::Change {
                    self.drop_pending();
                }
                self.caught_up = false;
            }
            (_, Err(Refusal::Closed)) => self.closed(now),
            (_, Err(Refusal::Gone)) => self.halt(Stop::Gone),
            (_, Err(Refusal::TooMany { retry_secs })) => {
                self.hold_until = now + u64::from(retry_secs.clamp(1, 600));
            }
            (Doing::Send(id), Err(Refusal::TooLarge | Refusal::NotAllowed(_))) => {
                self.queue.retain(|q| q.id != id);
                if let Some(l) = self.lines.iter_mut().find(|l| l.id == id) {
                    l.mark = Mark::Refused;
                }
                self.dirty = true;
            }
            (Doing::Change, Err(Refusal::NotAllowed(_) | Refusal::TooLarge)) => {
                self.drop_pending();
                self.hold_until = now + 30;
            }
            (_, Ok(_) | Err(_)) => self.hold_until = now + 5,
        }
    }

    pub(crate) fn packages(&mut self, packs: Vec<(Key, Vec<u8>)>, list_number: u64, now: u64) {
        // A device let in a moment ago may have left none yet. The message
        // goes out without it, and one written later tries it again.
        self.again = (packs.len() < self.asked).then_some(now + TRY_AGAIN);
        if packs.is_empty() {
            self.tried = list_number;
        }
        self.packs = packs;
    }

    fn at(&mut self, seq: u64) {
        self.told = self.told.max(seq);
        if seq == self.seen + 1 {
            self.seen = seq;
            self.acked = self.acked.max(seq);
        } else if seq > self.seen {
            self.caught_up = false;
        }
        self.dirty = true;
    }

    fn confirm(&mut self) {
        if self.pending.take().is_some() {
            self.dirty = true;
            if let Err(e) = self.room.confirm_change() {
                self.halt(Stop::Unsafe(e.to_string()));
            }
        }
    }

    fn drop_pending(&mut self) {
        if self.pending.take().is_some() {
            self.dirty = true;
            if let Err(e) = self.room.drop_change() {
                self.halt(Stop::Unsafe(e.to_string()));
            }
        }
    }

    /// Takes one entry, in order. A repeat does nothing; one that skips
    /// ahead makes the chat catch up first.
    pub(crate) fn entry(&mut self, me: &Key, e: Entry) {
        self.told = self.told.max(e.seq);
        if self.stop.is_some() || e.seq <= self.seen {
            return;
        }
        if e.seq != self.seen + 1 {
            self.caught_up = false;
            return;
        }
        self.dirty = true;
        let mine = self.queue.iter().any(|q| q.id == e.id)
            || self.lines.iter().any(|l| l.id == e.id && l.who == Who::Me);
        if self.pending.as_ref().is_some_and(|(id, _)| *id == e.id) {
            self.confirm();
        } else if mine && e.from == *me {
            self.stored(e.id, e.at_unix);
        } else if e.mls.is_empty() {
            if e.change {
                return self.halt(Stop::Gone);
            }
            self.lines.push(Line::note(Note::Expired, e.at_unix));
        } else {
            if e.change {
                self.drop_pending();
            }
            match self.room.open(&e.mls) {
                Ok(Opened::Changed) if e.change => {}
                Ok(Opened::Message { from, msg }) if !e.change => self.heard(&e, me, from, msg),
                Err(_) if !e.change => {
                    self.lines.push(Line::note(Note::Unreadable, e.at_unix));
                }
                Ok(_) => {
                    return self.halt(Stop::Unsafe(
                        "the server mislabelled a change to the room".into(),
                    ))
                }
                Err(why) => return self.halt(Stop::Unsafe(why.to_string())),
            }
        }
        self.seen = e.seq;
    }

    fn heard(&mut self, e: &Entry, me: &Key, from: Key, msg: AppMsg) {
        let customer = self.room.facts().map(|f| f.customer).ok();
        match msg {
            AppMsg::Text { body } => {
                let same_side = (Some(from) == customer) == (Some(*me) == customer);
                if !same_side {
                    self.types_until = 0;
                }
                self.lines.push(Line {
                    id: e.id,
                    who: if same_side { Who::Me } else { Who::Them },
                    text: clean_text(&body),
                    at_unix: e.at_unix,
                    mark: Mark::Sent,
                });
            }
            AppMsg::Extension(x)
                if x.namespace == NAMESPACE && x.kind == PAGE && Some(from) == customer =>
            {
                self.page = String::from_utf8(x.body).ok().map(|p| clean_summary(&p));
            }
            _ => {}
        }
    }

    /// When the other side's unanswered message arrived: the earliest one
    /// after this side last wrote.
    pub fn waiting_since(&self) -> Option<u64> {
        if self.stop.is_some() {
            return None;
        }
        let last_mine = self.lines.iter().rposition(|l| l.who == Who::Me);
        self.lines[last_mine.map_or(0, |i| i + 1)..]
            .iter()
            .find(|l| l.who == Who::Them)
            .map(|l| l.at_unix)
    }

    pub fn id(&self) -> RoomId {
        self.id
    }

    pub fn number(&self) -> u32 {
        self.number
    }

    /// The page the customer wrote from.
    pub fn page(&self) -> Option<&str> {
        self.page.as_deref()
    }

    pub fn last_unix(&self) -> u64 {
        self.lines.last().map_or(self.opened_unix, |l| l.at_unix)
    }

    /// Whether this side has written.
    pub fn has_reply(&self) -> bool {
        self.lines.iter().any(|l| l.who == Who::Me)
    }

    pub fn post_quantum(&self) -> bool {
        self.room.post_quantum()
    }

    /// The server says the other side types, or stopped.
    pub(crate) fn types(&mut self, on: bool, now: u64) {
        self.types_until = if on { now + TYPES_FOR } else { 0 };
    }

    /// Whether the other side is typing.
    pub fn typing(&self, now: u64) -> bool {
        self.stop.is_none() && now < self.types_until
    }

    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    pub fn stop(&self) -> Option<&Stop> {
        self.stop.as_ref()
    }

    #[cfg(feature = "test-hooks")]
    pub fn room_mut(&mut self) -> &mut Room {
        &mut self.room
    }
}
