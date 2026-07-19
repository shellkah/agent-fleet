# agent-fleet Phase 4 — Focus subsystem

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:subagent-driven-development` (recommended) or `superpowers:executing-plans`. Steps use `- [ ]`. Canonical types in [README.md](README.md). **Depends on Phases 1-3.**

**Goal:** `agent-fleet focus <pid>` resolves a Claude Code PID to its terminal window *and its exact tab*, activates both, and degrades gracefully — Konsole (window + tab) → X11 (window only) → error carrying the session's `cwd` for a toast.

**Architecture:** One pure, exhaustively-tested function (`resolve_terminal`: ancestor chain → `(terminal_pid, shell_pid)`) wrapped in two impure backends behind the `Focuser` trait, ordered by `FocusChain` from `config.focus.prefer`. The impure backends cannot be tested against a real window manager, so they carry **manual verification steps** instead — the pure part carries the unit tests.

**Tech Stack:** Rust 2024, `zbus = "5"` (blocking API, session bus), `x11rb = "0.13"`, `anyhow`. No new `fleet-core` dependencies — this phase is entirely inside `agent-fleet`.

---

## Verified DBus / X11 surface

Everything below was read off the target machine before this plan was written. **Use these exact signatures.**

```
$ qdbus | grep konsole
org.kde.konsole-131015     org.kde.konsole-2978     org.kde.konsole-12190

$ qdbus org.kde.konsole-2978
/Sessions  /Sessions/1  /Sessions/2  /Sessions/4      ← NOT contiguous
/Windows   /Windows/1                                  ← exactly one window

method int        org.kde.konsole.Window.currentSession()
method QStringList org.kde.konsole.Window.sessionList()          → ["1","2","4"]
method void       org.kde.konsole.Window.setCurrentSession(int sessionId)
method int        org.kde.konsole.Window.sessionCount()

