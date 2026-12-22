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
use std::time::Duration;

use serde::{Deserialize, Serialize};
use similar::TextDiff;
use walkdir::WalkDir;

use crate::agent::{INTERRUPTED, SKIPPED};
use crate::messages::Message;

/// Directories never fingerprinted. Reports list the ones present, so a
/// reviewer knows where changes would go unseen.
const SKIPPED_DIRS: &[&str] = &[".git", "node_modules", "target", ".venv", "__pycache__"];
const MAX_FILES: usize = 50_000;
const MAX_COMMAND_OUTPUT: usize = 2_000;

// Diffs need the old text, so a snapshot keeps file contents in memory.
/// Bytes: larger files are fingerprinted but get no diff.
const MAX_TEXT_FILE: usize = 256 * 1024;
/// Bytes: all the text one snapshot may hold.
const MAX_SNAPSHOT_TEXT: usize = 32 * 1024 * 1024;
/// Characters: longer diffs are cut, so a report stays readable.
const MAX_FILE_DIFF: usize = 8_000;
const MAX_REPORT_DIFF: usize = 40_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Created,
    Modified,
    Deleted,
}

/// Who made a change, as far as the gateway can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The subagent's file tools wrote it, and it is still as they left it.
    Subagent,
    /// The subagent wrote it, then it changed again: the diff mixes in
    /// someone else's edit.
    ChangedAfter,
    /// Not written by the file tools, but the run also ran commands (or is a
    /// CLI agent) that could have: it may be the job's or someone else's.
    #[default]
    Unverified,
    /// The run could not have made it: changed outside the job.
    Outside,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    pub change: ChangeKind,
    #[serde(default)]
    pub source: Source,
    /// Changed lines in unified diff format: `-` is the old line, `+` the new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    /// Why there is no diff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_diff: Option<String>,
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
    /// What the run changed (or may have changed).
    pub files: Vec<FileChange>,
    /// Changed during the run by someone else; not the job's work.
    #[serde(default)]
    pub outside_changes: Vec<FileChange>,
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
/// `later` holds the reports of the same job's later runs, if any.
pub fn concerns(report: &Report, later: &[&Report]) -> Vec<String> {
    // THE RULE: only a command's LAST run counts. Fail then pass is fine; pass
    // then fail is flagged. A run in a later report counts as the last one.
    //
    // To change it:
    // - what counts as a failure: `passed` below (no exit code, such as a
    //   timeout, is a failure today);
    // - what counts as the same command: `same` below (today the exact text and
    //   folder, so `cargo test` and `cargo test -q` are different commands).
    let passed = |run: &CommandRun| run.exit_code == Some(0);
    let same = |a: &CommandRun, b: &CommandRun| {
        a.command.trim() == b.command.trim() && a.cwd == b.cwd
    };

    let mut warnings = Vec::new();
    for (index, run) in report.commands.iter().enumerate() {
        let mut reruns = report.commands[index + 1..]
            .iter()
            .chain(later.iter().flat_map(|report| &report.commands));
        if passed(run) || reruns.any(|rerun| same(run, rerun)) {
            continue;
        }
        let result = run
            .exit_code
            .map_or("no exit code".to_string(), |code| format!("exit {code}"));
        warnings.push(format!("command still fails ({result}): {}", run.command.trim()));
    }

    for file in &report.files {
        if file.source == Source::ChangedAfter {
            warnings.push(format!(
                "{} changed again after the subagent last wrote it: its diff includes edits \
                 from outside this job",
                file.path
            ));
        }
    }
    for path in stray_files(report) {
        warnings.push(format!(
            "stray file left behind: {path} (delete it, unless the task asked for it)"
        ));
    }
    if !report.outside_changes.is_empty() {
        let paths: Vec<&str> = report
            .outside_changes
            .iter()
            .map(|file| file.path.as_str())
            .collect();
        warnings.push(format!(
            "{} file(s) changed outside this job while it ran (not counted as its work): {}",
            paths.len(),
            paths.join(", ")
        ));
    }
    warnings
}

