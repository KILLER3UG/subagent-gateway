//! Tool registry for subagents: Rust functions the model can call.
pub mod files;
pub mod shell;
pub mod web;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::Value;

pub use crate::messages::ToolSpec;

#[async_trait]
pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    async fn call(&self, arguments: Value) -> Result<String, String>;
}

pub type ToolBox = BTreeMap<String, Arc<dyn Tool>>;

#[derive(Debug, Clone)]
pub struct ToolContext {
    pub workspace: PathBuf,
    pub allow_shell: bool,
    pub allow_private_fetch: bool,
    pub shell_timeout_s: u64,
    pub secret_env_vars: Vec<String>,
    pub cancel: Option<Arc<AtomicBool>>,
    pub writes: WriteLog,
}

/// Which running job is editing which file, across all jobs. A file belongs to
/// the first job that writes it until that job's run ends.
pub type FileClaims = Arc<Mutex<HashMap<PathBuf, String>>>;

/// What one job's file tools wrote, and the claims that stop two jobs
/// editing the same file at once.
#[derive(Debug, Clone, Default)]
pub struct WriteLog {
    pub job_id: String,
    pub claims: FileClaims,
    /// Workspace-relative path -> fingerprint of the file right after this
    /// job last wrote it. The review uses it to tell the job's edits apart.
    pub written: Arc<Mutex<BTreeMap<String, u64>>>,
}

impl WriteLog {
    pub fn new(job_id: &str, claims: FileClaims) -> Self {
        Self {
            job_id: job_id.to_string(),
            claims,
            written: Arc::default(),
        }
    }

    /// Canonicalize/normalize the claim key (case-insensitive on Windows).
    fn claim_key(path: &Path) -> PathBuf {
        let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if cfg!(windows) {
            PathBuf::from(key.to_string_lossy().to_lowercase())
        } else {
            key
        }
    }

    /// Take `path` for this job, or say which job holds it.
    pub fn claim(&self, path: &Path, shown: &str) -> Result<(), String> {
        let key = Self::claim_key(path);
        let mut claims = self.claims.lock().unwrap_or_else(|e| e.into_inner());
        match claims.get(&key) {
            Some(owner) if *owner != self.job_id => Err(format!(
                "{shown} is being edited by another subagent (job {owner}) that is still \
                 running. Leave this file alone: work on other files, or finish and mention it \
                 in your answer"
            )),
            Some(_) => Ok(()),
            None => {
                claims.insert(key, self.job_id.clone());
                Ok(())
            }
        }
    }

    pub fn record(&self, root: &Path, path: &Path) {
        if let Ok(hash) = crate::review::file_hash(path) {
            self.written
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(crate::review::relative_path(root, path), hash);
        }
    }

    pub fn written(&self) -> BTreeMap<String, u64> {
        self.written.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Free every file this job claimed. Called when its run ends.
    pub fn release(&self) {
        self.claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, owner| *owner != self.job_id);
    }
}

/// Every tool the gateway can offer, depending on the workspace and settings.
pub fn build_tools(ctx: &ToolContext) -> ToolBox {
    let sandbox = files::Sandbox::new(ctx.workspace.clone());
    let mut tools: ToolBox = BTreeMap::new();
    tools.insert(
        "read_file".into(),
        Arc::new(files::ReadFile { sandbox: sandbox.clone() }),
    );
    tools.insert(
        "write_file".into(),
        Arc::new(files::WriteFile {
            sandbox: sandbox.clone(),
            writes: ctx.writes.clone(),
        }),
    );
    tools.insert(
        "edit_file".into(),
        Arc::new(files::EditFile {
            sandbox: sandbox.clone(),
            writes: ctx.writes.clone(),
        }),
    );
    tools.insert(
        "list_dir".into(),
        Arc::new(files::ListDir { sandbox: sandbox.clone() }),
    );
    tools.insert(
        "search_files".into(),
        Arc::new(files::SearchFiles {
            sandbox: sandbox.clone(),
            cancel: ctx.cancel.clone(),
        }),
    );
    tools.insert(
        "web_fetch".into(),
        Arc::new(web::WebFetch {
            allow_private: ctx.allow_private_fetch,
        }),
    );
    if ctx.allow_shell {
        tools.insert(
            "run_command".into(),
            Arc::new(shell::RunCommand {
                sandbox,
                timeout_s: ctx.shell_timeout_s,
                secret_env_vars: ctx.secret_env_vars.clone(),
                cancel: ctx.cancel.clone(),
            }),
        );
    }
    tools
}

/// Narrow the available tools to the caller's allowlist (`None` or `["*"]` = all).
pub fn select_tools(requested: Option<&[String]>, available: ToolBox) -> Result<ToolBox, String> {
    let Some(names) = requested else {
        return Ok(available);
    };
    if names.iter().any(|name| name == "*") {
        return Ok(available);
    }
    let mut selected = ToolBox::new();
    for name in names {
        match available.get(name) {
            Some(tool) => {
                selected.insert(name.clone(), tool.clone());
            }
            None if name == "run_command" => {
                return Err(
                    "shell access is disabled (start the gateway with SUBAGENT_ALLOW_SHELL=1)"
                        .into(),
                )
            }
            None => return Err(format!("unknown tool: {name}")),
        }
    }
    Ok(selected)
}

pub async fn execute(tools: &ToolBox, name: &str, arguments: Value) -> String {
    match tools.get(name) {
        Some(tool) => tool
            .call(arguments)
            .await
            .unwrap_or_else(|error| format!("error: {error}")),
        None => format!("error: unknown tool {name}"),
    }
}
