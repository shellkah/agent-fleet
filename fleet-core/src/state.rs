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

/// What the panel shows. `Idle` and `Done` are deliberately distinct: a session
/// that finished three hours ago and one that finished eight seconds ago both
/// read `"idle"` on disk, and only one of them wants you. Without the split the
/// panel becomes a permanent wall of amber and stops carrying information.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SessionState {
    /// Working, transcript growing.
    Busy,
    /// Finished, and the user has seen it.
    Idle,
    /// Finished, unacknowledged. Amber.
    Done,
    /// Waiting on a permission prompt or an answer. Red.
    Blocked,
    /// Claims to be busy but has been silent past `stall_after`. Amber.
    Stalled,
    /// Process dead, or the last turn errored. Red.
    Failed,
}

impl SessionState {
    /// The four states that highlight a row and run the escalation ladder.
    pub fn needs_attention(self) -> bool {
        matches!(
            self,
            SessionState::Done
                | SessionState::Blocked
                | SessionState::Stalled
                | SessionState::Failed
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            SessionState::Busy => "Busy",
            SessionState::Idle => "Idle",
            SessionState::Done => "Done",
            SessionState::Blocked => "Blocked",
            SessionState::Stalled => "Stalled",
            SessionState::Failed => "Failed",
        }
    }
}

/// The per-tick snapshot the shell assembles and the core consumes. This is
/// the model's entire input surface — if it is not in here, `derive` cannot
/// see it.
#[derive(Clone, Debug)]
pub struct Facts {
    pub pid: u32,
    pub session_id: SessionId,
    /// A `String`, not a `PathBuf`: the core is filesystem-free by construction.
    pub cwd: String,
    pub name: String,
    pub disk_status: DiskStatus,
    /// Why Claude is waiting, straight from the session file's `waitingFor`.
    /// Meaningful only when `disk_status == DiskStatus::Waiting`, where rule 3
    /// (Task 6) uses it as the row's step text. `None` otherwise — including
    /// for a `waiting` file that omitted the field, because tolerant parsing
    /// never invents a reason it was not given.
    pub waiting_for: Option<String>,
    pub status_updated_at: Millis,
    pub session_file_present: bool,
    /// Pid alive **and** `procStart` matching `/proc/<pid>/stat` field 22.
    /// Never derived from `disk_status`, which is only ever authoritative for
    /// what Claude said, never for whether the process exists.
    pub process_live: bool,
    /// Newest mtime across the transcript and the task files.
    pub last_activity_at: Millis,
    pub step: String,
    pub tab_focused: bool,
}

/// The three configurable durations, already in milliseconds. The binary parses
/// `"30s"` once, at the config boundary; the core only ever sees numbers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Thresholds {
    /// Busy but silent for longer than this becomes `Stalled`.
    pub stall_after: Millis,
    /// An unacknowledged alert older than this raises a desktop notification.
    pub escalate_after: Millis,
    /// Still unacknowledged at this point: re-notify once, then never again.
    pub renotify_after: Millis,
}

impl Default for Thresholds {
    /// The design's §9 defaults: stall 3m, escalate 30s, re-notify 5m.
    fn default() -> Self {
        Thresholds {
            stall_after: 180_000,
            escalate_after: 30_000,
            renotify_after: 300_000,
        }
    }
}

/// What the core remembers about a session between ticks.
#[derive(Clone, Debug)]
pub struct Tracked {
    pub state: SessionState,
    /// Bumped on entering an attention state from a calm one, **and** on moving
    /// between two different attention states. Never decreases.
    pub attention_gen: u64,
    /// The generation the user acknowledged, if any.
    pub acked_gen: Option<u64>,
    /// When `state` was entered. Both escalation timers are measured from here.
    pub entered_at: Millis,
    /// When the first notification fired for the current generation.
    pub notified_at: Option<Millis>,
    /// Whether the single permitted re-notification has fired for the current
    /// generation.
    pub renotified: bool,
    /// When agent-fleet first saw this session. `Facts` carries no session start
    /// time, so this is first-observed-at, not process start.
    pub started_at: Millis,
}

impl Tracked {
    /// Acknowledged iff the recorded generation is the current one. A plain
    /// boolean here would let an ack given for a finished turn hide a
    /// permission prompt that arrived afterwards.
    pub fn acknowledged(&self) -> bool {
        self.acked_gen == Some(self.attention_gen)
    }

    /// Whether the row highlights and the escalation ladder runs.
    pub fn show_alert(&self) -> bool {
        self.state.needs_attention() && !self.acknowledged()
    }
}

