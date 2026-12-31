//! The server between a website's chat and its owner's inbox.
//!
//! [`hub`] holds every rule and runs without a network, so tests drive it
//! directly.

pub mod alerts;
pub mod http;
pub mod hub;
pub mod limits;
pub mod serve;
mod store;
