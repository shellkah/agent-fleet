//! Shared `#[cfg(test)]` helpers for the agent-fleet crate.

use std::path::PathBuf;

/// A unique temp directory for a filesystem test, tagged for readability.
/// Fire-and-forget: no cleanup guard — tests build a throwaway `~/.claude` tree.
pub(crate) fn tmpdir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let p = std::env::temp_dir().join(format!("agent-fleet-{tag}-{nanos}"));
    std::fs::create_dir_all(&p).expect("temp dir");
    p
}
