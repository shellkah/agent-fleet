//! Process-tree access. `/proc` on Linux, a deterministic fake in tests.

#[cfg(test)]
use std::collections::HashMap;

/// Everything the rest of the program needs to know about OS processes.
///
/// Behind a trait because macOS has no `/proc`: the port is an added impl,
/// not a rewrite. Phase 4 uses `ancestors` to walk `claude → bash → konsole`.
pub trait ProcessTree: Send + Sync {
    /// True only if `pid` exists **and** its start time equals `proc_start`.
    ///
    /// Both halves matter. A bare pid check silently rebinds a row to an
    /// unrelated process once the kernel wraps the pid space, and the panel
    /// would then report a stranger's process as a live Claude session.
    fn is_live(&self, pid: u32, proc_start: &str) -> bool;

    /// `(pid, comm)` walking up from `pid`, nearest ancestor first.
    /// Excludes `pid` itself and stops before pid 1.
    fn ancestors(&self, pid: u32) -> Vec<(u32, String)>;
}

/// Bounds the walk so a corrupted `/proc` cannot spin forever.
const MAX_ANCESTORS: usize = 64;

/// Linux implementation, reading `/proc/<pid>/stat` and `/proc/<pid>/status`.
pub struct ProcFs;

impl ProcFs {
    fn read(pid: u32, file: &str) -> Option<String> {
        std::fs::read_to_string(format!("/proc/{pid}/{file}")).ok()
    }
}

/// Field 22 (`starttime`) of a `/proc/<pid>/stat` line.
///
/// Parsed from after the **last** `)`, never by splitting the whole line:
/// field 2 is `comm`, which the kernel writes unquoted and unescaped, so a
/// process named `we (ird) proc` shifts every later field.
fn stat_starttime(stat: &str) -> Option<String> {
    let tail = &stat[stat.rfind(')')? + 1..];
    // The first token after `)` is field 3, so field 22 sits at index 19.
    tail.split_whitespace().nth(19).map(str::to_string)
}

/// Value of a `Key:\tvalue` line in `/proc/<pid>/status`.
fn status_field<'a>(status: &'a str, key: &str) -> Option<&'a str> {
    status
        .lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))
        .map(str::trim)
}

impl ProcessTree for ProcFs {
    fn is_live(&self, pid: u32, proc_start: &str) -> bool {
        let Some(stat) = Self::read(pid, "stat") else {
            return false;
        };
        if proc_start.is_empty() {
            // No recorded start time: degrade to existence. Fidelity drops
            // (pid reuse becomes invisible) rather than every row going red.
            return true;
        }
        stat_starttime(&stat).is_some_and(|actual| actual == proc_start)
    }

    fn ancestors(&self, pid: u32) -> Vec<(u32, String)> {
        let mut out = Vec::new();
        let mut cur = pid;
        for _ in 0..MAX_ANCESTORS {
            let Some(status) = Self::read(cur, "status") else {
                break;
            };
            let Some(ppid) = status_field(&status, "PPid").and_then(|v| v.parse::<u32>().ok())
            else {
                break;
            };
            if ppid <= 1 {
                break;
            }
            let comm = match Self::read(ppid, "status") {
                Some(text) => status_field(&text, "Name").unwrap_or_default().to_string(),
                None => break,
            };
            out.push((ppid, comm));
            cur = ppid;
        }
        out
    }
}

/// Deterministic test double. Never touches the filesystem.
#[cfg(test)]
#[derive(Default)]
pub struct FakeTree {
    /// pid -> recorded start time, in the string form session files use.
    live: HashMap<u32, String>,
    /// child pid -> (parent pid, parent comm)
    parents: HashMap<u32, (u32, String)>,
}

#[cfg(test)]
impl FakeTree {
    pub fn new() -> Self {
        Self::default()
    }

    /// Declares `pid` to exist with start time `proc_start`.
    pub fn alive(mut self, pid: u32, proc_start: &str) -> Self {
        self.live.insert(pid, proc_start.to_string());
        self
    }

    /// Declares `parent` (named `comm`) to be the parent of `child`.
    pub fn parent(mut self, child: u32, parent: u32, comm: &str) -> Self {
        self.parents.insert(child, (parent, comm.to_string()));
        self
    }
}

#[cfg(test)]
impl ProcessTree for FakeTree {
    fn is_live(&self, pid: u32, proc_start: &str) -> bool {
        match self.live.get(&pid) {
            None => false,
            Some(recorded) => proc_start.is_empty() || recorded == proc_start,
        }
    }

