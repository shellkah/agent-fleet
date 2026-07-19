# agent-fleet Phase 5 — Notifications Out, Hooks In

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:subagent-driven-development` (recommended) or `superpowers:executing-plans`. Steps use `- [ ]`. Canonical types in [README.md](README.md). **Depends on Phases 1-3.**

**Goal:** The escalation model built in Phase 1 and wired in Phase 3 finally reaches the user — desktop notifications fire at t+30s and t+5m — and `install-hooks` / `uninstall-hooks` add the precise `Blocked` / `Done` signal that file-watching alone cannot provide, without ever damaging `~/.claude/settings.json`.

**Architecture:** Two independent seams, both shell-side. `notify_out` turns `Effect::Notify` / `Effect::Play` into popups and sound behind a `Notifier` trait, so every escalation decision stays testable in `fleet-core` with a recording fake and no notification daemon. `hooks::install` edits `settings.json` under four rules — back up, add only what is missing, temp-file-and-rename, touch nothing else — and the hook it installs is `agent-fleet hook-emit`, a subcommand of this same binary that reads Claude Code's JSON payload from stdin and appends one line to the `events.jsonl` file Phase 3 already tails. The hook channel is a file, never a socket (spec §4).

**Tech Stack:** Rust 2024, `notify-rust` 4, `serde_json` with `preserve_order`, `anyhow`. No new crates beyond `notify-rust`.

---

## Cross-phase contracts

Read these before starting. Two of them are shared with code written in an earlier phase, and adopting the earlier phase's version verbatim is always correct when they disagree.

| Contract | Owner | This phase's obligation |
|---|---|---|
| `events.jsonl` line format | Phase 3 (`hooks::log::HookEventLog::drain`) | The emitter must serialise **exactly** what `drain` deserialises. Task 3 Step 1 checks this first. |
| `HookEventLog::path()` | Phase 3 | `hook-emit` writes to this path and no other. |
| `Notifier` trait | README canonical types | `fn notify(&self, title: &str, body: &str, urgent: bool)` is reproduced verbatim. Task 1 adds one **defaulted** `fn play(&self) {}` so `Effect::Play` has a destination; any impl written against the canonical one-method signature still compiles unchanged. |
| `run_watch` | Phase 3 | Task 7 edits it in place; it is not rewritten. |

**`serde_json`'s `preserve_order` feature is not optional in this phase.** Without it `serde_json::Map` is a `BTreeMap`, every key in `settings.json` is re-sorted alphabetically on write, and the byte-for-byte preservation tests are unimplementable. Task 4 Step 1 turns it on and Task 4's first test fails loudly if it is ever turned off again.

**Verified before this plan was written:** the target machine's `~/.claude/settings.json` is 1266 bytes, mode `0600`, two-space indent, no tabs, no CR, ASCII only, and ends with `}\n`. A parse → pretty-print → append-newline round-trip of that exact file is **byte-identical**. That is what makes "preserve every unrelated key byte-for-byte" a property this phase can actually assert rather than approximate.

---

### Task 1: The `Notifier` seam and effect dispatch

**Files:** `agent-fleet/src/notify_out.rs` (new), `agent-fleet/src/main.rs` (add `mod notify_out;`)

**Interfaces:**

```
Consumes:  fleet_core::{Effect, SessionState, SessionId}          // Phase 1
Produces:  pub trait Notifier: Send + Sync {
               fn notify(&self, title: &str, body: &str, urgent: bool);
               fn play(&self) {}
           }
           pub struct NullNotifier;
           pub fn dispatch(effects: &[Effect], notifier: &dyn Notifier);
```

- [ ] **Step 1: Write the failing dispatch tests**

  Create `agent-fleet/src/notify_out.rs` containing only the test module for now:

  ```rust
  //! Outbound desktop notifications.
  //!
  //! `fleet-core` decides *when* to alert and emits `Effect`s; this module is the
  //! shell side that turns those effects into something the user can see and hear.
  //! Nothing here makes a decision, which is what keeps every escalation rule
  //! testable with no notification daemon anywhere in the loop.

  #[cfg(test)]
  mod tests {
      use super::*;
      use fleet_core::{Effect, SessionId, SessionState};

      fn notify_effect(name: &str, state: SessionState, step: &str) -> Effect {
          Effect::Notify {
              session_id: SessionId(format!("sid-{name}")),
              name: name.to_string(),
              state,
              step: step.to_string(),
          }
      }

      #[test]
      fn title_names_the_session_and_its_state_body_carries_the_step() {
          let rec = RecordingNotifier::default();
          dispatch(
              &[notify_effect(
                  "api-gateway",
                  SessionState::Blocked,
                  "Bash: cargo test --workspace",
              )],
              &rec,
          );
          assert_eq!(
              rec.calls(),
              vec![Call::Notify {
                  title: "api-gateway — Blocked".to_string(),
                  body: "Bash: cargo test --workspace".to_string(),
                  urgent: true,
              }]
          );
      }

      #[test]
      fn the_two_red_states_are_urgent_and_the_two_amber_ones_are_not() {
          // Mirrors the attention column of spec §5: Blocked and Failed are red.
          let cases = [
              (SessionState::Blocked, true),
              (SessionState::Failed, true),
              (SessionState::Done, false),
              (SessionState::Stalled, false),
          ];
          for (state, want_urgent) in cases {
              let rec = RecordingNotifier::default();
              dispatch(&[notify_effect("s", state, "step")], &rec);
              match rec.calls().as_slice() {
                  [Call::Notify { urgent, .. }] => {
                      assert_eq!(*urgent, want_urgent, "urgency wrong for {}", state.label());
                  }
                  other => panic!("expected exactly one Notify, got {other:?}"),
              }
          }
      }

      #[test]
      fn a_play_effect_reaches_the_notifier() {
          let rec = RecordingNotifier::default();
          dispatch(&[Effect::Play], &rec);
          assert_eq!(rec.calls(), vec![Call::Play]);
      }

      #[test]
      fn effects_are_dispatched_in_order() {
          let rec = RecordingNotifier::default();
          dispatch(
              &[notify_effect("a", SessionState::Done, "one"), Effect::Play],
              &rec,
          );
          assert_eq!(rec.calls().len(), 2);
          assert_eq!(rec.calls()[1], Call::Play);
      }

      #[test]
      fn the_null_notifier_swallows_everything_without_panicking() {
          dispatch(
              &[notify_effect("s", SessionState::Done, "step"), Effect::Play],
              &NullNotifier,
          );
      }
  }
  ```

  Add `mod notify_out;` to `agent-fleet/src/main.rs` alongside the existing module declarations.

- [ ] **Step 2: Run and see it fail**

  ```bash
  cargo test -p agent-fleet notify_out
  ```

  Expected: compile errors, `cannot find function 'dispatch' in this scope`, `cannot find type 'RecordingNotifier' in this scope`, `cannot find type 'Call' in this scope`, `cannot find value 'NullNotifier' in this scope`.

- [ ] **Step 3: Write the trait, the null impl, the recording fake, and dispatch**

  Insert above the `#[cfg(test)] mod tests` block in `agent-fleet/src/notify_out.rs`:

  ```rust
  use fleet_core::{Effect, SessionState};

  /// The one seam between the alert model and the desktop.
  ///
  /// `notify` is the canonical signature from the plan README. `play` is
  /// defaulted, so an implementation written against the one-method form still
  /// satisfies the trait — it exists because `Effect::Play` is a separate effect
  /// from `Effect::Notify` and needs somewhere to land.
  pub trait Notifier: Send + Sync {
      fn notify(&self, title: &str, body: &str, urgent: bool);

      fn play(&self) {}
  }

  /// Does nothing at all. Backs `--no-notify`, and is the notifier every test
  /// uses that is not specifically testing notification content.
  pub struct NullNotifier;

  impl Notifier for NullNotifier {
      fn notify(&self, _title: &str, _body: &str, _urgent: bool) {}
  }

  /// Turn one tick's worth of effects into notifier calls.
  ///
  /// Title is `"<name> — <state>"` so the notification is self-identifying in a
  /// stack of them; body is the current step, which is the thing the user
  /// actually wants to read. `session_id` is carried by the effect but unused
  /// here — Phase 6 may use it to route a click on the notification itself.
  pub fn dispatch(effects: &[Effect], notifier: &dyn Notifier) {
      for effect in effects {
          match effect {
              Effect::Notify {
                  name, state, step, ..
              } => {
                  let title = format!("{} — {}", name, state.label());
                  let urgent = matches!(state, SessionState::Blocked | SessionState::Failed);
                  notifier.notify(&title, step, urgent);
              }
              Effect::Play => notifier.play(),
          }
      }
  }

  /// One recorded call. Test-only: desktop notifications cannot be asserted in
  /// CI, so every content and urgency assertion in this crate goes through here.
  #[cfg(test)]
  #[derive(Clone, PartialEq, Eq, Debug)]
  pub enum Call {
      Notify {
          title: String,
          body: String,
          urgent: bool,
      },
      Play,
  }

  #[cfg(test)]
  #[derive(Default)]
  pub struct RecordingNotifier {
      calls: std::sync::Mutex<Vec<Call>>,
  }

  #[cfg(test)]
  impl RecordingNotifier {
      pub fn calls(&self) -> Vec<Call> {
          self.calls.lock().expect("recording notifier mutex").clone()
      }
  }

  #[cfg(test)]
  impl Notifier for RecordingNotifier {
      fn notify(&self, title: &str, body: &str, urgent: bool) {
          self.calls
              .lock()
              .expect("recording notifier mutex")
              .push(Call::Notify {
                  title: title.to_string(),
                  body: body.to_string(),
                  urgent,
              });
      }

      fn play(&self) {
          self.calls
              .lock()
              .expect("recording notifier mutex")
              .push(Call::Play);
      }
  }
  ```

- [ ] **Step 4: Run and see it pass**

  ```bash
  cargo test -p agent-fleet notify_out
  ```

  Expected: `test result: ok. 5 passed`.

