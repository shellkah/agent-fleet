//! agent-fleet — an always-on-top panel for every live Claude Code session.
//!
//! Everything that touches the world lives in this crate; the attention model
//! itself is in the pure `fleet-core` library. Phase 1 ships configuration
//! only — readers land in Phase 2, the watch loop in Phase 3.

pub mod config;
mod proc;
mod discovery;
mod activity;
pub mod dump;
pub mod watch;
pub mod focus;
pub mod app;
pub mod record;
#[cfg(test)]
mod testutil;
#[cfg(test)]
mod test_support;
