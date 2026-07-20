//! Fixture builders shared by the core's unit tests. Compiled only under
//! `cfg(test)`, so none of this ships.
//!
//! Every test starts from one of these and perturbs a single field, which
//! keeps each test's subject visible in its first two lines.

use crate::state::{DiskStatus, Facts, SessionId};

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
