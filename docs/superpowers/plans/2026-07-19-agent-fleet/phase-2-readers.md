# agent-fleet Phase 2 — Readers: `~/.claude` → liveness-checked session facts

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans. Steps use `- [ ]`. Canonical types in [README.md](README.md). **Depends on Phase 1.**

**Goal:** Turn the `~/.claude` directory into `Vec<SessionMeta>` + per-session `Activity` — every row liveness-checked against `/proc`, every current step resolved through the five-rung fallback chain, every transcript read incrementally and never whole.

**Architecture:** Three modules in the `agent-fleet` binary crate. `proc` puts the OS behind the `ProcessTree` trait (`ProcFs` for Linux, `FakeTree` for tests) so liveness is injectable and macOS is an added impl rather than a rewrite. `discovery` parses `sessions/*.json` into `SessionMeta` and asks `ProcessTree` — never the file — whether the process exists. `activity` holds a byte offset per session, reads only the delta, and resolves the current step. All three degrade on bad input; none of them can panic.

**Tech Stack:** Rust 2024, serde + serde_json (tolerant all-`Option` wire structs), `std::fs` / `std::io::Seek`. No `tempfile` — tests use a hand-rolled `TempDir`. Fixtures are verbatim copies of real files from a Claude Code 2.1.215 install.

---

## Ground truth for this phase

Everything below was read off a live install before this plan was written. Fixtures must match it exactly.

**`~/.claude/sessions/<pid>.json`** — one file per session, no trailing newline:

```json
{"pid":131419,"sessionId":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","startedAt":1784452867509,"procStart":"9027978","version":"2.1.215","peerProtocol":1,"kind":"interactive","entrypoint":"cli","name":"claude-overlay-4f","nameSource":"derived","status":"busy","updatedAt":1784457059237,"statusUpdatedAt":1784457059237}
```

**`status` is four-valued, and sampling found only half of it.** The spec's §3 table originally said only `busy`/`idle` are ever written. That was wrong twice over: the first sweep of live files saw `busy`/`idle`, a second sweep added `waiting`, and `shell` surfaced only when a session happened to be sitting at a shell prompt. A `waiting` row looks like this —

```json
{"pid":7857,...,"status":"waiting","updatedAt":1784456206468,"statusUpdatedAt":1784456206468,"waitingFor":"input needed"}
```

— but no amount of further sampling would have terminated. What terminated it was reading the writer's own validator, which checks every value against an explicit list before writing it (spec §3):

```js
lGg = ["busy", "shell", "idle", "waiting"];
```

**That whitelist is the authoritative domain — four values, no more.** The spec and the canonical types have been corrected accordingly (spec §3 "Correction"; README `DiskStatus`): `DiskStatus` is **four**-valued, and `SessionMeta`/`Facts` carry `waiting_for`.

```rust
pub enum DiskStatus { Busy, Shell, Idle, Waiting }
```

Two of the four matter far beyond a parse arm:

- **`waiting` *is* the `Blocked` signal.** `Blocked` is readable straight from the filesystem, arrives with a ready-made reason string in `waitingFor`, and is *stable* rather than surviving a single tick (spec §5 rule 3). The hook layer that existed to work around its supposed absence is cut entirely, and `agent-fleet` never writes to `~/.claude`.
- **`shell` must not be folded into `idle` here.** It means the user has dropped that session to a shell and is sitting *in* it. Spec §5 rule 4 short-circuits `Shell → Idle` and never lets it reach `Done` — otherwise typing `!` in any session raises a false alert thirty seconds later. Rule 4 is only expressible if this reader hands the core a value it can tell apart, so `Shell` survives as its own variant all the way out of `discover`.

`parse_status` therefore maps `"busy"` → `Busy`, `"shell"` → `Shell`, `"idle"` → `Idle`, `"waiting"` → `Waiting`, and **any other value** → `Idle` *plus a warning log* — never silently. An unknown value means Claude Code grew a fifth state and this reader has gone stale; a wrong `Idle` merely shows an extra amber row for one tick, whereas a wrong `Busy` would hide the session until the stall timer. Phase 3's replay test asserts the canary fires.

`waitingFor` is parsed into `SessionMeta::waiting_for` and becomes the step text for a blocked row — **rung 0**, above every rung of the normal fallback chain.

**`/proc/<pid>/stat`** — field 22 equals `procStart` exactly:

```
131419 (claude) S 131044 131419 131044 34823 131419 4194304 713000 1276717 0 57 44726 9429 1810 1212 20 0 41 0 9027978 7910166528 ...
```

Field 2 is `comm`, unquoted and free to contain spaces and `)`. Field 22 must be counted from after the **last** `)`, never by splitting the whole line.

**`~/.claude/tasks/<sessionId>/`** — `1.json` … `10.json`, unpadded, plus non-JSON siblings `.lock` (0 B) and `.highwatermark` (contains a bare integer). Task files have no trailing newline:

```json
{
  "id": "8",
  "subject": "Transition to implementation",
  "description": "Invoke writing-plans skill to create the implementation plan",
  "activeForm": "Transitioning to implementation planning",
  "status": "in_progress",
  "blocks": [],
  "blockedBy": []
}
```

A task directory can exist and contain **no** `.json` files at all (observed on a live `busy` session) — rung 1 must fall through, not fail.

**`~/.claude/projects/<enc-cwd>/<sessionId>.jsonl`** — cwd with `/` → `-`, e.g. `/home/fxxx/projects/claude-overlay` → `-home-fxxx-projects-claude-overlay`. Observed size: **1.8 MB**. The directory also holds a `<sessionId>/` subdirectory and a `memory/` sibling, so the lookup targets the exact filename.

Line `type` values observed: `assistant`, `user`, `attachment`, `file-history-delta`, `last-prompt`, `ai-title`, `mode`, `permission-mode`. **The last line of a live transcript is frequently a metadata line with no `timestamp`**, which is why `last_at` comes from mtime, not from parsed timestamps. Assistant lines carry `message.content[]` blocks of type `tool_use` (`name`, `input`) or `text`. Tool names seen in one session: `Bash`, `TaskUpdate`, `TaskCreate`, `AskUserQuestion`, `Write`, `Agent`, `Edit`, `ToolSearch`, `DesignSync`, `Read`, `Skill` — the detail key is probed, not matched per tool.

---

### Task 1: `ProcessTree` trait, `FakeTree`, and the temp-dir test helper

**Files:**
- Create: `agent-fleet/src/proc.rs`
- Create: `agent-fleet/src/testutil.rs`
- Modify: `agent-fleet/src/main.rs`
- Test: inline `#[cfg(test)] mod tests` in both new files

**Interfaces:**
- `Consumes:` nothing from Phase 1 (this task is standalone)
- `Produces:`
  ```rust
  pub trait ProcessTree: Send + Sync {
      fn is_live(&self, pid: u32, proc_start: &str) -> bool;
      fn ancestors(&self, pid: u32) -> Vec<(u32, String)>;
  }
  pub struct FakeTree { /* cfg(test) */ }
  impl FakeTree {
      pub fn new() -> Self;
      pub fn alive(self, pid: u32, proc_start: &str) -> Self;
      pub fn parent(self, child: u32, parent: u32, comm: &str) -> Self;
  }
  // testutil
  pub struct TempDir;
  impl TempDir {
      pub fn new(tag: &str) -> Self;
      pub fn path(&self) -> &Path;
      pub fn join(&self, rel: &str) -> PathBuf;
      pub fn write(&self, rel: &str, contents: &str) -> PathBuf;
      pub fn append(&self, rel: &str, contents: &str) -> PathBuf;
      pub fn mkdir(&self, rel: &str) -> PathBuf;
  }
  ```

> Dead-code warnings are expected from here until Task 8 wires the modules into `main`. `cargo test` stays green throughout; `cargo clippy -- -D warnings` is asserted at Task 8, which is the phase's green gate.

