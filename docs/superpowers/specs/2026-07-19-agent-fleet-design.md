# agent-fleet — Design

**Date:** 2026-07-19
**Status:** Approved, pending implementation plan

## 1. Purpose

Running several Claude Code sessions at once means losing track of which one wants
you. The terminal tabs look identical, and a session that finished ten minutes ago
is indistinguishable from one still working until you click into it.

`agent-fleet` is an always-on-top panel that shows every live Claude Code session,
what step each is on, and which ones need attention. Clicking a row focuses that
session's terminal window and tab.

### Success criteria

A glance at the panel answers "which session needs me?", and one click puts the
cursor there. No hunting through tabs.

## 2. Scope

**In scope for v1:**

- Discover and track all live Claude Code sessions on the local machine
- Show per-session: name, working directory, state, current step, elapsed time
- Distinguish `Busy` / `Idle` / `Done` / `Blocked` / `Stalled` / `Failed`
- Escalating alerts: panel highlight first, desktop notification if unacknowledged
- Click a row to focus the owning terminal window and select the exact tab

**Out of scope for v1** (designed for, not built):

- macOS support — the platform-specific traits exist, the implementations do not
- tmux / screen pane focus
- Wayland
- Subagent and workflow nesting in the panel
- Sending messages back into sessions over the session UDS
- **Claude Code hook installation** — cut; see below

The UDS exclusion deserves a note. Claude Code sessions expose a Unix domain socket
that accepts `{type: "user", message: {...}}` payloads, and the panel already knows
every session — so "reply from the panel" is within reach. It is deliberately
excluded: it turns a monitor into a controller, which is a different product with a
different risk profile. Worth its own spec if wanted later.

### Why hooks were cut

An earlier revision installed `Notification` and `Stop` hooks into the user's
`settings.json`, feeding events to the panel through an append-only file. That
existed to detect `Blocked`, which the spec wrongly believed was undetectable from
the filesystem (§3). Once `status == "waiting"` was found, the layer bought exactly
two things: `Done` confirmed one tick earlier, and Claude Code's own 60-second idle
prompt, which no file expresses. Neither justified its cost:

- It was the **only** component that wrote to `~/.claude`, so removing it makes
  `agent-fleet` unconditionally read-only against another program's state — a much
  easier property to guarantee than "writes carefully, atomically, idempotently".
- It coupled us to the hook payload schema across Claude Code versions, on top of
  the session-file coupling we already cannot avoid.
- It only affected sessions started *after* installation, so the panel's behaviour
  depended on invisible per-session history.

The core keeps no trace: `HookEvent`, `hook_events`, and the transition rule that
consumed them are all gone. Reinstating hooks
later is roughly fifteen lines plus an installer — cheap enough that carrying dead
plumbing for it now would be pure speculative generality.

## 3. Platform baseline

v1 targets the development machine: **Linux / X11 / KDE (KWin) / Konsole**, no tmux.

macOS is a stated eventual goal. The two subsystems that cannot be shared are
process-tree walking (no `/proc`) and window focus (no DBus/X11). Both sit behind
traits so the port is additive rather than a rewrite.

### Verified findings

All of the following were confirmed against a running Claude Code 2.1.215 install
before this design was written. They are the load-bearing assumptions.

| Assumption | Verification |
|---|---|
| Sessions are enumerable | `~/.claude/sessions/<pid>.json`, one per live session |
| Session state is readable | `status` field, whitelisted to `busy`, `shell`, `idle`, `waiting` |
| A blocked session is directly identifiable | `status == "waiting"`, with `waitingFor` naming the reason |
| Current step is readable | `~/.claude/tasks/<sessionId>/<n>.json`, `activeForm` of the `in_progress` task |
| Tool activity is readable | `~/.claude/projects/<enc-cwd>/<sessionId>.jsonl` |
| Terminal is reachable from PID | `/proc` parent walk: `claude → bash → konsole` |
| Konsole exposes per-instance DBus | `org.kde.konsole-<pid>` |
| Exact tab selection is possible | `org.kde.konsole.Window.setCurrentSession(int)` |
| Tab-to-shell mapping is exact | `org.kde.konsole.Session.processId()` |
| One window per Konsole process | All three running instances report exactly 1 window |

#### Correction: `status` is four-valued, and `Blocked` needs no hooks