- [ ] **Step 5: Commit**

  ```bash
  git add agent-fleet/src/notify_out.rs agent-fleet/src/main.rs
  git commit -m "Add Notifier seam, NullNotifier, and effect dispatch"
  ```

---

### Task 2: `DesktopNotifier` over notify-rust, and notifier selection

**Files:** `agent-fleet/Cargo.toml`, `agent-fleet/src/notify_out.rs`

**Interfaces:**

```
Consumes:  Notifier                                        // Task 1
           notify_rust::{Notification, Timeout, Urgency}
Produces:  pub struct DesktopNotifier { pub sound: bool }
           pub enum NotifierChoice { Desktop { sound: bool }, Null }
           impl NotifierChoice {
               pub fn choose(no_notify: bool, sound: bool) -> Self;
               pub fn build(self) -> Box<dyn Notifier>;
           }
```

- [ ] **Step 1: Write the failing selection and shape tests**

  Add to the `mod tests` block in `agent-fleet/src/notify_out.rs`:

  ```rust
      #[test]
      fn no_notify_beats_the_sound_setting() {
          assert_eq!(NotifierChoice::choose(true, true), NotifierChoice::Null);
          assert_eq!(NotifierChoice::choose(true, false), NotifierChoice::Null);
      }

      #[test]
      fn the_sound_setting_rides_along_to_the_desktop_notifier() {
          assert_eq!(
              NotifierChoice::choose(false, true),
              NotifierChoice::Desktop { sound: true }
          );
          assert_eq!(
              NotifierChoice::choose(false, false),
              NotifierChoice::Desktop { sound: false }
          );
      }

      #[test]
      fn every_notifier_is_send_and_sync_so_the_watch_loop_can_hold_one() {
          fn assert_send_sync<T: Send + Sync>() {}
          assert_send_sync::<DesktopNotifier>();
          assert_send_sync::<NullNotifier>();

          fn accepts_boxed(_: Box<dyn Notifier>) {}
          accepts_boxed(NotifierChoice::Null.build());
          accepts_boxed(NotifierChoice::Desktop { sound: false }.build());
      }

      /// Manual only — this pops two real windows and plays a real sound.
      ///
      ///   cargo test -p agent-fleet -- --ignored real_desktop_notification --nocapture
      ///
      /// Expected by eye:
      ///   * A **critical** popup titled `api-gateway — Blocked`, body
      ///     `Bash: cargo test --workspace`, which does **not** time out — on KDE
      ///     it stays until dismissed.
      ///   * A normal popup titled `docs-site — Done`, body `Wrote README.md`,
      ///     which disappears on its own after ~10 seconds.
      ///   * One short message chime.
      #[test]
      #[ignore = "needs a live notification daemon; verified by eye, not by CI"]
      fn real_desktop_notification() {
          let n = DesktopNotifier { sound: false };
          n.notify("api-gateway — Blocked", "Bash: cargo test --workspace", true);
          n.notify("docs-site — Done", "Wrote README.md", false);
          DesktopNotifier { sound: true }.play();
      }
  ```

- [ ] **Step 2: Run and see it fail**

  ```bash
  cargo test -p agent-fleet notify_out
  ```

  Expected: `cannot find type 'NotifierChoice' in this scope`, `cannot find type 'DesktopNotifier' in this scope`.

- [ ] **Step 3: Add the dependency**

  In `agent-fleet/Cargo.toml`, under `[dependencies]`:

  ```toml
  notify-rust = "4"
  ```

- [ ] **Step 4: Write `DesktopNotifier` and `NotifierChoice`**

  Add to `agent-fleet/src/notify_out.rs`, above the test module:

  ```rust
  /// Real desktop notifications, over the freedesktop notification spec.
  pub struct DesktopNotifier {
      /// Mirrors `[alert] sound` in the config. When false, `play` is a no-op —
      /// this field is the single gate on the whole audio path.
      pub sound: bool,
  }

  impl Notifier for DesktopNotifier {
      fn notify(&self, title: &str, body: &str, urgent: bool) {
          let mut n = notify_rust::Notification::new();
          n.appname("agent-fleet")
              .summary(title)
              .body(body)
              .icon("utilities-terminal")
              .urgency(if urgent {
                  notify_rust::Urgency::Critical
              } else {
                  notify_rust::Urgency::Normal
              })
              // A red state is worth interrupting for and stays until dismissed.
              // An amber one expires on its own — the panel is still showing it.
              .timeout(if urgent {
                  notify_rust::Timeout::Never
              } else {
                  notify_rust::Timeout::Milliseconds(10_000)
              });

          // Degrade, never crash (spec §10). A missing, wedged, or restarting
          // notification daemon must not take the panel down with it.
          if let Err(e) = n.show() {
              eprintln!("agent-fleet: desktop notification failed: {e}");
          }
      }

      fn play(&self) {
          if !self.sound {
              return;
          }
          // No audio crate: shell out to whatever the desktop already ships and
          // ignore every failure. A notification with a sound hint would show a
          // second, empty popup, which is worse than no sound at all.
          let candidates: [(&str, &[&str]); 2] = [
              ("canberra-gtk-play", &["-i", "message-new-instance"]),
              (
                  "paplay",
                  &["/usr/share/sounds/freedesktop/stereo/message.oga"],
              ),
          ];
          for (bin, args) in candidates {
              if let Ok(mut child) = std::process::Command::new(bin)
                  .args(args)
                  .stdin(std::process::Stdio::null())
                  .stdout(std::process::Stdio::null())
                  .stderr(std::process::Stdio::null())
                  .spawn()
              {
                  // Reap it off-thread. This process runs for days; unreaped
                  // sound players would pile up as zombies.
                  std::thread::spawn(move || {
                      let _ = child.wait();
                  });
                  return;
              }
          }
      }
  }

  /// Which notifier the binary should build.
  ///
  /// Split out from `build` so the decision is a pure function with a real test,
  /// rather than an untestable branch inside `main`.
  #[derive(Clone, Copy, PartialEq, Eq, Debug)]
  pub enum NotifierChoice {
      Desktop { sound: bool },
      Null,
  }

  impl NotifierChoice {
      /// `--no-notify` always wins; otherwise `[alert] sound` selects the variant.
      pub fn choose(no_notify: bool, sound: bool) -> Self {
          if no_notify {
              NotifierChoice::Null
          } else {
              NotifierChoice::Desktop { sound }
          }
      }

      pub fn build(self) -> Box<dyn Notifier> {
          match self {
              NotifierChoice::Desktop { sound } => Box::new(DesktopNotifier { sound }),
              NotifierChoice::Null => Box::new(NullNotifier),
          }
      }
  }
  ```

- [ ] **Step 5: Run and see it pass**

  ```bash
  cargo test -p agent-fleet notify_out
  ```

  Expected: `test result: ok. 8 passed; 1 ignored`. The ignored one is `real_desktop_notification`.

- [ ] **Step 6: MANUAL VERIFICATION — see the real popup**

  ```bash
  cargo test -p agent-fleet -- --ignored real_desktop_notification --nocapture
  ```

  Watch the screen and confirm all three things listed in the test's doc comment: the critical popup persists, the normal one expires, and the chime plays. This is the only check that the `notify-rust` call is actually correct — a recording fake cannot tell you the daemon accepted the urgency hint.

  If nothing appears, check a notification daemon is running (`ps -ef | grep -i notif`) and that `notify-send hello` works; the failure is environmental, not in this code.

- [ ] **Step 7: Commit**

  ```bash
  git add agent-fleet/Cargo.toml agent-fleet/src/notify_out.rs Cargo.lock
  git commit -m "Add DesktopNotifier over notify-rust and notifier selection"
  ```

---

### Task 3: The hook wire format and `agent-fleet hook-emit`

**Files:** `agent-fleet/src/hooks/mod.rs` (extend), `agent-fleet/src/hooks/emit.rs` (new)

**Interfaces:**

```
Consumes:  fleet_core::{HookKind, Millis}                   // Phase 1
           hooks::log::HookEventLog::path() -> PathBuf      // Phase 3
Produces:  pub struct WireEvent { session_id: String, kind: WireKind, at: Millis }
           pub enum WireKind { Notification, Stop }
           impl From<WireKind> for fleet_core::HookKind
           pub fn now_millis() -> Millis
           pub fn emit::build_line(stdin_json: &str, kind: WireKind, now: Millis) -> Option<String>
           pub fn emit::append_line(path: &Path, line: &str) -> anyhow::Result<()>
           pub fn emit::run(kind: WireKind, path: &Path, now: Millis) -> anyhow::Result<()>
```

- [ ] **Step 1: Reconcile with Phase 3 before writing anything**

  Open `agent-fleet/src/hooks/log.rs`. Find the struct `HookEventLog::drain` deserialises each line into.

  - If Phase 3 already declared an equivalent line struct, **delete `WireEvent` / `WireKind` from the code below and re-export Phase 3's instead**, adjusting the expected literals in this task's tests to match its field names and order. The writer must serialise exactly what the reader parses; two definitions of one format is the bug this step exists to prevent.
  - If Phase 3 parsed lines ad hoc (`Value` lookups rather than a struct), add `WireEvent` as written below and refactor `drain` to deserialise through it in Task 3 Step 6.

  Also check whether Phase 3 already provides a `now_millis` helper. If it does, skip it below and use theirs.