method int     org.kde.konsole.Session.processId()               → 3013 (the shell)
method int     org.kde.konsole.Session.foregroundProcessId()     → 3994 (claude itself)
method QString org.kde.konsole.Session.title(int role)           → role 1 = tab title
```

Live `/proc` walks, matching spec §7 exactly:

| claude | shell | terminal | Konsole session |
|---|---|---|---|
| 131419 | 131044 (bash) | 131015 (konsole) | `konsole-131015 /Sessions/1` `processId()` = **131044** |
| 3994 | 3013 (bash) | **2978** (konsole) | `konsole-2978 /Sessions/1` `processId()` = **3013** |
| 7857 | 6167 (bash) | **2978** (konsole) | `konsole-2978 /Sessions/2` `processId()` = **6167** |
| 14188 | 13372 (bash) | 12190 (konsole) | `konsole-12190 /Sessions/1` `processId()` = 13372 |

**Two Claude sessions share Konsole 2978.** `_NET_WM_PID` cannot tell them apart; only the `processId()` match can. That pair is the centrepiece of Task 5's manual verification.

X11 (`XDG_SESSION_TYPE=x11`, KWin; `_NET_SUPPORTED` advertises `_NET_CLIENT_LIST`, `_NET_ACTIVE_WINDOW`, `_NET_WM_PID`, `_NET_WM_NAME`):

```
0x00c0000d  _NET_WM_PID(CARDINAL) = 2978    _NET_WM_NAME = "⠂ Debug failed pipeline — Konsole"
0x05a0000d  _NET_WM_PID(CARDINAL) = 12190   _NET_WM_NAME = "✳ Add reconnection … — Konsole"
0x0600000d  _NET_WM_PID(CARDINAL) = 131015  _NET_WM_NAME = "⠐ Continue previous coding session — Konsole"
```

One X11 window per Konsole PID, confirming spec §7's "not on the critical path" note for multi-window.
And critically: `_NET_WM_NAME` is `title(1)` **plus a `" — Konsole"` suffix** — so Task 8 must match with `contains`, never `==`.

### Notes for the executing agent

- **`ProcessTree` import path.** This plan writes `crate::proc::{ProcessTree, ProcFs, FakeTree}`. If Phase 2 put them in `crate::discovery` instead, fix the `use` lines — that is the only coupling to Phase 2.
- **`FakeTree` constructor.** Task 1's tests funnel construction through one helper, `fn tree(edges: &[(u32, u32, &str)]) -> FakeTree`, assuming `FakeTree::new(&[(pid, ppid, comm)])`. If Phase 2 chose a different shape, change **that one function**; every assertion is unaffected.
- **Intermediate clippy warnings are expected.** Tasks 1-2 construct only some `FocusError` variants and `dead_code` will fire in a binary crate. Every variant and helper is consumed by the end of the phase; run `cargo clippy --workspace -- -D warnings` at Task 8, per the README's "every phase ends green".
- **Tasks 3-8 are manually verified.** A window manager cannot be driven in CI (spec §11). Those steps state the exact command and exactly what must happen on screen. Do not fake them and do not mark them done without watching the screen.

---

### Task 1: Terminal resolution from the `/proc` ancestor chain

The only pure, CI-testable part of the subsystem, and the part every backend depends on. Gets the exhaustive test suite.

**Files:** `agent-fleet/src/focus/mod.rs` (new), `agent-fleet/src/main.rs` (register module)

**Interfaces:**
- `Consumes:` `crate::proc::ProcessTree::ancestors(&self, pid: u32) -> Vec<(u32, String)>` (Phase 2), `crate::proc::FakeTree` (Phase 2, tests only)
- `Produces:`
  ```rust
  pub struct FocusTarget { pub pid: u32, pub cwd: std::path::PathBuf }
  pub enum FocusError { NoTerminal, NoDbus(String), NoWindow, Io(String) }
  pub const KNOWN_TERMINALS: &[&str];
  pub struct TerminalProc { pub terminal_pid: u32, pub terminal_comm: String, pub shell_pid: u32 }
  pub fn resolve_terminal(pid: u32, tree: &dyn ProcessTree) -> Result<TerminalProc, FocusError>;
  ```

- [ ] **Step 1: Create the module skeleton with a deliberately-wrong `resolve_terminal`**

  Create `agent-fleet/src/focus/mod.rs`:

  ```rust
  //! Focus subsystem: resolve a Claude Code PID to its terminal window and exact tab.
  //!
  //! The chain (verified, spec §7):
  //!   claude pid → /proc walk → konsole pid → DBus service → exact session
  //!              → owning window → setCurrentSession → X11 raise

  use crate::proc::ProcessTree;
  use std::path::PathBuf;

  /// What the caller wants focused. `cwd` is carried only so that a *total* focus
  /// failure can be toasted with something the user can act on — the third rung of
  /// the degradation ladder in spec §7.
  #[derive(Clone, Debug)]
  pub struct FocusTarget {
      pub pid: u32,
      pub cwd: PathBuf,
  }

  #[derive(Debug)]
  pub enum FocusError {
      /// No known terminal anywhere in the ancestor chain.
      NoTerminal,
      /// Session bus unreachable, per-instance Konsole service absent, or the
      /// session/window we needed could not be resolved over DBus.
      NoDbus(String),
      /// No X11 window carries the terminal's `_NET_WM_PID`.
      NoWindow,
      /// X11 connection or request failure.
      Io(String),
  }

  impl std::fmt::Display for FocusError {
      fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
          match self {
              FocusError::NoTerminal => write!(f, "no known terminal in the process ancestry"),
              FocusError::NoDbus(m) => write!(f, "dbus: {m}"),
              FocusError::NoWindow => write!(f, "no window found for the terminal process"),
              FocusError::Io(m) => write!(f, "x11: {m}"),
          }
      }
  }

  impl std::error::Error for FocusError {}

  /// Terminal `comm` values we recognise. Only `konsole` gets tab precision in v1;
  /// every other entry resolves to a window and falls through to `X11Focuser`.
  pub const KNOWN_TERMINALS: &[&str] = &[
      "konsole",
      "gnome-terminal-server",
      "xterm",
      "alacritty",
      "kitty",
      "wezterm-gui",
      "xfce4-terminal",
      "terminator",
  ];

  /// The terminal owning a pid, plus the process that terminal itself spawned.
  #[derive(Clone, PartialEq, Eq, Debug)]
  pub struct TerminalProc {
      pub terminal_pid: u32,
      pub terminal_comm: String,
      /// The chain entry directly below the terminal, on the path down to the target.
      /// This is exactly what `org.kde.konsole.Session.processId()` reports, and
      /// matching it is what makes tab selection exact rather than guessed (spec §7 ③).
      pub shell_pid: u32,
  }

  /// Walk up from `pid` and take the *nearest* ancestor whose `comm` is a known
  /// terminal.
  ///
  /// `shell_pid` is the chain entry immediately below the terminal, falling back to
  /// `pid` itself when the terminal is the very first entry. That index-minus-one
  /// rule is deliberately agnostic about whether `ProcessTree::ancestors` includes
  /// `pid` itself as element 0: for `claude → bash → konsole` it yields the bash pid
  /// either way, and for `claude → konsole` it yields the claude pid either way.
  pub fn resolve_terminal(pid: u32, tree: &dyn ProcessTree) -> Result<TerminalProc, FocusError> {
      let _ = (pid, tree);
      Err(FocusError::NoTerminal)
  }
  ```

  Register the module in `agent-fleet/src/main.rs`, alongside the `mod` lines Phase 3 already wrote:

  ```rust
  mod focus;
  ```

- [ ] **Step 2: Write the exhaustive failing test suite**

  Append to `agent-fleet/src/focus/mod.rs`:

  ```rust
  #[cfg(test)]
  mod tests {
      use super::*;
      use crate::proc::FakeTree;

      /// The single place to adapt if Phase 2 chose a different `FakeTree`
      /// constructor. Edges are `(pid, ppid, comm)`.
      fn tree(edges: &[(u32, u32, &str)]) -> FakeTree {
          FakeTree::new(edges)
      }

      #[test]
      fn claude_under_bash_under_konsole() {
          // The verified chain from spec §7: claude 131419 → bash 131044 → konsole 131015.
          let t = tree(&[
              (131419, 131044, "claude"),
              (131044, 131015, "bash"),
              (131015, 2059, "konsole"),
              (2059, 1, "systemd"),
              (1, 0, "systemd"),
          ]);
          let r = resolve_terminal(131419, &t).expect("konsole is in the chain");
          assert_eq!(r.terminal_pid, 131015);
          assert_eq!(r.terminal_comm, "konsole");
          // 131044 is exactly what konsole-131015 /Sessions/1 .processId() reports.
          assert_eq!(r.shell_pid, 131044);
      }

      #[test]
      fn claude_directly_under_konsole() {
          let t = tree(&[(500, 400, "claude"), (400, 1, "konsole"), (1, 0, "systemd")]);
          let r = resolve_terminal(500, &t).expect("konsole is the direct parent");
          assert_eq!(r.terminal_pid, 400);
          // No intervening shell: the target process *is* the session leader, so it
          // is its own shell pid.
          assert_eq!(r.shell_pid, 500);
      }

      #[test]
      fn nearest_terminal_wins() {
          // A terminal nested inside another terminal must resolve to the inner one.
          let t = tree(&[
              (900, 800, "claude"),
              (800, 700, "bash"),
              (700, 600, "xterm"),
              (600, 500, "bash"),
              (500, 1, "konsole"),
              (1, 0, "systemd"),
          ]);
          let r = resolve_terminal(900, &t).expect("xterm is in the chain");
          assert_eq!(r.terminal_pid, 700);
          assert_eq!(r.terminal_comm, "xterm");
          assert_eq!(r.shell_pid, 800);
      }

      #[test]
      fn no_terminal_in_chain() {
          let t = tree(&[(300, 200, "claude"), (200, 1, "sshd"), (1, 0, "systemd")]);
          assert!(matches!(resolve_terminal(300, &t), Err(FocusError::NoTerminal)));
      }

      #[test]
      fn chain_ending_at_pid_1_is_not_a_terminal() {
          // The walk must stop at the pid 1 boundary and report honestly, not loop
          // and not treat init as a terminal.
          let t = tree(&[(42, 1, "claude"), (1, 0, "systemd")]);
          assert!(matches!(resolve_terminal(42, &t), Err(FocusError::NoTerminal)));
      }

      #[test]
      fn unknown_terminal_comm_is_not_matched() {
          // A terminal we do not know about degrades to NoTerminal. Never guess.
          let t = tree(&[
              (77, 66, "claude"),
              (66, 55, "bash"),
              (55, 1, "st"), // suckless terminal — not in KNOWN_TERMINALS
              (1, 0, "systemd"),
          ]);
          assert!(matches!(resolve_terminal(77, &t), Err(FocusError::NoTerminal)));
      }

      #[test]
      fn every_known_terminal_is_matched() {
          for term in KNOWN_TERMINALS {
              let t = tree(&[
                  (10, 20, "claude"),
                  (20, 30, "bash"),
                  (30, 1, term),
                  (1, 0, "systemd"),
              ]);
              let r = resolve_terminal(10, &t)
                  .unwrap_or_else(|_| panic!("{term} should be recognised"));
              assert_eq!(r.terminal_comm, *term);
              assert_eq!(r.shell_pid, 20);
          }
      }

      #[test]
      fn empty_chain_yields_no_terminal() {
          let t = tree(&[]);
          assert!(matches!(resolve_terminal(1234, &t), Err(FocusError::NoTerminal)));
      }
  }
  ```

- [ ] **Step 3: Run the tests and watch them fail**

  ```bash
  cargo test -p agent-fleet focus::
  ```

  Expected: the four positive tests fail, the four negative ones pass (the stub always
  returns `NoTerminal`, which is accidentally right for them):

  ```
  ---- focus::tests::claude_under_bash_under_konsole stdout ----
  panicked at 'konsole is in the chain: NoTerminal'
  ...
  failures:
      focus::tests::claude_directly_under_konsole
      focus::tests::claude_under_bash_under_konsole
      focus::tests::every_known_terminal_is_matched
      focus::tests::nearest_terminal_wins
  test result: FAILED. 4 passed; 4 failed
  ```

- [ ] **Step 4: Implement the walk**

  Replace the stub body of `resolve_terminal` in `agent-fleet/src/focus/mod.rs`:

  ```rust
  pub fn resolve_terminal(pid: u32, tree: &dyn ProcessTree) -> Result<TerminalProc, FocusError> {
      let chain = tree.ancestors(pid);
      for (i, (ancestor_pid, comm)) in chain.iter().enumerate() {
          if KNOWN_TERMINALS.contains(&comm.as_str()) {
              let shell_pid = if i == 0 { pid } else { chain[i - 1].0 };
              return Ok(TerminalProc {
                  terminal_pid: *ancestor_pid,
                  terminal_comm: comm.clone(),
                  shell_pid,
              });
          }
      }
      Err(FocusError::NoTerminal)
  }
  ```

- [ ] **Step 5: Run the tests and watch them pass**

  ```bash
  cargo test -p agent-fleet focus::
  ```

  Expected: `test result: ok. 8 passed; 0 failed`.

- [ ] **Step 6: Commit**

  ```bash
  git add agent-fleet/src/focus/mod.rs agent-fleet/src/main.rs
  git commit -m "focus: resolve terminal and shell pid from the /proc ancestor chain"
  ```

---

### Task 2: `Focuser` trait and `FocusChain` fallthrough

Graceful degradation is the point of the whole subsystem, so it gets tested on its own with fake backends — before either real backend exists.

**Files:** `agent-fleet/src/focus/mod.rs`, `agent-fleet/src/focus/konsole.rs` (new, stub), `agent-fleet/src/focus/x11.rs` (new, stub)

**Interfaces:**
- `Consumes:` `resolve_terminal`, `FocusTarget`, `FocusError` (Task 1); `crate::proc::ProcessTree` (Phase 2)
- `Produces:`
  ```rust
  pub trait Focuser {
      fn name(&self) -> &'static str;
      fn focus(&self, target: &FocusTarget, tree: &dyn ProcessTree) -> Result<(), FocusError>;
  }
  pub struct KonsoleFocuser;
  pub struct X11Focuser;
  pub struct FocusChain { /* Vec<Box<dyn Focuser>> */ }
  impl FocusChain {
      pub fn from_config(prefer: &[String]) -> Self;
      pub fn from_focusers(focusers: Vec<Box<dyn Focuser>>) -> Self;
      pub fn names(&self) -> Vec<&'static str>;
      pub fn focus(&self, target: &FocusTarget, tree: &dyn ProcessTree) -> Result<&'static str, FocusError>;
  }
  ```

- [ ] **Step 1: Create both backend files as honest stubs**

  Create `agent-fleet/src/focus/konsole.rs`:

  ```rust
  //! Konsole focus: window plus the exact tab, over the per-instance DBus service.
  //! Filled in by Task 5.

  use super::{FocusError, FocusTarget, Focuser};
  use crate::proc::ProcessTree;

  pub struct KonsoleFocuser;

  impl Focuser for KonsoleFocuser {
      fn name(&self) -> &'static str {
          "konsole"
      }

      fn focus(&self, _target: &FocusTarget, _tree: &dyn ProcessTree) -> Result<(), FocusError> {
          Err(FocusError::NoDbus("konsole backend not implemented yet".to_string()))
      }
  }
  ```

  Create `agent-fleet/src/focus/x11.rs`:

  ```rust
  //! X11 window focus: window level only, any terminal, no tab precision.
  //! Filled in by Task 4.

  use super::{FocusError, FocusTarget, Focuser};
  use crate::proc::ProcessTree;

  pub struct X11Focuser;

  impl Focuser for X11Focuser {
      fn name(&self) -> &'static str {
          "x11"
      }

      fn focus(&self, _target: &FocusTarget, _tree: &dyn ProcessTree) -> Result<(), FocusError> {
          Err(FocusError::Io("x11 backend not implemented yet".to_string()))
      }
  }
  ```

- [ ] **Step 2: Declare the trait and an empty `FocusChain`**

  Add to the top of `agent-fleet/src/focus/mod.rs`, directly under the existing `use` lines:

  ```rust
  pub mod konsole;
  pub mod x11;

  pub use konsole::KonsoleFocuser;
  pub use x11::X11Focuser;

  /// One way of putting a terminal in front of the user. Implementations are ordered
  /// most-capable-first and tried in turn; each one resolves the terminal itself, so
  /// a backend can be swapped in without the chain knowing anything about /proc.
  pub trait Focuser {
      fn name(&self) -> &'static str;
      fn focus(&self, target: &FocusTarget, tree: &dyn ProcessTree) -> Result<(), FocusError>;
  }

  /// The degradation ladder from spec §7: Konsole (window + exact tab) → X11 (window
  /// only) → give up and let the caller toast the session's `cwd`.
  pub struct FocusChain {
      focusers: Vec<Box<dyn Focuser>>,
  }

  impl FocusChain {
      pub fn from_focusers(focusers: Vec<Box<dyn Focuser>>) -> Self {
          Self { focusers }
      }

      pub fn from_config(prefer: &[String]) -> Self {
          let _ = prefer;
          Self::from_focusers(Vec::new())
      }

      pub fn names(&self) -> Vec<&'static str> {
          self.focusers.iter().map(|f| f.name()).collect()
      }

      pub fn focus(
          &self,
          target: &FocusTarget,
          tree: &dyn ProcessTree,
      ) -> Result<&'static str, FocusError> {
          let _ = (target, tree);
          Err(FocusError::NoTerminal)
      }
  }
  ```

- [ ] **Step 3: Write the failing fallthrough tests**

  Append inside the existing `#[cfg(test)] mod tests` block in `agent-fleet/src/focus/mod.rs`:

  ```rust
      use std::cell::RefCell;
      use std::rc::Rc;

      type CallLog = Rc<RefCell<Vec<&'static str>>>;

      struct FakeFocuser {
          name: &'static str,
          ok: bool,
          log: CallLog,
      }

      impl Focuser for FakeFocuser {
          fn name(&self) -> &'static str {
              self.name
          }

          fn focus(&self, _t: &FocusTarget, _tree: &dyn ProcessTree) -> Result<(), FocusError> {
              self.log.borrow_mut().push(self.name);
              if self.ok {
                  Ok(())
              } else {
                  Err(FocusError::NoWindow)
              }
          }
      }

      fn fake(name: &'static str, ok: bool, log: &CallLog) -> Box<dyn Focuser> {
          Box::new(FakeFocuser { name, ok, log: Rc::clone(log) })
      }

      fn target() -> FocusTarget {
          FocusTarget { pid: 131419, cwd: PathBuf::from("/home/u/projects/x") }
      }

      #[test]
      fn first_focuser_wins_and_the_rest_are_not_tried() {
          let log: CallLog = Rc::new(RefCell::new(Vec::new()));
          let chain = FocusChain::from_focusers(vec![
              fake("konsole", true, &log),
              fake("x11", true, &log),
          ]);
          let t = tree(&[(1, 0, "systemd")]);
          assert_eq!(chain.focus(&target(), &t).ok(), Some("konsole"));
          assert_eq!(*log.borrow(), vec!["konsole"]);
      }

      #[test]
      fn a_failing_focuser_falls_through_to_the_next() {
          let log: CallLog = Rc::new(RefCell::new(Vec::new()));
          let chain = FocusChain::from_focusers(vec![
              fake("konsole", false, &log),
              fake("x11", true, &log),
          ]);
          let t = tree(&[(1, 0, "systemd")]);
          assert_eq!(chain.focus(&target(), &t).ok(), Some("x11"));
          // Both were tried, in order.
          assert_eq!(*log.borrow(), vec!["konsole", "x11"]);
      }

      #[test]
      fn all_failing_returns_the_last_error_so_the_caller_can_toast() {
          let log: CallLog = Rc::new(RefCell::new(Vec::new()));
          let chain = FocusChain::from_focusers(vec![
              fake("konsole", false, &log),
              fake("x11", false, &log),
          ]);
          let t = tree(&[(1, 0, "systemd")]);
          assert!(matches!(chain.focus(&target(), &t), Err(FocusError::NoWindow)));
          assert_eq!(*log.borrow(), vec!["konsole", "x11"]);
      }

      #[test]
      fn an_empty_chain_fails_rather_than_panicking() {
          let chain = FocusChain::from_focusers(Vec::new());
          let t = tree(&[(1, 0, "systemd")]);
          assert!(chain.focus(&target(), &t).is_err());
      }

      #[test]
      fn from_config_honours_order() {
          assert_eq!(
              FocusChain::from_config(&["konsole".to_string(), "x11".to_string()]).names(),
              vec!["konsole", "x11"]
          );
          assert_eq!(
              FocusChain::from_config(&["x11".to_string(), "konsole".to_string()]).names(),
              vec!["x11", "konsole"]
          );
      }

      #[test]
      fn from_config_skips_unknown_backends_and_never_ends_up_empty() {
          // A typo or a macOS-era backend name in the user's config must not disarm
          // focus entirely — config is untrusted input, spec §10 "degrade, never crash".
          assert_eq!(
              FocusChain::from_config(&["konsole".to_string(), "wayland".to_string()]).names(),
              vec!["konsole"]
          );
          assert_eq!(FocusChain::from_config(&[]).names(), vec!["konsole", "x11"]);
          assert_eq!(
              FocusChain::from_config(&["nonsense".to_string()]).names(),
              vec!["konsole", "x11"]
          );
      }
  ```

