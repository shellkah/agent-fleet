use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fleet_core::{Effect, Millis, Row, SessionId, SessionState};

use agent_fleet::app::App;
use agent_fleet::config::Config;
use agent_fleet::record::Recorder;
use agent_fleet::watch::Watcher;

/// How long a tick waits for filesystem activity before running anyway.
///
/// `Stalled` and both escalation timers are time-based, not event-based: a
/// session that has gone quiet produces no inotify event by definition, so the
/// loop must wake on its own or the alert never fires.
const TICK_TIMEOUT: Duration = Duration::from_secs(1);

/// The subcommands. Later phases extend this enum in place: Phase 4 adds
/// `Focus { pid }`, Task 7 of this phase adds `Record { .. }`, and Phase 6 adds
/// `Panel { demo }` and makes it the default. (Phase 5's addition is the global
/// `--no-notify` flag, not a subcommand.) Keep the names -- they are user-facing.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// Print every session state transition to stdout. Ctrl-C to stop.
    Watch,
    /// Record a replay fixture from the live sessions to `out` for `seconds`.
    Record { out: PathBuf, seconds: u64 },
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
        Some("record") => parse_record(&rest[1..])?,
        Some(other) => return Err(format!("unknown subcommand: {other}")),
    };
    Ok(Invocation { cmd })
}

fn parse_record(args: &[String]) -> Result<Command, String> {
    let mut out = PathBuf::from("fixture.json");
    let mut seconds: u64 = 120;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| "record: --out needs a value".to_string())?;
                out = PathBuf::from(v);
            }
            "--seconds" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| "record: --seconds needs a value".to_string())?;
                seconds = v.parse::<u64>().map_err(|_| format!("record: invalid --seconds value: {v}"))?;
            }
            other => return Err(format!("record: unknown argument: {other}")),
        }
        i += 1;
    }
    Ok(Command::Record { out, seconds })
}

const USAGE: &str = "\
agent-fleet -- track live Claude Code sessions

USAGE:
    agent-fleet [SUBCOMMAND]

SUBCOMMANDS:
    watch    Print every session state transition to stdout (default)
    record   Record a replay fixture (--out <file> --seconds <n>)
    help     Show this message
";

fn main() -> anyhow::Result<()> {
    // dump-sessions is Phase 2's read-only diagnostic, wired as a pre-parse
    // early-return and deliberately kept out of the Command enum (R7).
    if std::env::args().nth(1).as_deref() == Some("dump-sessions") {
        return agent_fleet::dump::dump_sessions();
    }

    match parse_args(std::env::args().skip(1)) {
        Ok(Invocation { cmd: Command::Watch }) => watch(),
        Ok(Invocation { cmd: Command::Record { out, seconds } }) => record(out, seconds),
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
            match e {
                Effect::Notify { name, state, step, .. } => {
                    println!(
                        "{}  !  {:<20} {:<8} {}",
                        fmt_hms(now),
                        name,
                        state.label(),
                        step
                    );
                }
                // Sound is Phase 5's job (DesktopNotifier { sound }). Phase 3 is
                // headless: intentionally a no-op, left explicit so the seam is visible.
                Effect::Play => {}
            }
        }

        prev = rows.iter().map(|r| (r.session_id.clone(), r.state)).collect();
    }
}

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

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_args_defaults_to_watch() {
        assert_eq!(parse_args(args(&[])).unwrap().cmd, Command::Watch);
        assert_eq!(parse_args(args(&["watch"])).unwrap().cmd, Command::Watch);
    }

    #[test]
    fn parse_args_recognises_every_help_spelling() {
        assert_eq!(parse_args(args(&["help"])).unwrap().cmd, Command::Help);
        assert_eq!(parse_args(args(&["-h"])).unwrap().cmd, Command::Help);
        assert_eq!(parse_args(args(&["--help"])).unwrap().cmd, Command::Help);
    }

    #[test]
    fn parse_args_rejects_an_unknown_subcommand() {
        assert!(parse_args(args(&["bogus"])).is_err());
    }

    #[test]
    fn parse_args_record_applies_defaults() {
        let cmd = parse_args(args(&["record"])).unwrap().cmd;
        assert_eq!(
            cmd,
            Command::Record { out: PathBuf::from("fixture.json"), seconds: 120 }
        );
    }

    #[test]
    fn parse_args_record_parses_both_flags() {
        let cmd = parse_args(args(&["record", "--out", "/tmp/x.json", "--seconds", "60"]))
            .unwrap()
            .cmd;
        assert_eq!(
            cmd,
            Command::Record { out: PathBuf::from("/tmp/x.json"), seconds: 60 }
        );
    }

    #[test]
    fn parse_args_record_rejects_a_malformed_seconds_value() {
        assert!(parse_args(args(&["record", "--seconds", "abc"])).is_err());
    }
}