- [ ] **Step 1: Write the temp-dir helper and its self-test**

  Create `agent-fleet/src/testutil.rs`. This helper is used by every filesystem test in Tasks 3–8; it is shown in full once, here.

  ```rust
  //! Test-only helpers. Never compiled into the shipping binary.
  //!
  //! Hand-rolled rather than pulling in `tempfile`: `agent-fleet` keeps its
  //! non-dev dependency tree minimal, and this is thirty lines.

  use std::path::{Path, PathBuf};
  use std::sync::atomic::{AtomicU64, Ordering};

  static SEQ: AtomicU64 = AtomicU64::new(0);

  /// A uniquely-named directory under the system temp dir, removed on drop.
  ///
  /// Unique across concurrent test threads (atomic counter), across
  /// concurrent `cargo test` runs (pid), and across reruns (nanos).
  pub struct TempDir {
      path: PathBuf,
  }

  impl TempDir {
      pub fn new(tag: &str) -> Self {
          let seq = SEQ.fetch_add(1, Ordering::Relaxed);
          let nanos = std::time::SystemTime::now()
              .duration_since(std::time::UNIX_EPOCH)
              .map(|d| d.as_nanos())
              .unwrap_or(0);
          let path = std::env::temp_dir().join(format!(
              "agent-fleet-{tag}-{}-{nanos}-{seq}",
              std::process::id()
          ));
          std::fs::create_dir_all(&path).expect("create temp dir");
          Self { path }
      }

      pub fn path(&self) -> &Path {
          &self.path
      }

      /// Absolute path to `rel` inside this dir. Creates nothing.
      pub fn join(&self, rel: &str) -> PathBuf {
          self.path.join(rel)
      }

      /// Creates parent directories, then writes `contents`.
      pub fn write(&self, rel: &str, contents: &str) -> PathBuf {
          let p = self.join(rel);
          if let Some(parent) = p.parent() {
              std::fs::create_dir_all(parent).expect("create parent dir");
          }
          std::fs::write(&p, contents).expect("write fixture");
          p
      }

      /// Appends to `rel`, creating it if absent. Models a live writer.
      pub fn append(&self, rel: &str, contents: &str) -> PathBuf {
          use std::io::Write;
          let p = self.join(rel);
          if let Some(parent) = p.parent() {
              std::fs::create_dir_all(parent).expect("create parent dir");
          }
          let mut f = std::fs::OpenOptions::new()
              .create(true)
              .append(true)
              .open(&p)
              .expect("open for append");
          f.write_all(contents.as_bytes()).expect("append fixture");
          p
      }

      pub fn mkdir(&self, rel: &str) -> PathBuf {
          let p = self.join(rel);
          std::fs::create_dir_all(&p).expect("create dir");
          p
      }
  }

  impl Drop for TempDir {
      fn drop(&mut self) {
          let _ = std::fs::remove_dir_all(&self.path);
      }
  }

  #[cfg(test)]
  mod tests {
      use super::*;

      #[test]
      fn temp_dirs_are_unique_and_exist() {
          let a = TempDir::new("unique");
          let b = TempDir::new("unique");
          assert_ne!(a.path(), b.path());
          assert!(a.path().is_dir());
          assert!(b.path().is_dir());
      }

      #[test]
      fn write_creates_parents_and_append_extends() {
          let d = TempDir::new("write");
          d.write("sessions/1.json", "{}");
          assert_eq!(std::fs::read_to_string(d.join("sessions/1.json")).unwrap(), "{}");
          d.append("sessions/1.json", "\nmore");
          assert_eq!(
              std::fs::read_to_string(d.join("sessions/1.json")).unwrap(),
              "{}\nmore"
          );
      }

      #[test]
      fn drop_removes_the_directory() {
          let path = {
              let d = TempDir::new("drop");
              d.write("a/b.txt", "x");
              d.path().to_path_buf()
          };
          assert!(!path.exists());
      }
  }
  ```

  Declare the modules in `agent-fleet/src/main.rs` — add these lines above `fn main` (if Phase 1 put its module declarations in `src/lib.rs`, add them there instead):

  ```rust
  mod proc;
  #[cfg(test)]
  mod testutil;
  ```

- [ ] **Step 2: Run the helper tests and watch them fail to compile**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet testutil
  ```

  Expected failure: `error[E0583]: file not found for module 'proc'` — `proc.rs` is declared but does not exist yet.

- [ ] **Step 3: Write the trait, `FakeTree`, and their tests**

  Create `agent-fleet/src/proc.rs`:

  ```rust
  //! Process-tree access. `/proc` on Linux, a deterministic fake in tests.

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
  }
  ```

- [ ] **Step 4: Run the tests and watch them fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet proc::
  ```

  Expected failure at this point: none of the above — the code and tests land together and this run should already be green. If it is not, the failure is real. Confirm the count instead:

  ```
  running 5 tests
  test proc::tests::liveness_requires_both_pid_and_start_time ... ok
  ...
  test result: ok. 5 passed
  ```

  If `cargo test -p agent-fleet testutil` from Step 2 is still failing, that is the real signal to chase.

- [ ] **Step 5: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add -A && git commit -m "phase-2: ProcessTree trait, FakeTree double, hand-rolled TempDir test helper"
  ```

---

### Task 2: `ProcFs` — reading real `/proc`

**Files:**
- Modify: `agent-fleet/src/proc.rs`
- Test: inline `#[cfg(test)] mod tests` in `agent-fleet/src/proc.rs`

**Interfaces:**
- `Consumes:` `ProcessTree` (Task 1)
- `Produces:`
  ```rust
  pub struct ProcFs;
  impl ProcessTree for ProcFs { /* … */ }
  fn stat_starttime(stat: &str) -> Option<String>;      // field 22
  fn status_field<'a>(status: &'a str, key: &str) -> Option<&'a str>;
  ```

- [ ] **Step 1: Write the parser tests**

  Add to the `mod tests` block in `agent-fleet/src/proc.rs`:

  ```rust
      /// Verbatim from `/proc/131419/stat` on the machine this plan was
      /// written against. `procStart` in that session's JSON is "9027978".
      const REAL_STAT: &str = "131419 (claude) S 131044 131419 131044 34823 131419 4194304 713000 1276717 0 57 44726 9429 1810 1212 20 0 41 0 9027978 7910166528 135635 18446744073709551615 28509696 86303136";

      /// Verbatim from `/proc/131419/status`, first lines only.
      const REAL_STATUS: &str = "Name:\tclaude\nUmask:\t0022\nState:\tS (sleeping)\nTgid:\t131419\nNgid:\t0\nPid:\t131419\nPPid:\t131044\nTracerPid:\t0\n";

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
  ```

- [ ] **Step 2: Run and watch it fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet proc::
  ```

  Expected failure:
  ```
  error[E0425]: cannot find function `stat_starttime` in this scope
  error[E0425]: cannot find function `status_field` in this scope
  error[E0422]: cannot find struct, variant or union type `ProcFs` in this scope
  ```

- [ ] **Step 3: Implement `ProcFs`**

  Insert into `agent-fleet/src/proc.rs`, after the `MAX_ANCESTORS` constant and before `FakeTree`:

  ```rust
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
  ```

- [ ] **Step 4: Run and watch it pass**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet proc::
  ```

  Expected: `test result: ok. 11 passed; 0 failed`.

- [ ] **Step 5: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add -A && git commit -m "phase-2: ProcFs reads /proc stat field 22 past the comm parens, and PPid"
  ```

---

### Task 3: `discover()` — tolerant session enumeration

**Files:**
- Create: `agent-fleet/src/discovery.rs`
- Modify: `agent-fleet/src/main.rs`, `agent-fleet/Cargo.toml`
- Test: inline `#[cfg(test)] mod tests` in `agent-fleet/src/discovery.rs`

**Interfaces:**
- `Consumes:` `fleet_core::{DiskStatus, Millis, SessionId}` (Phase 1); `crate::proc::{ProcessTree, FakeTree}` (Tasks 1–2); `crate::testutil::TempDir` (Task 1)
- `Produces:`
  ```rust
  pub struct SessionMeta {
      pub pid: u32,
      pub session_id: SessionId,
      pub cwd: std::path::PathBuf,
      pub name: String,
      pub started_at: Millis,
      pub proc_start: String,
      pub status: DiskStatus,
      pub waiting_for: Option<String>,   // see note below
      pub status_updated_at: Millis,
      pub updated_at: Millis,
      pub live: bool,                    // see note below
  }
  pub fn discover(claude_dir: &Path, tree: &dyn ProcessTree) -> Vec<SessionMeta>;
  ```

> **All eleven fields are canonical** — the README lists exactly these names and types, and none of them may be renamed or dropped. Two are worth a sentence each. `waiting_for` carries the `waitingFor` reason string; it is the step text of a `Blocked` row (spec §5 rule 3) and rung 0 of the step chain built in Tasks 5–7, so losing it costs the panel the only thing it can say about a session that is asking for something. `live` exists because `Facts.process_live` must be able to be `false` — spec §5 rule 2 is `!process_live → Failed`, so a crashed session has to survive discovery rather than be filtered out of it. Without the field, `discover`'s `tree` parameter has nothing to do and `Failed` becomes unreachable. Phase 3 maps `SessionMeta.live → Facts.process_live` and `SessionMeta.waiting_for → Facts.waiting_for` directly.

- [ ] **Step 1: Add `serde_json`**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo add serde_json@1 -p agent-fleet && cargo add serde@1 --features derive -p agent-fleet
  ```

  (`serde` may already be present from Phase 1's `config`; `cargo add` is idempotent and will just confirm the feature.)

- [ ] **Step 2: Write the discovery tests**

  Create `agent-fleet/src/discovery.rs` containing **only** the test module for now:

  ```rust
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
  }
  ```

  Declare the module in `agent-fleet/src/main.rs`:

  ```rust
  mod discovery;
  ```

- [ ] **Step 3: Run and watch it fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet discovery::
  ```

  Expected failure:
  ```
  error[E0425]: cannot find function `discover` in this scope
  error[E0425]: cannot find function `parse_status` in this scope
  error[E0425]: cannot find function `first_unknown_sighting` in this scope
  error[E0425]: cannot find value `KNOWN_STATUSES` in this scope
  error[E0412]: cannot find type `PathBuf` in this scope
  error[E0433]: failed to resolve: use of undeclared type `DiskStatus`
  ```

- [ ] **Step 4: Implement `discover`**

  Prepend to `agent-fleet/src/discovery.rs`, above the test module:

  ```rust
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
  ```

- [ ] **Step 5: Run and watch it pass**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet discovery::
  ```

  Expected: `test result: ok. 13 passed; 0 failed`.

- [ ] **Step 6: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add -A && git commit -m "phase-2: discover() enumerates sessions/*.json, all four whitelisted statuses plus waitingFor"
  ```