- [ ] **Step 4: Run the tests and watch them fail**

  ```bash
  cargo test -p agent-fleet focus::
  ```

  Expected: the eight Task 1 tests still pass; the six new ones fail, e.g.

  ```
  ---- focus::tests::first_focuser_wins_and_the_rest_are_not_tried stdout ----
  assertion `left == right` failed
    left: None
   right: Some("konsole")
  ...
  test result: FAILED. 8 passed; 6 failed
  ```

- [ ] **Step 5: Implement `from_config` and `focus`**

  Replace the two stub bodies in `agent-fleet/src/focus/mod.rs`:

  ```rust
      /// Build the chain from `config.focus.prefer`. Unknown names are ignored rather
      /// than rejected, and an empty result falls back to the full default ladder —
      /// a bad config must never leave the user with no way to focus anything.
      pub fn from_config(prefer: &[String]) -> Self {
          let mut focusers: Vec<Box<dyn Focuser>> = Vec::new();
          for name in prefer {
              match name.as_str() {
                  "konsole" => focusers.push(Box::new(KonsoleFocuser)),
                  "x11" => focusers.push(Box::new(X11Focuser)),
                  _ => {}
              }
          }
          if focusers.is_empty() {
              focusers.push(Box::new(KonsoleFocuser));
              focusers.push(Box::new(X11Focuser));
          }
          Self::from_focusers(focusers)
      }

      /// Try each backend in order; return the name of whichever won. On total
      /// failure the *last* error is returned — by then every backend has reported
      /// the same underlying problem, and the last one is the least capable and so
      /// the most likely to name the real obstacle.
      pub fn focus(
          &self,
          target: &FocusTarget,
          tree: &dyn ProcessTree,
      ) -> Result<&'static str, FocusError> {
          let mut last = FocusError::NoTerminal;
          for f in &self.focusers {
              match f.focus(target, tree) {
                  Ok(()) => return Ok(f.name()),
                  Err(e) => last = e,
              }
          }
          Err(last)
      }
  ```

- [ ] **Step 6: Run the tests and watch them pass**

  ```bash
  cargo test -p agent-fleet focus::
  ```

  Expected: `test result: ok. 14 passed; 0 failed`.

- [ ] **Step 7: Commit**

  ```bash
  git add agent-fleet/src/focus/
  git commit -m "focus: Focuser trait and FocusChain with tested fallthrough"
  ```

---

### Task 3: `agent-fleet focus <pid>` subcommand

Spec §7: *"The riskiest subsystem is also the hardest to test through a GUI, so it must be exercisable from a shell."* Landing the CLI now — before either backend works — makes every remaining task verifiable by running one command.

**Files:** `agent-fleet/src/main.rs`

**Interfaces:**
- `Consumes:` `FocusChain::from_config`, `FocusChain::focus`, `FocusChain::names`, `resolve_terminal`, `FocusTarget` (Tasks 1-2); `crate::config::Config` (Phase 1); `crate::proc::ProcFs` (Phase 2)
- `Produces:` CLI subcommand `focus <pid>`; exit code 0 on success, 1 on total focus failure, 2 on usage error

