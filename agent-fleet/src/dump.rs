//! `agent-fleet dump-sessions` — print the readers' view of `~/.claude`.
//!
//! Phase 2 has no UI, so this is how the readers get exercised against real
//! data. It also previews Phase 4: the ancestor chain printed per session is
//! exactly what the focus subsystem walks.

use crate::activity::ActivityReader;
use crate::discovery::discover;
use crate::proc::{ProcFs, ProcessTree};

/// `~/.claude`, or `$CLAUDE_CONFIG_DIR` when set.
fn claude_dir() -> std::path::PathBuf {
    if let Ok(dir) = std::env::var("CLAUDE_CONFIG_DIR") {
        return std::path::PathBuf::from(dir);
    }
    let home = std::env::var("HOME").unwrap_or_default();
    std::path::PathBuf::from(home).join(".claude")
}

pub fn dump_sessions() -> anyhow::Result<()> {
    let dir = claude_dir();
    let tree = ProcFs;
    let sessions = discover(&dir, &tree);
    let mut reader = ActivityReader::new(dir.clone());

    println!("{} — {} session file(s)", dir.display(), sessions.len());

    for meta in &sessions {
        let activity = reader.read(meta);
        let chain: Vec<String> = tree
            .ancestors(meta.pid)
            .into_iter()
            .map(|(pid, comm)| format!("{comm}({pid})"))
            .collect();

        println!();
        println!("  {}  pid {}", meta.name, meta.pid);
        println!("    session   {}", meta.session_id.0);
        println!("    cwd       {}", meta.cwd.display());
        println!(
            "    disk      {:?}  waitingFor {}  procStart {}  live {}",
            meta.status,
            meta.waiting_for.as_deref().unwrap_or("-"),
            meta.proc_start,
            meta.live
        );
        println!(
            "    times     started {}  status {}  updated {}  activity {}",
            meta.started_at, meta.status_updated_at, meta.updated_at, activity.last_at
        );
        println!("    step      {}", activity.step);
        println!("    ancestors {}", chain.join(" → "));
    }

    // The second pass must consume no bytes: proof the offsets stick.
    println!();
    println!("second pass (should report the same steps, reading only deltas):");
    for meta in &sessions {
        println!("  {:<24} {}", meta.name, reader.read(meta).step);
    }

    Ok(())
}
