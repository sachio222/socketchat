//! The part of a connection both engines share: numbering what was asked,
//! and handing the caller what to save and what to send, in that order.

use std::collections::HashMap;

use crate::wire::{encode, Ask, ToServer};

/// What the caller does next: write every record in one go, wait until they
/// are on disk, then send the frames.
#[derive(Debug, Default)]
pub struct Out {
    /// A record's name and its bytes, or `None` to delete it.
    pub writes: Vec<(String, Option<Vec<u8>>)>,
    pub frames: Vec<Vec<u8>>,
}

pub(crate) struct Session<T> {
    pub open: bool,
    next: u32,
    asked: HashMap<u32, T>,
    frames: Vec<Vec<u8>>,
}

impl<T> Default for Session<T> {
    fn default() -> Self {
        Session {
            open: false,
            next: 1,
            asked: HashMap::new(),
            frames: Vec::new(),
        }
    }
}

impl<T> Session<T> {
    pub fn ask(&mut self, what: T, ask: Ask) {
        let id = self.next;
        self.next = self.next.wrapping_add(1);
        self.asked.insert(id, what);
        self.frames.push(encode(&ToServer { id, ask }));
    }

    pub fn answered(&mut self, id: u32) -> Option<T> {
        self.asked.remove(&id)
    }

    pub fn close(&mut self) {
        self.open = false;
        self.asked.clear();
        self.frames.clear();
    }

    pub fn frames(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.frames)
    }
}