---

### Task 4: Liveness is checked, never trusted

**Files:**
- Modify: `agent-fleet/src/discovery.rs` (tests only — `discover` already calls `tree.is_live`)
- Test: inline `#[cfg(test)] mod tests` in `agent-fleet/src/discovery.rs`

**Interfaces:**
- `Consumes:` `discover` (Task 3), `FakeTree` (Task 1)
- `Produces:` no new API — this task pins the behaviour that makes `SessionMeta.live` trustworthy

> This is the single most important behaviour in the phase. Spec §10: *stale session files are normal* — a real `fastcull` entry read `"busy"` with an `updatedAt` hours old. The tests below exercise the two halves of the check **independently**, so a regression that drops either half fails loudly.

- [ ] **Step 1: Write the liveness tests**

  Add to the `mod tests` block in `agent-fleet/src/discovery.rs`:

  ```rust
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
  ```

- [ ] **Step 2: Run and watch them pass, then break the check deliberately to prove they bite**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet discovery::
  ```

  Expected: `test result: ok. 18 passed; 0 failed`.

  Now temporarily weaken `ProcFs`-independent behaviour by editing `FakeTree::is_live` in `agent-fleet/src/proc.rs` to ignore the start time:

  ```rust
          fn is_live(&self, pid: u32, _proc_start: &str) -> bool {
              self.live.contains_key(&pid)
          }
  ```

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet discovery::
  ```

  Expected failure — this is the point of the exercise:
  ```
  ---- discovery::tests::a_live_pid_with_a_mismatched_proc_start_is_not_live stdout ----
  assertion failed: !found[0].live: pid reuse must not resurrect the row
  ```

  Revert that edit (restore the `match self.live.get(&pid)` body from Task 1) and re-run to green.

- [ ] **Step 3: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add -A && git commit -m "phase-2: pin liveness semantics - pid AND procStart, both halves tested alone"
  ```

---

### Task 5: `ActivityReader` — incremental transcript reads

**Files:**
- Create: `agent-fleet/src/activity.rs`
- Modify: `agent-fleet/src/main.rs`
- Test: inline `#[cfg(test)] mod tests` in `agent-fleet/src/activity.rs`

**Interfaces:**
- `Consumes:` `crate::discovery::SessionMeta` (Task 3); `fleet_core::{DiskStatus, Millis, SessionId}` (Phase 1); `crate::testutil::TempDir` (Task 1)
- `Produces:`
  ```rust
  #[derive(Clone, Debug, Default)]
  pub struct Activity { pub step: String, pub last_at: Millis }

  pub struct ActivityReader { /* HashMap<SessionId, u64> byte offsets */ }
  impl ActivityReader {
      pub fn new(claude_dir: PathBuf) -> Self;
      pub fn read(&mut self, meta: &SessionMeta) -> Activity;
  }
  ```

> This task builds the delta machinery plus the two ends of the step chain — rung 0 (`waiting_for`) and rung 4 (the bare status). Both read `SessionMeta` alone and need none of the transcript machinery, so they land here; Tasks 6 and 7 fill in rungs 1–3 between them. Splitting it this way keeps each test honest: here the assertions are about *bytes* and about metadata, not about transcript meaning.

- [ ] **Step 1: Write the incremental-read tests**

  Create `agent-fleet/src/activity.rs` containing only the test module:

  ```rust
  #[cfg(test)]
  mod tests {
      use super::*;
      use crate::testutil::TempDir;

      const SID: &str = "e5cc6d48-a8c9-4b17-b619-ef3065154ec3";
      const CWD: &str = "/home/fxxx/projects/claude-overlay";
      /// `<enc-cwd>` for CWD: every `/` becomes `-`.
      const ENC: &str = "-home-fxxx-projects-claude-overlay";

      /// Real metadata layout for the fixture session.
      fn meta(status: DiskStatus) -> SessionMeta {
          SessionMeta {
              pid: 131419,
              session_id: SessionId(SID.to_string()),
              cwd: PathBuf::from(CWD),
              name: "claude-overlay-4f".to_string(),
              started_at: 1_784_452_867_509,
              proc_start: "9027978".to_string(),
              status,
              waiting_for: None,
              status_updated_at: 1_784_457_059_237,
              updated_at: 1_784_457_059_237,
              live: true,
          }
      }

      /// The same session holding a dialog open. `status == Waiting` arrives
      /// with its reason in the real files, so the fixture does too.
      fn meta_waiting(reason: &str) -> SessionMeta {
          SessionMeta {
              waiting_for: Some(reason.to_string()),
              ..meta(DiskStatus::Waiting)
          }
      }

      fn transcript_rel() -> String {
          format!("projects/{ENC}/{SID}.jsonl")
      }

      /// Verbatim first line of a real transcript: metadata, not a message.
      const META_LINE: &str = r#"{"type":"last-prompt","leafUuid":"ff22a9c2-dc82-4ad9-81a4-08888508de8e","sessionId":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3"}"#;

      #[test]
      fn falls_back_to_the_bare_disk_status_when_nothing_else_is_known() {
          let d = TempDir::new("act-status");
          d.write(&transcript_rel(), &format!("{META_LINE}\n"));

          // Rung 4, once per whitelisted value. `Shell` and `Waiting` are as
          // real as the other two (spec §3 `lGg`) and must print as
          // themselves rather than collapsing into `Idle`.
          let mut r = ActivityReader::new(d.path().to_path_buf());
          assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Busy");
          assert_eq!(r.read(&meta(DiskStatus::Shell)).step, "Shell");
          assert_eq!(r.read(&meta(DiskStatus::Idle)).step, "Idle");
          // A `Waiting` session with no reason recorded is the degenerate
          // case: rung 0 has nothing to say and the chain falls all the way
          // through rather than printing an empty step.
          assert_eq!(r.read(&meta(DiskStatus::Waiting)).step, "Waiting");
      }

      #[test]
      fn a_waiting_session_shows_its_reason_instead_of_the_bare_status() {
          // Rung 0. `waitingFor` is chosen by Claude Code per dialog, so it
          // names the specific thing the session is stuck on — nothing any
          // lower rung can derive comes close, which is why it sits on top.
          let d = TempDir::new("act-rung0");
          d.write(&transcript_rel(), &format!("{META_LINE}\n"));

          let mut r = ActivityReader::new(d.path().to_path_buf());
          assert_eq!(r.read(&meta_waiting("input needed")).step, "input needed");
          assert_eq!(
              r.read(&meta_waiting("sandbox request")).step,
              "sandbox request"
          );
      }

      #[test]
      fn a_missing_transcript_is_not_an_error() {
          let d = TempDir::new("act-missing");
          d.mkdir("projects");
          let mut r = ActivityReader::new(d.path().to_path_buf());
          let a = r.read(&meta(DiskStatus::Busy));
          assert_eq!(a.step, "Busy");
          assert_eq!(a.last_at, 1_784_457_059_237, "falls back to updatedAt");
      }

      #[test]
      fn a_partial_line_is_not_consumed_and_the_offset_does_not_move() {
          let d = TempDir::new("act-partial");
          let rel = transcript_rel();
          d.write(&rel, &format!("{META_LINE}\n"));

          let mut r = ActivityReader::new(d.path().to_path_buf());
          let m = meta(DiskStatus::Busy);
          r.read(&m);
          let after_complete = r.offset_of(&m.session_id).expect("offset");
          assert_eq!(after_complete, META_LINE.len() as u64 + 1);

          // A writer is mid-line: bytes are on disk with no terminating \n.
          d.append(&rel, r#"{"type":"assistant","message":{"cont"#);
          r.read(&m);
          assert_eq!(
              r.offset_of(&m.session_id),
              Some(after_complete),
              "the offset must not advance into an unterminated line"
          );

          // The writer finishes the line.
          d.append(&rel, "ent\":[]}}\n");
          r.read(&m);
          let after_finish = r.offset_of(&m.session_id).expect("offset");
          assert!(after_finish > after_complete, "now the line is complete");
          assert_eq!(
              after_finish,
              std::fs::metadata(d.join(&rel)).unwrap().len(),
              "the whole file is consumed once every line is terminated"
          );
      }

      #[test]
      fn a_shrunk_transcript_resets_the_offset_to_zero() {
          let d = TempDir::new("act-shrink");
          let rel = transcript_rel();
          let long = format!("{META_LINE}\n").repeat(20);
          d.write(&rel, &long);

          let mut r = ActivityReader::new(d.path().to_path_buf());
          let m = meta(DiskStatus::Busy);
          r.read(&m);
          assert_eq!(r.offset_of(&m.session_id), Some(long.len() as u64));

          // Rotated: a fresh, shorter file at the same path.
          let short = format!("{META_LINE}\n");
          d.write(&rel, &short);
          r.read(&m);
          assert_eq!(
              r.offset_of(&m.session_id),
              Some(short.len() as u64),
              "a file shorter than the offset restarts from 0 and re-reads it"
          );
      }

      #[test]
      fn a_transcript_with_no_newline_at_all_consumes_nothing() {
          let d = TempDir::new("act-nonewline");
          d.write(&transcript_rel(), META_LINE); // no trailing \n

          let mut r = ActivityReader::new(d.path().to_path_buf());
          let m = meta(DiskStatus::Busy);
          r.read(&m);
          assert_eq!(r.offset_of(&m.session_id), Some(0));
      }

      #[test]
      fn first_sight_seeds_near_the_end_instead_of_reading_the_whole_file() {
          let d = TempDir::new("act-seed");
          let rel = transcript_rel();

          // Well over TAIL_SEED bytes of filler, so byte 0 is out of reach.
          let filler = format!(
              r#"{{"type":"mode","mode":"normal","sessionId":"{SID}"}}"#
          );
          let mut body = String::new();
          while body.len() < (TAIL_SEED as usize) * 2 {
              body.push_str(&filler);
              body.push('\n');
          }
          d.write(&rel, &body);

          let mut r = ActivityReader::new(d.path().to_path_buf());
          let m = meta(DiskStatus::Busy);
          r.read(&m);

          let len = std::fs::metadata(d.join(&rel)).unwrap().len();
          assert_eq!(
              r.offset_of(&m.session_id),
              Some(len),
              "after the first read the offset sits at EOF"
          );
          // The seek skipped most of the file rather than reading it.
          assert!(len > TAIL_SEED * 2 - 200);
      }

      #[test]
      fn last_at_is_the_newest_mtime_across_transcript_and_tasks() {
          let d = TempDir::new("act-mtime");
          d.write(&transcript_rel(), &format!("{META_LINE}\n"));
          d.write(&format!("tasks/{SID}/1.json"), "{}");

          let mut r = ActivityReader::new(d.path().to_path_buf());
          let a = r.read(&meta(DiskStatus::Busy));

          // Fixtures were written just now, so last_at must be recent and
          // must not be the (much older) updatedAt from the session file.
          let now = std::time::SystemTime::now()
              .duration_since(std::time::UNIX_EPOCH)
              .unwrap()
              .as_millis() as u64;
          assert!(a.last_at > 1_784_457_059_237, "mtime beats updatedAt");
          assert!(a.last_at <= now + 1000);
      }

      #[test]
      fn the_transcript_is_found_by_scan_when_the_cwd_encoding_does_not_match() {
          // The `/` → `-` encoding is undocumented. If it ever drifts, the
          // reader must still find `<sessionId>.jsonl` under projects/*.
          let d = TempDir::new("act-scan");
          d.write(
              &format!("projects/some-other-encoding/{SID}.jsonl"),
              &format!("{META_LINE}\n"),
          );

          let mut r = ActivityReader::new(d.path().to_path_buf());
          let m = meta(DiskStatus::Busy);
          r.read(&m);
          assert_eq!(
              r.offset_of(&m.session_id),
              Some(META_LINE.len() as u64 + 1),
              "the scan fallback located and consumed the transcript"
          );
      }
  }
  ```

  Declare the module in `agent-fleet/src/main.rs`:

  ```rust
  mod activity;
  ```

