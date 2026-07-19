# agent-fleet — Implementation Plan (Phase Index)

> **For agentic workers:** This directory splits the [agent-fleet design spec](../../specs/2026-07-19-agent-fleet-design.md) into **6 sequential phases**. Each phase is a self-contained plan that produces working, testable software on its own. Implement them **in order** — later phases consume the exact interfaces earlier phases produce.
>
> **REQUIRED SUB-SKILL:** Use `superpowers:subagent-driven-development` (recommended) or `superpowers:executing-plans` to implement each phase task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build agent-fleet v1 — an always-on-top panel that tracks every live Claude Code session, shows the step each is on, escalates when one needs attention, and focuses the owning terminal window and tab on click.

**Architecture:** Two Cargo crates in a workspace. `fleet-core` is a pure, I/O-free library holding the entire attention model (state derivation, escalation, acknowledgment) so it is exhaustively unit-testable with a fake clock. `agent-fleet` is the eframe/egui binary holding everything that touches the world — filesystem readers, the inotify watcher, DBus/X11 focus, desktop notifications, and the panel.

**Tech Stack:** Rust 2024, eframe/egui (pinned), notify 8 (inotify), serde/serde_json, toml, zbus (DBus), x11rb (X11), notify-rust, anyhow. IBM Plex Sans + Mono vendored under `assets/fonts/`.

---

## Phase map

Build in this order. Phases 1–3 yield a fully headless, verifiable tracker — you can run `agent-fleet watch` against your real sessions and watch transitions print before a single pixel renders. Phase 4 adds focus. Phase 5 adds the outside world. Phase 6 adds the panel.

| Phase | File | Scope | Deliverable |
|---|---|---|---|
| **1** | [`phase-1-core.md`](phase-1-core.md) | workspace, `config`, `fleet-core` | The complete attention model: six states, transition rules, generation-keyed ack, escalation timers. Fake clock, zero I/O. |
| **2** | [`phase-2-readers.md`](phase-2-readers.md) | `discovery`, `activity`, `ProcessTree` | `~/.claude` → `Vec<Facts>`: liveness-checked session enumeration, current-step resolution, incremental transcript tails. |
| **3** | [`phase-3-watch-loop.md`](phase-3-watch-loop.md) | `watch`, `hooks::log`, `Roster`, `agent-fleet watch` | A headless binary that tracks real sessions and prints every transition. **The first end-to-end milestone.** |
| **4** | [`phase-4-focus.md`](phase-4-focus.md) | `focus`, `agent-fleet focus <pid>` | Click-target resolution: `/proc` walk → Konsole DBus → exact tab, with X11 fallback. Exercisable from a shell. |
| **5** | [`phase-5-notify-hooks.md`](phase-5-notify-hooks.md) | `notify_out`, `hooks::install`, CLI | Escalating desktop notifications. **The hooks half is optional** — see the correction note below. |
| **6** | [`phase-6-panel.md`](phase-6-panel.md) | `ui`, `theme`, `main` | The running overlay: transparent always-on-top panel, click-to-focus, verified against the design screenshots. |

> **⚠ Correction landed after the phase files were drafted — read before Phase 1.**
> The spec originally recorded "only `busy`/`idle` are ever written" as a verified
> finding, and the hook layer existed to work around it. **That was wrong.**
> `status` is three-valued (`busy | idle | waiting`) and `waitingFor` names the
> reason — so `Blocked` is directly readable from the filesystem, is *stable* rather
> than surviving a single tick, and arrives with a ready-made step string. See spec
> §3 "Correction" and §5 rule 3.
>
> Consequences for the plan: `DiskStatus` has a third variant (below); `Facts` and
> `SessionMeta` carry `waiting_for`; transition rule 3 is `Waiting → Blocked` and
> the old hook rule shifts to 4; **Phase 5's hooks half is now optional polish** —
> a build without it delivers all six states. Any phase file still asserting the
> two-valued behaviour is stale on that point and the canonical types here win.

