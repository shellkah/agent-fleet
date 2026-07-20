//! Current step and last-activity time. Transcript reads are incremental.

use crate::discovery::SessionMeta;
use fleet_core::{DiskStatus, Millis, SessionId};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// On first sight of a session we seek to the last `TAIL_SEED` bytes rather
/// than reading from byte 0. Observed transcripts reach 1.8 MB and the panel
/// only ever needs the tail.
const TAIL_SEED: u64 = 64 * 1024;

#[derive(Clone, Debug, Default)]
pub struct Activity {
    pub step: String,
    pub last_at: Millis,
}

pub struct ActivityReader {
    claude_dir: PathBuf,
    /// Byte offset into each transcript. The whole point: never re-read.
    offsets: HashMap<SessionId, u64>,
    /// Resolved `<enc-cwd>/<sessionId>.jsonl`, cached so the scan fallback
    /// runs at most once per session.
    paths: HashMap<SessionId, PathBuf>,
}

impl ActivityReader {
    pub fn new(claude_dir: PathBuf) -> Self {
        Self {
            claude_dir,
            offsets: HashMap::new(),
            paths: HashMap::new(),
        }
    }

    pub fn read(&mut self, meta: &SessionMeta) -> Activity {
        self.consume_transcript(meta);

        let tasks_dir = self.claude_dir.join("tasks").join(&meta.session_id.0);
        let transcript = self.paths.get(&meta.session_id).cloned();

        // Spec §5: last_activity_at is the newest mtime across transcript
        // and tasks. Deliberately not a parsed timestamp — the final line of
        // a live transcript is often a metadata line with no `timestamp`.
        let last_at = [
            transcript.as_deref().and_then(mtime_millis),
            newest_mtime(&tasks_dir),
        ]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(meta.updated_at);

        Activity {
            step: self.step(meta),
            last_at,
        }
    }

    /// The fallback chain from spec §5. This task builds the two ends of
    /// it — rung 0 and rung 4 — and rungs 1–3 arrive in Tasks 6 and 7.
    ///
    /// Rung 0 is `waiting_for`: when the session file says Claude is
    /// waiting on the user, Claude Code has already written the reason for
    /// the specific dialog it is holding open, and no rung below can beat
    /// it. A `Waiting` session with no reason recorded falls through like
    /// any other status rather than showing an empty step.
    ///
    /// The rung-4 match is exhaustive over all four `DiskStatus` variants
    /// on purpose, with no catch-all: when the whitelist grows a fifth
    /// value, this must fail to compile rather than quietly print `Idle`.
    fn step(&self, meta: &SessionMeta) -> String {
        if meta.status == DiskStatus::Waiting {
            let reason = meta.waiting_for.as_deref().unwrap_or_default().trim();
            if !reason.is_empty() {
                return reason.to_string();
            }
        }
        match meta.status {
            DiskStatus::Busy => "Busy".to_string(),
            DiskStatus::Shell => "Shell".to_string(),
            DiskStatus::Idle => "Idle".to_string(),
            DiskStatus::Waiting => "Waiting".to_string(),
        }
    }

    /// Seek to the stored offset, read the delta, and advance the offset to
    /// the last newline in it. Everything after that newline is a write in
    /// progress and belongs to the next call.
    fn consume_transcript(&mut self, meta: &SessionMeta) {
        let Some(path) = self.transcript_path(meta) else {
            return;
        };
        let Ok(len) = std::fs::metadata(&path).map(|m| m.len()) else {
            return;
        };

        let known = self.offsets.get(&meta.session_id).copied();
        let start = match known {
            // Never read a whole `.jsonl`: start near the end.
            None => len.saturating_sub(TAIL_SEED),
            // Rotated or truncated since the last tick: start over.
            Some(off) if off > len => 0,
            Some(off) => off,
        };
        self.offsets.insert(meta.session_id.clone(), start);
        if start == len {
            return;
        }

        let mut buf = Vec::new();
        {
            let Ok(mut f) = std::fs::File::open(&path) else {
                return;
            };
            if f.seek(SeekFrom::Start(start)).is_err() || f.read_to_end(&mut buf).is_err() {
                return;
            }
        }

        // Complete lines only. A partial trailing write must neither be
        // parsed nor move the offset past itself.
        let Some(last_nl) = buf.iter().rposition(|b| *b == b'\n') else {
            return;
        };
        let complete = &buf[..=last_nl];
        self.offsets
            .insert(meta.session_id.clone(), start + complete.len() as u64);
    }

