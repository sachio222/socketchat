use serde::Serialize;
use socketchat_web::chat::{Line, Who};
use socketchat_web::device::{Device, Notice, Phase};
use socketchat_web::link::InboxLink;
use socketchat_web::RoomId;
use wasm_bindgen::prelude::*;

use crate::{b64, json, key, line, stop, LineView, Work};

#[wasm_bindgen]
pub struct Inbox {
    d: Device,
    held: Vec<(String, Vec<u8>)>,
}

#[derive(Serialize)]
struct Listed {
    key: String,
    added: u64,
    me: bool,
}

#[derive(Serialize)]
struct Request {
    key: String,
    code: String,
}

#[derive(Serialize)]
struct Row<'a> {
    id: String,
    number: u32,
    page: Option<&'a str>,
    waiting: Option<u64>,
    replied: bool,
    last: u64,
    text: &'a str,
    typing: bool,
    stop: &'static str,
}

#[derive(Serialize)]
struct View<'a> {
    phase: &'static str,
    wait: u32,
    notice: Option<&'static str>,
    site: String,
    code: String,
    homes: &'a [String],
    asking: &'a [String],
    devices: Vec<Listed>,
    requests: Vec<Request>,
    chats: Vec<Row<'a>>,
    alert_key: String,
    alerts: bool,
}

#[derive(Serialize)]
struct ChatView<'a> {
    id: String,
    number: u32,
    page: Option<&'a str>,
    stop: &'static str,
    post_quantum: bool,
    lines: Vec<LineView<'a>>,
}

fn room(s: &str) -> Option<RoomId> {
    use base64::Engine as _;
    let b = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s)
        .ok()?;
    Some(RoomId(b.try_into().ok()?))
}

fn code16(s: &str) -> Option<[u8; 16]> {
    room(s).map(|r| r.0)
}

#[wasm_bindgen]
impl Inbox {
    /// A browser that makes a new site with the code from the setup link.
    pub fn make(code: &str) -> Option<Inbox> {
        Some(Inbox::with(Device::make_site(code16(code)?)))
    }
    /// A new phone or computer that opened an inbox link.
    pub fn link(fragment: &str, now: u32) -> Option<Inbox> {
        let l = InboxLink::parse(fragment)?;
        Some(Inbox::with(Device::from_link(l, now.into())?))
    }
    /// A browser that has records: `load` them all, then `ready`.
    pub fn saved() -> Inbox {
        Inbox::with(Device::make_site([0; 16]))
    }
    fn with(d: Device) -> Inbox {
        Inbox {
            d,
            held: Vec::new(),
        }
    }
    pub fn load(&mut self, name: String, value: Vec<u8>) {
        self.held.push((name, value));
    }
    pub fn ready(&mut self) -> bool {
        let held = std::mem::take(&mut self.held);
        match Device::restore(&held) {
            Some(d) => {
                self.d = d;
                true
            }
            None => false,
        }
    }

    pub fn receive(&mut self, b: &[u8], now: u32) -> bool {
        self.d.receive(b, now.into())
    }
    pub fn tick(&mut self, now: u32) {
        self.d.tick(now.into());
    }
    pub fn disconnected(&mut self) {
        self.d.disconnected();
    }
    pub fn take(&mut self) -> Work {
        Work(self.d.take())
    }
    pub fn site(&self) -> String {
        b64(&self.d.site().0)
    }