- [ ] **Step 2: Run and watch it fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet activity::
  ```

  Expected failure:
  ```
  error[E0433]: failed to resolve: use of undeclared type `ActivityReader`
  error[E0422]: cannot find struct, variant or union type `SessionMeta` in this scope
  error[E0425]: cannot find value `TAIL_SEED` in this scope
  ```

- [ ] **Step 3: Implement the reader and the delta machinery**

  Prepend to `agent-fleet/src/activity.rs`, above the test module:

  ```rust
  //! Current step and last-activity time. Transcript reads are incremental.

  use crate::discovery::SessionMeta;
  use fleet_core::{DiskStatus, Millis, SessionId};
  use std::collections::HashMap;
  use std::io::{Read, Seek, SeekFrom};
  use std::path::{Path, PathBuf};

  /// On first sight of a session we seek to the last `TAIL_SEED` bytes rather
  /// than reading from byte 0. Observed transcripts reach 1.8 MB and the panel
  /// only ever needs the tail.
  const TAIL_SEED: u64 = 64 * 1024;

  #[derive(Clone, Debug, Default)]
  pub struct Activity {
      pub step: String,
      pub last_at: Millis,
  }

  pub struct ActivityReader {
      claude_dir: PathBuf,
      /// Byte offset into each transcript. The whole point: never re-read.
      offsets: HashMap<SessionId, u64>,
      /// Resolved `<enc-cwd>/<sessionId>.jsonl`, cached so the scan fallback
      /// runs at most once per session.
      paths: HashMap<SessionId, PathBuf>,
  }

  impl ActivityReader {
      pub fn new(claude_dir: PathBuf) -> Self {
          Self {
              claude_dir,
              offsets: HashMap::new(),
              paths: HashMap::new(),
          }
      }

      pub fn read(&mut self, meta: &SessionMeta) -> Activity {
          self.consume_transcript(meta);

          let tasks_dir = self.claude_dir.join("tasks").join(&meta.session_id.0);
          let transcript = self.paths.get(&meta.session_id).cloned();

          // Spec §5: last_activity_at is the newest mtime across transcript
          // and tasks. Deliberately not a parsed timestamp — the final line of
          // a live transcript is often a metadata line with no `timestamp`.
          let last_at = [
              transcript.as_deref().and_then(mtime_millis),
              newest_mtime(&tasks_dir),
          ]
          .into_iter()
          .flatten()
          .max()
          .unwrap_or(meta.updated_at);

          Activity {
              step: self.step(meta),
              last_at,
          }
      }

      /// The fallback chain from spec §5. This task builds the two ends of
      /// it — rung 0 and rung 4 — and rungs 1–3 arrive in Tasks 6 and 7.
      ///
      /// Rung 0 is `waiting_for`: when the session file says Claude is
      /// waiting on the user, Claude Code has already written the reason for
      /// the specific dialog it is holding open, and no rung below can beat
      /// it. A `Waiting` session with no reason recorded falls through like
      /// any other status rather than showing an empty step.
      ///
      /// The rung-4 match is exhaustive over all four `DiskStatus` variants
      /// on purpose, with no catch-all: when the whitelist grows a fifth
      /// value, this must fail to compile rather than quietly print `Idle`.
      fn step(&self, meta: &SessionMeta) -> String {
          if meta.status == DiskStatus::Waiting {
              let reason = meta.waiting_for.as_deref().unwrap_or_default().trim();
              if !reason.is_empty() {
                  return reason.to_string();
              }
          }
          match meta.status {
              DiskStatus::Busy => "Busy".to_string(),
              DiskStatus::Shell => "Shell".to_string(),
              DiskStatus::Idle => "Idle".to_string(),
              DiskStatus::Waiting => "Waiting".to_string(),
          }
      }

      /// Seek to the stored offset, read the delta, and advance the offset to
      /// the last newline in it. Everything after that newline is a write in
      /// progress and belongs to the next call.
      fn consume_transcript(&mut self, meta: &SessionMeta) {
          let Some(path) = self.transcript_path(meta) else {
              return;
          };
          let Ok(len) = std::fs::metadata(&path).map(|m| m.len()) else {
              return;
          };

          let known = self.offsets.get(&meta.session_id).copied();
          let start = match known {
              // Never read a whole `.jsonl`: start near the end.
              None => len.saturating_sub(TAIL_SEED),
              // Rotated or truncated since the last tick: start over.
              Some(off) if off > len => 0,
              Some(off) => off,
          };
          self.offsets.insert(meta.session_id.clone(), start);
          if start == len {
              return;
          }

          let mut buf = Vec::new();
          {
              let Ok(mut f) = std::fs::File::open(&path) else {
                  return;
              };
              if f.seek(SeekFrom::Start(start)).is_err() || f.read_to_end(&mut buf).is_err() {
                  return;
              }
          }

          // Complete lines only. A partial trailing write must neither be
          // parsed nor move the offset past itself.
          let Some(last_nl) = buf.iter().rposition(|b| *b == b'\n') else {
              return;
          };
          let complete = &buf[..=last_nl];
          self.offsets
              .insert(meta.session_id.clone(), start + complete.len() as u64);
      }

      /// `<claude_dir>/projects/<enc-cwd>/<sessionId>.jsonl`.
      ///
      /// The `/` → `-` encoding is an undocumented implementation detail, so a
      /// miss falls back to scanning `projects/*/` for the exact filename.
      /// Either result is cached; the scan happens at most once per session.
      fn transcript_path(&mut self, meta: &SessionMeta) -> Option<PathBuf> {
          if let Some(cached) = self.paths.get(&meta.session_id) {
              return Some(cached.clone());
          }

          let projects = self.claude_dir.join("projects");
          let file = format!("{}.jsonl", meta.session_id.0);

          let direct = projects.join(encode_cwd(&meta.cwd)).join(&file);
          let found = if direct.is_file() {
              direct
          } else {
              let mut scan = None;
              if let Ok(entries) = std::fs::read_dir(&projects) {
                  for entry in entries.flatten() {
                      let candidate = entry.path().join(&file);
                      if candidate.is_file() {
                          scan = Some(candidate);
                          break;
                      }
                  }
              }
              scan?
          };

          self.paths.insert(meta.session_id.clone(), found.clone());
          Some(found)
      }

      #[cfg(test)]
      fn offset_of(&self, id: &SessionId) -> Option<u64> {
          self.offsets.get(id).copied()
      }
  }

  /// `/home/f/projects/x` → `-home-f-projects-x`, matching the directory
  /// names under `~/.claude/projects/`.
  fn encode_cwd(cwd: &Path) -> String {
      cwd.to_string_lossy().replace('/', "-")
  }

  fn mtime_millis(path: &Path) -> Option<Millis> {
      std::fs::metadata(path)
          .ok()?
          .modified()
          .ok()?
          .duration_since(std::time::UNIX_EPOCH)
          .ok()
          .map(|d| d.as_millis() as u64)
  }

  /// Newest mtime among a directory's immediate children.
  fn newest_mtime(dir: &Path) -> Option<Millis> {
      std::fs::read_dir(dir)
          .ok()?
          .flatten()
          .filter_map(|e| mtime_millis(&e.path()))
          .max()
  }
  ```

- [ ] **Step 4: Run and watch it pass**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet activity::
  ```

  Expected: `test result: ok. 9 passed; 0 failed`.

