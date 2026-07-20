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
