use std::collections::{HashMap, HashSet};

use crate::{derive, escalate, Effect, Facts, Millis, SessionId, SessionState, Thresholds, Tracked};

/// The UI's read model. Phase 6 renders exactly this and nothing else.
#[derive(Clone, Debug)]
pub struct Row {
    pub session_id: SessionId,
    pub pid: u32,
    pub name: String,
    pub cwd: String,
    pub state: SessionState,
    pub step: String,
    pub elapsed_ms: Millis,
    pub show_alert: bool,
}

/// Presentation fields carried between ticks. `Tracked` deliberately holds no
/// display data, but `rows()` must render without touching the filesystem.
#[derive(Clone, Debug)]
struct Display {
    pid: u32,
    name: String,
    cwd: String,
    step: String,
}

#[derive(Clone, Debug)]
struct Entry {
    tracked: Tracked,
    display: Display,
}

/// The live set of tracked sessions. Pure: every method takes `now` explicitly.
#[derive(Default)]
pub struct Roster {
    entries: HashMap<SessionId, Entry>,
    /// False until the first `tick` has run. Drives the cold-start seeding
    /// below, and is why `Roster` cannot simply be a bare `HashMap`.
    started: bool,
}

impl Roster {
    pub fn tick(&mut self, facts: &[Facts], th: &Thresholds, now: Millis) -> Vec<Effect> {
        // Spec §5 "Cold start". On the FIRST tick only, every session is seeded
        // acknowledged. Starting the panel next to four sessions that finished
        // hours ago would otherwise paint an immediate wall of amber and fire
        // four notifications thirty seconds later, for work already finished.
        // Attention is for changes observed *while watching*, never a backlog.
        //
        // It is a one-tick concession, not a permanent gag: anything that
        // transitions afterwards bumps `attention_gen` past the seeded ack and
        // alerts normally. The flag flips even when `facts` is empty — a roster
        // that started with no sessions has still started, so the first session
        // to appear after launch was genuinely observed arriving.
        let cold_start = !self.started;
        self.started = true;

        let mut effects = Vec::new();

        for f in facts {
            let mut prev = self.entries.get(&f.session_id).map(|e| e.tracked.clone());

            // Focus-acknowledgment is an INPUT to derivation, not an output. A
            // focused tab acks the current generation *before* the rules run so
            // that rule 7 (`Idle && acknowledged -> Idle`) can fire on this tick
            // rather than one tick late.
            if f.tab_focused
                && let Some(p) = prev.as_mut()
            {
                p.acked_gen = Some(p.attention_gen);
            }

            let Some(mut t) = derive(prev.as_ref(), f, th, now) else {
                // Rule 1: the session file is gone. Clean exit, drop the row.
                self.entries.remove(&f.session_id);
                continue;
            };

            // Seed before `escalate` runs, so a backlog session never reaches
            // the ladder at all. `derive` cannot do this itself: it sees one
            // session and has no idea whether the roster is starting up.
            if cold_start {
                t.acked_gen = Some(t.attention_gen);
            }

            // Ack again after derivation so a generation bump on this very tick
            // is covered too: you are looking at the tab, so you have seen it.
            // Idempotent with the pre-ack above.
            if f.tab_focused {
                t.acked_gen = Some(t.attention_gen);
            }

            let (t, fx) = escalate(&t, f, th, now);
            effects.extend(fx);

            self.entries.insert(
                f.session_id.clone(),
                Entry {
                    tracked: t,
                    display: Display {
                        pid: f.pid,
                        name: f.name.clone(),
                        cwd: f.cwd.clone(),
                        step: f.step.clone(),
                    },
                },
            );
        }

        // A session that produced no Facts at all this tick is gone: discovery
        // no longer sees its file. `Failed` rows survive only while the file
        // remains, which is exactly this condition.
        let seen: HashSet<&SessionId> = facts.iter().map(|f| &f.session_id).collect();
        self.entries.retain(|id, _| seen.contains(id));

        effects
    }

    pub fn acknowledge(&mut self, id: &SessionId) {
        if let Some(e) = self.entries.get_mut(id) {
            e.tracked.acked_gen = Some(e.tracked.attention_gen);
        }
    }

