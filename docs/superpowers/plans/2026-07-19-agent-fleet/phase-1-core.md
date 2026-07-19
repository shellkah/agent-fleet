# agent-fleet Phase 1 — workspace, config, and the pure core

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:subagent-driven-development` (recommended) or `superpowers:executing-plans`. Steps use `- [ ]`. Canonical types in [README.md](README.md).

**Goal:** Ship the complete attention model — six states, seven priority-ordered transition rules, generation-keyed acknowledgment, and the two escalation timers — exhaustively unit-tested with zero I/O, plus the TOML config that feeds it thresholds.

**Architecture:** A Cargo workspace with two members. `fleet-core` is a pure library: no filesystem, no clock, no network — every function that needs the time takes `now: Millis`, which is what makes the whole model testable as a plain timeline. `agent-fleet` is the binary; in this phase it contains only `config.rs`, because Phase 1's `Thresholds` come from the config file.

**Tech Stack:** Rust 2024, `serde` (the only dependency `fleet-core` is ever allowed), `toml` + `anyhow` in the binary. No `tempfile`, no `humantime`, no `dirs` — the small amount of duration and path handling is hand-rolled and tested.

---

## ⚠ Amendment — read before Task 1

This file was drafted against a spec claim that turned out to be false: that Claude Code writes only `busy`/`idle`. It writes **three** values, and the third is exactly the one we care about. See spec §3 "Correction". The amendments below **override** the corresponding text anywhere later in this file.

**1. `DiskStatus` gains a third variant.**

```rust
/// Verified against Claude Code's status writer itself, not sampled from output.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiskStatus { Busy, Idle, Waiting }
```

**2. `Facts` gains `waiting_for`.**

```rust
pub waiting_for: Option<String>,   // the reason, when disk_status == Waiting
```

Every `Facts { .. }` literal in this file's tests needs `waiting_for: None` added. The compiler names each one; fix them as they appear rather than hunting up front.

**3. The rule list becomes eight rules, not seven.** A new rule 3 is inserted and everything below it shifts down by one:

| # | Rule | Result |
|---|---|---|
| 1 | `!session_file_present` | drop from roster |
| 2 | `!process_live` | `Failed` |
| **3** | **`disk_status == Waiting`** | **`Blocked`, step text = `waiting_for`** |
| 4 | `hook_events` non-empty, chronologically last wins | `Notification → Blocked`, `Stop → Done` |
| 5 | `disk_status == Busy` and stalled | `Stalled` |
| 6 | `disk_status == Busy` | `Busy` |
| 7 | `disk_status == Idle` and acknowledged | `Idle` |
| 8 | `disk_status == Idle` | `Done` |

New rule 3 outranks the hook rule because the session file describes the session's state *now*, while a hook event describes something that happened at some point since the last tick. When they disagree, the file wins.

It also makes `Blocked` **stable**. Reachable only through the hook rule, `Blocked` survives exactly one tick — hook events drain each tick and a blocked session still reads `busy` on disk, so the next tick falls through to `Stalled`. Keyed to `waiting`, it persists for exactly as long as Claude is actually waiting.

In `classify`, the new arm goes immediately before the hook arm:

```rust
// Rule 3: the file says Claude is waiting on the user. This outranks hook
// events because it describes the session's state now, not an event from
// some point since the last tick.
if f.disk_status == DiskStatus::Waiting {
    return Some(SessionState::Blocked);
}
```

**4. Task 6 is retitled** "`classify()` rule 4 — hooks, resolved by recency". Its content is otherwise unchanged; only the number moves. Where its prose or test names say "rule 3", read "rule 4". Renaming the tests is optional but preferred.

**5. Everything downstream of the numbering is unaffected.** The `Idle`/`Done` split, generation-keyed acknowledgment, both escalation rungs, and the cold-start seeding all behave identically.

**6. Add a drift canary.** Any `status` string outside `{busy, idle, waiting}` must map to `Idle` *and* be surfaced, not silently absorbed. Phase 2 owns the parse; Phase 3's replay test owns the assertion. The failure this catches is precisely the one that produced this amendment.

---

### Task 1: Cargo workspace and the core primitives

`Millis`, `SessionId`, `DiskStatus` — the vocabulary every later type is written in. `SessionId` must be hashable because Phase 3's `Roster` keys a `HashMap` with it, and `DiskStatus` must deserialize from `"busy"`/`"idle"` because Phase 2's `SessionMeta` parses it straight out of the session file.

**Files:**
- Create: `Cargo.toml` (workspace root)
- Create: `fleet-core/Cargo.toml`
- Create: `fleet-core/src/lib.rs`
- Create: `fleet-core/src/state.rs`
- Create: `agent-fleet/Cargo.toml`
- Create: `agent-fleet/src/main.rs`
- Test: `fleet-core/src/state.rs` (`mod tests`, inline)

**Interfaces:**
- Consumes: nothing.
- Produces:
  ```rust
  pub type Millis = u64;
  pub struct SessionId(pub String);
  impl SessionId { pub fn new(id: impl Into<String>) -> Self; pub fn as_str(&self) -> &str; }
  pub enum DiskStatus { Busy, Idle, Waiting }   // see Amendment above
  ```

- [ ] **Step 1: Create the workspace root manifest**

  `Cargo.toml`:

  ```toml
  [workspace]
  resolver = "3"
  members = ["fleet-core", "agent-fleet"]

  [workspace.package]
  version = "0.1.0"
  edition = "2024"

  [workspace.dependencies]
  anyhow = "1"
  serde = { version = "1", features = ["derive"] }
  toml = "0.8"
  ```

- [ ] **Step 2: Create both member manifests and empty sources**

  `fleet-core/Cargo.toml`:

  ```toml
  [package]
  name = "fleet-core"
  version.workspace = true
  edition.workspace = true
  description = "Pure, I/O-free attention model for agent-fleet."

  [dependencies]
  serde = { workspace = true }
  ```

  `fleet-core/src/lib.rs`:

  ```rust
  //! The agent-fleet attention model.
  //!
  //! Pure by construction: no filesystem, no clock, no network, ever. Every
  //! function that needs the current time takes `now: Millis` as a parameter,
  //! which is what lets the entire model be tested as a plain timeline.
  //!
  //! `serde` is the single dependency, and it is here only so the shell can
  //! deserialize straight into these types — Phase 2's `SessionMeta` parses
  //! `DiskStatus`, and Phase 3's `HookEventLog` parses `SessionId`/`HookEvent`.

  pub mod state;

  pub use state::{DiskStatus, Millis, SessionId};
  ```

  `fleet-core/src/state.rs`:

  ```rust
  //! The six states, the seven transition rules, and the generation-keyed
  //! acknowledgment that stops one click from silencing a session forever.
  ```

  `agent-fleet/Cargo.toml`:

  ```toml
  [package]
  name = "agent-fleet"
  version.workspace = true
  edition.workspace = true
  description = "Always-on-top panel tracking every live Claude Code session."

  [dependencies]
  fleet-core = { path = "../fleet-core" }
  anyhow = { workspace = true }
  serde = { workspace = true }
  toml = { workspace = true }
  ```

  `agent-fleet/src/main.rs`:

  ```rust
  fn main() {}
  ```

- [ ] **Step 3: Confirm the workspace builds**

  ```bash
  cargo build --workspace
  ```

  Expect the build to succeed with no warnings. Then commit the scaffold:

  ```bash
  git add Cargo.toml Cargo.lock fleet-core agent-fleet
  git commit -m "Add Cargo workspace with fleet-core and agent-fleet members"
  ```

- [ ] **Step 4: Write the failing primitives test**

  Append to `fleet-core/src/state.rs`:

  ```rust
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
      fn disk_status_has_exactly_the_two_values_claude_code_writes() {
          let s = DiskStatus::Busy;
          assert_eq!(s, DiskStatus::Busy);
          assert_eq!(s, DiskStatus::Busy, "DiskStatus is Copy, not moved by comparison");
          assert_ne!(DiskStatus::Busy, DiskStatus::Idle);
      }

      #[test]
      fn millis_is_wide_enough_for_wall_clock_timestamps() {
          let now: Millis = 1_784_453_115_035;
          assert!(now > u64::from(u32::MAX), "u32 milliseconds would have wrapped in 1970");
      }
  }
  ```

- [ ] **Step 5: Run it and see it fail**

  ```bash
  cargo test -p fleet-core
  ```

  Expected failure: compilation error — `error[E0412]: cannot find type SessionId in this scope`, plus the same for `DiskStatus` and `Millis`.

- [ ] **Step 6: Implement the primitives**

  Insert into `fleet-core/src/state.rs`, between the module doc comment and `#[cfg(test)] mod tests`:

  ```rust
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

  /// The three values Claude Code writes to the session file's `status` field,
  /// read off its status writer rather than sampled from output (spec §3).
  /// `Waiting` is the on-disk `Blocked` signal, so hooks are not required to
  /// detect it. Any *other* string maps to `Idle` and must log a warning --
  /// silence there is how the two-valued error survived as long as it did.
  #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
  #[serde(rename_all = "lowercase")]
  pub enum DiskStatus {
      Busy,
      Idle,
      /// Claude is waiting on the user. `Facts::waiting_for` carries the reason.
      /// Rule 3 maps this straight to `Blocked` -- see the Amendment above.
      Waiting,
  }
  ```

- [ ] **Step 7: Run it and see it pass**

  ```bash
  cargo test -p fleet-core
  ```

  Expect `test result: ok. 4 passed; 0 failed`.

- [ ] **Step 8: Commit**

  ```bash
  git add fleet-core/src
  git commit -m "Add Millis, SessionId and DiskStatus primitives to fleet-core"
  ```

---

### Task 2: `SessionState` — six states and the attention predicate

`needs_attention()` is the load-bearing one: it decides which rows glow and which sessions run the escalation ladder. It must be exactly `Done | Blocked | Stalled | Failed` — the design's §5 table and §8's "applies to all four attention states" have to agree, and this function is where they meet.

**Files:**
- Modify: `fleet-core/src/state.rs`
- Modify: `fleet-core/src/lib.rs`
- Test: `fleet-core/src/state.rs` (`mod tests`, inline)

**Interfaces:**
- Consumes: nothing.
- Produces:
  ```rust
  pub enum SessionState { Busy, Idle, Done, Blocked, Stalled, Failed }
  impl SessionState {
      pub fn needs_attention(self) -> bool;
      pub fn label(self) -> &'static str;
  }
  ```