- [ ] **Step 2: Write the failing emitter tests**

  Create `agent-fleet/src/hooks/emit.rs`:

  ```rust
  //! The write end of the hook channel.
  //!
  //! Claude Code runs `agent-fleet hook-emit --kind <kind>` and hands us the hook
  //! payload as JSON on stdin. We pull `session_id` out of it, stamp the wall
  //! clock, and append one line to `events.jsonl`. That is the entire protocol:
  //! no socket, no port, no handshake (spec §4). Events queue on disk when the
  //! panel is down, and `tail -f` is a working debugger for the whole path.

  #[cfg(test)]
  mod tests {
      use super::*;

      /// A real Claude Code Stop payload, trimmed to the fields it actually sends.
      const REAL_PAYLOAD: &str = r#"{
        "session_id": "e5cc6d48-a8c9-4b17-b619-ef3065154ec3",
        "transcript_path": "/home/fxxx/.claude/projects/-home-fxxx-projects-x/e5cc6d48.jsonl",
        "cwd": "/home/fxxx/projects/x",
        "hook_event_name": "Stop",
        "stop_hook_active": false
      }"#;

      #[test]
      fn builds_one_line_from_a_real_hook_payload() {
          let line = build_line(REAL_PAYLOAD, WireKind::Stop, 1_784_453_115_035)
              .expect("payload carries a session_id");
          assert_eq!(
              line,
              r#"{"session_id":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3","kind":"stop","at":1784453115035}"#
          );
          assert!(!line.contains('\n'), "a line must never embed a newline");
      }

      #[test]
      fn the_notification_kind_serialises_lowercase() {
          let line = build_line(r#"{"session_id":"s"}"#, WireKind::Notification, 7).expect("ok");
          assert_eq!(line, r#"{"session_id":"s","kind":"notification","at":7}"#);
      }

      #[test]
      fn unknown_payload_fields_from_a_future_claude_code_are_ignored() {
          // Tolerant parsing (spec §10): the payload schema is not ours.
          let line = build_line(
              r#"{"session_id":"s","brand_new_field":{"nested":[1,2,3]}}"#,
              WireKind::Stop,
              1,
          );
          assert!(line.is_some());
      }

      #[test]
      fn unusable_payloads_produce_nothing_rather_than_an_error() {
          assert!(build_line("not json at all", WireKind::Stop, 1).is_none());
          assert!(build_line("", WireKind::Stop, 1).is_none());
          assert!(build_line(r#"{"cwd":"/tmp"}"#, WireKind::Stop, 1).is_none());
          assert!(build_line(r#"{"session_id":""}"#, WireKind::Stop, 1).is_none());
          assert!(build_line(r#"{"session_id":42}"#, WireKind::Stop, 1).is_none());
      }

      #[test]
      fn append_creates_the_state_dir_and_keeps_earlier_lines() {
          let dir = crate::hooks::tmpdir("emit-append");
          let path = dir.join("nested").join("events.jsonl");

          append_line(&path, "one").expect("first append");
          append_line(&path, "two").expect("second append");

          assert_eq!(
              std::fs::read_to_string(&path).expect("read back"),
              "one\ntwo\n"
          );
          std::fs::remove_dir_all(&dir).expect("cleanup");
      }

      #[test]
      fn a_line_round_trips_into_the_core_hook_type() {
          let line = build_line(REAL_PAYLOAD, WireKind::Notification, 99).expect("ok");
          let parsed: WireEvent = serde_json::from_str(&line).expect("our own output parses");
          assert_eq!(parsed.session_id, "e5cc6d48-a8c9-4b17-b619-ef3065154ec3");
          assert_eq!(parsed.at, 99);
          assert_eq!(
              fleet_core::HookKind::from(parsed.kind),
              fleet_core::HookKind::Notification
          );
      }
  }
  ```

- [ ] **Step 3: Run and see it fail**

  ```bash
  cargo test -p agent-fleet hooks::emit
  ```

  Expected: `cannot find function 'build_line' in this scope`, `cannot find type 'WireKind' in this scope`, `cannot find function 'tmpdir' in module 'crate::hooks'`, and `file not found for module 'emit'` until Step 4 registers it.

- [ ] **Step 4: Add the wire format and the test temp-dir helper to `hooks/mod.rs`**

  In `agent-fleet/src/hooks/mod.rs`, add `pub mod emit;` next to the existing `pub mod log;`, then append:

  ```rust
  use fleet_core::{HookKind, Millis};

  /// One line of `events.jsonl` — the entire hook channel.
  ///
  /// Writer: `hooks::emit` (Phase 5). Reader: `hooks::log::HookEventLog::drain`
  /// (Phase 3). Both sides go through this one struct so the format cannot drift
  /// between them.
  #[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
  pub struct WireEvent {
      pub session_id: String,
      pub kind: WireKind,
      pub at: Millis,
  }

  /// The wire spelling of `fleet_core::HookKind`. Kept separate so the on-disk
  /// format is pinned here rather than by a derive on a core type the core
  /// crate is not allowed to serialise.
  #[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
  #[serde(rename_all = "lowercase")]
  pub enum WireKind {
      Notification,
      Stop,
  }

  impl From<WireKind> for HookKind {
      fn from(w: WireKind) -> Self {
          match w {
              WireKind::Notification => HookKind::Notification,
              WireKind::Stop => HookKind::Stop,
          }
      }
  }

  /// Wall-clock milliseconds since the Unix epoch — the one place the binary
  /// converts `SystemTime` into the `Millis` the core speaks.
  pub fn now_millis() -> Millis {
      std::time::SystemTime::now()
          .duration_since(std::time::UNIX_EPOCH)
          .map(|d| d.as_millis() as Millis)
          .unwrap_or(0)
  }

  /// A unique scratch directory for filesystem tests. Hand-rolled per the plan's
  /// test conventions — no `tempfile` dependency.
  #[cfg(test)]
  pub(crate) fn tmpdir(tag: &str) -> std::path::PathBuf {
      use std::sync::atomic::{AtomicU32, Ordering};
      static N: AtomicU32 = AtomicU32::new(0);
      let dir = std::env::temp_dir().join(format!(
          "agent-fleet-{tag}-{}-{}",
          std::process::id(),
          N.fetch_add(1, Ordering::Relaxed)
      ));
      let _ = std::fs::remove_dir_all(&dir);
      std::fs::create_dir_all(&dir).expect("create temp dir");
      dir
  }
  ```

- [ ] **Step 5: Write the emitter**

  Insert above the test module in `agent-fleet/src/hooks/emit.rs`:

  ```rust
  use std::io::{Read, Write};
  use std::path::Path;

  use anyhow::Context;
  use fleet_core::Millis;

  use super::{WireEvent, WireKind};

  /// The stdin payload, reduced to the one field we need.
  ///
  /// Claude Code sends several more — `transcript_path`, `cwd`,
  /// `hook_event_name`, `stop_hook_active` — and serde ignores them. That is
  /// the tolerant-parsing rule: this schema belongs to another program.
  #[derive(serde::Deserialize)]
  struct HookInput {
      session_id: Option<String>,
  }

  /// Build the `events.jsonl` line for one hook invocation.
  ///
  /// `None` when the payload is unusable — malformed JSON, or no `session_id`.
  /// A hook that cannot identify its session has nothing to say, and there is no
  /// safe way to guess: writing a line without a session id would corrupt the
  /// roster rather than degrade it.
  pub fn build_line(stdin_json: &str, kind: WireKind, now: Millis) -> Option<String> {
      let input: HookInput = serde_json::from_str(stdin_json).ok()?;
      let session_id = input.session_id?;
      if session_id.is_empty() {
          return None;
      }
      serde_json::to_string(&WireEvent {
          session_id,
          kind,
          at: now,
      })
      .ok()
  }

  /// Append one line, creating the state directory if it does not exist.
  ///
  /// Opened `O_APPEND`, so hooks firing from several sessions at once interleave
  /// whole lines instead of corrupting each other.
  pub fn append_line(path: &Path, line: &str) -> anyhow::Result<()> {
      if let Some(parent) = path.parent() {
          std::fs::create_dir_all(parent)
              .with_context(|| format!("creating {}", parent.display()))?;
      }
      let mut f = std::fs::OpenOptions::new()
          .create(true)
          .append(true)
          .open(path)
          .with_context(|| format!("opening {}", path.display()))?;
      writeln!(f, "{line}").with_context(|| format!("appending to {}", path.display()))
  }

  /// `agent-fleet hook-emit --kind <notification|stop>`.
  ///
  /// Always `Ok(())`. A hook that exits non-zero surfaces as an error inside the
  /// user's Claude Code session, and a monitor must never inject noise into the
  /// work it is monitoring. Problems go to stderr and are dropped.
  pub fn run(kind: WireKind, path: &Path, now: Millis) -> anyhow::Result<()> {
      let mut buf = String::new();
      if std::io::stdin().read_to_string(&mut buf).is_err() {
          return Ok(());
      }
      let Some(line) = build_line(&buf, kind, now) else {
          return Ok(());
      };
      if let Err(e) = append_line(path, &line) {
          eprintln!("agent-fleet: hook-emit: {e:#}");
      }
      Ok(())
  }
  ```

- [ ] **Step 6: Run and see it pass**

  ```bash
  cargo test -p agent-fleet hooks::
  ```

  Expected: the six new `hooks::emit` tests pass, and every Phase 3 `hooks::log` test still passes. If a `hooks::log` test now fails, Step 1's reconciliation was wrong — fix the emitter to match the reader, never the other way round.

- [ ] **Step 7: Commit**

  ```bash
  git add agent-fleet/src/hooks/mod.rs agent-fleet/src/hooks/emit.rs
  git commit -m "Add hook wire format and the hook-emit writer"
  ```

---

### Task 4: `settings.json` plumbing — render, atomic write, ownership test

**Files:** `agent-fleet/Cargo.toml`, `agent-fleet/src/hooks/install.rs` (new), `agent-fleet/src/hooks/mod.rs` (add `pub mod install;`)

**Interfaces:**

```
Consumes:  serde_json (feature "preserve_order"), anyhow, fleet_core::Millis
Produces:  pub enum Outcome { Changed, Unchanged }
           pub struct Installer
           impl Installer {
               pub fn new(settings_path: PathBuf, exe: String, now: Millis) -> Self;
               pub fn for_current_exe() -> anyhow::Result<Self>;
               pub fn settings_path(&self) -> &Path;
               pub fn backup_path(&self) -> PathBuf;
           }
           fn render(map: &Map<String, Value>) -> anyhow::Result<Vec<u8>>
           fn write_atomic(path: &Path, bytes: &[u8]) -> anyhow::Result<()>
           fn sh_quote(path: &str) -> String
           fn is_ours(command: &str) -> bool
```