An earlier draft of this spec recorded "only `busy`/`idle` are ever written" as a
verified finding. **That was wrong**, and it was wrong in the direction that matters:
it justified the entire hook layer. Three independent checks against live session
files caught it. The status writer in 2.1.215 is:

```js
function tdf(e) {
  let t = gNb(e);
  if (t !== undefined) return { status: "waiting", waitingFor: t };
  return { status: e.isLoading || e.delegatedActive ? "busy" : "idle", waitingFor: undefined };
}
function gNb(e) {
  if (e.sandboxHostPrompt || e.workerSandboxPrompt) return "sandbox request";
  if (e.elicitationPrompt)                          return "input needed";
  if (e.managedSettingsSecurityPrompt)              return "dialog open";
  if (e.topDialogWaitingFor !== undefined)          return e.topDialogWaitingFor;
  if (e.pendingWorkerRequest)                       return "worker request";
  if (e.pendingSandboxRequest)                      return "sandbox request";
  if (e.isShowingLocalJSXCommand)                   return "dialog open";
  return undefined;
}
```

And the value is validated against an explicit whitelist before it is written:

```js
lGg = ["busy", "shell", "idle", "waiting"];
function cGg(e) { return lGg.includes(e) ? e : undefined; }
```

**That whitelist is the authoritative domain: four values, no more.** `waitingFor`
carries a human-readable reason — one of `"sandbox request"`, `"input needed"`,
`"dialog open"`, `"worker request"`, or an arbitrary string supplied by whichever
dialog is open, which is where a tool-permission prompt surfaces.

The fourth value, `shell`, was missed *twice* by sampling live files — the first
sweep saw only `busy`/`idle`, the second added `waiting`, and `shell` appeared only
when a session happened to be in shell mode. It is listed here because the
whitelist was finally read directly, which is the only method that terminates.
`shell` needs its own handling and is not merely cosmetic — see §5 rule 4.

Two consequences, both improvements:

1. **`Blocked` is directly readable from the filesystem.** No hooks, no inference,
   no confusion with `Stalled`. A session waiting on you is `status == "waiting"`.
2. **`waitingFor` is a ready-made step string** for a blocked row — better than
   anything a hook payload would have given us, because it names the specific
   reason rather than just signalling that *something* needs attention.

This is what let the hook layer be cut entirely (§2): file-watching alone delivers
all six states, which was not true when the detection approach was chosen.

This correction is exactly the risk in §12 row 1 materialising during design rather
than in production, and it is the reason the replay test exists.

### Session file shape

```json
{
  "pid": 131419,
  "sessionId": "e5cc6d48-a8c9-4b17-b619-ef3065154ec3",
  "cwd": "/home/fxxx/projects/claude-overlay",
  "startedAt": 1784452867509,
  "procStart": "9027978",
  "version": "2.1.215",
  "kind": "interactive",
  "name": "claude-overlay-4f",
  "status": "busy",
  "waitingFor": null,
  "updatedAt": 1784453115035,
  "statusUpdatedAt": 1784453115035
}
```

A blocked session instead reads:

```json
  "status": "waiting",
  "waitingFor": "input needed",
```

`procStart` is the process start time in jiffies. It guards against PID reuse and
must be compared against field 22 of `/proc/<pid>/stat`.

## 4. Architecture

A single Rust binary. An inotify watcher thread feeds change events to the main
thread, which folds them through a pure state core and renders with egui.

```
  ~/.claude/sessions/*.json ─────┐
  ~/.claude/tasks/<sid>/*.json ──┼─▶ watch ─▶ core ─▶ ui
  ~/.claude/projects/**/*.jsonl ─┘
```

Three inputs, one direction, no writes. Everything the panel knows it learned by
reading files another program already maintains, which is what lets `agent-fleet`
be unconditionally read-only against `~/.claude` (§10).

### Layering

```
  ┌─── impure shell ──────────────────────────────┐
  │  watch      inotify → debounced change events │
  │  discovery  sessions/*.json + liveness check  │
  │  activity   current step, incremental tail    │
  │  focus      Focuser trait → Konsole | X11     │
  │  notify_out Notifier trait → notify-rust      │
  │  ui         egui panel, click routing         │
  └───────────────────┬───────────────────────────┘
                      │  facts in, effects out
  ┌───────────────────▼───────────────────────────┐
  │  core (pure: no fs, no clock, no network)     │
  │    state  (facts, prev, now) → (state, events)│
  │    alert  escalation timers, ack tracking     │
  └───────────────────────────────────────────────┘
```