- [ ] **Step 5: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add -A && git commit -m "phase-2: ActivityReader tails transcripts by byte offset, plus step rungs 0 and 4"
  ```

---

### Task 6: Step rungs 2 and 3 — last `tool_use`, then last assistant text

**Files:**
- Modify: `agent-fleet/src/activity.rs`
- Test: inline `#[cfg(test)] mod tests` in `agent-fleet/src/activity.rs`

**Interfaces:**
- `Consumes:` `ActivityReader::consume_transcript` (Task 5)
- `Produces:`
  ```rust
  fn format_tool(name: &str, input: Option<&serde_json::Map<String, serde_json::Value>>, cwd: &Path) -> String;
  fn truncate_step(s: &str) -> String;
  // ActivityReader gains: last_tool / last_text memory + fn absorb(&mut self, …)
  ```

> **Why the reader remembers.** Reads are incremental, so a delta routinely contains no assistant line at all — the last four lines of a live transcript were `mode`, `permission-mode`, `ai-title`, `last-prompt`. If the step were computed from the delta alone it would blink back to "Busy" every other tick. `last_tool` and `last_text` therefore persist across calls.

- [ ] **Step 1: Write the tool and text tests**

  Add to the `mod tests` block in `agent-fleet/src/activity.rs`:

  ```rust
      /// A real assistant line carrying a `tool_use` block, trimmed to the
      /// keys the reader looks at but with the real nesting and field names.
      fn tool_line(name: &str, input_json: &str) -> String {
          format!(
              r#"{{"parentUuid":"a1b2","isSidechain":false,"cwd":"{CWD}","sessionId":"{SID}","version":"2.1.215","gitBranch":"main","type":"assistant","uuid":"bf9e5356-0000-4000-8000-000000000000","timestamp":"2026-07-19T10:45:27.517Z","message":{{"id":"msg_01","role":"assistant","model":"claude-opus-4-8","type":"message","content":[{{"type":"tool_use","id":"toolu_01","name":"{name}","input":{input_json}}}],"stop_reason":null,"usage":{{}}}}}}"#
          )
      }

      /// A real assistant line carrying a `text` block.
      fn text_line(text: &str) -> String {
          format!(
              r#"{{"parentUuid":"a1b2","isSidechain":false,"cwd":"{CWD}","sessionId":"{SID}","type":"assistant","uuid":"bf9e5357-0000-4000-8000-000000000000","timestamp":"2026-07-19T10:45:27.517Z","message":{{"id":"msg_02","role":"assistant","model":"claude-opus-4-8","type":"message","content":[{{"type":"text","text":"{text}"}}],"stop_reason":null,"usage":{{}}}}}}"#
          )
      }

      #[test]
      fn the_last_tool_use_becomes_the_step_relative_to_cwd() {
          let d = TempDir::new("act-tool");
          d.write(
              &transcript_rel(),
              &format!(
                  "{META_LINE}\n{}\n",
                  tool_line(
                      "Edit",
                      r#"{"file_path":"/home/fxxx/projects/claude-overlay/src/main.rs","old_string":"a","new_string":"b","replace_all":false}"#
                  )
              ),
          );

          let mut r = ActivityReader::new(d.path().to_path_buf());
          assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Edit: src/main.rs");
      }

      #[test]
      fn a_tool_use_outranks_an_earlier_or_later_assistant_text() {
          let d = TempDir::new("act-tool-beats-text");
          d.write(
              &transcript_rel(),
              &format!(
                  "{}\n{}\n{}\n",
                  text_line("First I will look around."),
                  tool_line("Read", r#"{"file_path":"/home/fxxx/projects/claude-overlay/Cargo.toml"}"#),
                  text_line("That is what I found.")
              ),
          );

          let mut r = ActivityReader::new(d.path().to_path_buf());
          // Spec §5 orders the chain by rung, not by recency: rung 2 wins.
          assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Read: Cargo.toml");
      }

      #[test]
      fn assistant_text_is_used_when_no_tool_use_exists_first_line_only() {
          let d = TempDir::new("act-text");
          d.write(
              &transcript_rel(),
              &format!("{META_LINE}\n{}\n", text_line("Now let me parallelize the six phase files.\\n\\nThen I will review them.")),
          );

          let mut r = ActivityReader::new(d.path().to_path_buf());
          assert_eq!(
              r.read(&meta(DiskStatus::Busy)).step,
              "Now let me parallelize the six phase files."
          );
      }

      #[test]
      fn long_steps_are_truncated_on_a_char_boundary() {
          let long = "é".repeat(200);
          let out = truncate_step(&long);
          assert_eq!(out.chars().count(), STEP_MAX);
          assert!(out.ends_with('…'));
          // The real bug this guards: byte-slicing multi-byte text panics.
          assert!(out.is_char_boundary(out.len()));
      }

      #[test]
      fn detail_keys_are_probed_so_unknown_tools_still_say_something() {
          let cwd = PathBuf::from(CWD);
          let parse = |s: &str| serde_json::from_str::<serde_json::Map<_, _>>(s).unwrap();

          // Real shapes observed on this machine.
          let bash = parse(r#"{"command":"cargo test","description":"Run the test suite"}"#);
          assert_eq!(format_tool("Bash", Some(&bash), &cwd), "Bash: Run the test suite");

          let agent = parse(r#"{"description":"Write phase 6 panel plan","subagent_type":"general-purpose","model":"opus"}"#);
          assert_eq!(format_tool("Agent", Some(&agent), &cwd), "Agent: Write phase 6 panel plan");

          let search = parse(r#"{"query":"select:Read,Edit","max_results":5}"#);
          assert_eq!(format_tool("ToolSearch", Some(&search), &cwd), "ToolSearch: select:Read,Edit");

          // A tool that ships next month with no key we recognise.
          let future = parse(r#"{"somethingNew":{"nested":true}}"#);
          assert_eq!(format_tool("FutureTool", Some(&future), &cwd), "FutureTool");
          assert_eq!(format_tool("FutureTool", None, &cwd), "FutureTool");

          // A file outside cwd collapses to its name; the panel has no room.
          let outside = parse(r#"{"file_path":"/etc/hosts"}"#);
          assert_eq!(format_tool("Read", Some(&outside), &cwd), "Read: hosts");
      }

      #[test]
      fn the_step_survives_a_delta_containing_no_assistant_lines() {
          let d = TempDir::new("act-memory");
          let rel = transcript_rel();
          d.write(
              &rel,
              &format!("{}\n", tool_line("Edit", r#"{"file_path":"/home/fxxx/projects/claude-overlay/src/main.rs"}"#)),
          );

          let mut r = ActivityReader::new(d.path().to_path_buf());
          let m = meta(DiskStatus::Busy);
          assert_eq!(r.read(&m).step, "Edit: src/main.rs");

          // The next delta is nothing but metadata — the common case.
          d.append(&rel, &format!("{META_LINE}\n"));
          d.append(&rel, &format!(r#"{{"type":"permission-mode","permissionMode":"default","sessionId":"{SID}"}}"#));
          d.append(&rel, "\n");

          assert_eq!(
              r.read(&m).step,
              "Edit: src/main.rs",
              "the step must not blink back to the disk status"
          );
      }

      #[test]
      fn a_malformed_line_is_skipped_without_poisoning_the_delta() {
          let d = TempDir::new("act-malformed");
          d.write(
              &transcript_rel(),
              &format!(
                  "{}\n{}\n{}\n{}\n",
                  "{not json at all",
                  r#"{"type":"assistant","message":{"content":"a string, not an array"}}"#,
                  r#"{"type":"assistant"}"#,
                  tool_line("Write", r#"{"file_path":"/home/fxxx/projects/claude-overlay/docs/x.md","content":"hi"}"#)
              ),
          );

          let mut r = ActivityReader::new(d.path().to_path_buf());
          assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Write: docs/x.md");
      }

      #[test]
      fn a_truncated_final_line_degrades_to_the_previous_step() {
          let d = TempDir::new("act-truncated");
          let good = tool_line("Bash", r#"{"command":"cargo build","description":"Build the crate"}"#);
          let mut body = format!("{good}\n");
          // The process died mid-write, leaving half a line and no newline.
          body.push_str(&tool_line("Edit", r#"{"file_path":"/home"#)[..80]);
          d.write(&transcript_rel(), &body);

          let mut r = ActivityReader::new(d.path().to_path_buf());
          assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Bash: Build the crate");
      }
  ```

