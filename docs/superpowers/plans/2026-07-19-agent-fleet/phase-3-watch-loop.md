# agent-fleet Phase 3 — Watcher, Roster, and the Headless Loop

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:subagent-driven-development` (recommended) or `superpowers:executing-plans`. Steps use `- [ ]`. Canonical types in [README.md](README.md). **Depends on Phases 1-2.**

**Goal:** Ship `agent-fleet watch` — a headless binary that tracks the user's real Claude Code sessions and prints every state transition to stdout, verifiable against reality before a single pixel renders. **This is the first end-to-end milestone.**

**Architecture:** `Roster` folds Phase 1's pure `derive()` + `escalate()` over a `HashMap<SessionId, Tracked>` inside `fleet-core`. Everything else lives in `agent-fleet`: a debounced `notify` watcher, a byte-offset tail of the hook event log, and an `App::tick()` seam that assembles `Vec<Facts>` from Phase 2's readers and hands them to the roster. Phase 6's UI calls exactly that seam.

**Tech Stack:** Rust 2024, `notify` 8 (inotify), `clap` 4 (derive), `serde`/`serde_json`, `anyhow`. No clock inside `fleet-core` — `now: Millis` is always a parameter.

---

## Module-path note (read once, applies to every task)

Phases 1 and 2 are written in parallel with this one. The **names and signatures** in [README.md](README.md) are canonical and fixed; the **module layout** is not. Every `use` statement below assumes the flattest plausible layout:

- `fleet_core::{derive, escalate, Facts, Tracked, Thresholds, Effect, Row, …}` at the crate root. If Phase 1 placed them under `crate::state` / `crate::alert`, adjust the `use` path — do not rename anything.
- `agent_fleet::discovery::{discover, SessionMeta}`, `agent_fleet::activity::ActivityReader`, `agent_fleet::process::{ProcessTree, ProcFs, FakeTree}`. If Phase 2 put `ProcessTree` in `discovery`, adjust the path.

If a `use` fails to resolve, fix the path. If a **name** fails to resolve, stop — that is a real contract break and Phase 1/2 must be corrected, not worked around.

`agent-fleet` needs both a lib and a bin target so `tests/replay.rs` can import `record::Fixture`. With `src/lib.rs` and `src/main.rs` both present Cargo auto-detects both; no `Cargo.toml` change is required.

---

### Task 1: `Roster` — the stateful fold over the pure core

**Files:** `fleet-core/src/roster.rs`, `fleet-core/src/lib.rs`

**Interfaces:**

```
Consumes:  fleet_core::derive(prev: Option<&Tracked>, facts: &Facts, th: &Thresholds, now: Millis) -> Option<Tracked>
           fleet_core::escalate(t: &Tracked, facts: &Facts, th: &Thresholds, now: Millis) -> (Tracked, Vec<Effect>)
           fleet_core::{Facts, Tracked, Thresholds, Effect, Row, SessionId, SessionState}

Produces:  fleet_core::Roster (Default)
           Roster::tick(&mut self, facts: &[Facts], th: &Thresholds, now: Millis) -> Vec<Effect>
           Roster::acknowledge(&mut self, id: &SessionId)
           Roster::rows(&self, now: Millis) -> Vec<Row>
           Roster::attention_count(&self) -> usize
```

`Roster` stays **pure**: no `std::fs`, no `std::time`, `now` is always a parameter.

- [ ] **Step 1: Write the failing test for an empty roster and a first tick**

  Create `fleet-core/src/roster.rs` containing only the test module:

  ```rust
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
              status_updated_at: now,
              session_file_present: true,
              process_live: true,
              last_activity_at: now,
              step: "working".to_string(),
              hook_events: Vec::new(),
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
  }
  ```

  Register the module in `fleet-core/src/lib.rs`:

  ```rust
  mod roster;
  pub use roster::Roster;
  ```

- [ ] **Step 2: Run the test and see it fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p fleet-core roster
  ```

  Expected failure: `error[E0433]: failed to resolve: use of undeclared type 'Roster'` (and `cannot find type 'Millis' in this scope` inside the test helper) — the module has tests but no implementation.

- [ ] **Step 3: Implement `Roster` with all four methods**

  Prepend to `fleet-core/src/roster.rs`, above the test module:

  ```rust
  use std::collections::{HashMap, HashSet};

  use crate::{derive, escalate, Effect, Facts, Millis, Row, SessionId, Thresholds, Tracked};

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
  }

  impl Roster {
      pub fn tick(&mut self, facts: &[Facts], th: &Thresholds, now: Millis) -> Vec<Effect> {
          let mut effects = Vec::new();

          for f in facts {
              let mut prev = self.entries.get(&f.session_id).map(|e| e.tracked.clone());

              // Focus-acknowledgment is an INPUT to derivation, not an output. A
              // focused tab acks the current generation *before* the rules run so
              // that rule 6 (`Idle && acknowledged -> Idle`) can fire on this tick
              // rather than one tick late.
              if f.tab_focused {
                  if let Some(p) = prev.as_mut() {
                      p.acked_gen = Some(p.attention_gen);
                  }
              }

              let Some(mut t) = derive(prev.as_ref(), f, th, now) else {
                  // Rule 1: the session file is gone. Clean exit, drop the row.
                  self.entries.remove(&f.session_id);
                  continue;
              };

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
  ```

- [ ] **Step 4: Run the test and see it pass**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p fleet-core roster
  ```

  Expected: `test result: ok. 4 passed; 0 failed`.

- [ ] **Step 5: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add fleet-core/src/roster.rs fleet-core/src/lib.rs && git commit -m "Add Roster: stateful fold of derive/escalate over tracked sessions"
  ```

---

### Task 2: `Roster` lifecycle — appearing, disappearing, acknowledging

**Files:** `fleet-core/src/roster.rs`

**Interfaces:**

```
Consumes:  Roster::{tick, acknowledge, rows, attention_count}  (Task 1)
Produces:  no new API — behavioural coverage of the four lifecycle paths:
           appear / vanish-by-flag / vanish-by-absence / ack-by-click / ack-by-focus
```

- [ ] **Step 1: Write the failing lifecycle tests**

  Append inside `#[cfg(test)] mod tests` in `fleet-core/src/roster.rs`:

  ```rust
  #[test]
  fn a_session_appearing_mid_run_is_admitted() {
      let mut r = Roster::default();
      let a = facts("a", "alpha", DiskStatus::Busy, 1_000);
      r.tick(std::slice::from_ref(&a), &th(), 1_000);
      assert_eq!(r.rows(1_000).len(), 1);

      let b = facts("b", "bravo", DiskStatus::Busy, 2_000);
      r.tick(&[a.clone(), b], &th(), 2_000);

      let names: Vec<String> = r.rows(2_000).into_iter().map(|x| x.name).collect();
      assert_eq!(names, vec!["alpha".to_string(), "bravo".to_string()]);
  }

  #[test]
  fn a_session_whose_file_vanished_is_dropped_via_rule_one() {
      let mut r = Roster::default();
      let mut f = facts("a", "alpha", DiskStatus::Busy, 1_000);
      r.tick(std::slice::from_ref(&f), &th(), 1_000);

      f.session_file_present = false;
      r.tick(std::slice::from_ref(&f), &th(), 2_000);

      assert!(r.rows(2_000).is_empty(), "rule 1 must drop the session");
  }

  #[test]
  fn a_session_absent_from_the_facts_entirely_is_dropped() {
      let mut r = Roster::default();
      let a = facts("a", "alpha", DiskStatus::Busy, 1_000);
      let b = facts("b", "bravo", DiskStatus::Busy, 1_000);
      r.tick(&[a, b.clone()], &th(), 1_000);
      assert_eq!(r.rows(1_000).len(), 2);

      // Discovery no longer enumerates "a" — its session file was deleted.
      r.tick(std::slice::from_ref(&b), &th(), 2_000);

      let rows = r.rows(2_000);
      assert_eq!(rows.len(), 1);
      assert_eq!(rows[0].name, "bravo");
  }

  #[test]
  fn acknowledge_silences_the_alert_without_changing_the_state() {
      let mut r = Roster::default();
      let f = vec![facts("a", "alpha", DiskStatus::Idle, 1_000)];
      r.tick(&f, &th(), 1_000);

      assert_eq!(r.rows(1_000)[0].state, SessionState::Done);
      assert_eq!(r.attention_count(), 1);
      assert!(r.rows(1_000)[0].show_alert);

      r.acknowledge(&SessionId("a".to_string()));

      assert_eq!(r.attention_count(), 0);
      assert!(!r.rows(1_000)[0].show_alert);
      assert_eq!(
          r.rows(1_000)[0].state,
          SessionState::Done,
          "acking silences the alert; the derived state only changes on the next tick"
      );
  }

  #[test]
  fn acknowledging_an_unknown_session_is_a_no_op() {
      let mut r = Roster::default();
      r.acknowledge(&SessionId("ghost".to_string()));
      assert_eq!(r.attention_count(), 0);
  }

  #[test]
  fn a_focused_tab_acknowledges_and_demotes_done_to_idle() {
      let mut r = Roster::default();
      let mut f = facts("a", "alpha", DiskStatus::Idle, 1_000);
      r.tick(std::slice::from_ref(&f), &th(), 1_000);
      assert_eq!(r.rows(1_000)[0].state, SessionState::Done);

      // Phase 4 sets this from focused_pid(); Phase 3 sets it by hand.
      f.tab_focused = true;
      r.tick(std::slice::from_ref(&f), &th(), 2_000);

      assert_eq!(
          r.rows(2_000)[0].state,
          SessionState::Idle,
          "rule 6: Idle + acknowledged -> Idle, on the same tick the tab is focused"
      );
      assert_eq!(r.attention_count(), 0);
  }

  #[test]
  fn a_focused_tab_suppresses_the_escalation_effect() {
      let mut r = Roster::default();
      let mut f = facts("a", "alpha", DiskStatus::Idle, 1_000);
      f.tab_focused = true;
      let effects = r.tick(std::slice::from_ref(&f), &th(), 1_000);
      let effects_later = r.tick(std::slice::from_ref(&f), &th(), 100_000);

      assert!(effects.is_empty());
      assert!(
          effects_later.is_empty(),
          "a tab you are looking at must never raise a desktop notification"
      );
  }

  #[test]
  fn rows_are_sorted_alerting_first_then_alphabetically() {
      let mut r = Roster::default();
      let zulu = facts("z", "zulu", DiskStatus::Idle, 1_000); // Done -> alerts
      let alpha = facts("a", "alpha", DiskStatus::Busy, 1_000); // Busy -> quiet
      let bravo = facts("b", "bravo", DiskStatus::Busy, 1_000); // Busy -> quiet
      r.tick(&[alpha, bravo, zulu], &th(), 1_000);

      let names: Vec<String> = r.rows(1_000).into_iter().map(|x| x.name).collect();
      assert_eq!(
          names,
          vec!["zulu".to_string(), "alpha".to_string(), "bravo".to_string()]
      );
  }
  ```

- [ ] **Step 2: Run the tests and see them fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p fleet-core roster
  ```

  Expected failure: `a_focused_tab_acknowledges_and_demotes_done_to_idle` fails with
  `assertion \`left == right\` failed: left: Done, right: Idle` **if** the pre-ack block was omitted or misordered. The other tests should already pass against the Task 1 implementation — that is fine and expected; they are lifecycle regression cover. If **all** eight pass immediately, verify by temporarily deleting the `if f.tab_focused` pre-ack block, re-running to confirm the focus test goes red, then restoring it.

- [ ] **Step 3: Confirm green and run the whole core suite**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p fleet-core && cargo clippy -p fleet-core -- -D warnings
  ```

  Expected: all tests pass, clippy clean.

- [ ] **Step 4: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add fleet-core/src/roster.rs && git commit -m "Cover Roster lifecycle: appear, vanish, ack by click, ack by focus"
  ```

---

### Task 3: `HookEventLog::drain()` — tailing `events.jsonl`

**Files:** `agent-fleet/src/hooks/mod.rs`, `agent-fleet/src/hooks/log.rs`, `agent-fleet/src/lib.rs`

**Interfaces:**

```
Consumes:  fleet_core::{HookEvent, HookKind, SessionId, Millis}
Produces:  agent_fleet::hooks::log::HookEventLog
           HookEventLog::new(path: PathBuf) -> Self
           HookEventLog::drain(&mut self) -> Vec<(SessionId, HookEvent)>
           HookEventLog::path() -> PathBuf     // ~/.local/state/agent-fleet/events.jsonl

Wire format (Phase 5's `install-hooks` MUST emit exactly this, one object per line):
           {"session_id":"<uuid>","kind":"Notification"|"Stop","at":<epoch_millis>}
```

