# agent-fleet Phase 3 — Watcher, Roster, and the Headless Loop

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:subagent-driven-development` (recommended) or `superpowers:executing-plans`. Steps use `- [ ]`. Canonical types in [README.md](README.md). **Depends on Phases 1-2.**

**Goal:** Ship `agent-fleet watch` — a headless binary that tracks the user's real Claude Code sessions and prints every state transition to stdout, verifiable against reality before a single pixel renders. **This is the first end-to-end milestone.**

**Architecture:** `Roster` folds Phase 1's pure `derive()` + `escalate()` over a `HashMap<SessionId, Tracked>` inside `fleet-core`. Everything else lives in `agent-fleet`: a debounced `notify` watcher over the **three** inputs — `sessions/`, `tasks/` and `projects/`, all of them under `~/.claude` — and an `App::tick()` seam that assembles `Vec<Facts>` from Phase 2's readers and hands them to the roster. There is no fourth input and no state directory of our own: hooks were cut, so `agent-fleet` reads `~/.claude`, writes nothing to it, and owns only `~/.config/agent-fleet/`. Phase 6's UI calls exactly that seam.

**Tech Stack:** Rust 2024, `notify` 8 (inotify), `serde`/`serde_json`, `anyhow`. The CLI is hand-rolled — no `clap`. No clock inside `fleet-core` — `now: Millis` is always a parameter.

---

## Module-path note (read once, applies to every task)

Phases 1 and 2 are written in parallel with this one. The **names and signatures** in [README.md](README.md) are canonical and fixed; the **module layout** is not. Every `use` statement below assumes the flattest plausible layout:

- `fleet_core::{derive, escalate, Facts, Tracked, Thresholds, Effect, Row, …}` at the crate root. If Phase 1 placed them under `crate::state` / `crate::alert`, adjust the `use` path — do not rename anything.
- `agent_fleet::discovery::{discover, SessionMeta}`, `agent_fleet::activity::ActivityReader`, `agent_fleet::proc::{ProcessTree, ProcFs, FakeTree}` — Phase 2 defines these in `agent-fleet/src/proc.rs`.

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

`tick` carries one piece of state beyond the map itself: whether it has ever run. On the **first** tick every session is seeded acknowledged (`acked_gen = attention_gen`) — spec §5 "Cold start" — so a backlog of long-finished sessions does not paint a wall of amber at launch. This cannot live in `derive`, which sees one session at a time and has no idea whether the roster is starting up.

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
  ```

- [ ] **Step 4: Run the test and see it pass**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p fleet-core roster
  ```

  Expected: `test result: ok. 5 passed; 0 failed`.

- [ ] **Step 5: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add fleet-core/src/roster.rs fleet-core/src/lib.rs && git commit -m "Add Roster: stateful fold of derive/escalate, with cold-start ack seeding"
  ```

---

### Task 2: `Roster` lifecycle — appearing, disappearing, acknowledging

**Files:** `fleet-core/src/roster.rs`

**Interfaces:**

```
Consumes:  Roster::{tick, acknowledge, rows, attention_count}  (Task 1)
Produces:  no new API — behavioural coverage of the five lifecycle paths:
           appear / vanish-by-flag / vanish-by-absence / ack-by-click / ack-by-focus
```