`core` receives a snapshot of facts plus `now` and returns new state plus a list of
effects (`Notify`, `Focus`, `Play`). The shell executes them. Every interesting
decision in the system — transitions, escalation timing, acknowledgment — is
therefore testable with a fake clock and no filesystem.

### Rejected alternatives

**Headless daemon + thin UI client.** Would allow multiple front-ends over a local
socket. Rejected as YAGNI: it buys flexibility not currently needed at the cost of
an IPC protocol, a daemon lifecycle, and two processes to debug. Revisit only if a
headless or remote view is wanted.

**Stateless poll-and-render.** No watcher, no state machine; re-read `~/.claude`
every frame. Rejected because escalation timers need state history and transition
detection needs a previous value, so the state machine reappears anyway — and
re-parsing multi-megabyte transcripts at 2 Hz is wasteful.

## 5. State model

`Idle` and `Done` are distinct states. A session that finished three hours ago and
one that finished eight seconds ago both read `status: "idle"` on disk, but only one
of them wants you.

| State | Meaning | Attention |
|---|---|---|
| `Busy` | Working, transcript growing | — |
| `Idle` | Finished, acknowledged | — |
| `Done` | Finished, unacknowledged | amber |
| `Blocked` | Waiting on permission or an answer | red |
| `Stalled` | Busy but silent beyond threshold | amber |
| `Failed` | Process dead, or last turn errored | red |

Without this split the panel becomes a permanent wall of amber and stops carrying
information.

### Facts

Assembled fresh each tick:

```rust
struct Facts {
    pid: u32,
    session_id: Uuid,
    cwd: PathBuf,
    name: String,
    disk_status: DiskStatus,        // Busy | Shell | Idle | Waiting
    waiting_for: Option<String>,    // the reason, when disk_status == Waiting
    status_updated_at: Timestamp,
    session_file_present: bool,
    process_live: bool,             // pid alive AND procStart matches
    last_activity_at: Timestamp,    // newest mtime across transcript + tasks
    tab_focused: bool,
}
```

### Transition rules

Evaluated in priority order; first match wins.

1. `!session_file_present` → drop from roster (clean exit)
2. `!process_live` → `Failed`
3. `disk_status == Waiting` → `Blocked`, with `waiting_for` as the step text
4. `disk_status == Shell` → `Idle`, **never `Done`**
5. `disk_status == Busy` and `now - last_activity_at > stall_after` → `Stalled`
6. `disk_status == Busy` → `Busy`
7. `disk_status == Idle` and acknowledged → `Idle`
8. `disk_status == Idle` → `Done`

Rule 4 exists to prevent a false alert. `shell` means the user has dropped that
session to a shell — they are sitting *in* it. Folding `shell` into `Idle` and
letting it fall through to rule 8 would raise `Done`, and amber, and a notification
thirty seconds later, every single time anyone types `!` in any session. Rule 4
short-circuits to `Idle` so a session you are personally using never asks for your
attention.

Every rule reads from the session file, so the whole machine is a pure function of
what is on disk plus elapsed time. There is no event stream to be out of sync with.

Rule 3 is what makes `Blocked` *stable*. An earlier revision reached `Blocked` only
through hook events, where it survived exactly one tick — events drain each tick and
a blocked session still reads `busy` on disk, so the next tick fell through to
`Stalled`. Keying it to `waiting` instead means the state persists for exactly as
long as Claude is actually waiting on you.

### Cold start

On the first tick after launch, every session is seeded as **acknowledged**
(`acked_gen = attention_gen`). Without this, starting the panel next to four
long-finished sessions paints an immediate wall of amber and fires four
notifications thirty seconds later, for work you finished hours ago. Attention is
for *changes observed while watching*, not for a backlog. Sessions that transition
afterwards raise attention normally, because the transition bumps `attention_gen`
past the seeded ack.

### Acknowledgment

Acknowledgment is generation-keyed rather than a plain boolean, so that acking once
does not silence a session forever.

Each session carries an `attention_gen: u64`, incremented whenever the session
enters an attention state from a non-attention state, **and also whenever it moves
between two different attention states**. Acknowledging records the current
generation. A session is acknowledged iff `acked_gen == attention_gen`.