- [ ] **Step 1: Add the subcommand**

  Add to `agent-fleet/src/main.rs` (Phase 3 owns the surrounding `main`/dispatch shape; these
  are additive). Extend the existing subcommand `match` with one arm:

  ```rust
          Some("focus") => cmd_focus(&args[2..]),
  ```

  and add the two functions:

  ```rust
  use crate::focus::{FocusChain, FocusTarget};

  /// `agent-fleet focus <pid>` — resolve a Claude Code PID to its terminal window and
  /// exact tab, and activate both.
  ///
  /// The resolution line goes to stderr and the outcome to stdout, so the command is
  /// both a user-facing action and the debugging tool for the whole subsystem.
  fn cmd_focus(args: &[String]) -> anyhow::Result<()> {
      let Some(pid) = args.first().and_then(|s| s.parse::<u32>().ok()) else {
          eprintln!("usage: agent-fleet focus <pid>");
          std::process::exit(2);
      };

      let tree = crate::proc::ProcFs;
      let target = FocusTarget { pid, cwd: cwd_of(pid) };

      match crate::focus::resolve_terminal(pid, &tree) {
          Ok(t) => eprintln!(
              "resolved: pid {pid} -> shell {} -> {} {}",
              t.shell_pid, t.terminal_comm, t.terminal_pid
          ),
          Err(e) => eprintln!("resolved: {e}"),
      }

      let cfg = crate::config::Config::load();
      let chain = FocusChain::from_config(&cfg.focus.prefer);
      eprintln!("chain: {}", chain.names().join(" -> "));

      match chain.focus(&target, &tree) {
          Ok(name) => {
              println!("focused via {name}");
              Ok(())
          }
          Err(e) => {
              // Every backend failed. Third rung of spec §7's ladder: surface the cwd
              // so the user can navigate there by hand. Phase 6 toasts this instead.
              eprintln!("focus failed: {e}");
              println!("cwd: {}", target.cwd.display());
              std::process::exit(1);
          }
      }
  }

  /// The target's working directory, read straight from `/proc`. Phase 6 passes the
  /// `Row`'s cwd instead; the CLI has only a PID to go on.
  fn cwd_of(pid: u32) -> std::path::PathBuf {
      std::fs::read_link(format!("/proc/{pid}/cwd"))
          .unwrap_or_else(|_| std::path::PathBuf::from("."))
  }
  ```

- [ ] **Step 2: MANUAL VERIFICATION — resolution works, degradation is clean**

  **This step is manual.** There is no real backend yet, so the *correct* observable
  behaviour is a clean failure that still prints the right resolution. This proves
  Tasks 1-2 work against real `/proc` data and that the toast path is wired.

  First find a live session PID — session filenames *are* the PIDs:

  ```bash
  ls ~/.claude/sessions/
  ```

  Then run, substituting a real pid:

  ```bash
  cargo run -p agent-fleet -- focus 131419; echo "exit=$?"
  ```

  You must see, on **stderr**, a resolution line naming the real bash and konsole pids,
  followed by the chain order and a failure, and on **stdout** the cwd:

  ```
  resolved: pid 131419 -> shell 131044 -> konsole 131015
  chain: konsole -> x11
  focus failed: x11: x11 backend not implemented yet
  cwd: /home/fxxx/projects/claude-overlay
  exit=1
  ```

  Cross-check the resolution against the machine itself:

  ```bash
  for p in $(ls ~/.claude/sessions/ | sed 's/\.json//'); do
    sh=$(awk '{print $4}' /proc/$p/stat); term=$(awk '{print $4}' /proc/$sh/stat)
    echo "claude $p -> shell $sh -> $(cat /proc/$term/comm) $term"
  done
  ```

  The `shell` and terminal pids printed by `agent-fleet focus` must match this listing
  exactly. Also confirm the usage path:

  ```bash
  cargo run -p agent-fleet -- focus; echo "exit=$?"     # expect: usage line, exit=2
  cargo run -p agent-fleet -- focus abc; echo "exit=$?" # expect: usage line, exit=2
  ```

- [ ] **Step 3: Commit**

  ```bash
  git add agent-fleet/src/main.rs
  git commit -m "focus: agent-fleet focus <pid> subcommand"
  ```

---

### Task 4: `X11Focuser` — window activation

The fallback rung. Works for every terminal in `KNOWN_TERMINALS`, gives no tab precision, and provides the `activate` primitive that `KonsoleFocuser` reuses in Task 6.

**Files:** `agent-fleet/Cargo.toml`, `agent-fleet/src/focus/x11.rs`

**Interfaces:**
- `Consumes:` `resolve_terminal`, `FocusTarget`, `FocusError`, `Focuser` (Tasks 1-2)
- `Produces:`
  ```rust
  pub(crate) struct X11 { /* RustConnection + root Window */ }
  impl X11 {
      pub(crate) fn open() -> Result<Self, FocusError>;
      pub(crate) fn windows_for_pid(&self, pid: u32) -> Result<Vec<Window>, FocusError>;
      pub(crate) fn activate(&self, win: Window) -> Result<(), FocusError>;
  }
  pub fn activate_pid(pid: u32) -> Result<(), FocusError>;
  impl Focuser for X11Focuser  // window-level focus for any known terminal
  ```

- [ ] **Step 1: Add the dependency**

  In `agent-fleet/Cargo.toml`, under `[dependencies]`:

  ```toml
  x11rb = "0.13"
  ```

  (`x11rb 0.13.2` is already in the local registry cache.)

- [ ] **Step 2: Implement the X11 backend**

  Replace the whole of `agent-fleet/src/focus/x11.rs`:

  ```rust
  //! X11 window focus: window level only, any terminal, no tab precision.
  //!
  //! Verified on the target machine (X11 / KWin). `_NET_SUPPORTED` advertises
  //! `_NET_CLIENT_LIST`, `_NET_ACTIVE_WINDOW`, `_NET_WM_PID` and `_NET_WM_NAME`;
  //! each Konsole process owns exactly one window, e.g.
  //!   0x0600000d  _NET_WM_PID = 131015  _NET_WM_NAME = "… — Konsole"

  use super::{resolve_terminal, FocusError, FocusTarget, Focuser};
  use crate::proc::ProcessTree;
  use x11rb::connection::{Connection as _, RequestConnection as _};
  use x11rb::protocol::xproto::{
      Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, Window,
  };
  use x11rb::rust_connection::RustConnection;

  /// X11 `CurrentTime`. Declared locally so the code does not depend on where x11rb
  /// happens to re-export the constant.
  const CURRENT_TIME: u32 = 0;

  /// EWMH source indication. 2 = "pager". Deliberate: KWin exempts pager-sourced
  /// activation from focus-stealing prevention, which an application-sourced request
  /// (1) would be subject to — and a focus request the WM silently drops is the exact
  /// failure this whole subsystem exists to avoid.
  const SOURCE_PAGER: u32 = 2;

  pub struct X11Focuser;

  /// A short-lived X11 connection. Opened per operation: focus is a rare, user-driven
  /// action, and holding a socket open for the life of the panel buys nothing.
  pub(crate) struct X11 {
      conn: RustConnection,
      root: Window,
  }

  impl X11 {
      pub(crate) fn open() -> Result<Self, FocusError> {
          let (conn, screen_num) =
              x11rb::connect(None).map_err(|e| FocusError::Io(e.to_string()))?;
          let root = conn
              .setup()
              .roots
              .get(screen_num)
              .ok_or_else(|| FocusError::Io("no screen".to_string()))?
              .root;
          Ok(Self { conn, root })
      }

      fn atom(&self, name: &[u8]) -> Result<Atom, FocusError> {
          Ok(self
              .conn
              .intern_atom(false, name)
              .map_err(|e| FocusError::Io(e.to_string()))?
              .reply()
              .map_err(|e| FocusError::Io(e.to_string()))?
              .atom)
      }

      fn window_list(&self) -> Result<Vec<Window>, FocusError> {
          let atom = self.atom(b"_NET_CLIENT_LIST")?;
          let reply = self
              .conn
              .get_property(false, self.root, atom, AtomEnum::WINDOW, 0, 1024)
              .map_err(|e| FocusError::Io(e.to_string()))?
              .reply()
              .map_err(|e| FocusError::Io(e.to_string()))?;
          Ok(reply.value32().map(|v| v.collect()).unwrap_or_default())
      }

      /// `_NET_WM_PID` is a CARDINAL. Windows without it are simply skipped — plenty
      /// of clients never set it, and that is not an error.
      pub(crate) fn window_pid(&self, win: Window) -> Option<u32> {
          let atom = self.atom(b"_NET_WM_PID").ok()?;
          let reply = self
              .conn
              .get_property(false, win, atom, AtomEnum::CARDINAL, 0, 1)
              .ok()?
              .reply()
              .ok()?;
          reply.value32()?.next()
      }

      pub(crate) fn windows_for_pid(&self, pid: u32) -> Result<Vec<Window>, FocusError> {
          Ok(self
              .window_list()?
              .into_iter()
              .filter(|w| self.window_pid(*w) == Some(pid))
              .collect())
      }

      /// EWMH activation: a `_NET_ACTIVE_WINDOW` client message to the root window.
      pub(crate) fn activate(&self, win: Window) -> Result<(), FocusError> {
          let atom = self.atom(b"_NET_ACTIVE_WINDOW")?;
          let event =
              ClientMessageEvent::new(32, win, atom, [SOURCE_PAGER, CURRENT_TIME, 0, 0, 0]);
          self.conn
              .send_event(
                  false,
                  self.root,
                  EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT,
                  event,
              )
              .map_err(|e| FocusError::Io(e.to_string()))?;
          self.conn
              .flush()
              .map_err(|e| FocusError::Io(e.to_string()))?;
          Ok(())
      }
  }

  /// Raise and focus the first window owned by `pid`. Shared with `KonsoleFocuser`,
  /// which selects the tab over DBus first and then calls this to raise the window.
  pub fn activate_pid(pid: u32) -> Result<(), FocusError> {
      let x = X11::open()?;
      let wins = x.windows_for_pid(pid)?;
      let win = *wins.first().ok_or(FocusError::NoWindow)?;
      x.activate(win)
  }

  impl Focuser for X11Focuser {
      fn name(&self) -> &'static str {
          "x11"
      }

      fn focus(&self, target: &FocusTarget, tree: &dyn ProcessTree) -> Result<(), FocusError> {
          let term = resolve_terminal(target.pid, tree)?;
          activate_pid(term.terminal_pid)
      }
  }
  ```

