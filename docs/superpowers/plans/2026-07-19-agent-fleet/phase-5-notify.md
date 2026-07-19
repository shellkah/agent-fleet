# agent-fleet Phase 5 — Notifications Out

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:subagent-driven-development` (recommended) or `superpowers:executing-plans`. Steps use `- [ ]`. Canonical types in [README.md](README.md). **Depends on Phases 1-3.**

> **⚠ Scope reduced — Tasks 3–6 are cut, do not build them.** This phase was
> originally "Notifications Out, Hooks In". Hooks are gone (spec §2 "Why hooks were
> cut"): once `status == "waiting"` was found, the layer bought one tick of latency
> on `Done` and nothing else, while being the only component that wrote to
> `~/.claude`. What survives is Tasks 1, 2, 7, and 8 — the notification seam and its
> wiring. Numbering is left intact so cross-references still resolve.

**Goal:** The escalation model built in Phase 1 and wired in Phase 3 finally reaches the user — a desktop notification fires at t+30s and, if still unacknowledged, once more at t+5m.

**Architecture:** One seam, shell-side. `notify_out` turns `Effect::Notify` / `Effect::Play` into popups and sound behind a `Notifier` trait, so every escalation *decision* stays testable in `fleet-core` against a recording fake, with no notification daemon anywhere near the test. The binary selects `DesktopNotifier` or `NullNotifier` at startup and `--no-notify` forces the latter. Nothing here writes to `~/.claude`, and nothing here is load-bearing for the six states: a build that skips this phase entirely still tracks and displays every session correctly — it just never interrupts you.

**Tech Stack:** Rust 2024, `notify-rust` 4, `anyhow`. `notify-rust` is the phase's only new crate.

---

## Cross-phase contracts

Read both before starting. Where either disagrees with anything written below it, the owner's version wins verbatim.

| Contract | Owner | This phase's obligation |
|---|---|---|
| `Notifier` trait | README canonical types | `fn notify(&self, title: &str, body: &str, urgent: bool)` is reproduced verbatim. Task 1 adds one **defaulted** `fn play(&self) {}` so `Effect::Play` has a destination; any impl written against the canonical one-method signature still compiles unchanged. |
| `fn watch() -> anyhow::Result<()>` | Phase 3 (Task 6) | The watch-loop entrypoint, and the only earlier-phase function this phase edits. Task 7 widens it in place to `watch(no_notify: bool)`, builds the notifier once above the loop, and adds a `dispatch` call inside it. It is not rewritten, and Phase 3's transition printing survives untouched. |

**Two contracts is the whole surface, and that is the shape of the phase.** Hooks were cut (spec §2), so nothing here defines a wire format, drains an event log, opens `~/.claude/settings.json`, or reaches for `serde_json` at all — the only new crate is `notify-rust`, and the only new seam is `Notifier`.

**`agent-fleet` is read-only on `~/.claude`, without exception** (README "Global constraints", spec §10). No task in this phase has a write path into that tree, and none may acquire one. Task 7 Step 7 and Task 8 Step 9 check the invariant against the real directory rather than assume it.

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

### Task 3: ~~The hook wire format and `agent-fleet hook-emit` (and Tasks 4–6)~~ — ✂ CUT, DO NOT BUILD

**Hooks were cut from v1** — see spec §2 "Why hooks were cut". These four built the hook wire format, `agent-fleet hook-emit`, `settings.json` plumbing, `install-hooks`, and `uninstall-hooks`. None of it ships: `agent-fleet` never writes to `~/.claude`.

Numbering is left intact so cross-references in neighbouring tasks still resolve.
Skip to Task 7.

---

### Task 7: Wire the CLI and the watch loop

**Files:** `agent-fleet/src/main.rs`, `agent-fleet/src/notify_out.rs`

**Interfaces:**

```
Consumes:  crate::notify_out::{NotifierChoice, dispatch}      // Tasks 1, 2
           agent_fleet::config::Config::{load, thresholds}    // Phase 1
           agent_fleet::config::AlertCfg::sound               // Phase 1
           watch()                                            // Phase 3 Task 6
           record(out: PathBuf, seconds: u64)                 // Phase 3 Task 7
           cmd_focus(...)                                     // Phase 4 Task 3
Produces:  pub enum Command { Watch, Focus { pid: u32 },
                              Record { out: PathBuf, seconds: u64 }, Help }
           pub struct Invocation { pub no_notify: bool, pub cmd: Command }
           pub fn parse_args<I: IntoIterator<Item = String>>(args: I)
               -> Result<Invocation, String>
           (private, unit-tested) has_session_bus(addr: Option<&str>, socket: bool) -> bool
           (private, unit-tested) notifier_choice(no_notify: bool, sound: bool,
                                                  bus: bool) -> NotifierChoice
           (private, unit-tested) notifier_banner(no_notify: bool, sound: bool,
                                                  bus: bool) -> String
           fn watch(no_notify: bool) -> anyhow::Result<()>    // Phase 3's, edited in place
