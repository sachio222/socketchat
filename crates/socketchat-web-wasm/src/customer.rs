use serde::Serialize;
use socketchat_web::customer::{Customer, Phase};
use wasm_bindgen::prelude::*;

use crate::{json, key, line, stop, LineView, Work};

#[wasm_bindgen]
pub struct Window(Customer);

#[derive(Serialize)]
struct View<'a> {
    phase: &'static str,
    wait: u32,
    post_quantum: bool,
    typing: bool,
    stop: &'static str,
    /// When this browser forgets the chat. 0 without one.
    erases: u64,
    lines: Vec<LineView<'a>>,
}

#[wasm_bindgen]
impl Window {
    /// Goes on from `record`, or starts new. Nothing when the line's key
    /// does not read. A finished chat stays for `keep` seconds, and one
    /// whose time has come is gone before anything shows.
    pub fn open(
        site: &str,
        page: &str,
        record: Option<Vec<u8>>,
        keep: u32,
        now: u32,
    ) -> Option<Window> {
        let site = key(site)?;
        let mut c = record
            .and_then(|r| Customer::restore(site, page, &r))
            .unwrap_or_else(|| Customer::new(site, page));
        c.keep(keep.into());
        c.expire(now.into());
        Some(Window(c))
    }
    pub fn receive(&mut self, b: &[u8], now: u32) -> bool {
        self.0.receive(b, now.into())
    }
    pub fn say(&mut self, text: &str, now: u32) -> bool {
        self.0.say(text, now.into())
    }
    pub fn typing(&mut self, on: bool) {
        self.0.tell_typing(on);
    }
    /// The chat is on screen.
    pub fn read(&mut self, now: u32) {
        self.0.read(now.into());
    }
    pub fn erase(&mut self) {
        self.0.erase();
    }
    pub fn tick(&mut self, now: u32) {
        self.0.tick(now.into());
    }
    pub fn disconnected(&mut self) {
        self.0.disconnected();
    }
    pub fn take(&mut self) -> Work {
        Work(self.0.take())
    }
    pub fn view(&self, now: u32) -> String {
        let (phase, wait) = match self.0.phase() {
            Phase::Connecting => ("connecting", 0),
            Phase::Ready => ("ready", 0),
            Phase::Unsafe(_) => ("unsafe", 0),
            Phase::Away => ("away", 0),
            Phase::Busy(s) => ("busy", *s),
            Phase::WrongSite => ("wrong_site", 0),
            Phase::OldVersion => ("old_version", 0),
        };
        let lines = self.0.lines();
        json(&View {
            phase,
            wait,
            post_quantum: self.0.chat().is_some_and(|c| c.post_quantum()),
            typing: self.0.typing(now.into()),
            stop: self.0.chat().map_or("", stop),
            erases: self.0.erases().unwrap_or(0),
            lines: lines.iter().map(line).collect(),
        })
    }
}
