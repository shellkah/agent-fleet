use std::path::{Path, PathBuf};

use fleet_core::{DiskStatus, Facts, Millis, SessionId};
use serde::{Deserialize, Serialize};

/// A `Facts` snapshot as it goes to disk, plus the two forensic fields `Facts`
/// cannot carry: the session file's `status` string *verbatim*, and its
/// `waitingFor`. Those two are the falsification input — see `tests/replay.rs`.
///
/// Everything here comes from `~/.claude/sessions/<pid>.json` plus the liveness
/// check. There is no second input: v1 reads the filesystem and nothing else.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecordedFacts {
    pub pid: u32,
    pub session_id: String,
    pub cwd: String,
    pub name: String,
    /// What we mapped it to: "Busy" | "Shell" | "Idle" | "Waiting".
    pub disk_status: String,
    /// What was actually on disk. Never normalise this.
    pub raw_status: String,
    /// The reason as `Facts` carries it, for a session that is waiting.
    #[serde(default)]
    pub waiting_for: Option<String>,
    /// The `waitingFor` string as it was on disk. Never normalise this either.
    #[serde(default)]
    pub raw_waiting_for: Option<String>,
    pub status_updated_at: Millis,
    pub session_file_present: bool,
    pub process_live: bool,
    pub last_activity_at: Millis,
    pub step: String,
    pub tab_focused: bool,
}

/// One tick. A frame carries *every* session seen at that instant, so a session
/// disappearing is expressible — which a flat `Vec<(Millis, Facts)>` cannot do.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Frame {
    pub at: Millis,
    pub facts: Vec<RecordedFacts>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Fixture {
    pub recorded_at: Millis,
    pub claude_version_seen: String,
    pub note: String,
    pub frames: Vec<Frame>,
}

impl RecordedFacts {
    pub fn to_facts(&self) -> Facts {
        Facts {
            pid: self.pid,
            session_id: SessionId(self.session_id.clone()),
            cwd: self.cwd.clone(),
            name: self.name.clone(),
            disk_status: match self.disk_status.as_str() {
                "Busy" => DiskStatus::Busy,
                "Shell" => DiskStatus::Shell,
                "Waiting" => DiskStatus::Waiting,
                // Tolerant: anything we do not recognise reads as not-working.
                // It is not lost — `raw_status` still holds it, and the drift
                // canary in `tests/replay.rs` is what reads that.
                //
                // The `Shell` arm above is load-bearing precisely BECAUSE of
                // this catch-all: omit it and every `shell` record silently
                // replays as `Idle`, which falls through rule 4 to rule 8 and
                // raises a false `Done` — the exact bug rule 4 exists to stop,
                // reintroduced one layer down where no rule can see it.
                _ => DiskStatus::Idle,
            },
            waiting_for: self.waiting_for.clone(),
            status_updated_at: self.status_updated_at,
            session_file_present: self.session_file_present,
            process_live: self.process_live,
            last_activity_at: self.last_activity_at,
            step: self.step.clone(),
            tab_focused: self.tab_focused,
        }
    }

    pub fn from_facts(f: &Facts, raw_status: String, raw_waiting_for: Option<String>) -> Self {
        Self {
            pid: f.pid,
            session_id: f.session_id.0.clone(),
            cwd: f.cwd.clone(),
            name: f.name.clone(),
            // Exhaustive over all four variants, deliberately without a
            // catch-all: adding a fifth `DiskStatus` must break this build
            // rather than quietly recording the new value as something else.
            disk_status: match f.disk_status {
                DiskStatus::Busy => "Busy".to_string(),
                DiskStatus::Shell => "Shell".to_string(),
                DiskStatus::Idle => "Idle".to_string(),
                DiskStatus::Waiting => "Waiting".to_string(),
            },
            raw_status,
            waiting_for: f.waiting_for.clone(),
            raw_waiting_for,
            status_updated_at: f.status_updated_at,
            session_file_present: f.session_file_present,
            process_live: f.process_live,
            last_activity_at: f.last_activity_at,
            step: f.step.clone(),
            tab_focused: f.tab_focused,
        }
    }
}

