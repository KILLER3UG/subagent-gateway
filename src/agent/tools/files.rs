//! File tools, sandboxed to the job's workspace directory.
use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use regex::Regex;
use serde_json::{json, Value};
use walkdir::WalkDir;

use crate::agent::tools::{Tool, ToolSpec, WriteLog};

const MAX_OUTPUT: usize = 20_000;
const MAX_READ_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Clone)]
pub struct Sandbox {
    pub root: PathBuf,
}

impl Sandbox {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> Result<PathBuf, String> {
        self.root
            .canonicalize()
            .map_err(|error| format!("workspace {}: {error}", self.root.display()))
    }

    /// Resolve `path` inside the workspace, rejecting anything that escapes it
    /// (lexically first, then again after resolving symlinks when it exists).
    pub fn target(&self, path: &str, must_exist: bool) -> Result<PathBuf, String> {
        let root = self.root()?;
        let raw = Path::new(path);
        let joined = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            root.join(raw)
        };
        let normalized = normalize(&joined);
        if normalized != root && !normalized.starts_with(&root) {
            return Err(format!("path escapes the workspace: {path}"));
        }
        if must_exist {
            let resolved = normalized
                .canonicalize()
                .map_err(|error| format!("{path}: {error}"))?;
            if resolved != root && !resolved.starts_with(&root) {
                return Err(format!("path escapes the workspace: {path}"));
            }
            Ok(resolved)
        } else {
            Ok(normalized)
        }
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub struct ReadFile {
    pub sandbox: Sandbox,
}

#[async_trait]
impl Tool for ReadFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read_file".into(),
            description:
                "Read a text file from the workspace. Returns a line-count header plus the requested lines."
                    .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path relative to the workspace root." },
                    "offset": { "type": "integer", "description": "First line (1-based). Default 1." },
                    "limit": { "type": "integer", "description": "Max lines. Default 2000." }
                },
                "required": ["path"]
            }),
        }
    }

    async fn call(&self, arguments: Value) -> Result<String, String> {
        let path = arguments
            .get("path")
            .and_then(Value::as_str)
            .ok_or("missing path")?;
        let offset = arguments
            .get("offset")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1) as usize;
        let limit = arguments.get("limit").and_then(Value::as_u64).unwrap_or(2000) as usize;
        let target = self.sandbox.target(path, true)?;
        if !target.is_file() {
            return Err(format!("not a file: {path}"));
        }
        let meta = std::fs::metadata(&target).map_err(|error| format!("{path}: {error}"))?;
        if meta.len() > MAX_READ_BYTES {
            return Err(format!(
                "{path} is too large to read ({} bytes; max {MAX_READ_BYTES} bytes)",
                meta.len()
            ));
        }
        let text = std::fs::read_to_string(&target).map_err(|error| format!("{path}: {error}"))?;
        let lines: Vec<&str> = text.lines().collect();
        let mut body = lines
            .iter()
            .skip(offset - 1)
            .take(limit)
            .copied()
            .collect::<Vec<_>>()
            .join("\n");
        if body.chars().count() > MAX_OUTPUT {
            body = body.chars().take(MAX_OUTPUT).collect::<String>();
            body.push_str("\n...[truncated]");
        }
        Ok(format!("{path} ({} lines)\n{body}", lines.len()))
    }
}

pub struct WriteFile {
    pub sandbox: Sandbox,
    pub writes: WriteLog,
}

/// Verify that the nearest existing ancestor of `path` stays inside `root`
/// (prevents `create_dir_all` from walking through a symlinked parent dir).
fn check_existing_ancestor(root: &Path, path: &Path, shown: &str) -> Result<(), String> {
    let mut cursor = path;
    loop {
        if cursor.exists() || std::fs::symlink_metadata(cursor).is_ok() {
            let resolved = cursor
                .canonicalize()
                .map_err(|error| format!("{shown}: {error}"))?;
            if resolved != root && !resolved.starts_with(root) {
                return Err(format!("path escapes the workspace: {shown}"));
            }
            return Ok(());
        }
        match cursor.parent() {
            Some(parent) => cursor = parent,
            None => return Err(format!("path escapes the workspace: {shown}")),
        }
    }
}