    /// `<claude_dir>/projects/<enc-cwd>/<sessionId>.jsonl`.
    ///
    /// The `/` → `-` encoding is an undocumented implementation detail, so a
    /// miss falls back to scanning `projects/*/` for the exact filename.
    /// Either result is cached; the scan happens at most once per session.
    fn transcript_path(&mut self, meta: &SessionMeta) -> Option<PathBuf> {
        if let Some(cached) = self.paths.get(&meta.session_id) {
            return Some(cached.clone());
        }

        let projects = self.claude_dir.join("projects");
        let file = format!("{}.jsonl", meta.session_id.0);

        let direct = projects.join(encode_cwd(&meta.cwd)).join(&file);
        let found = if direct.is_file() {
            direct
        } else {
            let mut scan = None;
            if let Ok(entries) = std::fs::read_dir(&projects) {
                for entry in entries.flatten() {
                    let candidate = entry.path().join(&file);
                    if candidate.is_file() {
                        scan = Some(candidate);
                        break;
                    }
                }
            }
            scan?
        };

        self.paths.insert(meta.session_id.clone(), found.clone());
        Some(found)
    }

    #[cfg(test)]
    fn offset_of(&self, id: &SessionId) -> Option<u64> {
        self.offsets.get(id).copied()
    }
}

/// `/home/f/projects/x` → `-home-f-projects-x`, matching the directory
/// names under `~/.claude/projects/`.
fn encode_cwd(cwd: &Path) -> String {
    cwd.to_string_lossy().replace('/', "-")
}

fn mtime_millis(path: &Path) -> Option<Millis> {
    std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as u64)
}