> **Phase 6 visual design (authoritative):** the panel's look is fixed by the imported Claude Design project, vendored in **[`docs/design/`](../../../design/)** — design tokens, per-screen anatomy, and HTML→egui translation notes in [`DESIGN.md`](../../../design/DESIGN.md); pixel references in [`screens/`](../../../design/screens/). `phase-6-panel.md` builds `src/ui/theme.rs` from it (Task 1) and verifies the running app against the screenshots (final task). **Those tokens override any placeholder colour sketched in any plan file.**

Each phase file repeats the plan header, its own goal, and per-task `Interfaces: Consumes / Produces` blocks. Types named below are **canonical** — phases must use these exact names and signatures, never invent parallel ones.

---

## Global constraints (apply to every task in every phase)

- **Rust 2024 edition.** Workspace at the repo root; members `fleet-core`, `agent-fleet`.
- **`fleet-core` stays pure.** Its `Cargo.toml` may depend on `serde` only. No `std::fs`, no `std::time`, no `egui`, no networking — ever. Purity is enforced structurally by the crate boundary; if a task tempts you to add an I/O dep to `fleet-core`, the logic belongs in `agent-fleet` instead.
- **All timestamps are `Millis = u64`** — milliseconds since the Unix epoch, exactly as `~/.claude/sessions/*.json` writes them. Never use `SystemTime` or `Instant` inside `fleet-core`; the binary converts once at the boundary. This is what makes the fake clock trivial.
- **`agent-fleet` is read-only on `~/.claude`.** It writes only to `~/.config/agent-fleet/` and `~/.local/state/agent-fleet/`. The single exception is `install-hooks` (Phase 5), which must back up, be idempotent, and write atomically via temp-and-rename.
- **Never trust `status`.** A session file is authoritative for *what Claude said*, never for *whether the process exists*. Every read path liveness-checks `pid` **and** `procStart` against `/proc/<pid>/stat` field 22.
- **Tolerant parsing.** Unknown JSON fields are ignored; missing fields degrade fidelity and never panic. `~/.claude` is another program's implementation detail with no compatibility guarantee.
- **No `unwrap()` / `expect()` / `panic!()` outside `#[cfg(test)]`.** Use `anyhow::Result` in the binary and total functions in the core.
- **Transcripts are read incrementally.** Keep a byte offset per session; seek and read only the delta, parse complete lines only. Never read a whole `.jsonl`. Reset the offset to 0 if the file shrinks.
- **Every phase ends green.** `cargo test --workspace` and `cargo clippy --workspace -- -D warnings` both pass before the phase's final commit.

---

## Canonical types

These are the exact names and signatures every phase must use. Defined in the phase noted; consumed everywhere after.

### `fleet-core` (Phase 1)