/// Files the run created that look like leftovers: scratch notes, backups,
/// temp files. Computed on read, like `concerns`.
pub fn stray_files(report: &Report) -> Vec<&str> {
    report
        .files
        .iter()
        .filter(|file| file.change == ChangeKind::Created && file.source != Source::Outside)
        .map(|file| file.path.as_str())
        .filter(|path| looks_stray(path))
        .collect()
}

/// A created file whose name says it was never meant to stay.
fn looks_stray(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let stem = name.trim_start_matches('.');
    let stem = stem.split('.').next().unwrap_or(stem);
    let words: Vec<&str> = stem
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    const WORDS: &[&str] = &["scratch", "scratchpad", "tmp", "temp", "wip", "junk"];
    const SUFFIXES: &[&str] = &[".tmp", ".temp", ".bak", ".orig", ".rej", ".swp", ".old", "~"];
    words.iter().any(|word| WORDS.contains(word))
        || SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
        || (words.first() == Some(&"note") || words.last() == Some(&"note"))
            && name.ends_with(".txt")
}

// ---------------------------------------------------------------------------
// Workspace fingerprints
// ---------------------------------------------------------------------------

struct FileState {
    hash: u64,
    /// The contents, or why they were not kept.
    text: Result<String, &'static str>,
}

#[derive(Default)]
pub struct Snapshot {
    files: BTreeMap<String, FileState>,
    skipped: Vec<String>,
    gaps: Vec<String>,
}

/// Fingerprint every file under `root`. Blocking: hashes file contents.
pub fn snapshot(root: &Path, data_dir: &Path) -> Snapshot {
    let mut snap = Snapshot::default();
    let data_dir = data_dir.canonicalize().ok();
    let mut text_left = MAX_SNAPSHOT_TEXT;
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
            Ok(mut state) => {
                let size = state.text.as_ref().map_or(0, String::len);
                if size > text_left {
                    state.text = Err("workspace too large");
                } else {
                    text_left -= size;
                }
                snap.files.insert(name, state);
            }
            Err(error) => snap.gaps.push(format!("could not read {name}: {error}")),
        }
    }
    snap
}

/// The fingerprint `snapshot` would record for this file.
pub fn file_hash(path: &Path) -> std::io::Result<u64> {
    fingerprint(path, false).map(|state| state.hash)
}

/// A path as reports show it: relative to the workspace, with `/`.
pub fn relative_path(root: &Path, path: &Path) -> String {
    relative(root, path)
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn fingerprint(path: &Path, symlink: bool) -> std::io::Result<FileState> {
    let mut hasher = DefaultHasher::new();
    if symlink {
        hasher.write(std::fs::read_link(path)?.to_string_lossy().as_bytes());
        return Ok(FileState {
            hash: hasher.finish(),
            text: Err("symbolic link"),
        });
    }
    let mut file = std::fs::File::open(path)?;
    let mut buffer = [0u8; 16 * 1024];
    let mut contents = if may_hold_secrets(path) {
        Err("may hold secrets")
    } else {
        Ok(Vec::new())
    };
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.write(&buffer[..read]);
        if let Ok(bytes) = &mut contents {
            if bytes.len() + read > MAX_TEXT_FILE {
                contents = Err("file too large");
            } else {
                bytes.extend_from_slice(&buffer[..read]);
            }
        }
    }
    let text = contents.and_then(|bytes| match String::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => Ok(text),
        _ => Err("not a text file"),
    });
    Ok(FileState {
        hash: hasher.finish(),
        text,
    })
}

/// Reports are stored and sent to the main agent, so keys must stay out of them.
fn may_hold_secrets(path: &Path) -> bool {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    name == ".env"
        || (name.starts_with(".env.") && name != ".env.example")
        || name.ends_with(".pem")
        || name.ends_with(".key")
}

