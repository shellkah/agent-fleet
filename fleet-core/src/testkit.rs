//! Fixture builders shared by the core's unit tests. Compiled only under
//! `cfg(test)`, so none of this ships.
//!
//! Every test starts from one of these and perturbs a single field, which
//! keeps each test's subject visible in its first two lines.

use crate::state::{DiskStatus, Facts, Millis, SessionId, SessionState, Thresholds, Tracked};

/// A live session, busy, recently active, not waiting on anyone, tab not
/// focused. The unremarkable case — and the exact baseline the rule-3 tests
/// (Task 6) and rule-4 tests (Task 6b) perturb, so `disk_status: Busy` with
/// `waiting_for: None` is load-bearing here rather than incidental.
pub fn facts() -> Facts {
    Facts {
        pid: 131_419,
        session_id: SessionId::new("e5cc6d48-a8c9-4b17-b619-ef3065154ec3"),
        cwd: "/home/fxxx/projects/claude-overlay".to_string(),
        name: "claude-overlay-4f".to_string(),
        disk_status: DiskStatus::Busy,
        waiting_for: None,
        status_updated_at: 1_000,
        session_file_present: true,
        process_live: true,
        last_activity_at: 1_000,
        step: "Exploring project context".to_string(),
        tab_focused: false,
    }
}

/// The design's §9 defaults: stall 3m, escalate 30s, re-notify 5m.
pub fn th() -> Thresholds {
    Thresholds::default()
}

/// A session sitting in `state` since `entered_at`, at generation
/// `generation`, unacknowledged and not yet notified.
///
/// The parameter is `generation` rather than the obvious `gen` because `gen`
/// is a **reserved keyword** in Rust 2024 and will not parse as an
/// identifier. Every call site passes it positionally, so the name is
/// invisible from the tests.
pub fn tracked(state: SessionState, generation: u64, entered_at: Millis) -> Tracked {
    Tracked {
        state,
        attention_gen: generation,
        acked_gen: None,
        entered_at,
        notified_at: None,
        renotified: false,
        started_at: 0,
    }
}