Every test here that needs a live alert raises it on the **second** tick or later. The first tick seeds every session acknowledged (Task 1, spec §5 "Cold start"), so a test that asserts `show_alert` off a first tick asserts nothing at all.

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
      let mut f = facts("a", "alpha", DiskStatus::Busy, 1_000);

      // The first tick seeds every session acknowledged (cold start), so the
      // alert under test has to be raised on a LATER tick — otherwise this
      // asserts nothing.
      r.tick(std::slice::from_ref(&f), &th(), 1_000);

      f.disk_status = DiskStatus::Idle;
      r.tick(std::slice::from_ref(&f), &th(), 2_000);

      assert_eq!(r.rows(2_000)[0].state, SessionState::Done);
      assert_eq!(r.attention_count(), 1);
      assert!(r.rows(2_000)[0].show_alert);

      r.acknowledge(&SessionId("a".to_string()));

      assert_eq!(r.attention_count(), 0);
      assert!(!r.rows(2_000)[0].show_alert);
      assert_eq!(
          r.rows(2_000)[0].state,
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
      let mut f = facts("a", "alpha", DiskStatus::Busy, 1_000);

      // Start Busy so the cold-start seeding on tick one is not what silences
      // this — the focused tab has to be the thing that does the work.
      r.tick(std::slice::from_ref(&f), &th(), 1_000);

      f.disk_status = DiskStatus::Idle;
      r.tick(std::slice::from_ref(&f), &th(), 2_000);
      assert_eq!(r.rows(2_000)[0].state, SessionState::Done);
      assert!(
          r.rows(2_000)[0].show_alert,
          "a finish observed while watching genuinely alerts"
      );

      // Phase 4 sets this from focused_pid(); Phase 3 sets it by hand.
      f.tab_focused = true;
      r.tick(std::slice::from_ref(&f), &th(), 3_000);

      assert_eq!(
          r.rows(3_000)[0].state,
          SessionState::Idle,
          "rule 7: Idle + acknowledged -> Idle, on the same tick the tab is focused"
      );
      assert_eq!(r.attention_count(), 0);
  }

  #[test]
  fn a_focused_tab_suppresses_the_escalation_effect() {
      let mut r = Roster::default();
      let mut f = facts("a", "alpha", DiskStatus::Busy, 1_000);
      r.tick(std::slice::from_ref(&f), &th(), 1_000);

      // It finishes while you are looking straight at it.
      f.disk_status = DiskStatus::Idle;
      f.tab_focused = true;
      let effects = r.tick(std::slice::from_ref(&f), &th(), 2_000);
      // Far past both rungs of the ladder.
      let effects_later = r.tick(std::slice::from_ref(&f), &th(), 400_000);

      assert!(effects.is_empty());
      assert!(
          effects_later.is_empty(),
          "a tab you are looking at must never raise a desktop notification"
      );
  }

  #[test]
  fn rows_are_sorted_alerting_first_then_alphabetically() {
      let mut r = Roster::default();
      let mut zulu = facts("z", "zulu", DiskStatus::Busy, 1_000);
      let alpha = facts("a", "alpha", DiskStatus::Busy, 1_000); // Busy -> quiet
      let bravo = facts("b", "bravo", DiskStatus::Busy, 1_000); // Busy -> quiet
      r.tick(
          &[alpha.clone(), bravo.clone(), zulu.clone()],
          &th(),
          1_000,
      );

      // zulu finishes on a later tick, so the cold-start seeding does not silence
      // it: it alerts, and an alerting row sorts above the quiet ones.
      zulu.disk_status = DiskStatus::Idle;
      r.tick(&[alpha, bravo, zulu], &th(), 2_000);

      let names: Vec<String> = r.rows(2_000).into_iter().map(|x| x.name).collect();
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
  `assertion \`left == right\` failed: left: Done, right: Idle` **if** the pre-ack block was omitted or misordered. The other tests should already pass against the Task 1 implementation — that is fine and expected; they are lifecycle regression cover. If **all eight new ones** pass immediately, verify by temporarily deleting the `if f.tab_focused` pre-ack block, re-running to confirm the focus test goes red, then restoring it.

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

### Task 3: ~~`HookEventLog::drain()` — tailing `events.jsonl`~~ — ✂ CUT, DO NOT BUILD

**Hooks were cut from v1** — see spec §2 "Why hooks were cut". It built `HookEventLog::drain()` to tail `~/.local/state/agent-fleet/events.jsonl`. Nothing writes that file any more, and `Facts` has no `hook_events` field to fill.

Numbering is left intact so cross-references in neighbouring tasks still resolve.
Skip to Task 4.

---

### Task 4: `Watcher` — debounced inotify over the three sources

**Files:** `agent-fleet/Cargo.toml`, `agent-fleet/src/watch.rs`, `agent-fleet/src/lib.rs`

**Interfaces:**

```
Consumes:  notify::{recommended_watcher, RecommendedWatcher, RecursiveMode, Watcher as _}
Produces:  agent_fleet::watch::Watcher
           Watcher::new(claude_dir: &Path) -> anyhow::Result<Self>
           Watcher::wait(&self, timeout: std::time::Duration) -> bool
           agent_fleet::watch::DEBOUNCE: Duration   // 150ms
```

`agent-fleet` has no state directory of its own: nothing is ever written under `~/.claude`, and the only path the process owns is `~/.config/agent-fleet/`. So the watcher takes exactly one path, watches exactly three sources beneath it — `sessions/`, `tasks/`, `projects/` — and creates nothing.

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
  ```

- [ ] **Step 3: Run the tests and see them fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet watch
  ```

  Expected failure: `error[E0433]: failed to resolve: use of undeclared type 'Watcher'`, and the same error for `Duration` — the module has tests but no implementation.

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
  ```

  Add to `agent-fleet/src/lib.rs`:

  ```rust
  pub mod watch;
  ```

- [ ] **Step 5: Run the tests and see them pass**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet watch -- --test-threads=1
  ```

  Expected: `test result: ok. 6 passed; 0 failed`. `--test-threads=1` keeps the timing-sensitive coalescing test off a loaded scheduler. If `a_burst_of_writes_coalesces_into_a_single_wakeup` is flaky on a busy machine, that is a real signal that DEBOUNCE is too short for this host — raise it to 250ms rather than weakening the assertion.

- [ ] **Step 6: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add agent-fleet/Cargo.toml agent-fleet/src/watch.rs agent-fleet/src/lib.rs Cargo.lock && git commit -m "Add Watcher: debounced inotify over sessions, tasks and projects"
  ```

---

### Task 5: `focus::focused_pid()` stub and `App::tick()` — the seam

**Files:** `agent-fleet/src/focus.rs`, `agent-fleet/src/app.rs`, `agent-fleet/src/lib.rs`

**Interfaces:**

```
Consumes:  agent_fleet::discovery::{discover, SessionMeta}       (Phase 2)
           agent_fleet::activity::ActivityReader                 (Phase 2)
           agent_fleet::proc::{ProcessTree, ProcFs, FakeTree}    (Phase 2)
           fleet_core::{Roster, Facts, Effect, Thresholds}       (Task 1)

Produces:  agent_fleet::focus::focused_pid() -> Option<u32>      // stub, Phase 4 fills it in
           agent_fleet::app::App
           App::new(claude_dir: PathBuf, th: Thresholds) -> Self
           App::with_parts(claude_dir: PathBuf, th: Thresholds,
                           tree: Box<dyn ProcessTree>) -> Self
           App::assemble(&mut self, focused: Option<u32>) -> Vec<Facts>
           App::tick(&mut self, now: Millis) -> Vec<Effect>
           App::roster: Roster    (pub field — Phase 6 reads rows() from it)
```

`assemble` has exactly two inputs — the filesystem and the focused pid — and carries nothing between calls but `ActivityReader`'s byte offsets. There is no second stream to drain and no arrival-order to reconcile, so every field of `Facts` is a pure function of what `~/.claude` says right now. `waiting_for` is the one new thread to pull through: `discover` parses `waitingFor` into `SessionMeta`, `assemble` copies it into `Facts`, and rule 3 turns the pair (`disk_status == Waiting`, `waiting_for`) into a `Blocked` row with a ready-made step string.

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
      use fleet_core::{DiskStatus, SessionId, SessionState};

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
          fixture_session(root, pid, sid, status, None)
      }

      /// As `fixture_claude`, plus the `waitingFor` reason Claude Code writes
      /// beside `"status":"waiting"`. Emitted as a raw JSON field rather than
      /// through a struct so the reader sees exactly what the real writer emits.
      fn fixture_session(
          root: &PathBuf,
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
  ```

  > `FakeTree` is Phase 2's test double, in `agent-fleet/src/proc.rs`. It is a **builder**: `FakeTree::new().alive(pid, proc_start).parent(child, parent, comm)`. Chain `.parent(..)` once per ancestor link, nearest first.

- [ ] **Step 3: Run the tests and see them fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet app
  ```

  Expected failure: `error[E0433]: failed to resolve: use of undeclared type 'App'` (plus `cannot find type 'PathBuf' in this scope` and `cannot find type 'Thresholds' in this scope` from the test helpers) — the module has tests but no implementation.

- [ ] **Step 4: Implement `App`**

  Prepend to `agent-fleet/src/app.rs`, above the test module:

  ```rust
  use std::path::PathBuf;

  use fleet_core::{Effect, Facts, Millis, Roster, Thresholds};

  use crate::activity::ActivityReader;
  use crate::discovery::discover;
  use crate::proc::{FakeTree, ProcFs, ProcessTree};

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

  Expected: the 5 `app` tests, the 1 `focus` test and the 6 `watch` tests all pass; clippy clean.

- [ ] **Step 6: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add agent-fleet/src/app.rs agent-fleet/src/focus.rs agent-fleet/src/lib.rs && git commit -m "Add App::tick seam assembling Facts from discovery, activity and focus"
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

`Watcher::new` takes **one** argument. There is no state directory and no `state_dir()` helper: hooks were cut, `~/.claude` is the only thing this process reads, and `~/.config/agent-fleet/` — owned by `Config` — is the only thing it writes.

Expect a `~ … Done -> Idle` line about a second after launch for every session that was already finished when you started. That is the cold-start seeding in Task 1 doing its job, not a bug: the first tick reports the honest `Done` with the alert seeded off, and the next tick settles it to `Idle` under rule 7.

- [ ] **Step 1: Confirm no new dependency is needed**

  The CLI is hand-rolled, not `clap`. Four subcommands and one global flag do not
  justify a derive-macro dependency, and the README's canonical Tech Stack does not
  list one. More importantly the flag Phase 5 adds, `--no-notify`, is **global**
  rather than per-subcommand, and Phase 6 adds `panel --demo`; both extend the enum
  and the parser defined here, so this is the shape every later phase builds on.

  ```bash
  cd /home/fxxx/projects/agent-fleet && grep -c clap Cargo.toml agent-fleet/Cargo.toml
  ```

  Expected: `0` for both. If `clap` is present, remove it — nothing in this plan uses it.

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

  /// The subcommands. Later phases extend this enum in place: Phase 4 adds
  /// `Focus { pid }`, Phase 5 adds `Record { .. }`, Phase 6 adds `Panel { demo }`
  /// and makes it the default. Keep the names -- they are user-facing.
  #[derive(Debug, PartialEq, Eq)]
  pub enum Command {
      /// Print every session state transition to stdout. Ctrl-C to stop.
      Watch,
      Help,
  }

  /// A parsed command line: the global flags, plus the subcommand.
  ///
  /// Global flags are split out here rather than repeated per subcommand because
  /// Phase 5's `--no-notify` must work in either position.
  #[derive(Debug, PartialEq, Eq)]
  pub struct Invocation {
      pub cmd: Command,
  }

  pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Invocation, String> {
      let rest: Vec<String> = args.into_iter().collect();
      let cmd = match rest.first().map(String::as_str) {
          None | Some("watch") => Command::Watch,
          Some("-h") | Some("--help") | Some("help") => Command::Help,
          Some(other) => return Err(format!("unknown subcommand: {other}")),
      };
      Ok(Invocation { cmd })
  }

  const USAGE: &str = "\
agent-fleet -- track live Claude Code sessions

USAGE:
    agent-fleet [SUBCOMMAND]

SUBCOMMANDS:
    watch    Print every session state transition to stdout (default)
    help     Show this message
";

  fn main() -> anyhow::Result<()> {
      match parse_args(std::env::args().skip(1)) {
          Ok(Invocation { cmd: Command::Watch }) => watch(),
          Ok(Invocation { cmd: Command::Help }) => {
              print!("{USAGE}");
              Ok(())
          }
          Err(msg) => {
              eprintln!("agent-fleet: {msg}\n\n{USAGE}");
              std::process::exit(2);
          }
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

  fn watch() -> anyhow::Result<()> {
      let cfg = Config::load();
      let claude = claude_dir();

      println!("agent-fleet watch  --  {}  (times are UTC)", claude.display());
      println!("  +  appeared      ~  transitioned      -  disappeared      !  alert escalated");

      // One path in, and nothing created. `~/.claude` is the only input there is:
      // hooks were cut, so there is no second stream and no state directory of
      // our own to point anything at.
      let watcher = Watcher::new(&claude)?;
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
Consumes:  fleet_core::{Facts, DiskStatus, SessionId, Millis}
           agent_fleet::app::App::assemble
Produces:  agent_fleet::record::{Fixture, Frame, RecordedFacts, Recorder}
           RecordedFacts::to_facts(&self) -> Facts
           RecordedFacts::from_facts(f: &Facts, raw_status: String,
                                     raw_waiting_for: Option<String>) -> Self
           Recorder::new(claude_dir: PathBuf, note: String) -> Self
           Recorder::observe(&mut self, at: Millis, facts: &[Facts]) -> bool
           Recorder::frame_count(&self) -> usize
           Recorder::save(&self, out: &Path) -> anyhow::Result<()>
           binary subcommand `record --out <file> --seconds <n>`
```

The recorder captures **session-file state only** — `~/.claude/sessions/<pid>.json` plus the liveness check, resolved into `Facts` by `App::assemble`. That is the whole of v1's input; there is no second source to record.

Two design points that matter:

1. **A frame carries every session seen at that instant**, not one session. A flat `Vec<(Millis, Facts)>` cannot express *"this session is no longer there"*, and session disappearance is one of the behaviours under test (rule 1).
2. **`RecordedFacts` carries `raw_status` and `raw_waiting_for` verbatim, alongside the parsed `DiskStatus`.** `SessionMeta.status` has already been coerced into `DiskStatus`, so an unrecognised value on disk would vanish without trace — and that is exactly what the replay test hunts. This is not hypothetical: `waiting` was found this way, and finding it deleted a whole subsystem from the design (spec §3 "Correction"). The recorder therefore re-reads `status` and `waitingFor` out of the session file as plain strings and stores them next to the parsed values. Those two strings are the drift canary's only input.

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
  ```

- [ ] **Step 2: Run the tests and see them fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet record
  ```

  Expected failure: the crate does not compile, so no test results are printed at all — `error[E0433]: failed to resolve: use of undeclared type 'RecordedFacts'`, the same for `Fixture`, `Frame` and `Recorder`, and `cannot find type 'PathBuf' in this scope` (the test module gets it through `use super::*`, and there is no `super` content yet).

- [ ] **Step 3: Implement the fixture types and the recorder**

  Prepend to `agent-fleet/src/record.rs`, above the test module:

  ```rust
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

      // One path in and nothing created: `record` is exactly as read-only as
      // `watch` is. There is no state directory to point it at.
      let watcher = Watcher::new(&claude)?;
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
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet record
  ```

  Expected: `test result: ok. 9 passed; 0 failed` from the lib target. The `--bin agent-fleet` target prints a second result line with `0 passed` — nothing there matches the filter.

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet && cargo clippy --workspace -- -D warnings
  ```

  Expected: every `record`, `app`, `focus`, `watch` and binary test passes; clippy clean.

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo run -p agent-fleet -- record --out /tmp/af-smoke.json --seconds 8 && head -c 400 /tmp/af-smoke.json
  ```

  Expected: at least one `frame` line printed, then a JSON file whose first frame holds one `RecordedFacts` per live session, each with a `raw_status` field carrying the literal string from the session file rather than the parsed label.

  ```bash
  cd /home/fxxx/projects/agent-fleet && grep -o '"raw_status":"[^"]*"' /tmp/af-smoke.json | sort -u
  ```

  Expected: some subset of `busy`, `idle`, `shell` and `waiting` — `waiting` only if one of your sessions is holding a prompt open, `shell` only if one of them is dropped to a shell via `!`. **Anything outside those four is a finding before Task 8 has even been written**; note it, because it is the first thing the drift canary there will refuse to accept.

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

This is **the highest-value test in the plan** (spec §11, spec §12 row 1). It replays a recorded sequence of real session-file states through `Roster` and asserts the resulting state timeline. Its purpose is not to confirm our logic — the Phase 1 unit tests do that — but to **falsify our model**: above all the assumption that `busy → idle` means *"finished"*, and the assumption about which values `status` can even take.

The second one is not theoretical. The spec shipped `status ∈ {busy, idle}` as a *verified finding*, designed an entire hook subsystem around the blocked-detection gap that implied, and was wrong (spec §3 "Correction", §12). This test is where the next error of that shape gets caught.

Re-running it against a future Claude Code version is the regression check when the format drifts.

The checked-in fixture below was hand-trimmed from a live recording on **2026-07-19**, against Claude Code **2.1.207 / 2.1.214 / 2.1.215** running concurrently. The session ids, pids, names and cwds are the real ones observed on the development machine. It carries **six sessions across eight frames spanning 205 seconds**, exercises all six `SessionState` values and all four `DiskStatus` values, and encodes one still-open finding plus the two that are now resolved.

Only the **first** escalation rung fires in this window: the longest unacknowledged episode reaches 150s against a `renotify_after` of 300s, so nothing re-notifies. That is asserted rather than assumed — see `escalation_fires_once_per_attention_generation`.

- [ ] **Step 1: Check in the fixture**

  Create `agent-fleet/tests/fixtures/replay-2026-07-19.json` with exactly this content:

  ```json
  {
    "recorded_at": 1784457000000,
    "claude_version_seen": "2.1.207 / 2.1.214 / 2.1.215",
    "note": "Hand-trimmed from a live agent-fleet record run on 2026-07-19. Six real sessions, eight frames, 205s. Covers the busy->idle->busy flap (finding 1, still open), status:waiting mapping to a Blocked that stays Blocked across ticks (rule 3), status:shell mapping to Idle and never to Done (rule 4), liveness beating rule 3, a stall that self-clears, a session file disappearing, cold-start ack seeding, and focus acknowledgment. Refresh with: agent-fleet record --out fixture.json --seconds 300",
    "frames": [
      { "at": 1784457000000, "facts": [
        {"pid":131419,"session_id":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","name":"claude-overlay-4f","disk_status":"Busy","raw_status":"busy","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457000000,"step":"Exploring project context","tab_focused":false},
        {"pid":3994,"session_id":"06430595-0033-4d5f-b5b4-2fa8bac776d8","cwd":"/home/fxxx/projects/fastcull","name":"fastcull-7b","disk_status":"Busy","raw_status":"busy","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457000000,"step":"Bash: cargo test --workspace","tab_focused":false},
        {"pid":7857,"session_id":"0aaff2e7-df0e-450a-823c-a66903e5e37a","cwd":"/home/fxxx/projects/mrtdoku","name":"mrtdoku-9f","disk_status":"Waiting","raw_status":"waiting","waiting_for":"input needed","raw_waiting_for":"input needed","status_updated_at":1784456206468,"session_file_present":true,"process_live":true,"last_activity_at":1784456206468,"step":"input needed","tab_focused":false},
        {"pid":14188,"session_id":"60917bcb-c801-4b49-989c-5fa53bae52a4","cwd":"/home/fxxx/projects/theopengrid","name":"theopengrid-4f","disk_status":"Idle","raw_status":"idle","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784452731075,"session_file_present":true,"process_live":true,"last_activity_at":1784452731075,"step":"Wrote server/src/main.rs","tab_focused":false},
        {"pid":52301,"session_id":"9c1f0a72-5d84-4e19-b0a6-1c7e2d3f4a5b","cwd":"/home/fxxx/projects/dotfiles","name":"dotfiles-3c","disk_status":"Busy","raw_status":"busy","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457000000,"step":"Bash: stow -R zsh","tab_focused":false}
      ]},
      { "at": 1784457002000, "facts": [
        {"pid":131419,"session_id":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","name":"claude-overlay-4f","disk_status":"Busy","raw_status":"busy","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457002000,"step":"Edit: fleet-core/src/roster.rs","tab_focused":false},
        {"pid":3994,"session_id":"06430595-0033-4d5f-b5b4-2fa8bac776d8","cwd":"/home/fxxx/projects/fastcull","name":"fastcull-7b","disk_status":"Busy","raw_status":"busy","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457000000,"step":"Bash: cargo test --workspace","tab_focused":false},
        {"pid":7857,"session_id":"0aaff2e7-df0e-450a-823c-a66903e5e37a","cwd":"/home/fxxx/projects/mrtdoku","name":"mrtdoku-9f","disk_status":"Waiting","raw_status":"waiting","waiting_for":"input needed","raw_waiting_for":"input needed","status_updated_at":1784456206468,"session_file_present":true,"process_live":true,"last_activity_at":1784456206468,"step":"input needed","tab_focused":false},
        {"pid":14188,"session_id":"60917bcb-c801-4b49-989c-5fa53bae52a4","cwd":"/home/fxxx/projects/theopengrid","name":"theopengrid-4f","disk_status":"Idle","raw_status":"idle","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784452731075,"session_file_present":true,"process_live":true,"last_activity_at":1784452731075,"step":"Wrote server/src/main.rs","tab_focused":false},
        {"pid":52301,"session_id":"9c1f0a72-5d84-4e19-b0a6-1c7e2d3f4a5b","cwd":"/home/fxxx/projects/dotfiles","name":"dotfiles-3c","disk_status":"Busy","raw_status":"busy","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457002000,"step":"Bash: stow -R zsh","tab_focused":false}
      ]},
      { "at": 1784457006000, "facts": [
        {"pid":131419,"session_id":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","name":"claude-overlay-4f","disk_status":"Idle","raw_status":"idle","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457006000,"session_file_present":true,"process_live":true,"last_activity_at":1784457006000,"step":"Wrote fleet-core/src/roster.rs","tab_focused":false},
        {"pid":3994,"session_id":"06430595-0033-4d5f-b5b4-2fa8bac776d8","cwd":"/home/fxxx/projects/fastcull","name":"fastcull-7b","disk_status":"Busy","raw_status":"busy","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457000000,"step":"Bash: cargo test --workspace","tab_focused":false},
        {"pid":7857,"session_id":"0aaff2e7-df0e-450a-823c-a66903e5e37a","cwd":"/home/fxxx/projects/mrtdoku","name":"mrtdoku-9f","disk_status":"Waiting","raw_status":"waiting","waiting_for":"input needed","raw_waiting_for":"input needed","status_updated_at":1784456206468,"session_file_present":true,"process_live":true,"last_activity_at":1784456206468,"step":"input needed","tab_focused":false},
        {"pid":40021,"session_id":"0b202dac-53b3-44ee-92a9-b269bc413d58","cwd":"/home/fxxx/projects/tcg-ultimate","name":"tcg-ultimate-2a","disk_status":"Busy","raw_status":"busy","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457006000,"session_file_present":true,"process_live":true,"last_activity_at":1784457006000,"step":"Read: src/deck.rs","tab_focused":false},
        {"pid":52301,"session_id":"9c1f0a72-5d84-4e19-b0a6-1c7e2d3f4a5b","cwd":"/home/fxxx/projects/dotfiles","name":"dotfiles-3c","disk_status":"Shell","raw_status":"shell","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457006000,"session_file_present":true,"process_live":true,"last_activity_at":1784457006000,"step":"shell","tab_focused":false}
      ]},
      { "at": 1784457010000, "facts": [
        {"pid":131419,"session_id":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","name":"claude-overlay-4f","disk_status":"Busy","raw_status":"busy","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457010000,"session_file_present":true,"process_live":true,"last_activity_at":1784457010000,"step":"Bash: cargo test -p fleet-core","tab_focused":false},
        {"pid":3994,"session_id":"06430595-0033-4d5f-b5b4-2fa8bac776d8","cwd":"/home/fxxx/projects/fastcull","name":"fastcull-7b","disk_status":"Busy","raw_status":"busy","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457000000,"step":"Bash: cargo test --workspace","tab_focused":false},
        {"pid":7857,"session_id":"0aaff2e7-df0e-450a-823c-a66903e5e37a","cwd":"/home/fxxx/projects/mrtdoku","name":"mrtdoku-9f","disk_status":"Waiting","raw_status":"waiting","waiting_for":"input needed","raw_waiting_for":"input needed","status_updated_at":1784456206468,"session_file_present":true,"process_live":true,"last_activity_at":1784456206468,"step":"input needed","tab_focused":false},
        {"pid":40021,"session_id":"0b202dac-53b3-44ee-92a9-b269bc413d58","cwd":"/home/fxxx/projects/tcg-ultimate","name":"tcg-ultimate-2a","disk_status":"Waiting","raw_status":"waiting","waiting_for":"Bash(rm -rf build/)","raw_waiting_for":"Bash(rm -rf build/)","status_updated_at":1784457010000,"session_file_present":true,"process_live":true,"last_activity_at":1784457010000,"step":"Bash(rm -rf build/)","tab_focused":false},
        {"pid":52301,"session_id":"9c1f0a72-5d84-4e19-b0a6-1c7e2d3f4a5b","cwd":"/home/fxxx/projects/dotfiles","name":"dotfiles-3c","disk_status":"Shell","raw_status":"shell","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457006000,"session_file_present":true,"process_live":true,"last_activity_at":1784457006000,"step":"shell","tab_focused":false}
      ]},
      { "at": 1784457045000, "facts": [
        {"pid":131419,"session_id":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","name":"claude-overlay-4f","disk_status":"Busy","raw_status":"busy","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457010000,"session_file_present":true,"process_live":true,"last_activity_at":1784457044000,"step":"Edit: fleet-core/src/roster.rs","tab_focused":false},
        {"pid":3994,"session_id":"06430595-0033-4d5f-b5b4-2fa8bac776d8","cwd":"/home/fxxx/projects/fastcull","name":"fastcull-7b","disk_status":"Busy","raw_status":"busy","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457000000,"step":"Bash: cargo test --workspace","tab_focused":false},
        {"pid":7857,"session_id":"0aaff2e7-df0e-450a-823c-a66903e5e37a","cwd":"/home/fxxx/projects/mrtdoku","name":"mrtdoku-9f","disk_status":"Waiting","raw_status":"waiting","waiting_for":"input needed","raw_waiting_for":"input needed","status_updated_at":1784456206468,"session_file_present":true,"process_live":true,"last_activity_at":1784456206468,"step":"input needed","tab_focused":false},
        {"pid":40021,"session_id":"0b202dac-53b3-44ee-92a9-b269bc413d58","cwd":"/home/fxxx/projects/tcg-ultimate","name":"tcg-ultimate-2a","disk_status":"Waiting","raw_status":"waiting","waiting_for":"Bash(rm -rf build/)","raw_waiting_for":"Bash(rm -rf build/)","status_updated_at":1784457010000,"session_file_present":true,"process_live":true,"last_activity_at":1784457010000,"step":"Bash(rm -rf build/)","tab_focused":false},
        {"pid":52301,"session_id":"9c1f0a72-5d84-4e19-b0a6-1c7e2d3f4a5b","cwd":"/home/fxxx/projects/dotfiles","name":"dotfiles-3c","disk_status":"Shell","raw_status":"shell","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457006000,"session_file_present":true,"process_live":true,"last_activity_at":1784457006000,"step":"shell","tab_focused":false}
      ]},
      { "at": 1784457050000, "facts": [
        {"pid":131419,"session_id":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","name":"claude-overlay-4f","disk_status":"Idle","raw_status":"idle","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457048000,"session_file_present":true,"process_live":true,"last_activity_at":1784457048000,"step":"Wrote fleet-core/src/roster.rs","tab_focused":false},
        {"pid":3994,"session_id":"06430595-0033-4d5f-b5b4-2fa8bac776d8","cwd":"/home/fxxx/projects/fastcull","name":"fastcull-7b","disk_status":"Busy","raw_status":"busy","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457000000,"step":"Bash: cargo test --workspace","tab_focused":false},
        {"pid":7857,"session_id":"0aaff2e7-df0e-450a-823c-a66903e5e37a","cwd":"/home/fxxx/projects/mrtdoku","name":"mrtdoku-9f","disk_status":"Waiting","raw_status":"waiting","waiting_for":"input needed","raw_waiting_for":"input needed","status_updated_at":1784456206468,"session_file_present":true,"process_live":true,"last_activity_at":1784456206468,"step":"input needed","tab_focused":false},
        {"pid":40021,"session_id":"0b202dac-53b3-44ee-92a9-b269bc413d58","cwd":"/home/fxxx/projects/tcg-ultimate","name":"tcg-ultimate-2a","disk_status":"Waiting","raw_status":"waiting","waiting_for":"Bash(rm -rf build/)","raw_waiting_for":"Bash(rm -rf build/)","status_updated_at":1784457010000,"session_file_present":true,"process_live":true,"last_activity_at":1784457010000,"step":"Bash(rm -rf build/)","tab_focused":false},
        {"pid":52301,"session_id":"9c1f0a72-5d84-4e19-b0a6-1c7e2d3f4a5b","cwd":"/home/fxxx/projects/dotfiles","name":"dotfiles-3c","disk_status":"Shell","raw_status":"shell","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457006000,"session_file_present":true,"process_live":true,"last_activity_at":1784457006000,"step":"shell","tab_focused":false}
      ]},
      { "at": 1784457200000, "facts": [
        {"pid":131419,"session_id":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","name":"claude-overlay-4f","disk_status":"Idle","raw_status":"idle","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457048000,"session_file_present":true,"process_live":true,"last_activity_at":1784457048000,"step":"Wrote fleet-core/src/roster.rs","tab_focused":false},
        {"pid":3994,"session_id":"06430595-0033-4d5f-b5b4-2fa8bac776d8","cwd":"/home/fxxx/projects/fastcull","name":"fastcull-7b","disk_status":"Busy","raw_status":"busy","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457000000,"step":"Bash: cargo test --workspace","tab_focused":false},
        {"pid":7857,"session_id":"0aaff2e7-df0e-450a-823c-a66903e5e37a","cwd":"/home/fxxx/projects/mrtdoku","name":"mrtdoku-9f","disk_status":"Waiting","raw_status":"waiting","waiting_for":"input needed","raw_waiting_for":"input needed","status_updated_at":1784456206468,"session_file_present":true,"process_live":true,"last_activity_at":1784456206468,"step":"input needed","tab_focused":false},
        {"pid":40021,"session_id":"0b202dac-53b3-44ee-92a9-b269bc413d58","cwd":"/home/fxxx/projects/tcg-ultimate","name":"tcg-ultimate-2a","disk_status":"Waiting","raw_status":"waiting","waiting_for":"Bash(rm -rf build/)","raw_waiting_for":"Bash(rm -rf build/)","status_updated_at":1784457010000,"session_file_present":true,"process_live":false,"last_activity_at":1784457010000,"step":"Bash(rm -rf build/)","tab_focused":false},
        {"pid":52301,"session_id":"9c1f0a72-5d84-4e19-b0a6-1c7e2d3f4a5b","cwd":"/home/fxxx/projects/dotfiles","name":"dotfiles-3c","disk_status":"Shell","raw_status":"shell","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457006000,"session_file_present":true,"process_live":true,"last_activity_at":1784457006000,"step":"shell","tab_focused":false}
      ]},
      { "at": 1784457205000, "facts": [
        {"pid":131419,"session_id":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","cwd":"/home/fxxx/projects/claude-overlay","name":"claude-overlay-4f","disk_status":"Idle","raw_status":"idle","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457048000,"session_file_present":true,"process_live":true,"last_activity_at":1784457048000,"step":"Wrote fleet-core/src/roster.rs","tab_focused":true},
        {"pid":3994,"session_id":"06430595-0033-4d5f-b5b4-2fa8bac776d8","cwd":"/home/fxxx/projects/fastcull","name":"fastcull-7b","disk_status":"Busy","raw_status":"busy","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457000000,"session_file_present":true,"process_live":true,"last_activity_at":1784457204000,"step":"Bash: cargo test --workspace","tab_focused":false},
        {"pid":7857,"session_id":"0aaff2e7-df0e-450a-823c-a66903e5e37a","cwd":"/home/fxxx/projects/mrtdoku","name":"mrtdoku-9f","disk_status":"Busy","raw_status":"busy","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457205000,"session_file_present":true,"process_live":true,"last_activity_at":1784457205000,"step":"Edit: src/solver.rs","tab_focused":false},
        {"pid":40021,"session_id":"0b202dac-53b3-44ee-92a9-b269bc413d58","cwd":"/home/fxxx/projects/tcg-ultimate","name":"tcg-ultimate-2a","disk_status":"Waiting","raw_status":"waiting","waiting_for":"Bash(rm -rf build/)","raw_waiting_for":"Bash(rm -rf build/)","status_updated_at":1784457010000,"session_file_present":true,"process_live":false,"last_activity_at":1784457010000,"step":"Bash(rm -rf build/)","tab_focused":false},
        {"pid":52301,"session_id":"9c1f0a72-5d84-4e19-b0a6-1c7e2d3f4a5b","cwd":"/home/fxxx/projects/dotfiles","name":"dotfiles-3c","disk_status":"Busy","raw_status":"busy","waiting_for":null,"raw_waiting_for":null,"status_updated_at":1784457205000,"session_file_present":true,"process_live":true,"last_activity_at":1784457205000,"step":"Edit: zsh/.zshrc","tab_focused":false}
      ]}
    ]
  }
  ```

  Five things in there are deliberate and easy to lose if the fixture is ever re-trimmed by hand:

  - `theopengrid-4f` is present in frames 0 and 1 and absent from frame 2 onward — its session file was deleted when the user exited that session. That is the only way to exercise rule 1.
  - `mrtdoku-9f` has a `last_activity_at` 793.5 seconds older than frame 0. That is 4.4× `stall_after`, and it is what makes "a waiting session is never stalled" a real assertion rather than a tautology. It is also the fixture's cold-start subject: it was *already* blocked when the recording began, so the seeding in `Roster::tick` acknowledges it and it never notifies. A blocked session found at launch is a backlog, not an event.
  - `tcg-ultimate-2a` still reads `"status":"waiting"` in frames 6 and 7, with `process_live` false. The process died holding its permission prompt open and nothing rewrote the file. Rule 2 must beat rule 3 there.
  - `dotfiles-3c` writes `"status":"shell"` from frame 2 through frame 6 — the user typed `!` and dropped that session to a shell for 194 seconds. It must read `Idle` throughout and **never** `Done`, or every `!` anywhere raises a false alert 30 seconds later. It is also silent for 194s, past `stall_after`, and must still never read `Stalled`: rule 4 wins before rule 5 is ever consulted.
  - Every session in frame 0 is a *pre-existing* one. Nothing in this fixture may assume an alert can be raised on frame 0 — the cold-start seeding acknowledges the whole frame. Every notification here is earned by a transition the roster actually watched happen.

- [ ] **Step 2: Write the replay harness**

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
  //! That has already happened once, and it cost a subsystem. The spec recorded
  //! `status` as two-valued, called it a verified finding, and designed around the
  //! gap that implied. `status` is FOUR-valued. See the FALSIFICATION LOG at the
  //! foot of this file.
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

  /// Every `status` value Claude Code's status writer can emit — read off the
  /// writer's own whitelist (`lGg = ["busy","shell","idle","waiting"]`, spec
  /// section 3), not sampled from output, because sampling output is what
  /// produced the two-valued error in the first place. Sampling missed
  /// `waiting` once and `shell` twice.
  ///
  /// Add to this list only alongside a dated FALSIFICATION LOG entry.
  const KNOWN_STATUSES: &[&str] = &["busy", "shell", "idle", "waiting"];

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

  /// Pulls one session's record out of one frame, for assertions about what was
  /// on disk rather than about what we derived from it.
  fn recorded(fx: &Fixture, frame: usize, name: &str) -> agent_fleet::record::RecordedFacts {
      fx.frames[frame]
          .facts
          .iter()
          .find(|f| f.name == name)
          .unwrap_or_else(|| panic!("{name} is not in frame {frame}"))
          .clone()
  }

  #[test]
  fn the_fixture_has_the_shape_the_assertions_assume() {
      let r = replay();
      assert_eq!(r.frames, 8, "the assertions below are indexed against 8 frames");
      assert_eq!(r.timeline.len(), 6, "six sessions were recorded");
  }
  ```

- [ ] **Step 3: Run the harness and confirm the starting point**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet --test replay
  ```

  Expected: `test result: ok. 1 passed; 0 failed`, alongside `warning: function 'track' is never used`, the same for `recorded`, and `warning: fields 'first_notify' and 'notify_total' are never read`. Step 4 uses all of them; `cargo test` does not fail on warnings, and the `-D warnings` gate is deliberately in Step 6 rather than here.

  This step has no red phase to offer and should not pretend to — the shape check guards the fixture, not the model, and the fixture is checked in. The assertions that must go red first are the ones in Step 4.

  If instead you get `error[E0432]: unresolved import 'agent_fleet::record::Fixture'`, `pub mod record;` was missed in Task 7 Step 3. If you get `assertion 'left == right' failed: left: 6, right: 8`, the fixture lost frames when it was pasted in — recount before continuing, because every index below depends on it. If you get `left: 5, right: 6`, a whole session was lost; most likely `dotfiles-3c`, which is the only one appended at the end of each frame.

- [ ] **Step 4: Add the timeline assertions**

  Append to `agent-fleet/tests/replay.rs`:

  ```rust
  #[test]
  fn a_session_working_then_finishing_then_being_looked_at() {
      let r = replay();
      assert_eq!(
          track(&r, "claude-overlay-4f"),
          vec!["Busy", "Busy", "Done", "Busy", "Busy", "Done", "Done", "Idle"],
          "the happy path, plus the flap at frame 2 (finding 1, still open)"
      );
  }

  #[test]
  fn finding_1_a_busy_idle_busy_flap_raises_a_spurious_done() {
      // THE ONE FINDING STILL OPEN (spec 12 row 2).
      //
      // We assume `busy -> idle` means "the turn finished and the user is
      // wanted". The fixture shows claude-overlay-4f writing status:"idle" at
      // frame 2 (t+6s) and status:"busy" again at frame 3 (t+10s) with no user
      // input in between — Claude Code goes idle between tool calls. A
      // four-second idle window is therefore indistinguishable from a finished
      // turn, and the panel flashes amber for one tick.
      //
      // The real finish is at frame 5 (t+50s) and it lasts. So `Done` is correct
      // eventually but not immediately, and the model as specified over-fires.
      //
      // This is NOT the same shape of problem as the old one-tick `Blocked`
      // defect that rule 3 fixed. That one under-reported a state that was
      // genuinely stable on disk; this one faithfully reports a disk state that
      // is genuinely transient. The fix, if it is ever needed, is a minimum idle
      // duration in `derive` — which delays every honest `Done` by the same
      // amount, and that is why it has not been made.
      let r = replay();
      let states = track(&r, "claude-overlay-4f");

      assert_eq!(states[2], "Done", "the flap produces a Done");
      assert_eq!(states[3], "Busy", "and it self-clears one tick later");

      let dones = states.iter().filter(|s| **s == "Done").count();
      assert_eq!(
          dones, 3,
          "one spurious Done (frame 2) plus the real one held across frames 5-6. \
           If this count rises, Claude Code is flapping more than it did here and \
           `derive` needs a minimum-idle-duration before promoting to Done."
      );

      // The saving grace, and the reason this is a finding rather than a blocker:
      // the flap never survives long enough to escalate. Leaving `Done` under its
      // own steam at frame 3 counts as an acknowledgment, so the real `Done` at
      // frame 5 opens a fresh generation with a fresh ladder.
      assert_eq!(
          r.first_notify.get("claude-overlay-4f").copied(),
          Some(6),
          "the spurious Done lives 4s, far under escalate_after (30s); only the \
           real Done at frame 5 escalates, and it does so at frame 6 — t+200s, \
           150s after entering the state"
      );
  }

  #[test]
  fn rule_3_a_waiting_session_reads_blocked_not_done() {
      // Spec section 3 once listed "no distinct blocked status exists -- only
      // busy/idle are written" as a VERIFIED FINDING. It was false, and the
      // correction is now in the spec: the writer validates against
      // `lGg = ["busy","shell","idle","waiting"]`, with `waitingFor` naming the
      // reason.
      //
      // mrtdoku-9f (pid 7857, Claude Code 2.1.214) was observed on 2026-07-19
      // with `"status":"waiting","waitingFor":"input needed"`. Rule 3 turns that
      // straight into `Blocked` — red, "answer me" — with no inference, no second
      // data source, and no ambiguity with `Stalled`.
      let r = replay();
      let fx: Fixture = serde_json::from_str(FIXTURE).expect("fixture parses");

      let waiting = fx.frames[0]
          .facts
          .iter()
          .find(|f| f.raw_status == "waiting")
          .expect("the fixture records a status:waiting session");
      assert_eq!(waiting.name, "mrtdoku-9f");
      assert_eq!(waiting.raw_waiting_for.as_deref(), Some("input needed"));

      assert_eq!(
          track(&r, "mrtdoku-9f"),
          vec![
              "Blocked", "Blocked", "Blocked", "Blocked", "Blocked", "Blocked",
              "Blocked", "Busy",
          ],
          "blocked from first sight until the user answers it at frame 7"
      );
  }

  #[test]
  fn rule_3_keeps_blocked_stable_for_as_long_as_claude_is_waiting() {
      // THE FIX FOR THE OLD ONE-TICK DEFECT, asserted directly.
      //
      // `Blocked` used to be reachable only through a drained event stream, so it
      // survived exactly one tick: the events were consumed, the next tick found
      // none, and a blocked session still read status:"busy" on disk, so it fell
      // through to rule 5. A permission prompt flashed red once and then hid.
      //
      // Keying `Blocked` to the session file instead means it persists for
      // exactly as long as Claude is actually waiting on you. tcg-ultimate-2a
      // opens a tool-permission prompt at frame 3 (t+10s) and it is still open at
      // frames 4 and 5 (t+45s, t+50s) — three consecutive ticks across 40
      // seconds, which is long enough to escalate. The old model read frame 4 as
      // `Busy` and escalated nothing.
      let r = replay();
      let states = track(&r, "tcg-ultimate-2a");

      assert_eq!(
          states,
          vec!["-", "-", "Busy", "Blocked", "Blocked", "Blocked", "Failed", "Failed"],
          "frame 4 staying Blocked is the whole point of rule 3"
      );
      assert_eq!(
          r.first_notify.get("tcg-ultimate-2a").copied(),
          Some(4),
          "and staying long enough to cross the 30s rung is what the one-tick \
           version could never do"
      );

      // The reason travels with the state: `waitingFor` is the step text, so the
      // row says what it is waiting for rather than merely that it is waiting.
      let fx: Fixture = serde_json::from_str(FIXTURE).expect("fixture parses");
      let blocked = recorded(&fx, 4, "tcg-ultimate-2a");
      assert_eq!(blocked.raw_waiting_for.as_deref(), Some("Bash(rm -rf build/)"));
      assert_eq!(
          blocked.step, "Bash(rm -rf build/)",
          "rule 3 renders `waiting_for` as the step"
      );
  }

  #[test]
  fn a_blocked_session_is_never_stalled() {
      // Rule 3 precedes rule 5, and rule 5 only fires on `disk_status == Busy`.
      //
      // mrtdoku-9f has been silent since 793.5s before frame 0 — 4.4x
      // `stall_after` (180s) at the very first tick, and 5.5x it by frame 6 —
      // yet it never reads `Stalled`, because a session waiting on you is not a
      // session that has gone quiet.
      //
      // This makes spec 12 row 3's mitigation checkable rather than merely
      // asserted in prose: the stall threshold's false-positive rate is bounded
      // because the genuinely blocked case reports itself.
      let r = replay();
      assert!(
          !track(&r, "mrtdoku-9f").contains(&"Stalled"),
          "a waiting session must never be misread as a stalled one"
      );
  }

  #[test]
  fn a_long_tool_call_produces_a_stalled_that_self_clears() {
      // fastcull-7b runs `cargo test --workspace` with no transcript writes at
      // all. It is still under stall_after (180s) at frame 5 (t+50s), over it at
      // frame 6 (t+200s), and recovers at frame 7 when the command returns and
      // the transcript moves again.
      //
      // This is spec 12 row 3 observed live: `Stalled` is a false positive on
      // long tool calls. It is amber rather than red, it self-clears, and — see
      // `a_blocked_session_is_never_stalled` — it is not competing with the
      // genuinely blocked case, which reports itself as `waiting`.
      let r = replay();
      assert_eq!(
          track(&r, "fastcull-7b"),
          vec!["Busy", "Busy", "Busy", "Busy", "Busy", "Busy", "Stalled", "Busy"]
      );
      assert!(
          !r.first_notify.contains_key("fastcull-7b"),
          "the Stalled lasted 5s, frame 6 to frame 7 — well under escalate_after"
      );
  }

  #[test]
  fn a_session_file_disappearing_drops_the_row() {
      // theopengrid-4f is enumerated in frames 0-1 and gone from frame 2 onward:
      // the user exited that session and Claude Code removed its file. Rule 1.
      //
      // Frame 0 reads `Done` and frame 1 reads `Idle`, which is the cold start
      // (spec 5) visible in the timeline: it had finished long before the
      // recording began, so the first tick seeds it acknowledged. The state on
      // frame 0 stays honestly `Done` — seeding silences the alert, it does not
      // rewrite the derivation — and rule 7 settles it to `Idle` on the very
      // next tick, now that there is a `prev` carrying the ack.
      let r = replay();
      assert_eq!(
          track(&r, "theopengrid-4f"),
          vec!["Done", "Idle", "-", "-", "-", "-", "-", "-"]
      );
      assert!(
          !r.first_notify.contains_key("theopengrid-4f"),
          "a session that finished before we started watching must never notify"
      );
  }

  #[test]
  fn rule_4_a_shell_session_reads_idle_and_never_done() {
      // THE FALSE-ALERT-ON-EVERY-`!` GUARD.
      //
      // `shell` means the user has dropped that session to a shell — they are
      // sitting *in* it. Folding it into `Idle` and letting it fall through to
      // rule 8 would raise `Done`, then amber, then a desktop notification 30
      // seconds later, every single time anyone types `!` in any session. A
      // session you are personally using must never ask for your attention.
      //
      // dotfiles-3c goes busy -> shell at frame 2 (t+6s) and stays there until
      // frame 7 (t+205s). That is 194 seconds: far past escalate_after (30s), so
      // a leaked `Done` here would certainly have notified.
      let r = replay();
      let states = track(&r, "dotfiles-3c");

      assert_eq!(
          states,
          vec!["Busy", "Busy", "Idle", "Idle", "Idle", "Idle", "Idle", "Busy"],
          "rule 4: shell is Idle, and Busy -> Shell must not pass through Done"
      );
      assert!(
          !states.contains(&"Done"),
          "a session dropped to a shell has not finished anything"
      );
      assert!(
          !r.first_notify.contains_key("dotfiles-3c"),
          "and it must never raise a notification, which is the entire point of rule 4"
      );

      // Rule 4 also outranks rule 5, which matters because a shell session
      // writes nothing: dotfiles-3c is silent for 194s, comfortably past
      // stall_after (180s), and must still never read `Stalled`.
      assert!(
          !states.contains(&"Stalled"),
          "rule 4 wins before the stall rule is ever consulted"
      );

      // And the status really was `shell` on disk, not something we inferred.
      let fx: Fixture = serde_json::from_str(FIXTURE).expect("fixture parses");
      let shell = recorded(&fx, 4, "dotfiles-3c");
      assert_eq!(shell.raw_status, "shell");
      assert_eq!(shell.disk_status, "Shell");
      assert_eq!(shell.raw_waiting_for, None, "a shell session waits for nothing");
  }

  #[test]
  fn a_dead_process_stays_failed_while_its_session_file_remains() {
      // tcg-ultimate-2a dies at frame 6 while its permission prompt is still
      // open, so the file it leaves behind still reads `status:"waiting"`. Rule 2
      // precedes rule 3: liveness governs, never the status field (spec 6, 10).
      // `Failed` then persists for as long as the stale file does.
      let r = replay();
      let states = track(&r, "tcg-ultimate-2a");
      assert_eq!(states[5], "Blocked", "alive, and waiting on the user");
      assert_eq!(states[6], "Failed", "dead, though the file still says waiting");
      assert_eq!(states[7], "Failed", "a crash is worth noticing even late");

      let fx: Fixture = serde_json::from_str(FIXTURE).expect("fixture parses");
      let dead = recorded(&fx, 6, "tcg-ultimate-2a");
      assert_eq!(dead.raw_status, "waiting", "the file is stale, not rewritten");
      assert!(!dead.process_live);
      assert!(dead.session_file_present, "rule 1 would have dropped it otherwise");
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
      // TWO notifications across the fixture's 205 seconds, each the first rung
      // of its own ladder. Worked from the frame timestamps and the spec section
      // 8 rungs (t+30s notify, t+5m re-notify), measured from `entered_at`:
      //
      //   tcg-ultimate-2a  Blocked from frame 3, t+10s
      //                      -> 30s rung crossed at frame 4 (35s)     notify @ 4
      //   claude-overlay-4f  Done from frame 5, t+50s
      //                      -> 30s rung crossed at frame 6 (150s)    notify @ 6
      //
      // Everything else is calm, seeded, acknowledged, or gone before 30s:
      //   mrtdoku-9f         Blocked from frame 0 — but it was ALREADY blocked
      //                      when we started, so the cold-start seeding acked it
      //                      (spec 5). It holds Blocked for 205s and never
      //                      notifies. This is the seeding earning its keep: the
      //                      alternative is shouting about a prompt that has been
      //                      sitting there since before launch.
      //   claude-overlay-4f  the frame-2 flap Done lived 4s
      //   dotfiles-3c        Idle via rule 4 for 194s; Idle never escalates
      //   fastcull-7b        Stalled only for frames 6-7, 5s
      //   theopengrid-4f     seeded at frame 0, dropped at frame 2
      //   tcg-ultimate-2a    Failed from frame 6 (t+200s), 5s before the end
      let r = replay();
      let firsts: Vec<(&str, usize)> = r
          .first_notify
          .iter()
          .map(|(k, v)| (k.as_str(), *v))
          .collect();

      assert_eq!(
          firsts,
          vec![("claude-overlay-4f", 6), ("tcg-ultimate-2a", 4)],
          "only the two episodes that BOTH began under observation and outlived \
           escalate_after (30s)"
      );
      assert_eq!(
          r.notify_total, 2,
          "one notification each and no re-notification: renotify_after is 300s, \
           and the longest unacknowledged episode in the fixture reaches 150s — \
           claude-overlay-4f, done at frame 5 and looked at on frame 7"
      );
  }

  #[test]
  fn every_raw_status_in_the_fixture_is_one_we_know_about() {
      // THE DRIFT CANARY.
      //
      // This test exists because the two-valued assumption SHIPPED. Spec section
      // 3 recorded `status` as `{busy, idle}` and labelled it a verified finding;
      // a whole subsystem was designed around the blocked-detection gap that
      // implied; and it was simply wrong. Nobody had sampled a blocked session.
      // The tolerant parser would have gone on quietly coercing `waiting` to
      // `Idle` and painting that row amber-and-finished forever, because a value
      // the reader does not recognise looks exactly like a value it does.
      //
      // So: re-record this fixture against every new Claude Code release. A
      // status value outside KNOWN_STATUSES fails HERE, loudly, as a red test —
      // instead of becoming a silently mis-rendered row that nobody has any
      // reason to go and look at. That is the whole mechanism (spec section 12,
      // "unknown enum values must be loud"). Do not delete this test, and do not
      // add to KNOWN_STATUSES without a dated FALSIFICATION LOG entry saying what
      // the new value means.
      let fx: Fixture = serde_json::from_str(FIXTURE).expect("fixture parses");

      let seen: BTreeSet<&str> = fx
          .frames
          .iter()
          .flat_map(|f| f.facts.iter().map(|r| r.raw_status.as_str()))
          .collect();

      for s in &seen {
          assert!(
              KNOWN_STATUSES.contains(s),
              "Claude Code wrote an unknown session status {s:?}. This is a MODEL \
               FALSIFICATION, not a test bug. Add a dated FALSIFICATION LOG entry, \
               decide how it maps to DiskStatus, then add it to KNOWN_STATUSES. \
               Seen in this fixture: {seen:?}"
          );
      }

      // The canary only has teeth while the fixture keeps exercising all four
      // values. A re-recording that happened to catch no blocked session — or no
      // shell session — must not be allowed to silently narrow what this test
      // covers. `shell` is the cautionary one: sampling live files missed it
      // twice.
      for expected in KNOWN_STATUSES {
          assert!(
              seen.contains(expected),
              "the fixture no longer exercises status {expected:?}. Re-record until \
               it does rather than checking in a fixture that under-covers — that \
               is exactly how {expected:?} got missed the first time."
          );
      }

      for (i, frame) in fx.frames.iter().enumerate() {
          for f in &frame.facts {
              // The parse must agree with the bytes. A raw value we know about
              // whose `disk_status` came out "Idle" is the same silent coercion
              // one layer earlier: the reader lost it on the way in.
              let expected = match f.raw_status.as_str() {
                  "busy" => "Busy",
                  "shell" => "Shell",
                  "idle" => "Idle",
                  "waiting" => "Waiting",
                  other => panic!(
                      "frame {i}, {}: unknown raw status {other:?} — add it to \
                       KNOWN_STATUSES and to this match, with a FALSIFICATION LOG \
                       entry",
                      f.name
                  ),
              };
              assert_eq!(
                  f.disk_status, expected,
                  "frame {i}, {}: raw status {:?} parsed to {:?}",
                  f.name, f.raw_status, f.disk_status
              );

              // And from the writer itself (spec section 3): `waitingFor` is set
              // if and only if `status == "waiting"`. If that stops holding, the
              // reason string has moved and rule 3's step text is wrong.
              assert_eq!(
                  f.raw_status == "waiting",
                  f.raw_waiting_for.is_some(),
                  "frame {i}, {}: status {:?} carries waitingFor {:?}",
                  f.name,
                  f.raw_status,
                  f.raw_waiting_for
              );
          }
      }
  }

  // ---------------------------------------------------------------------------
  // FALSIFICATION LOG
  //
  // Append one entry per discovery. Never delete an entry, and never delete the
  // history from a resolved one — the record of having been wrong is the point.
  //
  // 2026-07-19  Claude Code 2.1.207 / 2.1.214 / 2.1.215
  //
  //   1. OPEN — busy -> idle -> busy flapping.
  //      Sessions write status:"idle" between tool calls, so a 4s gap on disk is
  //      indistinguishable from a finished turn. Produces a spurious `Done` that
  //      self-clears one tick later. It never escalates — 4s against a 30s rung —
  //      so today it costs exactly one tick of amber in the panel and nothing
  //      else. Still open because the fix is not free: a minimum idle duration in
  //      `derive` delays every honest `Done` by the same amount. Revisit if the
  //      Done count in `finding_1_...` rises above 3 on a fresh recording, which
  //      would mean Claude Code is flapping more than it did here.
  //
  //   2. RESOLVED — spec corrected, `DiskStatus` is FOUR-valued.
  //      Spec section 3 recorded "only busy/idle are written" as a VERIFIED
  //      FINDING. It was false. The status writer validates against its own
  //      whitelist, `lGg = ["busy","shell","idle","waiting"]`. Confirmed by
  //      reading the writer in 2.1.215 rather than by sampling output: sampling
  //      live files missed `waiting` once and `shell` twice, which is exactly how
  //      the error survived a spec self-review.
  //      `waiting` carries a companion `waitingFor` string — "input needed",
  //      "sandbox request", "dialog open", "worker request", or whatever dialog
  //      happens to be open, which is where a tool-permission prompt surfaces.
  //      `shell` means the user has dropped that session to a shell with `!` and
  //      is sitting in it.
  //      Resolution: `DiskStatus::{Shell, Waiting}` (Phase 1), the parse arms and
  //      `SessionMeta::waiting_for` (Phase 2), and transition rules 3 and 4 (spec
  //      section 5). Asserted by `rule_3_a_waiting_session_reads_blocked_not_done`
  //      and `rule_4_a_shell_session_reads_idle_and_never_done`, and one layer
  //      down by the drift canary above.
  //      Rule 4 is the half that is easy to under-rate: without it `shell` folds
  //      into `Idle`, falls through to rule 8, and raises `Done` plus a desktop
  //      notification thirty seconds after anyone types `!` in any session.
  //      The lesson is now spec section 12: a field's observed values are not its
  //      domain, and enumerating a domain means reading the writer.
  //
  //   3. RESOLVED by rule 3 — `Blocked` is stable, not one tick long.
  //      `Blocked` used to be reachable only through a hook-driven event stream,
  //      so it survived exactly one tick: the events drained, the next tick found
  //      none, and a blocked session still read status:"busy" on disk, so it fell
  //      through to rule 5. A permission prompt flashed red once and then hid,
  //      which defeated the purpose of the layer that produced it.
  //      Resolution: rule 3 keys `Blocked` to the session file
  //      (`disk_status == Waiting`), so it persists for exactly as long as Claude
  //      is waiting. Asserted by
  //      `rule_3_keeps_blocked_stable_for_as_long_as_claude_is_waiting`:
  //      tcg-ultimate-2a holds `Blocked` across frames 3-5 — 40s, three ticks —
  //      and escalates at frame 4. The old model read frame 4 as `Busy` and
  //      notified nothing.
  //      Consequence: once findings 2 and 3 landed, the event layer bought
  //      nothing the session file did not already say, and it was cut from v1
  //      (spec section 2). agent-fleet is now unconditionally read-only on
  //      ~/.claude, which is a property that defends itself.
  // ---------------------------------------------------------------------------
  ```

- [ ] **Step 5: Run the replay test and confirm the timeline**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet --test replay -- --nocapture
  ```

  Expected: `test result: ok. 13 passed; 0 failed`, assuming Phase 1 implemented the eight transition rules exactly as spec §5 states them.

  The full asserted timeline, for checking by eye:

  | frame | `at` | claude-overlay-4f | dotfiles-3c | fastcull-7b | mrtdoku-9f | tcg-ultimate-2a | theopengrid-4f |
  |---|---|---|---|---|---|---|---|
  | 0 | t+0s | Busy | Busy | Busy | **Blocked** | – | Done |
  | 1 | t+2s | Busy | Busy | Busy | **Blocked** | – | Idle |
  | 2 | t+6s | Done | Idle | Busy | **Blocked** | Busy | – |
  | 3 | t+10s | Busy | Idle | Busy | **Blocked** | **Blocked** | – |
  | 4 | t+45s | Busy | Idle | Busy | **Blocked** | **Blocked** ! | – |
  | 5 | t+50s | Done | Idle | Busy | **Blocked** | **Blocked** | – |
  | 6 | t+200s | Done ! | Idle | Stalled | **Blocked** | Failed | – |
  | 7 | t+205s | Idle | Busy | Busy | Busy | Failed | – |

  `!` marks a frame that emitted a notification. **Two notifications total**, at frames 4 and 6 — and no re-notification, because the longest unacknowledged episode reaches 150s against a `renotify_after` of 300s.

  Two entries in that table are worth pausing on, because both are cold start (spec §5) showing through:

  - **`theopengrid-4f` reads `Done` then `Idle`.** It finished long before the recording began, so the first tick seeds it acknowledged and rule 7 settles it one tick later. It never alerts.
  - **`mrtdoku-9f` holds `Blocked` for seven frames and never fires a `!`.** It was already blocked at frame 0, so it is backlog, not news. Only `tcg-ultimate-2a`, which becomes blocked at frame 3 *while the roster is watching*, escalates.

  Common failures and what each one means:

  - `rule_3_keeps_blocked_stable_for_as_long_as_claude_is_waiting` fails with `left: "Done", right: "Blocked"` at index 4 → `classify` has no rule 3, so `Waiting` falls all the way through to rule 8. Rule 3 sits between rules 2 and 4.
  - `rule_3_a_waiting_session_reads_blocked_not_done` fails with a timeline of `"Done"` → Phase 2's status parse has no `waiting` arm, so `DiskStatus::Waiting` never reaches the core at all. Fix Phase 2, not this test.
  - `rule_4_a_shell_session_reads_idle_and_never_done` fails with `left: "Done", right: "Idle"` at index 2 → either `classify` has no rule 4, or `RecordedFacts::to_facts` has no `"Shell"` arm and its tolerant `_ => DiskStatus::Idle` swallowed the value before the core ever saw it. Check the loader first: it fails silently, the rule does not.
  - `a_blocked_session_is_never_stalled` fails → rule 5 is being evaluated before rule 3.
  - `a_dead_process_stays_failed_...` fails with `left: "Blocked", right: "Failed"` at index 6 → rule 3 is being evaluated before rule 2. Liveness always wins.
  - `escalation_fires_once_per_attention_generation` reports more than 2 notifications → either `escalate` is firing on every tick past the rung rather than once (i.e. `notified_at` is not being written back into the roster), or `Roster::tick` is not seeding the first tick acknowledged and `mrtdoku-9f` is now shouting about a prompt that predates the recording.
  - `a_session_file_disappearing_drops_the_row` fails with `left: "Done", right: "Idle"` at index 1 → the same missing cold-start seeding, seen from the other end.
  - `every_raw_status_in_the_fixture_is_one_we_know_about` fails → read its message. It is the one failure here that is never a code bug.

  **Any other failure is a real disagreement between Phase 1 and spec §5. Stop and reconcile them rather than editing the fixture.**

- [ ] **Step 6: Run the full workspace green and commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test --workspace && cargo clippy --workspace -- -D warnings
  ```

  Expected: everything passes, clippy clean.

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add agent-fleet/tests && git commit -m "Add the replay test: assert the state timeline against recorded real sessions

Thirteen assertions over six real sessions and eight frames. Confirms that rule 3
holds Blocked for as long as the session file says waiting, that rule 4 keeps a
shell session Idle so typing ! never raises a false alert, that liveness still
beats both, and that a waiting session is never misread as stalled. Two
notifications fire, at frames 4 and 6; the sessions that were already asking for
something at frame 0 stay silent, which is the cold-start seeding.

Carries one open finding -- busy/idle/busy flapping raising a spurious Done --
and the drift canary that did not exist when status was assumed two-valued."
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
  - a session showing `idle` on disk must print `Done` on that first line — the derived state is honest even though the cold-start seeding has already silenced its alert
  - **a session showing `waiting` on disk must print `Blocked`**, and its step text must be that session file's `waitingFor` string verbatim — `input needed`, `dialog open`, or whatever prompt is actually open. Check the two against each other:

    ```bash
    grep -o '"status":"waiting"\|"waitingFor":"[^"]*"' ~/.claude/sessions/*.json
    ```

    This is FALSIFICATION 2 confirmed live, from the other side: the spec once said this state was unreachable from the filesystem, and an entire hook subsystem existed to work around that. If such a session prints `Done`, **stop** — rule 3 is missing or is ordered below rule 8, and the correction has not actually landed in the code.
  - **a session showing `shell` on disk must print `Idle`**, and must still be printing `Idle` a minute later with no `!` line against it. Drop one of your sessions to a shell by typing `!`, leave it there, and watch. A `Done` here is rule 4 missing, and it means every `!` anyone types raises a false alert 30 seconds later.
  - the count of `+` lines must equal the number of files in `~/.claude/sessions/`

  Then keep watching for one more tick. Every session that printed `Done` on the opening roster should immediately print:

  ```
  18:30:01  ~  theopengrid-4f       pid 14188   Done -> Idle     Wrote server/src/main.rs
  ```

  That is the cold start (spec §5) working, **not** a bug: those sessions finished before the panel existed, so their alerts are seeded acknowledged and rule 7 settles them to `Idle` on the second tick. If instead they stay `Done` and start firing `!` lines 30 seconds later, `Roster::tick` is not seeding the first tick and you are about to get a wall of amber every launch.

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

- [ ] **Step 4: Watch for the flap (FALSIFICATION 1, the one still open) and confirm the timeout tick**

  Keep watching a busy session for a minute or two. Look for `Busy -> Done` immediately followed by `Done -> Busy` a few seconds later, with no input from you. Every occurrence is FALSIFICATION 1 in the wild — the only entry in the log that is still open. Count them over a couple of minutes and note the number — if a spurious `Done` ever survives past 30 seconds and produces a `!` line, the model needs the minimum-idle-duration fix and that must be raised before Phase 6 renders any of this.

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

  Expected: only `busy`, `idle`, `shell` and `waiting`. **Anything else is a new falsification** — add it to the FALSIFICATION LOG in `agent-fleet/tests/replay.rs`, add it to `KNOWN_STATUSES`, add the arm to `RecordedFacts::to_facts` and to the canary's own match, and decide how it should map before continuing to Phase 4.

  Getting *fewer* than four is not a pass either — it means the five minutes did not cover enough. Type `!` in one session and leave a permission prompt open in another so `shell` and `waiting` both appear, or the fresh recording under-covers exactly the way the original sampling did.

  If the fresh recording shows behaviour the checked-in fixture does not cover, trim it and replace `agent-fleet/tests/fixtures/replay-2026-07-19.json` with a fixture named for today's date, updating the `include_str!` path.

- [ ] **Step 7: Final green check and phase commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test --workspace && cargo clippy --workspace -- -D warnings && cargo build --release
  ```

  Expected: all tests pass, clippy clean, release binary builds.

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add -A && git commit -m "Phase 3 complete: agent-fleet watch tracks real sessions end to end

Manual verification against live sessions confirms discovery, transitions,
time-based escalation, cold-start ack seeding and session exit.

FALSIFICATION 1 (busy/idle/busy flapping) observed in the wild and still open;
its occurrence count over the session is noted in tests/replay.rs. FALSIFICATION
2 confirmed resolved live: a status:waiting session prints Blocked with its
waitingFor string as the step, and a status:shell session prints Idle and never
notifies. FALSIFICATION 3 is not observable any more by construction -- the
event stream whose draining made Blocked one tick long no longer exists."
  ```

---

## Phase 3 exit criteria

- [ ] `cargo test --workspace` passes, including the 13 replay assertions
- [ ] `cargo clippy --workspace -- -D warnings` is clean
- [ ] `agent-fleet watch` lists the user's real sessions with correct names, pids and states
- [ ] Sessions that were already finished at launch settle to `Idle` on the second tick and never fire a `!` — the cold start is doing its job
- [ ] A real `Busy -> Done` transition prints within ~1s of a session finishing
- [ ] A `!` escalation line fires ~30s later with no filesystem activity in between
- [ ] A session dropped to a shell with `!` reads `Idle` and never raises an alert
- [ ] A session exiting removes its row
- [ ] `agent-fleet record` produces a fixture whose `raw_status` values are all in `KNOWN_STATUSES`
- [ ] The FALSIFICATION LOG in `agent-fleet/tests/replay.rs` reflects what was actually observed

## Handoff to Phase 4

`agent-fleet/src/focus.rs` contains a single stub, `focused_pid() -> Option<u32>`, returning `None`. Phase 4 replaces that body with the X11 `_NET_ACTIVE_WINDOW` -> `_NET_WM_PID` lookup and adds the `Focuser` chain alongside it. Nothing else changes: `App::is_tab_focused` already resolves a focused terminal pid to a session through the `/proc` ancestor chain, and `Roster` already turns `Facts.tab_focused` into an acknowledgment. The moment `focused_pid()` returns a real value, focus-acknowledgment starts working.
