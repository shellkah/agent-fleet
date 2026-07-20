//! `~/.claude/sessions/*.json` → `Vec<SessionMeta>`, liveness-checked.

use crate::proc::ProcessTree;
use fleet_core::{DiskStatus, Millis, SessionId};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// One `~/.claude/sessions/<pid>.json`, as read.
///
/// Every field but `live` mirrors an on-disk key one-for-one. `live` is the
/// answer to the question the file itself is never trusted for.
#[derive(Clone, Debug)]
pub struct SessionMeta {
    pub pid: u32,
    pub session_id: SessionId,
    pub cwd: PathBuf,
    pub name: String,
    pub started_at: Millis,
    pub proc_start: String,
    pub status: DiskStatus,
    /// The `waitingFor` reason, present only when `status == Waiting`.
    /// Claude Code picks it per dialog, so it is a better step string than
    /// anything this reader could derive: it is rung 0 of the step chain
    /// (Tasks 5–7) and the step text of a `Blocked` row (spec §5 rule 3).
    pub waiting_for: Option<String>,
    pub status_updated_at: Millis,
    pub updated_at: Millis,
    /// `pid` exists **and** `procStart` matches `/proc/<pid>/stat` field 22.
    /// Maps straight onto `Facts.process_live` in Phase 3.
    pub live: bool,
}

/// The wire shape. Every field is optional on purpose: `~/.claude` is
/// another program's implementation detail and carries no compatibility
/// guarantee, so a renamed or dropped key must cost fidelity, never
/// stability. Unknown keys (`version`, `kind`, `nameSource`, …) are ignored.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSession {
    pid: Option<u32>,
    session_id: Option<String>,
    cwd: Option<String>,
    name: Option<String>,
    started_at: Option<Millis>,
    proc_start: Option<String>,
    status: Option<String>,
    waiting_for: Option<String>,
    status_updated_at: Option<Millis>,
    updated_at: Option<Millis>,
}

/// Claude Code's own whitelist, read out of its status writer rather than
/// sampled from live files: `lGg = ["busy","shell","idle","waiting"]`
/// (spec §3). Sampling missed `waiting` once and `shell` twice; the list is
/// the authority. Extend it only alongside a dated entry in the
/// FALSIFICATION LOG that Phase 3's replay test carries.
const KNOWN_STATUSES: [&str; 4] = ["busy", "shell", "idle", "waiting"];

/// Unknown status strings already reported. `watch` runs for days at
/// roughly 1 Hz, so an undeduplicated canary would print the same line tens
/// of thousands of times and stop being read.
static REPORTED_UNKNOWN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// True the first time `raw` is seen, false forever after. Split out from
/// the warning itself so the dedupe has a test that never captures stderr.
fn first_unknown_sighting(raw: &str) -> bool {
    match REPORTED_UNKNOWN.lock() {
        Ok(mut seen) => seen.insert(raw.to_string()),
        // A poisoned lock means another thread panicked mid-insert.
        // Warning twice beats going silent, so say yes.
        Err(_) => true,
    }
}

/// Each of the four whitelisted values to its own variant.
///
/// `Shell` is deliberately **not** folded into `Idle` here. Spec §5 rule 4
/// does that one layer up, and it can only do so if this reader hands the
/// core a value it can tell apart: collapsing them here would make
/// `Shell → Idle` indistinguishable from `Idle → Done`, and typing `!` in
/// any session would raise a false alert thirty seconds later.
///
/// Anything outside the whitelist maps to `Idle` **and warns** — never
/// silently. An unknown value means Claude Code grew a fifth state and this
/// reader has gone stale. The asymmetry is deliberate: a wrong `Idle`
/// surfaces as `Done` (amber, "look at me") within a tick, while a wrong
/// `Busy` hides a session that wants you until the stall timer fires
/// minutes later. Phase 3's replay test asserts this canary fires.
fn parse_status(raw: Option<&str>) -> DiskStatus {
    match raw {
        Some("busy") => DiskStatus::Busy,
        Some("shell") => DiskStatus::Shell,
        Some("idle") => DiskStatus::Idle,
        Some("waiting") => DiskStatus::Waiting,
        Some(other) => {
            if first_unknown_sighting(other) {
                eprintln!(
                    "agent-fleet: unknown session status {other:?} (expected one of \
                     {KNOWN_STATUSES:?}); reading it as idle. Claude Code's status \
                     whitelist has changed — see spec §3."
                );
            }
            DiskStatus::Idle
        }
        // A missing field is an older writer or a torn write, not drift.
        None => DiskStatus::Idle,
    }
}