```rust
// ---- primitives ----
pub type Millis = u64;                      // ms since Unix epoch

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct SessionId(pub String);

/// The three values Claude Code's status writer emits. Verified against the
/// writer itself (spec §3), not sampled from output. Any OTHER value read from
/// disk maps to `Idle` and must fire the drift canary — see Phase 3's replay test.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DiskStatus { Busy, Idle, Waiting }

// ---- state ----
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SessionState { Busy, Idle, Done, Blocked, Stalled, Failed }

impl SessionState {
    pub fn needs_attention(self) -> bool;   // Done | Blocked | Stalled | Failed
    pub fn label(self) -> &'static str;     // "Busy" | "Idle" | "Done" | …
}

// ---- hook input ----
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HookKind { Notification, Stop }

#[derive(Clone, Copy, Debug)]
pub struct HookEvent { pub kind: HookKind, pub at: Millis }

// ---- the per-tick snapshot the binary assembles ----
#[derive(Clone, Debug)]
pub struct Facts {
    pub pid: u32,
    pub session_id: SessionId,
    pub cwd: String,                        // String, not PathBuf — core is fs-free
    pub name: String,
    pub disk_status: DiskStatus,
    pub waiting_for: Option<String>,        // reason, when disk_status == Waiting
    pub status_updated_at: Millis,
    pub session_file_present: bool,
    pub process_live: bool,                 // pid alive AND procStart matches
    pub last_activity_at: Millis,
    pub step: String,
    pub hook_events: Vec<HookEvent>,        // arrived since the last tick
    pub tab_focused: bool,
}

// ---- what we remember between ticks ----
#[derive(Clone, Debug)]
pub struct Tracked {
    pub state: SessionState,
    pub attention_gen: u64,
    pub acked_gen: Option<u64>,
    pub entered_at: Millis,
    pub notified_at: Option<Millis>,
    pub renotified: bool,
    pub started_at: Millis,
}

impl Tracked {
    pub fn acknowledged(&self) -> bool;     // acked_gen == Some(attention_gen)
    pub fn show_alert(&self) -> bool;       // state.needs_attention() && !acknowledged()
}

#[derive(Clone, Copy, Debug)]
pub struct Thresholds {
    pub stall_after: Millis,
    pub escalate_after: Millis,
    pub renotify_after: Millis,
}

// ---- effects the shell executes ----
#[derive(Clone, PartialEq, Debug)]
pub enum Effect {
    Notify { session_id: SessionId, name: String, state: SessionState, step: String },
    Play,
}

// ---- the pure functions ----
/// Returns None when the session should be dropped from the roster.
pub fn derive(prev: Option<&Tracked>, facts: &Facts, th: &Thresholds, now: Millis)
    -> Option<Tracked>;

/// Escalation timers. Returns the updated Tracked and any effects to run.
pub fn escalate(t: &Tracked, facts: &Facts, th: &Thresholds, now: Millis)
    -> (Tracked, Vec<Effect>);

// ---- the roster (Phase 3 wires this) ----
#[derive(Default)]
pub struct Roster { /* HashMap<SessionId, Tracked> */ }

impl Roster {
    /// On the FIRST tick only, every session is seeded acknowledged
    /// (`acked_gen = attention_gen`) so a backlog of long-finished sessions does
    /// not paint a wall of amber at launch. Spec §5 "Cold start".
    pub fn tick(&mut self, facts: &[Facts], th: &Thresholds, now: Millis) -> Vec<Effect>;
    pub fn acknowledge(&mut self, id: &SessionId);
    pub fn rows(&self, now: Millis) -> Vec<Row>;
    pub fn attention_count(&self) -> usize;   // needs_attention && !acknowledged
}

/// The UI's read model. Phase 6 renders exactly this and nothing else.
#[derive(Clone, Debug)]
pub struct Row {
    pub session_id: SessionId,
    pub pid: u32,
    pub name: String,
    pub cwd: String,
    pub state: SessionState,
    pub step: String,
    pub elapsed_ms: Millis,
    pub show_alert: bool,
}
```

### `agent-fleet` config (Phase 1)

```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge { Left, Right }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config { pub panel: PanelCfg, pub alert: AlertCfg, pub focus: FocusCfg }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PanelCfg {
    pub edge: Edge, pub offset_x: f32, pub offset_y: f32,
    pub width: f32, pub always_on_top: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AlertCfg {
    pub escalate_after: String,   // humantime, e.g. "30s"
    pub renotify_after: String,   // "5m"
    pub stall_after: String,      // "3m"
    pub sound: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FocusCfg { pub prefer: Vec<String> }   // ["konsole", "x11"]

impl Config {
    pub fn load() -> Self;                          // defaults on any failure
    pub fn save(&self) -> anyhow::Result<()>;
    pub fn thresholds(&self) -> fleet_core::Thresholds;
    pub fn path() -> std::path::PathBuf;            // ~/.config/agent-fleet/config.toml
}
```

### `agent-fleet` readers (Phase 2)

