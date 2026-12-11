//! Tool registry for subagents: Rust functions the model can call.
pub mod files;
pub mod shell;
pub mod web;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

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
    pub shell_timeout_s: u64,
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
        Arc::new(files::WriteFile { sandbox: sandbox.clone() }),
    );
    tools.insert(
        "list_dir".into(),
        Arc::new(files::ListDir { sandbox: sandbox.clone() }),
    );
    tools.insert(
        "search_files".into(),
        Arc::new(files::SearchFiles { sandbox: sandbox.clone() }),
    );
    tools.insert("web_fetch".into(), Arc::new(web::WebFetch));
    if ctx.allow_shell {
        tools.insert(
            "run_command".into(),
            Arc::new(shell::RunCommand {
                sandbox,
                timeout_s: ctx.shell_timeout_s,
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
