//! Test-only helpers. Never compiled into the shipping binary.
//!
//! Hand-rolled rather than pulling in `tempfile`: `agent-fleet` keeps its
//! non-dev dependency tree minimal, and this is thirty lines.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

/// A uniquely-named directory under the system temp dir, removed on drop.
///
/// Unique across concurrent test threads (atomic counter), across
/// concurrent `cargo test` runs (pid), and across reruns (nanos).
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "agent-fleet-{tag}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Absolute path to `rel` inside this dir. Creates nothing.
    pub fn join(&self, rel: &str) -> PathBuf {
        self.path.join(rel)
    }

    /// Creates parent directories, then writes `contents`.
    pub fn write(&self, rel: &str, contents: &str) -> PathBuf {
        let p = self.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).expect("create parent dir");
        }
        std::fs::write(&p, contents).expect("write fixture");
        p
    }

    /// Appends to `rel`, creating it if absent. Models a live writer.
    pub fn append(&self, rel: &str, contents: &str) -> PathBuf {
        use std::io::Write;
        let p = self.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).expect("create parent dir");
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .expect("open for append");
        f.write_all(contents.as_bytes()).expect("append fixture");
        p
    }

    pub fn mkdir(&self, rel: &str) -> PathBuf {
        let p = self.join(rel);
        std::fs::create_dir_all(&p).expect("create dir");
        p
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_dirs_are_unique_and_exist() {
        let a = TempDir::new("unique");
        let b = TempDir::new("unique");
        assert_ne!(a.path(), b.path());
        assert!(a.path().is_dir());
        assert!(b.path().is_dir());
    }

    #[test]
    fn write_creates_parents_and_append_extends() {
        let d = TempDir::new("write");
        d.write("sessions/1.json", "{}");
        assert_eq!(std::fs::read_to_string(d.join("sessions/1.json")).unwrap(), "{}");
        d.append("sessions/1.json", "\nmore");
        assert_eq!(
            std::fs::read_to_string(d.join("sessions/1.json")).unwrap(),
            "{}\nmore"
        );
    }

    #[test]
    fn drop_removes_the_directory() {
        let path = {
            let d = TempDir::new("drop");
            d.write("a/b.txt", "x");
            d.path().to_path_buf()
        };
        assert!(!path.exists());
    }
}
