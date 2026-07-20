//! Escalation timers and the effects the shell runs on our behalf.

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

#[cfg(test)]
mod tests {
    // `use super::*` carries Facts, SessionId, SessionState, Thresholds and
    // Tracked in via the module's own imports — the ones Step 3 adds, which
    // is why this file does not compile until Step 3 lands.
    use super::*;
    use crate::state::{DiskStatus, SessionId, Thresholds, derive};
    use crate::testkit::{facts, th, tracked};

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
        assert_eq!(
            fx.len(),
            2,
            "t+5m from entered_at, as the design's table reads"
        );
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
        f.disk_status = DiskStatus::Waiting;
        f.waiting_for = Some("Bash command needs approval".to_string());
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
        let quick = Thresholds {
            escalate_after: 1_000,
            renotify_after: 4_000,
            stall_after: 10,
        };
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