- [ ] **Step 1: Turn on `preserve_order`**

  In `agent-fleet/Cargo.toml`, replace the existing `serde_json` line with:

  ```toml
  serde_json = { version = "1.0.117", features = ["preserve_order"] }
  ```

  `1.0.117` is the floor because this task needs `Map::shift_remove`; `Map::remove` is a *swap*-remove under `preserve_order` and would silently scramble key order on uninstall. Task 6 has a test that catches exactly that.

- [ ] **Step 2: Write the failing plumbing tests**

  Create `agent-fleet/src/hooks/install.rs`:

  ```rust
  //! `install-hooks` / `uninstall-hooks`.
  //!
  //! This is the only place `agent-fleet` writes to `~/.claude` (spec §10), so it
  //! is written defensively: back up first, add only what is missing, write to a
  //! temp file in the same directory and rename, and never touch a key we did not
  //! put there. Each of those four properties has its own test below.

  #[cfg(test)]
  mod tests {
      use super::*;
      use crate::hooks::tmpdir;

      /// A copy of the real `~/.claude/settings.json` from the target machine,
      /// with the token value redacted. The *shape* is what matters: an `env`
      /// block, `permissions`, `model`, a `hooks.PreToolUse` entry that is
      /// emphatically not ours, a large `enabledPlugins` map, and a tail of
      /// unrelated scalar keys.
      const REAL_SETTINGS: &str = r#"{
    "env": {
      "GITHUB_PERSONAL_ACCESS_TOKEN": "ghp_REDACTED_FIXTURE_VALUE_00000000"
    },
    "permissions": {
      "defaultMode": "auto"
    },
    "model": "opus[1m]",
    "hooks": {
      "PreToolUse": [
        {
          "matcher": "Bash",
          "hooks": [
            {
              "type": "command",
              "command": "rtk hook claude"
            }
          ]
        }
      ]
    },
    "enabledPlugins": {
      "context7@claude-plugins-official": true,
      "code-simplifier@claude-plugins-official": true,
      "gopls-lsp@claude-plugins-official": true,
      "github@claude-plugins-official": true,
      "frontend-design@claude-plugins-official": true,
      "superpowers@claude-plugins-official": true,
      "code-review@claude-plugins-official": true,
      "playwright@claude-plugins-official": true,
      "chrome-devtools-mcp@claude-plugins-official": true,
      "firebase@claude-plugins-official": true,
      "vercel@claude-plugins-official": true,
      "ralph-loop@claude-plugins-official": true,
      "rust-analyzer-lsp@claude-plugins-official": true
    },
    "effortLevel": "xhigh",
    "tui": "fullscreen",
    "skipDangerousModePermissionPrompt": true,
    "skipWorkflowUsageWarning": true,
    "theme": "dark",
    "agentPushNotifEnabled": true,
    "skipAutoPermissionPrompt": true
  }
  "#;

      const EXE: &str = "/opt/agent-fleet/bin/agent-fleet";

      /// A tmpdir seeded with the real-shape fixture, plus an `Installer`
      /// pointed at it with a fixed clock.
      fn fixture(tag: &str) -> (std::path::PathBuf, Installer) {
          let dir = tmpdir(tag);
          let path = dir.join("settings.json");
          std::fs::write(&path, REAL_SETTINGS).expect("write fixture");
          let inst = Installer::new(path.clone(), EXE.to_string(), 1_784_453_115_035);
          (path, inst)
      }

      #[test]
      fn rewriting_an_untouched_settings_file_is_byte_for_byte_identical() {
          // This is the property every preservation assertion in this module
          // rests on. If it fails, serde_json's "preserve_order" feature is off.
          let value: serde_json::Value =
              serde_json::from_str(REAL_SETTINGS).expect("fixture parses");
          let serde_json::Value::Object(map) = value else {
              panic!("fixture is an object");
          };
          assert_eq!(
              String::from_utf8(render(&map).expect("render")).expect("utf8"),
              REAL_SETTINGS,
              "the writer must reproduce an untouched settings.json exactly"
          );
      }

      #[test]
      fn the_atomic_write_preserves_permissions_and_leaves_no_temp_file() {
          use std::os::unix::fs::PermissionsExt;
          let dir = tmpdir("atomic-write");
          let path = dir.join("settings.json");
          std::fs::write(&path, b"{}\n").expect("seed");
          std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
              .expect("chmod");

          write_atomic(&path, b"{\"a\":1}\n").expect("atomic write");

          assert_eq!(std::fs::read(&path).expect("read"), b"{\"a\":1}\n");
          assert_eq!(
              std::fs::metadata(&path).expect("stat").permissions().mode() & 0o777,
              0o600,
              "settings.json holds a token on the real machine; its mode must survive"
          );

          let leftovers: Vec<String> = std::fs::read_dir(&dir)
              .expect("read dir")
              .filter_map(|e| e.ok())
              .map(|e| e.file_name().to_string_lossy().into_owned())
              .filter(|n| n.contains("tmp"))
              .collect();
          assert!(leftovers.is_empty(), "temp file left behind: {leftovers:?}");
      }

      #[test]
      fn the_backup_path_is_timestamped_next_to_the_original() {
          let (path, inst) = fixture("backup-path");
          assert_eq!(
              inst.backup_path(),
              path.with_file_name("settings.json.agent-fleet-bak.1784453115035")
          );
      }

      #[test]
      fn ordinary_paths_stay_unquoted_and_awkward_ones_get_quoted() {
          assert_eq!(sh_quote("/opt/agent-fleet/bin/agent-fleet"), EXE);
          assert_eq!(
              sh_quote("/home/my projects/agent-fleet"),
              "'/home/my projects/agent-fleet'"
          );
          assert_eq!(sh_quote("/it's/here"), r#"'/it'\''s/here'"#);
      }

      #[test]
      fn the_existing_rtk_hook_is_never_mistaken_for_one_of_ours() {
          assert!(!is_ours("rtk hook claude"));
          assert!(!is_ours("some-other-tool hook-emit --kind sessionstart"));
          assert!(is_ours("/opt/agent-fleet/bin/agent-fleet hook-emit --kind stop"));
          assert!(is_ours(
              "'/home/my projects/agent-fleet' hook-emit --kind notification"
          ));
      }
  }
  ```

  Add `pub mod install;` to `agent-fleet/src/hooks/mod.rs`.

- [ ] **Step 3: Run and see it fail**

  ```bash
  cargo test -p agent-fleet hooks::install
  ```

  Expected: `cannot find type 'Installer' in this scope`, `cannot find function 'render'`, `cannot find function 'write_atomic'`, `cannot find function 'sh_quote'`, `cannot find function 'is_ours'`.

- [ ] **Step 4: Write the plumbing**

  Insert above the test module in `agent-fleet/src/hooks/install.rs`:

  ```rust
  use std::path::{Path, PathBuf};

  use anyhow::{Context, Result, bail};
  use fleet_core::Millis;
  use serde_json::{Map, Value};

  /// The two hook events we install.
  ///
  /// `Notification` fires when Claude Code wants the user — a permission prompt
  /// or a question — which is the `Blocked` signal that does not exist on disk
  /// (spec §3). `Stop` fires when a turn ends, giving `Done` a precise edge
  /// instead of a `busy → idle` inference.
  const EVENTS: [(&str, &str); 2] = [("Notification", "notification"), ("Stop", "stop")];

  /// What one run did.
  ///
  /// `Unchanged` means **nothing was written at all** — no temp file, no rename,
  /// no backup. That is precisely what makes a second `install-hooks` produce a
  /// byte-identical file.
  #[derive(Clone, Copy, PartialEq, Eq, Debug)]
  pub enum Outcome {
      Changed,
      Unchanged,
  }

  pub struct Installer {
      settings_path: PathBuf,
      exe: String,
      now: Millis,
  }

  impl Installer {
      pub fn new(settings_path: PathBuf, exe: String, now: Millis) -> Self {
          Self {
              settings_path,
              exe,
              now,
          }
      }

      /// Production constructor: the real settings file, this binary's absolute
      /// path, and the wall clock. The absolute path matters — hooks run in an
      /// environment where `agent-fleet` may not be on `PATH`.
      pub fn for_current_exe() -> Result<Self> {
          let exe = std::env::current_exe().context("resolving the agent-fleet binary path")?;
          let home = std::env::var("HOME").context("HOME is not set")?;
          Ok(Self::new(
              PathBuf::from(home).join(".claude").join("settings.json"),
              exe.display().to_string(),
              super::now_millis(),
          ))
      }

      pub fn settings_path(&self) -> &Path {
          &self.settings_path
      }

      /// Timestamped, so a later install never clobbers an earlier backup.
      pub fn backup_path(&self) -> PathBuf {
          let name = self
              .settings_path
              .file_name()
              .map(|n| n.to_string_lossy().into_owned())
              .unwrap_or_else(|| "settings.json".to_string());
          self.settings_path
              .with_file_name(format!("{name}.agent-fleet-bak.{}", self.now))
      }

      fn command_for(&self, kind: &str) -> String {
          format!("{} hook-emit --kind {kind}", sh_quote(&self.exe))
      }

      /// Read and parse. A missing file is `Ok(None)` — installing into a fresh
      /// `~/.claude` is legitimate. Anything present that is not a JSON object is
      /// a hard error: better to do nothing than to overwrite a file we do not
      /// understand.
      fn read(&self) -> Result<Option<(Vec<u8>, Map<String, Value>)>> {
          let raw = match std::fs::read(&self.settings_path) {
              Ok(bytes) => bytes,
              Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
              Err(e) => {
                  return Err(e)
                      .with_context(|| format!("reading {}", self.settings_path.display()));
              }
          };
          let text = String::from_utf8(raw.clone())
              .with_context(|| format!("{} is not UTF-8", self.settings_path.display()))?;
          let value: Value = serde_json::from_str(&text).with_context(|| {
              format!(
                  "{} is not valid JSON — refusing to touch it",
                  self.settings_path.display()
              )
          })?;
          match value {
              Value::Object(map) => Ok(Some((raw, map))),
              _ => bail!(
                  "{} is not a JSON object — refusing to touch it",
                  self.settings_path.display()
              ),
          }
      }
  }

  /// Serialise back out.
  ///
  /// Two-space indent plus a trailing newline is exactly what Claude Code itself
  /// writes, so on a settings file it has already touched this is a byte-for-byte
  /// no-op — which is what lets the tests below assert bytes rather than
  /// structure. Key order survives because `serde_json` is built with
  /// `preserve_order`.
  fn render(map: &Map<String, Value>) -> Result<Vec<u8>> {
      let mut out = serde_json::to_vec_pretty(&Value::Object(map.clone()))
          .context("serialising settings.json")?;
      out.push(b'\n');
      Ok(out)
  }

  /// Temp-file-and-rename, in the same directory so the rename is atomic on the
  /// same filesystem. Never a truncating in-place write: a crash mid-write would
  /// leave the user with no settings at all.
  fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
      let dir = path.parent().unwrap_or_else(|| Path::new("."));
      std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;

      let stem = path
          .file_name()
          .map(|n| n.to_string_lossy().into_owned())
          .unwrap_or_else(|| "settings.json".to_string());
      let tmp = path.with_file_name(format!(".{stem}.agent-fleet.tmp.{}", std::process::id()));

      {
          use std::io::Write;
          let mut f =
              std::fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
          f.write_all(bytes)
              .with_context(|| format!("writing {}", tmp.display()))?;
          f.sync_all()
              .with_context(|| format!("flushing {}", tmp.display()))?;
      }

      // Carry the original mode across. On the target machine settings.json is
      // mode 600 and holds a GitHub token; a rewrite must not widen it.
      if let Ok(meta) = std::fs::metadata(path) {
          let _ = std::fs::set_permissions(&tmp, meta.permissions());
      }

      std::fs::rename(&tmp, path).map_err(|e| {
          let _ = std::fs::remove_file(&tmp);
          anyhow::Error::new(e).context(format!(
              "renaming {} onto {}",
              tmp.display(),
              path.display()
          ))
      })
  }

  /// Quote a path for the shell Claude Code runs hook commands through.
  /// Left bare when it cannot possibly need quoting — the common case, and it
  /// keeps the written file readable.
  fn sh_quote(path: &str) -> String {
      let safe = !path.is_empty()
          && path.bytes().all(|b| {
              b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b'+' | b'=' | b':' | b',')
          });
      if safe {
          path.to_string()
      } else {
          format!("'{}'", path.replace('\'', r"'\''"))
      }
  }

  /// Is this hook entry one of ours?
  ///
  /// Matched on the command text rather than on a marker key, because Claude Code
  /// owns this schema and may reject fields it does not recognise. Matching the
  /// `hook-emit --kind <ours>` invocation rather than the binary path means a
  /// moved or renamed binary is still recognised — and `rtk hook claude` is not.
  fn is_ours(command: &str) -> bool {
      command.contains("hook-emit --kind notification") || command.contains("hook-emit --kind stop")
  }
  ```

