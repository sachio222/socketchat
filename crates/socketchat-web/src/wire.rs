//! What travels between a browser and the site server, one postcard value
//! per WebSocket message. Locked messages and key packages ride inside as
//! opaque bytes.

use serde::{Deserialize, Serialize};
use socketchat_core::keys::{verify, Key, KeyPair, Sig};

use crate::list::SignedList;
use crate::room::{Change, Opening};
use crate::RoomId;

/// The number in the loader's address, `/chat/1.js`, and in the first
/// message of every connection.
pub const WEB_PROTOCOL: u16 = 2;

/// A browser signing in to a site server: the message is
/// `challenge || site || key`.
pub const CTX_SIGN_IN: &[u8] = b"socketchat/v1/web-sign-in";

/// Largest message a customer or device may send. A room with eight
/// devices opens in well under half of it.
pub const MAX_ASK: usize = 128 * 1024;

/// Largest locked message.
pub const MAX_LOCKED: usize = 24 * 1024;

/// Chosen by the sender, so the same message sent twice is stored once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MsgId(pub [u8; 16]);

impl MsgId {
    pub fn random() -> MsgId {
        let mut b = [0u8; 16];
        rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut b);
        MsgId(b)
    }
}

pub fn sign_in(key: &KeyPair, site: &Key, challenge: &[u8; 32]) -> Sig {
    key.sign(CTX_SIGN_IN, &sign_in_msg(challenge, site, &key.public()))
}

pub fn sign_in_ok(key: &Key, site: &Key, challenge: &[u8; 32], sig: &Sig) -> bool {
    verify(key, CTX_SIGN_IN, &sign_in_msg(challenge, site, key), sig)
}

fn sign_in_msg(challenge: &[u8; 32], site: &Key, key: &Key) -> Vec<u8> {
    [challenge.as_slice(), &site.0, &key.0].concat()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Locked {
    pub id: MsgId,
    #[serde(with = "serde_bytes")]
    pub mls: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pack {
    pub device: Key,
    #[serde(with = "serde_bytes")]
    pub bytes: Vec<u8>,
}

/// Key packages a device leaves on the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Packs {
    /// Each opens one room.
    pub single: Vec<serde_bytes::ByteBuf>,
    /// Used again and again once the single ones run out.
    pub reusable: Option<serde_bytes::ByteBuf>,
}

/// A new device asking to be let in, with what an owner device needs to
/// check that it held the inbox link.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkUse {
    pub link: [u8; 16],
    pub device: Key,
    #[serde(with = "serde_bytes")]
    pub package: Vec<u8>,
    pub sig: Sig,
}

/// An owner device's yes: the new list, and the site key locked for the new
/// device in a room of their own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Admission {
    pub list: SignedList,
    #[serde(with = "serde_bytes")]
    pub welcome: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub secret: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ask {
    /// Prove this browser holds `key`, for this connection.
    SignIn {
        key: Key,
        sig: Sig,
    },
    /// Make the site. `code` is the one-time setup code the server printed.
    MakeSite {
        code: [u8; 16],
        list: SignedList,
        packs: Packs,
    },
    /// A new phone or computer uses an inbox link.
    UseLink(LinkUse),

    /// The newest list, and one key package for each device in `only`, or
    /// for every device on the list when it is empty.
    TakePackages {
        only: Vec<Key>,
    },
    /// A customer opens a room and leaves its first messages.
    OpenRoom {
        opening: Opening,
        first: Vec<Locked>,
    },

    Send {
        room: RoomId,
        message: Locked,
    },
    Change {
        room: RoomId,
        id: MsgId,
        change: Change,
    },
    /// Entries after position `after`.
    Fetch {
        room: RoomId,
        after: u64,
    },
    /// This member has everything up to `seq`, and has saved it.
    Seen {
        room: RoomId,
        seq: u64,
    },

    /// The rooms this device is in.
    Rooms,
    PutList(SignedList),
    PutPackages(Packs),
    MakeLink {
        link: [u8; 16],
        key: Key,
        expires_unix: u64,
    },
    /// Let the device waiting on `link` in, or turn it away.
    AnswerLink {
        link: [u8; 16],
        admit: Option<Box<Admission>>,
    },
    /// Another website asked to use the line.
    AnswerHost {
        host: String,
        allow: bool,
    },
    /// From an owner device, or from the customer whose room it is.
    CloseRoom(RoomId),
    /// Where this device wants to hear that a customer wrote, at the push
    /// company of its browser. `None` turns that off.
    Alert(Option<String>),
    /// The chat on this device's screen. One nobody looks at may alert.
    Viewing(Option<RoomId>),
    /// Someone types in this chat, or stopped. Never stored, and never the
    /// words. Said again every few seconds while it goes on.
    Typing {
        room: RoomId,
        on: bool,
    },
}