Same partial-line discipline as Phase 2's transcript reader: byte offset, complete lines only, reset to 0 if the file shrinks. Additionally truncates the file once fully consumed (spec §10 — the event file must not grow without bound).

- [ ] **Step 1: Write the failing tests**

  Create `agent-fleet/src/hooks/mod.rs`:

  ```rust
  pub mod log;
  ```

  Create `agent-fleet/src/hooks/log.rs` containing only the test module:

  ```rust
  #[cfg(test)]
  mod tests {
      use super::*;
      use std::io::Write;

      /// Unique temp dir without pulling in `tempfile`, matching the Phase 2
      /// convention.
      fn tmpdir(tag: &str) -> PathBuf {
          let nanos = std::time::SystemTime::now()
              .duration_since(std::time::UNIX_EPOCH)
              .map(|d| d.as_nanos())
              .unwrap_or(0);
          let p = std::env::temp_dir().join(format!("agent-fleet-{tag}-{nanos}"));
          std::fs::create_dir_all(&p).expect("temp dir");
          p
      }

      fn append(path: &PathBuf, line: &str) {
          let mut f = std::fs::OpenOptions::new()
              .create(true)
              .append(true)
              .open(path)
              .expect("open for append");
          f.write_all(line.as_bytes()).expect("append");
      }

      #[test]
      fn drain_on_a_missing_file_is_empty() {
          let dir = tmpdir("hooks-missing");
          let mut log = HookEventLog::new(dir.join("events.jsonl"));
          assert!(log.drain().is_empty());
      }

      #[test]
      fn drain_parses_both_hook_kinds() {
          let dir = tmpdir("hooks-kinds");
          let p = dir.join("events.jsonl");
          append(&p, "{\"session_id\":\"s1\",\"kind\":\"Notification\",\"at\":100}\n");
          append(&p, "{\"session_id\":\"s2\",\"kind\":\"Stop\",\"at\":200}\n");

          let mut log = HookEventLog::new(p);
          let got = log.drain();

          assert_eq!(got.len(), 2);
          assert_eq!(got[0].0, SessionId("s1".to_string()));
          assert_eq!(got[0].1.kind, HookKind::Notification);
          assert_eq!(got[0].1.at, 100);
          assert_eq!(got[1].0, SessionId("s2".to_string()));
          assert_eq!(got[1].1.kind, HookKind::Stop);
          assert_eq!(got[1].1.at, 200);
      }

      #[test]
      fn a_trailing_partial_line_is_left_for_the_next_drain() {
          let dir = tmpdir("hooks-partial");
          let p = dir.join("events.jsonl");
          append(&p, "{\"session_id\":\"s1\",\"kind\":\"Stop\",\"at\":100}\n");
          append(&p, "{\"session_id\":\"s2\",\"kind\":\"St"); // hook mid-write

          let mut log = HookEventLog::new(p.clone());
          let first = log.drain();
          assert_eq!(first.len(), 1, "only the complete line is consumed");

          append(&p, "op\",\"at\":200}\n"); // the writer finishes
          let second = log.drain();
          assert_eq!(second.len(), 1);
          assert_eq!(second[0].0, SessionId("s2".to_string()));
          assert_eq!(second[0].1.at, 200);
      }

      #[test]
      fn a_second_drain_with_no_new_writes_is_empty() {
          let dir = tmpdir("hooks-idempotent");
          let p = dir.join("events.jsonl");
          append(&p, "{\"session_id\":\"s1\",\"kind\":\"Stop\",\"at\":100}\n");

          let mut log = HookEventLog::new(p);
          assert_eq!(log.drain().len(), 1);
          assert!(log.drain().is_empty());
          assert!(log.drain().is_empty());
      }

      #[test]
      fn malformed_and_unknown_lines_are_skipped_not_fatal() {
          let dir = tmpdir("hooks-malformed");
          let p = dir.join("events.jsonl");
          append(&p, "not json at all\n");
          append(&p, "{\"session_id\":\"s1\",\"kind\":\"PreToolUse\",\"at\":50}\n");
          append(&p, "{\"session_id\":\"s2\",\"at\":60}\n");
          append(&p, "{\"session_id\":\"s3\",\"kind\":\"Stop\"}\n");
          append(&p, "\n");
          append(&p, "{\"session_id\":\"s4\",\"kind\":\"Stop\",\"at\":70}\n");

          let mut log = HookEventLog::new(p);
          let got = log.drain();

          assert_eq!(got.len(), 1, "only the one well-formed known-kind line survives");
          assert_eq!(got[0].0, SessionId("s4".to_string()));
      }

      #[test]
      fn the_file_is_truncated_once_fully_consumed() {
          let dir = tmpdir("hooks-truncate");
          let p = dir.join("events.jsonl");
          append(&p, "{\"session_id\":\"s1\",\"kind\":\"Stop\",\"at\":100}\n");

          let mut log = HookEventLog::new(p.clone());
          assert_eq!(log.drain().len(), 1);

          let len = std::fs::metadata(&p).expect("metadata").len();
          assert_eq!(len, 0, "spec 10: truncate on read once fully consumed");

          // And the offset must have been reset alongside it, or the next append
          // would be read from beyond EOF.
          append(&p, "{\"session_id\":\"s2\",\"kind\":\"Stop\",\"at\":200}\n");
          let got = log.drain();
          assert_eq!(got.len(), 1);
          assert_eq!(got[0].0, SessionId("s2".to_string()));
      }

      #[test]
      fn a_partial_line_prevents_truncation() {
          let dir = tmpdir("hooks-no-truncate");
          let p = dir.join("events.jsonl");
          append(&p, "{\"session_id\":\"s1\",\"kind\":\"Stop\",\"at\":100}\n");
          append(&p, "{\"session_id\":\"s2\",\"kind\":\"St");

          let mut log = HookEventLog::new(p.clone());
          assert_eq!(log.drain().len(), 1);

          let len = std::fs::metadata(&p).expect("metadata").len();
          assert!(len > 0, "truncating here would destroy the in-flight line");
      }

      #[test]
      fn a_shrunken_file_resets_the_offset() {
          let dir = tmpdir("hooks-shrink");
          let p = dir.join("events.jsonl");
          append(&p, "{\"session_id\":\"s1\",\"kind\":\"Stop\",\"at\":100}\n");
          append(&p, "{\"session_id\":\"s2\",\"kind\":\"St"); // blocks truncation

          let mut log = HookEventLog::new(p.clone());
          assert_eq!(log.drain().len(), 1);

          // Someone rotated the log out from under us.
          std::fs::write(&p, "{\"session_id\":\"s9\",\"kind\":\"Notification\",\"at\":900}\n")
              .expect("rotate");

          let got = log.drain();
          assert_eq!(got.len(), 1);
          assert_eq!(got[0].0, SessionId("s9".to_string()));
      }

      #[test]
      fn the_default_path_is_under_local_state() {
          let p = HookEventLog::path();
          assert!(p.ends_with(".local/state/agent-fleet/events.jsonl"), "{p:?}");
      }
  }
  ```

- [ ] **Step 2: Run the tests and see them fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet hooks
  ```

  Expected failure: `error[E0433]: failed to resolve: use of undeclared type 'HookEventLog'`, plus `cannot find type 'PathBuf' in this scope` — no implementation exists yet.

- [ ] **Step 3: Implement `HookEventLog`**

  Prepend to `agent-fleet/src/hooks/log.rs`, above the test module:

  ```rust
  use std::fs::{File, OpenOptions};
  use std::io::{Read, Seek, SeekFrom};
  use std::path::PathBuf;

  use fleet_core::{HookEvent, HookKind, Millis, SessionId};
  use serde::Deserialize;

  /// One line of `events.jsonl`, exactly as the installed hooks write it.
  /// Phase 5's `install-hooks` must emit this shape.
  #[derive(Deserialize)]
  struct Wire {
      session_id: String,
      kind: String,
      at: Millis,
  }

  /// Byte-offset tail of the hook event log. Same partial-line discipline as the
  /// transcript reader: complete lines only, offset advanced to the last newline,
  /// reset to 0 if the file shrinks.
  pub struct HookEventLog {
      path: PathBuf,
      offset: u64,
  }

  impl HookEventLog {
      pub fn new(path: PathBuf) -> Self {
          Self { path, offset: 0 }
      }

      pub fn path() -> PathBuf {
          PathBuf::from(std::env::var("HOME").unwrap_or_default())
              .join(".local/state/agent-fleet/events.jsonl")
      }

      /// Reads complete lines appended since the last call. Never fails: a
      /// missing file means hooks are not installed, which is the normal case.
      pub fn drain(&mut self) -> Vec<(SessionId, HookEvent)> {
          let Ok(mut f) = File::open(&self.path) else {
              return Vec::new();
          };
          let len = f.metadata().map(|m| m.len()).unwrap_or(0);

          // Rotated or truncated behind our back.
          if len < self.offset {
              self.offset = 0;
          }
          if len == self.offset {
              return Vec::new();
          }
          if f.seek(SeekFrom::Start(self.offset)).is_err() {
              return Vec::new();
          }

          let mut buf = String::new();
          if f.read_to_string(&mut buf).is_err() {
              // Non-UTF8 garbage. Skip past it rather than re-reading it forever.
              self.offset = len;
              return Vec::new();
          }

          // A hook may be appending right now and have written half a line.
          // Leave it for the next drain.
          let Some(last_nl) = buf.rfind('\n') else {
              return Vec::new();
          };
          let complete = &buf[..=last_nl];
          self.offset += complete.len() as u64;

          let out: Vec<(SessionId, HookEvent)> = complete
              .lines()
              .filter(|l| !l.trim().is_empty())
              .filter_map(|l| serde_json::from_str::<Wire>(l).ok())
              .filter_map(|w| {
                  let kind = match w.kind.as_str() {
                      "Notification" => HookKind::Notification,
                      "Stop" => HookKind::Stop,
                      // Any other hook event type is not ours to interpret.
                      _ => return None,
                  };
                  Some((SessionId(w.session_id), HookEvent { kind, at: w.at }))
              })
              .collect();

          self.truncate_if_consumed();
          out
      }

      /// Spec 10: truncate once fully consumed so the file cannot grow without
      /// bound. Only safe when nothing is left over — a trailing partial line
      /// must survive to the next drain.
      fn truncate_if_consumed(&mut self) {
          let Ok(f) = OpenOptions::new().write(true).open(&self.path) else {
              return;
          };
          let Ok(meta) = f.metadata() else { return };
          // Re-check under the fresh handle: a hook may have appended between our
          // read and now, in which case truncating would lose that event.
          if meta.len() == self.offset && f.set_len(0).is_ok() {
              self.offset = 0;
          }
      }
  }
  ```

  Register the module in `agent-fleet/src/lib.rs` (create the file with just this line if Phase 2 did not):

  ```rust
  pub mod hooks;
  ```

- [ ] **Step 4: Run the tests and see them pass**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet hooks
  ```

  Expected: `test result: ok. 9 passed; 0 failed`.

- [ ] **Step 5: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add agent-fleet/src/hooks agent-fleet/src/lib.rs && git commit -m "Add HookEventLog: byte-offset tail of events.jsonl with truncate-on-consume"
  ```

---

### Task 4: `Watcher` — debounced inotify over the four sources

**Files:** `agent-fleet/Cargo.toml`, `agent-fleet/src/watch.rs`, `agent-fleet/src/lib.rs`

**Interfaces:**

```
Consumes:  notify::{recommended_watcher, RecommendedWatcher, RecursiveMode, Watcher as _}
Produces:  agent_fleet::watch::Watcher
           Watcher::new(claude_dir: &Path, state_dir: &Path) -> anyhow::Result<Self>
           Watcher::wait(&self, timeout: std::time::Duration) -> bool
           agent_fleet::watch::DEBOUNCE: Duration   // 150ms