- [ ] **Step 5: Run and see it pass**

  ```bash
  cargo test -p agent-fleet hooks::install
  ```

  Expected: `test result: ok. 5 passed`. If `rewriting_an_untouched_settings_file_is_byte_for_byte_identical` fails, re-check Step 1 — `preserve_order` is not enabled.

- [ ] **Step 6: Commit**

  ```bash
  git add agent-fleet/Cargo.toml Cargo.lock agent-fleet/src/hooks/mod.rs agent-fleet/src/hooks/install.rs
  git commit -m "Add settings.json render, atomic write, and entry identification"
  ```

---

### Task 5: `install-hooks` — additive, idempotent, backed up, non-destructive

**Files:** `agent-fleet/src/hooks/install.rs`

**Interfaces:**

```
Consumes:  Installer::{read, command_for, backup_path}, render, write_atomic, is_ours  // Task 4
Produces:  impl Installer { pub fn install(&self) -> anyhow::Result<Outcome> }
           fn entry_object<'a>(map: &'a mut Map<String, Value>, key: &str)
               -> anyhow::Result<&'a mut Map<String, Value>>
           fn upsert_event(hooks: &mut Map<String, Value>, event: &str, want: &str)
               -> anyhow::Result<bool>
```

- [ ] **Step 1: Write the failing install tests — one per safety requirement**

  Add to the `mod tests` block in `agent-fleet/src/hooks/install.rs`:

  ```rust
      #[test]
      fn install_adds_a_notification_and_a_stop_hook() {
          let (path, inst) = fixture("install-adds");
          assert_eq!(inst.install().expect("install"), Outcome::Changed);

          let after: serde_json::Value =
              serde_json::from_str(&std::fs::read_to_string(&path).expect("read"))
                  .expect("parse");
          for (event, kind) in EVENTS {
              let entry = &after["hooks"][event][0]["hooks"][0];
              assert_eq!(entry["type"], "command");
              assert_eq!(
                  entry["command"],
                  serde_json::json!(format!("{EXE} hook-emit --kind {kind}"))
              );
          }
      }

      // ---- SAFETY REQUIREMENT: idempotence ----
      #[test]
      fn a_second_install_writes_nothing_and_leaves_the_file_byte_identical() {
          let (path, inst) = fixture("install-idempotent");

          assert_eq!(inst.install().expect("first install"), Outcome::Changed);
          let after_first = std::fs::read(&path).expect("read after first");

          assert_eq!(
              inst.install().expect("second install"),
              Outcome::Unchanged,
              "a second install must find nothing to do"
          );
          let after_second = std::fs::read(&path).expect("read after second");

          assert_eq!(
              after_first, after_second,
              "install-hooks must be byte-for-byte idempotent"
          );

          let backups: Vec<String> = std::fs::read_dir(path.parent().expect("parent"))
              .expect("read dir")
              .filter_map(|e| e.ok())
              .map(|e| e.file_name().to_string_lossy().into_owned())
              .filter(|n| n.contains("agent-fleet-bak"))
              .collect();
          assert_eq!(
              backups.len(),
              1,
              "the no-op run must not write a second backup, got {backups:?}"
          );
      }

      // ---- SAFETY REQUIREMENT: backup before writing ----
      #[test]
      fn install_backs_up_the_original_bytes_before_writing() {
          let (path, inst) = fixture("install-backup");
          inst.install().expect("install");

          assert_eq!(
              std::fs::read_to_string(inst.backup_path()).expect("backup exists"),
              REAL_SETTINGS,
              "the backup must be the original file, byte for byte"
          );
          assert_ne!(
              std::fs::read_to_string(&path).expect("read"),
              REAL_SETTINGS,
              "and the live file must actually have changed"
          );
      }

      // ---- SAFETY REQUIREMENT: preserve every unrelated key ----
      #[test]
      fn install_preserves_every_unrelated_key_byte_for_byte() {
          let (path, inst) = fixture("install-preserves");
          inst.install().expect("install");
          let after = std::fs::read_to_string(&path).expect("read");

          // Everything textually before the "hooks" block, and everything after
          // it, must be untouched bytes.
          let head_end = REAL_SETTINGS
              .find("  \"hooks\": {")
              .expect("fixture has a hooks block");
          assert!(
              after.starts_with(&REAL_SETTINGS[..head_end]),
              "text before \"hooks\" changed"
          );

          let tail_start = REAL_SETTINGS
              .find("  \"enabledPlugins\": {")
              .expect("fixture has enabledPlugins");
          assert!(
              after.ends_with(&REAL_SETTINGS[tail_start..]),
              "text after \"hooks\" changed"
          );

          // And structurally, so a reformat cannot hide a loss.
          let before: serde_json::Value =
              serde_json::from_str(REAL_SETTINGS).expect("parse fixture");
          let parsed: serde_json::Value = serde_json::from_str(&after).expect("parse result");
          for key in [
              "env",
              "permissions",
              "model",
              "enabledPlugins",
              "effortLevel",
              "tui",
              "skipDangerousModePermissionPrompt",
              "skipWorkflowUsageWarning",
              "theme",
              "agentPushNotifEnabled",
              "skipAutoPermissionPrompt",
          ] {
              assert_eq!(parsed[key], before[key], "key {key} was modified");
          }

          let keys = |v: &serde_json::Value| -> Vec<String> {
              v.as_object()
                  .map(|o| o.keys().cloned().collect())
                  .unwrap_or_default()
          };
          assert_eq!(
              keys(&parsed),
              keys(&before),
              "top-level key order must not change"
          );
      }

      // ---- SAFETY REQUIREMENT: do not disturb the pre-existing rtk hook ----
      #[test]
      fn install_leaves_the_existing_rtk_pretooluse_entry_untouched() {
          let (path, inst) = fixture("install-rtk");
          inst.install().expect("install");

          let before: serde_json::Value =
              serde_json::from_str(REAL_SETTINGS).expect("parse fixture");
          let after: serde_json::Value =
              serde_json::from_str(&std::fs::read_to_string(&path).expect("read"))
                  .expect("parse");

          assert_eq!(after["hooks"]["PreToolUse"], before["hooks"]["PreToolUse"]);
          assert_eq!(
              after["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
              "rtk hook claude"
          );
          assert_eq!(after["hooks"]["PreToolUse"][0]["matcher"], "Bash");

          let order: Vec<&str> = after["hooks"]
              .as_object()
              .expect("hooks object")
              .keys()
              .map(String::as_str)
              .collect();
          assert_eq!(
              order,
              ["PreToolUse", "Notification", "Stop"],
              "ours must be appended after what was already there"
          );
      }

      #[test]
      fn install_repoints_an_entry_left_by_an_older_binary_path() {
          let (path, inst) = fixture("install-repoint");
          Installer::new(path.clone(), "/old/place/agent-fleet".to_string(), 1)
              .install()
              .expect("install from the old path");

          assert_eq!(inst.install().expect("reinstall"), Outcome::Changed);

          let after: serde_json::Value =
              serde_json::from_str(&std::fs::read_to_string(&path).expect("read"))
                  .expect("parse");
          assert_eq!(
              after["hooks"]["Stop"][0]["hooks"][0]["command"],
              serde_json::json!(format!("{EXE} hook-emit --kind stop"))
          );
          assert_eq!(
              after["hooks"]["Stop"].as_array().expect("array").len(),
              1,
              "repointing rewrites in place; it must not add a duplicate"
          );
      }

      #[test]
      fn install_into_a_fresh_claude_dir_creates_the_file_and_backs_nothing_up() {
          let dir = tmpdir("install-fresh");
          let path = dir.join("settings.json");
          let inst = Installer::new(path.clone(), EXE.to_string(), 42);

          assert_eq!(inst.install().expect("install"), Outcome::Changed);

          let after: serde_json::Value =
              serde_json::from_str(&std::fs::read_to_string(&path).expect("read"))
                  .expect("parse");
          assert_eq!(after["hooks"]["Notification"][0]["hooks"][0]["type"], "command");
          assert!(
              !inst.backup_path().exists(),
              "nothing existed, so there was nothing to back up"
          );
      }

      #[test]
      fn install_refuses_to_touch_a_file_it_cannot_parse() {
          let dir = tmpdir("install-garbage");
          let path = dir.join("settings.json");
          std::fs::write(&path, "{ this is not json").expect("write garbage");
          let inst = Installer::new(path.clone(), EXE.to_string(), 1);

          assert!(
              inst.install().is_err(),
              "unparseable settings must be an error, never a rewrite"
          );
          assert_eq!(
              std::fs::read_to_string(&path).expect("read"),
              "{ this is not json",
              "and the file must be exactly as it was"
          );
      }
  ```