- [ ] **Step 2: Run and watch it fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet activity::
  ```

  Expected failure:
  ```
  error[E0425]: cannot find function `format_tool` in this scope
  error[E0425]: cannot find function `truncate_step` in this scope
  error[E0425]: cannot find value `STEP_MAX` in this scope
  ```

- [ ] **Step 3: Implement rungs 2 and 3**

  In `agent-fleet/src/activity.rs`, add the import and constant near the top:

  ```rust
  use serde::Deserialize;

  /// Longest step the panel will show; longer is truncated with `…`.
  const STEP_MAX: usize = 60;
  ```

  Add the two memory maps to `ActivityReader` and initialise them in `new`:

  ```rust
  pub struct ActivityReader {
      claude_dir: PathBuf,
      offsets: HashMap<SessionId, u64>,
      paths: HashMap<SessionId, PathBuf>,
      /// Last `tool_use` and assistant text seen *ever*, not just in the
      /// current delta. A delta with no assistant line is the common case,
      /// and the step must not blink back to a lower rung when it happens.
      last_tool: HashMap<SessionId, String>,
      last_text: HashMap<SessionId, String>,
  }

  impl ActivityReader {
      pub fn new(claude_dir: PathBuf) -> Self {
          Self {
              claude_dir,
              offsets: HashMap::new(),
              paths: HashMap::new(),
              last_tool: HashMap::new(),
              last_text: HashMap::new(),
          }
      }
  ```

  Replace `fn step` with the rung-2/3-aware version:

  ```rust
      /// The fallback chain from spec §5. Rung 1 arrives in Task 7.
      ///
      /// Rung 0 stays on top and now truncates like every other rung: the
      /// reason is a string Claude Code chose, not one this reader bounded,
      /// and a dialog's own wording can run past what the panel can show.
      fn step(&self, meta: &SessionMeta) -> String {
          if meta.status == DiskStatus::Waiting {
              let reason = meta.waiting_for.as_deref().unwrap_or_default().trim();
              if !reason.is_empty() {
                  return truncate_step(reason);
              }
          }
          if let Some(tool) = self.last_tool.get(&meta.session_id) {
              return tool.clone();
          }
          if let Some(text) = self.last_text.get(&meta.session_id) {
              return text.clone();
          }
          match meta.status {
              DiskStatus::Busy => "Busy".to_string(),
              DiskStatus::Shell => "Shell".to_string(),
              DiskStatus::Idle => "Idle".to_string(),
              DiskStatus::Waiting => "Waiting".to_string(),
          }
      }
  ```

  Append the line loop to `consume_transcript`, replacing its final `self.offsets.insert(...)` statement with:

  ```rust
          self.offsets
              .insert(meta.session_id.clone(), start + complete.len() as u64);

          let text = String::from_utf8_lossy(complete).into_owned();
          let mut lines = text.lines();
          if known.is_none() && start > 0 {
              lines.next(); // seeded mid-file: the first line is a fragment
          }
          for line in lines {
              self.absorb(meta, line);
          }
      }

      /// Fold one transcript line into the remembered tool / text.
      fn absorb(&mut self, meta: &SessionMeta, line: &str) {
          let Ok(entry) = serde_json::from_str::<RawLine>(line) else {
              return; // one bad line must not poison the rest of the delta
          };
          if entry.r#type.as_deref() != Some("assistant") {
              return; // last-prompt / mode / permission-mode / attachment / …
          }
          let Some(message) = entry.message else {
              return;
          };
          for block in message.content.unwrap_or_default() {
              match block.r#type.as_deref() {
                  Some("tool_use") => {
                      let name = block.name.unwrap_or_default();
                      if name.is_empty() {
                          continue;
                      }
                      let step = format_tool(&name, block.input.as_ref(), &meta.cwd);
                      self.last_tool.insert(meta.session_id.clone(), step);
                  }
                  Some("text") => {
                      let text = block.text.unwrap_or_default();
                      if let Some(first) = text.lines().find(|l| !l.trim().is_empty()) {
                          self.last_text
                              .insert(meta.session_id.clone(), truncate_step(first));
                      }
                  }
                  _ => {}
              }
          }
      }
  ```

  Add the wire structs and the two formatting helpers at the bottom of the file, above the test module:

  ```rust
  /// One transcript line. All-optional for the same reason `RawSession` is:
  /// a `user` line whose `content` is a bare string simply fails to parse and
  /// is skipped, which is the outcome we want anyway.
  #[derive(Deserialize)]
  struct RawLine {
      r#type: Option<String>,
      message: Option<RawMessage>,
  }

  #[derive(Deserialize)]
  struct RawMessage {
      content: Option<Vec<RawBlock>>,
  }

  #[derive(Deserialize)]
  struct RawBlock {
      r#type: Option<String>,
      name: Option<String>,
      text: Option<String>,
      input: Option<serde_json::Map<String, serde_json::Value>>,
  }

  /// `("Edit", {"file_path": "/repo/src/main.rs"}, "/repo")` → `"Edit: src/main.rs"`.
  ///
  /// The detail key is probed rather than matched per tool. One session's
  /// transcript on this machine contains `ToolSearch`, `DesignSync`,
  /// `TaskUpdate` and `Skill`; new tools ship constantly, and an unknown one
  /// should still name itself rather than vanish.
  fn format_tool(
      name: &str,
      input: Option<&serde_json::Map<String, serde_json::Value>>,
      cwd: &Path,
  ) -> String {
      const DETAIL_KEYS: [&str; 5] = ["file_path", "description", "pattern", "query", "command"];

      let detail = input.and_then(|map| {
          DETAIL_KEYS.iter().find_map(|key| {
              let value = map.get(*key)?.as_str()?;
              if value.trim().is_empty() {
                  return None;
              }
              Some(if *key == "file_path" {
                  relativize(value, cwd)
              } else {
                  value.trim().to_string()
              })
          })
      });

      match detail {
          Some(d) => truncate_step(&format!("{name}: {d}")),
          None => truncate_step(name),
      }
  }

  /// A path under `cwd` shows as a relative path; anything else collapses to
  /// its file name, which is all the panel has room for.
  fn relativize(value: &str, cwd: &Path) -> String {
      let path = Path::new(value);
      if let Ok(rel) = path.strip_prefix(cwd) {
          return rel.to_string_lossy().into_owned();
      }
      path.file_name()
          .map(|n| n.to_string_lossy().into_owned())
          .unwrap_or_else(|| value.to_string())
  }

  /// Truncates on a char boundary — transcripts are full of non-ASCII, and
  /// byte-slicing them panics.
  fn truncate_step(s: &str) -> String {
      let s = s.trim();
      if s.chars().count() <= STEP_MAX {
          return s.to_string();
      }
      let mut out: String = s.chars().take(STEP_MAX - 1).collect();
      out.push('…');
      out
  }
  ```

- [ ] **Step 4: Run and watch it pass**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet activity::
  ```

  Expected: `test result: ok. 17 passed; 0 failed`.

- [ ] **Step 5: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add -A && git commit -m "phase-2: step rungs 2 and 3 - last tool_use, then last assistant text"
  ```

---

### Task 7: Step rung 1 — the in-progress task — and the full five-rung chain

**Files:**
- Modify: `agent-fleet/src/activity.rs`
- Test: inline `#[cfg(test)] mod tests` in `agent-fleet/src/activity.rs`

**Interfaces:**
- `Consumes:` `ActivityReader::step` (Task 6)
- `Produces:`
  ```rust
  fn in_progress_active_form(tasks_dir: &Path) -> Option<String>;
  ```