/// Write `content` to `path` inside the workspace: verify no symlink escapes
/// (before creating directories and before writing), claim the file for this
/// job, and record the write.
fn write_checked(
    sandbox: &Sandbox,
    writes: &WriteLog,
    path: &str,
    target: &Path,
    content: &str,
) -> Result<(), String> {
    let root = sandbox.root()?;
    let parent = target.parent().ok_or("invalid path")?;
    // Reject symlinked parents BEFORE creating directories.
    check_existing_ancestor(&root, parent, path)?;
    // Reject overwriting an existing symlink (even a dangling one).
    if let Ok(meta) = std::fs::symlink_metadata(target) {
        if meta.file_type().is_symlink() {
            return Err(format!("refusing to write through symbolic link: {path}"));
        }
    }
    std::fs::create_dir_all(parent).map_err(|error| format!("{path}: {error}"))?;
    let resolved_parent = parent
        .canonicalize()
        .map_err(|error| format!("{path}: {error}"))?;
    if resolved_parent != root && !resolved_parent.starts_with(&root) {
        return Err(format!("path escapes the workspace: {path}"));
    }
    let file_name = target.file_name().ok_or("invalid path")?;
    let safe_target = resolved_parent.join(file_name);
    if let Ok(meta) = std::fs::symlink_metadata(&safe_target) {
        if meta.file_type().is_symlink() {
            return Err(format!("refusing to write through symbolic link: {path}"));
        }
    }
    writes.claim(&safe_target, path)?;
    std::fs::write(&safe_target, content).map_err(|error| format!("{path}: {error}"))?;
    writes.record(&root, &safe_target);
    Ok(())
}

#[async_trait]
impl Tool for WriteFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "write_file".into(),
            description: "Write a whole file in the workspace, creating parent directories. \
                Use it for new files. To change part of an existing file, use edit_file: \
                resending a large file is slow and can time out."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path relative to the workspace root." },
                    "content": { "type": "string", "description": "Full file content." }
                },
                "required": ["path", "content"]
            }),
        }
    }

    async fn call(&self, arguments: Value) -> Result<String, String> {
        let path = arguments
            .get("path")
            .and_then(Value::as_str)
            .ok_or("missing path")?;
        let content = arguments
            .get("content")
            .and_then(Value::as_str)
            .ok_or("missing content")?;
        let target = self.sandbox.target(path, false)?;
        write_checked(&self.sandbox, &self.writes, path, &target, content)?;
        Ok(format!("wrote {} bytes to {path}", content.len()))
    }
}

pub struct EditFile {
    pub sandbox: Sandbox,
    pub writes: WriteLog,
}

struct Edit {
    old: String,
    new: String,
    all: bool,
}

fn parse_edit(value: &Value) -> Result<Edit, String> {
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
    Ok(Edit {
        old: text("old_string").ok_or("missing old_string")?,
        new: text("new_string").ok_or("missing new_string")?,
        all: value.get("replace_all").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// Where the first line of `old` appears, to help the model re-read the
/// right spot when the whole of `old` does not match.
fn near_misses(text: &str, old: &str) -> String {
    let Some(first) = old.lines().map(str::trim).find(|line| !line.is_empty()) else {
        return String::new();
    };
    let lines: Vec<String> = text
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(first))
        .map(|(number, _)| (number + 1).to_string())
        .take(5)
        .collect();
    if lines.is_empty() {
        String::new()
    } else {
        format!(
            " Its first line appears at line {}, so the lines after it differ: read the file \
             there again and copy the text exactly.",
            lines.join(", ")
        )
    }
}

/// Apply one find/replace. Models write `\n`; files on Windows often use
/// `\r\n`, so an exact miss is retried with CRLF line endings.
fn apply_edit(text: &str, edit: &Edit) -> Result<(String, usize), String> {
    if edit.old.is_empty() {
        return Err("old_string is empty: use write_file to create a file".into());
    }
    if edit.old == edit.new {
        return Err("old_string and new_string are the same".into());
    }
    let mut old = edit.old.clone();
    let mut new = edit.new.clone();
    let mut count = text.matches(&old).count();
    if count == 0 && text.contains("\r\n") && !old.contains("\r\n") && old.contains('\n') {
        old = old.replace('\n', "\r\n");
        new = new.replace("\r\n", "\n").replace('\n', "\r\n");
        count = text.matches(&old).count();
    }
    match count {
        0 => Err(format!(
            "old_string was not found in the file.{}",
            near_misses(text, &edit.old)
        )),
        1 => Ok((text.replacen(&old, &new, 1), 1)),
        _ if edit.all => Ok((text.replace(&old, &new), count)),
        _ => Err(format!(
            "old_string occurs {count} times. Include more surrounding lines so it matches \
             once, or set replace_all to change every occurrence"
        )),
    }
}

#[async_trait]
impl Tool for EditFile {
    fn spec(&self) -> ToolSpec {
        let edit = json!({
            "old_string": { "type": "string", "description": "Exact text to replace, including indentation. Must occur once unless replace_all." },
            "new_string": { "type": "string", "description": "Text to put in its place (may be empty to delete)." },
            "replace_all": { "type": "boolean", "description": "Replace every occurrence. Default false." }
        });
        let mut properties = json!({
            "path": { "type": "string", "description": "Path relative to the workspace root." },
            "edits": {
                "type": "array",
                "description": "Several replacements for this file, applied in order, all or nothing. Use instead of old_string/new_string.",
                "items": { "type": "object", "properties": edit.clone(), "required": ["old_string", "new_string"] }
            }
        });
        for (key, value) in edit.as_object().unwrap() {
            properties[key] = value.clone();
        }
        ToolSpec {
            name: "edit_file".into(),
            description: "Change part of an existing file by exact find and replace, without \
                resending the whole file. Read the file first and copy old_string exactly. \
                Prefer this to write_file for any change to an existing file."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": properties,
                "required": ["path"]
            }),
        }
    }

    async fn call(&self, arguments: Value) -> Result<String, String> {
        let path = arguments
            .get("path")
            .and_then(Value::as_str)
            .ok_or("missing path")?;
        let edits = match arguments.get("edits").and_then(Value::as_array) {
            Some(list) if !list.is_empty() => list.iter().map(parse_edit).collect::<Result<Vec<_>, _>>()?,
            _ => vec![parse_edit(&arguments)?],
        };
        let target = self.sandbox.target(path, true)?;
        if !target.is_file() {
            return Err(format!("not a file: {path} (use write_file to create one)"));
        }
        let meta = std::fs::metadata(&target).map_err(|error| format!("{path}: {error}"))?;
        if meta.len() > MAX_READ_BYTES {
            return Err(format!(
                "{path} is too large to edit ({} bytes; max {MAX_READ_BYTES} bytes)",
                meta.len()
            ));
        }
        let mut text = std::fs::read_to_string(&target).map_err(|error| format!("{path}: {error}"))?;
        let mut replaced = 0;
        for (index, edit) in edits.iter().enumerate() {
            let (next, count) = apply_edit(&text, edit).map_err(|error| {
                if edits.len() > 1 {
                    format!("edit {} of {}: {error} (no edits were applied)", index + 1, edits.len())
                } else {
                    error
                }
            })?;
            text = next;
            replaced += count;
        }
        write_checked(&self.sandbox, &self.writes, path, &target, &text)?;
        Ok(format!(
            "edited {path}: {replaced} replacement{}; the file now has {} lines",
            if replaced == 1 { "" } else { "s" },
            text.lines().count()
        ))
    }
}