- [ ] **Step 2: Run and see it fail**

  ```bash
  cargo test -p agent-fleet hooks::install
  ```

  Expected: `no method named 'install' found for struct 'Installer'`, repeated across the eight new tests.

- [ ] **Step 3: Write `install` and its two helpers**

  Add to `agent-fleet/src/hooks/install.rs`. First, inside `impl Installer`:

  ```rust
      /// Add our two hook entries.
      ///
      /// Idempotent: an entry already present and already pointing at this binary
      /// is left exactly as it is, so a second run finds nothing to do and writes
      /// nothing — not even a backup.
      pub fn install(&self) -> Result<Outcome> {
          let (original, mut map) = match self.read()? {
              Some((raw, map)) => (Some(raw), map),
              None => (None, Map::new()),
          };

          let mut changed = false;
          {
              let hooks = entry_object(&mut map, "hooks")?;
              for (event, kind) in EVENTS {
                  let want = self.command_for(kind);
                  if upsert_event(hooks, event, &want)? {
                      changed = true;
                  }
              }
          }

          if !changed {
              return Ok(Outcome::Unchanged);
          }

          if let Some(bytes) = &original {
              std::fs::write(self.backup_path(), bytes).with_context(|| {
                  format!("writing backup {}", self.backup_path().display())
              })?;
          }
          write_atomic(&self.settings_path, &render(&map)?)?;
          Ok(Outcome::Changed)
      }
  ```

  Then, as free functions in the module:

  ```rust
  /// Borrow `map[key]` as an object, creating an empty one if absent.
  ///
  /// Refuses to convert a value of the wrong type — silently replacing whatever
  /// the user had there is exactly the damage this command must not do.
  fn entry_object<'a>(
      map: &'a mut Map<String, Value>,
      key: &str,
  ) -> Result<&'a mut Map<String, Value>> {
      let slot = map
          .entry(key.to_string())
          .or_insert_with(|| Value::Object(Map::new()));
      match slot {
          Value::Object(o) => Ok(o),
          other => bail!("expected \"{key}\" to be an object, found {}", type_name(other)),
      }
  }

  /// Ensure `hooks[event]` contains our command exactly once.
  ///
  /// Returns whether anything changed. Three cases: already correct → `false`;
  /// present but pointing somewhere else, because the binary moved → rewritten in
  /// place; absent → appended *after* whatever is already there.
  ///
  /// No `matcher` key is written. Matchers select tools, and `Notification` and
  /// `Stop` are not tool events — adding one would be noise at best and a
  /// validation error at worst.
  fn upsert_event(hooks: &mut Map<String, Value>, event: &str, want: &str) -> Result<bool> {
      let slot = hooks
          .entry(event.to_string())
          .or_insert_with(|| Value::Array(Vec::new()));
      let Value::Array(entries) = slot else {
          bail!(
              "expected \"hooks.{event}\" to be an array, found {}",
              type_name(slot)
          );
      };

      for entry in entries.iter_mut() {
          let Some(inner) = entry.get_mut("hooks").and_then(Value::as_array_mut) else {
              continue;
          };
          for item in inner.iter_mut() {
              let Value::Object(obj) = item else { continue };
              let Some(cmd) = obj.get("command").and_then(Value::as_str).map(str::to_string) else {
                  continue;
              };
              if !is_ours(&cmd) {
                  continue;
              }
              if cmd == want {
                  return Ok(false);
              }
              obj.insert("command".to_string(), Value::String(want.to_string()));
              return Ok(true);
          }
      }

      entries.push(serde_json::json!({
          "hooks": [ { "type": "command", "command": want } ]
      }));
      Ok(true)
  }

  fn type_name(v: &Value) -> &'static str {
      match v {
          Value::Null => "null",
          Value::Bool(_) => "a boolean",
          Value::Number(_) => "a number",
          Value::String(_) => "a string",
          Value::Array(_) => "an array",
          Value::Object(_) => "an object",
      }
  }
  ```

- [ ] **Step 4: Run and see it pass**

  ```bash
  cargo test -p agent-fleet hooks::install
  ```

  Expected: `test result: ok. 13 passed`.

- [ ] **Step 5: Commit**

  ```bash
  git add agent-fleet/src/hooks/install.rs
  git commit -m "Add idempotent, backed-up, non-destructive install-hooks"
  ```

---

### Task 6: `uninstall-hooks` — removes only what install added

**Files:** `agent-fleet/src/hooks/install.rs`

**Interfaces:**

```
Consumes:  Installer::read, render, write_atomic, is_ours, EVENTS   // Tasks 4, 5
Produces:  impl Installer { pub fn uninstall(&self) -> anyhow::Result<Outcome> }
```

- [ ] **Step 1: Write the failing uninstall tests**

  Add to the `mod tests` block in `agent-fleet/src/hooks/install.rs`:

  ```rust
      // ---- SAFETY REQUIREMENT: remove ONLY what install added ----
      #[test]
      fn uninstall_removes_our_entries_and_nothing_else() {
          let (path, inst) = fixture("uninstall-only-ours");
          inst.install().expect("install");
          assert_eq!(inst.uninstall().expect("uninstall"), Outcome::Changed);

          let after: serde_json::Value =
              serde_json::from_str(&std::fs::read_to_string(&path).expect("read"))
                  .expect("parse");

          assert!(
              after["hooks"].get("Notification").is_none(),
              "our Notification hook must be gone"
          );
          assert!(
              after["hooks"].get("Stop").is_none(),
              "our Stop hook must be gone"
          );
          assert_eq!(
              after["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
              "rtk hook claude",
              "the pre-existing rtk entry must survive untouched"
          );
          assert_eq!(after["hooks"]["PreToolUse"][0]["matcher"], "Bash");
      }

      #[test]
      fn install_then_uninstall_restores_the_original_bytes() {
          let (path, inst) = fixture("uninstall-roundtrip");
          inst.install().expect("install");
          inst.uninstall().expect("uninstall");
          assert_eq!(
              std::fs::read_to_string(&path).expect("read"),
              REAL_SETTINGS,
              "the round trip must be lossless"
          );
      }

      #[test]
      fn uninstall_keeps_a_users_own_stop_hook() {
          let dir = tmpdir("uninstall-user-stop");
          let path = dir.join("settings.json");
          std::fs::write(
              &path,
              "{\n  \"hooks\": {\n    \"Stop\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"say done\"\n          }\n        ]\n      }\n    ]\n  }\n}\n",
          )
          .expect("write");
          let inst = Installer::new(path.clone(), EXE.to_string(), 5);
          inst.install().expect("install");

          let mid: serde_json::Value =
              serde_json::from_str(&std::fs::read_to_string(&path).expect("read"))
                  .expect("parse");
          assert_eq!(
              mid["hooks"]["Stop"].as_array().expect("array").len(),
              2,
              "ours is appended alongside the user's, never merged into it"
          );

          inst.uninstall().expect("uninstall");
          let after: serde_json::Value =
              serde_json::from_str(&std::fs::read_to_string(&path).expect("read"))
                  .expect("parse");
          let stop = after["hooks"]["Stop"].as_array().expect("array");
          assert_eq!(stop.len(), 1);
          assert_eq!(stop[0]["hooks"][0]["command"], "say done");
      }

      #[test]
      fn uninstall_does_not_reorder_the_surviving_hook_events() {
          // Ours is deliberately FIRST, with two unrelated events after it.
          // serde_json's Map::remove is a *swap*-remove under preserve_order and
          // would leave these as [SessionStart, PreToolUse]. shift_remove must be
          // used instead.
          let dir = tmpdir("uninstall-order");
          let path = dir.join("settings.json");
          std::fs::write(
              &path,
              "{\n  \"hooks\": {\n    \"Notification\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"/opt/agent-fleet/bin/agent-fleet hook-emit --kind notification\"\n          }\n        ]\n      }\n    ],\n    \"PreToolUse\": [],\n    \"SessionStart\": []\n  }\n}\n",
          )
          .expect("write");
          let inst = Installer::new(path.clone(), EXE.to_string(), 5);
          inst.uninstall().expect("uninstall");

          let after: serde_json::Value =
              serde_json::from_str(&std::fs::read_to_string(&path).expect("read"))
                  .expect("parse");
          let order: Vec<&str> = after["hooks"]
              .as_object()
              .expect("hooks object")
              .keys()
              .map(String::as_str)
              .collect();
          assert_eq!(order, ["PreToolUse", "SessionStart"]);
      }

      #[test]
      fn uninstall_on_a_file_we_never_touched_writes_nothing() {
          let (path, inst) = fixture("uninstall-noop");
          assert_eq!(inst.uninstall().expect("uninstall"), Outcome::Unchanged);
          assert_eq!(std::fs::read_to_string(&path).expect("read"), REAL_SETTINGS);
          assert!(
              !inst.backup_path().exists(),
              "a no-op must not write a backup"
          );
      }

      #[test]
      fn uninstall_on_a_missing_file_is_a_quiet_no_op() {
          let dir = tmpdir("uninstall-missing");
          let inst = Installer::new(dir.join("settings.json"), EXE.to_string(), 5);
          assert_eq!(inst.uninstall().expect("uninstall"), Outcome::Unchanged);
      }
  ```

