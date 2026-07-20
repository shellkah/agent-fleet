//! Current step and last-activity time. Transcript reads are incremental.

use crate::discovery::SessionMeta;
use fleet_core::{DiskStatus, Millis, SessionId};
use serde::Deserialize;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// On first sight of a session we seek to the last `TAIL_SEED` bytes rather
/// than reading from byte 0. Observed transcripts reach 1.8 MB and the panel
/// only ever needs the tail.
const TAIL_SEED: u64 = 64 * 1024;

/// Longest step the panel will show; longer is truncated with `…`.
const STEP_MAX: usize = 60;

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
    /// Last `tool_use` and assistant text seen *ever*, not just in the
    /// current delta. A delta with no assistant line is the common case,
    /// and the step must not blink back to a lower rung when it happens.
    last_tool: HashMap<SessionId, String>,
    last_text: HashMap<SessionId, String>,
}

impl ActivityReader {
    pub fn new(claude_dir: PathBuf) -> Self {
        Self {
            claude_dir,
            offsets: HashMap::new(),
            paths: HashMap::new(),
            last_tool: HashMap::new(),
            last_text: HashMap::new(),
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
            step: self.step(meta, &tasks_dir),
            last_at,
        }
    }

    /// The fallback chain from spec §5, in priority order. First rung with
    /// something to say wins; ties are impossible because each rung reads a
    /// different source.
    ///
    /// 0. `waiting_for`, when the session file says `status == "waiting"`
    /// 1. `activeForm` of the `in_progress` task in `tasks/<sid>/*.json`
    /// 2. the last `tool_use` seen anywhere in the transcript
    /// 3. the first non-blank line of the last assistant text
    /// 4. the bare disk status
    ///
    /// Rung 0 sits above rung 1 because the two describe different things:
    /// an in-progress task is what the session set out to do, while
    /// `waiting_for` is what it is stuck on *right now*, written by Claude
    /// Code for the specific dialog on screen. A blocked row reading
    /// "Transitioning to implementation planning" tells you nothing about
    /// the prompt that is actually holding it up.
    ///
    /// The rung-4 match stays exhaustive over all four `DiskStatus`
    /// variants with no catch-all, so a fifth whitelisted value breaks the
    /// build here rather than silently printing `Idle`.
    fn step(&self, meta: &SessionMeta, tasks_dir: &Path) -> String {
        if meta.status == DiskStatus::Waiting {
            let reason = meta.waiting_for.as_deref().unwrap_or_default().trim();
            if !reason.is_empty() {
                return truncate_step(reason);
            }
        }
        if let Some(active) = in_progress_active_form(tasks_dir) {
            return truncate_step(&active);
        }
        if let Some(tool) = self.last_tool.get(&meta.session_id) {
            return tool.clone();
        }
        if let Some(text) = self.last_text.get(&meta.session_id) {
            return text.clone();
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

        let text = String::from_utf8_lossy(complete).into_owned();
        let mut lines = text.lines();
        if known.is_none() && start > 0 {
            lines.next(); // seeded mid-file: the first line is a fragment
        }
        for line in lines {
            self.absorb(meta, line);
        }
    }

    /// Fold one transcript line into the remembered tool / text.
    fn absorb(&mut self, meta: &SessionMeta, line: &str) {
        let Ok(entry) = serde_json::from_str::<RawLine>(line) else {
            return; // one bad line must not poison the rest of the delta
        };
        if entry.r#type.as_deref() != Some("assistant") {
            return; // last-prompt / mode / permission-mode / attachment / …
        }
        let Some(message) = entry.message else {
            return;
        };
        for block in message.content.unwrap_or_default() {
            match block.r#type.as_deref() {
                Some("tool_use") => {
                    let name = block.name.unwrap_or_default();
                    if name.is_empty() {
                        continue;
                    }
                    let step = format_tool(&name, block.input.as_ref(), &meta.cwd);
                    self.last_tool.insert(meta.session_id.clone(), step);
                }
                Some("text") => {
                    let text = block.text.unwrap_or_default();
                    if let Some(first) = text.lines().find(|l| !l.trim().is_empty()) {
                        self.last_text
                            .insert(meta.session_id.clone(), truncate_step(first));
                    }
                }
                _ => {}
            }
        }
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

/// One transcript line. All-optional for the same reason `RawSession` is:
/// a `user` line whose `content` is a bare string simply fails to parse and
/// is skipped, which is the outcome we want anyway.
#[derive(Deserialize)]
struct RawLine {
    r#type: Option<String>,
    message: Option<RawMessage>,
}

#[derive(Deserialize)]
struct RawMessage {
    content: Option<Vec<RawBlock>>,
}

#[derive(Deserialize)]
struct RawBlock {
    r#type: Option<String>,
    name: Option<String>,
    text: Option<String>,
    input: Option<serde_json::Map<String, serde_json::Value>>,
}

/// `("Edit", {"file_path": "/repo/src/main.rs"}, "/repo")` → `"Edit: src/main.rs"`.
///
/// The detail key is probed rather than matched per tool. One session's
/// transcript on this machine contains `ToolSearch`, `DesignSync`,
/// `TaskUpdate` and `Skill`; new tools ship constantly, and an unknown one
/// should still name itself rather than vanish.
fn format_tool(
    name: &str,
    input: Option<&serde_json::Map<String, serde_json::Value>>,
    cwd: &Path,
) -> String {
    const DETAIL_KEYS: [&str; 5] = ["file_path", "description", "pattern", "query", "command"];

    let detail = input.and_then(|map| {
        DETAIL_KEYS.iter().find_map(|key| {
            let value = map.get(*key)?.as_str()?;
            if value.trim().is_empty() {
                return None;
            }
            Some(if *key == "file_path" {
                relativize(value, cwd)
            } else {
                value.trim().to_string()
            })
        })
    });

    match detail {
        Some(d) => truncate_step(&format!("{name}: {d}")),
        None => truncate_step(name),
    }
}

/// A path under `cwd` shows as a relative path; anything else collapses to
/// its file name, which is all the panel has room for.
fn relativize(value: &str, cwd: &Path) -> String {
    let path = Path::new(value);
    if let Ok(rel) = path.strip_prefix(cwd) {
        return rel.to_string_lossy().into_owned();
    }
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| value.to_string())
}

