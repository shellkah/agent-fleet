//! The agent-fleet attention model.
//!
//! Pure by construction: no filesystem, no clock, no network, ever. Every
//! function that needs the current time takes `now: Millis` as a parameter,
//! which is what lets the entire model be tested as a plain timeline.
//!
//! `serde` is the single dependency, and it is here only so the shell can
//! deserialize straight into these types — Phase 2's `SessionMeta` parses
//! `DiskStatus` and `SessionId` directly out of a session file, which is the
//! whole of serde's job here. Nothing in the core ever serializes itself.

pub mod alert;
mod roster;
pub mod state;

#[cfg(test)]
pub(crate) mod testkit;

pub use alert::{Effect, escalate};
pub use roster::{Roster, Row};
pub use state::{DiskStatus, Facts, Millis, SessionId, SessionState, Thresholds, Tracked, derive};