- [ ] **Step 2: Run and see it fail**

  ```bash
  cargo test -p agent-fleet hooks::install
  ```

  Expected: `no method named 'uninstall' found for struct 'Installer'`, six times.

- [ ] **Step 3: Write `uninstall`**

  Add inside `impl Installer` in `agent-fleet/src/hooks/install.rs`:

  ```rust
      /// Remove only the entries `install` added.
      ///
      /// Anything else in `hooks` — the user's own `Stop` hook, the pre-existing
      /// `PreToolUse` / `rtk hook claude` entry — is untouched. Containers that
      /// we emptied are removed as well, so install-then-uninstall returns the
      /// file to its original bytes rather than leaving empty scaffolding behind.
      ///
      /// `shift_remove`, not `remove`: under `preserve_order` the latter is a
      /// swap-remove and would scramble the order of the surviving events.
      pub fn uninstall(&self) -> Result<Outcome> {
          let Some((original, mut map)) = self.read()? else {
              return Ok(Outcome::Unchanged);
          };

          let mut changed = false;
          let hooks_now_empty = {
              let Some(Value::Object(hooks)) = map.get_mut("hooks") else {
                  return Ok(Outcome::Unchanged);
              };

              for (event, _) in EVENTS {
                  let mut event_now_empty = false;
                  if let Some(Value::Array(entries)) = hooks.get_mut(event) {
                      for entry in entries.iter_mut() {
                          let Some(inner) = entry.get_mut("hooks").and_then(Value::as_array_mut)
                          else {
                              continue;
                          };
                          let before = inner.len();
                          inner.retain(|item| {
                              item.get("command")
                                  .and_then(Value::as_str)
                                  .map(|cmd| !is_ours(cmd))
                                  .unwrap_or(true)
                          });
                          if inner.len() != before {
                              changed = true;
                          }
                      }
                      // An entry whose command list we just emptied was ours alone.
                      entries.retain(|entry| match entry.get("hooks") {
                          Some(Value::Array(inner)) => !inner.is_empty(),
                          _ => true,
                      });
                      event_now_empty = entries.is_empty();
                  }
                  if event_now_empty {
                      hooks.shift_remove(event);
                  }
              }

              hooks.is_empty()
          };

          if hooks_now_empty {
              map.shift_remove("hooks");
          }

          if !changed {
              return Ok(Outcome::Unchanged);
          }

          std::fs::write(self.backup_path(), &original)
              .with_context(|| format!("writing backup {}", self.backup_path().display()))?;
          write_atomic(&self.settings_path, &render(&map)?)?;
          Ok(Outcome::Changed)
      }
  ```

- [ ] **Step 4: Run and see it pass**

  ```bash
  cargo test -p agent-fleet hooks::install
  ```

  Expected: `test result: ok. 19 passed`.

  Sanity check the swap-remove trap deliberately: change `hooks.shift_remove(event)` to `hooks.remove(event)`, re-run, and confirm `uninstall_does_not_reorder_the_surviving_hook_events` fails with `["SessionStart", "PreToolUse"]`. Then change it back.

- [ ] **Step 5: Commit**

  ```bash
  git add agent-fleet/src/hooks/install.rs
  git commit -m "Add uninstall-hooks removing only agent-fleet's own entries"
  ```

---

### Task 7: Wire the CLI and the watch loop

**Files:** `agent-fleet/src/main.rs`

**Interfaces:**

```
Consumes:  notify_out::{NotifierChoice, dispatch}       // Tasks 1, 2
           hooks::{emit, install::{Installer, Outcome}, now_millis, WireKind}  // Tasks 3-6
           hooks::log::HookEventLog::path()             // Phase 3
           config::Config::{load, alert, thresholds}    // Phase 1
           run_watch, run_focus                         // Phases 3, 4
Produces:  pub enum Command { Watch { no_notify: bool }, Focus { pid: u32 },
                              HookEmit { kind: WireKind }, InstallHooks,
                              UninstallHooks, Help }
           pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Command, String>
```

> **Note on argument parsing.** The plan's Tech Stack lists no `clap`, so the code below is hand-rolled and matches `std::env::args()`. If Phases 3–4 introduced `clap` after all, add these as `clap` subcommands with the identical names and flags — `hook-emit --kind <notification|stop>`, `install-hooks`, `uninstall-hooks`, `watch --no-notify` — and skip `parse_args` and its tests. The names are load-bearing: `install-hooks` writes them into `settings.json`.

- [ ] **Step 1: Write the failing argument-parsing tests**

  Add to `agent-fleet/src/main.rs` (creating the test module if Phase 3 did not leave one):

  ```rust
  #[cfg(test)]
  mod cli_tests {
      use super::*;
      use crate::hooks::WireKind;

      fn parse(args: &[&str]) -> Result<Command, String> {
          parse_args(args.iter().map(|s| s.to_string()))
      }

      #[test]
      fn watch_notifies_by_default_and_no_notify_turns_it_off() {
          assert_eq!(parse(&["watch"]), Ok(Command::Watch { no_notify: false }));
          assert_eq!(
              parse(&["watch", "--no-notify"]),
              Ok(Command::Watch { no_notify: true })
          );
      }

      #[test]
      fn hook_emit_requires_a_known_kind() {
          assert_eq!(
              parse(&["hook-emit", "--kind", "stop"]),
              Ok(Command::HookEmit {
                  kind: WireKind::Stop
              })
          );
          assert_eq!(
              parse(&["hook-emit", "--kind", "notification"]),
              Ok(Command::HookEmit {
                  kind: WireKind::Notification
              })
          );
          assert!(parse(&["hook-emit"]).is_err());
          assert!(parse(&["hook-emit", "--kind"]).is_err());
          assert!(parse(&["hook-emit", "--kind", "sessionstart"]).is_err());
      }

      #[test]
      fn the_hook_management_subcommands_parse() {
          assert_eq!(parse(&["install-hooks"]), Ok(Command::InstallHooks));
          assert_eq!(parse(&["uninstall-hooks"]), Ok(Command::UninstallHooks));
      }

      #[test]
      fn no_arguments_prints_usage_rather_than_failing() {
          assert_eq!(parse(&[]), Ok(Command::Help));
          assert_eq!(parse(&["--help"]), Ok(Command::Help));
      }

      #[test]
      fn an_unknown_command_is_an_error_not_a_default() {
          assert!(parse(&["wach"]).is_err());
          assert!(parse(&["watch", "--verbose"]).is_err());
      }

      #[test]
      fn the_installed_hook_command_names_a_subcommand_this_binary_actually_has() {
          // The exact string install-hooks writes into settings.json must round
          // trip back through our own parser, or the installed hook is a no-op.
          for kind in ["notification", "stop"] {
              let written = format!("/opt/agent-fleet/bin/agent-fleet hook-emit --kind {kind}");
              let argv: Vec<&str> = written.split(' ').skip(1).collect();
              assert!(
                  parse(&argv).is_ok(),
                  "installed hook command does not parse: {written}"
              );
          }
      }
  }
  ```

- [ ] **Step 2: Run and see it fail**

  ```bash
  cargo test -p agent-fleet cli_tests
  ```

  Expected: `cannot find type 'Command' in this scope`, `cannot find function 'parse_args' in this scope`.

