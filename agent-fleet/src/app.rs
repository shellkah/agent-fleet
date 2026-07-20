use std::path::PathBuf;

use fleet_core::{Effect, Facts, Millis, Roster, Thresholds};

use crate::activity::ActivityReader;
use crate::discovery::discover;
use crate::proc::{ProcFs, ProcessTree};

/// The impure shell around the pure roster. Assembles `Vec<Facts>` from the
/// filesystem, folds it through `Roster`, hands back effects.
///
/// This is the seam Phase 6's UI calls: `app.tick(now)` once per frame, then
/// `app.roster.rows(now)` to render.
pub struct App {
    claude_dir: PathBuf,
    tree: Box<dyn ProcessTree>,
    activity: ActivityReader,
    th: Thresholds,
    pub roster: Roster,
}

impl App {
    pub fn new(claude_dir: PathBuf, th: Thresholds) -> Self {
        Self::with_parts(claude_dir, th, Box::new(ProcFs))
    }

    /// Test seam: inject the process tree. Everything else a tick touches is
    /// reachable from `claude_dir`.
    pub fn with_parts(
        claude_dir: PathBuf,
        th: Thresholds,
        tree: Box<dyn ProcessTree>,
    ) -> Self {
        Self {
            activity: ActivityReader::new(claude_dir.clone()),
            claude_dir,
            tree,
            th,
            roster: Roster::default(),
        }
    }

    /// One full tick: gather the world, fold it, return the effects to execute.
    pub fn tick(&mut self, now: Millis) -> Vec<Effect> {
        let focused = crate::focus::focused_pid();
        let facts = self.assemble(focused);
        self.roster.tick(&facts, &self.th, now)
    }

    /// The impure half of a tick, split out so it can be driven with an
    /// injected `focused` pid and recorded by `agent-fleet record`.
    pub fn assemble(&mut self, focused: Option<u32>) -> Vec<Facts> {
        let metas = discover(&self.claude_dir, self.tree.as_ref());
        let mut out = Vec::with_capacity(metas.len());
        for meta in &metas {
            let act = self.activity.read(meta);
            out.push(Facts {
                pid: meta.pid,
                session_id: meta.session_id.clone(),
                cwd: meta.cwd.to_string_lossy().into_owned(),
                name: meta.name.clone(),
                disk_status: meta.status,
                // Rule 3 reads `disk_status` for the state and this for the
                // reason, so it must arrive verbatim: it is the step text a
                // Blocked row displays. `None` for every other status.
                waiting_for: meta.waiting_for.clone(),
                status_updated_at: meta.status_updated_at,
                // `discover` only returns sessions whose file it just read, so
                // this is always true here. Rule 1 fires instead through the
                // roster's retain: a deleted file simply stops being
                // enumerated. The field stays in `Facts` because the replay
                // fixture can express the deletion directly.
                session_file_present: true,
                process_live: self.tree.is_live(meta.pid, &meta.proc_start),
                // Newest signal we have: transcript/task mtime, or the session
                // file itself for a session that uses neither.
                last_activity_at: act.last_at.max(meta.updated_at),
                step: act.step.clone(),
                tab_focused: self.is_tab_focused(meta.pid, focused),
            });
        }
        out
    }

    /// `focused_pid()` names the terminal emulator that owns the active window.
    /// A session's tab is focused when that terminal is the session itself or
    /// one of its `/proc` ancestors.
    fn is_tab_focused(&self, pid: u32, focused: Option<u32>) -> bool {
        let Some(fp) = focused else { return false };
        if pid == fp {
            return true;
        }
        self.tree.ancestors(pid).iter().any(|(p, _)| *p == fp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleet_core::{DiskStatus, SessionId, SessionState};

    use crate::proc::FakeTree;
    use crate::test_support::tmpdir;
    use std::path::Path;

    fn th() -> Thresholds {
        Thresholds { stall_after: 180_000, escalate_after: 30_000, renotify_after: 300_000 }
    }

    /// Writes a minimal but realistic `~/.claude` tree with one session.
    fn fixture_claude(root: &Path, pid: u32, sid: &str, status: &str) -> PathBuf {
        fixture_session(root, pid, sid, status, None)
    }

    /// As `fixture_claude`, plus the `waitingFor` reason Claude Code writes
    /// beside `"status":"waiting"`. Emitted as a raw JSON field rather than
    /// through a struct so the reader sees exactly what the real writer emits.
    fn fixture_session(
        root: &Path,
        pid: u32,
        sid: &str,
        status: &str,
        waiting_for: Option<&str>,
    ) -> PathBuf {
        let claude = root.join(".claude");
        std::fs::create_dir_all(claude.join("sessions")).expect("sessions dir");
        std::fs::create_dir_all(claude.join("tasks").join(sid)).expect("tasks dir");
        std::fs::create_dir_all(claude.join("projects").join("-home-u-proj"))
            .expect("projects dir");
        let waiting = match waiting_for {
            Some(w) => format!(",\"waitingFor\":\"{w}\""),
            None => String::new(),
        };
        std::fs::write(
            claude.join("sessions").join(format!("{pid}.json")),
            format!(
                "{{\"pid\":{pid},\"sessionId\":\"{sid}\",\"cwd\":\"/home/u/proj\",\
                  \"startedAt\":1000,\"procStart\":\"777\",\"version\":\"2.1.215\",\
                  \"kind\":\"interactive\",\"name\":\"proj-1a\",\"status\":\"{status}\",\
                  \"updatedAt\":2000,\"statusUpdatedAt\":2000{waiting}}}"
            ),
        )
        .expect("session file");
        claude
    }

    #[test]
    fn assemble_produces_facts_for_a_live_fixture_session() {
        let root = tmpdir("app-basic");
        let claude = fixture_claude(&root, 4242, "sid-1", "busy");
        let tree = Box::new(FakeTree::new().alive(4242, "777"));

        let mut app = App::with_parts(claude, th(), tree);
        let facts = app.assemble(None);

        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].pid, 4242);
        assert_eq!(facts[0].session_id, SessionId("sid-1".to_string()));
        assert_eq!(facts[0].name, "proj-1a");
        assert_eq!(facts[0].cwd, "/home/u/proj");
        assert_eq!(facts[0].disk_status, DiskStatus::Busy);
        assert_eq!(facts[0].waiting_for, None, "a busy session waits for nothing");
        assert!(facts[0].session_file_present);
        assert!(facts[0].process_live);
        assert!(!facts[0].tab_focused, "focused_pid() is None in Phase 3");
    }