- [ ] **Step 1: Write the rung-1 and fallthrough tests**

  Add to the `mod tests` block in `agent-fleet/src/activity.rs`:

  ```rust
      /// Verbatim `~/.claude/tasks/<sid>/8.json`, including the absent
      /// trailing newline that Claude Code writes.
      const REAL_TASK_IN_PROGRESS: &str = r#"{
    "id": "8",
    "subject": "Transition to implementation",
    "description": "Invoke writing-plans skill to create the implementation plan",
    "activeForm": "Transitioning to implementation planning",
    "status": "in_progress",
    "blocks": [],
    "blockedBy": []
  }"#;

      /// Verbatim `~/.claude/tasks/<sid>/1.json`.
      const REAL_TASK_COMPLETED: &str = r#"{
    "id": "1",
    "subject": "Explore project context",
    "description": "Check files, docs, recent commits, and verify feasibility",
    "activeForm": "Exploring project context",
    "status": "completed",
    "blocks": [],
    "blockedBy": []
  }"#;

      fn write_edit_transcript(d: &TempDir) {
          d.write(
              &transcript_rel(),
              &format!(
                  "{META_LINE}\n{}\n",
                  tool_line("Edit", r#"{"file_path":"/home/fxxx/projects/claude-overlay/src/main.rs"}"#)
              ),
          );
      }

      #[test]
      fn waiting_for_outranks_the_in_progress_task() {
          // Rung 0 beats rung 1, which is the only pair in the chain where
          // the winner is not simply the more recent fact. A session holding
          // a permission dialog open still has an in-progress task and a last
          // tool call, and both went stale the moment the dialog appeared:
          // what the row has to say is what it is waiting for.
          let d = TempDir::new("act-rung0-beats-rung1");
          write_edit_transcript(&d);
          d.write(&format!("tasks/{SID}/8.json"), REAL_TASK_IN_PROGRESS);

          let mut r = ActivityReader::new(d.path().to_path_buf());

          // Busy: rung 1 wins, because rung 0 has nothing to offer.
          assert_eq!(
              r.read(&meta(DiskStatus::Busy)).step,
              "Transitioning to implementation planning"
          );

          // The same session and the same files, now holding a dialog open.
          assert_eq!(r.read(&meta_waiting("input needed")).step, "input needed");
      }

      #[test]
      fn an_in_progress_task_outranks_the_transcript() {
          let d = TempDir::new("act-rung1");
          write_edit_transcript(&d);
          d.write(&format!("tasks/{SID}/1.json"), REAL_TASK_COMPLETED);
          d.write(&format!("tasks/{SID}/8.json"), REAL_TASK_IN_PROGRESS);

          let mut r = ActivityReader::new(d.path().to_path_buf());
          assert_eq!(
              r.read(&meta(DiskStatus::Busy)).step,
              "Transitioning to implementation planning"
          );
      }

      #[test]
      fn non_json_siblings_in_the_task_directory_are_ignored() {
          // A real task directory contains `.lock` (0 bytes) and
          // `.highwatermark` (a bare integer) next to the numbered files.
          let d = TempDir::new("act-siblings");
          write_edit_transcript(&d);
          d.write(&format!("tasks/{SID}/.lock"), "");
          d.write(&format!("tasks/{SID}/.highwatermark"), "6");
          d.write(&format!("tasks/{SID}/8.json"), REAL_TASK_IN_PROGRESS);

          let mut r = ActivityReader::new(d.path().to_path_buf());
          assert_eq!(
              r.read(&meta(DiskStatus::Busy)).step,
              "Transitioning to implementation planning"
          );
      }

      #[test]
      fn task_files_are_ordered_numerically_not_lexicographically() {
          // Unpadded names sort as 1, 10, 2 as strings. Two in-progress tasks
          // is not supposed to happen, but the pick must still be stable.
          let d = TempDir::new("act-order");
          write_edit_transcript(&d);
          d.write(
              &format!("tasks/{SID}/2.json"),
              r#"{"id":"2","activeForm":"Second task","status":"in_progress"}"#,
          );
          d.write(
              &format!("tasks/{SID}/10.json"),
              r#"{"id":"10","activeForm":"Tenth task","status":"in_progress"}"#,
          );

          let mut r = ActivityReader::new(d.path().to_path_buf());
          assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Second task");
      }

      #[test]
      fn only_completed_tasks_fall_through_to_the_transcript() {
          let d = TempDir::new("act-rung1-through");
          write_edit_transcript(&d);
          d.write(&format!("tasks/{SID}/1.json"), REAL_TASK_COMPLETED);

          let mut r = ActivityReader::new(d.path().to_path_buf());
          assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Edit: src/main.rs");
      }

      #[test]
      fn a_task_directory_with_no_json_files_falls_through() {
          // Observed on a live `busy` session: only `.lock` and
          // `.highwatermark` in the directory.
          let d = TempDir::new("act-emptytasks");
          write_edit_transcript(&d);
          d.write(&format!("tasks/{SID}/.lock"), "");
          d.write(&format!("tasks/{SID}/.highwatermark"), "6");

          let mut r = ActivityReader::new(d.path().to_path_buf());
          assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Edit: src/main.rs");
      }

      #[test]
      fn malformed_and_truncated_task_files_fall_through() {
          let d = TempDir::new("act-badtasks");
          write_edit_transcript(&d);
          d.write(&format!("tasks/{SID}/1.json"), "{\"id\": \"1\", \"stat");
          d.write(&format!("tasks/{SID}/2.json"), &REAL_TASK_IN_PROGRESS[..40]);
          d.write(&format!("tasks/{SID}/3.json"), "");
          // An in-progress task with a blank activeForm carries no information.
          d.write(
              &format!("tasks/{SID}/4.json"),
              r#"{"id":"4","activeForm":"   ","status":"in_progress"}"#,
          );

          let mut r = ActivityReader::new(d.path().to_path_buf());
          assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Edit: src/main.rs");
      }

      #[test]
      fn the_whole_chain_falls_through_rung_by_rung() {
          let d = TempDir::new("act-chain");
          let rel = transcript_rel();
          let mut r = ActivityReader::new(d.path().to_path_buf());
          let m = meta(DiskStatus::Busy);

          // Rung 4: nothing on disk but the session file.
          d.write(&rel, &format!("{META_LINE}\n"));
          assert_eq!(r.read(&m).step, "Busy");

          // Rung 3: an assistant text arrives.
          d.append(&rel, &format!("{}\n", text_line("Reading the spec now.")));
          assert_eq!(r.read(&m).step, "Reading the spec now.");

          // Rung 2: a tool_use outranks it.
          d.append(
              &rel,
              &format!("{}\n", tool_line("Bash", r#"{"command":"cargo test","description":"Run the suite"}"#)),
          );
          assert_eq!(r.read(&m).step, "Bash: Run the suite");

          // Rung 1: an in-progress task outranks everything.
          d.write(&format!("tasks/{SID}/8.json"), REAL_TASK_IN_PROGRESS);
          assert_eq!(r.read(&m).step, "Transitioning to implementation planning");

          // …and when that task completes, the chain falls back to rung 2.
          d.write(&format!("tasks/{SID}/8.json"), REAL_TASK_COMPLETED);
          assert_eq!(r.read(&m).step, "Bash: Run the suite");

          // Rung 0: a dialog opens, and it outranks every rung below —
          // including an in-progress task put back on disk underneath it.
          d.write(&format!("tasks/{SID}/8.json"), REAL_TASK_IN_PROGRESS);
          assert_eq!(
              r.read(&meta_waiting("sandbox request")).step,
              "sandbox request"
          );
      }

      #[test]
      fn a_long_active_form_is_truncated() {
          let d = TempDir::new("act-longtask");
          write_edit_transcript(&d);
          let long = "Doing something with a really very extremely long name indeed and then some";
          d.write(
              &format!("tasks/{SID}/1.json"),
              &format!(r#"{{"id":"1","activeForm":"{long}","status":"in_progress"}}"#),
          );

          let mut r = ActivityReader::new(d.path().to_path_buf());
          let step = r.read(&meta(DiskStatus::Busy)).step;
          assert_eq!(step.chars().count(), STEP_MAX);
          assert!(step.ends_with('…'));
      }
  ```

- [ ] **Step 2: Run and watch it fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet activity::
  ```

  Expected failure — two of them, because rung 1 does not exist yet and the
  rung-0-over-rung-1 test needs it to:
  ```
  ---- activity::tests::an_in_progress_task_outranks_the_transcript stdout ----
  assertion `left == right` failed
    left: "Edit: src/main.rs"
   right: "Transitioning to implementation planning"

  ---- activity::tests::waiting_for_outranks_the_in_progress_task stdout ----
  assertion `left == right` failed
    left: "Edit: src/main.rs"
   right: "Transitioning to implementation planning"
  ```

- [ ] **Step 3: Implement rung 1**

  In `agent-fleet/src/activity.rs`, change `step` to take the tasks directory and try rung 1 first:

  ```rust
      /// The fallback chain from spec §5, in priority order. First rung with
      /// something to say wins; ties are impossible because each rung reads a
      /// different source.
      ///
      /// 0. `waiting_for`, when the session file says `status == "waiting"`
      /// 1. `activeForm` of the `in_progress` task in `tasks/<sid>/*.json`
      /// 2. the last `tool_use` seen anywhere in the transcript
      /// 3. the first non-blank line of the last assistant text
      /// 4. the bare disk status
      ///
      /// Rung 0 sits above rung 1 because the two describe different things:
      /// an in-progress task is what the session set out to do, while
      /// `waiting_for` is what it is stuck on *right now*, written by Claude
      /// Code for the specific dialog on screen. A blocked row reading
      /// "Transitioning to implementation planning" tells you nothing about
      /// the prompt that is actually holding it up.
      ///
      /// The rung-4 match stays exhaustive over all four `DiskStatus`
      /// variants with no catch-all, so a fifth whitelisted value breaks the
      /// build here rather than silently printing `Idle`.
      fn step(&self, meta: &SessionMeta, tasks_dir: &Path) -> String {
          if meta.status == DiskStatus::Waiting {
              let reason = meta.waiting_for.as_deref().unwrap_or_default().trim();
              if !reason.is_empty() {
                  return truncate_step(reason);
              }
          }
          if let Some(active) = in_progress_active_form(tasks_dir) {
              return truncate_step(&active);
          }
          if let Some(tool) = self.last_tool.get(&meta.session_id) {
              return tool.clone();
          }
          if let Some(text) = self.last_text.get(&meta.session_id) {
              return text.clone();
          }
          match meta.status {
              DiskStatus::Busy => "Busy".to_string(),
              DiskStatus::Shell => "Shell".to_string(),
              DiskStatus::Idle => "Idle".to_string(),
              DiskStatus::Waiting => "Waiting".to_string(),
          }
      }
  ```

  Update the call site in `read`:

  ```rust
          Activity {
              step: self.step(meta, &tasks_dir),
              last_at,
          }
  ```

  Add the rung-1 reader and its wire struct above the test module:

  ```rust
  /// Rung 1: `tasks/<sessionId>/<n>.json` with `status == "in_progress"`.
  ///
  /// Task files are named `1.json` … `10.json`, unpadded, so lexicographic
  /// order is `1, 10, 2`. Sorting numerically keeps "the first in-progress
  /// task" stable. Sibling `.lock` and `.highwatermark` entries are skipped,
  /// and a directory with no JSON at all — observed on a live busy session —
  /// simply falls through.
  fn in_progress_active_form(tasks_dir: &Path) -> Option<String> {
      let Ok(entries) = std::fs::read_dir(tasks_dir) else {
          return None;
      };

      let mut files: Vec<(u64, PathBuf)> = entries
          .flatten()
          .map(|e| e.path())
          .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
          .map(|p| {
              let n = p
                  .file_stem()
                  .and_then(|s| s.to_str())
                  .and_then(|s| s.parse::<u64>().ok())
                  .unwrap_or(u64::MAX);
              (n, p)
          })
          .collect();
      files.sort();

      for (_, path) in files {
          let Ok(text) = std::fs::read_to_string(&path) else {
              continue;
          };
          let Ok(task) = serde_json::from_str::<RawTask>(&text) else {
              continue; // torn write, or a shape we do not know
          };
          if task.status.as_deref() != Some("in_progress") {
              continue;
          }
          let active = task.active_form.unwrap_or_default();
          if !active.trim().is_empty() {
              return Some(active);
          }
      }
      None
  }

  #[derive(Deserialize)]
  #[serde(rename_all = "camelCase")]
  struct RawTask {
      status: Option<String>,
      active_form: Option<String>,
  }
  ```

- [ ] **Step 4: Run and watch it pass**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet activity::
  ```

  Expected: `test result: ok. 26 passed; 0 failed`.