/// Enumerate `<claude_dir>/sessions/*.json`.
///
/// Never fails. An unreadable directory yields an empty roster; an
/// unparseable or identity-less entry is skipped and its neighbours still
/// load. Results are sorted by pid so callers and tests see a stable order.
pub fn discover(claude_dir: &Path, tree: &dyn ProcessTree) -> Vec<SessionMeta> {
    let Ok(entries) = std::fs::read_dir(claude_dir.join("sessions")) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue; // a directory, or a permissions problem
        };
        let Ok(raw) = serde_json::from_str::<RawSession>(&text) else {
            continue; // torn write caught mid-read: retry next tick
        };
        // pid and sessionId are identity. Without both there is no row.
        let (Some(pid), Some(session_id)) = (raw.pid, raw.session_id) else {
            continue;
        };
        if session_id.is_empty() {
            continue;
        }

        let proc_start = raw.proc_start.unwrap_or_default();
        let live = tree.is_live(pid, &proc_start);
        let updated_at = raw.updated_at.unwrap_or(0);
        let status = parse_status(raw.status.as_deref());
        // `waitingFor` is only meaningful beside `"status":"waiting"`. The
        // writer leaves it absent or null otherwise, but a reason left over
        // from a dialog that has since closed would be worse than none, so
        // it is gated on the status rather than merely copied across.
        let waiting_for = match status {
            DiskStatus::Waiting => raw.waiting_for.filter(|w| !w.trim().is_empty()),
            _ => None,
        };

        out.push(SessionMeta {
            pid,
            session_id: SessionId(session_id),
            cwd: raw.cwd.map(PathBuf::from).unwrap_or_default(),
            name: raw.name.unwrap_or_else(|| format!("pid {pid}")),
            started_at: raw.started_at.unwrap_or(0),
            proc_start,
            status,
            waiting_for,
            status_updated_at: raw.status_updated_at.unwrap_or(updated_at),
            updated_at,
            live,
        });
    }

    out.sort_by_key(|m| m.pid);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::FakeTree;
    use crate::testutil::TempDir;

    /// Verbatim `~/.claude/sessions/131419.json` from a live 2.1.215 install.
    const REAL_BUSY: &str = r#"{"pid":131419,"sessionId":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","startedAt":1784452867509,"procStart":"9027978","version":"2.1.215","peerProtocol":1,"kind":"interactive","entrypoint":"cli","name":"claude-overlay-4f","nameSource":"derived","status":"busy","updatedAt":1784457059237,"statusUpdatedAt":1784457059237}"#;

    /// Verbatim `~/.claude/sessions/14188.json`.
    const REAL_IDLE: &str = r#"{"pid":14188,"sessionId":"60917bcb-c801-4b49-989c-5fa53bae52a4","cwd":"/home/fxxx/projects/theopengrid","startedAt":1784364925452,"procStart":"234057","version":"2.1.214","peerProtocol":1,"kind":"interactive","entrypoint":"cli","name":"theopengrid-4f","nameSource":"derived","status":"idle","updatedAt":1784452731075,"statusUpdatedAt":1784452731075}"#;

    /// Verbatim `~/.claude/sessions/7857.json` — `waiting`, carrying the
    /// `waitingFor` reason the spec's original §3 table never mentioned.
    const REAL_WAITING: &str = r#"{"pid":7857,"sessionId":"0aaff2e7-df0e-450a-823c-a66903e5e37a","cwd":"/home/fxxx/projects/mrtdoku","startedAt":1784364059018,"procStart":"147426","version":"2.1.214","peerProtocol":1,"kind":"interactive","entrypoint":"cli","name":"mrtdoku-9f","nameSource":"derived","status":"waiting","updatedAt":1784456206468,"statusUpdatedAt":1784456206468,"waitingFor":"input needed"}"#;

    /// `~/.claude/sessions/3994.json`. Its `pid`, `name` and `status` are
    /// verbatim from the sweep recorded in `phase-5-notify.md` Task 8 Step 2
    /// — the only sighting of `shell` in a live file, and the value two
    /// separate sampling passes missed. The remaining keys follow the
    /// identical shape every other session file uses.
    const REAL_SHELL: &str = r#"{"pid":3994,"sessionId":"1f5b0c62-9a41-4f8e-9c2d-7b0e5a3d1c44","cwd":"/home/fxxx/projects/fastcull","startedAt":1784361442018,"procStart":"88613","version":"2.1.214","peerProtocol":1,"kind":"interactive","entrypoint":"cli","name":"fastcull-7b","nameSource":"derived","status":"shell","updatedAt":1784455938114,"statusUpdatedAt":1784455938114}"#;

    /// A tree in which every real fixture pid is alive with its real start time.
    fn all_alive() -> FakeTree {
        FakeTree::new()
            .alive(131419, "9027978")
            .alive(14188, "234057")
            .alive(7857, "147426")
            .alive(3994, "88613")
    }

    #[test]
    fn reads_the_real_session_shape_field_for_field() {
        let d = TempDir::new("discover-real");
        d.write("sessions/131419.json", REAL_BUSY);

        let found = discover(d.path(), &all_alive());
        assert_eq!(found.len(), 1);

        let m = &found[0];
        assert_eq!(m.pid, 131419);
        assert_eq!(m.session_id.0, "e5cc6d48-a8c9-4b17-b619-ef3065154ec3");
        assert_eq!(m.cwd, PathBuf::from("/home/fxxx/projects/claude-overlay"));
        assert_eq!(m.name, "claude-overlay-4f");
        assert_eq!(m.started_at, 1_784_452_867_509);
        assert_eq!(m.proc_start, "9027978");
        assert_eq!(m.status, DiskStatus::Busy);
        assert_eq!(m.waiting_for, None, "only a waiting session waits for anything");
        assert_eq!(m.status_updated_at, 1_784_457_059_237);
        assert_eq!(m.updated_at, 1_784_457_059_237);
    }

    // One test per whitelisted value. The whitelist — not observation — is
    // the domain (`lGg`, spec §3): sampling live files missed `waiting`
    // once and `shell` twice, so each of the four is pinned on its own and
    // a regression names the exact value it broke.

    #[test]
    fn the_whitelist_maps_busy_to_busy() {
        assert_eq!(parse_status(Some("busy")), DiskStatus::Busy);
    }

    #[test]
    fn the_whitelist_maps_shell_to_shell() {
        // Never `Idle` at this layer. Spec §5 rule 4 folds `Shell` into
        // `Idle` one layer up, and it can only do that if the reader hands
        // it a distinguishable value; collapsing the two here makes rule 4
        // unwritable and every `!` a false alert thirty seconds later.
        assert_eq!(parse_status(Some("shell")), DiskStatus::Shell);
    }

    #[test]
    fn the_whitelist_maps_idle_to_idle() {
        assert_eq!(parse_status(Some("idle")), DiskStatus::Idle);
    }

    #[test]
    fn the_whitelist_maps_waiting_to_waiting() {
        assert_eq!(parse_status(Some("waiting")), DiskStatus::Waiting);
    }

    #[test]
    fn an_unwhitelisted_status_maps_to_idle_and_warns_once() {
        // A value outside `lGg` means Claude Code grew a fifth state and
        // this reader has gone stale. It must degrade to `Idle` *and* say
        // so — a silent absorb is precisely the failure that produced this
        // correction in the first place.
        assert!(!KNOWN_STATUSES.contains(&"cartwheeling"));
        assert_eq!(parse_status(Some("cartwheeling")), DiskStatus::Idle);

        // The canary fires on first sighting and then shuts up: `watch`
        // runs for days at roughly 1 Hz, and a per-tick warning would bury
        // the log it is supposed to stand out in.
        assert!(
            !first_unknown_sighting("cartwheeling"),
            "parse_status already reported this value once"
        );
        assert!(first_unknown_sighting("somersaulting"), "a new value warns");
        assert!(!first_unknown_sighting("somersaulting"), "but only once");

        // A missing field is not drift — it is an older writer or a torn
        // write, and it degrades quietly.
        assert_eq!(parse_status(None), DiskStatus::Idle);
    }

    #[test]
    fn a_waiting_session_carries_its_reason() {
        // The real observed shape: `waiting` never arrives alone. This
        // string is the step text of the `Blocked` row (spec §5 rule 3),
        // so dropping it here costs the panel everything it can say about
        // a session that is asking for something.
        let d = TempDir::new("discover-waiting");
        d.write("sessions/7857.json", REAL_WAITING);

        let found = discover(d.path(), &all_alive());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].status, DiskStatus::Waiting);
        assert_eq!(found[0].waiting_for.as_deref(), Some("input needed"));
    }

    #[test]
    fn a_shell_session_is_read_as_shell_not_idle() {
        let d = TempDir::new("discover-shell");
        d.write("sessions/3994.json", REAL_SHELL);

        let found = discover(d.path(), &all_alive());
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].status,
            DiskStatus::Shell,
            "folding shell into idle here makes spec §5 rule 4 unwritable"
        );
        assert_eq!(found[0].waiting_for, None);
    }

    #[test]
    fn malformed_and_truncated_entries_are_skipped_and_the_rest_survive() {
        let d = TempDir::new("discover-bad");
        d.write("sessions/131419.json", REAL_BUSY);
        d.write("sessions/14188.json", REAL_IDLE);
        // Torn write, caught mid-key.
        d.write("sessions/900.json", r#"{"pid":900,"sessionId":"#);
        // Truncated: the first 60 bytes of a real file.
        d.write("sessions/901.json", &REAL_BUSY[..60]);
        // Not JSON at all.
        d.write("sessions/902.json", "\u{0}\u{0}\u{0}garbage");
        // An empty file, which a create-then-write race produces.
        d.write("sessions/903.json", "");
        // Wrong extension: never opened.
        d.write("sessions/notes.txt", "ignore me");
        // A directory that happens to end in .json.
        d.mkdir("sessions/weird.json");

        let found = discover(d.path(), &all_alive());
        assert_eq!(
            found.iter().map(|m| m.pid).collect::<Vec<_>>(),
            vec![14188, 131419],
            "results are sorted by pid so tests do not depend on readdir order"
        );
    }

    #[test]
    fn entries_without_identity_are_skipped() {
        let d = TempDir::new("discover-identity");
        d.write("sessions/1.json", r#"{"sessionId":"no-pid-here","status":"busy"}"#);
        d.write("sessions/2.json", r#"{"pid":2,"status":"busy"}"#);
        d.write("sessions/3.json", r#"{"pid":3,"sessionId":"","status":"busy"}"#);
        assert!(discover(d.path(), &FakeTree::new()).is_empty());
    }

    #[test]
    fn missing_optional_fields_degrade_instead_of_failing() {
        let d = TempDir::new("discover-sparse");
        d.write(
            "sessions/77.json",
            r#"{"pid":77,"sessionId":"bbbbbbbb-0000-0000-0000-000000000000"}"#,
        );

        let found = discover(d.path(), &FakeTree::new().alive(77, ""));
        assert_eq!(found.len(), 1);
        let m = &found[0];
        assert_eq!(m.cwd, PathBuf::new());
        assert_eq!(m.name, "pid 77");
        assert_eq!(m.started_at, 0);
        assert_eq!(m.proc_start, "");
        assert_eq!(m.status, DiskStatus::Idle);
        assert_eq!(m.waiting_for, None);
        assert_eq!(m.updated_at, 0);
    }

    #[test]
    fn status_updated_at_falls_back_to_updated_at() {
        let d = TempDir::new("discover-fallback");
        d.write(
            "sessions/78.json",
            r#"{"pid":78,"sessionId":"cccccccc-0000-0000-0000-000000000000","updatedAt":1784457059237}"#,
        );
        let found = discover(d.path(), &FakeTree::new().alive(78, ""));
        assert_eq!(found[0].status_updated_at, 1_784_457_059_237);
    }

    #[test]
    fn a_missing_sessions_directory_yields_an_empty_roster() {
        let d = TempDir::new("discover-empty");
        assert!(discover(d.path(), &FakeTree::new()).is_empty());
        assert!(discover(&d.join("nope"), &FakeTree::new()).is_empty());
    }

    #[test]
    fn a_busy_session_file_with_a_dead_pid_is_not_live() {
        // Half one of the check, in isolation: the pid is simply gone.
        // The file still says "busy" — and is wrong. This is the ordinary
        // case, not the exotic one: crashed sessions leave their file behind.
        let d = TempDir::new("live-dead");
        d.write("sessions/131419.json", REAL_BUSY);

        let found = discover(d.path(), &FakeTree::new()); // nothing alive
        assert_eq!(found.len(), 1, "a dead session must stay on the roster");
        assert_eq!(found[0].status, DiskStatus::Busy, "the file still claims busy");
        assert!(!found[0].live, "but liveness is checked, never trusted");
    }

    #[test]
    fn a_live_pid_with_a_mismatched_proc_start_is_not_live() {
        // Half two of the check, in isolation: pid 131419 exists, but it
        // booted at a different time, so it is a different process that
        // merely inherited the number. Without this half the panel would
        // bind a row to a stranger and report it as a running session.
        let d = TempDir::new("live-reuse");
        d.write("sessions/131419.json", REAL_BUSY); // procStart "9027978"

        let reused = FakeTree::new().alive(131419, "25859");
        let found = discover(d.path(), &reused);
        assert_eq!(found.len(), 1);
        assert!(!found[0].live, "pid reuse must not resurrect the row");
    }

    #[test]
    fn both_halves_agreeing_is_the_only_way_to_be_live() {
        let d = TempDir::new("live-ok");
        d.write("sessions/131419.json", REAL_BUSY);

        let found = discover(d.path(), &FakeTree::new().alive(131419, "9027978"));
        assert!(found[0].live);
    }

    #[test]
    fn liveness_is_independent_of_the_status_field() {
        // An idle-on-disk session that is genuinely running, and a
        // busy-on-disk session that is genuinely dead. Neither field
        // predicts the other.
        let d = TempDir::new("live-orthogonal");
        d.write("sessions/131419.json", REAL_BUSY); // busy, will be dead
        d.write("sessions/14188.json", REAL_IDLE); // idle, will be alive

        let found = discover(d.path(), &FakeTree::new().alive(14188, "234057"));
        let by_pid = |pid: u32| found.iter().find(|m| m.pid == pid).expect("row");

        assert_eq!(by_pid(131419).status, DiskStatus::Busy);
        assert!(!by_pid(131419).live);
        assert_eq!(by_pid(14188).status, DiskStatus::Idle);
        assert!(by_pid(14188).live);
    }

    #[test]
    fn a_session_file_without_proc_start_degrades_to_a_pid_check() {
        let d = TempDir::new("live-noprocstart");
        d.write(
            "sessions/79.json",
            r#"{"pid":79,"sessionId":"dddddddd-0000-0000-0000-000000000000","status":"busy"}"#,
        );

        assert!(discover(d.path(), &FakeTree::new().alive(79, "12345"))[0].live);
        assert!(!discover(d.path(), &FakeTree::new())[0].live);
    }
}