- [ ] **Step 1: Write the failing state test**

  Add to `mod tests` in `fleet-core/src/state.rs`:

  ```rust
      #[test]
      fn exactly_four_of_the_six_states_need_attention() {
          assert!(!SessionState::Busy.needs_attention(), "working is not a request");
          assert!(!SessionState::Idle.needs_attention(), "finished and acknowledged is quiet");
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
  ```

- [ ] **Step 2: Run it and see it fail**

  ```bash
  cargo test -p fleet-core state::tests::
  ```

  Expected failure: `error[E0433]: failed to resolve: use of undeclared type SessionState` (some toolchains phrase it `error[E0412]: cannot find type SessionState in this scope`).

- [ ] **Step 3: Implement `SessionState`**

  Insert into `fleet-core/src/state.rs` after the `DiskStatus` definition:

  ```rust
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
  ```

- [ ] **Step 4: Re-export it**

  Replace the `pub use` line in `fleet-core/src/lib.rs`:

  ```rust
  pub use state::{DiskStatus, Millis, SessionId, SessionState};
  ```

- [ ] **Step 5: Run it and see it pass**

  ```bash
  cargo test -p fleet-core state::tests::
  ```

  Expect `test result: ok. 7 passed; 0 failed`.

- [ ] **Step 6: Commit**

  ```bash
  git add fleet-core/src
  git commit -m "Add SessionState with the attention predicate and labels"
  ```

---

### Task 3: `HookEvent`, `Facts`, and the shared test fixture

`Facts` is the per-tick snapshot the binary assembles and the core consumes — the entire input surface of the model. The `testkit` module built here is the baseline every later test perturbs by one field; it is `#[cfg(test)]`, so it never ships.

This task also pins a standard-library guarantee that Rule 3 leans on: `Iterator::max_by_key` returns the **last** maximum, which is precisely the tie-break "same millisecond, later arrival wins".

**Files:**
- Modify: `fleet-core/src/state.rs`
- Modify: `fleet-core/src/lib.rs`
- Create: `fleet-core/src/testkit.rs`
- Test: `fleet-core/src/state.rs` (`mod tests`, inline)

**Interfaces:**
- Consumes: `SessionId`, `DiskStatus`, `Millis`.
- Produces:
  ```rust
  pub enum HookKind { Notification, Stop }
  pub struct HookEvent { pub kind: HookKind, pub at: Millis }
  pub struct Facts { /* 12 fields, exactly as README.md lists them */ }
  // #[cfg(test)] only:
  pub(crate) fn testkit::facts() -> Facts;
  ```

- [ ] **Step 1: Write the failing facts test**

  Add to `mod tests` in `fleet-core/src/state.rs`:

  ```rust
      #[test]
      fn the_baseline_fixture_is_a_live_busy_session_with_nothing_pending() {
          let f = crate::testkit::facts();
          assert!(f.session_file_present);
          assert!(f.process_live);
          assert_eq!(f.disk_status, DiskStatus::Busy);
          assert!(f.hook_events.is_empty());
          assert!(!f.tab_focused);
          assert!(!f.name.is_empty());
          assert!(!f.step.is_empty());
      }

      #[test]
      fn hook_events_carry_their_own_arrival_time() {
          let evs = [
              HookEvent { kind: HookKind::Notification, at: 10 },
              HookEvent { kind: HookKind::Stop, at: 20 },
          ];
          let last = evs.iter().max_by_key(|e| e.at).map(|e| e.kind);
          assert_eq!(last, Some(HookKind::Stop));
      }

      #[test]
      fn max_by_key_breaks_a_timestamp_tie_toward_the_later_arrival() {
          // Rule 3 leans on this documented std guarantee: `max_by_key` returns
          // the *last* maximum element. Two hooks stamped the same millisecond
          // therefore resolve to whichever the watcher read second.
          let evs = [
              HookEvent { kind: HookKind::Stop, at: 42 },
              HookEvent { kind: HookKind::Notification, at: 42 },
          ];
          let last = evs.iter().max_by_key(|e| e.at).map(|e| e.kind);
          assert_eq!(last, Some(HookKind::Notification));
      }
  ```

- [ ] **Step 2: Run it and see it fail**

  ```bash
  cargo test -p fleet-core state::tests::
  ```

  Expected failure: `error[E0433]: failed to resolve: could not find testkit in the crate root`, plus `cannot find struct HookEvent in this scope`.

- [ ] **Step 3: Implement `HookKind`, `HookEvent` and `Facts`**

  Insert into `fleet-core/src/state.rs` after the `SessionState` impl:

  ```rust
  /// The two Claude Code hooks `agent-fleet install-hooks` registers.
  ///
  /// The variant names are the wire names — Claude Code writes exactly
  /// `"Notification"` and `"Stop"` as `hook_event_name`, so the derived
  /// `Deserialize` needs no rename attribute.
  #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
  pub enum HookKind {
      /// Claude is waiting on the user — a permission prompt or a question.
      Notification,
      /// Claude finished its turn.
      Stop,
  }

  /// One line of `~/.local/state/agent-fleet/events.jsonl`, minus its session id.
  #[derive(Clone, Copy, Debug, Serialize, Deserialize)]
  pub struct HookEvent {
      pub kind: HookKind,
      /// When the hook fired, not when we read it. Rule 3 orders by this.
      pub at: Millis,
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
      pub status_updated_at: Millis,
      pub session_file_present: bool,
      /// Pid alive **and** `procStart` matching `/proc/<pid>/stat` field 22.
      /// Never derived from `disk_status`, which is only ever authoritative for
      /// what Claude said, never for whether the process exists.
      pub process_live: bool,
      /// Newest mtime across the transcript and the task files.
      pub last_activity_at: Millis,
      pub step: String,
      /// Hook lines that arrived since the last tick, in the order read.
      pub hook_events: Vec<HookEvent>,
      pub tab_focused: bool,
  }
  ```

- [ ] **Step 4: Add the test fixture module**

  `fleet-core/src/testkit.rs`:

  ```rust
  //! Fixture builders shared by the core's unit tests. Compiled only under
  //! `cfg(test)`, so none of this ships.
  //!
  //! Every test starts from one of these and perturbs a single field, which
  //! keeps each test's subject visible in its first two lines.

  use crate::state::{DiskStatus, Facts, SessionId};

  /// A live session, busy, recently active, no hooks pending, tab not focused.
  /// The unremarkable case.
  pub fn facts() -> Facts {
      Facts {
          pid: 131_419,
          session_id: SessionId::new("e5cc6d48-a8c9-4b17-b619-ef3065154ec3"),
          cwd: "/home/fxxx/projects/claude-overlay".to_string(),
          name: "claude-overlay-4f".to_string(),
          disk_status: DiskStatus::Busy,
          status_updated_at: 1_000,
          session_file_present: true,
          process_live: true,
          last_activity_at: 1_000,
          step: "Exploring project context".to_string(),
          hook_events: Vec::new(),
          tab_focused: false,
      }
  }
  ```

  And declare it in `fleet-core/src/lib.rs`, replacing the module list:

  ```rust
  pub mod state;

  #[cfg(test)]
  pub(crate) mod testkit;

  pub use state::{DiskStatus, Facts, HookEvent, HookKind, Millis, SessionId, SessionState};
  ```

- [ ] **Step 5: Run it and see it pass**

  ```bash
  cargo test -p fleet-core state::tests::
  ```

  Expect `test result: ok. 10 passed; 0 failed`.

- [ ] **Step 6: Commit**

  ```bash
  git add fleet-core/src
  git commit -m "Add HookEvent, Facts and the shared cfg(test) fixture module"
  ```

---

### Task 4: `Thresholds` and generation-keyed acknowledgment

This is the mechanism that stops one click from silencing a session forever. Acknowledgment is not a boolean but a recorded *generation*: `acked_gen == Some(attention_gen)`. A stale generation is not an acknowledgment, which is exactly what makes the `Done → Blocked` case in Task 7 work.

**Files:**
- Modify: `fleet-core/src/state.rs`
- Modify: `fleet-core/src/lib.rs`
- Modify: `fleet-core/src/testkit.rs`
- Test: `fleet-core/src/state.rs` (`mod tests`, inline)

**Interfaces:**
- Consumes: `SessionState`, `Millis`.
- Produces:
  ```rust
  pub struct Thresholds { pub stall_after: Millis, pub escalate_after: Millis, pub renotify_after: Millis }
  impl Default for Thresholds;
  pub struct Tracked { pub state: SessionState, pub attention_gen: u64, pub acked_gen: Option<u64>,
                       pub entered_at: Millis, pub notified_at: Option<Millis>,
                       pub renotified: bool, pub started_at: Millis }
  impl Tracked { pub fn acknowledged(&self) -> bool; pub fn show_alert(&self) -> bool; }
  // #[cfg(test)] only:
  pub(crate) fn testkit::th() -> Thresholds;
  pub(crate) fn testkit::tracked(state: SessionState, gen: u64, entered_at: Millis) -> Tracked;
  ```

- [ ] **Step 1: Write the failing acknowledgment test**

  Add to `mod tests` in `fleet-core/src/state.rs`:

  ```rust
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
          assert!(!t.acknowledged(), "an ack for a generation we never reached counts for nothing");
      }

      #[test]
      fn show_alert_needs_attention_and_the_absence_of_an_ack() {
          let mut t = crate::testkit::tracked(SessionState::Blocked, 3, 0);
          assert!(t.show_alert());

          t.acked_gen = Some(3);
          assert!(!t.show_alert(), "acknowledging silences the alert");
          assert_eq!(t.state, SessionState::Blocked, "but it does not change the state");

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
  ```

- [ ] **Step 2: Run it and see it fail**

  ```bash
  cargo test -p fleet-core state::tests::
  ```

  Expected failure: `error[E0433]: failed to resolve: could not find th in testkit`, plus `cannot find type Thresholds in this scope`.

- [ ] **Step 3: Implement `Thresholds` and `Tracked`**

  Insert into `fleet-core/src/state.rs` after the `Facts` definition:

  ```rust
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
  ```