- [ ] **Step 3: MANUAL VERIFICATION — the window raises**

  **This step is manual: no CI runner has a window manager.** The assertion is a thing
  that happens on your screen.

  Force the X11 rung by putting it first, so Konsole's stub cannot short-circuit it:

  ```bash
  ls ~/.claude/sessions/                       # pick a pid, e.g. 14188
  ```

  Click into some *other* window — a browser, or a different Konsole — so the target
  terminal is definitely not focused. Then, from that other window:

  ```bash
  cargo build -p agent-fleet
  ./target/debug/agent-fleet focus 14188
  ```

  Because `config.focus.prefer` defaults to `["konsole", "x11"]` and the Konsole
  backend is still a stub, the chain falls through to X11. You must see:

  1. On screen: **the Konsole window holding that session comes to the front and takes
     keyboard focus.** Whatever tab it was already showing stays showing — this rung
     has no tab precision, and that is expected.
  2. On stdout: `focused via x11`
  3. On stderr: `focus failed:` must **not** appear.

  Then verify the pid mapping directly:

  ```bash
  xprop -root _NET_ACTIVE_WINDOW           # note the window id
  xprop -id <that id> _NET_WM_PID          # must equal the konsole pid from the
                                           # "resolved:" line on stderr
  ```

  If nothing raises, check `echo $XDG_SESSION_TYPE` is `x11` — under Wayland this
  backend cannot work and is out of scope for v1.

- [ ] **Step 4: Confirm the unit suite is still green**

  ```bash
  cargo test -p agent-fleet focus::
  ```

  Expected: `test result: ok. 14 passed; 0 failed`. (The X11 code has no unit tests by
  design; it is verified above.)

- [ ] **Step 5: Commit**

  ```bash
  git add agent-fleet/Cargo.toml agent-fleet/src/focus/x11.rs
  git commit -m "focus: X11Focuser raises a terminal window via _NET_ACTIVE_WINDOW"
  ```

---

### Task 5: `KonsoleFocuser` — exact tab selection over DBus

Steps ②③④ of spec §7, and the reason the subsystem is exact rather than heuristic. The window is **not** raised yet — that is Task 6 — which keeps this task's manual verification unambiguous: only the tab changes.

**Files:** `agent-fleet/Cargo.toml`, `agent-fleet/src/focus/konsole.rs`

**Interfaces:**
- `Consumes:` `resolve_terminal`, `TerminalProc`, `FocusError`, `Focuser` (Tasks 1-2)
- `Produces:`
  ```rust
  pub(crate) fn child_nodes(xml: &str) -> Vec<String>;          // pure, unit-tested
  pub(crate) struct Konsole { /* zbus Connection + service name */ }
  impl Konsole {
      pub(crate) fn attach(terminal_pid: u32) -> Result<Self, FocusError>;
      pub(crate) fn session_for(&self, shell_pid: u32, target_pid: u32) -> Result<i32, FocusError>;
      pub(crate) fn window_for_session(&self, sid: i32) -> Result<i32, FocusError>;
      pub(crate) fn set_current_session(&self, wid: i32, sid: i32) -> Result<(), FocusError>;
  }
  impl Focuser for KonsoleFocuser   // selects the exact tab; no raise yet
  ```

- [ ] **Step 1: Add the dependency**

  In `agent-fleet/Cargo.toml`, under `[dependencies]`:

  ```toml
  zbus = "5"
  ```

  Keep default features: zbus 5's `blocking-api` is on by default, and the blocking API
  is what a one-shot CLI action wants — no async runtime is introduced anywhere.

- [ ] **Step 2: Write the failing test for the introspection parser**

  The one genuinely pure piece of the DBus path is extracting child node names from an
  `Introspect` document. Session paths are **not** contiguous — `konsole-2978` exposes
  `/Sessions/1`, `/Sessions/2` and `/Sessions/4` — so they must be enumerated, and this
  parser is what enumerates them.

  Replace `agent-fleet/src/focus/konsole.rs` with a stub parser plus its tests:

  ```rust
  //! Konsole focus: window plus the exact tab, over the per-instance DBus service.

  use super::{FocusError, FocusTarget, Focuser};
  use crate::proc::ProcessTree;

  pub struct KonsoleFocuser;

  /// Extract child node names from a DBus `Introspect` document.
  ///
  /// Matches only `<node name="…"` so that `<interface name=…>`, `<method name=…>`
  /// and `<arg name=…>` are never picked up, and the unnamed root `<node>` is skipped.
  pub(crate) fn child_nodes(xml: &str) -> Vec<String> {
      let _ = xml;
      Vec::new()
  }

  impl Focuser for KonsoleFocuser {
      fn name(&self) -> &'static str {
          "konsole"
      }

      fn focus(&self, _target: &FocusTarget, _tree: &dyn ProcessTree) -> Result<(), FocusError> {
          Err(FocusError::NoDbus("konsole backend not implemented yet".to_string()))
      }
  }

  #[cfg(test)]
  mod tests {
      use super::*;

      /// Captured verbatim from `qdbus org.kde.konsole-2978 /Sessions
      /// org.freedesktop.DBus.Introspectable.Introspect` on the target machine.
      const SESSIONS_XML: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN"
  "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
  <node>
    <interface name="org.freedesktop.DBus.Introspectable">
      <method name="Introspect">
        <arg name="xml_data" type="s" direction="out"/>
      </method>
    </interface>
    <interface name="org.freedesktop.DBus.Peer">
      <method name="Ping"/>
      <method name="GetMachineId">
        <arg name="machine_uuid" type="s" direction="out"/>
      </method>
    </interface>
    <node name="1"/>
    <node name="2"/>
    <node name="4"/>
  </node>
  "#;

      const WINDOWS_XML: &str = r#"<node>
    <interface name="org.freedesktop.DBus.Introspectable">
      <method name="Introspect">
        <arg name="xml_data" type="s" direction="out"/>
      </method>
    </interface>
    <node name="1"/>
  </node>
  "#;

      #[test]
      fn parses_non_contiguous_session_nodes() {
          // The real machine really does expose 1, 2, 4 — never assume 1..=n.
          assert_eq!(child_nodes(SESSIONS_XML), vec!["1", "2", "4"]);
      }

      #[test]
      fn parses_a_single_window_node() {
          assert_eq!(child_nodes(WINDOWS_XML), vec!["1"]);
      }

      #[test]
      fn ignores_interface_method_and_arg_names() {
          let xml = r#"<node>
            <interface name="org.kde.konsole.Session">
              <method name="processId"><arg name="pid" type="i"/></method>
            </interface>
          </node>"#;
          assert!(child_nodes(xml).is_empty());
      }

      #[test]
      fn tolerates_junk_and_truncation() {
          assert!(child_nodes("").is_empty());
          assert!(child_nodes("not xml at all").is_empty());
          // Truncated mid-attribute: take what is complete, never panic.
          assert_eq!(child_nodes(r#"<node name="1"/><node name="#), vec!["1"]);
      }
  }
  ```

- [ ] **Step 3: Run the tests and watch them fail**

  ```bash
  cargo test -p agent-fleet focus::konsole
  ```

  Expected:

  ```
  ---- focus::konsole::tests::parses_non_contiguous_session_nodes stdout ----
  assertion `left == right` failed
    left: []
   right: ["1", "2", "4"]
  ...
  test result: FAILED. 2 passed; 2 failed
  ```

- [ ] **Step 4: Implement the parser and the DBus client**

  Replace the whole of `agent-fleet/src/focus/konsole.rs` (keep the `#[cfg(test)] mod tests`
  block from Step 2 verbatim at the end):

  ```rust
  //! Konsole focus: window plus the exact tab, over the per-instance DBus service.
  //!
  //! Verified surface on the target machine:
  //!   org.kde.konsole-<pid>
  //!     /Sessions/N  org.kde.konsole.Session.processId()           -> int  (the shell)
  //!                  org.kde.konsole.Session.foregroundProcessId() -> int  (claude)
  //!                  org.kde.konsole.Session.title(int role)       -> QString
  //!     /Windows/M   org.kde.konsole.Window.sessionList()          -> QStringList
  //!                  org.kde.konsole.Window.currentSession()       -> int
  //!                  org.kde.konsole.Window.setCurrentSession(int)
  //!
  //! Session numbers are NOT contiguous (konsole-2978 exposes /Sessions/1, /2 and /4),
  //! so they are enumerated by introspection and never assumed to be 1..=n.

  use super::{resolve_terminal, FocusError, FocusTarget, Focuser};
  use crate::proc::ProcessTree;
  use zbus::blocking::{Connection, Proxy};

  const SESSION_IFACE: &str = "org.kde.konsole.Session";
  const WINDOW_IFACE: &str = "org.kde.konsole.Window";
  const INTROSPECT_IFACE: &str = "org.freedesktop.DBus.Introspectable";

  pub struct KonsoleFocuser;

  /// Extract child node names from a DBus `Introspect` document.
  ///
  /// Matches only `<node name="…"` so that `<interface name=…>`, `<method name=…>`
  /// and `<arg name=…>` are never picked up, and the unnamed root `<node>` is skipped.
  pub(crate) fn child_nodes(xml: &str) -> Vec<String> {
      const NEEDLE: &str = "<node name=\"";
      let mut out = Vec::new();
      let mut rest = xml;
      while let Some(start) = rest.find(NEEDLE) {
          rest = &rest[start + NEEDLE.len()..];
          match rest.find('"') {
              Some(end) => {
                  out.push(rest[..end].to_string());
                  rest = &rest[end + 1..];
              }
              None => break,
          }
      }
      out
  }

  /// A connection to one Konsole instance's private bus name.
  pub(crate) struct Konsole {
      conn: Connection,
      service: String,
  }

  impl Konsole {
      pub(crate) fn attach(terminal_pid: u32) -> Result<Self, FocusError> {
          let conn = Connection::session().map_err(|e| FocusError::NoDbus(e.to_string()))?;
          Ok(Self { conn, service: format!("org.kde.konsole-{terminal_pid}") })
      }

      fn proxy(&self, path: String, iface: &'static str) -> Result<Proxy<'static>, FocusError> {
          Proxy::new(&self.conn, self.service.clone(), path, iface)
              .map_err(|e| FocusError::NoDbus(e.to_string()))
      }

      /// Numeric child nodes of `path`, e.g. `/Sessions` -> `[1, 2, 4]`.
      fn children(&self, path: &str) -> Result<Vec<i32>, FocusError> {
          let p = self.proxy(path.to_string(), INTROSPECT_IFACE)?;
          let xml: String = p
              .call("Introspect", &())
              .map_err(|e| FocusError::NoDbus(e.to_string()))?;
          Ok(child_nodes(&xml)
              .iter()
              .filter_map(|n| n.parse::<i32>().ok())
              .collect())
      }

      /// `(processId, foregroundProcessId)` for one session. A session that vanishes
      /// mid-enumeration yields zeros rather than aborting the whole search.
      fn session_pids(&self, sid: i32) -> (i32, i32) {
          let Ok(p) = self.proxy(format!("/Sessions/{sid}"), SESSION_IFACE) else {
              return (0, 0);
          };
          let shell: i32 = p.call("processId", &()).unwrap_or(0);
          let fg: i32 = p.call("foregroundProcessId", &()).unwrap_or(0);
          (shell, fg)
      }

      /// The session whose `processId()` is the shell we walked to — spec §7 step ③,
      /// the match that makes the tab exact rather than guessed.
      ///
      /// `foregroundProcessId()` is a secondary matcher: on the target machine it
      /// reports the claude process itself (`/Sessions/1` -> 3994), so it still finds
      /// the right tab in layouts where the ancestor walk sees an extra wrapper
      /// process between Konsole and the shell.
      pub(crate) fn session_for(
          &self,
          shell_pid: u32,
          target_pid: u32,
      ) -> Result<i32, FocusError> {
          let mut fallback = None;
          for sid in self.children("/Sessions")? {
              let (shell, fg) = self.session_pids(sid);
              if shell != 0 && shell == shell_pid as i32 {
                  return Ok(sid);
              }
              if fg != 0 && fg == target_pid as i32 {
                  fallback = Some(sid);
              }
          }
          fallback.ok_or_else(|| {
              FocusError::NoDbus(format!("no konsole session has processId {shell_pid}"))
          })
      }

      /// The window owning session `sid`. `sessionList()` is a QStringList of decimal
      /// ids — `["1", "2", "4"]` — so the entries are parsed, not compared as text.
      pub(crate) fn window_for_session(&self, sid: i32) -> Result<i32, FocusError> {
          for wid in self.children("/Windows")? {
              let p = self.proxy(format!("/Windows/{wid}"), WINDOW_IFACE)?;
              let list: Vec<String> = p
                  .call("sessionList", &())
                  .map_err(|e| FocusError::NoDbus(e.to_string()))?;
              if list.iter().filter_map(|s| s.parse::<i32>().ok()).any(|s| s == sid) {
                  return Ok(wid);
              }
          }
          Err(FocusError::NoDbus(format!("no konsole window owns session {sid}")))
      }

      pub(crate) fn set_current_session(&self, wid: i32, sid: i32) -> Result<(), FocusError> {
          let p = self.proxy(format!("/Windows/{wid}"), WINDOW_IFACE)?;
          p.call::<_, _, ()>("setCurrentSession", &(sid,))
              .map_err(|e| FocusError::NoDbus(e.to_string()))
      }
  }

  impl Focuser for KonsoleFocuser {
      fn name(&self) -> &'static str {
          "konsole"
      }

      fn focus(&self, target: &FocusTarget, tree: &dyn ProcessTree) -> Result<(), FocusError> {
          let term = resolve_terminal(target.pid, tree)?;
          if term.terminal_comm != "konsole" {
              // Not our terminal. Fail fast so the chain reaches X11 without paying
              // for a bus connection and a round trip to a service that cannot exist.
              return Err(FocusError::NoDbus(format!(
                  "terminal is {}, not konsole",
                  term.terminal_comm
              )));
          }
          let k = Konsole::attach(term.terminal_pid)?;
          let sid = k.session_for(term.shell_pid, target.pid)?;
          let wid = k.window_for_session(sid)?;
          k.set_current_session(wid, sid)
      }
  }
  ```