/// Truncates on a char boundary — transcripts are full of non-ASCII, and
/// byte-slicing them panics.
fn truncate_step(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() <= STEP_MAX {
        return s.to_string();
    }
    let mut out: String = s.chars().take(STEP_MAX - 1).collect();
    out.push('…');
    out
}

/// Rung 1: `tasks/<sessionId>/<n>.json` with `status == "in_progress"`.
///
/// Task files are named `1.json` … `10.json`, unpadded, so lexicographic
/// order is `1, 10, 2`. Sorting numerically keeps "the first in-progress
/// task" stable. Sibling `.lock` and `.highwatermark` entries are skipped,
/// and a directory with no JSON at all — observed on a live busy session —
/// simply falls through.
fn in_progress_active_form(tasks_dir: &Path) -> Option<String> {
    let Ok(entries) = std::fs::read_dir(tasks_dir) else {
        return None;
    };

    let mut files: Vec<(u64, PathBuf)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
        .map(|p| {
            let n = p
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(u64::MAX);
            (n, p)
        })
        .collect();
    files.sort();

    for (_, path) in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(task) = serde_json::from_str::<RawTask>(&text) else {
            continue; // torn write, or a shape we do not know
        };
        if task.status.as_deref() != Some("in_progress") {
            continue;
        }
        let active = task.active_form.unwrap_or_default();
        if !active.trim().is_empty() {
            return Some(active);
        }
    }
    None
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTask {
    status: Option<String>,
    active_form: Option<String>,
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

    /// A real assistant line carrying a `tool_use` block, trimmed to the
    /// keys the reader looks at but with the real nesting and field names.
    fn tool_line(name: &str, input_json: &str) -> String {
        format!(
            r#"{{"parentUuid":"a1b2","isSidechain":false,"cwd":"{CWD}","sessionId":"{SID}","version":"2.1.215","gitBranch":"main","type":"assistant","uuid":"bf9e5356-0000-4000-8000-000000000000","timestamp":"2026-07-19T10:45:27.517Z","message":{{"id":"msg_01","role":"assistant","model":"claude-opus-4-8","type":"message","content":[{{"type":"tool_use","id":"toolu_01","name":"{name}","input":{input_json}}}],"stop_reason":null,"usage":{{}}}}}}"#
        )
    }

    /// A real assistant line carrying a `text` block.
    fn text_line(text: &str) -> String {
        format!(
            r#"{{"parentUuid":"a1b2","isSidechain":false,"cwd":"{CWD}","sessionId":"{SID}","type":"assistant","uuid":"bf9e5357-0000-4000-8000-000000000000","timestamp":"2026-07-19T10:45:27.517Z","message":{{"id":"msg_02","role":"assistant","model":"claude-opus-4-8","type":"message","content":[{{"type":"text","text":"{text}"}}],"stop_reason":null,"usage":{{}}}}}}"#
        )
    }

    #[test]
    fn the_last_tool_use_becomes_the_step_relative_to_cwd() {
        let d = TempDir::new("act-tool");
        d.write(
            &transcript_rel(),
            &format!(
                "{META_LINE}\n{}\n",
                tool_line(
                    "Edit",
                    r#"{"file_path":"/home/fxxx/projects/claude-overlay/src/main.rs","old_string":"a","new_string":"b","replace_all":false}"#
                )
            ),
        );

        let mut r = ActivityReader::new(d.path().to_path_buf());
        assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Edit: src/main.rs");
    }

    #[test]
    fn a_tool_use_outranks_an_earlier_or_later_assistant_text() {
        let d = TempDir::new("act-tool-beats-text");
        d.write(
            &transcript_rel(),
            &format!(
                "{}\n{}\n{}\n",
                text_line("First I will look around."),
                tool_line("Read", r#"{"file_path":"/home/fxxx/projects/claude-overlay/Cargo.toml"}"#),
                text_line("That is what I found.")
            ),
        );

        let mut r = ActivityReader::new(d.path().to_path_buf());
        // Spec §5 orders the chain by rung, not by recency: rung 2 wins.
        assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Read: Cargo.toml");
    }

    #[test]
    fn assistant_text_is_used_when_no_tool_use_exists_first_line_only() {
        let d = TempDir::new("act-text");
        d.write(
            &transcript_rel(),
            &format!("{META_LINE}\n{}\n", text_line("Now let me parallelize the six phase files.\\n\\nThen I will review them.")),
        );

        let mut r = ActivityReader::new(d.path().to_path_buf());
        assert_eq!(
            r.read(&meta(DiskStatus::Busy)).step,
            "Now let me parallelize the six phase files."
        );
    }

    #[test]
    fn long_steps_are_truncated_on_a_char_boundary() {
        let long = "é".repeat(200);
        let out = truncate_step(&long);
        assert_eq!(out.chars().count(), STEP_MAX);
        assert!(out.ends_with('…'));
        // The real bug this guards: byte-slicing multi-byte text panics.
        assert!(out.is_char_boundary(out.len()));
    }

    #[test]
    fn detail_keys_are_probed_so_unknown_tools_still_say_something() {
        let cwd = PathBuf::from(CWD);
        let parse = |s: &str| serde_json::from_str::<serde_json::Map<_, _>>(s).unwrap();

        // Real shapes observed on this machine.
        let bash = parse(r#"{"command":"cargo test","description":"Run the test suite"}"#);
        assert_eq!(format_tool("Bash", Some(&bash), &cwd), "Bash: Run the test suite");

        let agent = parse(r#"{"description":"Write phase 6 panel plan","subagent_type":"general-purpose","model":"opus"}"#);
        assert_eq!(format_tool("Agent", Some(&agent), &cwd), "Agent: Write phase 6 panel plan");

        let search = parse(r#"{"query":"select:Read,Edit","max_results":5}"#);
        assert_eq!(format_tool("ToolSearch", Some(&search), &cwd), "ToolSearch: select:Read,Edit");

        // A tool that ships next month with no key we recognise.
        let future = parse(r#"{"somethingNew":{"nested":true}}"#);
        assert_eq!(format_tool("FutureTool", Some(&future), &cwd), "FutureTool");
        assert_eq!(format_tool("FutureTool", None, &cwd), "FutureTool");

        // A file outside cwd collapses to its name; the panel has no room.
        let outside = parse(r#"{"file_path":"/etc/hosts"}"#);
        assert_eq!(format_tool("Read", Some(&outside), &cwd), "Read: hosts");
    }

    #[test]
    fn the_step_survives_a_delta_containing_no_assistant_lines() {
        let d = TempDir::new("act-memory");
        let rel = transcript_rel();
        d.write(
            &rel,
            &format!("{}\n", tool_line("Edit", r#"{"file_path":"/home/fxxx/projects/claude-overlay/src/main.rs"}"#)),
        );

        let mut r = ActivityReader::new(d.path().to_path_buf());
        let m = meta(DiskStatus::Busy);
        assert_eq!(r.read(&m).step, "Edit: src/main.rs");

        // The next delta is nothing but metadata — the common case.
        d.append(&rel, &format!("{META_LINE}\n"));
        d.append(&rel, &format!(r#"{{"type":"permission-mode","permissionMode":"default","sessionId":"{SID}"}}"#));
        d.append(&rel, "\n");

        assert_eq!(
            r.read(&m).step,
            "Edit: src/main.rs",
            "the step must not blink back to the disk status"
        );
    }

    #[test]
    fn a_malformed_line_is_skipped_without_poisoning_the_delta() {
        let d = TempDir::new("act-malformed");
        d.write(
            &transcript_rel(),
            &format!(
                "{}\n{}\n{}\n{}\n",
                "{not json at all",
                r#"{"type":"assistant","message":{"content":"a string, not an array"}}"#,
                r#"{"type":"assistant"}"#,
                tool_line("Write", r#"{"file_path":"/home/fxxx/projects/claude-overlay/docs/x.md","content":"hi"}"#)
            ),
        );

        let mut r = ActivityReader::new(d.path().to_path_buf());
        assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Write: docs/x.md");
    }

    #[test]
    fn a_truncated_final_line_degrades_to_the_previous_step() {
        let d = TempDir::new("act-truncated");
        let good = tool_line("Bash", r#"{"command":"cargo build","description":"Build the crate"}"#);
        let mut body = format!("{good}\n");
        // The process died mid-write, leaving half a line and no newline.
        body.push_str(&tool_line("Edit", r#"{"file_path":"/home"#)[..80]);
        d.write(&transcript_rel(), &body);

        let mut r = ActivityReader::new(d.path().to_path_buf());
        assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Bash: Build the crate");
    }

    /// Verbatim `~/.claude/tasks/<sid>/8.json`, including the absent
    /// trailing newline that Claude Code writes.
    const REAL_TASK_IN_PROGRESS: &str = r#"{
    "id": "8",
    "subject": "Transition to implementation",
    "description": "Invoke writing-plans skill to create the implementation plan",
    "activeForm": "Transitioning to implementation planning",
    "status": "in_progress",
    "blocks": [],
    "blockedBy": []
  }"#;

    /// Verbatim `~/.claude/tasks/<sid>/1.json`.
    const REAL_TASK_COMPLETED: &str = r#"{
    "id": "1",
    "subject": "Explore project context",
    "description": "Check files, docs, recent commits, and verify feasibility",
    "activeForm": "Exploring project context",
    "status": "completed",
    "blocks": [],
    "blockedBy": []
  }"#;

    fn write_edit_transcript(d: &TempDir) {
        d.write(
            &transcript_rel(),
            &format!(
                "{META_LINE}\n{}\n",
                tool_line("Edit", r#"{"file_path":"/home/fxxx/projects/claude-overlay/src/main.rs"}"#)
            ),
        );
    }

    #[test]
    fn waiting_for_outranks_the_in_progress_task() {
        // Rung 0 beats rung 1, which is the only pair in the chain where
        // the winner is not simply the more recent fact. A session holding
        // a permission dialog open still has an in-progress task and a last
        // tool call, and both went stale the moment the dialog appeared:
        // what the row has to say is what it is waiting for.
        let d = TempDir::new("act-rung0-beats-rung1");
        write_edit_transcript(&d);
        d.write(&format!("tasks/{SID}/8.json"), REAL_TASK_IN_PROGRESS);

        let mut r = ActivityReader::new(d.path().to_path_buf());

        // Busy: rung 1 wins, because rung 0 has nothing to offer.
        assert_eq!(
            r.read(&meta(DiskStatus::Busy)).step,
            "Transitioning to implementation planning"
        );

        // The same session and the same files, now holding a dialog open.
        assert_eq!(r.read(&meta_waiting("input needed")).step, "input needed");
    }

    #[test]
    fn an_in_progress_task_outranks_the_transcript() {
        let d = TempDir::new("act-rung1");
        write_edit_transcript(&d);
        d.write(&format!("tasks/{SID}/1.json"), REAL_TASK_COMPLETED);
        d.write(&format!("tasks/{SID}/8.json"), REAL_TASK_IN_PROGRESS);

        let mut r = ActivityReader::new(d.path().to_path_buf());
        assert_eq!(
            r.read(&meta(DiskStatus::Busy)).step,
            "Transitioning to implementation planning"
        );
    }

    #[test]
    fn non_json_siblings_in_the_task_directory_are_ignored() {
        // A real task directory contains `.lock` (0 bytes) and
        // `.highwatermark` (a bare integer) next to the numbered files.
        let d = TempDir::new("act-siblings");
        write_edit_transcript(&d);
        d.write(&format!("tasks/{SID}/.lock"), "");
        d.write(&format!("tasks/{SID}/.highwatermark"), "6");
        d.write(&format!("tasks/{SID}/8.json"), REAL_TASK_IN_PROGRESS);

        let mut r = ActivityReader::new(d.path().to_path_buf());
        assert_eq!(
            r.read(&meta(DiskStatus::Busy)).step,
            "Transitioning to implementation planning"
        );
    }

    #[test]
    fn task_files_are_ordered_numerically_not_lexicographically() {
        // Unpadded names sort as 1, 10, 2 as strings. Two in-progress tasks
        // is not supposed to happen, but the pick must still be stable.
        let d = TempDir::new("act-order");
        write_edit_transcript(&d);
        d.write(
            &format!("tasks/{SID}/2.json"),
            r#"{"id":"2","activeForm":"Second task","status":"in_progress"}"#,
        );
        d.write(
            &format!("tasks/{SID}/10.json"),
            r#"{"id":"10","activeForm":"Tenth task","status":"in_progress"}"#,
        );

        let mut r = ActivityReader::new(d.path().to_path_buf());
        assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Second task");
    }

    #[test]
    fn only_completed_tasks_fall_through_to_the_transcript() {
        let d = TempDir::new("act-rung1-through");
        write_edit_transcript(&d);
        d.write(&format!("tasks/{SID}/1.json"), REAL_TASK_COMPLETED);

        let mut r = ActivityReader::new(d.path().to_path_buf());
        assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Edit: src/main.rs");
    }

    #[test]
    fn a_task_directory_with_no_json_files_falls_through() {
        // Observed on a live `busy` session: only `.lock` and
        // `.highwatermark` in the directory.
        let d = TempDir::new("act-emptytasks");
        write_edit_transcript(&d);
        d.write(&format!("tasks/{SID}/.lock"), "");
        d.write(&format!("tasks/{SID}/.highwatermark"), "6");

        let mut r = ActivityReader::new(d.path().to_path_buf());
        assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Edit: src/main.rs");
    }

    #[test]
    fn malformed_and_truncated_task_files_fall_through() {
        let d = TempDir::new("act-badtasks");
        write_edit_transcript(&d);
        d.write(&format!("tasks/{SID}/1.json"), "{\"id\": \"1\", \"stat");
        d.write(&format!("tasks/{SID}/2.json"), &REAL_TASK_IN_PROGRESS[..40]);
        d.write(&format!("tasks/{SID}/3.json"), "");
        // An in-progress task with a blank activeForm carries no information.
        d.write(
            &format!("tasks/{SID}/4.json"),
            r#"{"id":"4","activeForm":"   ","status":"in_progress"}"#,
        );

        let mut r = ActivityReader::new(d.path().to_path_buf());
        assert_eq!(r.read(&meta(DiskStatus::Busy)).step, "Edit: src/main.rs");
    }

    #[test]
    fn the_whole_chain_falls_through_rung_by_rung() {
        let d = TempDir::new("act-chain");
        let rel = transcript_rel();
        let mut r = ActivityReader::new(d.path().to_path_buf());
        let m = meta(DiskStatus::Busy);

        // Rung 4: nothing on disk but the session file.
        d.write(&rel, &format!("{META_LINE}\n"));
        assert_eq!(r.read(&m).step, "Busy");

        // Rung 3: an assistant text arrives.
        d.append(&rel, &format!("{}\n", text_line("Reading the spec now.")));
        assert_eq!(r.read(&m).step, "Reading the spec now.");

        // Rung 2: a tool_use outranks it.
        d.append(
            &rel,
            &format!("{}\n", tool_line("Bash", r#"{"command":"cargo test","description":"Run the suite"}"#)),
        );
        assert_eq!(r.read(&m).step, "Bash: Run the suite");

        // Rung 1: an in-progress task outranks everything.
        d.write(&format!("tasks/{SID}/8.json"), REAL_TASK_IN_PROGRESS);
        assert_eq!(r.read(&m).step, "Transitioning to implementation planning");

        // …and when that task completes, the chain falls back to rung 2.
        d.write(&format!("tasks/{SID}/8.json"), REAL_TASK_COMPLETED);
        assert_eq!(r.read(&m).step, "Bash: Run the suite");

        // Rung 0: a dialog opens, and it outranks every rung below —
        // including an in-progress task put back on disk underneath it.
        d.write(&format!("tasks/{SID}/8.json"), REAL_TASK_IN_PROGRESS);
        assert_eq!(
            r.read(&meta_waiting("sandbox request")).step,
            "sandbox request"
        );
    }

    #[test]
    fn a_long_active_form_is_truncated() {
        let d = TempDir::new("act-longtask");
        write_edit_transcript(&d);
        let long = "Doing something with a really very extremely long name indeed and then some";
        d.write(
            &format!("tasks/{SID}/1.json"),
            &format!(r#"{{"id":"1","activeForm":"{long}","status":"in_progress"}}"#),
        );

        let mut r = ActivityReader::new(d.path().to_path_buf());
        let step = r.read(&meta(DiskStatus::Busy)).step;
        assert_eq!(step.chars().count(), STEP_MAX);
        assert!(step.ends_with('…'));
    }
}