The second half of that rule matters: without it, a session that goes
`Done → Blocked` would inherit the acknowledgment of the `Done`, and a permission
prompt would sit silently forever behind an ack the user gave for something else.

Acknowledgment fires on any of:

- The row is clicked
- That Konsole tab becomes focused by any means (detected via `_NET_ACTIVE_WINDOW`
  plus the current-session check, polled at 1 Hz)
- The session leaves the attention state on its own

Acknowledgment silences the alert; it does not by itself change the derived state.
A `Blocked` session stays `Blocked` after you click it — you have not answered the
prompt yet — but it stops escalating.

`Failed` rows persist until dismissed by click or until the session file disappears,
since a crash is worth noticing even late.

### Current-step resolution

A fallback chain, because not every session uses task lists:

1. `tasks/<sid>/*.json` where `status == "in_progress"` → its `activeForm`
   (e.g. *"Exploring project context"*)
2. else the last `tool_use` in the transcript → *"Edit: src/main.rs"*
3. else the last assistant text, first line, truncated
4. else the bare disk status

## 6. Modules

| Module | Responsibility | Depends on |
|---|---|---|
| `core::state` | Facts → state + transition events | nothing (pure) |
| `core::alert` | Escalation timers, ack tracking | nothing (pure) |
| `watch` | inotify over the three sources, debounced | `notify` |
| `discovery` | Enumerate sessions, liveness-check | fs, `ProcessTree` |
| `activity` | Resolve current step, incremental tail | fs |
| `focus` | `Focuser` trait and implementations | DBus, X11 |
| `notify_out` | `Notifier` trait, desktop notifications | `notify-rust` |
| `ui` | egui panel, click routing | `eframe` |
| `config` | TOML load and defaults | `serde` |
| `cli` | `watch`, `focus`, `record`, `panel` | — |

### Correctness details

**Transcript reads are incremental.** A `HashMap<SessionId, u64>` of byte offsets;
on each write event, seek and read only the delta, parsing complete lines only and
advancing the offset to the last newline. This handles the partial-write race and
keeps idle CPU near zero — transcripts reach several megabytes, and re-parsing them
per tick is not viable. If a file shrinks, reset the offset to 0.

**Liveness is checked, never trusted.** Stale session files are normal: an observed
`fastcull` entry read `"busy"` with an `updatedAt` hours old. The check is PID alive
*and* `procStart` matching `/proc/<pid>/stat` field 22. Without the second half, PID
reuse silently rebinds a row to an unrelated process.

## 7. Focus subsystem

```
claude pid 131419
  └─ /proc walk up ─▶ 131044 (bash) ─▶ 131015 (konsole)    ① ancestor chain
                                          │
       org.kde.konsole-131015 ◀───────────┘                 ② DBus service
                    │
                    ├─ /Sessions/N .processId() == 131044   ③ match shell pid
                    ├─ /Windows/M .setCurrentSession(N)     ④ select tab
                    └─ X11: _NET_WM_PID == 131015           ⑤ raise + activate
                            _NET_ACTIVE_WINDOW
```

Step ③ is what makes this exact rather than heuristic: matching the shell PID from
our own ancestor chain against Konsole's own `processId()` means the tab is never
guessed.

```rust
trait Focuser {
    fn focus(&self, target: &FocusTarget) -> Result<(), FocusError>;
}
```

Chain with graceful degradation:

1. `KonsoleFocuser` — window plus exact tab
2. `X11Focuser` — window only, works for any terminal via `_NET_WM_PID`
3. Toast showing the session's `cwd`, so the user can navigate manually

**Multi-window Konsole.** When one Konsole process owns several windows,
`_NET_WM_PID` no longer identifies a single window. Resolution: after
`setCurrentSession(N)`, match candidate windows by comparing `_NET_WM_NAME` against
`Session.title(1)` of session N. If still ambiguous, activate any candidate — the
correct tab is already selected in the correct window, so the user reaches it with
one alt-tab. This case does not occur on the target machine (all instances report
one window) and is not on the critical path.

**`agent-fleet focus <pid>` is a CLI subcommand.** The riskiest subsystem is also
the hardest to test through a GUI, so it must be exercisable from a shell,
independent of the panel.

## 8. Alerting

Escalating, because the panel is always visible and an immediate popup is redundant
when the user is already looking at the screen.