- [ ] **Step 5: Run the tests and watch them pass**

  ```bash
  cargo test -p agent-fleet focus::
  ```

  Expected: `test result: ok. 18 passed; 0 failed` (14 from `focus::tests` + 4 from
  `focus::konsole::tests`).

- [ ] **Step 6: MANUAL VERIFICATION — the exact tab is selected**

  **This step is manual.** It is the single most important verification in the phase:
  it proves tab selection is exact and not a guess.

  Find two Claude sessions sharing one Konsole — on the machine this plan was written
  against, claude 3994 and claude 7857 both live under konsole 2978:

  ```bash
  for p in $(ls ~/.claude/sessions/ | sed 's/\.json//'); do
    sh=$(awk '{print $4}' /proc/$p/stat); term=$(awk '{print $4}' /proc/$sh/stat)
    echo "claude $p -> shell $sh -> $(cat /proc/$term/comm) $term"
  done
  ```

  Pick two rows with the **same** terminal pid. Arrange that Konsole window so you can
  see its tab bar, and leave it visible. Then, from a *different* window:

  ```bash
  cargo build -p agent-fleet
  ./target/debug/agent-fleet focus 3994    # substitute your first pid
  ./target/debug/agent-fleet focus 7857    # substitute your second pid
  ```

  You must see:

  1. **The visible Konsole switches tabs between the two commands** — first to the tab
     running 3994, then to the tab running 7857. The tab changes even though both
     sessions share one `_NET_WM_PID`, which is precisely what `X11Focuser` alone could
     never do.
  2. **The window does not come to the front.** That is correct at this task; Task 6
     adds the raise.
  3. Both print `focused via konsole` on stdout.

  Cross-check that the session it picked is the right one:

  ```bash
  qdbus org.kde.konsole-2978 /Windows/1 org.kde.konsole.Window.currentSession
  # -> N ; then:
  qdbus org.kde.konsole-2978 /Sessions/N org.kde.konsole.Session.processId
  # -> must equal the "shell" pid printed on stderr by the focus command
  ```

  Also verify the fall-through by targeting a session under a non-Konsole terminal (or
  by temporarily setting `prefer = ["konsole"]` in `~/.config/agent-fleet/config.toml`
  and focusing an `xterm`-hosted pid): stderr must read
  `focus failed: dbus: terminal is xterm, not konsole`.

- [ ] **Step 7: Commit**

  ```bash
  git add agent-fleet/Cargo.toml agent-fleet/src/focus/konsole.rs
  git commit -m "focus: KonsoleFocuser selects the exact tab by matching Session.processId"
  ```

---

### Task 6: Raise the Konsole window — the full chain end to end

One line of behaviour, and the moment the deliverable is complete: window **and** tab.

**Files:** `agent-fleet/src/focus/konsole.rs`

**Interfaces:**
- `Consumes:` `x11::activate_pid` (Task 4), `Konsole::set_current_session` (Task 5)
- `Produces:` `KonsoleFocuser::focus` performing all of spec §7 ①–⑤

- [ ] **Step 1: Raise the window after selecting the tab**

  In `agent-fleet/src/focus/konsole.rs`, extend the import line:

  ```rust
  use super::{resolve_terminal, x11, FocusError, FocusTarget, Focuser};
  ```

  and replace the tail of `KonsoleFocuser::focus`:

  ```rust
          let k = Konsole::attach(term.terminal_pid)?;
          let sid = k.session_for(term.shell_pid, target.pid)?;
          let wid = k.window_for_session(sid)?;
          k.set_current_session(wid, sid)?;
          // The tab is selected; now raise the window that holds it. Every Konsole
          // instance on this machine owns exactly one window, so _NET_WM_PID alone
          // identifies it. Task 8 adds disambiguation for the multi-window case.
          x11::activate_pid(term.terminal_pid)
  ```

