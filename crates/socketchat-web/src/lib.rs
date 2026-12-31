//! Socketchat for websites: what a customer's browser, the owner's inbox
//! and the server between them share.
//!
//! The encryption is the app's own: OpenMLS on the suite, keys and message
//! format of `socketchat-core`. This crate adds who may be in a room that
//! an anonymous customer starts, and nothing of its own that locks or
//! unlocks a message.

pub mod chat;
pub mod customer;
pub mod device;
pub mod link;
pub mod list;
pub mod packages;
pub mod room;
pub mod session;
pub mod wire;

pub use socketchat_core::keys::{Key, KeyPair, Sig};
pub use socketchat_proto::msg::GroupId as RoomId;