| Elapsed | Behavior |
|---|---|
| t+0 | Row highlights, badge count increments. Silent. |
| t+30s | Still unacknowledged → desktop notification, optional sound |
| t+5m | Still unacknowledged → re-notify once, then stop permanently |

Applies to all four attention states: `Done`, `Blocked`, `Stalled`, `Failed`.
Escalation state is per attention-generation, so a new attention event after
acknowledgment starts a fresh escalation.

## 9. Configuration

TOML at `~/.config/agent-fleet/config.toml`. All values shown are the defaults.

```toml
[panel]
edge          = "right"        # left | right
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
```

## 10. Failure handling

The theme is *degrade, never crash*. This process runs continuously and is a
spectator to the user's real work.

| Failure | Response |
|---|---|
| Partial or torn JSON read | Skip this tick, retry next — writes are not atomic |
| Stale session file | Liveness check governs, never the `status` field |
| PID reuse | `procStart` must match `/proc/<pid>/stat` field 22 |
| DBus unavailable, or non-Konsole terminal | Fall through the `Focuser` chain |
| `~/.claude` schema drift | Ignore unknown fields; missing fields degrade fidelity |
| Transcript rotated or shrunk | Reset byte offset to 0 |
`agent-fleet` is **read-only on `~/.claude`, without exception.** It writes only to
`~/.config/agent-fleet/`. There is no code path that opens anything under
`~/.claude` for writing, and that is worth preserving as an invariant rather than a
habit: the panel observes another program's live state, and a monitor that can
corrupt what it monitors is a bad trade at any level of care.

This became true when hooks were cut (§2). The hook installer was the only writer,
and "writes to the user's settings.json atomically, idempotently, reversibly, and
preserving every unrelated key" is a property that needs continuous defending.
"Never opens the directory for writing" defends itself.

## 11. Testing strategy

Concentrated where the bugs actually live.

**`core` — table-driven unit tests with a fake clock.** Every transition rule, both
escalation timers, the generation-keyed acknowledgment logic. No filesystem, no
sleeping in tests. This is the bulk of the suite.

**Replay test — the high-value one.** Record a real session's file-write sequence as
a fixture, replay it through `core`, and assert the resulting state timeline. This
targets the most likely failure class: we are reading another program's
undocumented files, so the risk is not "our logic is wrong" but "our model of what
Claude Code does is wrong". A replay fixture catches that, and re-running it against
a new Claude Code version is the regression check when the format drifts.

**`discovery` and `activity`** against a fixture `~/.claude` tree in a tmpdir,
including deliberately malformed and truncated files.

**`focus`** by hand via the CLI subcommand. A window manager cannot be meaningfully
driven in CI.

**No installer tests**, because there is no installer — `agent-fleet` never writes
to `~/.claude` (§10). The test that replaces them is a grep in CI asserting no write
call targets that directory.

## 12. Risks

| Risk | Severity | Mitigation |
|---|---|---|
| `~/.claude` layout changes across Claude Code versions | High | Tolerant parsing, replay fixtures as the regression check, fidelity degrades rather than crashing |
| `busy → idle` does not mean what we assume | Medium | The replay test exists specifically to falsify this before it ships |
| Stall threshold produces false positives on long tool calls | Low | Configurable; `Stalled` is amber not red, and a genuinely blocked session reports `waiting` instead |

The first row is the structural risk of the whole project: `agent-fleet` reads files
that are an implementation detail of another program and carry no compatibility
guarantee. The design's answer is that every reader degrades — a missing or renamed
field costs fidelity, never stability.

**That risk already materialised once, during design.** This spec recorded "only
`busy`/`idle` are ever written" as a *verified finding*, and built the hook layer on
top of it. It was wrong (§3). The error survived a spec self-review and was caught
only when three independent readers checked the claim against live session files
rather than against the spec. Two lessons are now baked into the plan:

- **A field's observed values are not its domain.** Sampling missed `waiting` on the
  first pass and `shell` on the second — each time, no live session happened to be
  in that state. Only reading the writer's own whitelist (`lGg`) terminated the
  question. Enumerating a domain requires reading the writer, never the output.
- **Unknown enum values must be loud.** Readers tolerate unknown `status` values
  without crashing, *and* surface them — a drift canary in the replay test fails on
  any value outside the known set, so the next time this happens it is a red test
  rather than a silently mis-rendered row.