- [ ] **Step 4: Extend the fixture module**

  Replace `fleet-core/src/testkit.rs` in full:

  ```rust
  //! Fixture builders shared by the core's unit tests. Compiled only under
  //! `cfg(test)`, so none of this ships.
  //!
  //! Every test starts from one of these and perturbs a single field, which
  //! keeps each test's subject visible in its first two lines.

  use crate::state::{DiskStatus, Facts, Millis, SessionId, SessionState, Thresholds, Tracked};

  /// A live session, busy, recently active, no hooks pending, tab not focused.
  /// The unremarkable case.
  pub fn facts() -> Facts {
      Facts {
          pid: 131_419,
          session_id: SessionId::new("e5cc6d48-a8c9-4b17-b619-ef3065154ec3"),
          cwd: "/home/fxxx/projects/claude-overlay".to_string(),
          name: "claude-overlay-4f".to_string(),
          disk_status: DiskStatus::Busy,
          status_updated_at: 1_000,
          session_file_present: true,
          process_live: true,
          last_activity_at: 1_000,
          step: "Exploring project context".to_string(),
          hook_events: Vec::new(),
          tab_focused: false,
      }
  }

  /// The design's §9 defaults: stall 3m, escalate 30s, re-notify 5m.
  pub fn th() -> Thresholds {
      Thresholds::default()
  }

  /// A session sitting in `state` since `entered_at`, at generation `gen`,
  /// unacknowledged and not yet notified.
  pub fn tracked(state: SessionState, gen: u64, entered_at: Millis) -> Tracked {
      Tracked {
          state,
          attention_gen: gen,
          acked_gen: None,
          entered_at,
          notified_at: None,
          renotified: false,
          started_at: 0,
      }
  }
  ```

- [ ] **Step 5: Re-export the new types**

  Replace the `pub use` line in `fleet-core/src/lib.rs`:

  ```rust
  pub use state::{
      DiskStatus, Facts, HookEvent, HookKind, Millis, SessionId, SessionState, Thresholds, Tracked,
  };
  ```

- [ ] **Step 6: Run it and see it pass**

  ```bash
  cargo test -p fleet-core state::tests::
  ```

  Expect `test result: ok. 14 passed; 0 failed`.

- [ ] **Step 7: Commit**

  ```bash
  git add fleet-core/src
  git commit -m "Add Thresholds and Tracked with generation-keyed acknowledgment"
  ```

---

### Task 5: `classify()` — transition rules 1, 2, 4, 5, 6, 7

The rule table from spec §5, minus the hook rule which Task 6 slots in. Priority order, first match wins: a missing session file outranks a dead process, which outranks everything else.

Rule 6 needs one clarification the spec's one-line form leaves implicit. "Idle **and acknowledged** → `Idle`" only carries over from a previous `Done` or `Idle`. If the previous tick was `Busy`, the session has done new work since, so this idle is a *fresh* finish and must alert again — otherwise a session answered once goes quiet forever, which is the exact failure the `Idle`/`Done` split exists to prevent.

**Files:**
- Modify: `fleet-core/src/state.rs`
- Test: `fleet-core/src/state.rs` (`mod tests`, inline)

**Interfaces:**
- Consumes: `Tracked`, `Facts`, `Thresholds`, `Millis`, `DiskStatus`, `SessionState`.
- Produces (private to the `state` module):
  ```rust
  fn classify(prev: Option<&Tracked>, facts: &Facts, th: &Thresholds, now: Millis)
      -> Option<SessionState>;   // None == rule 1, drop from the roster
  ```

- [ ] **Step 1: Write the failing tests for rules 1 and 2**

  Add to `mod tests` in `fleet-core/src/state.rs` (and add `use crate::testkit::{facts, th, tracked};` directly under the existing `use super::*;`):

  ```rust
      #[test]
      fn rule_1_a_missing_session_file_drops_the_session() {
          let mut f = facts();
          f.session_file_present = false;
          f.process_live = false;
          assert_eq!(classify(None, &f, &th(), 10_000), None, "a clean exit is not a failure");
      }

      #[test]
      fn rule_1_outranks_every_other_rule() {
          let mut f = facts();
          f.session_file_present = false;
          f.process_live = false; // rule 2 would say Failed
          f.hook_events = vec![HookEvent { kind: HookKind::Notification, at: 9_000 }];
          let prev = tracked(SessionState::Blocked, 1, 0);
          assert_eq!(classify(Some(&prev), &f, &th(), 10_000), None);
      }

      #[test]
      fn rule_2_a_dead_process_is_failed_however_fresh_the_session_file_looks() {
          let mut f = facts();
          f.process_live = false;
          f.disk_status = DiskStatus::Busy;
          f.status_updated_at = 9_999;
          assert_eq!(classify(None, &f, &th(), 10_000), Some(SessionState::Failed));
      }

      #[test]
      fn rule_2_outranks_the_disk_status_and_the_stall_threshold() {
          let mut f = facts();
          f.process_live = false;
          f.disk_status = DiskStatus::Idle;
          f.last_activity_at = 0;
          let mut prev = tracked(SessionState::Idle, 1, 0);
          prev.acked_gen = Some(1);
          assert_eq!(classify(Some(&prev), &f, &th(), 900_000), Some(SessionState::Failed));
      }
  ```

- [ ] **Step 2: Run it and see it fail**

  ```bash
  cargo test -p fleet-core state::tests::rule_
  ```

  Expected failure: `error[E0425]: cannot find function classify in this scope`.

- [ ] **Step 3: Implement `classify` with rules 1, 2, 5 and 7**

  Insert into `fleet-core/src/state.rs` after the `Tracked` impl:

  ```rust
  /// The transition rules from the design's §5, in priority order — first match
  /// wins. `None` is rule 1: drop the session from the roster entirely.
  ///
  /// The gap where rule 3 belongs is filled in Task 6.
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

      // 4. busy, but silent past the stall threshold
      if facts.disk_status == DiskStatus::Busy
          && now.saturating_sub(facts.last_activity_at) > th.stall_after
      {
          return Some(SessionState::Stalled);
      }

      // 5. busy
      if facts.disk_status == DiskStatus::Busy {
          return Some(SessionState::Busy);
      }

      // 6. idle, and the user has already seen this session finish.
      //    Only `Done`/`Idle` carry an ack forward: a `Busy` tick in between
      //    means new work happened, so the next idle is a fresh finish that has
      //    to alert again.
      if let Some(p) = prev
          && matches!(p.state, SessionState::Done | SessionState::Idle)
          && p.acknowledged()
      {
          return Some(SessionState::Idle);
      }

      // 7. idle, unacknowledged
      Some(SessionState::Done)
  }
  ```

- [ ] **Step 4: Run it and see rules 1 and 2 pass**

  ```bash
  cargo test -p fleet-core state::tests::rule_
  ```

  Expect `test result: ok. 4 passed; 0 failed`.

- [ ] **Step 5: Commit**

  ```bash
  git add fleet-core/src
  git commit -m "Add classify() with transition rules 1, 2, 5 and 7"
  ```

- [ ] **Step 6: Write the failing tests for the stall threshold, rule 4**

  Add to `mod tests` in `fleet-core/src/state.rs`:

  ```rust
      #[test]
      fn rule_4_busy_and_silent_past_the_threshold_is_stalled() {
          let mut f = facts();
          f.disk_status = DiskStatus::Busy;
          f.last_activity_at = 0;
          assert_eq!(classify(None, &f, &th(), 180_001), Some(SessionState::Stalled));
      }

      #[test]
      fn rule_4_is_strictly_greater_than_so_the_boundary_itself_is_still_busy() {
          let mut f = facts();
          f.last_activity_at = 0;
          assert_eq!(classify(None, &f, &th(), 180_000), Some(SessionState::Busy));
          assert_eq!(classify(None, &f, &th(), 179_999), Some(SessionState::Busy));
      }

      #[test]
      fn rule_4_respects_a_configured_threshold_rather_than_a_hardcoded_one() {
          let mut f = facts();
          f.last_activity_at = 0;
          let quick = Thresholds { stall_after: 5_000, ..Thresholds::default() };
          assert_eq!(classify(None, &f, &quick, 5_001), Some(SessionState::Stalled));
          assert_eq!(classify(None, &f, &quick, 5_000), Some(SessionState::Busy));
      }

      #[test]
      fn rule_4_never_manufactures_a_stall_when_our_clock_runs_behind() {
          // Wall-clock skew between us and whoever wrote the transcript must not
          // turn into a phantom alert, so the subtraction saturates.
          let mut f = facts();
          f.last_activity_at = 900_000;
          assert_eq!(classify(None, &f, &th(), 1_000), Some(SessionState::Busy));
      }

      #[test]
      fn rule_4_only_applies_to_busy_sessions() {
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
      fn rule_5_busy_with_recent_activity_is_just_busy() {
          let mut f = facts();
          f.last_activity_at = 9_000;
          assert_eq!(classify(None, &f, &th(), 10_000), Some(SessionState::Busy));
      }
  ```

- [ ] **Step 7: Run it and see it pass**

  These exercise the rule-4 branch written in Step 3, so they should pass on the first run — the point is to pin the boundary, the saturating subtraction, and the configurability, each of which is a plausible one-character regression.

  ```bash
  cargo test -p fleet-core state::tests::rule_
  ```

  Expect `test result: ok. 10 passed; 0 failed`. If `rule_4_is_strictly_greater_than...` fails with `Stalled` where `Busy` was expected, the comparison was written `>=` instead of `>`.