/// Why the server said no.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum Refusal {
    #[error("this line belongs to another website")]
    WrongSite,
    #[error("no website on this server has that key")]
    NoSite,
    #[error("this browser runs an old version of the chat")]
    OldVersion,
    #[error("this device is not on the owner's list")]
    NotListed,
    #[error("a signature did not match")]
    BadSignature,
    #[error("another device changed the list first")]
    OldNumber,
    #[error("the device list has run out")]
    ListExpired,
    #[error("the inbox link was already used")]
    LinkUsed,
    #[error("the inbox link has run out")]
    LinkExpired,
    #[error("no such inbox link")]
    NoLink,
    /// The room's keys or members moved on: catch up, then send again.
    #[error("the room has changed since")]
    Behind,
    #[error("the room or the messages asked for are no longer here")]
    Gone,
    #[error("the owner closed this chat")]
    Closed,
    #[error("that is larger than this server takes")]
    TooLarge,
    #[error("too many requests")]
    TooMany { retry_secs: u32 },
    #[error("sign in first")]
    SignInFirst,
    #[error("not allowed: {0}")]
    NotAllowed(String),
    #[error("the server could not save that")]
    Trouble,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Position in the room. Every member applies entries in this order.
    pub seq: u64,
    pub id: MsgId,
    pub from: Key,
    pub at_unix: u64,
    /// Whether this changes the room's members or keys.
    pub change: bool,
    /// Empty once the message has expired.
    #[serde(with = "serde_bytes")]
    pub mls: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomInfo {
    pub id: RoomId,
    /// Counts this site's customers from 1.
    pub number: u32,
    pub opened_unix: u64,
    pub closed: bool,
    /// Position after which this member reads.
    pub from_seq: u64,
    /// For a device that has not joined yet.
    pub welcome: Option<serde_bytes::ByteBuf>,
}

/// What the owner's inbox shows about the line.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteInfo {
    pub homes: Vec<String>,
    /// Other websites that loaded the line and were refused.
    pub asking: Vec<String>,
    /// Single-use packages this device has left.
    pub packages: u32,
    /// Links waiting for an answer.
    pub waiting: Vec<LinkUse>,
    /// The key a browser needs before it takes alerts from this server.
    /// Empty when the server sends none.
    #[serde(with = "serde_bytes")]
    pub alert_key: Vec<u8>,
    /// Whether the server holds an address for this device.
    pub alerts: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    /// A key the server has not met.
    New,
    Customer(RoomInfo),
    Device(Box<SiteInfo>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reply {
    Done,
    SignedIn {
        list: SignedList,
        role: Role,
        /// The site key for a device just let in, until it leaves packages.
        admission: Option<Box<Admission>>,
    },
    Packages {
        list: SignedList,
        packs: Vec<Pack>,
    },
    /// Stored at this position. Sending the same id again gives the same
    /// answer and stores nothing.
    Stored {
        seq: u64,
        at_unix: u64,
    },
    Entries {
        entries: Vec<Entry>,
        more: bool,
    },
    Rooms(Vec<RoomInfo>),
    Packed {
        single: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Push {
    Entry {
        room: RoomId,
        entry: Entry,
    },
    Room(RoomInfo),
    Closed(RoomId),
    List(SignedList),
    Site(Box<SiteInfo>),
    Admitted(Box<Admission>),
    TurnedAway,
    /// The other side types in this chat, or stopped.
    Typing {
        room: RoomId,
        on: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToServer {
    pub id: u32,
    pub ask: Ask,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToBrowser {
    /// First on every connection the server will serve.
    Hello {
        version: u16,
        challenge: [u8; 32],
    },
    /// First on one it will not. The server then closes it.
    No(Refusal),
    Answer {
        id: u32,
        answer: Result<Reply, Refusal>,
    },
    Push(Push),
}

pub fn encode<T: Serialize>(m: &T) -> Vec<u8> {
    postcard::to_stdvec(m).expect("wire messages always encode")
}

/// Reads a whole message; bytes left over make it unreadable.
pub fn decode<'a, T: Deserialize<'a>>(b: &'a [u8]) -> Option<T> {
    match postcard::take_from_bytes(b) {
        Ok((m, [])) => Some(m),
        _ => None,
    }
}