pub struct Recorder {
    claude_dir: PathBuf,
    fixture: Fixture,
    last: Vec<RecordedFacts>,
}

impl Recorder {
    pub fn new(claude_dir: PathBuf, note: String) -> Self {
        Self {
            claude_dir,
            fixture: Fixture {
                recorded_at: 0,
                claude_version_seen: String::new(),
                note,
                frames: Vec::new(),
            },
            last: Vec::new(),
        }
    }

    pub fn frame_count(&self) -> usize {
        self.fixture.frames.len()
    }

    /// Returns true when this tick differed from the last recorded one. Ticks
    /// that changed nothing are dropped, so a two-minute recording is a handful
    /// of frames rather than a hundred identical ones.
    pub fn observe(&mut self, at: Millis, facts: &[Facts]) -> bool {
        let mut recorded: Vec<RecordedFacts> = facts
            .iter()
            .map(|f| {
                let (raw, waiting) = self.raw_status(f.pid);
                RecordedFacts::from_facts(f, raw, waiting)
            })
            .collect();
        // Discovery returns directory order, which is not stable.
        recorded.sort_by(|a, b| a.session_id.cmp(&b.session_id));

        if !Self::changed(&self.last, &recorded) {
            return false;
        }

        if self.fixture.frames.is_empty() {
            self.fixture.recorded_at = at;
            self.fixture.claude_version_seen = self.versions_seen();
        }
        self.last = recorded.clone();
        self.fixture.frames.push(Frame { at, facts: recorded });
        true
    }

    fn changed(last: &[RecordedFacts], next: &[RecordedFacts]) -> bool {
        // Sessions appearing or vanishing is a change, and so is any field
        // moving. `RecordedFacts` derives `PartialEq` over every field
        // *including* `raw_status`, which matters: a status value we do not
        // recognise still forces a frame even though `disk_status` coerced it
        // to the same "Idle" the previous tick had.
        last.len() != next.len() || last.iter().zip(next).any(|(a, b)| a != b)
    }

    /// Reads `status` and `waitingFor` straight out of the session file as
    /// strings. `SessionMeta.status` has already been coerced into the
    /// four-valued `DiskStatus`, so a *fifth* value would vanish silently —
    /// and a value we do not know about is exactly what the next drift looks
    /// like. `waitingFor` is captured the same way because it is the step text
    /// of every `Blocked` row, so a change in its shape would be just as
    /// invisible.
    fn raw_status(&self, pid: u32) -> (String, Option<String>) {
        let p = self.claude_dir.join("sessions").join(format!("{pid}.json"));
        let Ok(text) = std::fs::read_to_string(&p) else {
            return ("<unreadable>".to_string(), None);
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            return ("<malformed>".to_string(), None);
        };
        (
            v.get("status")
                .and_then(|s| s.as_str())
                .unwrap_or("<absent>")
                .to_string(),
            // Absent and `null` both read as None, which is what the writer
            // means by them (spec section 3).
            v.get("waitingFor")
                .and_then(|s| s.as_str())
                .map(|s| s.to_string()),
        )
    }