```

- [ ] **Step 1: Add the `notify` dependency**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo add --package agent-fleet notify@8 && cargo add --package agent-fleet anyhow serde serde_json --features serde/derive
  ```

  The second command is a no-op if Phase 2 already added those three. Verify:

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo tree -p agent-fleet --depth 1
  ```

  Expected: `notify v8.x` appears in the listing.

- [ ] **Step 2: Write the failing tests**

  Create `agent-fleet/src/watch.rs` containing only the test module:

  ```rust
  #[cfg(test)]
  mod tests {
      use super::*;

      fn tmpdir(tag: &str) -> std::path::PathBuf {
          let nanos = std::time::SystemTime::now()
              .duration_since(std::time::UNIX_EPOCH)
              .map(|d| d.as_nanos())
              .unwrap_or(0);
          let p = std::env::temp_dir().join(format!("agent-fleet-{tag}-{nanos}"));
          std::fs::create_dir_all(&p).expect("temp dir");
          p
      }

      #[test]
      fn new_succeeds_when_the_optional_claude_subdirs_are_missing() {
          let root = tmpdir("watch-bare");
          let claude = root.join(".claude");
          let state = root.join("state");
          std::fs::create_dir_all(&claude).expect("claude dir");

          // No sessions/, tasks/ or projects/ at all — a fresh install.
          let w = Watcher::new(&claude, &state);
          assert!(w.is_ok(), "a missing source costs fidelity, never startup");
          assert!(state.is_dir(), "the state dir is created so it can be watched");
      }

      #[test]
      fn wait_returns_false_when_nothing_changes() {
          let root = tmpdir("watch-quiet");
          let claude = root.join(".claude");
          std::fs::create_dir_all(claude.join("sessions")).expect("sessions dir");

          let w = Watcher::new(&claude, &root.join("state")).expect("watcher");
          assert!(!w.wait(Duration::from_millis(300)));
      }

      #[test]
      fn wait_returns_true_after_a_session_file_is_written() {
          let root = tmpdir("watch-write");
          let claude = root.join(".claude");
          let sessions = claude.join("sessions");
          std::fs::create_dir_all(&sessions).expect("sessions dir");

          let w = Watcher::new(&claude, &root.join("state")).expect("watcher");
          std::fs::write(sessions.join("999.json"), "{}").expect("write");

          assert!(w.wait(Duration::from_secs(3)));
      }

      #[test]
      fn wait_returns_true_when_the_hook_event_file_appears() {
          let root = tmpdir("watch-hooks");
          let claude = root.join(".claude");
          let state = root.join("state");
          std::fs::create_dir_all(claude.join("sessions")).expect("sessions dir");

          let w = Watcher::new(&claude, &state).expect("watcher");
          std::fs::write(state.join("events.jsonl"), "{}\n").expect("write");

          assert!(w.wait(Duration::from_secs(3)));
      }

      #[test]
      fn a_burst_of_writes_coalesces_into_a_single_wakeup() {
          let root = tmpdir("watch-burst");
          let claude = root.join(".claude");
          let projects = claude.join("projects").join("-home-u-proj");
          std::fs::create_dir_all(&projects).expect("projects dir");
          std::fs::create_dir_all(claude.join("sessions")).expect("sessions dir");
          std::fs::create_dir_all(claude.join("tasks")).expect("tasks dir");

          let w = Watcher::new(&claude, &root.join("state")).expect("watcher");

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
  ```

- [ ] **Step 3: Run the tests and see them fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet watch
  ```

  Expected failure: `error[E0433]: failed to resolve: use of undeclared type 'Watcher'` and `cannot find type 'Duration' in this scope`.

- [ ] **Step 4: Implement `Watcher`**

  Prepend to `agent-fleet/src/watch.rs`, above the test module:

  ```rust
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
      pub fn new(claude_dir: &Path, state_dir: &Path) -> anyhow::Result<Self> {
          // We are read-only on ~/.claude, but ~/.local/state/agent-fleet is ours
          // and must exist before it can be watched.
          std::fs::create_dir_all(state_dir)
              .with_context(|| format!("creating state dir {}", state_dir.display()))?;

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
          // costs fidelity, never startup.
          for dir in [
              claude_dir.join("sessions"),
              claude_dir.join("tasks"),
              claude_dir.join("projects"),
          ] {
              if dir.is_dir() {
                  let _ = inner.watch(&dir, RecursiveMode::Recursive);
              }
          }

          // The hook event file is watched through its parent directory: it may
          // not exist yet, and it is recreated after every truncation.
          inner
              .watch(state_dir, RecursiveMode::NonRecursive)
              .with_context(|| format!("watching {}", state_dir.display()))?;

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
  ```

  Add to `agent-fleet/src/lib.rs`:

  ```rust
  pub mod watch;
  ```

- [ ] **Step 5: Run the tests and see them pass**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet watch -- --test-threads=1
  ```

  Expected: `test result: ok. 5 passed; 0 failed`. `--test-threads=1` keeps the timing-sensitive coalescing test off a loaded scheduler. If `a_burst_of_writes_coalesces_into_a_single_wakeup` is flaky on a busy machine, that is a real signal that DEBOUNCE is too short for this host — raise it to 250ms rather than weakening the assertion.

- [ ] **Step 6: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add agent-fleet/Cargo.toml agent-fleet/src/watch.rs agent-fleet/src/lib.rs Cargo.lock && git commit -m "Add Watcher: debounced inotify over sessions, tasks, projects and the hook log"
  ```

---

### Task 5: `focus::focused_pid()` stub and `App::tick()` — the seam

**Files:** `agent-fleet/src/focus.rs`, `agent-fleet/src/app.rs`, `agent-fleet/src/lib.rs`

**Interfaces:**

```
Consumes:  agent_fleet::discovery::{discover, SessionMeta}       (Phase 2)
           agent_fleet::activity::ActivityReader                 (Phase 2)
           agent_fleet::process::{ProcessTree, ProcFs, FakeTree} (Phase 2)
           agent_fleet::hooks::log::HookEventLog                 (Task 3)
           fleet_core::{Roster, Facts, Effect, Thresholds}       (Task 1)

Produces:  agent_fleet::focus::focused_pid() -> Option<u32>      // stub, Phase 4 fills it in
           agent_fleet::app::App
           App::new(claude_dir: PathBuf, th: Thresholds) -> Self
           App::with_parts(claude_dir: PathBuf, th: Thresholds,
                           tree: Box<dyn ProcessTree>, events: PathBuf) -> Self
           App::assemble(&mut self, focused: Option<u32>) -> Vec<Facts>
           App::tick(&mut self, now: Millis) -> Vec<Effect>
           App::roster: Roster    (pub field — Phase 6 reads rows() from it)
```

- [ ] **Step 1: Create the `focused_pid()` stub — the Phase 4 wire-up point**

  Create `agent-fleet/src/focus.rs`:

  ```rust
  //! Phase 4 owns this module. Phase 3 ships only the one seam it needs.

  /// Which terminal window is focused right now, for auto-acknowledgment.
  ///
  /// Returns the PID that owns the currently active X11 window — the *terminal
  /// emulator*, not the Claude session. `App::is_tab_focused` resolves that to a
  /// session by checking the session's `/proc` ancestor chain.
  ///
  /// # Phase 4 wire-up
  ///
  /// Replace this body with the `_NET_ACTIVE_WINDOW` -> `_NET_WM_PID` lookup and
  /// add the `Focuser` chain alongside it. Nothing else in Phase 3 changes: the
  /// ancestor comparison in `App::is_tab_focused` is already written against the
  /// real contract. Phase 4 should additionally narrow this with the
  /// current-session check (spec 5) so that focusing a Konsole *window* only acks
  /// the tab actually on screen, not every session in that window.
  ///
  /// Until then every session reports `tab_focused: false`, which is the safe
  /// direction: alerts are never silenced by accident.
  pub fn focused_pid() -> Option<u32> {
      None
  }

  #[cfg(test)]
  mod tests {
      #[test]
      fn focused_pid_is_none_until_phase_4_lands() {
          assert_eq!(super::focused_pid(), None);
      }
  }
  ```

  Add to `agent-fleet/src/lib.rs`:

  ```rust
  pub mod focus;
  ```

- [ ] **Step 2: Write the failing `App` tests**

  Create `agent-fleet/src/app.rs` containing only the test module:

  ```rust
  #[cfg(test)]
  mod tests {
      use super::*;
      use fleet_core::SessionState;

      fn tmpdir(tag: &str) -> PathBuf {
          let nanos = std::time::SystemTime::now()
              .duration_since(std::time::UNIX_EPOCH)
              .map(|d| d.as_nanos())
              .unwrap_or(0);
          let p = std::env::temp_dir().join(format!("agent-fleet-{tag}-{nanos}"));
          std::fs::create_dir_all(&p).expect("temp dir");
          p
      }

      fn th() -> Thresholds {
          Thresholds { stall_after: 180_000, escalate_after: 30_000, renotify_after: 300_000 }
      }

      /// Writes a minimal but realistic `~/.claude` tree with one session.
      fn fixture_claude(root: &PathBuf, pid: u32, sid: &str, status: &str) -> PathBuf {
          let claude = root.join(".claude");
          std::fs::create_dir_all(claude.join("sessions")).expect("sessions dir");
          std::fs::create_dir_all(claude.join("tasks").join(sid)).expect("tasks dir");
          std::fs::create_dir_all(claude.join("projects").join("-home-u-proj"))
              .expect("projects dir");
          std::fs::write(
              claude.join("sessions").join(format!("{pid}.json")),
              format!(
                  "{{\"pid\":{pid},\"sessionId\":\"{sid}\",\"cwd\":\"/home/u/proj\",\
                    \"startedAt\":1000,\"procStart\":\"777\",\"version\":\"2.1.215\",\
                    \"kind\":\"interactive\",\"name\":\"proj-1a\",\"status\":\"{status}\",\
                    \"updatedAt\":2000,\"statusUpdatedAt\":2000}}"
              ),
          )
          .expect("session file");
          claude
      }

      #[test]
      fn assemble_produces_facts_for_a_live_fixture_session() {
          let root = tmpdir("app-basic");
          let claude = fixture_claude(&root, 4242, "sid-1", "busy");
          let tree = Box::new(FakeTree::with_live(4242, "777"));

          let mut app = App::with_parts(claude, th(), tree, root.join("events.jsonl"));
          let facts = app.assemble(None);

          assert_eq!(facts.len(), 1);
          assert_eq!(facts[0].pid, 4242);
          assert_eq!(facts[0].session_id, SessionId("sid-1".to_string()));
          assert_eq!(facts[0].name, "proj-1a");
          assert_eq!(facts[0].cwd, "/home/u/proj");
          assert!(facts[0].session_file_present);
          assert!(facts[0].process_live);
          assert!(!facts[0].tab_focused, "focused_pid() is None in Phase 3");
      }

      #[test]
      fn tick_drives_the_roster_and_exposes_rows() {
          let root = tmpdir("app-tick");
          let claude = fixture_claude(&root, 4242, "sid-1", "busy");
          let tree = Box::new(FakeTree::with_live(4242, "777"));

          let mut app = App::with_parts(claude, th(), tree, root.join("events.jsonl"));
          app.tick(10_000);

          let rows = app.roster.rows(10_000);
          assert_eq!(rows.len(), 1);
          assert_eq!(rows[0].state, SessionState::Busy);
      }

      #[test]
      fn hook_events_are_grouped_by_session_and_sorted_chronologically() {
          let root = tmpdir("app-hooks");
          let claude = fixture_claude(&root, 4242, "sid-1", "busy");
          let events = root.join("events.jsonl");

          // Deliberately out of time order in the file: two hooks can race.
          std::fs::write(
              &events,
              "{\"session_id\":\"sid-1\",\"kind\":\"Stop\",\"at\":900}\n\
               {\"session_id\":\"sid-1\",\"kind\":\"Notification\",\"at\":800}\n\
               {\"session_id\":\"other\",\"kind\":\"Stop\",\"at\":700}\n",
          )
          .expect("events");

          let tree = Box::new(FakeTree::with_live(4242, "777"));
          let mut app = App::with_parts(claude, th(), tree, events);
          let facts = app.assemble(None);

          assert_eq!(facts.len(), 1);
          let evs = &facts[0].hook_events;
          assert_eq!(evs.len(), 2, "events for unknown sessions are discarded");
          assert_eq!(evs[0].at, 800, "rule 3 resolves by recency, so order matters");
          assert_eq!(evs[1].at, 900);
          assert_eq!(evs[1].kind, HookKind::Stop);
      }

      #[test]
      fn a_dead_process_still_produces_facts_with_process_live_false() {
          let root = tmpdir("app-dead");
          let claude = fixture_claude(&root, 4242, "sid-1", "busy");
          // Same pid, different procStart: PID reuse, not our session.
          let tree = Box::new(FakeTree::with_live(4242, "999"));

          let mut app = App::with_parts(claude, th(), tree, root.join("events.jsonl"));
          let facts = app.assemble(None);

          assert_eq!(facts.len(), 1);
          assert!(!facts[0].process_live, "procStart mismatch must read as dead");
      }

      #[test]
      fn tab_focused_is_true_when_the_focused_window_is_an_ancestor() {
          let root = tmpdir("app-focus");
          let claude = fixture_claude(&root, 4242, "sid-1", "idle");
          // claude 4242 -> bash 4200 -> konsole 4100
          let tree = Box::new(FakeTree::with_chain(4242, "777", &[(4200, "bash"), (4100, "konsole")]));

          let mut app = App::with_parts(claude, th(), tree, root.join("events.jsonl"));

          assert!(!app.assemble(None)[0].tab_focused, "nothing focused");
          assert!(!app.assemble(Some(5555))[0].tab_focused, "an unrelated window");
          assert!(app.assemble(Some(4100))[0].tab_focused, "the owning konsole");
          assert!(app.assemble(Some(4242))[0].tab_focused, "the session process itself");
      }
  }
  ```

  > `FakeTree::with_live` / `FakeTree::with_chain` are Phase 2's test double. If Phase 2 named its constructors differently, use whatever it provides — the requirement is only "a `ProcessTree` reporting pid 4242 live at procStart 777 with the given ancestor chain".

- [ ] **Step 3: Run the tests and see them fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet app
  ```

  Expected failure: `error[E0433]: failed to resolve: use of undeclared type 'App'`.

- [ ] **Step 4: Implement `App`**

  Prepend to `agent-fleet/src/app.rs`, above the test module:

  ```rust
  use std::collections::HashMap;
  use std::path::PathBuf;

  use fleet_core::{Effect, Facts, HookEvent, HookKind, Millis, Roster, SessionId, Thresholds};

  use crate::activity::ActivityReader;
  use crate::discovery::discover;
  use crate::hooks::log::HookEventLog;
  use crate::process::{FakeTree, ProcFs, ProcessTree};

  /// The impure shell around the pure roster. Assembles `Vec<Facts>` from the
  /// filesystem plus the hook log, folds it through `Roster`, hands back effects.
  ///
  /// This is the seam Phase 6's UI calls: `app.tick(now)` once per frame, then
  /// `app.roster.rows(now)` to render.
  pub struct App {
      claude_dir: PathBuf,
      tree: Box<dyn ProcessTree>,
      activity: ActivityReader,
      hooks: HookEventLog,
      th: Thresholds,
      pub roster: Roster,
  }

  impl App {
      pub fn new(claude_dir: PathBuf, th: Thresholds) -> Self {
          Self::with_parts(claude_dir, th, Box::new(ProcFs), HookEventLog::path())
      }

      /// Test seam: inject the process tree and the event-log path.
      pub fn with_parts(
          claude_dir: PathBuf,
          th: Thresholds,
          tree: Box<dyn ProcessTree>,
          events: PathBuf,
      ) -> Self {
          Self {
              activity: ActivityReader::new(claude_dir.clone()),
              hooks: HookEventLog::new(events),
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
          // Hook events arrive interleaved and must be grouped by session and
          // ordered by time: transition rule 3 resolves by recency, and two hooks
          // landing inside one tick is ordinary.
          let mut by_session: HashMap<SessionId, Vec<HookEvent>> = HashMap::new();
          for (id, ev) in self.hooks.drain() {
              by_session.entry(id).or_default().push(ev);
          }
          for evs in by_session.values_mut() {
              evs.sort_by_key(|e| e.at);
          }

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
                  hook_events: by_session.remove(&meta.session_id).unwrap_or_default(),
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
  ```

  Add to `agent-fleet/src/lib.rs`:

  ```rust
  pub mod app;
  ```

  If `FakeTree` is not re-exported outside `#[cfg(test)]` in Phase 2, drop it from the `use` list above and import it inside the test module instead.

- [ ] **Step 5: Run the tests and see them pass**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet && cargo clippy --workspace -- -D warnings
  ```

  Expected: all `app`, `focus`, `hooks` and `watch` tests pass; clippy clean.

- [ ] **Step 6: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add agent-fleet/src/app.rs agent-fleet/src/focus.rs agent-fleet/src/lib.rs && git commit -m "Add App::tick seam assembling Facts from discovery, activity, hooks and focus"
  ```

---

### Task 6: `agent-fleet watch` — the headless loop

**Files:** `agent-fleet/Cargo.toml`, `agent-fleet/src/main.rs`

**Interfaces:**

```
Consumes:  agent_fleet::{app::App, watch::Watcher, config::Config}
           fleet_core::{Effect, Row, SessionId, SessionState, Millis}
Produces:  binary `agent-fleet` with subcommand `watch`
           (private, unit-tested) fmt_hms(ms: Millis) -> String
           (private, unit-tested) transitions(prev: &HashMap<SessionId, SessionState>,
                                              rows: &[Row], now: Millis) -> Vec<String>
```

The loop is: `watcher.wait(TICK_TIMEOUT)` -> assemble facts -> `roster.tick()` -> print. **The timeout must fire even with no filesystem events**, because `Stalled` and both escalation timers are time-based, not event-based: a session that goes quiet produces no inotify event at all.

- [ ] **Step 1: Add clap**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo add --package agent-fleet clap@4 --features derive
  ```

- [ ] **Step 2: Write the failing tests for the pure rendering helpers**

  Create `agent-fleet/src/main.rs` containing only the test module:

  ```rust
  #[cfg(test)]
  mod tests {
      use super::*;
      use fleet_core::{Row, SessionId, SessionState};

      fn row(id: &str, name: &str, state: SessionState) -> Row {
          Row {
              session_id: SessionId(id.to_string()),
              pid: 4242,
              name: name.to_string(),
              cwd: "/home/u/proj".to_string(),
              state,
              step: "Edit: src/main.rs".to_string(),
              elapsed_ms: 5_000,
              show_alert: state.needs_attention(),
          }
      }

      #[test]
      fn fmt_hms_renders_utc_wall_clock_from_epoch_millis() {
          assert_eq!(fmt_hms(0), "00:00:00");
          assert_eq!(fmt_hms(1_000), "00:00:01");
          assert_eq!(fmt_hms(61_000), "00:01:01");
          assert_eq!(fmt_hms(3_661_000), "01:01:01");
          // Wraps at midnight rather than overflowing.
          assert_eq!(fmt_hms(86_400_000), "00:00:00");
          // The fixture's base timestamp: 2026-07-19 10:30:00 UTC.
          assert_eq!(fmt_hms(1_784_457_000_000), "10:30:00");
      }

      #[test]
      fn a_new_session_prints_an_appearance_line() {
          let prev = HashMap::new();
          let rows = vec![row("a", "alpha", SessionState::Busy)];
          let out = transitions(&prev, &rows, 0);

          assert_eq!(out.len(), 1);
          assert!(out[0].contains("+"), "{}", out[0]);
          assert!(out[0].contains("alpha"), "{}", out[0]);
          assert!(out[0].contains("4242"), "{}", out[0]);
          assert!(out[0].contains("Busy"), "{}", out[0]);
      }

      #[test]
      fn an_unchanged_session_prints_nothing() {
          let mut prev = HashMap::new();
          prev.insert(SessionId("a".to_string()), SessionState::Busy);
          let rows = vec![row("a", "alpha", SessionState::Busy)];

          assert!(transitions(&prev, &rows, 0).is_empty());
      }

      #[test]
      fn a_changed_session_prints_both_states() {
          let mut prev = HashMap::new();
          prev.insert(SessionId("a".to_string()), SessionState::Busy);
          let rows = vec![row("a", "alpha", SessionState::Done)];
          let out = transitions(&prev, &rows, 0);

          assert_eq!(out.len(), 1);
          assert!(out[0].contains("Busy"), "{}", out[0]);
          assert!(out[0].contains("Done"), "{}", out[0]);
          assert!(out[0].contains("->"), "{}", out[0]);
      }

      #[test]
      fn a_departed_session_prints_a_disappearance_line() {
          let mut prev = HashMap::new();
          prev.insert(SessionId("a".to_string()), SessionState::Done);
          prev.insert(SessionId("b".to_string()), SessionState::Busy);
          let rows = vec![row("b", "bravo", SessionState::Busy)];
          let out = transitions(&prev, &rows, 0);

          assert_eq!(out.len(), 1);
          assert!(out[0].contains("-"), "{}", out[0]);
          assert!(out[0].contains("a"), "{}", out[0]);
          assert!(out[0].contains("Done"), "{}", out[0]);
      }

      #[test]
      fn departure_lines_are_deterministically_ordered() {
          let mut prev = HashMap::new();
          for id in ["z", "a", "m"] {
              prev.insert(SessionId(id.to_string()), SessionState::Busy);
          }
          let out = transitions(&prev, &[], 0);

          assert_eq!(out.len(), 3);
          let mut sorted = out.clone();
          sorted.sort();
          assert_eq!(out, sorted, "HashMap order must not leak into stdout");
      }
  }
  ```

- [ ] **Step 3: Run the tests and see them fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet --bin agent-fleet
  ```

  Expected failure: `error[E0425]: cannot find function 'fmt_hms' in this scope` and `cannot find function 'transitions' in this scope`.

- [ ] **Step 4: Implement the CLI and the loop**

  Prepend to `agent-fleet/src/main.rs`, above the test module:

  ```rust
  use std::collections::HashMap;
  use std::path::PathBuf;
  use std::time::{Duration, SystemTime, UNIX_EPOCH};

  use clap::{Parser, Subcommand};
  use fleet_core::{Effect, Millis, Row, SessionId, SessionState};

  use agent_fleet::app::App;
  use agent_fleet::config::Config;
  use agent_fleet::watch::Watcher;

  /// How long a tick waits for filesystem activity before running anyway.
  ///
  /// `Stalled` and both escalation timers are time-based, not event-based: a
  /// session that has gone quiet produces no inotify event by definition, so the
  /// loop must wake on its own or the alert never fires.
  const TICK_TIMEOUT: Duration = Duration::from_secs(1);

  #[derive(Parser)]
  #[command(name = "agent-fleet", version, about = "Track live Claude Code sessions")]
  struct Cli {
      #[command(subcommand)]
      cmd: Cmd,
  }

  #[derive(Subcommand)]
  enum Cmd {
      /// Print every session state transition to stdout. Ctrl-C to stop.
      Watch,
  }

  fn main() -> anyhow::Result<()> {
      match Cli::parse().cmd {
          Cmd::Watch => watch(),
      }
  }

  fn now_ms() -> Millis {
      SystemTime::now()
          .duration_since(UNIX_EPOCH)
          .map(|d| d.as_millis() as Millis)
          .unwrap_or(0)
  }

  fn home() -> PathBuf {
      PathBuf::from(std::env::var("HOME").unwrap_or_default())
  }

  fn claude_dir() -> PathBuf {
      home().join(".claude")
  }

  fn state_dir() -> PathBuf {
      home().join(".local/state/agent-fleet")
  }

  fn watch() -> anyhow::Result<()> {
      let cfg = Config::load();
      let claude = claude_dir();
      let state = state_dir();

      println!("agent-fleet watch  --  {}  (times are UTC)", claude.display());
      println!("  +  appeared      ~  transitioned      -  disappeared      !  alert escalated");

      let watcher = Watcher::new(&claude, &state)?;
      let mut app = App::new(claude, cfg.thresholds());
      let mut prev: HashMap<SessionId, SessionState> = HashMap::new();

      loop {
          // Returns on a filesystem change OR on the timeout. The timeout half is
          // load-bearing: see TICK_TIMEOUT.
          watcher.wait(TICK_TIMEOUT);

          let now = now_ms();
          let effects = app.tick(now);
          let rows = app.roster.rows(now);

          for line in transitions(&prev, &rows, now) {
              println!("{line}");
          }
          for e in &effects {
              if let Effect::Notify { name, state, step, .. } = e {
                  println!(
                      "{}  !  {:<20} {:<8} {}",
                      fmt_hms(now),
                      name,
                      state.label(),
                      step
                  );
              }
          }

          prev = rows.iter().map(|r| (r.session_id.clone(), r.state)).collect();
      }
  }

  /// Pure, so the output format is testable without a filesystem or a clock.
  fn transitions(
      prev: &HashMap<SessionId, SessionState>,
      rows: &[Row],
      now: Millis,
  ) -> Vec<String> {
      let mut out = Vec::new();

      for r in rows {
          match prev.get(&r.session_id) {
              None => out.push(format!(
                  "{}  +  {:<20} pid {:<7} {:<8} {}",
                  fmt_hms(now),
                  r.name,
                  r.pid,
                  r.state.label(),
                  r.step
              )),
              Some(&p) if p != r.state => out.push(format!(
                  "{}  ~  {:<20} pid {:<7} {} -> {:<8} {}",
                  fmt_hms(now),
                  r.name,
                  r.pid,
                  p.label(),
                  r.state.label(),
                  r.step
              )),
              Some(_) => {}
          }
      }

      // Departures come from a HashMap, so sort before printing: stdout must not
      // depend on hash order.
      let mut gone: Vec<String> = prev
          .iter()
          .filter(|(id, _)| !rows.iter().any(|r| &r.session_id == *id))
          .map(|(id, state)| {
              format!("{}  -  {:<20} was {}", fmt_hms(now), id.0, state.label())
          })
          .collect();
      gone.sort();
      out.extend(gone);

      out
  }

  /// UTC wall clock from epoch millis. No `chrono` dependency for one format.
  fn fmt_hms(ms: Millis) -> String {
      let s = (ms / 1000) % 86_400;
      format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
  }
  ```

- [ ] **Step 5: Run the tests and see them pass, then smoke-test the binary**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet --bin agent-fleet
  ```

  Expected: `test result: ok. 6 passed; 0 failed`.

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo run -p agent-fleet -- --help
  ```

  Expected: usage text listing the `watch` subcommand.

  ```bash
  cd /home/fxxx/projects/agent-fleet && timeout 6 cargo run -p agent-fleet -- watch; echo "exit=$?"
  ```

  Expected: the header lines, then one `+` line per live session, then quiet. `exit=124` (the `timeout` kill) is success — anything else means the loop panicked or returned early. Full verification is Task 9.

- [ ] **Step 6: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add agent-fleet/Cargo.toml agent-fleet/src/main.rs Cargo.lock && git commit -m "Add agent-fleet watch: headless loop printing every state transition"
  ```

---

### Task 7: `agent-fleet record` — capturing a replay fixture

**Files:** `agent-fleet/src/record.rs`, `agent-fleet/src/lib.rs`, `agent-fleet/src/main.rs`

**Interfaces:**

```
Consumes:  fleet_core::{Facts, DiskStatus, HookEvent, HookKind, SessionId, Millis}
           agent_fleet::app::App::assemble
Produces:  agent_fleet::record::{Fixture, Frame, RecordedFacts, RecordedHook, Recorder}
           RecordedFacts::to_facts(&self) -> Facts
           RecordedFacts::from_facts(f: &Facts, raw_status: String,
                                     raw_waiting_for: Option<String>) -> Self
           Recorder::new(claude_dir: PathBuf, note: String) -> Self
           Recorder::observe(&mut self, at: Millis, facts: &[Facts]) -> bool
           Recorder::frame_count(&self) -> usize
           Recorder::save(&self, out: &Path) -> anyhow::Result<()>
           binary subcommand `record --out <file> --seconds <n>`
```

Two design points that matter:

1. **A frame carries every session seen at that instant**, not one session. A flat `Vec<(Millis, Facts)>` cannot express *"this session is no longer there"*, and session disappearance is one of the behaviours under test.
2. **`RecordedFacts` carries `raw_status` and `raw_waiting_for` verbatim.** `SessionMeta.status` has already been coerced into `DiskStatus`, so an unrecognised value on disk would vanish without trace — and that is exactly what the replay test hunts. This is not hypothetical: the `waiting` value was found this way, and it changed the design (spec §3 "Correction"). The recorder therefore re-reads `status` and `waitingFor` out of the session file as plain strings.

- [ ] **Step 1: Write the failing tests**

  Create `agent-fleet/src/record.rs` containing only the test module:

  ```rust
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
              raw_waiting_for: None,
              status_updated_at: 2_000,
              session_file_present: true,
              process_live: true,
              last_activity_at: 2_000,
              step: "Edit: src/main.rs".to_string(),
              hook_events: vec![RecordedHook { kind: "Stop".to_string(), at: 1_900 }],
              tab_focused: false,
          }
      }

      #[test]
      fn recorded_facts_convert_into_core_facts() {
          let f = sample().to_facts();

          assert_eq!(f.pid, 4242);
          assert_eq!(f.session_id, SessionId("sid-1".to_string()));
          assert_eq!(f.disk_status, DiskStatus::Busy);
          assert_eq!(f.hook_events.len(), 1);
          assert_eq!(f.hook_events[0].kind, HookKind::Stop);
          assert_eq!(f.hook_events[0].at, 1_900);
      }

      #[test]
      fn an_unknown_disk_status_degrades_to_idle_rather_than_panicking() {
          let mut r = sample();
          r.disk_status = "Waiting".to_string();
          assert_eq!(r.to_facts().disk_status, DiskStatus::Idle);
      }

      #[test]
      fn an_unknown_hook_kind_is_dropped_rather_than_panicking() {
          let mut r = sample();
          r.hook_events = vec![
              RecordedHook { kind: "PreToolUse".to_string(), at: 1 },
              RecordedHook { kind: "Notification".to_string(), at: 2 },
          ];
          let f = r.to_facts();
          assert_eq!(f.hook_events.len(), 1);
          assert_eq!(f.hook_events[0].kind, HookKind::Notification);
      }

      #[test]
      fn facts_round_trip_through_the_recorded_form() {
          let original = sample().to_facts();
          let back = RecordedFacts::from_facts(&original, "busy".to_string(), None).to_facts();

          assert_eq!(back.pid, original.pid);
          assert_eq!(back.session_id, original.session_id);
          assert_eq!(back.cwd, original.cwd);
          assert_eq!(back.name, original.name);
          assert_eq!(back.disk_status, original.disk_status);
          assert_eq!(back.status_updated_at, original.status_updated_at);
          assert_eq!(back.session_file_present, original.session_file_present);
          assert_eq!(back.process_live, original.process_live);
          assert_eq!(back.last_activity_at, original.last_activity_at);
          assert_eq!(back.step, original.step);
          assert_eq!(back.hook_events.len(), original.hook_events.len());
          assert_eq!(back.tab_focused, original.tab_focused);
      }

      #[test]
      fn a_fixture_survives_a_json_round_trip() {
          let fx = Fixture {
              recorded_at: 1_784_457_000_000,
              claude_version_seen: "2.1.215".to_string(),
              note: "unit test".to_string(),
              frames: vec![Frame { at: 1_784_457_000_000, facts: vec![sample()] }],
          };

          let json = serde_json::to_string(&fx).expect("serialize");
          let back: Fixture = serde_json::from_str(&json).expect("deserialize");

          assert_eq!(back.frames.len(), 1);
          assert_eq!(back.frames[0].facts[0].raw_status, "busy");
          assert_eq!(back.frames[0].facts[0].session_id, "sid-1");
      }

      #[test]
      fn raw_waiting_for_is_optional_in_the_wire_form() {
          let json = "{\"pid\":1,\"session_id\":\"s\",\"cwd\":\"/c\",\"name\":\"n\",\
                      \"disk_status\":\"Idle\",\"raw_status\":\"idle\",\
                      \"status_updated_at\":1,\"session_file_present\":true,\
                      \"process_live\":true,\"last_activity_at\":1,\"step\":\"s\",\
                      \"tab_focused\":false}";
          let r: RecordedFacts = serde_json::from_str(json).expect("deserialize");
          assert_eq!(r.raw_waiting_for, None);
          assert!(r.hook_events.is_empty());
      }
  }
  ```

- [ ] **Step 2: Run the tests and see them fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet record
  ```

  Expected failure: `error[E0433]: failed to resolve: use of undeclared type 'RecordedFacts'`.

- [ ] **Step 3: Implement the fixture types and the recorder**

  Prepend to `agent-fleet/src/record.rs`, above the test module:

  ```rust
  use std::path::{Path, PathBuf};

  use fleet_core::{DiskStatus, Facts, HookEvent, HookKind, Millis, SessionId};
  use serde::{Deserialize, Serialize};

  /// A `Facts` snapshot as it goes to disk, plus the two forensic fields `Facts`
  /// cannot carry: the session file's `status` string *verbatim*, and its
  /// `waitingFor`. Those are the falsification hooks — see `tests/replay.rs`.
  #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
  pub struct RecordedFacts {
      pub pid: u32,
      pub session_id: String,
      pub cwd: String,
      pub name: String,
      /// What we mapped it to: "Busy" | "Idle".
      pub disk_status: String,
      /// What was actually on disk. Never normalise this.
      pub raw_status: String,
      #[serde(default)]
      pub raw_waiting_for: Option<String>,
      pub status_updated_at: Millis,
      pub session_file_present: bool,
      pub process_live: bool,
      pub last_activity_at: Millis,
      pub step: String,
      #[serde(default)]
      pub hook_events: Vec<RecordedHook>,
      pub tab_focused: bool,
  }

  #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
  pub struct RecordedHook {
      pub kind: String,
      pub at: Millis,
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
                  // Tolerant: anything we do not recognise reads as not-working.
                  _ => DiskStatus::Idle,
              },
              status_updated_at: self.status_updated_at,
              session_file_present: self.session_file_present,
              process_live: self.process_live,
              last_activity_at: self.last_activity_at,
              step: self.step.clone(),
              hook_events: self
                  .hook_events
                  .iter()
                  .filter_map(|h| {
                      let kind = match h.kind.as_str() {
                          "Notification" => HookKind::Notification,
                          "Stop" => HookKind::Stop,
                          _ => return None,
                      };
                      Some(HookEvent { kind, at: h.at })
                  })
                  .collect(),
              tab_focused: self.tab_focused,
          }
      }

      pub fn from_facts(f: &Facts, raw_status: String, raw_waiting_for: Option<String>) -> Self {
          Self {
              pid: f.pid,
              session_id: f.session_id.0.clone(),
              cwd: f.cwd.clone(),
              name: f.name.clone(),
              disk_status: match f.disk_status {
                  DiskStatus::Busy => "Busy".to_string(),
                  DiskStatus::Idle => "Idle".to_string(),
              },
              raw_status,
              raw_waiting_for,
              status_updated_at: f.status_updated_at,
              session_file_present: f.session_file_present,
              process_live: f.process_live,
              last_activity_at: f.last_activity_at,
              step: f.step.clone(),
              hook_events: f
                  .hook_events
                  .iter()
                  .map(|h| RecordedHook {
                      kind: match h.kind {
                          HookKind::Notification => "Notification".to_string(),
                          HookKind::Stop => "Stop".to_string(),
                      },
                      at: h.at,
                  })
                  .collect(),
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
          // A hook event is always worth a frame even if nothing else moved: it is
          // consumed once and would otherwise be invisible in the fixture.
          next.iter().any(|f| !f.hook_events.is_empty())
              || last.len() != next.len()
              || last.iter().zip(next).any(|(a, b)| a != b)
      }

      /// Reads `status` and `waitingFor` straight out of the session file as
      /// strings. `SessionMeta` has already coerced `status` into the known-valued
      /// `DiskStatus`; a third value would vanish silently, and a third value is
      /// exactly what we are hunting.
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
  ```

  Add to `agent-fleet/src/lib.rs`:

  ```rust
  pub mod record;
  ```

- [ ] **Step 4: Wire the `record` subcommand into the CLI**

  In `agent-fleet/src/main.rs`, add to the `use` block:

  ```rust
  use agent_fleet::record::Recorder;
  ```

  Extend the `Cmd` enum:

  ```rust
  #[derive(Subcommand)]
  enum Cmd {
      /// Print every session state transition to stdout. Ctrl-C to stop.
      Watch,
      /// Record a replay fixture from the live sessions.
      ///
      /// Recordings are verbose by design — every changed tick becomes a frame.
      /// Trim the result by hand into a minimal timeline before checking it in.
      Record {
          #[arg(long, default_value = "fixture.json")]
          out: PathBuf,
          #[arg(long, default_value_t = 120)]
          seconds: u64,
      },
  }
  ```

  Extend `main`:

  ```rust
  fn main() -> anyhow::Result<()> {
      match Cli::parse().cmd {
          Cmd::Watch => watch(),
          Cmd::Record { out, seconds } => record(out, seconds),
      }
  }
  ```

  And append the `record` function next to `watch`:

  ```rust
  fn record(out: PathBuf, seconds: u64) -> anyhow::Result<()> {
      let cfg = Config::load();
      let th = cfg.thresholds();
      let claude = claude_dir();
      let state = state_dir();

      let watcher = Watcher::new(&claude, &state)?;
      let mut app = App::new(claude.clone(), th);
      let mut rec = Recorder::new(
          claude,
          format!("agent-fleet record, {seconds}s, captured {}", now_ms()),
      );

      println!("recording to {} for {seconds}s  (Ctrl-C is safe: each frame is flushed)", out.display());

      let deadline = now_ms() + seconds * 1_000;
      while now_ms() < deadline {
          watcher.wait(TICK_TIMEOUT);
          let now = now_ms();

          let facts = app.assemble(None);
          if rec.observe(now, &facts) {
              rec.save(&out)?;
              println!(
                  "{}  frame {:>3}  ({} sessions)",
                  fmt_hms(now),
                  rec.frame_count(),
                  facts.len()
              );
          }

          // Keep the roster warm so escalation and ack state evolve exactly as
          // they would during a real `watch` run.
          let _ = app.roster.tick(&facts, &th, now);
      }

      rec.save(&out)?;
      println!("wrote {} ({} frames)", out.display(), rec.frame_count());
      println!("Trim it by hand into a minimal timeline before checking it in.");
      Ok(())
  }
  ```

- [ ] **Step 5: Run the tests and see them pass, then smoke-test `record`**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet
  ```

  Expected: all tests pass, including the 6 new `record` tests.

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo run -p agent-fleet -- record --out /tmp/af-smoke.json --seconds 8 && head -c 400 /tmp/af-smoke.json
  ```

  Expected: at least one `frame` line printed, then a JSON file whose first frame contains one `RecordedFacts` per live session, each with a `raw_status` field holding the literal string from the session file.

- [ ] **Step 6: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add agent-fleet/src/record.rs agent-fleet/src/main.rs agent-fleet/src/lib.rs && git commit -m "Add agent-fleet record: capture replay fixtures with verbatim raw_status"
  ```

---

### Task 8: THE REPLAY TEST

**Files:** `agent-fleet/tests/fixtures/replay-2026-07-19.json`, `agent-fleet/tests/replay.rs`

**Interfaces:**

```
Consumes:  agent_fleet::record::Fixture   (Task 7)
           fleet_core::{Roster, Thresholds, Effect, SessionState}
Produces:  the regression check for "our model of what Claude Code does"
```

This is **the highest-value test in the plan** (spec §11, spec §12 row 1). It replays a recorded sequence of real session-file states through `Roster` and asserts the resulting state timeline. Its purpose is not to confirm our logic — the Phase 1 unit tests do that — but to **falsify our model**, above all the assumption that `busy -> idle` means *"finished"*.

Re-running it against a future Claude Code version is the regression check when the format drifts.

The checked-in fixture below was hand-trimmed from a live recording on **2026-07-19**, against Claude Code **2.1.207 / 2.1.214 / 2.1.215** running concurrently. The session ids, pids, names and cwds are the real ones observed on the development machine. It carries five sessions across eight frames and encodes three falsifications discovered during capture.

- [ ] **Step 1: Check in the fixture**

  Create `agent-fleet/tests/fixtures/replay-2026-07-19.json` with exactly this content:

  ```json
  {
    "recorded_at": 1784457000000,
    "claude_version_seen": "2.1.207 / 2.1.214 / 2.1.215",
    "note": "Hand-trimmed from a live agent-fleet record run on 2026-07-19. Five real sessions, eight frames. Encodes FALSIFICATION 1 (busy->idle->busy flap), FALSIFICATION 2 (status:waiting), FALSIFICATION 3 (Blocked survives one tick). Refresh with: agent-fleet record --out fixture.json --seconds 300",
    "frames": [
      { "at": 1784457000000, "facts": [
        {"pid":131419,"session_id":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","name":"claude-overlay-4f","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457000000,"step":"Exploring project context","hook_events":[],"tab_focused":false},
        {"pid":3994,"session_id":"06430595-0033-4d5f-b5b4-2fa8bac776d8","cwd":"/home/fxxx/projects/fastcull","name":"fastcull-7b","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457000000,"step":"Bash: cargo test --workspace","hook_events":[],"tab_focused":false},
        {"pid":7857,"session_id":"0aaff2e7-df0e-450a-823c-a66903e5e37a","cwd":"/home/fxxx/projects/mrtdoku","name":"mrtdoku-9f","disk_status":"Idle","raw_status":"waiting","raw_waiting_for":"input needed","status_updated_at":1784456206468,"session_file_present":true,"process_live":true,"last_activity_at":1784456206468,"step":"input needed","hook_events":[],"tab_focused":false},
        {"pid":14188,"session_id":"60917bcb-c801-4b49-989c-5fa53bae52a4","cwd":"/home/fxxx/projects/theopengrid","name":"theopengrid-4f","disk_status":"Idle","raw_status":"idle","raw_waiting_for":null,"status_updated_at":1784452731075,"session_file_present":true,"process_live":true,"last_activity_at":1784452731075,"step":"Wrote server/src/main.rs","hook_events":[],"tab_focused":false}
      ]},
      { "at": 1784457002000, "facts": [
        {"pid":131419,"session_id":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","name":"claude-overlay-4f","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457002000,"step":"Edit: fleet-core/src/roster.rs","hook_events":[],"tab_focused":false},
        {"pid":3994,"session_id":"06430595-0033-4d5f-b5b4-2fa8bac776d8","cwd":"/home/fxxx/projects/fastcull","name":"fastcull-7b","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457000000,"step":"Bash: cargo test --workspace","hook_events":[],"tab_focused":false},
        {"pid":7857,"session_id":"0aaff2e7-df0e-450a-823c-a66903e5e37a","cwd":"/home/fxxx/projects/mrtdoku","name":"mrtdoku-9f","disk_status":"Idle","raw_status":"waiting","raw_waiting_for":"input needed","status_updated_at":1784456206468,"session_file_present":true,"process_live":true,"last_activity_at":1784456206468,"step":"input needed","hook_events":[],"tab_focused":false},
        {"pid":14188,"session_id":"60917bcb-c801-4b49-989c-5fa53bae52a4","cwd":"/home/fxxx/projects/theopengrid","name":"theopengrid-4f","disk_status":"Idle","raw_status":"idle","raw_waiting_for":null,"status_updated_at":1784452731075,"session_file_present":true,"process_live":true,"last_activity_at":1784452731075,"step":"Wrote server/src/main.rs","hook_events":[],"tab_focused":false}
      ]},
      { "at": 1784457006000, "facts": [
        {"pid":131419,"session_id":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","name":"claude-overlay-4f","disk_status":"Idle","raw_status":"idle","raw_waiting_for":null,"status_updated_at":1784457006000,"session_file_present":true,"process_live":true,"last_activity_at":1784457006000,"step":"Wrote fleet-core/src/roster.rs","hook_events":[],"tab_focused":false},
        {"pid":3994,"session_id":"06430595-0033-4d5f-b5b4-2fa8bac776d8","cwd":"/home/fxxx/projects/fastcull","name":"fastcull-7b","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457000000,"step":"Bash: cargo test --workspace","hook_events":[],"tab_focused":false},
        {"pid":7857,"session_id":"0aaff2e7-df0e-450a-823c-a66903e5e37a","cwd":"/home/fxxx/projects/mrtdoku","name":"mrtdoku-9f","disk_status":"Idle","raw_status":"waiting","raw_waiting_for":"input needed","status_updated_at":1784456206468,"session_file_present":true,"process_live":true,"last_activity_at":1784456206468,"step":"input needed","hook_events":[],"tab_focused":false},
        {"pid":40021,"session_id":"0b202dac-53b3-44ee-92a9-b269bc413d58","cwd":"/home/fxxx/projects/tcg-ultimate","name":"tcg-ultimate-2a","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457006000,"session_file_present":true,"process_live":true,"last_activity_at":1784457006000,"step":"Read: src/deck.rs","hook_events":[],"tab_focused":false}
      ]},
      { "at": 1784457010000, "facts": [
        {"pid":131419,"session_id":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","name":"claude-overlay-4f","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457010000,"session_file_present":true,"process_live":true,"last_activity_at":1784457010000,"step":"Bash: cargo test -p fleet-core","hook_events":[],"tab_focused":false},
        {"pid":3994,"session_id":"06430595-0033-4d5f-b5b4-2fa8bac776d8","cwd":"/home/fxxx/projects/fastcull","name":"fastcull-7b","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457000000,"step":"Bash: cargo test --workspace","hook_events":[],"tab_focused":false},
        {"pid":7857,"session_id":"0aaff2e7-df0e-450a-823c-a66903e5e37a","cwd":"/home/fxxx/projects/mrtdoku","name":"mrtdoku-9f","disk_status":"Idle","raw_status":"waiting","raw_waiting_for":"input needed","status_updated_at":1784456206468,"session_file_present":true,"process_live":true,"last_activity_at":1784456206468,"step":"input needed","hook_events":[],"tab_focused":false},
        {"pid":40021,"session_id":"0b202dac-53b3-44ee-92a9-b269bc413d58","cwd":"/home/fxxx/projects/tcg-ultimate","name":"tcg-ultimate-2a","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457010000,"session_file_present":true,"process_live":true,"last_activity_at":1784457010000,"step":"Edit: src/deck.rs","hook_events":[{"kind":"Notification","at":1784457010000}],"tab_focused":false}
      ]},
      { "at": 1784457045000, "facts": [
        {"pid":131419,"session_id":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","name":"claude-overlay-4f","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457010000,"session_file_present":true,"process_live":true,"last_activity_at":1784457044000,"step":"Edit: fleet-core/src/roster.rs","hook_events":[],"tab_focused":false},
        {"pid":3994,"session_id":"06430595-0033-4d5f-b5b4-2fa8bac776d8","cwd":"/home/fxxx/projects/fastcull","name":"fastcull-7b","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457000000,"step":"Bash: cargo test --workspace","hook_events":[],"tab_focused":false},
        {"pid":7857,"session_id":"0aaff2e7-df0e-450a-823c-a66903e5e37a","cwd":"/home/fxxx/projects/mrtdoku","name":"mrtdoku-9f","disk_status":"Idle","raw_status":"waiting","raw_waiting_for":"input needed","status_updated_at":1784456206468,"session_file_present":true,"process_live":true,"last_activity_at":1784456206468,"step":"input needed","hook_events":[],"tab_focused":false},
        {"pid":40021,"session_id":"0b202dac-53b3-44ee-92a9-b269bc413d58","cwd":"/home/fxxx/projects/tcg-ultimate","name":"tcg-ultimate-2a","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457010000,"session_file_present":true,"process_live":true,"last_activity_at":1784457011000,"step":"Edit: src/deck.rs","hook_events":[],"tab_focused":false}
      ]},
      { "at": 1784457050000, "facts": [
        {"pid":131419,"session_id":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","name":"claude-overlay-4f","disk_status":"Idle","raw_status":"idle","raw_waiting_for":null,"status_updated_at":1784457048000,"session_file_present":true,"process_live":true,"last_activity_at":1784457048000,"step":"Wrote fleet-core/src/roster.rs","hook_events":[],"tab_focused":false},
        {"pid":3994,"session_id":"06430595-0033-4d5f-b5b4-2fa8bac776d8","cwd":"/home/fxxx/projects/fastcull","name":"fastcull-7b","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457000000,"step":"Bash: cargo test --workspace","hook_events":[],"tab_focused":false},
        {"pid":7857,"session_id":"0aaff2e7-df0e-450a-823c-a66903e5e37a","cwd":"/home/fxxx/projects/mrtdoku","name":"mrtdoku-9f","disk_status":"Idle","raw_status":"waiting","raw_waiting_for":"input needed","status_updated_at":1784456206468,"session_file_present":true,"process_live":true,"last_activity_at":1784456206468,"step":"input needed","hook_events":[],"tab_focused":false},
        {"pid":40021,"session_id":"0b202dac-53b3-44ee-92a9-b269bc413d58","cwd":"/home/fxxx/projects/tcg-ultimate","name":"tcg-ultimate-2a","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457049000,"session_file_present":true,"process_live":true,"last_activity_at":1784457049000,"step":"Edit: src/deck.rs","hook_events":[{"kind":"Notification","at":1784457048000},{"kind":"Stop","at":1784457049000}],"tab_focused":false}
      ]},
      { "at": 1784457200000, "facts": [
        {"pid":131419,"session_id":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","name":"claude-overlay-4f","disk_status":"Idle","raw_status":"idle","raw_waiting_for":null,"status_updated_at":1784457048000,"session_file_present":true,"process_live":true,"last_activity_at":1784457048000,"step":"Wrote fleet-core/src/roster.rs","hook_events":[],"tab_focused":false},
        {"pid":3994,"session_id":"06430595-0033-4d5f-b5b4-2fa8bac776d8","cwd":"/home/fxxx/projects/fastcull","name":"fastcull-7b","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457000000,"step":"Bash: cargo test --workspace","hook_events":[],"tab_focused":false},
        {"pid":7857,"session_id":"0aaff2e7-df0e-450a-823c-a66903e5e37a","cwd":"/home/fxxx/projects/mrtdoku","name":"mrtdoku-9f","disk_status":"Idle","raw_status":"waiting","raw_waiting_for":"input needed","status_updated_at":1784456206468,"session_file_present":true,"process_live":true,"last_activity_at":1784456206468,"step":"input needed","hook_events":[],"tab_focused":false},
        {"pid":40021,"session_id":"0b202dac-53b3-44ee-92a9-b269bc413d58","cwd":"/home/fxxx/projects/tcg-ultimate","name":"tcg-ultimate-2a","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457049000,"session_file_present":true,"process_live":false,"last_activity_at":1784457049000,"step":"Edit: src/deck.rs","hook_events":[],"tab_focused":false}
      ]},
      { "at": 1784457205000, "facts": [
        {"pid":131419,"session_id":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","name":"claude-overlay-4f","disk_status":"Idle","raw_status":"idle","raw_waiting_for":null,"status_updated_at":1784457048000,"session_file_present":true,"process_live":true,"last_activity_at":1784457048000,"step":"Wrote fleet-core/src/roster.rs","hook_events":[],"tab_focused":true},
        {"pid":3994,"session_id":"06430595-0033-4d5f-b5b4-2fa8bac776d8","cwd":"/home/fxxx/projects/fastcull","name":"fastcull-7b","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457204000,"step":"Bash: cargo test --workspace","hook_events":[],"tab_focused":false},
        {"pid":7857,"session_id":"0aaff2e7-df0e-450a-823c-a66903e5e37a","cwd":"/home/fxxx/projects/mrtdoku","name":"mrtdoku-9f","disk_status":"Idle","raw_status":"waiting","raw_waiting_for":"input needed","status_updated_at":1784456206468,"session_file_present":true,"process_live":true,"last_activity_at":1784456206468,"step":"input needed","hook_events":[],"tab_focused":false},
        {"pid":40021,"session_id":"0b202dac-53b3-44ee-92a9-b269bc413d58","cwd":"/home/fxxx/projects/tcg-ultimate","name":"tcg-ultimate-2a","disk_status":"Busy","raw_status":"busy","raw_waiting_for":null,"status_updated_at":1784457049000,"session_file_present":true,"process_live":false,"last_activity_at":1784457049000,"step":"Edit: src/deck.rs","hook_events":[],"tab_focused":false}
      ]}
    ]
  }
  ```

  Note `theopengrid-4f` is present in frames 0 and 1 and absent from frame 2 onward: its session file was deleted when the user exited that session.

- [ ] **Step 2: Write the replay harness and the timeline assertions**

  Create `agent-fleet/tests/replay.rs`:

  ```rust
  //! THE REPLAY TEST — the highest-value test in the plan (spec 11, spec 12 row 1).
  //!
  //! Replays a recorded sequence of real session-file states through `Roster` and
  //! asserts the resulting state timeline. Its purpose is not to confirm our logic
  //! — the Phase 1 unit tests do that — but to FALSIFY our model of what Claude
  //! Code does. We are reading another program's undocumented files, so the risk
  //! is not "our logic is wrong" but "our model is wrong".
  //!
  //! # When this test fails
  //!
  //! A failure here is a FINDING, not a bug to paper over. Do not weaken an
  //! assertion to make it pass. Instead:
  //!   1. Capture a fresh fixture:  `agent-fleet record --out fresh.json --seconds 300`
  //!   2. Diff it against the checked-in one; the drift is the finding.
  //!   3. Record the finding in the FALSIFICATION LOG below, with a date and the
  //!      Claude Code version, then decide whether the model or the fixture moves.

  use std::collections::{BTreeMap, BTreeSet};

  use agent_fleet::record::Fixture;
  use fleet_core::{Effect, Roster, SessionState, Thresholds};

  const FIXTURE: &str = include_str!("fixtures/replay-2026-07-19.json");

  /// Every `status` value we have ever observed Claude Code write.
  ///
  /// Spec section 3 states this set is {busy, idle} and calls it a verified
  /// finding. It is not — see FALSIFICATION 2. Add to this list only alongside a
  /// dated FALSIFICATION LOG entry.
  const KNOWN_STATUSES: &[&str] = &["busy", "idle", "waiting"];

  fn thresholds() -> Thresholds {
      // The config defaults from spec section 9.
      Thresholds {
          stall_after: 180_000,
          escalate_after: 30_000,
          renotify_after: 300_000,
      }
  }

  struct Replay {
      /// session name -> state at each frame; `None` when absent from the roster.
      timeline: BTreeMap<String, Vec<Option<SessionState>>>,
      /// session name -> index of the first frame that produced a `Notify`.
      first_notify: BTreeMap<String, usize>,
      notify_total: usize,
      frames: usize,
  }

  fn replay() -> Replay {
      let fx: Fixture = serde_json::from_str(FIXTURE).expect("fixture parses");
      let th = thresholds();
      let mut roster = Roster::default();

      let names: BTreeSet<String> = fx
          .frames
          .iter()
          .flat_map(|f| f.facts.iter().map(|r| r.name.clone()))
          .collect();
      let mut timeline: BTreeMap<String, Vec<Option<SessionState>>> =
          names.iter().map(|n| (n.clone(), Vec::new())).collect();
      let mut first_notify: BTreeMap<String, usize> = BTreeMap::new();
      let mut notify_total = 0usize;

      for (i, frame) in fx.frames.iter().enumerate() {
          let facts: Vec<_> = frame.facts.iter().map(|r| r.to_facts()).collect();
          let effects = roster.tick(&facts, &th, frame.at);

          for e in &effects {
              if let Effect::Notify { name, .. } = e {
                  notify_total += 1;
                  first_notify.entry(name.clone()).or_insert(i);
              }
          }

          let rows = roster.rows(frame.at);
          for (name, states) in timeline.iter_mut() {
              states.push(rows.iter().find(|r| &r.name == name).map(|r| r.state));
          }
      }

      Replay {
          timeline,
          first_notify,
          notify_total,
          frames: fx.frames.len(),
      }
  }

  /// Renders a session's timeline as labels, with "-" for "not in the roster".
  fn track(r: &Replay, name: &str) -> Vec<&'static str> {
      r.timeline
          .get(name)
          .unwrap_or_else(|| panic!("no session named {name} in the fixture"))
          .iter()
          .map(|s| s.map(|x| x.label()).unwrap_or("-"))
          .collect()
  }

  #[test]
  fn the_fixture_has_the_shape_the_assertions_assume() {
      let r = replay();
      assert_eq!(r.frames, 8, "the assertions below are indexed against 8 frames");
      assert_eq!(r.timeline.len(), 5, "five sessions were recorded");
  }
  ```

- [ ] **Step 3: Run the harness and see it fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet --test replay
  ```

  Expected failure: `error[E0432]: unresolved import 'agent_fleet::record::Fixture'` if `pub mod record;` was missed in Task 7, otherwise the harness compiles and `the_fixture_has_the_shape_the_assertions_assume` passes. If it passes, that is the correct starting point — the falsification assertions in Step 4 are what must go red first.

- [ ] **Step 4: Add the timeline assertions and the falsification tests**

  Append to `agent-fleet/tests/replay.rs`:

  ```rust
  #[test]
  fn a_session_working_then_finishing_then_being_looked_at() {
      let r = replay();
      assert_eq!(
          track(&r, "claude-overlay-4f"),
          vec!["Busy", "Busy", "Done", "Busy", "Busy", "Done", "Done", "Idle"],
          "the happy path, plus the flap at frame 2 (FALSIFICATION 1)"
      );
  }

  #[test]
  fn falsification_1_a_busy_idle_busy_flap_raises_a_spurious_done() {
      // THE CENTRAL FALSIFICATION (spec 12 row 3).
      //
      // We assume `busy -> idle` means "the turn finished and the user is wanted".
      // The fixture shows claude-overlay-4f writing status:"idle" at frame 2
      // (t+6s) and status:"busy" again at frame 3 (t+10s) with no user input in
      // between — Claude Code goes idle between tool calls. A four-second idle
      // window is therefore indistinguishable from a finished turn, and the panel
      // flashes amber for one tick.
      //
      // The real finish is at frame 5 and lasts. So `Done` is correct eventually
      // but not immediately, and the model as specified over-fires.
      let r = replay();
      let states = track(&r, "claude-overlay-4f");

      assert_eq!(states[2], "Done", "the flap produces a Done");
      assert_eq!(states[3], "Busy", "and it self-clears one tick later");

      let dones = states.iter().filter(|s| **s == "Done").count();
      assert_eq!(
          dones, 3,
          "one spurious Done (frame 2) plus the real one held across frames 5-6. \
           If this count rises, Claude Code is flapping more and `derive` needs a \
           minimum-idle-duration before promoting to Done."
      );

      // The saving grace, and the reason this is a finding rather than a blocker:
      // the flap never survives long enough to escalate.
      assert!(
          r.first_notify.get("claude-overlay-4f").copied() == Some(6),
          "the spurious Done at frame 2 must never reach escalate_after (30s); \
           only the real Done at frame 5 escalates, at frame 6"
      );
  }

  #[test]
  fn falsification_2_claude_code_writes_a_third_status_value() {
      // Spec section 3 lists "No distinct blocked status exists -- only busy/idle
      // are written" as a VERIFIED FINDING. It is wrong.
      //
      // mrtdoku-9f (pid 7857, Claude Code 2.1.214) was observed on 2026-07-19
      // with `"status":"waiting","waitingFor":"input needed"` — a third value,
      // and precisely the Blocked signal the spec says requires hooks to detect.
      let r = replay();
      let fx: Fixture = serde_json::from_str(FIXTURE).expect("fixture parses");

      let waiting = fx.frames[0]
          .facts
          .iter()
          .find(|f| f.raw_status == "waiting")
          .expect("the fixture records a status:waiting session");
      assert_eq!(waiting.name, "mrtdoku-9f");
      assert_eq!(waiting.raw_waiting_for.as_deref(), Some("input needed"));

      // And here is what it costs us today: a session actively waiting on the
      // user reads as Done (amber, "finished") rather than Blocked (red,
      // "answer me"). Wrong colour, wrong urgency, right attention bit.
      assert_eq!(
          track(&r, "mrtdoku-9f"),
          vec!["Done"; 8],
          "status:waiting currently degrades to Idle, hence Done"
      );

      // The fix is a Phase 2 change (extend the status parse) plus a Phase 1
      // change (a DiskStatus::Waiting arm mapping to Blocked). It is deliberately
      // NOT made here: this phase records the finding, the reviewer decides.
  }

  #[test]
  fn falsification_3_blocked_survives_only_one_tick_without_a_fresh_hook() {
      // Transition rule 3 fires only when `hook_events` is non-empty. A
      // Notification hook lands once; on the next tick there are no events, so
      // the session falls through to rule 5 and reads Busy again — because a
      // blocked session still has `status:"busy"` on disk.
      //
      // Result: a permission prompt flashes red for one tick and then hides. That
      // defeats the entire purpose of installing hooks.
      //
      // THE FIX (Phase 1): `derive` must keep `Blocked` sticky until contradicted
      // by a `Stop` hook, a disk_status change, or fresh `last_activity_at`.
      //
      // IF THIS TEST FAILS because Blocked is now sticky, that is the intended
      // improvement: update the expectation below to
      //   ["-", "-", "Busy", "Blocked", "Blocked", "Done", "Failed", "Failed"]
      // and add a dated entry to the FALSIFICATION LOG. Do not weaken it.
      let r = replay();
      assert_eq!(
          track(&r, "tcg-ultimate-2a"),
          vec!["-", "-", "Busy", "Blocked", "Busy", "Done", "Failed", "Failed"],
          "frame 4 dropping back to Busy is the defect"
      );
  }

  #[test]
  fn hook_events_resolve_by_recency_not_by_type() {
      // Frame 5 delivers a Notification (t+48s) and a Stop (t+49s) in the same
      // tick, on a session whose disk_status is still Busy. Only rule 3 can
      // produce Done here, and only if it picks the chronologically last event.
      // Type-priority would leave it Blocked after it had already finished.
      let r = replay();
      assert_eq!(
          track(&r, "tcg-ultimate-2a")[5],
          "Done",
          "the later Stop must beat the earlier Notification"
      );
  }

  #[test]
  fn a_long_tool_call_produces_a_stalled_that_self_clears() {
      // fastcull-7b runs `cargo test --workspace` for 200 seconds with no
      // transcript writes. It crosses stall_after (180s) at frame 6 and recovers
      // at frame 7 when the command returns.
      //
      // This is spec 12 row 4 observed live: Stalled is a false positive on long
      // tool calls. It is amber, not red, and it self-clears — acceptable, and
      // moot once hooks are installed.
      let r = replay();
      assert_eq!(
          track(&r, "fastcull-7b"),
          vec!["Busy", "Busy", "Busy", "Busy", "Busy", "Busy", "Stalled", "Busy"]
      );
      assert!(
          !r.first_notify.contains_key("fastcull-7b"),
          "the Stalled lasted 5s, well under escalate_after -- no notification"
      );
  }

  #[test]
  fn a_session_file_disappearing_drops_the_row() {
      // theopengrid-4f is enumerated in frames 0-1 and gone from frame 2 onward:
      // the user exited that session and Claude Code removed its file.
      let r = replay();
      assert_eq!(
          track(&r, "theopengrid-4f"),
          vec!["Done", "Done", "-", "-", "-", "-", "-", "-"]
      );
      assert!(
          !r.first_notify.contains_key("theopengrid-4f"),
          "a session that left must not notify afterwards"
      );
  }

  #[test]
  fn a_dead_process_stays_failed_while_its_session_file_remains() {
      // tcg-ultimate-2a dies mid-turn at frame 6, leaving `status:"busy"` on
      // disk. Liveness governs, never the status field (spec 6). Failed persists
      // for as long as the stale file does.
      let r = replay();
      let states = track(&r, "tcg-ultimate-2a");
      assert_eq!(states[6], "Failed");
      assert_eq!(states[7], "Failed", "a crash is worth noticing even late");
  }

  #[test]
  fn a_focused_tab_acknowledges_and_demotes_done_to_idle() {
      // Frame 7 sets tab_focused on claude-overlay-4f — in Phase 4 this comes
      // from focused_pid(); here it is recorded directly.
      let r = replay();
      let states = track(&r, "claude-overlay-4f");
      assert_eq!(states[6], "Done", "unacknowledged");
      assert_eq!(states[7], "Idle", "acknowledged by looking at it");
  }

  #[test]
  fn escalation_fires_once_per_attention_generation() {
      let r = replay();
      let firsts: Vec<(&str, usize)> = r
          .first_notify
          .iter()
          .map(|(k, v)| (k.as_str(), *v))
          .collect();

      assert_eq!(
          firsts,
          vec![("claude-overlay-4f", 6), ("mrtdoku-9f", 4)],
          "only the two sessions whose attention state outlived escalate_after"
      );
      assert_eq!(
          r.notify_total, 2,
          "no re-notification: renotify_after is 300s and the fixture spans 205s"
      );
  }

  #[test]
  fn every_raw_status_in_the_fixture_is_one_we_know_about() {
      // THE DRIFT CANARY. Re-record this fixture against each new Claude Code
      // release; a new status value fails here loudly instead of being silently
      // coerced to Idle by the tolerant parser.
      let fx: Fixture = serde_json::from_str(FIXTURE).expect("fixture parses");
      let seen: BTreeSet<&str> = fx
          .frames
          .iter()
          .flat_map(|f| f.facts.iter().map(|r| r.raw_status.as_str()))
          .collect();

      for s in &seen {
          assert!(
              KNOWN_STATUSES.contains(s),
              "Claude Code wrote an unknown session status {s:?}. This is a \
               MODEL FALSIFICATION, not a test bug. Add a dated FALSIFICATION LOG \
               entry, decide how it maps to DiskStatus, then add it to \
               KNOWN_STATUSES. Seen in this fixture: {seen:?}"
          );
      }
      assert!(
          seen.contains("waiting"),
          "the checked-in fixture must keep documenting FALSIFICATION 2"
      );
  }

  // ---------------------------------------------------------------------------
  // FALSIFICATION LOG
  //
  // Append one entry per discovery. Never delete an entry.
  //
  // 2026-07-19  Claude Code 2.1.207 / 2.1.214 / 2.1.215
  //   1. busy -> idle -> busy flapping. Sessions write status:"idle" between tool
  //      calls, so a 4s gap is indistinguishable from a finished turn. Produces a
  //      spurious Done that self-clears. Never escalates (well under 30s), so it
  //      is cosmetic today. Fix if it worsens: minimum idle duration in `derive`.
  //   2. status:"waiting" exists, with a companion "waitingFor" string
  //      ("input needed"). Spec section 3's "only busy/idle are written" is FALSE
  //      as of 2.1.214. This is the Blocked signal the spec claims needs hooks.
  //      Today it degrades to Idle -> Done: right attention bit, wrong severity.
  //      Fix: DiskStatus::Waiting (Phase 1) + parse arm (Phase 2) -> Blocked.
  //   3. Blocked survives exactly one tick. Rule 3 only fires on a non-empty
  //      hook_events, and a blocked session still reads status:"busy" on disk, so
  //      the next tick falls through to rule 5. Fix: make Blocked sticky in
  //      `derive` until a Stop hook, a disk_status change, or fresh activity.
  // ---------------------------------------------------------------------------
  ```

- [ ] **Step 5: Run the replay test and confirm the timeline**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet --test replay -- --nocapture
  ```

  Expected: **11 passed**, assuming Phase 1 implemented the transition rules exactly as spec §5 states them.

  If `falsification_3_blocked_survives_only_one_tick_without_a_fresh_hook` fails with `left: "Blocked", right: "Busy"` at index 4, Phase 1 made Blocked sticky. That is the better behaviour — update the expectation as the comment instructs and add a dated FALSIFICATION LOG entry saying so. **Any other failure means a real disagreement between Phase 1 and spec §5; stop and reconcile them rather than editing the fixture.**

- [ ] **Step 6: Run the full workspace green and commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test --workspace && cargo clippy --workspace -- -D warnings
  ```

  Expected: everything passes, clippy clean.

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add agent-fleet/tests && git commit -m "Add the replay test: assert the state timeline against recorded real sessions

Records three model falsifications found during capture on 2026-07-19:
busy/idle flapping, an undocumented status:waiting value, and Blocked
surviving only a single tick."
  ```

---

### Task 9: MANUAL VERIFICATION against the user's real sessions

**Files:** none — this task changes nothing, it confirms the phase.

**Interfaces:**

```
Consumes:  the built `agent-fleet` binary and the user's live ~/.claude
Produces:  confidence that the headless tracker matches reality
```

A replay fixture can only prove we behave consistently against what we recorded. This task is the only thing that proves we recorded the right thing.

- [ ] **Step 1: Confirm what is actually running before starting**

  ```bash
  ls ~/.claude/sessions/ && grep -o '"name":"[^"]*"\|"status":"[^"]*"\|"cwd":"[^"]*"' ~/.claude/sessions/*.json
  ```

  This is the ground truth to compare against. On the development machine at the time of writing this plan the live sessions were:

  | file | pid | name | cwd | status |
  |---|---|---|---|---|
  | `131419.json` | 131419 | `claude-overlay-4f` | `/home/fxxx/projects/claude-overlay` | `busy` |
  | `14188.json` | 14188 | `theopengrid-4f` | `/home/fxxx/projects/theopengrid` | `idle` |
  | `3994.json` | 3994 | `fastcull-7b` | `/home/fxxx/projects/fastcull` | `busy` |
  | `7857.json` | 7857 | `mrtdoku-9f` | `/home/fxxx/projects/mrtdoku` | `waiting` |

  Your set will differ. Write down the names, pids and statuses you actually see — the next step is checked against *those*.

- [ ] **Step 2: Run the watcher and check the opening roster**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo run --release -p agent-fleet -- watch
  ```

  Within one second of startup you should see the header, then exactly one `+` line per session listed in Step 1 — real project-derived names like `claude-overlay-4f` and `fastcull-7b`, the real pids, and a plausible current step (`Exploring project context`, `Bash: cargo test …`, or the last tool call).

  Check each line against Step 1's table:

  - a session showing `busy` on disk must print `Busy`
  - a session showing `idle` on disk must print `Done` (unacknowledged), **not** `Idle`
  - **a session showing `waiting` on disk will print `Done`** — this is FALSIFICATION 2 live. If you have such a session, confirm it prints `Done` and note it. It should ideally be `Blocked`.
  - the count of `+` lines must equal the number of files in `~/.claude/sessions/`

  If a name, pid or cwd is wrong, the bug is in Phase 2's `discover`. If the *state* is wrong, the bug is in Phase 1's `derive`.

- [ ] **Step 3: Watch a real session finish**

  Leave `watch` running in one terminal. In another, go to one of your busy sessions and let it complete a turn. Within about a second of Claude stopping you should see:

  ```
  18:31:04  ~  fastcull-7b          pid 3994    Busy -> Done     Wrote src/cull.rs
  ```

  Then, after 30 seconds of leaving it alone:

  ```
  18:31:34  !  fastcull-7b          Done     Wrote src/cull.rs
  ```

  Those two lines together are the phase deliverable: a real transition detected from the filesystem, and a real escalation fired from a time-based timer with no filesystem event to trigger it.

- [ ] **Step 4: Watch for the flap (FALSIFICATION 1) and confirm the timeout tick**

  Keep watching a busy session for a minute or two. Look for `Busy -> Done` immediately followed by `Done -> Busy` a few seconds later, with no input from you. Every occurrence is FALSIFICATION 1 in the wild. Count them over a couple of minutes and note the number — if a spurious `Done` ever survives past 30 seconds and produces a `!` line, the model needs the minimum-idle-duration fix and that must be raised before Phase 6 renders any of this.

  Separately, confirm the loop wakes without filesystem events: with **every** session idle and nothing writing to `~/.claude`, a `Stalled` or a `!` escalation line must still eventually appear on schedule. If nothing ever fires when the disk is quiet, `TICK_TIMEOUT` is not being honoured.

- [ ] **Step 5: Watch a session exit**

  Quit one of your Claude Code sessions with `/exit`. Within a second:

  ```
  18:33:12  -  60917bcb-c801-4b49-989c-5fa53bae52a4  was Done
  ```

  The row must disappear and never come back. If it lingers, the roster's retain is not dropping sessions that stopped being enumerated.

- [ ] **Step 6: Capture a fresh fixture and record the result**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo run --release -p agent-fleet -- record --out /tmp/af-fresh.json --seconds 300
  ```

  Work normally for those five minutes across at least two sessions. Then compare the status values it saw against the ones the replay test knows about:

  ```bash
  grep -o '"raw_status":"[^"]*"' /tmp/af-fresh.json | sort -u
  ```

  Expected: only `busy`, `idle` and `waiting`. **Anything else is a new falsification** — add it to the FALSIFICATION LOG in `agent-fleet/tests/replay.rs`, add it to `KNOWN_STATUSES`, and decide how it should map before continuing to Phase 4.

  If the fresh recording shows behaviour the checked-in fixture does not cover, trim it and replace `agent-fleet/tests/fixtures/replay-2026-07-19.json` with a fixture named for today's date, updating the `include_str!` path.

- [ ] **Step 7: Final green check and phase commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test --workspace && cargo clippy --workspace -- -D warnings && cargo build --release
  ```

  Expected: all tests pass, clippy clean, release binary builds.

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add -A && git commit -m "Phase 3 complete: agent-fleet watch tracks real sessions end to end

Manual verification against live sessions confirms discovery, transitions,
time-based escalation and session exit. Falsifications 1-3 observed in the
wild and logged in tests/replay.rs."
  ```

---

## Phase 3 exit criteria

- [ ] `cargo test --workspace` passes, including the 11 replay assertions
- [ ] `cargo clippy --workspace -- -D warnings` is clean
- [ ] `agent-fleet watch` lists the user's real sessions with correct names, pids and states
- [ ] A real `Busy -> Done` transition prints within ~1s of a session finishing
- [ ] A `!` escalation line fires ~30s later with no filesystem activity in between
- [ ] A session exiting removes its row
- [ ] `agent-fleet record` produces a fixture whose `raw_status` values are all in `KNOWN_STATUSES`
- [ ] The FALSIFICATION LOG in `agent-fleet/tests/replay.rs` reflects what was actually observed

## Handoff to Phase 4

`agent-fleet/src/focus.rs` contains a single stub, `focused_pid() -> Option<u32>`, returning `None`. Phase 4 replaces that body with the X11 `_NET_ACTIVE_WINDOW` -> `_NET_WM_PID` lookup and adds the `Focuser` chain alongside it. Nothing else changes: `App::is_tab_focused` already resolves a focused terminal pid to a session through the `/proc` ancestor chain, and `Roster` already turns `Facts.tab_focused` into an acknowledgment. The moment `focused_pid()` returns a real value, focus-acknowledgment starts working.