- [ ] **Step 2: MANUAL VERIFICATION — window raises AND tab switches**

  **This step is manual — it is the phase's acceptance test.**

  Fully obscure the target Konsole: put another window over it, or switch to a
  different virtual desktop. Then from that other window:

  ```bash
  cargo build -p agent-fleet
  ./target/debug/agent-fleet focus <pid-from-~/.claude/sessions>
  ```

  You must see **both** effects in one action:

  1. The Konsole window holding that session **comes to the front and takes keyboard
     focus** — including across virtual desktops.
  2. It is showing **that session's tab**, not whichever tab it had before.
  3. stdout reads `focused via konsole`.

  Repeat with the second pid sharing the same Konsole (from Task 5) — the window should
  stay put and only the tab should change. Then click into a different application and
  run it again; the window must come back.

- [ ] **Step 3: MANUAL VERIFICATION — degradation still works**

  **Also manual.** The fallback path is the reason the chain exists, so prove it fails
  over rather than dying:

  ```bash
  # (a) Konsole unreachable -> X11 rung takes over: window raises, tab does not change.
  DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent \
    ./target/debug/agent-fleet focus <pid>; echo "exit=$?"
  # expect: stderr "dbus: ..."; stdout "focused via x11"; exit=0; the window raises.

  # (b) Nothing works -> the cwd is surfaced for a toast.
  DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent DISPLAY= \
    ./target/debug/agent-fleet focus <pid>; echo "exit=$?"
  # expect: stderr "focus failed: x11: ..."; stdout "cwd: /home/…"; exit=1.
  ```

  Case (b) is what Phase 6 turns into a toast. Confirm the printed cwd is the session's
  actual working directory.

- [ ] **Step 4: Confirm the unit suite is still green and commit**

  ```bash
  cargo test -p agent-fleet focus::
  git add agent-fleet/src/focus/konsole.rs
  git commit -m "focus: raise the konsole window after selecting the tab"
  ```

---

### Task 7: `focused_pid()` and auto-acknowledgment

Spec §5: a session is acknowledged when *"that Konsole tab becomes focused by any means (detected via `_NET_ACTIVE_WINDOW` plus the current-session check, polled at 1 Hz)"*. Phase 3 stubbed `Facts.tab_focused`; this wires it up. The window check alone is not enough — without the current-session half, focusing one tab would acknowledge every session in that window.

**Files:** `agent-fleet/src/focus/x11.rs`, `agent-fleet/src/focus/konsole.rs`, `agent-fleet/src/focus/mod.rs`, `agent-fleet/src/main.rs` (or wherever Phase 3 assembles `Facts`)

**Interfaces:**
- `Consumes:` `X11::window_pid` (Task 4), `Konsole::attach` (Task 5), `resolve_terminal` (Task 1)
- `Produces:`
  ```rust
  pub fn focused_pid() -> Option<u32>;                       // canonical, README §focus
  pub struct FocusProbe { pub active_pid: Option<u32>, pub active_shell_pid: Option<u32> }
  impl FocusProbe {
      pub fn new(active_pid: Option<u32>, active_shell_pid: Option<u32>) -> Self;
      pub fn sample() -> Self;
      pub fn is_focused(&self, session_pid: u32, tree: &dyn ProcessTree) -> bool;
  }
  ```

- [ ] **Step 1: Add the two live readers**

  Append to `agent-fleet/src/focus/x11.rs`, inside `impl X11`:

  ```rust
      fn active_window(&self) -> Option<Window> {
          let atom = self.atom(b"_NET_ACTIVE_WINDOW").ok()?;
          let reply = self
              .conn
              .get_property(false, self.root, atom, AtomEnum::WINDOW, 0, 1)
              .ok()?
              .reply()
              .ok()?;
          // KWin writes 0 when nothing is active (e.g. the desktop has focus).
          reply.value32()?.next().filter(|w| *w != 0)
      }
  ```

  and at module level in the same file:

  ```rust
  /// The PID owning the currently focused window, for auto-acknowledgment (spec §5).
  /// This is the *terminal* pid, never the Claude Code pid.
  pub fn focused_pid() -> Option<u32> {
      let x = X11::open().ok()?;
      let win = x.active_window()?;
      x.window_pid(win)
  }
  ```

  Append to `agent-fleet/src/focus/konsole.rs`, inside `impl Konsole`:

  ```rust
      /// `processId()` of the session currently shown by this instance's first window.
      /// Returns `None` for anything that is not a live Konsole, which is how a
      /// non-Konsole terminal degrades to window-level focus detection.
      pub(crate) fn current_session_shell_pid(&self) -> Option<u32> {
          let windows = self.children("/Windows").ok()?;
          let wid = *windows.first()?;
          let wp = self.proxy(format!("/Windows/{wid}"), WINDOW_IFACE).ok()?;
          let sid: i32 = wp.call("currentSession", &()).ok()?;
          let sp = self.proxy(format!("/Sessions/{sid}"), SESSION_IFACE).ok()?;
          let pid: i32 = sp.call("processId", &()).ok()?;
          u32::try_from(pid).ok()
      }
  ```

- [ ] **Step 2: Add `FocusProbe` with a stub `is_focused`**

  Append to `agent-fleet/src/focus/mod.rs` (module level), and re-export the canonical
  free function:

  ```rust
  pub use x11::focused_pid;

  /// One "what is focused right now" sample, taken once per tick and then asked about
  /// each session. Costs one X11 round trip plus, when the focused window is a
  /// Konsole, one DBus round trip — regardless of how many sessions are tracked.
  #[derive(Clone, Copy, Debug, Default)]
  pub struct FocusProbe {
      /// PID owning the active window — the *terminal*, not the Claude Code process.
      pub active_pid: Option<u32>,
      /// `processId()` of that Konsole window's current session, when it is a Konsole.
      pub active_shell_pid: Option<u32>,
  }

  impl FocusProbe {
      pub fn new(active_pid: Option<u32>, active_shell_pid: Option<u32>) -> Self {
          Self { active_pid, active_shell_pid }
      }

      /// Read the live state: `_NET_ACTIVE_WINDOW` → `_NET_WM_PID`, then that
      /// instance's current session if the PID turns out to be a Konsole.
      pub fn sample() -> Self {
          let active_pid = x11::focused_pid();
          let active_shell_pid = active_pid
              .and_then(|p| konsole::Konsole::attach(p).ok())
              .and_then(|k| k.current_session_shell_pid());
          Self { active_pid, active_shell_pid }
      }

      /// Is the tab running `session_pid` the one the user is actually looking at?
      pub fn is_focused(&self, session_pid: u32, tree: &dyn ProcessTree) -> bool {
          let _ = (session_pid, tree);
          false
      }
  }
  ```

- [ ] **Step 3: Write the failing tests for `is_focused`**

  Append inside `#[cfg(test)] mod tests` in `agent-fleet/src/focus/mod.rs`:

  ```rust
      /// The verified layout: two claude sessions under one konsole (pid 2978),
      /// distinguished only by their shell pids.
      fn shared_konsole() -> FakeTree {
          tree(&[
              (3994, 3013, "claude"),
              (3013, 2978, "bash"),
              (7857, 6167, "claude"),
              (6167, 2978, "bash"),
              (2978, 1, "konsole"),
              (1, 0, "systemd"),
          ])
      }

      #[test]
      fn focused_when_window_and_tab_both_match() {
          let p = FocusProbe::new(Some(2978), Some(3013));
          assert!(p.is_focused(3994, &shared_konsole()));
      }

      #[test]
      fn not_focused_when_a_sibling_tab_is_current() {
          // The window is focused, but it is showing the *other* session's tab. This
          // is the case the current-session check exists for: without it, focusing
          // one tab would silently acknowledge every session in the window.
          let p = FocusProbe::new(Some(2978), Some(3013));
          assert!(!p.is_focused(7857, &shared_konsole()));
      }

      #[test]
      fn not_focused_when_another_window_is_active() {
          let p = FocusProbe::new(Some(12190), Some(3013));
          assert!(!p.is_focused(3994, &shared_konsole()));
      }

      #[test]
      fn window_focus_alone_counts_when_the_tab_is_unknowable() {
          // Non-Konsole terminals expose no tab information; window-level focus is
          // the most we can honestly claim, so we accept it rather than never acking.
          let p = FocusProbe::new(Some(2978), None);
          assert!(p.is_focused(3994, &shared_konsole()));
          assert!(p.is_focused(7857, &shared_konsole()));
      }

      #[test]
      fn nothing_active_means_nothing_focused() {
          assert!(!FocusProbe::new(None, None).is_focused(3994, &shared_konsole()));
          assert!(!FocusProbe::default().is_focused(3994, &shared_konsole()));
      }

      #[test]
      fn a_session_with_no_terminal_is_never_focused() {
          let t = tree(&[(300, 200, "claude"), (200, 1, "sshd"), (1, 0, "systemd")]);
          assert!(!FocusProbe::new(Some(200), None).is_focused(300, &t));
      }
  ```

- [ ] **Step 4: Run the tests and watch them fail**

  ```bash
  cargo test -p agent-fleet focus::
  ```

  Expected: the three tests asserting `true` fail; the ones asserting `false` pass
  against the stub.

  ```
  ---- focus::tests::focused_when_window_and_tab_both_match stdout ----
  assertion failed: p.is_focused(3994, &shared_konsole())
  ...
  test result: FAILED. 21 passed; 3 failed
  ```

