//! Review step: evidence of what a subagent actually did, for the main agent
//! to check before accepting the work.
//!
//! Evidence is observed by the gateway (workspace fingerprints and the stored
//! transcript), never taken from the subagent's own summary.
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, VecDeque};
use std::hash::Hasher;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::messages::Message;

/// Directories never fingerprinted. Reports list the ones present, so a
/// reviewer knows where changes would go unseen.
const SKIPPED_DIRS: &[&str] = &[".git", "node_modules", "target", ".venv", "__pycache__"];
const MAX_FILES: usize = 50_000;
const MAX_COMMAND_OUTPUT: usize = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Created,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    pub change: ChangeKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandRun {
    pub command: String,
    pub cwd: Option<String>,
    /// `None` when it never produced one: timed out, failed to start, interrupted.
    pub exit_code: Option<i32>,
    /// The end of the output, where failures usually are.
    pub output: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    /// How the run ended: done, failed or cancelled.
    pub outcome: String,
    pub files: Vec<FileChange>,
    /// Reasons the file list may be incomplete; empty when it is complete.
    pub file_gaps: Vec<String>,
    /// Directories that exist but were not checked for changes.
    pub skipped_dirs: Vec<String>,
    pub commands: Vec<CommandRun>,
    /// False for CLI agents: they run commands the gateway cannot see.
    pub commands_visible: bool,
    /// False when the run stopped mid-task (max turns, error, cancel).
    pub final_answer: bool,
    /// Another job used this workspace meanwhile; some changes may be its own.
    pub shared_workspace: bool,
}

/// What the main agent should look at before accepting, one line each.
/// Computed on read, so changing this policy also applies to stored reports.
pub fn concerns(_report: &Report) -> Vec<String> {
    // TODO(human): return a warning for each red flag in the report.
    Vec::new()
}

// ---------------------------------------------------------------------------
// Workspace fingerprints
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct Snapshot {
    files: BTreeMap<String, u64>,
    skipped: Vec<String>,
    gaps: Vec<String>,
}

/// Fingerprint every file under `root`. Blocking: hashes file contents.
pub fn snapshot(root: &Path, data_dir: &Path) -> Snapshot {
    let mut snap = Snapshot::default();
    let data_dir = data_dir.canonicalize().ok();
    let mut walk = WalkDir::new(root).min_depth(1).into_iter();
    while let Some(entry) = walk.next() {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                snap.gaps.push(format!("could not read: {error}"));
                continue;
            }
        };
        let path = entry.path();
        let name = relative(root, path);
        if entry.file_type().is_dir() {
            let skip = SKIPPED_DIRS.iter().any(|dir| entry.file_name() == *dir);
            // The gateway's own database changes during every job.
            if skip || data_dir.as_deref() == Some(path) {
                snap.skipped.push(name);
                walk.skip_current_dir();
            }
            continue;
        }
        if snap.files.len() >= MAX_FILES {
            snap.gaps
                .push(format!("only the first {MAX_FILES} files were checked"));
            break;
        }
        match fingerprint(path, entry.path_is_symlink()) {
            Ok(hash) => {
                snap.files.insert(name, hash);
            }
            Err(error) => snap.gaps.push(format!("could not read {name}: {error}")),
        }
    }
    snap
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn fingerprint(path: &Path, symlink: bool) -> std::io::Result<u64> {
    let mut hasher = DefaultHasher::new();
    if symlink {
        hasher.write(std::fs::read_link(path)?.to_string_lossy().as_bytes());
        return Ok(hasher.finish());
    }
    let mut file = std::fs::File::open(path)?;
    let mut buffer = [0u8; 16 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(hasher.finish());
        }
        hasher.write(&buffer[..read]);
    }
}

fn diff(before: &Snapshot, after: &Snapshot) -> Vec<FileChange> {
    let mut changes = Vec::new();
    for (path, hash) in &after.files {
        let change = match before.files.get(path) {
            None => ChangeKind::Created,
            Some(old) if old != hash => ChangeKind::Modified,
            Some(_) => continue,
        };
        changes.push(FileChange {
            path: path.clone(),
            change,
        });
    }
    for path in before.files.keys() {
        if !after.files.contains_key(path) {
            changes.push(FileChange {
                path: path.clone(),
                change: ChangeKind::Deleted,
            });
        }
    }
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    changes
}

// ---------------------------------------------------------------------------
// Transcript evidence
// ---------------------------------------------------------------------------

fn commands(messages: &[Message]) -> Vec<CommandRun> {
    let mut runs = Vec::new();
    // Tools run in call order, so results pair up by position. Call ids are
    // provider-chosen and not guaranteed unique across turns.
    let mut waiting = VecDeque::new();
    for message in messages {
        match message {
            Message::Assistant { tool_calls, .. } => waiting.extend(tool_calls),
            Message::Tool { content, .. } => {
                let Some(call) = waiting.pop_front() else { continue };
                if call.name != "run_command" {
                    continue;
                }
                let arg = |key: &str| call.arguments.get(key).and_then(|v| v.as_str());
                runs.push(CommandRun {
                    command: arg("command").unwrap_or("(missing command)").to_string(),
                    cwd: arg("cwd").map(str::to_string),
                    exit_code: content
                        .lines()
                        .next()
                        .and_then(|line| line.strip_prefix("exit_code="))
                        .and_then(|code| code.trim().parse().ok()),
                    output: tail(content, MAX_COMMAND_OUTPUT),
                });
            }
            _ => {}
        }
    }
    runs
}

fn tail(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let end: String = text.chars().skip(count - max).collect();
    format!("[truncated]...{end}")
}

fn has_final_answer(messages: &[Message]) -> bool {
    matches!(messages.last(), Some(Message::Assistant { tool_calls, .. }) if tool_calls.is_empty())
}

pub struct RunEvidence<'a> {
    pub outcome: &'a str,
    pub before: &'a Snapshot,
    pub after: &'a Snapshot,
    /// Only the messages this run added.
    pub messages: &'a [Message],
    pub commands_visible: bool,
    pub shared_workspace: bool,
}

pub fn build_report(run: RunEvidence<'_>) -> Report {
    let union = |a: &[String], b: &[String]| {
        let mut all: Vec<String> = a.iter().chain(b).cloned().collect();
        all.sort();
        all.dedup();
        all
    };
    Report {
        outcome: run.outcome.to_string(),
        files: diff(run.before, run.after),
        file_gaps: union(&run.before.gaps, &run.after.gaps),
        skipped_dirs: union(&run.before.skipped, &run.after.skipped),
        commands: commands(run.messages),
        commands_visible: run.commands_visible,
        final_answer: has_final_answer(run.messages),
        shared_workspace: run.shared_workspace,
    }
}

pub async fn snapshot_async(root: PathBuf, data_dir: PathBuf) -> Snapshot {
    tokio::task::spawn_blocking(move || snapshot(&root, &data_dir))
        .await
        .unwrap_or_else(|error| Snapshot {
            gaps: vec![format!("workspace check crashed: {error}")],
            ..Snapshot::default()
        })
}