```rust
#[derive(Clone, Debug)]
pub struct SessionMeta {
    pub pid: u32,
    pub session_id: SessionId,
    pub cwd: std::path::PathBuf,
    pub name: String,
    pub started_at: Millis,
    pub proc_start: String,
    pub status: DiskStatus,
    pub waiting_for: Option<String>,
    pub status_updated_at: Millis,
    pub updated_at: Millis,
    pub live: bool,                 // pid alive AND proc_start matches
}

pub trait ProcessTree: Send + Sync {
    fn is_live(&self, pid: u32, proc_start: &str) -> bool;
    /// (pid, comm) walking up from `pid`, nearest ancestor first, stopping at pid 1.
    fn ancestors(&self, pid: u32) -> Vec<(u32, String)>;
}

pub struct ProcFs;              // Linux impl
pub struct FakeTree { /* … */ } // test impl

/// Enumerate `<claude_dir>/sessions/*.json`. Never fails; unreadable entries are skipped.
pub fn discover(claude_dir: &Path, tree: &dyn ProcessTree) -> Vec<SessionMeta>;

#[derive(Clone, Debug, Default)]
pub struct Activity { pub step: String, pub last_at: Millis }

pub struct ActivityReader { /* HashMap<SessionId, u64> byte offsets */ }

impl ActivityReader {
    pub fn new(claude_dir: PathBuf) -> Self;
    pub fn read(&mut self, meta: &SessionMeta) -> Activity;
}
```

### `agent-fleet` watch + hooks (Phase 3, 5)

```rust
pub struct Watcher { /* … */ }

impl Watcher {
    pub fn new(claude_dir: &Path, state_dir: &Path) -> anyhow::Result<Self>;
    /// Blocks until a change is seen or `timeout` elapses. Coalesces bursts.
    /// Returns true if a change occurred.
    pub fn wait(&self, timeout: std::time::Duration) -> bool;
}

pub struct HookEventLog { /* path + byte offset */ }

impl HookEventLog {
    pub fn new(path: PathBuf) -> Self;
    /// Reads complete lines appended since the last call.
    pub fn drain(&mut self) -> Vec<(SessionId, HookEvent)>;
    pub fn path() -> PathBuf;   // ~/.local/state/agent-fleet/events.jsonl
}
```

### `agent-fleet` focus (Phase 4)

```rust
#[derive(Clone, Debug)]
pub struct FocusTarget { pub pid: u32, pub cwd: std::path::PathBuf }

#[derive(Debug)]
pub enum FocusError { NoTerminal, NoDbus(String), NoWindow, Io(String) }

pub trait Focuser {
    fn name(&self) -> &'static str;
    fn focus(&self, target: &FocusTarget, tree: &dyn ProcessTree) -> Result<(), FocusError>;
}

pub struct KonsoleFocuser;   // window + exact tab, via org.kde.konsole-<pid>
pub struct X11Focuser;       // window only, via _NET_WM_PID / _NET_ACTIVE_WINDOW

/// Tries each focuser in configured order; returns the name of whichever won.
pub struct FocusChain { /* Vec<Box<dyn Focuser>> */ }

impl FocusChain {
    pub fn from_config(prefer: &[String]) -> Self;
    pub fn focus(&self, target: &FocusTarget, tree: &dyn ProcessTree)
        -> Result<&'static str, FocusError>;
}

/// Which terminal window is focused right now, for auto-acknowledgment.
pub fn focused_pid() -> Option<u32>;
```

### `agent-fleet` notifications (Phase 5)

```rust
pub trait Notifier: Send + Sync {
    fn notify(&self, title: &str, body: &str, urgent: bool);
}

pub struct DesktopNotifier { pub sound: bool }
pub struct NullNotifier;      // tests and --no-notify
```

---

## Test conventions

- Unit tests live inline in `#[cfg(test)] mod tests` next to the code, matching the fastcull convention.
- **`fleet-core` tests pass an explicit `now: Millis`.** There is no clock to fake because there is no clock — every function takes `now` as a parameter. Tests read as timelines: `derive(prev, &facts, &th, 1_000)`, then `…, 31_000)`.
- **Filesystem tests build a fixture `~/.claude` tree** in a unique temp dir (hand-rolled, no `tempfile` dep in the non-dev tree). Every reader test includes at least one malformed and one truncated file.
- **The replay test (Phase 3, final task) is the highest-value test in the plan.** It replays a recorded sequence of real session-file writes through `Roster` and asserts the resulting state timeline. It exists to falsify our model of what Claude Code does — see spec §11.
- **Phase 4 and Phase 6 have manual verification steps.** A window manager cannot be driven in CI. Those tasks state exactly what to run and what you should see.
