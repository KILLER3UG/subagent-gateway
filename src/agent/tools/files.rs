//! File tools, sandboxed to the job's workspace directory.
use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use regex::Regex;
use serde_json::{json, Value};
use walkdir::WalkDir;

use crate::agent::tools::{Tool, ToolSpec};

const MAX_OUTPUT: usize = 20_000;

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
}

#[async_trait]
impl Tool for WriteFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "write_file".into(),
            description: "Write text to a file in the workspace, creating parent directories."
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
        let parent = target.parent().ok_or("invalid path")?;
        std::fs::create_dir_all(parent).map_err(|error| format!("{path}: {error}"))?;
        // Re-check after resolving symlinks: the parent now exists.
        let root = self.sandbox.root()?;
        let resolved_parent = parent
            .canonicalize()
            .map_err(|error| format!("{path}: {error}"))?;
        if resolved_parent != root && !resolved_parent.starts_with(&root) {
            return Err(format!("path escapes the workspace: {path}"));
        }
        std::fs::write(&target, content).map_err(|error| format!("{path}: {error}"))?;
        Ok(format!("wrote {} bytes to {path}", content.len()))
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

        let mut matches = Vec::new();
        for entry in WalkDir::new(&root).into_iter().filter_map(Result::ok) {
            if matches.len() >= max_results {
                break;
            }
            if !entry.file_type().is_file() {
                continue;
            }
            let file_path = entry.path();
            if let Some(glob) = &glob {
                let name = file_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("");
                if !glob.is_match(name) {
                    continue;
                }
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.len() > 1_000_000 {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(file_path) else {
                continue;
            };
            for (number, line) in text.lines().enumerate() {
                if matches.len() >= max_results {
                    break;
                }
                if regex.is_match(line) {
                    let relative = file_path.strip_prefix(&root).unwrap_or(file_path);
                    matches.push(format!("{}:{}: {}", relative.display(), number + 1, line.trim()));
                }
            }
        }
        Ok(if matches.is_empty() {
            "no matches".into()
        } else {
            matches.join("\n")
        })
    }
}