- [ ] **Step 5: Implement `is_focused`**

  Replace the stub body in `agent-fleet/src/focus/mod.rs`:

  ```rust
      /// Is the tab running `session_pid` the one the user is actually looking at?
      ///
      /// The window must be active *and*, when we could read Konsole's current
      /// session, that session's shell must be ours. Without the second half every
      /// tab of a focused Konsole would auto-acknowledge — spec §5.
      pub fn is_focused(&self, session_pid: u32, tree: &dyn ProcessTree) -> bool {
          let Some(active) = self.active_pid else {
              return false;
          };
          let Ok(term) = resolve_terminal(session_pid, tree) else {
              return false;
          };
          if term.terminal_pid != active {
              return false;
          }
          match self.active_shell_pid {
              Some(shell) => shell == term.shell_pid,
              // Not a Konsole: window-level focus is all we can honestly know.
              None => true,
          }
      }
  ```

- [ ] **Step 6: Run the tests and watch them pass**

  ```bash
  cargo test -p agent-fleet focus::
  ```

  Expected: `test result: ok. 24 passed; 0 failed`.

- [ ] **Step 7: Wire the probe into the tick that builds `Facts`**

  Phase 3 assembles `Facts` once per tick with `tab_focused` stubbed to `false`. Sample
  once per tick and ask it per session — replace the stubbed field:

  ```rust
  // once per tick, before the per-session loop:
  let probe = crate::focus::FocusProbe::sample();

  // in the per-session Facts construction, replacing `tab_focused: false`:
  tab_focused: probe.is_focused(meta.pid, &tree),
  ```

  Sampling once per tick is deliberate: `is_focused` is then pure and cheap, and the
  1 Hz poll costs one X11 round trip plus at most one DBus round trip in total.

- [ ] **Step 8: MANUAL VERIFICATION — clicking a tab acknowledges it**

  **This step is manual.** Run the Phase 3 headless watcher and drive focus by hand:

  ```bash
  cargo run -p agent-fleet -- watch
  ```

  Then, in a Konsole with two Claude tabs, click between them. The watcher's per-tick
  view must show `tab_focused` true for **only** the session in the visible tab, and it
  must flip when you switch tabs *without* switching windows. Also click away to a
  browser: every session must go false.

  Sanity-check the raw reading independently:

  ```bash
  xprop -root _NET_ACTIVE_WINDOW
  xprop -id <id> _NET_WM_PID
  qdbus org.kde.konsole-<that pid> /Windows/1 org.kde.konsole.Window.currentSession
  ```

- [ ] **Step 9: Commit**

  ```bash
  git add agent-fleet/src/focus/ agent-fleet/src/main.rs
  git commit -m "focus: focused_pid and FocusProbe drive tab auto-acknowledgment"
  ```

---

### Task 8: Multi-window Konsole disambiguation

**Not on the critical path.** All three Konsole instances on the target machine report
exactly one window (`/Windows/1` only), which spec §3 records as a verified finding, so
Task 6's simple `_NET_WM_PID` path is already correct there. This task removes the
latent wrong-window bug for users who split one Konsole process across several windows.

**Files:** `agent-fleet/src/focus/x11.rs`, `agent-fleet/src/focus/konsole.rs`

**Interfaces:**
- `Consumes:` `X11::windows_for_pid`, `X11::activate` (Task 4); `Konsole::session_for`, `Konsole::window_for_session` (Task 5)
- `Produces:`
  ```rust
  impl X11 { pub(crate) fn window_name(&self, win: Window) -> Option<String>; }
  impl Konsole { pub(crate) fn session_title(&self, sid: i32) -> Option<String>; }
  fn activate_konsole_window(k: &Konsole, terminal_pid: u32, sid: i32) -> Result<(), FocusError>;
  ```

- [ ] **Step 1: Read `_NET_WM_NAME` and the session title**

  Append to `agent-fleet/src/focus/x11.rs`, inside `impl X11`:

  ```rust
      /// `_NET_WM_NAME` is UTF8_STRING, which has no `AtomEnum` variant — ask for ANY
      /// type and take the bytes.
      pub(crate) fn window_name(&self, win: Window) -> Option<String> {
          let atom = self.atom(b"_NET_WM_NAME").ok()?;
          let reply = self
              .conn
              .get_property(false, win, atom, AtomEnum::ANY, 0, 1024)
              .ok()?
              .reply()
              .ok()?;
          if reply.value.is_empty() {
              return None;
          }
          Some(String::from_utf8_lossy(&reply.value).into_owned())
      }
  ```

  Append to `agent-fleet/src/focus/konsole.rs`, inside `impl Konsole`, and add the
  title-role constant at module level:

  ```rust
  /// `Session.title(role)`: role 1 is the displayed tab title. (Role 0 is the session
  /// name — it reads "main" on every session here and is useless for matching.)
  const TITLE_ROLE_DISPLAY: i32 = 1;
  ```

  ```rust
      pub(crate) fn session_title(&self, sid: i32) -> Option<String> {
          let p = self.proxy(format!("/Sessions/{sid}"), SESSION_IFACE).ok()?;
          p.call::<_, _, String>("title", &(TITLE_ROLE_DISPLAY,)).ok()
      }
  ```

- [ ] **Step 2: Disambiguate by title, then fall back to any candidate**

  Add to `agent-fleet/src/focus/konsole.rs` at module level:

  ```rust
  /// Raise the window holding session `sid`.
  ///
  /// The simple path — one window per Konsole process — is what every instance on the
  /// target machine reports, so `_NET_WM_PID` alone identifies the window. When one
  /// process owns several windows it no longer does, and we disambiguate on title:
  /// `setCurrentSession` has already run, so the window showing session `sid` now
  /// carries `_NET_WM_NAME` == "<title(1)> — Konsole".
  ///
  /// Matching is `contains`, never equality: the observed window name is
  /// "⠐ Continue previous coding session — Konsole" while `title(1)` is
  /// "⠐ Continue previous coding session", so `==` would never match.
  ///
  /// If nothing matches we activate any candidate rather than failing — the correct
  /// tab is already selected in the correct window, so the user is one alt-tab away
  /// (spec §7).
  fn activate_konsole_window(
      k: &Konsole,
      terminal_pid: u32,
      sid: i32,
  ) -> Result<(), FocusError> {
      let x = x11::X11::open()?;
      let wins = x.windows_for_pid(terminal_pid)?;
      let first = *wins.first().ok_or(FocusError::NoWindow)?;
      if wins.len() == 1 {
          return x.activate(first);
      }
      let title = k.session_title(sid).unwrap_or_default();
      let win = if title.is_empty() {
          first
      } else {
          wins.iter()
              .copied()
              .find(|w| x.window_name(*w).is_some_and(|n| n.contains(&title)))
              .unwrap_or(first)
      };
      x.activate(win)
  }
  ```

  Replace the last line of `KonsoleFocuser::focus`:

  ```rust
          k.set_current_session(wid, sid)?;
          activate_konsole_window(&k, term.terminal_pid, sid)
  ```

  `x11::activate_pid` stays — `X11Focuser` still uses it.

- [ ] **Step 3: MANUAL VERIFICATION — the right window of several is raised**

  **This step is manual, and it needs a setup that does not exist by default.** Create
  a second window in one Konsole *process* (menu → File → New Window, which reuses the
  process; do **not** launch a second `konsole` from the shell, which would fork a new
  process and a new bus name). Confirm the process really owns two windows:

  ```bash
  qdbus org.kde.konsole-<pid>          # must now list /Windows/1 and /Windows/2
  xprop -root _NET_CLIENT_LIST         # two window ids must report the same _NET_WM_PID
  ```

  Start a Claude session in a tab of the **second** window, note its pid from
  `ls ~/.claude/sessions/`, obscure both windows, then:

  ```bash
  ./target/debug/agent-fleet focus <that pid>
  ```

  The **second** window must be the one that comes forward, showing that session's tab.
  Before this task it was a coin flip on `_NET_CLIENT_LIST` order.

  Then re-run the Task 6 verification on a normal single-window Konsole to confirm the
  simple path did not regress.

- [ ] **Step 4: Close the phase green**

  ```bash
  cargo test --workspace
  cargo clippy --workspace -- -D warnings
  ```

  Both must pass. This is the phase's green gate per the README — any `dead_code`
  warnings carried over from the intermediate tasks must be gone, because every helper
  and every `FocusError` variant is now consumed.

- [ ] **Step 5: Commit**

  ```bash
  git add agent-fleet/src/focus/
  git commit -m "focus: disambiguate multi-window konsole by matching _NET_WM_NAME to the tab title"
  ```

---

## Phase 4 exit criteria

- [ ] `agent-fleet focus <pid>` raises the owning Konsole window **and** selects that session's exact tab, verified by hand on two sessions sharing one Konsole process.
- [ ] Killing DBus degrades to a window-only raise; killing X11 too degrades to a printed `cwd` and exit 1. Neither panics.
- [ ] `resolve_terminal` is unit-tested across all eight scenarios, including the pid-1 boundary and unknown terminal `comm` values.
- [ ] `FocusChain` fallthrough is unit-tested with fakes, independent of any real backend.
- [ ] `Facts.tab_focused` is driven by `FocusProbe` and distinguishes sibling tabs in the same window.
- [ ] `cargo test --workspace` and `cargo clippy --workspace -- -D warnings` are green.
