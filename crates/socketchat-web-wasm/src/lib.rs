//! What a page's script calls. All the thinking is in `socketchat-web`;
//! this turns it into numbers, strings and bytes.
#![cfg(target_arch = "wasm32")]

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::Serialize;
use socketchat_web::chat::{Chat, Line, Mark, Who};
use socketchat_web::session::Out;
use socketchat_web::Key;
use wasm_bindgen::prelude::*;

#[cfg(feature = "customer")]
mod customer;
#[cfg(feature = "inbox")]
mod inbox;

/// What to save, all in one go, and then what to send.
#[wasm_bindgen]
pub struct Work(Out);

#[wasm_bindgen]
impl Work {
    #[wasm_bindgen(getter)]
    pub fn writes(&self) -> usize {
        self.0.writes.len()
    }
    pub fn name(&self, i: usize) -> String {
        self.0.writes[i].0.clone()
    }
    /// A record's bytes, or nothing when it is to be deleted.
    pub fn value(&self, i: usize) -> Option<Vec<u8>> {
        self.0.writes[i].1.clone()
    }
    #[wasm_bindgen(getter)]
    pub fn frames(&self) -> usize {
        self.0.frames.len()
    }
    pub fn frame(&self, i: usize) -> Vec<u8> {
        self.0.frames[i].clone()
    }
}

fn b64(k: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(k)
}

fn key(s: &str) -> Option<Key> {
    Some(Key(URL_SAFE_NO_PAD.decode(s).ok()?.try_into().ok()?))
}

fn json(v: &impl Serialize) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

#[derive(Serialize)]
struct LineView<'a> {
    id: String,
    who: &'static str,
    text: &'a str,
    at: u64,
    mark: &'static str,
}

fn line(l: &Line) -> LineView<'_> {
    use socketchat_web::chat::Note;
    LineView {
        id: b64(&l.id.0),
        who: match l.who {
            Who::Me => "me",
            Who::Them => "them",
            Who::Note(Note::Expired) => "expired",
            Who::Note(Note::Unreadable) => "unreadable",
            Who::Note(Note::NewChat) => "new_chat",
            Who::Note(Note::Closed) => "closed",
        },
        text: &l.text,
        at: l.at_unix,
        mark: match l.mark {
            Mark::Waiting => "waiting",
            Mark::Sent => "sent",
            Mark::Refused => "refused",
        },
    }
}

fn stop(c: &Chat) -> &'static str {
    use socketchat_web::chat::Stop;
    match c.stop() {
        None => "",
        Some(Stop::Closed) => "closed",
        Some(Stop::Gone) => "gone",
        Some(Stop::Unsafe(_)) => "unsafe",
    }
}