- [ ] **Step 3: Write the parser, usage text, and command runners**

  Add to `agent-fleet/src/main.rs`:

  ```rust
  const USAGE: &str = "\
  agent-fleet — see at a glance which Claude Code session wants you

  USAGE:
      agent-fleet watch [--no-notify]     track sessions, print transitions, alert
      agent-fleet focus <pid>             raise the terminal window and tab for a session
      agent-fleet install-hooks           add Notification/Stop hooks to ~/.claude/settings.json
      agent-fleet uninstall-hooks         remove them again
      agent-fleet hook-emit --kind <k>    internal: run by the installed hooks
  ";

  /// The CLI surface. Phases 3 and 4 added `watch` and `focus`; Phase 5 adds the
  /// hook commands and `--no-notify`.
  #[derive(Clone, PartialEq, Eq, Debug)]
  pub enum Command {
      Watch { no_notify: bool },
      Focus { pid: u32 },
      HookEmit { kind: crate::hooks::WireKind },
      InstallHooks,
      UninstallHooks,
      Help,
  }

  pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Command, String> {
      use crate::hooks::WireKind;

      let mut it = args.into_iter();
      let sub = it.next().unwrap_or_default();
      match sub.as_str() {
          "watch" => {
              let mut no_notify = false;
              for a in it {
                  match a.as_str() {
                      "--no-notify" => no_notify = true,
                      other => return Err(format!("unknown option for watch: {other}")),
                  }
              }
              Ok(Command::Watch { no_notify })
          }
          "focus" => {
              let raw = it.next().ok_or_else(|| "focus needs a pid".to_string())?;
              let pid = raw
                  .parse::<u32>()
                  .map_err(|_| format!("not a pid: {raw}"))?;
              Ok(Command::Focus { pid })
          }
          "hook-emit" => {
              let mut kind = None;
              loop {
                  let Some(a) = it.next() else { break };
                  match a.as_str() {
                      "--kind" => {
                          kind = match it.next().as_deref() {
                              Some("notification") => Some(WireKind::Notification),
                              Some("stop") => Some(WireKind::Stop),
                              Some(other) => return Err(format!("unknown hook kind: {other}")),
                              None => return Err("--kind needs a value".to_string()),
                          };
                      }
                      other => return Err(format!("unknown option for hook-emit: {other}")),
                  }
              }
              kind.map(|kind| Command::HookEmit { kind })
                  .ok_or_else(|| "hook-emit needs --kind <notification|stop>".to_string())
          }
          "install-hooks" => Ok(Command::InstallHooks),
          "uninstall-hooks" => Ok(Command::UninstallHooks),
          "" | "-h" | "--help" | "help" => Ok(Command::Help),
          other => Err(format!("unknown command: {other}")),
      }
  }

  fn run_install() -> anyhow::Result<()> {
      let inst = crate::hooks::install::Installer::for_current_exe()?;
      match inst.install()? {
          crate::hooks::install::Outcome::Changed => {
              println!(
                  "Installed Notification and Stop hooks in {}",
                  inst.settings_path().display()
              );
              println!("Backed up the previous file to {}", inst.backup_path().display());
          }
          crate::hooks::install::Outcome::Unchanged => {
              println!(
                  "Hooks are already installed in {} — nothing to do.",
                  inst.settings_path().display()
              );
          }
      }
      println!();
      println!("Claude Code reads settings.json when a session starts, so this changes");
      println!("nothing for sessions already running. Restart them to get precise Blocked");
      println!("and Done events; sessions started from now on pick the hooks up on their own.");
      Ok(())
  }

  fn run_uninstall() -> anyhow::Result<()> {
      let inst = crate::hooks::install::Installer::for_current_exe()?;
      match inst.uninstall()? {
          crate::hooks::install::Outcome::Changed => {
              println!(
                  "Removed agent-fleet's hooks from {}",
                  inst.settings_path().display()
              );
              println!("Backed up the previous file to {}", inst.backup_path().display());
          }
          crate::hooks::install::Outcome::Unchanged => {
              println!(
                  "No agent-fleet hooks found in {}.",
                  inst.settings_path().display()
              );
          }
      }
      Ok(())
  }
  ```

  Replace the body of `fn main` with:

  ```rust
  fn main() -> anyhow::Result<()> {
      let cmd = match parse_args(std::env::args().skip(1)) {
          Ok(cmd) => cmd,
          Err(msg) => {
              eprintln!("agent-fleet: {msg}");
              eprint!("{USAGE}");
              std::process::exit(2);
          }
      };

      match cmd {
          Command::Help => {
              print!("{USAGE}");
              Ok(())
          }
          Command::Watch { no_notify } => run_watch(no_notify),
          Command::Focus { pid } => run_focus(pid),
          Command::HookEmit { kind } => crate::hooks::emit::run(
              kind,
              &crate::hooks::log::HookEventLog::path(),
              crate::hooks::now_millis(),
          ),
          Command::InstallHooks => run_install(),
          Command::UninstallHooks => run_uninstall(),
      }
  }
  ```

- [ ] **Step 4: Wire the notifier into the Phase 3 watch loop**

  In `agent-fleet/src/main.rs`, change `run_watch`'s signature to `fn run_watch(no_notify: bool) -> anyhow::Result<()>`, build the notifier once before the loop, and route the tick's effects through `dispatch`:

  ```rust
      let cfg = crate::config::Config::load();
      let thresholds = cfg.thresholds();
      let notifier = crate::notify_out::NotifierChoice::choose(no_notify, cfg.alert.sound).build();
  ```

  and inside the loop, replace whatever Phase 3 did with the effect vector:

  ```rust
          let effects = roster.tick(&facts, &thresholds, now);
          crate::notify_out::dispatch(&effects, &*notifier);
  ```

  Keep Phase 3's transition printing — it is what makes `watch` debuggable — and leave everything else in the loop as it is.

- [ ] **Step 5: Run and see it pass, then check the whole workspace is green**

  ```bash
  cargo test -p agent-fleet cli_tests
  cargo test --workspace
  cargo clippy --workspace -- -D warnings
  ```

  Expected: `test result: ok. 6 passed` for `cli_tests`, every earlier phase's tests still passing, and clippy silent.

- [ ] **Step 6: Smoke-test the wiring by hand, without touching `~/.claude`**

  ```bash
  cargo build -p agent-fleet
  echo '{"session_id":"smoke-test-0001","hook_event_name":"Stop"}' \
    | ./target/debug/agent-fleet hook-emit --kind stop
  tail -n 1 ~/.local/state/agent-fleet/events.jsonl
  ```

  Expected: a line of the form `{"session_id":"smoke-test-0001","kind":"stop","at":<13-digit ms>}`.

  Also confirm the failure path is silent and harmless — a hook must never break the session that ran it:

  ```bash
  echo 'not json' | ./target/debug/agent-fleet hook-emit --kind stop; echo "exit=$?"
  ```

  Expected: `exit=0`, and no new line appended.

- [ ] **Step 7: Commit**

  ```bash
  git add agent-fleet/src/main.rs
  git commit -m "Wire hook subcommands, --no-notify, and effect dispatch into the CLI"
  ```

---

### Task 8: MANUAL end-to-end — install, restart, watch the escalation fire

**Files:** none — this task changes no code. It is the acceptance test for the phase.

**Interfaces:**

```
Consumes:  the release binary, a real Claude Code session, a real notification daemon
Produces:  confidence that the hook channel, the escalation timers, and the
           settings.json edit all work outside a test harness
```

> Hooks are read when a session starts. Everything below depends on step 4 — a session that was already running when you installed will emit nothing, and that is not a bug.

- [ ] **Step 1: Build and take a safety copy**

  ```bash
  cargo build --release -p agent-fleet
  cp ~/.claude/settings.json /tmp/settings.before.json
  ```

  The safety copy is belt-and-braces; `install-hooks` writes its own timestamped backup. Keep it anyway — this is the user's live config.

- [ ] **Step 2: Install, and read the diff before trusting it**

  ```bash
  ./target/release/agent-fleet install-hooks
  diff /tmp/settings.before.json ~/.claude/settings.json
  ```

  Expected: the command prints where it installed, where it backed up, and the three-line restart notice. The diff shows **only** an added `"Notification"` and `"Stop"` block inside `"hooks"`, each holding one `{"type": "command", "command": "<abs path> hook-emit --kind …"}`. Nothing else appears — no reordered keys, no reformatting, no change to `env`, `permissions`, `enabledPlugins`, or the `PreToolUse` / `rtk hook claude` entry.

  ```bash
  stat -c '%a' ~/.claude/settings.json
  ```

  Expected: `600`. If it says anything wider, stop — the token in `env` has just been exposed and `write_atomic`'s permission copy is broken.

- [ ] **Step 3: Confirm idempotence against the real file**

  ```bash
  md5sum ~/.claude/settings.json
  ./target/release/agent-fleet install-hooks
  md5sum ~/.claude/settings.json
  ```

  Expected: identical checksums, and the second run reports "already installed — nothing to do."

- [ ] **Step 4: Start a fresh session and watch the hook channel**

  In terminal A:

  ```bash
  tail -f ~/.local/state/agent-fleet/events.jsonl
  ```

  In terminal B — a **new** Konsole tab, because existing sessions predate the hooks:

  ```bash
  cd ~/projects/agent-fleet && claude
  ```

  Ask it for something that needs a permission prompt. The moment the prompt appears, terminal A must show a `{"session_id":"…","kind":"notification","at":…}` line. If nothing appears, the hooks did not load — confirm you started a new session after step 2.

- [ ] **Step 5: Watch the escalation fire**

  In terminal C:

  ```bash
  ./target/release/agent-fleet watch
  ```

  Leave the permission prompt in terminal B **unanswered** and do not click anything.

  Expected, in order:
  - Immediately: `watch` prints the session moving to `Blocked`. **No popup** — the panel is the first line of defence and an instant popup is redundant (spec §8).
  - At roughly **t+30s**: a critical desktop notification titled `<session name> — Blocked`, body showing the current step, which stays on screen until dismissed.
  - At roughly **t+5m**, still unanswered and unacknowledged: exactly **one** further notification, then permanent silence. Wait another two minutes to confirm nothing more arrives.

- [ ] **Step 6: Confirm acknowledgment stops the escalation**

  Answer the prompt in terminal B and let the turn run to completion.

  Expected: a `{"kind":"stop",…}` line in terminal A, the session moves to `Done` in terminal C, and — if you leave it alone — a `— Done` notification about 30s later at normal urgency, which expires on its own. Click into that Konsole tab before the 30s elapses on a subsequent run and confirm **no** notification arrives: acknowledgment silenced it.

- [ ] **Step 7: Uninstall and confirm the file comes back exactly**

  ```bash
  ./target/release/agent-fleet uninstall-hooks
  diff /tmp/settings.before.json ~/.claude/settings.json && echo "IDENTICAL"
  grep -n 'rtk hook claude' ~/.claude/settings.json
  ```

  Expected: `diff` prints nothing and `IDENTICAL` appears — the round trip is lossless on the real file, not just on the fixture. `grep` still finds the `rtk hook claude` entry.

  Then run it once more:

  ```bash
  ./target/release/agent-fleet uninstall-hooks
  ```

  Expected: "No agent-fleet hooks found" and no new backup file.

- [ ] **Step 8: Reinstall for daily use, and finish the phase green**

  ```bash
  ./target/release/agent-fleet install-hooks
  cargo test --workspace
  cargo clippy --workspace -- -D warnings
  git add -A
  git commit -m "Complete Phase 5: notifications out, hooks in"
  ```

  Expected: both commands pass. Phase 5 is done when a session that finishes while you are looking elsewhere tells you so, 30 seconds later, without you having asked.