- [ ] **Step 8: Write the failing tests for the Idle/Done split, rules 6 and 7**

  Add to `mod tests` in `fleet-core/src/state.rs`:

  ```rust
      #[test]
      fn rule_6_idle_after_an_acknowledged_finish_is_idle() {
          let mut f = facts();
          f.disk_status = DiskStatus::Idle;
          let mut prev = tracked(SessionState::Done, 1, 5_000);
          prev.acked_gen = Some(1);
          assert_eq!(classify(Some(&prev), &f, &th(), 10_000), Some(SessionState::Idle));
      }

      #[test]
      fn rule_6_keeps_a_settled_session_idle_tick_after_tick() {
          let mut f = facts();
          f.disk_status = DiskStatus::Idle;
          let mut prev = tracked(SessionState::Idle, 1, 5_000);
          prev.acked_gen = Some(1);
          assert_eq!(classify(Some(&prev), &f, &th(), 9_999_000), Some(SessionState::Idle));
      }

      #[test]
      fn rule_7_idle_without_an_ack_is_done() {
          let mut f = facts();
          f.disk_status = DiskStatus::Idle;
          let prev = tracked(SessionState::Done, 1, 5_000); // acked_gen is None
          assert_eq!(classify(Some(&prev), &f, &th(), 10_000), Some(SessionState::Done));
      }

      #[test]
      fn rule_7_a_stale_ack_does_not_count() {
          let mut f = facts();
          f.disk_status = DiskStatus::Idle;
          let mut prev = tracked(SessionState::Done, 4, 5_000);
          prev.acked_gen = Some(3);
          assert_eq!(classify(Some(&prev), &f, &th(), 10_000), Some(SessionState::Done));
      }

      #[test]
      fn rule_7_a_finished_turn_is_done_even_when_the_previous_alert_was_acked() {
          // The session was acked, then went Busy, and has now finished again.
          // Carrying the old ack across the Busy tick would silence every
          // subsequent turn for the rest of the session's life.
          let mut f = facts();
          f.disk_status = DiskStatus::Idle;
          let mut prev = tracked(SessionState::Busy, 1, 5_000);
          prev.acked_gen = Some(1);
          assert_eq!(classify(Some(&prev), &f, &th(), 10_000), Some(SessionState::Done));
      }

      #[test]
      fn rule_7_an_answered_prompt_that_settles_straight_to_idle_is_done() {
          // Blocked -> idle-on-disk with no Busy tick in between: the turn
          // completed inside one tick, and a completed turn wants you.
          let mut f = facts();
          f.disk_status = DiskStatus::Idle;
          let mut prev = tracked(SessionState::Blocked, 2, 5_000);
          prev.acked_gen = Some(2);
          assert_eq!(classify(Some(&prev), &f, &th(), 10_000), Some(SessionState::Done));
      }

      #[test]
      fn rule_7_a_session_first_seen_already_idle_is_done() {
          // Deliberate, and worth knowing about: with no history we cannot tell a
          // session that finished two seconds ago from one that finished
          // yesterday, and rule 6 requires an acknowledgment we do not have. If
          // the cold-start amber wall proves annoying, the fix belongs in Phase
          // 3's Roster as a first-tick ack sweep, not in this rule.
          let mut f = facts();
          f.disk_status = DiskStatus::Idle;
          assert_eq!(classify(None, &f, &th(), 10_000), Some(SessionState::Done));
      }
  ```

- [ ] **Step 9: Run it and see it pass**

  ```bash
  cargo test -p fleet-core state::tests::rule_
  ```

  Expect `test result: ok. 17 passed; 0 failed`. A failure in `rule_7_a_finished_turn_is_done_...` means the `matches!(p.state, Done | Idle)` guard was dropped from rule 6.

- [ ] **Step 10: Commit**

  ```bash
  git add fleet-core/src
  git commit -m "Pin the stall boundary and the Idle/Done split with rule tests"
  ```

---

### Task 6: `classify()` rule 3 — hooks, resolved by recency

The subtle one. Several hooks can land inside a single tick, and the **chronologically last** one decides — never the most alarming. A `Notification` followed by a `Stop` is ordinary: the user answered a prompt quickly. Resolving by event type instead would leave that session showing `Blocked` after it had already finished, which is precisely the wrong answer forever.

Ordering is by `HookEvent::at`, not by position in the vector, because the watcher can hand us a batch assembled from more than one read. Ties go to the later arrival.

**Files:**
- Modify: `fleet-core/src/state.rs`
- Modify: `fleet-core/src/testkit.rs`
- Test: `fleet-core/src/state.rs` (`mod tests`, inline)

**Interfaces:**
- Consumes: `HookEvent`, `HookKind`, `Facts`.
- Produces: rule 3 inside the existing `classify` signature; no new public surface.
  ```rust
  // #[cfg(test)] only:
  pub(crate) fn testkit::hook(kind: HookKind, at: Millis) -> HookEvent;
  ```

- [ ] **Step 1: Add the hook fixture helper**

  Append to `fleet-core/src/testkit.rs`, and extend its `use` line to
  `use crate::state::{DiskStatus, Facts, HookEvent, HookKind, Millis, SessionId, SessionState, Thresholds, Tracked};`:

  ```rust
  /// A hook event, stamped at `at`.
  pub fn hook(kind: HookKind, at: Millis) -> HookEvent {
      HookEvent { kind, at }
  }
  ```

- [ ] **Step 2: Write the failing rule 3 tests**

  Add to `mod tests` in `fleet-core/src/state.rs`, and extend the testkit import to
  `use crate::testkit::{facts, hook, th, tracked};`:

  ```rust
      #[test]
      fn rule_3_a_notification_means_blocked() {
          let mut f = facts();
          f.hook_events = vec![hook(HookKind::Notification, 2_000)];
          assert_eq!(classify(None, &f, &th(), 3_000), Some(SessionState::Blocked));
      }

      #[test]
      fn rule_3_a_stop_means_done() {
          let mut f = facts();
          f.hook_events = vec![hook(HookKind::Stop, 2_000)];
          assert_eq!(classify(None, &f, &th(), 3_000), Some(SessionState::Done));
      }

      #[test]
      fn rule_3_the_chronologically_last_event_wins_not_the_most_alarming() {
          // A prompt answered quickly inside one tick is ordinary. Resolving by
          // event type would leave this session showing Blocked after it had
          // already finished.
          let mut f = facts();
          f.hook_events = vec![hook(HookKind::Notification, 1_000), hook(HookKind::Stop, 2_000)];
          assert_eq!(
              classify(None, &f, &th(), 3_000),
              Some(SessionState::Done),
              "Notification then Stop in one tick is Done, not Blocked"
          );
      }

      #[test]
      fn rule_3_a_stop_followed_by_a_notification_is_blocked() {
          let mut f = facts();
          f.hook_events = vec![hook(HookKind::Stop, 1_000), hook(HookKind::Notification, 2_000)];
          assert_eq!(classify(None, &f, &th(), 3_000), Some(SessionState::Blocked));
      }

      #[test]
      fn rule_3_resolves_by_timestamp_not_by_position_in_the_vector() {
          // The watcher may assemble one tick's batch from more than one read.
          let mut f = facts();
          f.hook_events = vec![hook(HookKind::Stop, 5_000), hook(HookKind::Notification, 1_000)];
          assert_eq!(classify(None, &f, &th(), 6_000), Some(SessionState::Done));
      }

      #[test]
      fn rule_3_breaks_a_timestamp_tie_toward_the_later_arrival() {
          let mut f = facts();
          f.hook_events = vec![hook(HookKind::Stop, 7_000), hook(HookKind::Notification, 7_000)];
          assert_eq!(classify(None, &f, &th(), 8_000), Some(SessionState::Blocked));

          f.hook_events = vec![hook(HookKind::Notification, 7_000), hook(HookKind::Stop, 7_000)];
          assert_eq!(classify(None, &f, &th(), 8_000), Some(SessionState::Done));
      }

      #[test]
      fn rule_3_survives_a_long_burst() {
          let mut f = facts();
          f.hook_events = vec![
              hook(HookKind::Notification, 1_000),
              hook(HookKind::Stop, 2_000),
              hook(HookKind::Notification, 3_000),
              hook(HookKind::Stop, 4_000),
              hook(HookKind::Notification, 5_000),
              hook(HookKind::Stop, 6_000),
          ];
          assert_eq!(classify(None, &f, &th(), 7_000), Some(SessionState::Done));
      }

      #[test]
      fn rule_3_outranks_the_disk_status() {
          // Disk still says busy because Claude has not flushed the status yet;
          // the Stop hook is the more precise signal and wins.
          let mut f = facts();
          f.disk_status = DiskStatus::Busy;
          f.hook_events = vec![hook(HookKind::Stop, 2_000)];
          assert_eq!(classify(None, &f, &th(), 3_000), Some(SessionState::Done));
      }

      #[test]
      fn rule_3_outranks_the_stall_threshold() {
          // This is the whole point of installing hooks: a permission prompt is
          // otherwise indistinguishable from a slow tool call.
          let mut f = facts();
          f.disk_status = DiskStatus::Busy;
          f.last_activity_at = 0;
          f.hook_events = vec![hook(HookKind::Notification, 1_000)];
          assert_eq!(
              classify(None, &f, &th(), 900_000),
              Some(SessionState::Blocked),
              "Blocked is the honest answer, Stalled is the guess"
          );
      }

      #[test]
      fn rule_3_outranks_rule_6_so_a_new_turn_reopens_an_acknowledged_session() {
          let mut f = facts();
          f.disk_status = DiskStatus::Idle;
          f.hook_events = vec![hook(HookKind::Stop, 9_000)];
          let mut prev = tracked(SessionState::Idle, 1, 0);
          prev.acked_gen = Some(1);
          assert_eq!(classify(Some(&prev), &f, &th(), 10_000), Some(SessionState::Done));
      }

      #[test]
      fn rule_3_yields_to_rules_1_and_2() {
          let mut f = facts();
          f.hook_events = vec![hook(HookKind::Stop, 9_000)];

          f.process_live = false;
          assert_eq!(classify(None, &f, &th(), 10_000), Some(SessionState::Failed));

          f.session_file_present = false;
          assert_eq!(classify(None, &f, &th(), 10_000), None);
      }

      #[test]
      fn an_empty_hook_batch_falls_through_to_the_disk_status() {
          let mut f = facts();
          f.hook_events = Vec::new();
          assert_eq!(classify(None, &f, &th(), 2_000), Some(SessionState::Busy));
      }
  ```

- [ ] **Step 3: Run it and see it fail**

  ```bash
  cargo test -p fleet-core state::tests::rule_3
  ```

  Expected failure: ten of the eleven `rule_3_*` tests fail with `assertion left == right failed; left: Some(Busy); right: Some(Done)` (or `Some(Blocked)`) — `classify` currently ignores `hook_events` entirely.

- [ ] **Step 4: Implement rule 3**

  Insert into `classify` in `fleet-core/src/state.rs`, between the rule 2 block and the rule 4 block:

  ```rust
      // 3. hooks are the precise signal and outrank the disk status. The
      //    chronologically *last* event decides — never the most alarming one.
      //    `max_by_key` returns the last maximum, which gives the tie-break we
      //    want for nothing: same millisecond, later arrival wins.
      if let Some(last) = facts.hook_events.iter().max_by_key(|e| e.at) {
          return Some(match last.kind {
              HookKind::Notification => SessionState::Blocked,
              HookKind::Stop => SessionState::Done,
          });
      }
  ```

