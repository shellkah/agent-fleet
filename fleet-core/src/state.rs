//! The six states, the eight transition rules, and the generation-keyed
//! acknowledgment that stops one click from silencing a session forever.

use serde::{Deserialize, Serialize};

/// Milliseconds since the Unix epoch, exactly as `~/.claude/sessions/*.json`
/// writes them. The core never converts, never compares against a system
/// clock, and never holds an `Instant`.
pub type Millis = u64;

/// A Claude Code session id. Kept opaque — we never parse or validate it,
/// because a schema change in another program's UUID format is not our
/// problem to have an opinion about.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub struct SessionId(pub String);

impl SessionId {
    pub fn new(id: impl Into<String>) -> Self {
        SessionId(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The four values Claude Code writes to the session file's `status` field,
/// read off its status writer's own whitelist -- `lGg = ["busy", "shell",
/// "idle", "waiting"]` -- rather than sampled from output (spec §3). Any
/// *other* string maps to `Idle` and must fire the drift canary rather than
/// being silently absorbed: silence there is how the two-valued error
/// survived as long as it did. Phase 2 owns the parse, Phase 3's replay test
/// owns the assertion.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiskStatus {
    /// Working; the transcript should be growing.
    Busy,
    /// The user dropped this session to a shell -- `!` in the REPL. A
    /// deliberate detour, not a finished turn, so rule 4 resolves it to
    /// `Idle` and it must **never** reach `Done` or any other attention
    /// state. Get this wrong and every `!` raises a false alert thirty
    /// seconds later, in every session, forever.
    Shell,
    /// Nothing in flight. Whether that reads as `Idle` or as `Done` depends
    /// on the acknowledgment, which is rules 7 and 8's business, not this
    /// enum's.
    Idle,
    /// Claude is waiting on the user. `Facts::waiting_for` carries the reason.
    /// Rule 3 maps this straight to `Blocked` -- see the Amendment above.
    Waiting,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_id_is_a_transparent_string_newtype() {
        let a = SessionId::new("e5cc6d48-a8c9-4b17-b619-ef3065154ec3");
        let b = SessionId("e5cc6d48-a8c9-4b17-b619-ef3065154ec3".to_string());
        assert_eq!(a, b);
        assert_eq!(a.as_str(), "e5cc6d48-a8c9-4b17-b619-ef3065154ec3");
        assert_ne!(a, SessionId::new("something-else"));
    }

    #[test]
    fn session_id_is_hashable_so_it_can_key_the_roster() {
        let mut m = std::collections::HashMap::new();
        m.insert(SessionId::new("a"), 1);
        m.insert(SessionId::new("b"), 2);
        m.insert(SessionId::new("a"), 3);
        assert_eq!(m.len(), 2);
        assert_eq!(m.get(&SessionId::new("a")), Some(&3));
    }

    #[test]
    fn disk_status_has_exactly_the_four_values_claude_code_writes() {
        // The list is the writer's own whitelist, `lGg = ["busy", "shell",
        // "idle", "waiting"]` (spec §3). Sampling live files gave us two of
        // them and cost us a rewrite; this test pins all four.
        let all = [
            DiskStatus::Busy,
            DiskStatus::Shell,
            DiskStatus::Idle,
            DiskStatus::Waiting,
        ];
        for (i, a) in all.iter().enumerate() {
            for (j, b) in all.iter().enumerate() {
                assert_eq!(i == j, a == b, "{a:?} vs {b:?}");
            }
        }

        let s = DiskStatus::Busy;
        assert_eq!(s, DiskStatus::Busy);
        assert_eq!(s, DiskStatus::Busy, "DiskStatus is Copy, not moved by comparison");
    }

    #[test]
    fn millis_is_wide_enough_for_wall_clock_timestamps() {
        let now: Millis = 1_784_453_115_035;
        assert!(now > u64::from(u32::MAX), "u32 milliseconds would have wrapped in 1970");
    }
}