    fn ancestors(&self, pid: u32) -> Vec<(u32, String)> {
        let mut out = Vec::new();
        let mut cur = pid;
        for _ in 0..MAX_ANCESTORS {
            let Some((ppid, comm)) = self.parents.get(&cur) else {
                break;
            };
            if *ppid <= 1 {
                break;
            }
            out.push((*ppid, comm.clone()));
            cur = *ppid;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verbatim from `/proc/131419/stat` on the machine this plan was
    /// written against. `procStart` in that session's JSON is "9027978".
    const REAL_STAT: &str = "131419 (claude) S 131044 131419 131044 34823 131419 4194304 713000 1276717 0 57 44726 9429 1810 1212 20 0 41 0 9027978 7910166528 135635 18446744073709551615 28509696 86303136";

    /// Verbatim from `/proc/131419/status`, first lines only.
    const REAL_STATUS: &str = "Name:\tclaude\nUmask:\t0022\nState:\tS (sleeping)\nTgid:\t131419\nNgid:\t0\nPid:\t131419\nPPid:\t131044\nTracerPid:\t0\n";

    #[test]
    fn liveness_requires_both_pid_and_start_time() {
        // pid 131419, procStart "9027978" — a real pair from this machine.
        let tree = FakeTree::new().alive(131419, "9027978");

        // Both halves agree: live.
        assert!(tree.is_live(131419, "9027978"));

        // Half one fails: the pid is simply gone.
        assert!(!tree.is_live(999999, "9027978"));

        // Half two fails: the pid is alive but is now somebody else.
        // Without this check the panel would show a stranger as a session.
        assert!(!tree.is_live(131419, "25859"));
    }

    #[test]
    fn missing_proc_start_degrades_to_pid_existence() {
        let tree = FakeTree::new().alive(131419, "9027978");
        // A session file with no `procStart` costs fidelity (pid reuse
        // becomes invisible) but must not report every row as dead.
        assert!(tree.is_live(131419, ""));
        assert!(!tree.is_live(999999, ""));
    }

    #[test]
    fn ancestors_are_nearest_first_and_stop_before_pid_1() {
        // The real chain on this machine: claude → bash → konsole → systemd.
        let tree = FakeTree::new()
            .parent(131419, 131044, "bash")
            .parent(131044, 131015, "konsole")
            .parent(131015, 2059, "systemd")
            .parent(2059, 1, "systemd");

        let chain = tree.ancestors(131419);
        assert_eq!(
            chain,
            vec![
                (131044, "bash".to_string()),
                (131015, "konsole".to_string()),
                (2059, "systemd".to_string()),
            ]
        );
    }

    #[test]
    fn ancestors_of_an_unknown_pid_is_empty() {
        assert!(FakeTree::new().ancestors(4242).is_empty());
    }

    #[test]
    fn ancestors_terminates_on_a_cycle() {
        let tree = FakeTree::new().parent(10, 20, "a").parent(20, 10, "b");
        assert_eq!(tree.ancestors(10).len(), MAX_ANCESTORS);
    }

    #[test]
    fn stat_starttime_reads_field_22() {
        assert_eq!(stat_starttime(REAL_STAT).as_deref(), Some("9027978"));
    }

    #[test]
    fn stat_starttime_survives_a_comm_containing_spaces_and_parens() {
        // comm is field 2, unquoted, and the kernel does not escape it.
        // Splitting the whole line on whitespace reads the wrong field.
        let stat = "4242 (we (ird) proc) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 555123 999";
        assert_eq!(stat_starttime(stat).as_deref(), Some("555123"));
    }

    #[test]
    fn stat_starttime_on_a_truncated_line_is_none() {
        assert_eq!(stat_starttime("131419 (claude) S 131044 131419").as_deref(), None);
        assert_eq!(stat_starttime("131419 (claude").as_deref(), None);
        assert_eq!(stat_starttime("").as_deref(), None);
    }

    #[test]
    fn status_field_reads_ppid_and_name() {
        assert_eq!(status_field(REAL_STATUS, "PPid"), Some("131044"));
        assert_eq!(status_field(REAL_STATUS, "Name"), Some("claude"));
        assert_eq!(status_field(REAL_STATUS, "Nope"), None);
        assert_eq!(status_field("", "PPid"), None);
    }

    #[test]
    fn procfs_reports_our_own_process_as_live() {
        let pid = std::process::id();
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("read own stat");
        let start = stat_starttime(&stat).expect("own starttime");

        let tree = ProcFs;
        assert!(tree.is_live(pid, &start));
        // Same pid, wrong start time: the pid-reuse guard must reject it.
        assert!(!tree.is_live(pid, "0"));
        // A pid that cannot exist.
        assert!(!tree.is_live(u32::MAX, &start));
    }

    #[test]
    fn procfs_walks_our_own_ancestors_and_terminates() {
        let chain = ProcFs.ancestors(std::process::id());
        assert!(!chain.is_empty(), "the test process must have a parent");
        assert!(chain.len() < MAX_ANCESTORS);
        assert!(chain.iter().all(|(pid, _)| *pid > 1));
        assert!(chain.iter().all(|(_, comm)| !comm.is_empty()));
    }
}