    pub fn setup_code(&mut self, code: &str, now: u32) -> bool {
        code16(code)
            .map(|c| self.d.setup_code(c, now.into()))
            .is_some()
    }
    pub fn say(&mut self, chat: &str, text: &str, now: u32) -> bool {
        room(chat).is_some_and(|r| self.d.say(&r, text, now.into()))
    }
    pub fn typing(&mut self, chat: &str, on: bool) {
        if let Some(r) = room(chat) {
            self.d.tell_typing(&r, on);
        }
    }
    pub fn close(&mut self, chat: &str) {
        if let Some(r) = room(chat) {
            self.d.close_room(r);
        }
    }
    pub fn forget(&mut self, chat: &str) {
        if let Some(r) = room(chat) {
            self.d.forget(&r);
        }
    }
    /// Deletes chats that ended this many days ago.
    pub fn tidy(&mut self, days: u32, now: u32) {
        self.d.tidy(days.into(), now.into());
    }
    /// The secret part of a new inbox link, for after the `#`.
    pub fn new_link(&mut self, now: u32) -> Option<String> {
        self.d.make_link(now.into()).map(|l| l.fragment())
    }
    pub fn answer(&mut self, device: &str, yes: bool, now: u32) {
        if let Some(k) = key(device) {
            self.d.answer_request(&k, yes, now.into());
        }
    }
    pub fn remove(&mut self, device: &str, now: u32) {
        if let Some(k) = key(device) {
            self.d.remove(&k, now.into());
        }
    }
    pub fn answer_host(&mut self, host: &str, allow: bool) {
        self.d.answer_host(host, allow);
    }
    pub fn alert_at(&mut self, address: Option<String>) {
        self.d.alert_at(address);
    }
    pub fn viewing(&mut self, chat: Option<String>) {
        self.d.viewing(chat.as_deref().and_then(room));
    }

    pub fn view(&mut self, now: u32) -> String {
        let notice = self.d.notice().map(|n| match n {
            Notice::WrongCode => "wrong_code",
            Notice::TryAgain => "try_again",
            Notice::ListFull => "list_full",
            Notice::NotSaved => "not_saved",
        });
        let (phase, wait) = match self.d.phase() {
            Phase::Connecting => ("connecting", 0),
            Phase::Setup => ("setup", 0),
            Phase::Waiting => ("waiting", 0),
            Phase::Ready => ("ready", 0),
            Phase::Removed => ("removed", 0),
            Phase::TurnedAway => ("turned_away", 0),
            Phase::LinkUsed => ("link_used", 0),
            Phase::LinkExpired => ("link_expired", 0),
            Phase::Unsafe(_) => ("unsafe", 0),
            Phase::OldVersion => ("old_version", 0),
            Phase::Busy(s) => ("busy", *s),
        };
        let me = self.d.key();
        json(&View {
            phase,
            wait,
            notice,
            site: self.site(),
            code: self.d.code(),
            alert_key: b64(&self.d.info().alert_key),
            alerts: self.d.info().alerts,
            homes: &self.d.info().homes,
            asking: &self.d.info().asking,
            devices: self
                .d
                .devices()
                .iter()
                .map(|d| Listed {
                    key: b64(&d.key.0),
                    added: d.added_unix,
                    me: d.key == me,
                })
                .collect(),
            requests: self
                .d
                .requests(now.into())
                .into_iter()
                .map(|(k, code)| Request {
                    key: b64(&k.0),
                    code,
                })
                .collect(),
            chats: self
                .d
                .chats()
                .into_iter()
                .map(|c| Row {
                    id: b64(&c.id().0),
                    number: c.number(),
                    page: c.page(),
                    waiting: c.waiting_since(),
                    replied: c.has_reply(),
                    last: c.last_unix(),
                    text: last_text(c.lines()),
                    typing: c.typing(now.into()),
                    stop: stop(c),
                })
                .collect(),
        })
    }

    pub fn chat(&self, id: &str) -> Option<String> {
        let c = self.d.chat(&room(id)?)?;
        Some(json(&ChatView {
            id: b64(&c.id().0),
            number: c.number(),
            page: c.page(),
            stop: stop(c),
            post_quantum: c.post_quantum(),
            lines: c.lines().iter().map(line).collect(),
        }))
    }
}

fn last_text(l: &[Line]) -> &str {
    l.iter()
        .rfind(|l| matches!(l.who, Who::Me | Who::Them))
        .map_or("", |l| &l.text)
}

/// A QR code as rows of dark (1) and light (0) squares, all in one string.
/// The page draws it, so the link never goes to a drawing service.
#[wasm_bindgen]
pub fn qr(text: &str) -> Option<String> {
    let c = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::M).ok()?;
    Some(
        c.to_colors()
            .iter()
            .map(|c| if *c == qrcode::Color::Dark { '1' } else { '0' })
            .collect(),
    )
}