/// The transition rules from the design's §5, in priority order — first match
/// wins. `None` is rule 1: drop the session from the roster entirely.
///
/// The gap between rule 2 and rule 5 is where rules 3 and 4 belong; Task 6
/// fills in `Waiting -> Blocked` and Task 6b fills in `Shell -> Idle`.
fn classify(
    prev: Option<&Tracked>,
    facts: &Facts,
    th: &Thresholds,
    now: Millis,
) -> Option<SessionState> {
    // 1. the session file is gone — a clean exit, not a crash
    if !facts.session_file_present {
        return None;
    }

    // 2. the file is still there but the process is not
    if !facts.process_live {
        return Some(SessionState::Failed);
    }

    // Rule 3: the session file says Claude is waiting on the user. This sits
    // directly below liveness because it is the most specific thing the file can
    // tell us, and it must outrank the stall rule -- a session parked on a
    // permission prompt is Blocked, not hung.
    //
    // Keying this to the file rather than to an event is what makes Blocked
    // stable: it holds for exactly as long as Claude is actually waiting.
    if facts.disk_status == DiskStatus::Waiting {
        return Some(SessionState::Blocked);
    }

    // Rule 4: the user dropped this session to a shell (`!` in the REPL). That
    // is a deliberate detour, not a finished turn, so it resolves to the calm
    // `Idle` and must NEVER fall through to `Done` -- otherwise every `!`
    // raises a false alert thirty seconds later, in every session.
    //
    // It sits above the stall rule for the same reason rule 3 does: a shell the
    // user left open is a decision, not a hang, however long it has been quiet.
    if facts.disk_status == DiskStatus::Shell {
        return Some(SessionState::Idle);
    }

    // 5. busy, but silent past the stall threshold
    if facts.disk_status == DiskStatus::Busy
        && now.saturating_sub(facts.last_activity_at) > th.stall_after
    {
        return Some(SessionState::Stalled);
    }

    // 6. busy
    if facts.disk_status == DiskStatus::Busy {
        return Some(SessionState::Busy);
    }

    // 7. idle, and the user has already seen this session finish.
    //    Only `Done`/`Idle` carry an ack forward: a `Busy` tick in between
    //    means new work happened, so the next idle is a fresh finish that has
    //    to alert again.
    if let Some(p) = prev
        && matches!(p.state, SessionState::Done | SessionState::Idle)
        && p.acknowledged()
    {
        return Some(SessionState::Idle);
    }

    // 8. idle, unacknowledged
    Some(SessionState::Done)
}