- [ ] **Step 5: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add -A && git commit -m "phase-2: step rung 1 - activeForm of the in_progress task, under rung 0"
  ```

---

### Task 8: Wire it up — `agent-fleet dump-sessions`, clippy green, real-tree verification

**Files:**
- Create: `agent-fleet/src/dump.rs`
- Modify: `agent-fleet/src/main.rs`
- Test: manual verification against the real `~/.claude`

**Interfaces:**
- `Consumes:` `discover`, `ProcFs`, `ActivityReader` (Tasks 2–7)
- `Produces:`
  ```rust
  pub fn dump_sessions() -> anyhow::Result<()>;
  ```

> The phase's green gate. `dump-sessions` exists for three reasons: it retires the dead-code warnings, it gives Phase 3 a working reference for how the readers compose, and — most importantly — it is the only way to falsify our model of `~/.claude` before any UI exists. Spec §12 names schema drift as the structural risk of the whole project; this command is where you see it.

- [ ] **Step 1: Write the dump command**

  Create `agent-fleet/src/dump.rs`:

  ```rust
  //! `agent-fleet dump-sessions` — print the readers' view of `~/.claude`.
  //!
  //! Phase 2 has no UI, so this is how the readers get exercised against real
  //! data. It also previews Phase 4: the ancestor chain printed per session is
  //! exactly what the focus subsystem walks.

  use crate::activity::ActivityReader;
  use crate::discovery::discover;
  use crate::proc::{ProcFs, ProcessTree};

  /// `~/.claude`, or `$CLAUDE_CONFIG_DIR` when set.
  fn claude_dir() -> std::path::PathBuf {
      if let Ok(dir) = std::env::var("CLAUDE_CONFIG_DIR") {
          return std::path::PathBuf::from(dir);
      }
      let home = std::env::var("HOME").unwrap_or_default();
      std::path::PathBuf::from(home).join(".claude")
  }

  pub fn dump_sessions() -> anyhow::Result<()> {
      let dir = claude_dir();
      let tree = ProcFs;
      let sessions = discover(&dir, &tree);
      let mut reader = ActivityReader::new(dir.clone());

      println!("{} — {} session file(s)", dir.display(), sessions.len());

      for meta in &sessions {
          let activity = reader.read(meta);
          let chain: Vec<String> = tree
              .ancestors(meta.pid)
              .into_iter()
              .map(|(pid, comm)| format!("{comm}({pid})"))
              .collect();

          println!();
          println!("  {}  pid {}", meta.name, meta.pid);
          println!("    session   {}", meta.session_id.0);
          println!("    cwd       {}", meta.cwd.display());
          println!(
              "    disk      {:?}  waitingFor {}  procStart {}  live {}",
              meta.status,
              meta.waiting_for.as_deref().unwrap_or("-"),
              meta.proc_start,
              meta.live
          );
          println!(
              "    times     started {}  status {}  updated {}  activity {}",
              meta.started_at, meta.status_updated_at, meta.updated_at, activity.last_at
          );
          println!("    step      {}", activity.step);
          println!("    ancestors {}", chain.join(" → "));
      }

      // The second pass must consume no bytes: proof the offsets stick.
      println!();
      println!("second pass (should report the same steps, reading only deltas):");
      for meta in &sessions {
          println!("  {:<24} {}", meta.name, reader.read(meta).step);
      }

      Ok(())
  }
  ```

  Wire it into `agent-fleet/src/main.rs` — add the module declaration alongside the others, then insert the dispatch as the **first statement** in `fn main()`, before any config loading:

  ```rust
  mod dump;
  ```

  ```rust
      if std::env::args().nth(1).as_deref() == Some("dump-sessions") {
          return dump::dump_sessions();
      }
  ```

  (If Phase 1 left `fn main()` returning `()` rather than `anyhow::Result<()>`, change its signature to `fn main() -> anyhow::Result<()>` and add `Ok(())` as its last statement.)

- [ ] **Step 2: Run the full suite and clippy**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings
  ```

  Expected: all tests pass and clippy is silent. If clippy reports `dead_code` on `FakeTree`, confirm it is behind `#[cfg(test)]`; if it reports anything about `ancestors`, confirm `dump.rs` calls it.

- [ ] **Step 3: Verify against the real `~/.claude` (manual)**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo run -p agent-fleet -- dump-sessions
  ```

  Expected shape, with your own live sessions:

  ```
  /home/fxxx/.claude — 4 session file(s)

    claude-overlay-4f  pid 131419
      session   e5cc6d48-a8c9-4b17-b619-ef3065154ec3
      cwd       /home/fxxx/projects/claude-overlay
      disk      Busy  waitingFor -  procStart 9027978  live true
      times     started 1784452867509  status 1784457059237  updated 1784457059237  activity 1784457927000
      step      Transitioning to implementation planning
      ancestors bash(131044) → konsole(131015) → systemd(2059)
  ```

  Check each of these, in order — every one is a load-bearing spec assumption:

  1. **Every live session appears**, and its `procStart` equals `awk '{print $22}' /proc/<pid>/stat` for that pid.
  2. **`live true` for running sessions.** Then kill one session's terminal and re-run: that row must persist with `live false` while its file still says `Busy`. That is the `Failed` path Phase 3 depends on.
  3. **`ancestors` reads `bash(…) → konsole(…)`** — Phase 4's focus chain is built on exactly this.
  4. **`step` is a real activity string**, not `Busy`/`Idle`, for any session with an in-progress task or recent tool call. If every row shows the bare status, the transcript lookup is failing; check `ls ~/.claude/projects/*/` for the `<sessionId>.jsonl` you expect.
  5. **The second pass prints the same steps.** It reads only deltas, so identical output proves the offsets stuck and the memory maps work.
  6. **All four disk statuses round-trip.** Cross-check the `disk` column against

     ```bash
     grep -o '"status":"[^"]*"\|"waitingFor":"[^"]*"' ~/.claude/sessions/*.json
     ```

     A `waiting` session must print `disk Waiting`, its `waitingFor` verbatim, and that same string as its `step` — rung 0 beating everything below it. A session sitting at a shell prompt must print `disk Shell`, **not** `Idle`; the fold to `Idle` is spec §5 rule 4's job in Phase 1, not this reader's. If you have no live example of either, open a permission prompt in one session and type `!` in another, then re-run. Any `agent-fleet: unknown session status …` line on stderr means the whitelist has drifted — record it before going further.

  Run it twice more while a session is actively working. The step should change between runs and the process should stay instant — no multi-megabyte re-reads.

- [ ] **Step 4: Commit and close the phase**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add -A && git commit -m "phase-2: dump-sessions wires the readers end to end against real ~/.claude"
  ```

  Phase 2 is done when `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` are both green and `dump-sessions` prints your real sessions with correct liveness, steps, and ancestor chains.

  **Hand-off to Phase 3:** `discover(&dir, &tree)` → `Vec<SessionMeta>` and `ActivityReader::read(&meta)` → `Activity` are the two calls that assemble `Facts`. The mapping is direct: `SessionMeta.live → Facts.process_live`, `SessionMeta.status → Facts.disk_status` (all four variants, unmodified — the `Shell → Idle` fold is spec §5 rule 4's job in `fleet-core`, not this reader's), `SessionMeta.waiting_for → Facts.waiting_for`, `Activity.step → Facts.step`, `Activity.last_at → Facts.last_activity_at`, and `session_file_present` is simply "this session was in `discover`'s output this tick".