- [ ] **Step 5: Run it and see it pass**

  ```bash
  cargo test -p fleet-core state::tests::
  ```

  Expect `test result: ok. 43 passed; 0 failed`. Every earlier rule test must still pass — if `rule_2_outranks_...` broke, rule 3 was inserted above rule 2 rather than below it.

- [ ] **Step 6: Commit**

  ```bash
  git add fleet-core/src
  git commit -m "Add transition rule 3: hook events resolved by recency"
  ```

---

### Task 7: `derive()` — generation bookkeeping and the record fold

`classify` says *what* state the session is in. `derive` maintains everything else: when the state was entered, which attention generation is current, whether the outstanding ack still counts, and whether the escalation ladder should restart.

Three rules meet here, and the third is the one this whole design exists for:

1. Entering an attention state from a calm one bumps `attention_gen`.
2. Moving between two **different** attention states bumps it too.
3. Leaving an attention state on its own counts as an acknowledgment.

Rule 2 is what stops a `Done → Blocked` transition from inheriting the `Done`'s ack. Without it, a permission prompt sits silently forever behind an ack the user gave for something else entirely.

**Files:**
- Modify: `fleet-core/src/state.rs`
- Modify: `fleet-core/src/lib.rs`
- Test: `fleet-core/src/state.rs` (`mod tests`, inline)

**Interfaces:**
- Consumes: `classify`, `Tracked`, `Facts`, `Thresholds`, `Millis`.
- Produces:
  ```rust
  pub fn derive(prev: Option<&Tracked>, facts: &Facts, th: &Thresholds, now: Millis)
      -> Option<Tracked>;   // None == drop from the roster
  ```

- [ ] **Step 1: Write the failing tests for first sight and dropping**

  Add to `mod tests` in `fleet-core/src/state.rs`:

  ```rust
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
          assert_eq!(t.attention_gen, 1, "generation 0 means no episode has ever happened");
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
          assert_eq!(t2.entered_at, 3_000, "entered_at tracks the state, started_at does not");
      }
  ```

- [ ] **Step 2: Run it and see it fail**

  ```bash
  cargo test -p fleet-core state::tests::
  ```

  Expected failure: `error[E0425]: cannot find function derive in this scope`.

- [ ] **Step 3: Implement `derive`**

  Insert into `fleet-core/src/state.rs` after `classify`:

  ```rust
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
  ```

- [ ] **Step 4: Export it and confirm the first tests pass**

  Replace the `pub use` line in `fleet-core/src/lib.rs`:

  ```rust
  pub use state::{
      derive, DiskStatus, Facts, HookEvent, HookKind, Millis, SessionId, SessionState, Thresholds,
      Tracked,
  };
  ```

  ```bash
  cargo test -p fleet-core state::tests::
  ```

  Expect `test result: ok. 47 passed; 0 failed`.

- [ ] **Step 5: Commit**

  ```bash
  git add fleet-core/src
  git commit -m "Add derive() folding facts into the tracked record"
  ```

- [ ] **Step 6: Write the failing generation tests, including the headline case**

  Add to `mod tests` in `fleet-core/src/state.rs`:

  ```rust
      #[test]
      fn entering_attention_from_calm_increments_the_generation() {
          let prev = tracked(SessionState::Busy, 0, 1_000);
          let mut f = facts();
          f.hook_events = vec![hook(HookKind::Notification, 4_000)];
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
          f.hook_events = vec![hook(HookKind::Notification, 40_000)];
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
          assert!(prev.acknowledged(), "precondition: the Done was acknowledged");

          let mut f = facts();
          f.hook_events = vec![hook(HookKind::Notification, 60_000)];
          let t = derive(Some(&prev), &f, &th(), 61_000).unwrap();

          assert_eq!(t.state, SessionState::Blocked);
          assert_eq!(t.attention_gen, 2, "a different attention state is a new episode");
          assert_eq!(t.acked_gen, Some(1), "the old ack is kept but is now stale");
          assert!(!t.acknowledged(), "the prompt must not hide behind the ack for the turn");
          assert!(t.show_alert());
          assert_eq!(t.entered_at, 61_000);
          assert_eq!(t.notified_at, None, "escalation is per generation and restarts");
          assert!(!t.renotified);
      }

      #[test]
      fn every_hop_between_two_different_attention_states_bumps_the_generation() {
          let mut t = tracked(SessionState::Done, 1, 1_000);
          t.acked_gen = Some(1);

          // Done -> Blocked
          let mut f = facts();
          f.hook_events = vec![hook(HookKind::Notification, 2_000)];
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
          assert!(!prev.acknowledged(), "precondition: it was never acknowledged");

          let t = derive(Some(&prev), &facts(), &th(), 2_000).unwrap();
          assert_eq!(t.state, SessionState::Busy);
          assert_eq!(t.attention_gen, 1, "leaving does not open a new episode");
          assert_eq!(t.acked_gen, Some(1));
          assert!(t.acknowledged());
          assert!(!t.show_alert());
          assert_eq!(t.notified_at, None, "the ladder is reset for the next episode");
      }

      #[test]
      fn re_entering_attention_after_leaving_alerts_again() {
          let prev = tracked(SessionState::Done, 1, 1_000);
          let busy = derive(Some(&prev), &facts(), &th(), 2_000).unwrap();
          assert!(busy.acknowledged());

          let mut f = facts();
          f.hook_events = vec![hook(HookKind::Stop, 8_000)];
          let done = derive(Some(&busy), &f, &th(), 9_000).unwrap();
          assert_eq!(done.state, SessionState::Done);
          assert_eq!(done.attention_gen, 2);
          assert!(!done.acknowledged(), "the auto-ack was for the previous episode");
          assert!(done.show_alert());
      }

      #[test]
      fn a_focused_tab_acknowledges_an_episode_that_opens_this_very_tick() {
          let prev = tracked(SessionState::Busy, 0, 1_000);
          let mut f = facts();
          f.hook_events = vec![hook(HookKind::Notification, 4_000)];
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
          f.hook_events = vec![hook(HookKind::Notification, 2_000)];
          f.tab_focused = true;
          let t = derive(Some(&prev), &f, &th(), 3_000).unwrap();
          assert_eq!(t.state, SessionState::Blocked, "you still have not answered it");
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

          // a permission prompt lands
          let mut f = facts();
          f.hook_events = vec![hook(HookKind::Notification, 2_000)];
          let t = derive(Some(&t), &f, &th(), 2_500).unwrap();
          assert_eq!((t.state, t.attention_gen), (SessionState::Blocked, 1));
          assert!(t.show_alert());

          // the user answers, claude goes back to work
          let t = derive(Some(&t), &facts(), &th(), 3_000).unwrap();
          assert_eq!((t.state, t.attention_gen), (SessionState::Busy, 1));
          assert!(!t.show_alert());

          // it finishes
          let mut f = facts();
          f.hook_events = vec![hook(HookKind::Stop, 4_000)];
          let t = derive(Some(&t), &f, &th(), 4_500).unwrap();
          assert_eq!((t.state, t.attention_gen), (SessionState::Done, 2));
          assert!(t.show_alert(), "a fresh finish alerts even though the prompt was acked");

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
  ```

- [ ] **Step 7: Run it and see it pass**

  All of these exercise the `derive` written in Step 3, so they should pass first time. Their job is to pin the behaviour against regression — especially the headline case, which is one deleted `else` away from being wrong.

  ```bash
  cargo test -p fleet-core state::tests::
  ```

  Expect `test result: ok. 58 passed; 0 failed`. If `done_to_blocked_starts_a_new_generation_...` fails with `attention_gen: 1`, the generation bump was gated on `!prev.state.needs_attention()` instead of on the state simply having changed.

- [ ] **Step 8: Commit**

  ```bash
  git add fleet-core/src
  git commit -m "Pin generation bookkeeping: Done to Blocked never inherits an ack"
  ```

---

### Task 8: `Effect` and `escalate()` — the two timers

The panel is always visible, so an immediate popup is redundant when the user is already looking at the screen. Escalation is therefore deliberately slow: silent at t+0, one notification at `escalate_after`, one re-notification at `renotify_after`, then permanent silence for that generation.

Both timers are measured from `entered_at`, matching the design's §8 table, whose column is "Elapsed" with rows t+0 / t+30s / t+5m. Escalation state lives per attention generation, and `derive` already clears `notified_at`/`renotified` whenever a new generation opens — so a new attention event after an acknowledgment starts a fresh ladder for free.

**Files:**
- Create: `fleet-core/src/alert.rs`
- Modify: `fleet-core/src/lib.rs`
- Test: `fleet-core/src/alert.rs` (`mod tests`, inline)

**Interfaces:**
- Consumes: `Tracked`, `Facts`, `Thresholds`, `SessionState`, `SessionId`, `Millis`, `derive`.
- Produces:
  ```rust
  pub enum Effect {
      Notify { session_id: SessionId, name: String, state: SessionState, step: String },
      Play,
  }
  pub fn escalate(t: &Tracked, facts: &Facts, th: &Thresholds, now: Millis) -> (Tracked, Vec<Effect>);
  ```