```

The whole phase lands here: four subcommands, one global flag, and the two lines
inside Phase 3's loop that turn an `Effect` into something the user can see.

> **Note on argument parsing and module paths.** Phase 3 Task 6 introduced `clap` 4
> with a two-variant `Cmd` enum; Phase 4 Task 3 bolted `focus` on with a hand-rolled
> `match`. This task replaces both with one hand-rolled parser, for two reasons that
> are not stylistic: `--no-notify` is *global* rather than per-subcommand, and Phase 6
> Task 7 Step 6 extends `Command` and `parse_args` **by name** with a `Panel` variant
> and a bare-invocation default. Delete the `Cli` and `Cmd` structs and the
> `use clap::{Parser, Subcommand};` line; nothing else in the workspace uses `clap`,
> so it can stay in `Cargo.toml` or go with `cargo remove --package agent-fleet clap`.
> If you keep `clap` instead, these names are load-bearing and must survive verbatim:
> subcommands `watch`, `focus`, `record`, a global `--no-notify`, and a `Command`
> enum Phase 6 can add `Panel { demo: bool }` to.
>
> Task 1 put `mod notify_out;` in `main.rs`, so the paths below read
> `crate::notify_out::…`. Phase 6 Task 8 imports
> `agent_fleet::notify_out::{Notifier, NullNotifier}` from inside the **lib** crate;
> if you would rather move the module now than then, move the declaration to
> `src/lib.rs` and read `agent_fleet::notify_out::` for `crate::notify_out::`
> throughout.

- [ ] **Step 1: Write the failing tests**

  Add to `agent-fleet/src/main.rs`, alongside the `mod tests` block Phase 3 left there:

  ```rust
  #[cfg(test)]
  mod cli_tests {
      use super::*;

      /// Phase 6 extends this helper's callers, so it returns the `Command` alone.
      fn parse(args: &[&str]) -> Result<Command, String> {
          parse_args(args.iter().map(|s| s.to_string())).map(|inv| inv.cmd)
      }

      fn parse_full(args: &[&str]) -> Result<Invocation, String> {
          parse_args(args.iter().map(|s| s.to_string()))
      }

      #[test]
      fn watch_is_the_command_with_no_options_of_its_own() {
          assert_eq!(parse(&["watch"]), Ok(Command::Watch));
      }

      #[test]
      fn no_notify_is_global_and_may_sit_on_either_side_of_the_subcommand() {
          assert_eq!(
              parse_full(&["watch"]),
              Ok(Invocation { no_notify: false, cmd: Command::Watch })
          );
          assert_eq!(
              parse_full(&["watch", "--no-notify"]),
              Ok(Invocation { no_notify: true, cmd: Command::Watch })
          );
          assert_eq!(
              parse_full(&["--no-notify", "watch"]),
              Ok(Invocation { no_notify: true, cmd: Command::Watch })
          );
          // On its own it is still a global flag, not a command.
          assert_eq!(
              parse_full(&["--no-notify"]),
              Ok(Invocation { no_notify: true, cmd: Command::Help })
          );
      }

      #[test]
      fn focus_takes_exactly_one_pid() {
          assert_eq!(parse(&["focus", "131419"]), Ok(Command::Focus { pid: 131419 }));
          assert!(parse(&["focus"]).is_err());
          assert!(parse(&["focus", "abc"]).is_err());
          assert!(parse(&["focus", "-1"]).is_err());
      }

      #[test]
      fn record_keeps_the_defaults_phase_3_shipped() {
          assert_eq!(
              parse(&["record"]),
              Ok(Command::Record {
                  out: PathBuf::from("fixture.json"),
                  seconds: 120
              })
          );
          assert_eq!(
              parse(&["record", "--out", "/tmp/af.json", "--seconds", "300"]),
              Ok(Command::Record {
                  out: PathBuf::from("/tmp/af.json"),
                  seconds: 300
              })
          );
          assert!(parse(&["record", "--seconds"]).is_err());
          assert!(parse(&["record", "--seconds", "soon"]).is_err());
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
      fn the_usage_text_names_every_command_the_parser_accepts() {
          for cmd in ["watch", "focus", "record"] {
              assert!(USAGE.contains(cmd), "usage does not mention {cmd}");
          }
          assert!(USAGE.contains("--no-notify"));
      }

      #[test]
      fn a_session_bus_is_either_an_address_or_a_socket() {
          assert!(has_session_bus(Some("unix:path=/run/user/1000/bus"), false));
          assert!(has_session_bus(None, true));
          assert!(!has_session_bus(None, false));
          // An exported-but-empty variable is the shape a stripped login shell
          // leaves behind, and it is not a bus.
          assert!(!has_session_bus(Some(""), false));
          assert!(!has_session_bus(Some("   "), false));
      }

      #[test]
      fn notifications_need_to_be_both_wanted_and_possible() {
          assert_eq!(
              notifier_choice(false, false, true),
              NotifierChoice::Desktop { sound: false }
          );
          assert_eq!(
              notifier_choice(false, true, true),
              NotifierChoice::Desktop { sound: true }
          );
          // Asked not to.
          assert_eq!(notifier_choice(true, true, true), NotifierChoice::Null);
          // Able to be asked, but there is nothing to ask.
          assert_eq!(notifier_choice(false, true, false), NotifierChoice::Null);
          assert_eq!(notifier_choice(true, false, false), NotifierChoice::Null);
      }

      #[test]
      fn the_banner_names_the_reason_notifications_are_off() {
          assert_eq!(
              notifier_banner(false, false, true),
              "notifications: desktop, sound off"
          );
          assert_eq!(
              notifier_banner(false, true, true),
              "notifications: desktop, sound on"
          );
          assert_eq!(
              notifier_banner(true, true, true),
              "notifications: off (--no-notify)"
          );
          let no_bus = notifier_banner(false, true, false);
          assert!(no_bus.starts_with("notifications: off (no session bus"), "{no_bus}");
          assert!(no_bus.contains("DBUS_SESSION_BUS_ADDRESS"), "{no_bus}");
      }
  }
  ```

  And add one test to the `mod tests` block in `agent-fleet/src/notify_out.rs`. Task 1
  proved title, body and urgency one property at a time; this pins the exact call the
  watch loop now makes, for every state that can produce one:

  ```rust
      #[test]
      fn every_attention_state_produces_the_exact_call_the_watch_loop_sends() {
          // name, state, step, expected title, expected urgency.
          // The four rows are the four attention states of spec §5 — the only
          // states `escalate` ever emits an Effect::Notify for.
          let cases: [(&str, SessionState, &str, &str, bool); 4] = [
              ("fastcull-7b", SessionState::Done, "Wrote src/cull.rs",
               "fastcull-7b — Done", false),
              ("mrtdoku-9f", SessionState::Blocked, "input needed",
               "mrtdoku-9f — Blocked", true),
              ("theopengrid-4f", SessionState::Stalled, "Bash: cargo build --release",
               "theopengrid-4f — Stalled", false),
              ("claude-overlay-4f", SessionState::Failed, "process exited",
               "claude-overlay-4f — Failed", true),
          ];

          for (name, state, step, want_title, want_urgent) in cases {
              let rec = RecordingNotifier::default();
              dispatch(&[notify_effect(name, state, step)], &rec);
              assert_eq!(
                  rec.calls(),
                  vec![Call::Notify {
                      title: want_title.to_string(),
                      body: step.to_string(),
                      urgent: want_urgent,
                  }],
                  "wrong call for {}",
                  state.label()
              );
          }
      }
  ```

- [ ] **Step 2: Run and see it fail**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet
  ```

  Expected: compile errors from `main.rs` — `cannot find type 'Command' in this scope`,
  `cannot find type 'Invocation' in this scope`, `cannot find function 'parse_args' in
  this scope`, `cannot find value 'USAGE' in this scope`, `cannot find function
  'has_session_bus' in this scope`, `cannot find function 'notifier_choice' in this
  scope`, `cannot find function 'notifier_banner' in this scope`. The `notify_out` test
  compiles but cannot run yet — a failure to compile the binary target fails both.

- [ ] **Step 3: Write the CLI surface**

  In `agent-fleet/src/main.rs`, delete the `use clap::{Parser, Subcommand};` line and
  the `Cli` and `Cmd` structs, and add in their place:

  ```rust
  use crate::notify_out::{NotifierChoice, dispatch};

  const USAGE: &str = "\
  agent-fleet — see at a glance which Claude Code session wants you

  USAGE:
      agent-fleet [--no-notify] <command>

  COMMANDS:
      watch                                track sessions and print every transition
      focus <pid>                          raise the terminal window and tab for a session
      record [--out <f>] [--seconds <n>]   capture a replay fixture from live sessions
      help                                 print this

  OPTIONS:
      --no-notify                          never raise a desktop notification; the
                                           transition log and every state still work
  ";

  /// The CLI surface. Phase 3 added `watch` and `record`, Phase 4 added `focus`;
  /// Phase 5 folds the three into one parser and adds the global flag. Phase 6 adds
  /// `Panel` and makes the bare invocation open it.
  #[derive(Clone, PartialEq, Eq, Debug)]
  pub enum Command {
      Watch,
      Focus { pid: u32 },
      Record { out: PathBuf, seconds: u64 },
      Help,
  }

  /// A parsed command line: the command, plus what applies to all of them.
  ///
  /// `--no-notify` is global rather than a field on `Command::Watch` because Phase 6
  /// needs the same flag for `Command::Panel`, and a per-variant copy would have to
  /// be destructured again at every dispatch site.
  #[derive(Clone, PartialEq, Eq, Debug)]
  pub struct Invocation {
      pub no_notify: bool,
      pub cmd: Command,
  }

  pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Invocation, String> {
      // Global flags come out first, wherever they appear, so that both
      // `agent-fleet --no-notify watch` and `agent-fleet watch --no-notify` work and
      // no subcommand arm has to know the flag exists.
      let mut no_notify = false;
      let mut rest: Vec<String> = Vec::new();
      for a in args {
          if a == "--no-notify" {
              no_notify = true;
          } else {
              rest.push(a);
          }
      }

      let mut it = rest.into_iter();
      let sub = it.next().unwrap_or_default();
      let cmd = match sub.as_str() {
          "watch" => match it.next() {
              None => Ok(Command::Watch),
              Some(other) => Err(format!("unknown option for watch: {other}")),
          },
          "focus" => {
              let raw = it.next().ok_or_else(|| "focus needs a pid".to_string())?;
              let pid = raw
                  .parse::<u32>()
                  .map_err(|_| format!("not a pid: {raw}"))?;
              Ok(Command::Focus { pid })
          }
          "record" => {
              // Defaults are Phase 3 Task 7's, kept identical so a recording command
              // written down during Phase 3 still means the same thing.
              let mut out = PathBuf::from("fixture.json");
              let mut seconds: u64 = 120;
              // `while let` rather than `for`, because both arms consume the
              // *next* argument as their value and cannot borrow the iterator
              // twice. Clippy's `while_let_on_iterator` knows the difference.
              while let Some(a) = it.next() {
                  match a.as_str() {
                      "--out" => {
                          out = it
                              .next()
                              .map(PathBuf::from)
                              .ok_or_else(|| "--out needs a path".to_string())?;
                      }
                      "--seconds" => {
                          let raw = it
                              .next()
                              .ok_or_else(|| "--seconds needs a number".to_string())?;
                          seconds = raw
                              .parse::<u64>()
                              .map_err(|_| format!("not a number of seconds: {raw}"))?;
                      }
                      other => return Err(format!("unknown option for record: {other}")),
                  }
              }
              Ok(Command::Record { out, seconds })
          }
          "" | "-h" | "--help" | "help" => Ok(Command::Help),
          other => Err(format!("unknown command: {other}")),
      }?;

      Ok(Invocation { no_notify, cmd })
  }
  ```

- [ ] **Step 4: Write the notifier decision, and the new `main`**

  Still in `agent-fleet/src/main.rs`, add:

  ```rust
  /// Is there a session bus to put a notification on?
  ///
  /// `notify-rust` reaches the notification daemon over the DBus session bus. With
  /// no bus — a bare TTY, a headless build box, `ssh` without a session — every
  /// `show()` fails, and `watch` would print one failure line per escalation for as
  /// long as it runs. Deciding up front turns that into one line at startup.
  ///
  /// Pure, so the decision has a test; `session_bus_present` is the half that reads
  /// the environment.
  fn has_session_bus(addr: Option<&str>, socket: bool) -> bool {
      addr.is_some_and(|a| !a.trim().is_empty()) || socket
  }

  fn session_bus_present() -> bool {
      let addr = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
      let socket = std::env::var_os("XDG_RUNTIME_DIR")
          .map(|d| PathBuf::from(d).join("bus"))
          .is_some_and(|p| p.exists());
      has_session_bus(addr.as_deref(), socket)
  }

  /// The whole notifier decision, in one pure function.
  ///
  /// `--no-notify` and a missing bus are the same outcome by different routes, so
  /// they collapse into `NotifierChoice::choose`'s one argument here rather than
  /// widening its signature.
  fn notifier_choice(no_notify: bool, sound: bool, bus: bool) -> NotifierChoice {
      NotifierChoice::choose(no_notify || !bus, sound)
  }

  /// The startup line `watch` prints, so the notifier in force is never a mystery.
  /// "Why did I not get a popup" is otherwise unanswerable without a rebuild.
  fn notifier_banner(no_notify: bool, sound: bool, bus: bool) -> String {
      match notifier_choice(no_notify, sound, bus) {
          NotifierChoice::Desktop { sound: true } => "notifications: desktop, sound on".to_string(),
          NotifierChoice::Desktop { sound: false } => {
              "notifications: desktop, sound off".to_string()
          }
          NotifierChoice::Null if no_notify => "notifications: off (--no-notify)".to_string(),
          NotifierChoice::Null => "notifications: off (no session bus: \
              DBUS_SESSION_BUS_ADDRESS unset and $XDG_RUNTIME_DIR/bus missing)"
              .to_string(),
      }
  }
  ```

  Replace the body of `fn main` with:

  ```rust
  fn main() -> anyhow::Result<()> {
      let inv = match parse_args(std::env::args().skip(1)) {
          Ok(inv) => inv,
          Err(msg) => {
              eprintln!("agent-fleet: {msg}");
              eprint!("{USAGE}");
              // Phase 4 Task 3 fixed exit 2 for usage errors; every one of them now
              // arrives here instead of being raised inside a subcommand.
              std::process::exit(2);
          }
      };

      match inv.cmd {
          Command::Help => {
              print!("{USAGE}");
              Ok(())
          }
          Command::Watch => watch(inv.no_notify),
          Command::Focus { pid } => cmd_focus(pid),
          Command::Record { out, seconds } => record(out, seconds),
      }
  }
  ```

  `cmd_focus` now receives a pid that has already been validated, so Phase 4 Task 3's
  opening guard goes. Replace its signature and first two lines with:

  ```rust
  /// `agent-fleet focus <pid>` — resolve a Claude Code PID to its terminal window and
  /// exact tab, and activate both.
  ///
  /// The resolution line goes to stderr and the outcome to stdout, so the command is
  /// both a user-facing action and the debugging tool for the whole subsystem. A
  /// missing or non-numeric pid no longer reaches here: `parse_args` rejects it with
  /// the same exit code 2.
  fn cmd_focus(pid: u32) -> anyhow::Result<()> {
      let tree = crate::proc::ProcFs;
      let target = FocusTarget { pid, cwd: cwd_of(pid) };
  ```

  Everything from `match crate::focus::resolve_terminal(pid, &tree)` down is Phase 4's
  and does not change, including both exit codes: 0 when a focuser wins, 1 when the
  whole chain fails.

- [ ] **Step 5: Wire the notifier into the Phase 3 watch loop**

  In `agent-fleet/src/main.rs`, change `fn watch()` to `fn watch(no_notify: bool)`, and
  build the notifier once — before the loop, never inside it, so a `DesktopNotifier`
  is not reconstructed at 1 Hz for the life of the process. Directly after Phase 3's
  `let cfg = Config::load();`:

  ```rust
      let bus = session_bus_present();
      let notifier = notifier_choice(no_notify, cfg.alert.sound, bus).build();
  ```

  Add a third header line after Phase 3's two `println!` banners:

  ```rust
      println!("{}", notifier_banner(no_notify, cfg.alert.sound, bus));
  ```

  And in the loop body, immediately after Phase 3's `for e in &effects { … }` block
  that prints the `!` lines:

  ```rust
          dispatch(&effects, &*notifier);
  ```

  Keep Phase 3's transition printing exactly as it is — it is what makes `watch`
  debuggable, and Task 8 reads it line by line. Nothing else in the loop changes: the
  same `effects` vector is printed and dispatched, so what you see on stdout and what
  reaches the desktop can never disagree.

- [ ] **Step 6: Run and see it pass, then check the whole workspace is green**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet cli_tests
  cd /home/fxxx/projects/agent-fleet && cargo test -p agent-fleet notify_out
  cd /home/fxxx/projects/agent-fleet && cargo test --workspace
  cd /home/fxxx/projects/agent-fleet && cargo clippy --workspace -- -D warnings
  ```

  Expected: `test result: ok. 10 passed` for `cli_tests` on the binary target (the lib
  and `replay` targets report `0 passed` and the rest filtered out), `test result: ok.
  9 passed; 1 ignored` for `notify_out` — the ignored one is still
  `real_desktop_notification` — every earlier phase's tests still passing, and clippy
  silent.

- [ ] **Step 7: Smoke-test the wiring by hand**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo build -p agent-fleet
  stat -c '%Y %s %a' ~/.claude/settings.json
  ./target/debug/agent-fleet --help
  ```

  Expected: the usage block, exit 0, and no mention of any command that writes
  anywhere outside `~/.config/agent-fleet/`.

  ```bash
  ./target/debug/agent-fleet frobnicate; echo "exit=$?"
  ./target/debug/agent-fleet focus abc; echo "exit=$?"
  ```

  Expected: `agent-fleet: unknown command: frobnicate` then `agent-fleet: not a pid:
  abc`, each followed by the usage block on stderr, each `exit=2`.

  ```bash
  timeout 6 ./target/debug/agent-fleet --no-notify watch; echo "exit=$?"
  ```

  Expected: three header lines, the third being `notifications: off (--no-notify)`,
  then one `+` line per live session, then quiet, then `exit=124` from `timeout`.
  Anything other than 124 means the loop returned early or panicked.

  ```bash
  timeout 6 ./target/debug/agent-fleet watch | head -3
  ```

  Expected: the same first two lines, and `notifications: desktop, sound off` with the
  default config. If it says `notifications: off (no session bus …)` you are on a TTY
  or a machine without a session bus, and no popup will ever appear — Task 8 needs a
  desktop session.

  ```bash
  stat -c '%Y %s %a' ~/.claude/settings.json
  ```

  Expected: byte-identical to the reading taken before the runs above. No subcommand
  in this binary has a write path into `~/.claude`; Task 8 proves it properly.

- [ ] **Step 8: Commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && git add agent-fleet/src/main.rs agent-fleet/src/notify_out.rs Cargo.lock && git commit -m "Wire watch, focus, record and a global --no-notify, and dispatch effects to the desktop"
  ```

---

### Task 8: MANUAL end-to-end — no install, no restart, watch the escalation fire

**Files:** none — this task changes no code. It is the acceptance test for the phase.

**Interfaces:**

```
Consumes:  the release binary, the user's live ~/.claude, a real notification daemon
Produces:  confidence that Blocked is read straight off the filesystem, that both
           escalation rungs fire on real timers against real sessions, that
           acknowledgment silences them, and that ~/.claude was never written to
```

> **There is nothing to install and nothing to restart, and that is the point.**
> The previous revision of this task began by editing `settings.json` and then
> required a *freshly started* session, because the hook layer only reached sessions
> created after installation — so the one case you actually care about, a session you
> started hours ago that has just put up a permission prompt, was the one case it
> could not test. `Blocked` is now transition rule 3 over `status == "waiting"`
> (spec §5), read from the same session file everything else is read from. Every
> session on the machine is testable the moment `watch` starts, including the ones
> that predate the binary. Step 5 exercises exactly that.

- [ ] **Step 1: Build, and take the read-only baseline**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo build --release -p agent-fleet
  date -Is > /tmp/af-run-start
  stat -c '%n %Y %s %a' ~/.claude/settings.json > /tmp/af-settings.before
  md5sum ~/.claude/settings.json >> /tmp/af-settings.before
  ls -A ~/.claude | sort > /tmp/af-claude-toplevel.before
  cat /tmp/af-settings.before
  ```

  Expected — the numbers will differ on your machine, the shape will not:

  ```
  /home/fxxx/.claude/settings.json 1784364069 1266 600
  5a4ac85d663d35101f719a6b940d4ff7  /home/fxxx/.claude/settings.json
  ```

  Those four fields are name, mtime, size and mode. Step 9 takes the same two readings
  and diffs them. Mode `600` is pre-existing and nothing in this phase touches it.

- [ ] **Step 2: Write down what is actually running**

  ```bash
  ls ~/.claude/sessions/
  grep -o '"name":"[^"]*"\|"status":"[^"]*"\|"waitingFor":"[^"]*"' ~/.claude/sessions/*.json
  ```

  This is the ground truth every later step is checked against. On the development
  machine while this was written:

  ```
  /home/fxxx/.claude/sessions/131419.json:"name":"claude-overlay-4f"
  /home/fxxx/.claude/sessions/131419.json:"status":"busy"
  /home/fxxx/.claude/sessions/14188.json:"name":"theopengrid-4f"
  /home/fxxx/.claude/sessions/14188.json:"status":"waiting"
  /home/fxxx/.claude/sessions/14188.json:"waitingFor":"input needed"
  /home/fxxx/.claude/sessions/3994.json:"name":"fastcull-7b"
  /home/fxxx/.claude/sessions/3994.json:"status":"shell"
  /home/fxxx/.claude/sessions/7857.json:"name":"mrtdoku-9f"
  /home/fxxx/.claude/sessions/7857.json:"status":"busy"
  ```

  Two things to note before going on. A session already reads `"status":"waiting"`
  with `"waitingFor":"input needed"` — `Blocked` is sitting there in the filesystem,
  with its step string, in a session nobody prepared. And `"status":"shell"` is the
  **fourth** whitelisted value — expected, not a drift: `DiskStatus::Shell` covers
  it and spec §5 rule 4 maps it to `Idle`, deliberately never to `Done`, so a
  session you are personally sitting in never alerts. A row reading `Idle` for a
  shell session is correct. Only a status outside
  `["busy","shell","idle","waiting"]` should trip the canary.

- [ ] **Step 3: Start `watch`, and check the opening roster is silent**

  ```bash
  cd /home/fxxx/projects/agent-fleet && ./target/release/agent-fleet watch
  ```

  Expected within a second — names, pids and steps from your own Step 2:

  ```
  agent-fleet watch  --  /home/fxxx/.claude  (times are UTC)
    +  appeared      ~  transitioned      -  disappeared      !  alert escalated
  notifications: desktop, sound off
  15:14:07  +  claude-overlay-4f    pid 131419  Busy     Edit: src/main.rs
  15:14:07  +  theopengrid-4f       pid 14188   Blocked  input needed
  15:14:07  +  fastcull-7b          pid 3994    Idle     Wrote src/cull.rs
  15:14:07  +  mrtdoku-9f           pid 7857    Busy     Bash: cargo test --workspace
  ```

  Check all four of these:

  - one `+` line per file in `~/.claude/sessions/`
  - the `waiting` session prints **`Blocked`**, and its step is the `waitingFor` string
    verbatim — no hooks, no restart, no inference
  - a session reading `idle` on disk prints `Idle`, **not** `Done` — the cold start
    seeds every session acknowledged (spec §5 "Cold start")
  - **wait a full 60 seconds and confirm no popup appears at all.** A backlog of
    finished and blocked sessions must not fire four notifications thirty seconds
    after launch. This is the single most annoying possible bug in this phase.

  If the third line reads `notifications: off (no session bus …)`, stop: you are not
  on a desktop session and nothing below will show a popup.

- [ ] **Step 4: Let a busy session finish, and let it escalate**

  Leave `watch` running. In another terminal, let one of the `Busy` sessions complete a
  turn, then **do not touch that terminal** — focusing it acknowledges the alert, which
  is Step 6's test, not this one.

  Expected, about a second after Claude stops:

  ```
  15:16:41  ~  fastcull-7b          pid 3994    Busy -> Done     Wrote src/cull.rs
  ```

  Then at roughly **t+30s**:

  ```
  15:17:11  !  fastcull-7b          Done     Wrote src/cull.rs
  ```

  and, at the same moment, a desktop popup: title `fastcull-7b — Done`, body
  `Wrote src/cull.rs`, normal urgency, which disappears on its own after about ten
  seconds. No sound unless you set `sound = true` under `[alert]` in
  `~/.config/agent-fleet/config.toml`.

  The `!` line and the popup must arrive together. A `!` line with no popup means
  `dispatch` is not wired into the loop; a popup with no `!` line is impossible — they
  come from the same `effects` vector.

- [ ] **Step 5: Trigger a real `Blocked` — no hooks, no restart**

  Pick a session that was **already running before you built this binary**. Do not
  restart it. Ask it to run a shell command it has no standing permission for —
  `touch /tmp/af-permission-probe` is harmless and, unless you have blanket `Bash`
  approval, opens the permission dialog. If it runs without asking, pick something
  further outside your allowlist; any open dialog will do.

  The moment the prompt appears, `watch` must show:

  ```
  15:22:03  ~  mrtdoku-9f           pid 7857    Busy -> Blocked  input needed
  ```

  Confirm it came from the file, not from us:

  ```bash
  grep -o '"status":"[^"]*"\|"waitingFor":"[^"]*"' ~/.claude/sessions/7857.json
  grep -c 'agent-fleet' ~/.claude/settings.json
  ```

  Expected:

  ```
  "status":"waiting"
  "waitingFor":"input needed"
  0
  ```

  The step text in the `~` line must be that `waitingFor` string character for
  character. The writer picks it per dialog (spec §3), so yours may read
  `sandbox request`, `dialog open`, `worker request`, or the dialog's own wording —
  whatever it says must be what `watch` prints. And `grep -c` returning `0` is the
  whole argument for cutting hooks: the binary's name appears nowhere in the user's
  settings, and `Blocked` was still detected on a session that has been running for
  hours.

  Leave the prompt unanswered. At roughly **t+30s**:

  ```
  15:22:33  !  mrtdoku-9f           Blocked  input needed
  ```

  with a **critical** popup titled `mrtdoku-9f — Blocked`, body `input needed`, which
  stays on screen until you dismiss it — unlike the `Done` popup in Step 4, which
  expired by itself. That difference is the only visible proof the urgency hint
  survived the trip through the daemon.

- [ ] **Step 6: Confirm focusing the tab clears the alert and stops the escalation**

  Dismiss the popup, but still leave the prompt unanswered. Click into that Konsole
  tab and leave it focused.

  Expected: **no further `!` line for that session, and no further popup — ever, for
  this attention generation.** In particular nothing arrives at t+5m. `Blocked` is
  rule 3 and holds while the dialog is open, so the row keeps saying `Blocked`; what
  changed is the acknowledgment behind it, which stdout does not print.

  Now answer the prompt, with the tab still focused, and let the turn finish. Expected:
  the row settles on `Idle` within a tick or two — you may see `Blocked -> Busy` and
  then `Busy -> Done` immediately followed by `Done -> Idle`, or `Busy -> Idle` in one
  step if the acknowledgment lands on the same tick. Either is correct. What must
  **not** appear is a `!` line or a popup for that completion: you were looking
  straight at it.

  If a notification fires anyway, `focused_pid()` (Phase 4 Task 7) is not resolving
  that window to that session, and the bug is in Phase 4, not here.

- [ ] **Step 7: Confirm the t+5m re-notify fires exactly once, and never again**

  This needs a fresh attention generation and ten uninterrupted minutes. In the same
  session, ask for another permission-gated command, then **click away onto a third
  window** and leave everything alone. Note the wall-clock time of the `~` line.

  Expected, and nothing else:

  ```
  15:31:00  ~  mrtdoku-9f           pid 7857    Busy -> Blocked  input needed
  15:31:30  !  mrtdoku-9f           Blocked  input needed
  15:36:00  !  mrtdoku-9f           Blocked  input needed
  ```

  Two `!` lines and two popups, then permanent silence. Check three things:

  - the second is at **t+5m from the transition**, not t+5m30s from the first
    notification — both rungs are measured from `entered_at` (Phase 1)
  - wait a further five minutes with the prompt still unanswered: a third `!` line or
    a third popup is a bug in `escalate`'s `renotified` flag
  - the `Blocked` row is still on the roster the whole time, still unacknowledged —
    silence here is deliberate, not the alert being lost

- [ ] **Step 8: Confirm `--no-notify` suppresses the popups and nothing else**

  Ctrl-C the watcher and restart it with the flag:

  ```bash
  cd /home/fxxx/projects/agent-fleet && ./target/release/agent-fleet --no-notify watch
  ```

  Expected: the same header, with the third line now reading
  `notifications: off (--no-notify)`.

  Answer the outstanding prompt and let the session run to completion, untouched.
  Expected: the `~` transition lines print exactly as before and a `!` line still
  appears at t+30s — the model, the timers and the roster are unchanged — and **no
  popup appears at any point.** Only the sink is gone.

  Confirm the flag also parses on the other side of the subcommand:

  ```bash
  cd /home/fxxx/projects/agent-fleet && timeout 3 ./target/release/agent-fleet watch --no-notify | head -3
  ```

  Expected: the same three header lines, ending in `notifications: off (--no-notify)`.

- [ ] **Step 9: Prove `~/.claude` was never written to**

  This is the phase's headline invariant (spec §10, README "Global constraints"), and
  the one that stopped needing defending when hooks were cut. It is cheap to check and
  worth checking every time, because a monitor that can corrupt what it monitors is a
  bad trade at any level of care.

  ```bash
  stat -c '%n %Y %s %a' ~/.claude/settings.json > /tmp/af-settings.after
  md5sum ~/.claude/settings.json >> /tmp/af-settings.after
  diff /tmp/af-settings.before /tmp/af-settings.after && echo "SETTINGS UNTOUCHED"
  ls -A ~/.claude | sort | diff /tmp/af-claude-toplevel.before - && echo "NO NEW ENTRIES"
  ```

  Expected: no diff output from either, then `SETTINGS UNTOUCHED` and `NO NEW ENTRIES`.
  Same mtime, same size, same mode, same hash, and no file that was not there before —
  no log, no backup, no state file.

  Then sweep everything modified under `~/.claude` since Step 1, minus the paths
  Claude Code itself writes constantly:

  ```bash
  find ~/.claude -newermt "$(cat /tmp/af-run-start)" -type f \
    | grep -vE '/\.claude/(sessions|projects|backups|shell-snapshots|tasks|telemetry|file-history|paste-cache|session-env|ide|daemon|cache|jobs|chrome|downloads|plans)/' \
    | grep -vE '/\.claude/(history\.jsonl|stats-cache\.json|daemon\.log|\.last-cleanup|\.credentials\.json|\.last-update-result\.json|mcp-needs-auth-cache\.json)$' \
    > /tmp/af-claude-writes.after
  wc -l /tmp/af-claude-writes.after
  ```

  Expected: `0 /tmp/af-claude-writes.after`.

  Anything listed is either a Claude Code path this filter has not heard of — check it
  by hand — or a write from `agent-fleet`, which blocks the phase. Note that `find` on
  this machine is `bfs`, which rejects relative timestamps like `-10 minutes`; the ISO
  string from `date -Is` is what both it and GNU `find` accept.

  If `strace` is available, state the invariant as a property of the process rather
  than of its leftovers. Run the watcher under it for a minute, Ctrl-C, then:

  ```bash
  cd /home/fxxx/projects/agent-fleet && strace -f -e trace=openat,creat,rename,unlink \
    -o /tmp/af-strace.log ./target/release/agent-fleet watch
  # ...let it run a minute, then Ctrl-C, then:
  grep '\.claude' /tmp/af-strace.log | grep -v 'O_RDONLY'; echo "matches=$?"
  ```

  Expected: no output and `matches=1` — every single `openat` under `~/.claude`
  carries `O_RDONLY`, and no `creat`, `rename` or `unlink` names that tree at all.

- [ ] **Step 10: Finish the phase green, and commit**

  ```bash
  cd /home/fxxx/projects/agent-fleet && cargo test --workspace
  cd /home/fxxx/projects/agent-fleet && cargo clippy --workspace -- -D warnings
  cd /home/fxxx/projects/agent-fleet && git add -A && git commit -m "Complete Phase 5: escalating desktop notifications, read-only against ~/.claude

Manual end-to-end against live sessions: Done and Blocked both escalate at t+30s
and re-notify exactly once at t+5m, focusing the tab silences them, --no-notify
suppresses the popups without touching the model. Blocked was detected on a
session started long before the binary existed, with nothing installed and
nothing restarted, and ~/.claude was byte-for-byte unchanged across the run."
  ```

  Expected: both commands pass. Phase 5 is done when a session blocks on a permission
  prompt while you are looking somewhere else, tells you thirty seconds later, tells
  you once more five minutes after that, and stops — and `~/.claude` is exactly where
  you left it.