/// What a run's own tools did, to tell its changes from anyone else's.
struct Attribution<'a> {
    /// Path -> fingerprint right after the job's file tools last wrote it.
    written: &'a BTreeMap<String, u64>,
    /// The run had another way to change files: commands, or a CLI agent.
    other_writers: bool,
}

impl Attribution<'_> {
    fn source(&self, path: &str, now: Option<&FileState>) -> Source {
        match self.written.get(path) {
            Some(hash) if now.map(|state| state.hash) == Some(*hash) => Source::Subagent,
            Some(_) => Source::ChangedAfter,
            None if self.other_writers => Source::Unverified,
            None => Source::Outside,
        }
    }
}

fn diff(before: &Snapshot, after: &Snapshot, who: &Attribution<'_>) -> Vec<FileChange> {
    let mut paths: Vec<&String> = before.files.keys().chain(after.files.keys()).collect();
    paths.sort();
    paths.dedup();

    let mut changes = Vec::new();
    let mut diff_left = MAX_REPORT_DIFF;
    for path in paths {
        let (old, new) = (before.files.get(path), after.files.get(path));
        let change = match (old, new) {
            (None, _) => ChangeKind::Created,
            (_, None) => ChangeKind::Deleted,
            (Some(old), Some(new)) if old.hash != new.hash => ChangeKind::Modified,
            _ => continue,
        };
        let (diff, no_diff) = match line_diff(old, new, diff_left) {
            Ok(diff) => {
                diff_left = diff_left.saturating_sub(diff.chars().count());
                (Some(diff), None)
            }
            Err(reason) => (None, Some(reason.to_string())),
        };
        changes.push(FileChange {
            path: path.clone(),
            change,
            source: who.source(path, new),
            diff,
            no_diff,
        });
    }
    changes
}

/// The changed lines between two versions of a file, or why they can't be shown.
/// A missing version is a file being created or deleted.
fn line_diff(
    old: Option<&FileState>,
    new: Option<&FileState>,
    budget: usize,
) -> Result<String, &'static str> {
    let text = |state: Option<&'_ FileState>| match state {
        None => Ok(String::new()),
        Some(state) => state.text.clone(),
    };
    let (old, new) = (text(old)?, text(new)?);
    if budget == 0 {
        return Err("report already has too many changes");
    }
    // The timeout makes a huge rewrite fall back to a rougher diff.
    let diff = TextDiff::configure()
        .timeout(Duration::from_millis(200))
        .diff_lines(&old, &new)
        .unified_diff()
        .context_radius(3)
        .to_string();
    let max = budget.min(MAX_FILE_DIFF);
    if diff.chars().count() <= max {
        return Ok(diff);
    }
    let start: String = diff.chars().take(max).collect();
    Ok(format!("{start}\n...[diff truncated]"))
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
                let cut_short = content == INTERRUPTED || content == SKIPPED;
                if call.name != "run_command" || cut_short {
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
    /// From the job's `WriteLog`: what its file tools wrote.
    pub written: &'a BTreeMap<String, u64>,
}

pub fn build_report(run: RunEvidence<'_>) -> Report {
    let union = |a: &[String], b: &[String]| {
        let mut all: Vec<String> = a.iter().chain(b).cloned().collect();
        all.sort();
        all.dedup();
        all
    };
    let commands = commands(run.messages);
    let who = Attribution {
        written: run.written,
        other_writers: !run.commands_visible || !commands.is_empty(),
    };
    let (outside_changes, files) = diff(run.before, run.after, &who)
        .into_iter()
        .partition(|file| file.source == Source::Outside);
    Report {
        outcome: run.outcome.to_string(),
        files,
        outside_changes,
        file_gaps: union(&run.before.gaps, &run.after.gaps),
        skipped_dirs: union(&run.before.skipped, &run.after.skipped),
        commands,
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