- [ ] **Step 1: Write the failing ladder tests**

  Create `fleet-core/src/alert.rs`:

  ```rust
  //! Escalation timers and the effects the shell runs on our behalf.

  #[cfg(test)]
  mod tests {
      // `use super::*` already carries Facts, SessionId, SessionState,
      // Thresholds and Tracked in via this module's own imports.
      use super::*;
      use crate::state::{HookKind, derive};
      use crate::testkit::{facts, hook, th, tracked};

      #[test]
      fn a_calm_session_never_escalates() {
          for state in [SessionState::Busy, SessionState::Idle] {
              let t = tracked(state, 0, 0);
              let (next, fx) = escalate(&t, &facts(), &th(), 10_000_000);
              assert!(fx.is_empty(), "{} must stay silent", state.label());
              assert_eq!(next.notified_at, None);
          }
      }

      #[test]
      fn attention_is_silent_at_t_plus_zero() {
          let t = tracked(SessionState::Done, 1, 1_000);
          let (next, fx) = escalate(&t, &facts(), &th(), 1_000);
          assert!(fx.is_empty(), "the row highlight is the whole alert at t+0");
          assert_eq!(next.notified_at, None);
      }

      #[test]
      fn nothing_fires_one_millisecond_before_the_threshold() {
          let t = tracked(SessionState::Done, 1, 1_000);
          let (next, fx) = escalate(&t, &facts(), &th(), 30_999);
          assert!(fx.is_empty());
          assert_eq!(next.notified_at, None);
      }

      #[test]
      fn the_notification_fires_exactly_at_escalate_after() {
          let t = tracked(SessionState::Blocked, 1, 1_000);
          let f = facts();
          let (next, fx) = escalate(&t, &f, &th(), 31_000);
          assert_eq!(
              fx,
              vec![
                  Effect::Notify {
                      session_id: f.session_id.clone(),
                      name: f.name.clone(),
                      state: SessionState::Blocked,
                      step: f.step.clone(),
                  },
                  Effect::Play,
              ]
          );
          assert_eq!(next.notified_at, Some(31_000));
          assert!(!next.renotified);
      }

      #[test]
      fn the_notification_fires_once_and_not_again_on_later_ticks() {
          let t = tracked(SessionState::Done, 1, 1_000);
          let (t, fx) = escalate(&t, &facts(), &th(), 31_000);
          assert_eq!(fx.len(), 2);

          let (t, fx) = escalate(&t, &facts(), &th(), 31_001);
          assert!(fx.is_empty());
          let (t, fx) = escalate(&t, &facts(), &th(), 120_000);
          assert!(fx.is_empty());
          assert_eq!(t.notified_at, Some(31_000), "the first stamp is preserved");
      }

      #[test]
      fn the_re_notification_fires_once_at_renotify_after_measured_from_entry() {
          let t = tracked(SessionState::Done, 1, 1_000);
          let (t, _) = escalate(&t, &facts(), &th(), 31_000);

          let (t, fx) = escalate(&t, &facts(), &th(), 300_999);
          assert!(fx.is_empty(), "one millisecond early");
          assert!(!t.renotified);

          let (t, fx) = escalate(&t, &facts(), &th(), 301_000);
          assert_eq!(fx.len(), 2, "t+5m from entered_at, as the design's table reads");
          assert!(t.renotified);
      }

      #[test]
      fn escalation_stops_permanently_after_the_re_notification() {
          let t = tracked(SessionState::Blocked, 1, 0);
          let (t, _) = escalate(&t, &facts(), &th(), 30_000);
          let (t, fx) = escalate(&t, &facts(), &th(), 300_000);
          assert_eq!(fx.len(), 2);

          for now in [300_001, 600_000, 3_600_000, 86_400_000] {
              let (later, fx) = escalate(&t, &facts(), &th(), now);
              assert!(fx.is_empty(), "no third notification, ever (now = {now})");
              assert!(later.renotified);
          }
      }

      #[test]
      fn an_acknowledged_alert_never_escalates() {
          let mut t = tracked(SessionState::Blocked, 2, 0);
          t.acked_gen = Some(2);
          let (next, fx) = escalate(&t, &facts(), &th(), 999_000);
          assert!(fx.is_empty());
          assert_eq!(next.notified_at, None);
      }

      #[test]
      fn acknowledging_between_the_two_notifications_cancels_the_second() {
          let t = tracked(SessionState::Done, 1, 0);
          let (mut t, fx) = escalate(&t, &facts(), &th(), 30_000);
          assert_eq!(fx.len(), 2);

          t.acked_gen = Some(1); // the user clicks the row
          let (t, fx) = escalate(&t, &facts(), &th(), 300_000);
          assert!(fx.is_empty());
          assert!(!t.renotified);
      }

      #[test]
      fn a_new_generation_escalates_from_scratch() {
          // derive() clears notified_at/renotified when a generation opens, so
          // escalate() must treat the fresh entered_at as a fresh t+0 even though
          // the previous episode had already exhausted its ladder.
          let mut prev = tracked(SessionState::Done, 1, 0);
          prev.acked_gen = Some(1);
          prev.notified_at = Some(30_000);
          prev.renotified = true;

          let mut f = facts();
          f.hook_events = vec![hook(HookKind::Notification, 400_000)];
          let t = derive(Some(&prev), &f, &th(), 400_500).unwrap();
          assert_eq!(t.attention_gen, 2);

          let (t, fx) = escalate(&t, &f, &th(), 400_500);
          assert!(fx.is_empty(), "silent at t+0 of the new episode");
          let (t, fx) = escalate(&t, &f, &th(), 430_500);
          assert_eq!(fx.len(), 2, "and notifies 30s into it");
          assert_eq!(t.notified_at, Some(430_500));
      }

      #[test]
      fn every_attention_state_escalates_and_no_other_state_does() {
          for state in [
              SessionState::Done,
              SessionState::Blocked,
              SessionState::Stalled,
              SessionState::Failed,
          ] {
              let t = tracked(state, 1, 0);
              let (_, fx) = escalate(&t, &facts(), &th(), 30_000);
              assert_eq!(fx.len(), 2, "{} must escalate", state.label());
          }
          for state in [SessionState::Busy, SessionState::Idle] {
              let t = tracked(state, 1, 0);
              let (_, fx) = escalate(&t, &facts(), &th(), 30_000);
              assert!(fx.is_empty(), "{} must stay silent", state.label());
          }
      }

      #[test]
      fn the_notification_carries_everything_the_shell_needs_to_render_it() {
          let mut f = facts();
          f.session_id = SessionId::new("abc-123");
          f.name = "fastcull-7b".to_string();
          f.step = "Edit: src/main.rs".to_string();
          let t = tracked(SessionState::Stalled, 1, 0);
          let (_, fx) = escalate(&t, &f, &th(), 30_000);
          assert_eq!(
              fx[0],
              Effect::Notify {
                  session_id: SessionId::new("abc-123"),
                  name: "fastcull-7b".to_string(),
                  state: SessionState::Stalled,
                  step: "Edit: src/main.rs".to_string(),
              }
          );
      }

      #[test]
      fn a_custom_threshold_moves_both_rungs_of_the_ladder() {
          let quick = Thresholds { escalate_after: 1_000, renotify_after: 4_000, stall_after: 10 };
          let t = tracked(SessionState::Done, 1, 0);
          let (t, fx) = escalate(&t, &facts(), &quick, 999);
          assert!(fx.is_empty());
          let (t, fx) = escalate(&t, &facts(), &quick, 1_000);
          assert_eq!(fx.len(), 2);
          let (t, fx) = escalate(&t, &facts(), &quick, 3_999);
          assert!(fx.is_empty());
          let (_, fx) = escalate(&t, &facts(), &quick, 4_000);
          assert_eq!(fx.len(), 2);
      }
  }
  ```

  And declare the module in `fleet-core/src/lib.rs`, replacing the module list and the `pub use`:

  ```rust
  pub mod alert;
  pub mod state;

  #[cfg(test)]
  pub(crate) mod testkit;

  pub use alert::{Effect, escalate};
  pub use state::{
      derive, DiskStatus, Facts, HookEvent, HookKind, Millis, SessionId, SessionState, Thresholds,
      Tracked,
  };
  ```

- [ ] **Step 2: Run it and see it fail**

  ```bash
  cargo test -p fleet-core alert::
  ```

  Expected failure: `error[E0425]: cannot find function escalate in this scope`, plus `cannot find type Effect in this scope`.

- [ ] **Step 3: Implement `Effect` and `escalate`**

  Insert into `fleet-core/src/alert.rs`, between the module doc comment and `#[cfg(test)] mod tests`:

  ```rust
  use crate::state::{Facts, Millis, SessionId, SessionState, Thresholds, Tracked};

  /// Something for the shell to do. The core never performs an effect, which is
  /// what keeps it free of the filesystem, DBus and the notification daemon.
  #[derive(Clone, PartialEq, Debug)]
  pub enum Effect {
      Notify {
          session_id: SessionId,
          name: String,
          state: SessionState,
          step: String,
      },
      /// Emitted immediately after every `Notify`. `Thresholds` deliberately
      /// carries no sound flag — the core has no business reading config — so the
      /// shell drops this effect when `alert.sound` is false.
      Play,
  }

  /// Run the escalation ladder for one session for one tick.
  ///
  /// | elapsed since `entered_at` | behaviour                                  |
  /// |----------------------------|--------------------------------------------|
  /// | 0                          | silent; the row highlight is the whole alert |
  /// | `escalate_after`           | notify, once                                |
  /// | `renotify_after`           | re-notify, once, then never again           |
  ///
  /// Both rungs are measured from `entered_at`, matching the design's §8 table.
  /// The ladder is per attention generation: `derive` clears `notified_at` and
  /// `renotified` whenever a new generation opens, so a fresh episode after an
  /// acknowledgment starts over without any special casing here.
  pub fn escalate(
      t: &Tracked,
      facts: &Facts,
      th: &Thresholds,
      now: Millis,
  ) -> (Tracked, Vec<Effect>) {
      let mut next = t.clone();

      if !t.show_alert() {
          return (next, Vec::new());
      }

      let elapsed = now.saturating_sub(t.entered_at);

      if t.notified_at.is_none() {
          if elapsed >= th.escalate_after {
              next.notified_at = Some(now);
              return (next, notify(facts, t.state));
          }
          return (next, Vec::new());
      }

      if !t.renotified && elapsed >= th.renotify_after {
          next.renotified = true;
          return (next, notify(facts, t.state));
      }

      (next, Vec::new())
  }

  fn notify(facts: &Facts, state: SessionState) -> Vec<Effect> {
      vec![
          Effect::Notify {
              session_id: facts.session_id.clone(),
              name: facts.name.clone(),
              state,
              step: facts.step.clone(),
          },
          Effect::Play,
      ]
  }
  ```

- [ ] **Step 4: Run it and see it pass**

  ```bash
  cargo test -p fleet-core
  ```

  Expect `test result: ok. 71 passed; 0 failed`. If `the_re_notification_fires_once_at_renotify_after_...` fires at 331_000 instead of 301_000, the second rung was measured from `notified_at` rather than from `entered_at`.

- [ ] **Step 5: Commit**

  ```bash
  git add fleet-core/src
  git commit -m "Add Effect and escalate() with the silent, notify, re-notify ladder"
  ```

---

### Task 9: `agent-fleet` config — TOML load, save, and `thresholds()`

The last piece of Phase 1, and the only one that touches a disk. `Config::load()` never fails: a missing, unreadable or malformed file yields the defaults, because a monitor that refuses to start over a typo in its own config is worse than no monitor. Everything else in the binary waits for Phase 2.

Two small pieces are hand-rolled rather than pulled in as dependencies, because neither `humantime` nor `dirs` appears in the plan's tech stack:

- `parse_duration_ms` accepts `ms`/`s`/`m`/`h` and a bare number (seconds), and returns `None` rather than erroring, so a junk value degrades to the default.
- `config_dir_from` implements the XDG lookup as a pure function of two environment values, so the path logic is testable without mutating the process environment.

**Files:**
- Create: `agent-fleet/src/lib.rs`
- Create: `agent-fleet/src/config.rs`
- Modify: `agent-fleet/src/main.rs`
- Test: `agent-fleet/src/config.rs` (`mod tests`, inline)

**Interfaces:**
- Consumes: `fleet_core::{Millis, Thresholds}`.
- Produces:
  ```rust
  pub enum Edge { Left, Right }
  pub struct Config { pub panel: PanelCfg, pub alert: AlertCfg, pub focus: FocusCfg }
  pub struct PanelCfg { pub edge: Edge, pub offset_x: f32, pub offset_y: f32, pub width: f32, pub always_on_top: bool }
  pub struct AlertCfg { pub escalate_after: String, pub renotify_after: String, pub stall_after: String, pub sound: bool }
  pub struct FocusCfg { pub prefer: Vec<String> }
  impl Config {
      pub fn load() -> Self;
      pub fn save(&self) -> anyhow::Result<()>;
      pub fn thresholds(&self) -> fleet_core::Thresholds;
      pub fn path() -> std::path::PathBuf;
  }
  ```

- [ ] **Step 1: Write the failing duration and path tests**

  Create `agent-fleet/src/config.rs`:

  ```rust
  //! TOML configuration at `~/.config/agent-fleet/config.toml`.

  #[cfg(test)]
  mod tests {
      use super::*;

      #[test]
      fn durations_parse_every_unit_the_design_uses() {
          assert_eq!(parse_duration_ms("30s"), Some(30_000));
          assert_eq!(parse_duration_ms("5m"), Some(300_000));
          assert_eq!(parse_duration_ms("3m"), Some(180_000));
          assert_eq!(parse_duration_ms("500ms"), Some(500));
          assert_eq!(parse_duration_ms("2h"), Some(7_200_000));
          assert_eq!(parse_duration_ms("0s"), Some(0));
      }

      #[test]
      fn durations_are_forgiving_about_whitespace_and_case() {
          assert_eq!(parse_duration_ms("  45s  "), Some(45_000));
          assert_eq!(parse_duration_ms("30S"), Some(30_000));
          assert_eq!(parse_duration_ms("120"), Some(120_000), "a bare number is seconds");
      }

      #[test]
      fn a_junk_duration_returns_none_rather_than_panicking() {
          assert_eq!(parse_duration_ms(""), None);
          assert_eq!(parse_duration_ms("   "), None);
          assert_eq!(parse_duration_ms("soon"), None);
          assert_eq!(parse_duration_ms("-5s"), None);
          assert_eq!(parse_duration_ms("3.5m"), None);
          assert_eq!(parse_duration_ms("30 minutes"), None);
          assert_eq!(parse_duration_ms("s"), None);
      }

      #[test]
      fn an_absolute_xdg_config_home_wins() {
          let d = config_dir_from(Some("/xdg".into()), Some("/home/u".into()));
          assert_eq!(d, PathBuf::from("/xdg"));
      }

      #[test]
      fn a_relative_xdg_config_home_is_ignored_as_the_xdg_spec_requires() {
          let d = config_dir_from(Some("relative/path".into()), Some("/home/u".into()));
          assert_eq!(d, PathBuf::from("/home/u/.config"));
      }

      #[test]
      fn home_is_the_fallback_and_a_missing_home_never_panics() {
          assert_eq!(
              config_dir_from(None, Some("/home/u".into())),
              PathBuf::from("/home/u/.config")
          );
          assert_eq!(config_dir_from(None, None), PathBuf::from(".config"));
      }

      #[test]
      fn the_config_path_lands_under_agent_fleet() {
          let p = Config::path();
          assert!(p.ends_with("agent-fleet/config.toml"), "got {}", p.display());
      }
  }
  ```

- [ ] **Step 2: Run it and see it fail**

  ```bash
  cargo test -p agent-fleet
  ```

  Expected failure: `error[E0583]: file not found for module config` — `config.rs` exists but nothing declares it yet.

- [ ] **Step 3: Split the binary into a lib and a thin main**

  `agent-fleet/src/lib.rs`:

  ```rust
  //! agent-fleet — an always-on-top panel for every live Claude Code session.
  //!
  //! Everything that touches the world lives in this crate; the attention model
  //! itself is in the pure `fleet-core` library. Phase 1 ships configuration
  //! only — readers land in Phase 2, the watch loop in Phase 3.

  pub mod config;
  ```

  `agent-fleet/src/main.rs`:

  ```rust
  use agent_fleet::config::Config;

  fn main() {
      let cfg = Config::load();
      println!("config     {}", Config::path().display());
      println!("panel edge {:?}", cfg.panel.edge);
      println!("thresholds {:?}", cfg.thresholds());
  }
  ```

- [ ] **Step 4: Implement the duration and path helpers**

  Insert into `agent-fleet/src/config.rs`, between the module doc comment and `#[cfg(test)] mod tests`:

  ```rust
  use std::ffi::OsString;
  use std::path::{Path, PathBuf};

  use fleet_core::Millis;

  /// Parse a humantime-shaped duration into milliseconds.
  ///
  /// Accepts `500ms`, `30s`, `5m`, `2h`, and a bare number meaning seconds.
  /// Returns `None` on anything else so the caller can fall back to the default
  /// — a typo in the config must cost fidelity, never startup.
  fn parse_duration_ms(s: &str) -> Option<Millis> {
      let s = s.trim();
      if s.is_empty() {
          return None;
      }
      let digits = s.trim_end_matches(|c: char| c.is_ascii_alphabetic());
      let unit = s[digits.len()..].to_ascii_lowercase();
      let n: Millis = digits.trim().parse().ok()?;
      let mult: Millis = match unit.as_str() {
          "ms" => 1,
          "s" | "" => 1_000,
          "m" => 60_000,
          "h" => 3_600_000,
          _ => return None,
      };
      n.checked_mul(mult)
  }

  /// Pure so the XDG rules can be tested without mutating the environment.
  /// A relative `XDG_CONFIG_HOME` is ignored, as the spec requires.
  fn config_dir_from(xdg: Option<OsString>, home: Option<OsString>) -> PathBuf {
      if let Some(x) = xdg {
          let p = PathBuf::from(x);
          if p.is_absolute() {
              return p;
          }
      }
      match home {
          Some(h) => PathBuf::from(h).join(".config"),
          None => PathBuf::from(".config"),
      }
  }

  fn config_dir() -> PathBuf {
      config_dir_from(
          std::env::var_os("XDG_CONFIG_HOME"),
          std::env::var_os("HOME"),
      )
  }
  ```

- [ ] **Step 5: Run it and see the helpers pass**

  `the_config_path_lands_under_agent_fleet` still fails — `Config` does not exist yet. The other six must pass:

  ```bash
  cargo test -p agent-fleet config::tests::
  ```

  Expected failure: `error[E0433]: failed to resolve: use of undeclared type Config`. Comment out that one test, confirm `6 passed`, then uncomment it before Step 6.

- [ ] **Step 6: Write the failing config tests**

  Add to `mod tests` in `agent-fleet/src/config.rs`:

  ```rust
      /// Hand-rolled unique temp dir — no `tempfile` dependency in this tree.
      fn scratch_dir(tag: &str) -> PathBuf {
          let nanos = std::time::SystemTime::now()
              .duration_since(std::time::UNIX_EPOCH)
              .map(|d| d.as_nanos())
              .unwrap_or(0);
          let pid = std::process::id();
          let dir = std::env::temp_dir().join(format!("agent-fleet-{tag}-{pid}-{nanos}"));
          std::fs::create_dir_all(&dir).expect("scratch dir");
          dir
      }

      #[test]
      fn defaults_match_the_design_table() {
          let c = Config::default();
          assert_eq!(c.panel.edge, Edge::Right);
          assert_eq!(c.panel.offset_x, 12.0);
          assert_eq!(c.panel.offset_y, 120.0);
          assert_eq!(c.panel.width, 320.0);
          assert!(c.panel.always_on_top);
          assert_eq!(c.alert.escalate_after, "30s");
          assert_eq!(c.alert.renotify_after, "5m");
          assert_eq!(c.alert.stall_after, "3m");
          assert!(!c.alert.sound);
          assert_eq!(c.focus.prefer, ["konsole", "x11"]);
      }

      #[test]
      fn the_default_thresholds_are_the_cores_own_defaults() {
          assert_eq!(Config::default().thresholds(), fleet_core::Thresholds::default());
      }

      #[test]
      fn the_config_file_from_the_design_parses_verbatim() {
          let src = r#"
  [panel]
  edge          = "right"
  offset_x      = 12
  offset_y      = 120
  width         = 320
  always_on_top = true

  [alert]
  escalate_after = "30s"
  renotify_after = "5m"
  stall_after    = "3m"
  sound          = false

  [focus]
  prefer = ["konsole", "x11"]
  "#;
          let c: Config = toml::from_str(src).expect("the design's §9 config must parse");
          assert_eq!(c.panel.edge, Edge::Right);
          assert_eq!(c.panel.offset_x, 12.0, "bare integers must widen to f32");
          assert_eq!(c.focus.prefer, ["konsole", "x11"]);
          assert_eq!(c.thresholds(), fleet_core::Thresholds::default());
      }

      #[test]
      fn a_partial_file_fills_the_rest_from_defaults() {
          let c: Config = toml::from_str("[panel]\nedge = \"left\"\n").unwrap();
          assert_eq!(c.panel.edge, Edge::Left);
          assert_eq!(c.panel.width, 320.0);
          assert_eq!(c.alert.escalate_after, "30s");
          assert_eq!(c.focus.prefer, ["konsole", "x11"]);
      }

      #[test]
      fn an_empty_file_is_all_defaults() {
          let c: Config = toml::from_str("").unwrap();
          assert_eq!(c.panel.edge, Edge::Right);
          assert_eq!(c.thresholds(), fleet_core::Thresholds::default());
      }

      #[test]
      fn an_unknown_key_is_ignored_rather_than_fatal() {
          let c: Config = toml::from_str("[panel]\nedge = \"left\"\nwobble = 3\n")
              .expect("schema drift must not be fatal");
          assert_eq!(c.panel.edge, Edge::Left);
      }

      #[test]
      fn a_missing_file_loads_as_defaults() {
          let c = Config::load_from(Path::new("/nonexistent/agent-fleet/config.toml"));
          assert_eq!(c.alert.escalate_after, "30s");
      }

      #[test]
      fn a_malformed_file_loads_as_defaults_rather_than_failing() {
          let dir = scratch_dir("malformed");
          let path = dir.join("config.toml");
          std::fs::write(&path, "this is not toml {{{").unwrap();
          let c = Config::load_from(&path);
          assert_eq!(c.panel.edge, Edge::Right);
          assert_eq!(c.thresholds(), fleet_core::Thresholds::default());
          std::fs::remove_dir_all(&dir).ok();
      }

      #[test]
      fn a_truncated_file_loads_as_defaults() {
          let dir = scratch_dir("truncated");
          let path = dir.join("config.toml");
          std::fs::write(&path, "[panel]\nedge = \"ri").unwrap();
          let c = Config::load_from(&path);
          assert_eq!(c.panel.edge, Edge::Right);
          std::fs::remove_dir_all(&dir).ok();
      }

      #[test]
      fn save_then_load_round_trips_through_a_real_file() {
          let dir = scratch_dir("roundtrip");
          let path = dir.join("config.toml");

          let mut c = Config::default();
          c.panel.edge = Edge::Left;
          c.panel.width = 400.0;
          c.alert.sound = true;
          c.alert.stall_after = "90s".to_string();
          c.save_to(&path).expect("save");

          let back = Config::load_from(&path);
          assert_eq!(back.panel.edge, Edge::Left);
          assert_eq!(back.panel.width, 400.0);
          assert!(back.alert.sound);
          assert_eq!(back.thresholds().stall_after, 90_000);
          assert!(
              !path.with_extension("toml.tmp").exists(),
              "the temp file is renamed, not left behind"
          );
          std::fs::remove_dir_all(&dir).ok();
      }

      #[test]
      fn save_creates_the_directory_it_needs() {
          let dir = scratch_dir("mkdir");
          let path = dir.join("nested").join("deeper").join("config.toml");
          Config::default().save_to(&path).expect("save must create parents");
          assert!(path.exists());
          std::fs::remove_dir_all(&dir).ok();
      }

      #[test]
      fn a_junk_duration_degrades_to_the_default_instead_of_panicking() {
          let mut c = Config::default();
          c.alert.escalate_after = "whenever".to_string();
          c.alert.stall_after = String::new();
          let th = c.thresholds();
          assert_eq!(th.escalate_after, 30_000);
          assert_eq!(th.stall_after, 180_000);
          assert_eq!(th.renotify_after, 300_000);
      }
  ```