/// Fold one tick of facts into the tracked record.
///
/// Returns `None` when the session should be dropped from the roster — rule 1,
/// the session file is gone, which is what a clean exit looks like from here.
///
/// `attention_gen` is bumped on entering an attention state from a calm one and
/// on moving between two *different* attention states. The second half is not
/// an embellishment: without it a `Done -> Blocked` transition would inherit
/// the `Done`'s acknowledgment, and a permission prompt would sit silently
/// forever behind an ack the user gave for something else.
pub fn derive(
    prev: Option<&Tracked>,
    facts: &Facts,
    th: &Thresholds,
    now: Millis,
) -> Option<Tracked> {
    let state = classify(prev, facts, th, now)?;

    let Some(prev) = prev else {
        // First sight. `Facts` carries no session start time, so `started_at`
        // is when we first saw it, and a session that is already asking for
        // something opens at generation 1.
        let mut fresh = Tracked {
            state,
            attention_gen: u64::from(state.needs_attention()),
            acked_gen: None,
            entered_at: now,
            notified_at: None,
            renotified: false,
            started_at: now,
        };
        if facts.tab_focused {
            fresh.acked_gen = Some(fresh.attention_gen);
        }
        return Some(fresh);
    };

    let mut next = prev.clone();
    next.state = state;

    if prev.state != state {
        next.entered_at = now;
        next.notified_at = None;
        next.renotified = false;

        if state.needs_attention() {
            // Entering attention from a calm state, or moving between two
            // different attention states — a new episode either way.
            next.attention_gen = prev.attention_gen + 1;
        } else if prev.state.needs_attention() {
            // It left the attention state under its own steam, which the
            // design counts as an acknowledgment.
            next.acked_gen = Some(next.attention_gen);
        }
    }

    // Looking straight at the tab acknowledges whatever it is currently
    // asking for, including an episode that opened this very tick.
    if facts.tab_focused {
        next.acked_gen = Some(next.attention_gen);
    }

    Some(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{facts, th, tracked};

    #[test]
    fn derive_drops_the_session_when_the_file_is_gone() {
        let mut f = facts();
        f.session_file_present = false;
        f.process_live = false;
        assert!(derive(None, &f, &th(), 10_000).is_none());

        let prev = tracked(SessionState::Busy, 0, 0);
        assert!(derive(Some(&prev), &f, &th(), 10_000).is_none());
    }

    #[test]
    fn a_first_sight_calm_session_starts_at_generation_zero() {
        let t = derive(None, &facts(), &th(), 10_000).expect("a live session is tracked");
        assert_eq!(t.state, SessionState::Busy);
        assert_eq!(t.attention_gen, 0, "it has never wanted anything yet");
        assert_eq!(t.acked_gen, None);
        assert_eq!(t.entered_at, 10_000);
        assert_eq!(t.started_at, 10_000);
        assert_eq!(t.notified_at, None);
        assert!(!t.renotified);
        assert!(!t.show_alert());
    }

    #[test]
    fn a_first_sight_attention_session_starts_at_generation_one_unacknowledged() {
        let mut f = facts();
        f.process_live = false;
        let t = derive(None, &f, &th(), 10_000).expect("a failed session stays on the roster");
        assert_eq!(t.state, SessionState::Failed);
        assert_eq!(
            t.attention_gen, 1,
            "generation 0 means no episode has ever happened"
        );
        assert_eq!(t.acked_gen, None);
        assert!(t.show_alert());
    }

    #[test]
    fn started_at_is_first_sight_and_survives_every_transition() {
        let t0 = derive(None, &facts(), &th(), 1_000).unwrap();
        let mut idle = facts();
        idle.disk_status = DiskStatus::Idle;
        let t1 = derive(Some(&t0), &idle, &th(), 2_000).unwrap();
        let t2 = derive(Some(&t1), &facts(), &th(), 3_000).unwrap();
        assert_eq!(t0.started_at, 1_000);
        assert_eq!(t1.started_at, 1_000);
        assert_eq!(t2.started_at, 1_000);
        assert_eq!(
            t2.entered_at, 3_000,
            "entered_at tracks the state, started_at does not"
        );
    }

    #[test]
    fn entering_attention_from_calm_increments_the_generation() {
        let prev = tracked(SessionState::Busy, 0, 1_000);
        let mut f = facts();
        f.disk_status = DiskStatus::Waiting;
        f.waiting_for = Some("Bash command needs approval".to_string());
        let t = derive(Some(&prev), &f, &th(), 5_000).unwrap();
        assert_eq!(t.state, SessionState::Blocked);
        assert_eq!(t.attention_gen, 1);
        assert_eq!(t.entered_at, 5_000);
        assert!(t.show_alert());
    }

    #[test]
    fn staying_in_one_attention_state_keeps_the_generation_and_the_clock() {
        let mut prev = tracked(SessionState::Blocked, 1, 1_000);
        prev.notified_at = Some(31_000);
        let mut f = facts();
        f.disk_status = DiskStatus::Waiting;
        f.waiting_for = Some("Bash command needs approval".to_string());
        let t = derive(Some(&prev), &f, &th(), 41_000).unwrap();
        assert_eq!(t.attention_gen, 1, "the same prompt is the same episode");
        assert_eq!(t.entered_at, 1_000, "the escalation clock must not restart");
        assert_eq!(t.notified_at, Some(31_000), "and neither must the ladder");
    }

    #[test]
    fn done_to_blocked_starts_a_new_generation_and_does_not_inherit_the_ack() {
        // The reason acknowledgment is generation-keyed at all. The user
        // acknowledged a finished turn; a permission prompt arriving afterwards
        // is a different thing to want and must be able to shout again.
        let mut prev = tracked(SessionState::Done, 1, 1_000);
        prev.acked_gen = Some(1);
        prev.notified_at = Some(31_000);
        prev.renotified = true;
        assert!(
            prev.acknowledged(),
            "precondition: the Done was acknowledged"
        );

        let mut f = facts();
        f.disk_status = DiskStatus::Waiting;
        f.waiting_for = Some("Bash command needs approval".to_string());
        let t = derive(Some(&prev), &f, &th(), 61_000).unwrap();

        assert_eq!(t.state, SessionState::Blocked);
        assert_eq!(
            t.attention_gen, 2,
            "a different attention state is a new episode"
        );
        assert_eq!(t.acked_gen, Some(1), "the old ack is kept but is now stale");
        assert!(
            !t.acknowledged(),
            "the prompt must not hide behind the ack for the turn"
        );
        assert!(t.show_alert());
        assert_eq!(t.entered_at, 61_000);
        assert_eq!(
            t.notified_at, None,
            "escalation is per generation and restarts"
        );
        assert!(!t.renotified);
    }

    #[test]
    fn every_hop_between_two_different_attention_states_bumps_the_generation() {
        let mut t = tracked(SessionState::Done, 1, 1_000);
        t.acked_gen = Some(1);

        // Done -> Blocked
        let mut f = facts();
        f.disk_status = DiskStatus::Waiting;
        f.waiting_for = Some("Bash command needs approval".to_string());
        let t = derive(Some(&t), &f, &th(), 2_100).unwrap();
        assert_eq!((t.state, t.attention_gen), (SessionState::Blocked, 2));
        assert!(!t.acknowledged());

        // Blocked -> Failed
        let mut f = facts();
        f.process_live = false;
        let t = derive(Some(&t), &f, &th(), 3_000).unwrap();
        assert_eq!((t.state, t.attention_gen), (SessionState::Failed, 3));
        assert!(!t.acknowledged());
    }

    #[test]
    fn busy_to_stalled_is_a_new_generation_because_stalled_wants_attention() {
        let prev = tracked(SessionState::Busy, 0, 1_000);
        let mut f = facts();
        f.last_activity_at = 1_000;
        let t = derive(Some(&prev), &f, &th(), 200_000).unwrap();
        assert_eq!(t.state, SessionState::Stalled);
        assert_eq!(t.attention_gen, 1);
        assert_eq!(t.entered_at, 200_000);
        assert!(t.show_alert());
    }

    #[test]
    fn leaving_an_attention_state_acknowledges_it() {
        let mut prev = tracked(SessionState::Done, 1, 1_000);
        prev.notified_at = Some(31_000);
        assert!(
            !prev.acknowledged(),
            "precondition: it was never acknowledged"
        );

        let t = derive(Some(&prev), &facts(), &th(), 2_000).unwrap();
        assert_eq!(t.state, SessionState::Busy);
        assert_eq!(t.attention_gen, 1, "leaving does not open a new episode");
        assert_eq!(t.acked_gen, Some(1));
        assert!(t.acknowledged());
        assert!(!t.show_alert());
        assert_eq!(
            t.notified_at, None,
            "the ladder is reset for the next episode"
        );
    }

    #[test]
    fn re_entering_attention_after_leaving_alerts_again() {
        let prev = tracked(SessionState::Done, 1, 1_000);
        let busy = derive(Some(&prev), &facts(), &th(), 2_000).unwrap();
        assert!(busy.acknowledged());

        let mut f = facts();
        f.disk_status = DiskStatus::Idle;
        let done = derive(Some(&busy), &f, &th(), 9_000).unwrap();
        assert_eq!(done.state, SessionState::Done);
        assert_eq!(done.attention_gen, 2);
        assert!(
            !done.acknowledged(),
            "the auto-ack was for the previous episode"
        );
        assert!(done.show_alert());
    }

    #[test]
    fn a_focused_tab_acknowledges_an_episode_that_opens_this_very_tick() {
        let prev = tracked(SessionState::Busy, 0, 1_000);
        let mut f = facts();
        f.disk_status = DiskStatus::Waiting;
        f.waiting_for = Some("Bash command needs approval".to_string());
        f.tab_focused = true;
        let t = derive(Some(&prev), &f, &th(), 5_000).unwrap();
        assert_eq!(t.state, SessionState::Blocked);
        assert_eq!(t.attention_gen, 1);
        assert!(t.acknowledged(), "you are looking straight at it");
        assert!(!t.show_alert());
    }

    #[test]
    fn a_focused_tab_acknowledges_a_standing_alert_without_changing_the_state() {
        let prev = tracked(SessionState::Blocked, 1, 1_000);
        assert!(prev.show_alert());
        let mut f = facts();
        f.disk_status = DiskStatus::Waiting;
        f.waiting_for = Some("Bash command needs approval".to_string());
        f.tab_focused = true;
        let t = derive(Some(&prev), &f, &th(), 3_000).unwrap();
        assert_eq!(
            t.state,
            SessionState::Blocked,
            "you still have not answered it"
        );
        assert_eq!(t.attention_gen, 1);
        assert!(!t.show_alert(), "but it stops escalating");
    }

    #[test]
    fn a_focused_tab_acknowledges_a_brand_new_session_too() {
        let mut f = facts();
        f.process_live = false;
        f.tab_focused = true;
        let t = derive(None, &f, &th(), 10_000).unwrap();
        assert_eq!(t.state, SessionState::Failed);
        assert!(t.acknowledged());
    }

    #[test]
    fn a_whole_session_lifetime_walks_the_expected_generations() {
        // busy
        let t = derive(None, &facts(), &th(), 1_000).unwrap();
        assert_eq!((t.state, t.attention_gen), (SessionState::Busy, 0));

        // a permission prompt lands: the session file flips to `waiting`
        let mut f = facts();
        f.disk_status = DiskStatus::Waiting;
        f.waiting_for = Some("Bash command needs approval".to_string());
        let t = derive(Some(&t), &f, &th(), 2_500).unwrap();
        assert_eq!((t.state, t.attention_gen), (SessionState::Blocked, 1));
        assert!(t.show_alert());

        // the user answers, claude goes back to work
        let t = derive(Some(&t), &facts(), &th(), 3_000).unwrap();
        assert_eq!((t.state, t.attention_gen), (SessionState::Busy, 1));
        assert!(!t.show_alert());

        // it finishes: the file flips to `idle`, and rule 8 fires because the
        // Busy tick in between means this is a fresh finish
        let mut f = facts();
        f.disk_status = DiskStatus::Idle;
        let t = derive(Some(&t), &f, &th(), 4_500).unwrap();
        assert_eq!((t.state, t.attention_gen), (SessionState::Done, 2));
        assert!(
            t.show_alert(),
            "a fresh finish alerts even though the prompt was acked"
        );

        // the user clicks the row -- Phase 3's Roster::acknowledge, by hand here
        let mut t = t;
        t.acked_gen = Some(t.attention_gen);

        // and the next tick settles
        let mut f = facts();
        f.disk_status = DiskStatus::Idle;
        let t = derive(Some(&t), &f, &th(), 5_000).unwrap();
        assert_eq!((t.state, t.attention_gen), (SessionState::Idle, 2));
        assert!(!t.show_alert());
        assert_eq!(t.started_at, 1_000, "one session throughout");
    }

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
        assert_eq!(
            s,
            DiskStatus::Busy,
            "DiskStatus is Copy, not moved by comparison"
        );
    }

    #[test]
    fn millis_is_wide_enough_for_wall_clock_timestamps() {
        let now: Millis = 1_784_453_115_035;
        assert!(
            now > u64::from(u32::MAX),
            "u32 milliseconds would have wrapped in 1970"
        );
    }

    #[test]
    fn exactly_four_of_the_six_states_need_attention() {
        assert!(
            !SessionState::Busy.needs_attention(),
            "working is not a request"
        );
        assert!(
            !SessionState::Idle.needs_attention(),
            "finished and acknowledged is quiet"
        );
        assert!(SessionState::Done.needs_attention());
        assert!(SessionState::Blocked.needs_attention());
        assert!(SessionState::Stalled.needs_attention());
        assert!(SessionState::Failed.needs_attention());
    }

    #[test]
    fn labels_match_the_design_table_verbatim() {
        let all = [
            SessionState::Busy,
            SessionState::Idle,
            SessionState::Done,
            SessionState::Blocked,
            SessionState::Stalled,
            SessionState::Failed,
        ];
        assert_eq!(
            all.map(SessionState::label),
            ["Busy", "Idle", "Done", "Blocked", "Stalled", "Failed"]
        );
    }

    #[test]
    fn the_six_states_are_all_distinct() {
        let all = [
            SessionState::Busy,
            SessionState::Idle,
            SessionState::Done,
            SessionState::Blocked,
            SessionState::Stalled,
            SessionState::Failed,
        ];
        for (i, a) in all.iter().enumerate() {
            for (j, b) in all.iter().enumerate() {
                assert_eq!(i == j, a == b, "{} vs {}", a.label(), b.label());
            }
        }
    }

    #[test]
    fn the_baseline_fixture_is_a_live_busy_session_with_nothing_pending() {
        let f = crate::testkit::facts();
        assert!(f.session_file_present);
        assert!(f.process_live);
        assert_eq!(f.disk_status, DiskStatus::Busy);
        assert!(!f.tab_focused);
        assert!(!f.name.is_empty());
        assert!(!f.step.is_empty());
    }

    #[test]
    fn the_baseline_fixture_is_busy_and_is_not_waiting_on_the_user() {
        // Task 6's rule-3 tests and Task 6b's rule-4 tests are this fixture
        // with `disk_status` flipped to `Waiting` and to `Shell`. That only
        // proves anything if the baseline is genuinely a busy, non-waiting
        // session, so pin both halves of it here.
        let f = crate::testkit::facts();
        assert_eq!(f.disk_status, DiskStatus::Busy);
        assert_eq!(
            f.waiting_for, None,
            "a busy session is not waiting on anyone"
        );
    }

    #[test]
    fn facts_is_a_snapshot_that_clones_independently() {
        // Every later test perturbs a clone of the baseline. If `Facts` ever
        // stopped being `Clone`, or grew a shared handle, those tests would
        // start leaking state into one another instead of failing loudly.
        let a = crate::testkit::facts();
        let mut b = a.clone();
        b.disk_status = DiskStatus::Waiting;
        b.waiting_for = Some("Bash command needs approval".to_string());

        assert_eq!(a.disk_status, DiskStatus::Busy, "the baseline is untouched");
        assert_eq!(a.waiting_for, None);
        assert_eq!(
            b.waiting_for.as_deref(),
            Some("Bash command needs approval")
        );
    }

    #[test]
    fn thresholds_default_to_the_design_table() {
        let t = crate::testkit::th();
        assert_eq!(t.escalate_after, 30_000, "30s");
        assert_eq!(t.renotify_after, 300_000, "5m");
        assert_eq!(t.stall_after, 180_000, "3m");
        assert_eq!(t, Thresholds::default());
    }

    #[test]
    fn acknowledged_iff_the_recorded_generation_is_the_current_one() {
        let mut t = crate::testkit::tracked(SessionState::Done, 1, 0);
        assert!(!t.acknowledged(), "no ack recorded at all");
        t.acked_gen = Some(0);
        assert!(!t.acknowledged(), "an ack for a previous episode is stale");
        t.acked_gen = Some(1);
        assert!(t.acknowledged());
        t.acked_gen = Some(2);
        assert!(
            !t.acknowledged(),
            "an ack for a generation we never reached counts for nothing"
        );
    }

    #[test]
    fn show_alert_needs_attention_and_the_absence_of_an_ack() {
        let mut t = crate::testkit::tracked(SessionState::Blocked, 3, 0);
        assert!(t.show_alert());

        t.acked_gen = Some(3);
        assert!(!t.show_alert(), "acknowledging silences the alert");
        assert_eq!(
            t.state,
            SessionState::Blocked,
            "but it does not change the state"
        );

        t.state = SessionState::Busy;
        t.acked_gen = None;
        assert!(!t.show_alert(), "a calm state never alerts, acked or not");
    }

    #[test]
    fn generation_zero_means_the_session_has_never_wanted_anything() {
        let t = crate::testkit::tracked(SessionState::Busy, 0, 0);
        assert_eq!(t.attention_gen, 0);
        assert_eq!(t.acked_gen, None);
        assert!(!t.acknowledged());
        assert!(!t.show_alert());
    }

    #[test]
    fn rule_1_a_missing_session_file_drops_the_session() {
        let mut f = facts();
        f.session_file_present = false;
        f.process_live = false;
        assert_eq!(
            classify(None, &f, &th(), 10_000),
            None,
            "a clean exit is not a failure"
        );
    }

    #[test]
    fn rule_1_outranks_every_other_rule() {
        let mut f = facts();
        f.session_file_present = false;
        f.process_live = false; // rule 2 would say Failed
        f.disk_status = DiskStatus::Waiting; // rule 3 will say Blocked once Task 6 lands
        f.waiting_for = Some("Bash command needs approval".to_string());
        let prev = tracked(SessionState::Blocked, 1, 0);
        assert_eq!(classify(Some(&prev), &f, &th(), 10_000), None);
    }

    #[test]
    fn rule_2_a_dead_process_is_failed_however_fresh_the_session_file_looks() {
        let mut f = facts();
        f.process_live = false;
        f.disk_status = DiskStatus::Busy;
        f.status_updated_at = 9_999;
        assert_eq!(
            classify(None, &f, &th(), 10_000),
            Some(SessionState::Failed)
        );
    }

    #[test]
    fn rule_2_outranks_the_disk_status_and_the_stall_threshold() {
        let mut f = facts();
        f.process_live = false;
        f.disk_status = DiskStatus::Idle;
        f.last_activity_at = 0;
        let mut prev = tracked(SessionState::Idle, 1, 0);
        prev.acked_gen = Some(1);
        assert_eq!(
            classify(Some(&prev), &f, &th(), 900_000),
            Some(SessionState::Failed)
        );
    }

    #[test]
    fn rule_5_busy_and_silent_past_the_threshold_is_stalled() {
        let mut f = facts();
        f.disk_status = DiskStatus::Busy;
        f.last_activity_at = 0;
        assert_eq!(
            classify(None, &f, &th(), 180_001),
            Some(SessionState::Stalled)
        );
    }

    #[test]
    fn rule_5_is_strictly_greater_than_so_the_boundary_itself_is_still_busy() {
        let mut f = facts();
        f.last_activity_at = 0;
        assert_eq!(classify(None, &f, &th(), 180_000), Some(SessionState::Busy));
        assert_eq!(classify(None, &f, &th(), 179_999), Some(SessionState::Busy));
    }

    #[test]
    fn rule_5_respects_a_configured_threshold_rather_than_a_hardcoded_one() {
        let mut f = facts();
        f.last_activity_at = 0;
        let quick = Thresholds {
            stall_after: 5_000,
            ..Thresholds::default()
        };
        assert_eq!(
            classify(None, &f, &quick, 5_001),
            Some(SessionState::Stalled)
        );
        assert_eq!(classify(None, &f, &quick, 5_000), Some(SessionState::Busy));
    }

    #[test]
    fn rule_5_never_manufactures_a_stall_when_our_clock_runs_behind() {
        // Wall-clock skew between us and whoever wrote the transcript must not
        // turn into a phantom alert, so the subtraction saturates.
        let mut f = facts();
        f.last_activity_at = 900_000;
        assert_eq!(classify(None, &f, &th(), 1_000), Some(SessionState::Busy));
    }

    #[test]
    fn rule_5_only_applies_to_busy_sessions() {
        let mut f = facts();
        f.disk_status = DiskStatus::Idle;
        f.last_activity_at = 0;
        let mut prev = tracked(SessionState::Idle, 1, 0);
        prev.acked_gen = Some(1);
        assert_eq!(
            classify(Some(&prev), &f, &th(), 900_000),
            Some(SessionState::Idle),
            "an idle session is not stalled, it is finished"
        );
    }

    #[test]
    fn rule_6_busy_with_recent_activity_is_just_busy() {
        let mut f = facts();
        f.last_activity_at = 9_000;
        assert_eq!(classify(None, &f, &th(), 10_000), Some(SessionState::Busy));
    }

    #[test]
    fn rule_7_idle_after_an_acknowledged_finish_is_idle() {
        let mut f = facts();
        f.disk_status = DiskStatus::Idle;
        let mut prev = tracked(SessionState::Done, 1, 5_000);
        prev.acked_gen = Some(1);
        assert_eq!(
            classify(Some(&prev), &f, &th(), 10_000),
            Some(SessionState::Idle)
        );
    }

    #[test]
    fn rule_7_keeps_a_settled_session_idle_tick_after_tick() {
        let mut f = facts();
        f.disk_status = DiskStatus::Idle;
        let mut prev = tracked(SessionState::Idle, 1, 5_000);
        prev.acked_gen = Some(1);
        assert_eq!(
            classify(Some(&prev), &f, &th(), 9_999_000),
            Some(SessionState::Idle)
        );
    }

    #[test]
    fn rule_8_idle_without_an_ack_is_done() {
        let mut f = facts();
        f.disk_status = DiskStatus::Idle;
        let prev = tracked(SessionState::Done, 1, 5_000); // acked_gen is None
        assert_eq!(
            classify(Some(&prev), &f, &th(), 10_000),
            Some(SessionState::Done)
        );
    }

    #[test]
    fn rule_8_a_stale_ack_does_not_count() {
        let mut f = facts();
        f.disk_status = DiskStatus::Idle;
        let mut prev = tracked(SessionState::Done, 4, 5_000);
        prev.acked_gen = Some(3);
        assert_eq!(
            classify(Some(&prev), &f, &th(), 10_000),
            Some(SessionState::Done)
        );
    }

    #[test]
    fn rule_8_a_finished_turn_is_done_even_when_the_previous_alert_was_acked() {
        // The session was acked, then went Busy, and has now finished again.
        // Carrying the old ack across the Busy tick would silence every
        // subsequent turn for the rest of the session's life.
        let mut f = facts();
        f.disk_status = DiskStatus::Idle;
        let mut prev = tracked(SessionState::Busy, 1, 5_000);
        prev.acked_gen = Some(1);
        assert_eq!(
            classify(Some(&prev), &f, &th(), 10_000),
            Some(SessionState::Done)
        );
    }

    #[test]
    fn rule_8_an_answered_prompt_that_settles_straight_to_idle_is_done() {
        // Blocked -> idle-on-disk with no Busy tick in between: the turn
        // completed inside one tick, and a completed turn wants you.
        let mut f = facts();
        f.disk_status = DiskStatus::Idle;
        let mut prev = tracked(SessionState::Blocked, 2, 5_000);
        prev.acked_gen = Some(2);
        assert_eq!(
            classify(Some(&prev), &f, &th(), 10_000),
            Some(SessionState::Done)
        );
    }

    #[test]
    fn rule_8_a_session_first_seen_already_idle_is_done() {
        // Deliberate, and worth knowing about: with no history we cannot tell a
        // session that finished two seconds ago from one that finished
        // yesterday, and rule 7 requires an acknowledgment we do not have. If
        // the cold-start amber wall proves annoying, the fix belongs in Phase
        // 3's Roster as a first-tick ack sweep, not in this rule.
        let mut f = facts();
        f.disk_status = DiskStatus::Idle;
        assert_eq!(classify(None, &f, &th(), 10_000), Some(SessionState::Done));
    }

    /// Rule 3: the file says Claude is waiting on the user.
    #[test]
    fn rule_3_waiting_is_blocked() {
        let mut f = facts();
        f.disk_status = DiskStatus::Waiting;
        f.waiting_for = Some("Bash command needs approval".to_string());
        assert_eq!(
            classify(None, &f, &th(), 1_000),
            Some(SessionState::Blocked)
        );
    }

    /// Rule 3 outranks the stall rule. A session parked on a permission prompt
    /// for ten minutes is Blocked -- it is waiting on YOU, not hung.
    #[test]
    fn rule_3_outranks_the_stall_rule() {
        let mut f = facts();
        f.disk_status = DiskStatus::Waiting;
        f.last_activity_at = 0;
        let now = 10 * 60 * 1_000; // well past stall_after
        assert_eq!(classify(None, &f, &th(), now), Some(SessionState::Blocked));
    }

    /// Blocked is STABLE. This is the entire reason rule 3 is keyed to the file
    /// rather than to an event: consecutive ticks must both report Blocked. The
    /// event-driven version failed exactly here -- events drain each tick while
    /// the session still reads `busy` on disk, so tick two fell through to
    /// Stalled and the row flapped between red and amber.
    #[test]
    fn rule_3_blocked_persists_across_ticks() {
        let mut f = facts();
        f.disk_status = DiskStatus::Waiting;
        f.last_activity_at = 0;
        let first = classify(None, &f, &th(), 1_000);
        let second = classify(None, &f, &th(), 5 * 60 * 1_000);
        assert_eq!(first, Some(SessionState::Blocked));
        assert_eq!(
            second,
            Some(SessionState::Blocked),
            "must not decay into Stalled"
        );
    }

    /// Liveness still wins: a dead process is Failed even if the last status it
    /// managed to write was `waiting`.
    #[test]
    fn rules_1_and_2_still_outrank_rule_3() {
        let mut f = facts();
        f.disk_status = DiskStatus::Waiting;
        f.process_live = false;
        assert_eq!(classify(None, &f, &th(), 1_000), Some(SessionState::Failed));

        f.process_live = true;
        f.session_file_present = false;
        assert_eq!(classify(None, &f, &th(), 1_000), None);
    }

    /// Rule 4: `shell` means the user dropped this session to a shell. A
    /// detour, not a finished turn, so it resolves to the calm `Idle`.
    #[test]
    fn rule_4_shell_is_idle() {
        let mut f = facts();
        f.disk_status = DiskStatus::Shell;
        assert_eq!(classify(None, &f, &th(), 10_000), Some(SessionState::Idle));
    }

    /// The false-alert-on-every-`!` bug, pinned. Busy -> Shell is the exact
    /// sequence typing `!` produces. Without rule 4 it reaches rule 7, whose
    /// ack carry-over does not apply because the previous state was `Busy`,
    /// and lands on rule 8 as `Done` -- which escalates into a desktop
    /// notification thirty seconds later. `Shell` must never produce `Done`,
    /// and more generally must never produce any state that wants attention.
    #[test]
    fn rule_4_shell_never_raises_done() {
        let mut f = facts();
        f.disk_status = DiskStatus::Shell;
        let prev = tracked(SessionState::Busy, 0, 1_000);
        let got = classify(Some(&prev), &f, &th(), 10_000);

        assert_eq!(got, Some(SessionState::Idle));
        assert_ne!(
            got,
            Some(SessionState::Done),
            "typing `!` is not a finished turn"
        );
        assert!(
            !got.expect("a live session stays on the roster")
                .needs_attention(),
            "shell must never raise attention"
        );
    }

    /// Rule 4 sits ABOVE the stall rule, and that ordering is load-bearing: a
    /// shell the user left open for an hour is a decision, not a hang. Written
    /// as an ordering test because the stall rule's `disk_status == Busy` guard
    /// is one plausible edit away from `!= Idle`, which would start reporting
    /// `Stalled` here the moment rule 4 slipped below it.
    #[test]
    fn rule_4_outranks_the_stall_rule() {
        let mut f = facts();
        f.disk_status = DiskStatus::Shell;
        f.last_activity_at = 0;
        let prev = tracked(SessionState::Busy, 0, 0);
        let got = classify(Some(&prev), &f, &th(), 60 * 60 * 1_000);

        assert_eq!(got, Some(SessionState::Idle));
        assert_ne!(
            got,
            Some(SessionState::Stalled),
            "an hour in a shell is not a stall"
        );
    }

    /// Whatever the session was doing before, `shell` resolves to the same calm
    /// state. `Idle` is the only thing rule 4 can ever produce, which is what
    /// makes leaving a shell open indefinitely a safe thing to do.
    #[test]
    fn rule_4_shell_is_idle_from_every_previous_state() {
        let mut f = facts();
        f.disk_status = DiskStatus::Shell;
        for prev_state in [
            SessionState::Busy,
            SessionState::Idle,
            SessionState::Done,
            SessionState::Blocked,
            SessionState::Stalled,
            SessionState::Failed,
        ] {
            let prev = tracked(prev_state, 1, 0);
            assert_eq!(
                classify(Some(&prev), &f, &th(), 10_000),
                Some(SessionState::Idle),
                "{} -> shell must be Idle",
                prev_state.label()
            );
        }
        assert_eq!(
            classify(None, &f, &th(), 10_000),
            Some(SessionState::Idle),
            "and on first sight too"
        );
    }

    /// Liveness still wins: a session whose last written status was `shell` and
    /// whose process has since died is Failed, not quietly Idle.
    #[test]
    fn rules_1_and_2_still_outrank_rule_4() {
        let mut f = facts();
        f.disk_status = DiskStatus::Shell;
        f.process_live = false;
        assert_eq!(
            classify(None, &f, &th(), 10_000),
            Some(SessionState::Failed)
        );

        f.process_live = true;
        f.session_file_present = false;
        assert_eq!(classify(None, &f, &th(), 10_000), None);
    }
}