    /// Every distinct `version` string across the live session files, so the
    /// fixture records which Claude Code build produced it.
    fn versions_seen(&self) -> String {
        let Ok(entries) = std::fs::read_dir(self.claude_dir.join("sessions")) else {
            return "<unknown>".to_string();
        };
        let mut vs: Vec<String> = entries
            .flatten()
            .filter_map(|e| std::fs::read_to_string(e.path()).ok())
            .filter_map(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .filter_map(|v| v.get("version").and_then(|s| s.as_str()).map(String::from))
            .collect();
        vs.sort();
        vs.dedup();
        if vs.is_empty() {
            "<unknown>".to_string()
        } else {
            vs.join(" / ")
        }
    }

    pub fn save(&self, out: &Path) -> anyhow::Result<()> {
        std::fs::write(out, serde_json::to_string_pretty(&self.fixture)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> RecordedFacts {
        RecordedFacts {
            pid: 4242,
            session_id: "sid-1".to_string(),
            cwd: "/home/u/proj".to_string(),
            name: "proj-1a".to_string(),
            disk_status: "Busy".to_string(),
            raw_status: "busy".to_string(),
            waiting_for: None,
            raw_waiting_for: None,
            status_updated_at: 2_000,
            session_file_present: true,
            process_live: true,
            last_activity_at: 2_000,
            step: "Edit: src/main.rs".to_string(),
            tab_focused: false,
        }
    }

    /// The same session holding a prompt open. `waitingFor` is the step text.
    fn blocked_sample() -> RecordedFacts {
        RecordedFacts {
            disk_status: "Waiting".to_string(),
            raw_status: "waiting".to_string(),
            waiting_for: Some("input needed".to_string()),
            raw_waiting_for: Some("input needed".to_string()),
            step: "input needed".to_string(),
            ..sample()
        }
    }

    #[test]
    fn recorded_facts_convert_into_core_facts() {
        let f = sample().to_facts();

        assert_eq!(f.pid, 4242);
        assert_eq!(f.session_id, SessionId("sid-1".to_string()));
        assert_eq!(f.disk_status, DiskStatus::Busy);
        assert_eq!(f.waiting_for, None);
        assert_eq!(f.step, "Edit: src/main.rs");
    }

    #[test]
    fn a_waiting_record_converts_into_the_blocked_signal_with_its_reason() {
        // The correction in spec section 3, end to end: `waiting` is a
        // first-class disk status and `waitingFor` is what rule 3 renders.
        let f = blocked_sample().to_facts();

        assert_eq!(f.disk_status, DiskStatus::Waiting);
        assert_eq!(f.waiting_for.as_deref(), Some("input needed"));
    }

    #[test]
    fn a_shell_record_round_trips_rather_than_collapsing_into_idle() {
        // Rule 4's footgun, one layer below rule 4. `to_facts` ends in a
        // tolerant `_ => DiskStatus::Idle`, so a missing "Shell" arm replays
        // every shell record as `Idle`, which falls through rule 4 to rule 8
        // and raises a false `Done` thirty seconds after anyone types `!`.
        // The replay test cannot catch what the fixture loader already threw
        // away, so it has to be caught here.
        let shell = RecordedFacts {
            disk_status: "Shell".to_string(),
            raw_status: "shell".to_string(),
            step: "shell".to_string(),
            ..sample()
        };

        let f = shell.to_facts();
        assert_eq!(f.disk_status, DiskStatus::Shell, "NOT Idle");
        assert_eq!(f.waiting_for, None, "a shell session waits for nothing");

        let back = RecordedFacts::from_facts(&f, "shell".to_string(), None);
        assert_eq!(back.disk_status, "Shell", "and it survives the way back out");
        assert_eq!(back.raw_status, "shell");
    }

    #[test]
    fn an_unknown_disk_status_degrades_to_idle_rather_than_panicking() {
        // Tolerant parsing (spec section 10). The value is NOT lost, though:
        // `raw_status` still holds it verbatim, and that is what the drift
        // canary in `tests/replay.rs` reads.
        let mut r = sample();
        r.disk_status = "Compacting".to_string();
        r.raw_status = "compacting".to_string();

        assert_eq!(r.to_facts().disk_status, DiskStatus::Idle);
        assert_eq!(r.raw_status, "compacting", "the raw value survives coercion");
    }

    #[test]
    fn the_raw_status_is_stored_verbatim_and_never_normalised() {
        // `from_facts` is handed the string straight off disk. It must not
        // re-derive it from `disk_status`, or the canary would only ever see
        // values we already know about — which is precisely how the
        // two-valued assumption survived a spec review.
        let f = blocked_sample().to_facts();
        let r = RecordedFacts::from_facts(
            &f,
            "WAITING".to_string(),
            Some("dialog open".to_string()),
        );

        assert_eq!(r.disk_status, "Waiting", "the parsed label");
        assert_eq!(r.raw_status, "WAITING", "the bytes on disk, untouched");
        assert_eq!(r.raw_waiting_for.as_deref(), Some("dialog open"));
        assert_eq!(r.waiting_for.as_deref(), Some("input needed"), "the parsed reason");
    }

    #[test]
    fn facts_round_trip_through_the_recorded_form() {
        let original = blocked_sample().to_facts();
        let back = RecordedFacts::from_facts(
            &original,
            "waiting".to_string(),
            Some("input needed".to_string()),
        )
        .to_facts();

        assert_eq!(back.pid, original.pid);
        assert_eq!(back.session_id, original.session_id);
        assert_eq!(back.cwd, original.cwd);
        assert_eq!(back.name, original.name);
        assert_eq!(back.disk_status, original.disk_status);
        assert_eq!(back.waiting_for, original.waiting_for);
        assert_eq!(back.status_updated_at, original.status_updated_at);
        assert_eq!(back.session_file_present, original.session_file_present);
        assert_eq!(back.process_live, original.process_live);
        assert_eq!(back.last_activity_at, original.last_activity_at);
        assert_eq!(back.step, original.step);
        assert_eq!(back.tab_focused, original.tab_focused);
    }

    #[test]
    fn a_fixture_survives_a_json_round_trip() {
        let fx = Fixture {
            recorded_at: 1_784_457_000_000,
            claude_version_seen: "2.1.215".to_string(),
            note: "unit test".to_string(),
            frames: vec![Frame {
                at: 1_784_457_000_000,
                facts: vec![sample(), blocked_sample()],
            }],
        };

        let json = serde_json::to_string(&fx).expect("serialize");
        let back: Fixture = serde_json::from_str(&json).expect("deserialize");

        assert_eq!(back.frames.len(), 1);
        assert_eq!(
            back.frames[0].facts.len(),
            2,
            "a frame holds every session seen at that instant"
        );
        assert_eq!(back.frames[0].facts[0].raw_status, "busy");
        assert_eq!(back.frames[0].facts[0].session_id, "sid-1");
        assert_eq!(
            back.frames[0].facts[1].raw_waiting_for.as_deref(),
            Some("input needed")
        );
    }

    #[test]
    fn the_reason_fields_may_be_absent_rather_than_null_in_the_wire_form() {
        let json = "{\"pid\":1,\"session_id\":\"s\",\"cwd\":\"/c\",\"name\":\"n\",\
                    \"disk_status\":\"Idle\",\"raw_status\":\"idle\",\
                    \"status_updated_at\":1,\"session_file_present\":true,\
                    \"process_live\":true,\"last_activity_at\":1,\"step\":\"s\",\
                    \"tab_focused\":false}";
        let r: RecordedFacts = serde_json::from_str(json).expect("deserialize");

        assert_eq!(r.waiting_for, None);
        assert_eq!(r.raw_waiting_for, None);
        assert_eq!(r.to_facts().disk_status, DiskStatus::Idle);
    }

    #[test]
    fn observe_drops_ticks_that_changed_nothing() {
        // No `~/.claude` here, so `raw_status` reports "<unreadable>" for every
        // session — consistently, which is all this test needs.
        let mut rec = Recorder::new(PathBuf::from("/nonexistent"), "unit test".to_string());
        let f = vec![sample().to_facts()];

        assert!(rec.observe(1_000, &f), "the first tick is always a frame");
        assert!(!rec.observe(2_000, &f), "an identical tick is dropped");
        assert_eq!(rec.frame_count(), 1);

        let mut moved = sample();
        moved.step = "Bash: cargo test".to_string();
        assert!(rec.observe(3_000, &[moved.to_facts()]), "a changed step is a frame");
        assert_eq!(rec.frame_count(), 2);

        assert!(
            rec.observe(4_000, &[]),
            "a session disappearing is a frame — it is the rule 1 case"
        );
        assert_eq!(rec.frame_count(), 3);
    }
}