/// Newest mtime among a directory's immediate children.
fn newest_mtime(dir: &Path) -> Option<Millis> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| mtime_millis(&e.path()))
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    const SID: &str = "e5cc6d48-a8c9-4b17-b619-ef3065154ec3";
    const CWD: &str = "/home/fxxx/projects/claude-overlay";
    /// `<enc-cwd>` for CWD: every `/` becomes `-`.
    const ENC: &str = "-home-fxxx-projects-claude-overlay";

    /// Real metadata layout for the fixture session.
    fn meta(status: DiskStatus) -> SessionMeta {
        SessionMeta {
            pid: 131419,
            session_id: SessionId(SID.to_string()),
            cwd: PathBuf::from(CWD),
            name: "claude-overlay-4f".to_string(),
            started_at: 1_784_452_867_509,
            proc_start: "9027978".to_string(),
            status,
            waiting_for: None,
            status_updated_at: 1_784_457_059_237,
            updated_at: 1_784_457_059_237,
            live: true,
        }
    }

    /// The same session holding a dialog open. `status == Waiting` arrives
    /// with its reason in the real files, so the fixture does too.
    fn meta_waiting(reason: &str) -> SessionMeta {
        SessionMeta {
            waiting_for: Some(reason.to_string()),
            ..meta(DiskStatus::Waiting)
        }
    }

    fn transcript_rel() -> String {
        format!("projects/{ENC}/{SID}.jsonl")
    }

    /// Verbatim first line of a real transcript: metadata, not a message.
    const META_LINE: &str = r#"{"type":"last-prompt","leafUuid":"ff22a9c2-dc82-4ad9-81a4-08888508de8e","sessionId":"e5cc6d48-a8c9-4b17-b619-ef3065154ec3"}"#;

    #[test]
    fn falls_back_to_the_bare_disk_status_when_nothing_else_is_known() {
        let d = TempDir::new("act-status");
        d.write(&transcript_rel(), &format!("{META_LINE}\n"));

        // Rung 4, once per whitelisted value. `Shell` and `Waiting` are as
        // real as the other two (spec §3 `lGg`) and must print as
        // themselves rather than collapsing into `Idle`.
        let mut r = ActivityReader::new(d.path().to_path_buf());
        assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Busy");
        assert_eq!(r.read(&meta(DiskStatus::Shell)).step, "Shell");
        assert_eq!(r.read(&meta(DiskStatus::Idle)).step, "Idle");
        // A `Waiting` session with no reason recorded is the degenerate
        // case: rung 0 has nothing to say and the chain falls all the way
        // through rather than printing an empty step.
        assert_eq!(r.read(&meta(DiskStatus::Waiting)).step, "Waiting");
    }

    #[test]
    fn a_waiting_session_shows_its_reason_instead_of_the_bare_status() {
        // Rung 0. `waitingFor` is chosen by Claude Code per dialog, so it
        // names the specific thing the session is stuck on — nothing any
        // lower rung can derive comes close, which is why it sits on top.
        let d = TempDir::new("act-rung0");
        d.write(&transcript_rel(), &format!("{META_LINE}\n"));

        let mut r = ActivityReader::new(d.path().to_path_buf());
        assert_eq!(r.read(&meta_waiting("input needed")).step, "input needed");
        assert_eq!(
            r.read(&meta_waiting("sandbox request")).step,
            "sandbox request"
        );
    }

    #[test]
    fn a_missing_transcript_is_not_an_error() {
        let d = TempDir::new("act-missing");
        d.mkdir("projects");
        let mut r = ActivityReader::new(d.path().to_path_buf());
        let a = r.read(&meta(DiskStatus::Busy));
        assert_eq!(a.step, "Busy");
        assert_eq!(a.last_at, 1_784_457_059_237, "falls back to updatedAt");
    }

    #[test]
    fn a_partial_line_is_not_consumed_and_the_offset_does_not_move() {
        let d = TempDir::new("act-partial");
        let rel = transcript_rel();
        d.write(&rel, &format!("{META_LINE}\n"));

        let mut r = ActivityReader::new(d.path().to_path_buf());
        let m = meta(DiskStatus::Busy);
        r.read(&m);
        let after_complete = r.offset_of(&m.session_id).expect("offset");
        assert_eq!(after_complete, META_LINE.len() as u64 + 1);

        // A writer is mid-line: bytes are on disk with no terminating \n.
        d.append(&rel, r#"{"type":"assistant","message":{"cont"#);
        r.read(&m);
        assert_eq!(
            r.offset_of(&m.session_id),
            Some(after_complete),
            "the offset must not advance into an unterminated line"
        );

        // The writer finishes the line.
        d.append(&rel, "ent\":[]}}\n");
        r.read(&m);
        let after_finish = r.offset_of(&m.session_id).expect("offset");
        assert!(after_finish > after_complete, "now the line is complete");
        assert_eq!(
            after_finish,
            std::fs::metadata(d.join(&rel)).unwrap().len(),
            "the whole file is consumed once every line is terminated"
        );
    }

    #[test]
    fn a_shrunk_transcript_resets_the_offset_to_zero() {
        let d = TempDir::new("act-shrink");
        let rel = transcript_rel();
        let long = format!("{META_LINE}\n").repeat(20);
        d.write(&rel, &long);

        let mut r = ActivityReader::new(d.path().to_path_buf());
        let m = meta(DiskStatus::Busy);
        r.read(&m);
        assert_eq!(r.offset_of(&m.session_id), Some(long.len() as u64));

        // Rotated: a fresh, shorter file at the same path.
        let short = format!("{META_LINE}\n");
        d.write(&rel, &short);
        r.read(&m);
        assert_eq!(
            r.offset_of(&m.session_id),
            Some(short.len() as u64),
            "a file shorter than the offset restarts from 0 and re-reads it"
        );
    }

    #[test]
    fn a_transcript_with_no_newline_at_all_consumes_nothing() {
        let d = TempDir::new("act-nonewline");
        d.write(&transcript_rel(), META_LINE); // no trailing \n

        let mut r = ActivityReader::new(d.path().to_path_buf());
        let m = meta(DiskStatus::Busy);
        r.read(&m);
        assert_eq!(r.offset_of(&m.session_id), Some(0));
    }

    #[test]
    fn first_sight_seeds_near_the_end_instead_of_reading_the_whole_file() {
        let d = TempDir::new("act-seed");
        let rel = transcript_rel();

        // Well over TAIL_SEED bytes of filler, so byte 0 is out of reach.
        let filler = format!(
            r#"{{"type":"mode","mode":"normal","sessionId":"{SID}"}}"#
        );
        let mut body = String::new();
        while body.len() < (TAIL_SEED as usize) * 2 {
            body.push_str(&filler);
            body.push('\n');
        }
        d.write(&rel, &body);

        let mut r = ActivityReader::new(d.path().to_path_buf());
        let m = meta(DiskStatus::Busy);
        r.read(&m);

        let len = std::fs::metadata(d.join(&rel)).unwrap().len();
        assert_eq!(
            r.offset_of(&m.session_id),
            Some(len),
            "after the first read the offset sits at EOF"
        );
        // The seek skipped most of the file rather than reading it.
        assert!(len > TAIL_SEED * 2 - 200);
    }

    #[test]
    fn last_at_is_the_newest_mtime_across_transcript_and_tasks() {
        let d = TempDir::new("act-mtime");
        d.write(&transcript_rel(), &format!("{META_LINE}\n"));
        d.write(&format!("tasks/{SID}/1.json"), "{}");

        let mut r = ActivityReader::new(d.path().to_path_buf());
        let a = r.read(&meta(DiskStatus::Busy));

        // Fixtures were written just now, so last_at must be recent and
        // must not be the (much older) updatedAt from the session file.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        assert!(a.last_at > 1_784_457_059_237, "mtime beats updatedAt");
        assert!(a.last_at <= now + 1000);
    }

    #[test]
    fn the_transcript_is_found_by_scan_when_the_cwd_encoding_does_not_match() {
        // The `/` → `-` encoding is undocumented. If it ever drifts, the
        // reader must still find `<sessionId>.jsonl` under projects/*.
        let d = TempDir::new("act-scan");
        d.write(
            &format!("projects/some-other-encoding/{SID}.jsonl"),
            &format!("{META_LINE}\n"),
        );

        let mut r = ActivityReader::new(d.path().to_path_buf());
        let m = meta(DiskStatus::Busy);
        r.read(&m);
        assert_eq!(
            r.offset_of(&m.session_id),
            Some(META_LINE.len() as u64 + 1),
            "the scan fallback located and consumed the transcript"
        );
    }
}
