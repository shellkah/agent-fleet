use std::path::Path;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::Duration;

use anyhow::Context;
use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};

/// How long the watcher must stay quiet before a burst is considered finished.
/// A single Claude Code turn rewrites the session file, a task file and the
/// transcript within a few milliseconds; without this the loop would tick three
/// or four times per turn and re-read every transcript each time.
pub const DEBOUNCE: Duration = Duration::from_millis(150);

pub struct Watcher {
    rx: Receiver<()>,
    /// Held only to keep the inotify thread alive — dropping it stops the watch.
    _inner: RecommendedWatcher,
}

impl Watcher {
    /// Watches the three sources under `claude_dir`. Creates nothing and opens
    /// nothing for writing: `~/.claude` belongs to another program, and
    /// `agent-fleet` keeps no state directory of its own.
    pub fn new(claude_dir: &Path) -> anyhow::Result<Self> {
        let (tx, rx) = channel();
        let mut inner = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if res.is_ok() {
                // A hung-up receiver means the loop has exited; that is not
                // worth crashing the watcher thread over.
                let _ = tx.send(());
            }
        })
        .context("creating inotify watcher")?;

        // `tasks/` and `projects/` do not exist on a fresh install, and
        // `sessions/` disappears when the last session exits. A missing source
        // costs fidelity, never startup: the loop's own TICK_TIMEOUT still
        // fires, so a watcher watching nothing degrades to a poll loop.
        for dir in [
            claude_dir.join("sessions"),
            claude_dir.join("tasks"),
            claude_dir.join("projects"),
        ] {
            if dir.is_dir() {
                let _ = inner.watch(&dir, RecursiveMode::Recursive);
            }
        }

        Ok(Self { rx, _inner: inner })
    }

    /// Blocks until a change is seen or `timeout` elapses. Coalesces bursts.
    /// Returns true if a change occurred.
    pub fn wait(&self, timeout: Duration) -> bool {
        match self.rx.recv_timeout(timeout) {
            Ok(()) => {
                // Swallow the rest of the burst: keep draining until the
                // filesystem has been quiet for DEBOUNCE.
                while self.rx.recv_timeout(DEBOUNCE).is_ok() {}
                true
            }
            Err(RecvTimeoutError::Timeout) => false,
            Err(RecvTimeoutError::Disconnected) => {
                // The watcher thread died. Degrade to a plain poll loop rather
                // than spinning a core at 100%.
                std::thread::sleep(timeout);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::tmpdir;

    #[test]
    fn new_succeeds_when_the_optional_claude_subdirs_are_missing() {
        let root = tmpdir("watch-bare");
        let claude = root.join(".claude");
        std::fs::create_dir_all(&claude).expect("claude dir");

        // No sessions/, tasks/ or projects/ at all — a fresh install.
        let w = Watcher::new(&claude);
        assert!(w.is_ok(), "a missing source costs fidelity, never startup");
    }

    #[test]
    fn new_creates_nothing_on_disk() {
        let root = tmpdir("watch-readonly");
        let claude = root.join(".claude");
        std::fs::create_dir_all(claude.join("sessions")).expect("sessions dir");

        let _w = Watcher::new(&claude).expect("watcher");

        let mut entries: Vec<String> = std::fs::read_dir(&claude)
            .expect("read claude dir")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        assert_eq!(
            entries,
            vec!["sessions".to_string()],
            "agent-fleet is read-only on ~/.claude and keeps no state dir"
        );
    }

    #[test]
    fn wait_returns_false_when_nothing_changes() {
        let root = tmpdir("watch-quiet");
        let claude = root.join(".claude");
        std::fs::create_dir_all(claude.join("sessions")).expect("sessions dir");

        let w = Watcher::new(&claude).expect("watcher");
        assert!(!w.wait(Duration::from_millis(300)));
    }

    #[test]
    fn wait_returns_true_after_a_session_file_is_written() {
        let root = tmpdir("watch-write");
        let claude = root.join(".claude");
        let sessions = claude.join("sessions");
        std::fs::create_dir_all(&sessions).expect("sessions dir");

        let w = Watcher::new(&claude).expect("watcher");
        std::fs::write(sessions.join("999.json"), "{}").expect("write");

        assert!(w.wait(Duration::from_secs(3)));
    }

    #[test]
    fn wait_returns_true_after_a_transcript_is_appended() {
        let root = tmpdir("watch-transcript");
        let claude = root.join(".claude");
        let projects = claude.join("projects").join("-home-u-proj");
        std::fs::create_dir_all(&projects).expect("projects dir");

        let w = Watcher::new(&claude).expect("watcher");
        std::fs::write(projects.join("s.jsonl"), "{}\n").expect("write");

        assert!(w.wait(Duration::from_secs(3)), "projects/ is watched recursively");
    }

    #[test]
    fn a_burst_of_writes_coalesces_into_a_single_wakeup() {
        let root = tmpdir("watch-burst");
        let claude = root.join(".claude");
        let projects = claude.join("projects").join("-home-u-proj");
        std::fs::create_dir_all(&projects).expect("projects dir");
        std::fs::create_dir_all(claude.join("sessions")).expect("sessions dir");
        std::fs::create_dir_all(claude.join("tasks")).expect("tasks dir");

        let w = Watcher::new(&claude).expect("watcher");

        // One Claude Code turn: session file, task file and transcript all
        // rewritten within a few milliseconds of each other.
        for i in 0..20 {
            std::fs::write(claude.join("sessions").join("1.json"), format!("{{\"n\":{i}}}"))
                .expect("session write");
            std::fs::write(projects.join("s.jsonl"), format!("line {i}\n")).expect("tx write");
            std::fs::write(claude.join("tasks").join("t.json"), format!("{{\"n\":{i}}}"))
                .expect("task write");
        }

        let mut wakeups = 0;
        for _ in 0..5 {
            if w.wait(Duration::from_millis(400)) {
                wakeups += 1;
            }
        }

        assert!(wakeups >= 1, "the burst produced no wakeup at all");
        assert!(
            wakeups <= 2,
            "60 writes must coalesce into one wakeup (plus at most one straggler), got {wakeups}"
        );
    }
}