    pub fn rows(&self, now: Millis) -> Vec<Row> {
        let mut rows: Vec<Row> = self
            .entries
            .iter()
            .map(|(id, e)| Row {
                session_id: id.clone(),
                pid: e.display.pid,
                name: e.display.name.clone(),
                cwd: e.display.cwd.clone(),
                state: e.tracked.state,
                step: e.display.step.clone(),
                elapsed_ms: now.saturating_sub(e.tracked.entered_at),
                show_alert: e.tracked.show_alert(),
            })
            .collect();

        // Alerting rows first, then alphabetical, then by id as a tiebreak.
        // Deterministic so Phase 6 renders a stable list and tests can assert
        // on order.
        rows.sort_by(|a, b| {
            b.show_alert
                .cmp(&a.show_alert)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.session_id.0.cmp(&b.session_id.0))
        });
        rows
    }

    pub fn attention_count(&self) -> usize {
        self.entries
            .values()
            .filter(|e| e.tracked.show_alert())
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DiskStatus, Facts, SessionId, SessionState, Thresholds};

    fn th() -> Thresholds {
        Thresholds { stall_after: 180_000, escalate_after: 30_000, renotify_after: 300_000 }
    }

    fn facts(id: &str, name: &str, status: DiskStatus, now: Millis) -> Facts {
        Facts {
            pid: 1000,
            session_id: SessionId(id.to_string()),
            cwd: format!("/home/u/projects/{name}"),
            name: name.to_string(),
            disk_status: status,
            // Only ever `Some` alongside `DiskStatus::Waiting`; the tests that
            // care set it by hand.
            waiting_for: None,
            status_updated_at: now,
            session_file_present: true,
            process_live: true,
            last_activity_at: now,
            step: "working".to_string(),
            tab_focused: false,
        }
    }

    #[test]
    fn an_empty_roster_has_no_rows_and_no_attention() {
        let r = Roster::default();
        assert!(r.rows(1_000).is_empty());
        assert_eq!(r.attention_count(), 0);
    }

    #[test]
    fn tick_admits_a_new_session() {
        let mut r = Roster::default();
        let f = vec![facts("a", "alpha", DiskStatus::Busy, 1_000)];
        r.tick(&f, &th(), 1_000);

        let rows = r.rows(1_000);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "alpha");
        assert_eq!(rows[0].pid, 1000);
        assert_eq!(rows[0].cwd, "/home/u/projects/alpha");
        assert_eq!(rows[0].step, "working");
        assert_eq!(rows[0].state, SessionState::Busy);
        assert!(!rows[0].show_alert);
    }

    #[test]
    fn rows_carry_the_latest_display_fields() {
        let mut r = Roster::default();
        let mut f = facts("a", "alpha", DiskStatus::Busy, 1_000);
        r.tick(std::slice::from_ref(&f), &th(), 1_000);

        f.step = "Edit: src/main.rs".to_string();
        f.name = "alpha-renamed".to_string();
        r.tick(std::slice::from_ref(&f), &th(), 2_000);

        let rows = r.rows(2_000);
        assert_eq!(rows[0].step, "Edit: src/main.rs");
        assert_eq!(rows[0].name, "alpha-renamed");
    }

    #[test]
    fn elapsed_ms_is_time_spent_in_the_current_state() {
        let mut r = Roster::default();
        let f = vec![facts("a", "alpha", DiskStatus::Busy, 1_000)];
        r.tick(&f, &th(), 1_000);
        assert_eq!(r.rows(9_000)[0].elapsed_ms, 8_000);
    }

    #[test]
    fn the_first_tick_seeds_every_session_acknowledged() {
        // Spec §5 "Cold start". Launching next to a backlog of sessions that
        // finished hours ago must not paint an immediate wall of amber, and
        // must not fire a notification thirty seconds later for work that was
        // over before the panel existed. Attention is for changes observed
        // *while watching*.
        let mut r = Roster::default();
        let backlog = vec![
            facts("a", "alpha", DiskStatus::Idle, 1_000),
            facts("b", "bravo", DiskStatus::Idle, 1_000),
        ];

        let effects = r.tick(&backlog, &th(), 1_000);
        assert!(effects.is_empty());
        assert_eq!(r.attention_count(), 0, "a backlog is not attention");
        for row in r.rows(1_000) {
            assert_eq!(
                row.state,
                SessionState::Done,
                "the derived state stays honest — only the alert is seeded away"
            );
            assert!(!row.show_alert, "and nothing is asking for you");
        }

        // Far past both escalate_after (30s) and renotify_after (300s).
        let effects = r.tick(&backlog, &th(), 400_000);
        assert!(effects.is_empty(), "a seeded ack must never escalate");
        assert_eq!(r.attention_count(), 0);
        for row in r.rows(400_000) {
            assert_eq!(
                row.state,
                SessionState::Idle,
                "rule 7: finished and acknowledged settles to Idle on the next tick"
            );
        }

        // The seeding is a launch-time concession, not a permanent gag. A
        // session that finishes while we are watching alerts normally, because
        // the transition bumps `attention_gen` past the seeded ack.
        let mut world = backlog.clone();
        world.push(facts("c", "charlie", DiskStatus::Busy, 401_000));
        r.tick(&world, &th(), 401_000);

        world[2].disk_status = DiskStatus::Idle;
        r.tick(&world, &th(), 402_000);

        assert_eq!(r.attention_count(), 1, "charlie finished under observation");
        assert!(
            r.rows(402_000)
                .iter()
                .any(|x| x.name == "charlie" && x.show_alert),
            "only the session that changed while we watched asks for attention"
        );
    }
}