pub struct ListDir {
    pub sandbox: Sandbox,
}

#[async_trait]
impl Tool for ListDir {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "list_dir".into(),
            description: "List a directory in the workspace (name, type, size).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Directory relative to the workspace root. Default '.'." }
                }
            }),
        }
    }

    async fn call(&self, arguments: Value) -> Result<String, String> {
        let path = arguments.get("path").and_then(Value::as_str).unwrap_or(".");
        let target = self.sandbox.target(path, true)?;
        if !target.is_dir() {
            return Err(format!("not a directory: {path}"));
        }
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&target).map_err(|error| format!("{path}: {error}"))? {
            let entry = entry.map_err(|error| error.to_string())?;
            let meta = entry.metadata().map_err(|error| error.to_string())?;
            let kind = if meta.is_dir() { "d" } else { "f" };
            entries.push(format!(
                "{kind} {:>10} {}",
                meta.len(),
                entry.file_name().to_string_lossy()
            ));
        }
        entries.sort();
        Ok(entries.join("\n"))
    }
}

pub struct SearchFiles {
    pub sandbox: Sandbox,
}

fn glob_to_regex(glob: &str) -> String {
    let mut out = String::from("^");
    for c in glob.chars() {
        match c {
            '*' => out.push_str(".*"),
            '?' => out.push('.'),
            c => out.push_str(&regex::escape(&c.to_string())),
        }
    }
    out.push('$');
    out
}

/// Folders a search skips unless it is pointed at one: build output and
/// dependencies hold most of a repository's files and none of its code.
const SKIPPED_DIRS: &[&str] = &[
    ".git", "target", "node_modules", "dist", "build", ".venv", "venv", "__pycache__", ".next", ".cache",
];

/// Files one search may open before it stops and says so.
const MAX_FILES_SCANNED: usize = 20_000;