- [ ] **Step 7: Run it and see it fail**

  ```bash
  cargo test -p agent-fleet config::tests::
  ```

  Expected failure: `error[E0433]: failed to resolve: use of undeclared type Config`, plus the same for `Edge`.

- [ ] **Step 8: Implement `Config`**

  Insert into `agent-fleet/src/config.rs`, after the `config_dir` helper and before `#[cfg(test)] mod tests`. Extend the imports at the top of the file to:

  ```rust
  use std::ffi::OsString;
  use std::path::{Path, PathBuf};

  use anyhow::Context;
  use fleet_core::{Millis, Thresholds};
  use serde::{Deserialize, Serialize};
  ```

  Then add:

  ```rust
  #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
  #[serde(rename_all = "lowercase")]
  pub enum Edge {
      Left,
      Right,
  }

  /// Every struct here carries `#[serde(default)]`, so a partial file fills the
  /// rest from the defaults and an unknown key is simply ignored. `~/.claude` is
  /// not the only schema that drifts.
  #[derive(Clone, Debug, Serialize, Deserialize)]
  #[serde(default)]
  pub struct Config {
      pub panel: PanelCfg,
      pub alert: AlertCfg,
      pub focus: FocusCfg,
  }

  #[derive(Clone, Debug, Serialize, Deserialize)]
  #[serde(default)]
  pub struct PanelCfg {
      pub edge: Edge,
      pub offset_x: f32,
      pub offset_y: f32,
      pub width: f32,
      pub always_on_top: bool,
  }

  #[derive(Clone, Debug, Serialize, Deserialize)]
  #[serde(default)]
  pub struct AlertCfg {
      pub escalate_after: String,
      pub renotify_after: String,
      pub stall_after: String,
      pub sound: bool,
  }

  #[derive(Clone, Debug, Serialize, Deserialize)]
  #[serde(default)]
  pub struct FocusCfg {
      pub prefer: Vec<String>,
  }

  impl Default for Config {
      fn default() -> Self {
          Config {
              panel: PanelCfg::default(),
              alert: AlertCfg::default(),
              focus: FocusCfg::default(),
          }
      }
  }

  impl Default for PanelCfg {
      fn default() -> Self {
          PanelCfg {
              edge: Edge::Right,
              offset_x: 12.0,
              offset_y: 120.0,
              width: 320.0,
              always_on_top: true,
          }
      }
  }

  impl Default for AlertCfg {
      fn default() -> Self {
          AlertCfg {
              escalate_after: "30s".to_string(),
              renotify_after: "5m".to_string(),
              stall_after: "3m".to_string(),
              sound: false,
          }
      }
  }

  impl Default for FocusCfg {
      fn default() -> Self {
          FocusCfg {
              prefer: vec!["konsole".to_string(), "x11".to_string()],
          }
      }
  }

  impl Config {
      /// Never fails. A missing, unreadable or malformed file yields the
      /// defaults — refusing to start over a typo would be the worse bug.
      pub fn load() -> Self {
          Self::load_from(&Self::path())
      }

      fn load_from(path: &Path) -> Self {
          std::fs::read_to_string(path)
              .ok()
              .and_then(|s| toml::from_str(&s).ok())
              .unwrap_or_default()
      }

      pub fn save(&self) -> anyhow::Result<()> {
          self.save_to(&Self::path())
      }

      /// Writes via temp-file-and-rename so a crash mid-write cannot leave a
      /// half-written config behind.
      fn save_to(&self, path: &Path) -> anyhow::Result<()> {
          let dir = path.parent().context("config path has no parent directory")?;
          std::fs::create_dir_all(dir)?;
          let body = toml::to_string_pretty(self)?;
          let tmp = path.with_extension("toml.tmp");
          std::fs::write(&tmp, body)?;
          std::fs::rename(&tmp, path)?;
          Ok(())
      }

      /// Convert the human-readable durations into what the core consumes. Any
      /// value that will not parse falls back to that field's default.
      pub fn thresholds(&self) -> Thresholds {
          let d = Thresholds::default();
          Thresholds {
              stall_after: parse_duration_ms(&self.alert.stall_after).unwrap_or(d.stall_after),
              escalate_after: parse_duration_ms(&self.alert.escalate_after)
                  .unwrap_or(d.escalate_after),
              renotify_after: parse_duration_ms(&self.alert.renotify_after)
                  .unwrap_or(d.renotify_after),
          }
      }

      /// `$XDG_CONFIG_HOME/agent-fleet/config.toml`, else
      /// `$HOME/.config/agent-fleet/config.toml`.
      pub fn path() -> PathBuf {
          config_dir().join("agent-fleet").join("config.toml")
      }
  }
  ```

- [ ] **Step 9: Run it and see it pass**

  ```bash
  cargo test -p agent-fleet
  ```

  Expect `test result: ok. 19 passed; 0 failed`. If `the_config_file_from_the_design_parses_verbatim` fails with `invalid type: integer 12, expected f32`, the `#[serde(default)]` attributes were dropped — serde's float visitor accepts integers, so the failure is a missing attribute, not a TOML limitation.

- [ ] **Step 10: Commit**

  ```bash
  git add agent-fleet/src
  git commit -m "Add agent-fleet config: TOML load, atomic save, and thresholds()"
  ```

- [ ] **Step 11: Verify the binary end to end by hand**

  ```bash
  cargo run -p agent-fleet
  ```

  Expect three lines: the resolved config path under `~/.config/agent-fleet/`, `panel edge Right`, and `thresholds Thresholds { stall_after: 180000, escalate_after: 30000, renotify_after: 300000 }`. The file does not have to exist — that is the point of `load()` never failing.

- [ ] **Step 12: Green the whole workspace**

  ```bash
  cargo fmt --all
  cargo test --workspace
  cargo clippy --workspace --all-targets -- -D warnings
  ```

  `cargo fmt` will reflow some of the code above; that is expected, take its output as authoritative. All three must be clean before the phase closes. Expect `90 passed` across the two crates (71 in `fleet-core`, 19 in `agent-fleet`).

- [ ] **Step 13: Confirm `fleet-core` is still pure, then commit the phase**

  ```bash
  grep -rnE 'std::(fs|time|net|process|env)|SystemTime|Instant' fleet-core/src --include='*.rs'
  ```

  Expect no output. Any hit outside `#[cfg(test)]` means logic drifted into the core that belongs in the shell.

  ```bash
  git add -A
  git commit -m "Close Phase 1: the pure attention model and its configuration"
  ```

---

## Phase 1 done when

- [ ] `cargo test --workspace` passes — 90 tests, all of them I/O-free except the four config tests that write to a scratch directory.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` is clean.
- [ ] `fleet-core/Cargo.toml` lists `serde` and nothing else.
- [ ] `cargo run -p agent-fleet` prints a config path and the three thresholds.
- [ ] The seven transition rules are each covered by a test named for the rule, and rule 3 has explicit coverage for the `Notification`-then-`Stop` case resolving to `Done`.
- [ ] `done_to_blocked_starts_a_new_generation_and_does_not_inherit_the_ack` passes. If only one test survives this phase, it is that one.

## Handoff to Phase 2

Phase 2 builds the readers that assemble `Facts`. It consumes from this phase:

- `fleet_core::{Facts, DiskStatus, SessionId, Millis}` — `SessionMeta` deserializes `DiskStatus` directly.
- `agent_fleet::config::Config` — Phase 3 calls `thresholds()` once per tick.

Nothing in Phase 2 may add a dependency to `fleet-core`, and nothing may change the meaning of a transition rule. `Roster` — the `HashMap<SessionId, Tracked>` that calls `derive` and `escalate` for every session and collects the effects — is deliberately **not** built here; it lands in Phase 3, where there is a watch loop to drive it.