    #[test]
    fn tick_drives_the_roster_and_exposes_rows() {
        let root = tmpdir("app-tick");
        let claude = fixture_claude(&root, 4242, "sid-1", "busy");
        let tree = Box::new(FakeTree::new().alive(4242, "777"));

        let mut app = App::with_parts(claude, th(), tree);
        app.tick(10_000);

        let rows = app.roster.rows(10_000);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].state, SessionState::Busy);
    }

    #[test]
    fn a_waiting_session_is_blocked_and_stays_blocked() {
        // The end-to-end check on rule 3, from bytes on disk to a rendered
        // state. pid 7857 / "input needed" is the real session observed on
        // 2026-07-19 that produced the correction (spec 3).
        let root = tmpdir("app-waiting");
        let claude = fixture_session(&root, 7857, "sid-w", "waiting", Some("input needed"));
        let tree = Box::new(FakeTree::new().alive(7857, "777"));

        let mut app = App::with_parts(claude, th(), tree);

        let facts = app.assemble(None);
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].disk_status, DiskStatus::Waiting);
        assert_eq!(
            facts[0].waiting_for.as_deref(),
            Some("input needed"),
            "waitingFor must survive the trip: it is the step text of a Blocked row"
        );

        // Rule 3: `disk_status == Waiting` -> Blocked, read straight off the file.
        app.tick(10_000);
        assert_eq!(app.roster.rows(10_000)[0].state, SessionState::Blocked);

        // ...and Blocked is STABLE. Nothing on disk changed and no activity
        // landed, so this second identical tick is far past stall_after
        // (180s) — yet rule 3 outranks the stall rule for exactly as long as
        // Claude is actually waiting. Keying the rule to the file rather than
        // to a one-shot event is what buys that: an event is consumed once,
        // so the tick after it would fall straight through to the stall rule.
        app.tick(200_000);
        assert_eq!(
            app.roster.rows(200_000)[0].state,
            SessionState::Blocked,
            "a second identical tick must still be Blocked, not Stalled"
        );
    }

    #[test]
    fn a_dead_process_still_produces_facts_with_process_live_false() {
        let root = tmpdir("app-dead");
        let claude = fixture_claude(&root, 4242, "sid-1", "busy");
        // Same pid, different procStart: PID reuse, not our session.
        let tree = Box::new(FakeTree::new().alive(4242, "999"));

        let mut app = App::with_parts(claude, th(), tree);
        let facts = app.assemble(None);

        assert_eq!(facts.len(), 1);
        assert!(!facts[0].process_live, "procStart mismatch must read as dead");
    }

    #[test]
    fn tab_focused_is_true_when_the_focused_window_is_an_ancestor() {
        let root = tmpdir("app-focus");
        let claude = fixture_claude(&root, 4242, "sid-1", "idle");
        // claude 4242 -> bash 4200 -> konsole 4100
        let tree = Box::new(
            FakeTree::new()
                .alive(4242, "777")
                .parent(4242, 4200, "bash")
                .parent(4200, 4100, "konsole"),
        );

        let mut app = App::with_parts(claude, th(), tree);

        assert!(!app.assemble(None)[0].tab_focused, "nothing focused");
        assert!(!app.assemble(Some(5555))[0].tab_focused, "an unrelated window");
        assert!(app.assemble(Some(4100))[0].tab_focused, "the owning konsole");
        assert!(app.assemble(Some(4242))[0].tab_focused, "the session process itself");
    }
}