fn search(root: &Path, regex: &Regex, glob: Option<&Regex>, max_results: usize, max_files: usize) -> String {
    let mut matches = Vec::new();
    let mut scanned = 0usize;
    let mut truncated = false;
    let walker = WalkDir::new(root).into_iter().filter_entry(|entry| {
        entry.depth() == 0
            || !(entry.file_type().is_dir()
                && entry.file_name().to_str().is_some_and(|name| SKIPPED_DIRS.contains(&name)))
    });
    for entry in walker.filter_map(Result::ok) {
        if matches.len() >= max_results {
            break;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let file_path = entry.path();
        if let Some(glob) = glob {
            let name = file_path.file_name().and_then(|name| name.to_str()).unwrap_or("");
            if !glob.is_match(name) {
                continue;
            }
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.len() > 1_000_000 {
            continue;
        }
        if scanned >= max_files {
            truncated = true;
            break;
        }
        scanned += 1;
        let Ok(text) = std::fs::read_to_string(file_path) else {
            continue;
        };
        for (number, line) in text.lines().enumerate() {
            if matches.len() >= max_results {
                break;
            }
            if regex.is_match(line) {
                let relative = file_path.strip_prefix(root).unwrap_or(file_path);
                matches.push(format!("{}:{}: {}", relative.display(), number + 1, line.trim()));
            }
        }
    }
    let mut out = if matches.is_empty() { "no matches".to_string() } else { matches.join("\n") };
    if truncated {
        out.push_str(&format!(
            "\n(stopped after {max_files} files: narrow the search with path or glob)"
        ));
    }
    out
}

#[async_trait]
impl Tool for SearchFiles {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "search_files".into(),
            description: "Search file contents in the workspace with a regular expression."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Regular expression." },
                    "path": { "type": "string", "description": "Directory to search. Default '.'." },
                    "glob": { "type": "string", "description": "Optional file-name filter, e.g. '*.rs'." },
                    "max_results": { "type": "integer", "description": "Default 50." }
                },
                "required": ["pattern"]
            }),
        }
    }

    async fn call(&self, arguments: Value) -> Result<String, String> {
        let pattern = arguments
            .get("pattern")
            .and_then(Value::as_str)
            .ok_or("missing pattern")?;
        let path = arguments.get("path").and_then(Value::as_str).unwrap_or(".");
        let max_results = arguments
            .get("max_results")
            .and_then(Value::as_u64)
            .unwrap_or(50) as usize;
        let regex = Regex::new(pattern).map_err(|error| format!("invalid pattern: {error}"))?;
        let glob = arguments
            .get("glob")
            .and_then(Value::as_str)
            .map(glob_to_regex)
            .map(|pattern| Regex::new(&pattern).map_err(|error| error.to_string()))
            .transpose()?;
        let root = self.sandbox.target(path, true)?;
        // A walk over a big repository blocks for minutes: keep it off the
        // async workers, or one search freezes every request to the gateway.
        tokio::task::spawn_blocking(move || search(&root, &regex, glob.as_ref(), max_results, MAX_FILES_SCANNED))
            .await
            .map_err(|error| format!("search failed: {error}"))
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::TempDir::new().unwrap();
        for (path, text) in files {
            let full = dir.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        }
        dir
    }

    #[test]
    fn a_search_skips_build_and_dependency_folders_unless_pointed_at_one() {
        let dir = tree(&[
            ("src/main.rs", "fn main() {}"),
            ("node_modules/pkg/index.js", "needle"),
            ("target/debug/out.txt", "needle"),
            (".git/HEAD", "needle"),
        ]);
        let regex = Regex::new("needle").unwrap();
        assert_eq!(search(dir.path(), &regex, None, 50, 100), "no matches");
        let inside = search(&dir.path().join("node_modules"), &regex, None, 50, 100);
        assert!(inside.contains("index.js"), "{inside}");
    }

    #[test]
    fn a_search_stops_after_its_file_budget_and_says_so() {
        let files: Vec<(String, &str)> = (0..30).map(|i| (format!("f{i}.txt"), "hay")).collect();
        let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), *t)).collect();
        let dir = tree(&refs);
        let out = search(dir.path(), &Regex::new("needle").unwrap(), None, 50, 10);
        assert!(out.contains("stopped after 10 files"), "{out}");
    }

    #[tokio::test]
    async fn a_long_search_does_not_stall_the_runtime() {
        let text = "hay\n".repeat(400);
        let files: Vec<(String, &str)> = (0..4000).map(|i| (format!("d{}/f{i}.txt", i % 40), text.as_str())).collect();
        let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), *t)).collect();
        let dir = tree(&refs);
        let tool = SearchFiles { sandbox: Sandbox::new(dir.path().to_path_buf()) };
        let search = tokio::spawn(async move { tool.call(serde_json::json!({ "pattern": "needle" })).await });
        // On this single-threaded runtime a blocking walk would run to the end
        // before the timer below could fire.
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        assert!(!search.is_finished(), "the search blocked the runtime until it finished");
        assert_eq!(search.await.unwrap().unwrap(), "no matches");
    }
}
