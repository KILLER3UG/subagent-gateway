//! CLI-agent provider: run an installed agent CLI headlessly.
//!
//! This is how a subscription (Claude Code, Codex, Gemini CLI) is used: the
//! subagent is the official CLI itself, so the subscription is consumed
//! through its own client instead of reusing its stored OAuth tokens.
use std::path::{Path, PathBuf};
use std::process::Stdio;

use async_trait::async_trait;
use tokio::process::Command;

use crate::agent::tools::shell::ProcessTree;
use crate::messages::{Message, ModelReply, ToolSpec};
use crate::providers::Provider;

use super::{safe_timeout, truncate, ProtocolAdapter, ProviderError};

pub struct CliAgent;

fn compose_prompt(messages: &[Message]) -> String {
    let mut prompt = String::new();
    for message in messages {
        match message {
            Message::System { content } => {
                prompt.push_str("[system]\n");
                prompt.push_str(content);
                prompt.push('\n');
            }
            Message::User { content, .. } => {
                prompt.push_str("[user]\n");
                prompt.push_str(content);
                prompt.push('\n');
            }
            Message::Assistant { content, .. } => {
                if !content.is_empty() {
                    prompt.push_str("[assistant]\n");
                    prompt.push_str(content);
                    prompt.push('\n');
                }
            }
            Message::Tool { name, content, .. } => {
                prompt.push_str(&format!("[tool {name}]\n"));
                prompt.push_str(&truncate(content, 4000));
                prompt.push('\n');
            }
        }
    }
    prompt
}

fn find_on_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for candidate in [
            dir.join(format!("{program}.cmd")),
            dir.join(format!("{program}.bat")),
            dir.join(format!("{program}.exe")),
            dir.join(program),
        ] {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Inspect an npm-generated `.cmd` shim on Windows and extract the JS entry
/// point so we can invoke `node.exe` directly without `cmd.exe` shell parsing.
fn resolve_npm_node_script(shim: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(shim).ok()?;
    let dir = shim.parent()?;
    for prefix in ["\"%dp0%\\", "\"%~dp0\\"] {
        for (idx, _) in text.match_indices(prefix) {
            let rest = &text[idx + prefix.len()..];
            if let Some(end) = rest.find('"') {
                let rel = &rest[..end];
                let lower = rel.to_ascii_lowercase();
                if lower.ends_with(".js") || lower.ends_with(".cjs") || lower.ends_with(".mjs") {
                    let candidate = dir.join(rel);
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
    }
    None
}

fn is_batch_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

fn has_cmd_metachars(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '\r' | '\n' | '&' | '|' | '<' | '>' | '^' | '%' | '!'))
}

#[async_trait]
impl ProtocolAdapter for CliAgent {
    fn name(&self) -> &'static str {
        "cli"
    }

    async fn complete(
        &self,
        provider: &Provider,
        _model: &str,
        messages: &[Message],
        _tools: &[ToolSpec],
        workspace: &Path,
    ) -> Result<ModelReply, ProviderError> {
        let command = provider
            .command
            .as_deref()
            .filter(|command| !command.is_empty())
            .ok_or_else(|| {
                ProviderError::new("cli provider needs a `command` (program + fixed args)")
            })?;
        let prompt = compose_prompt(messages);
        let program = command[0].as_str();

        let mut via_cmd = false;
        let mut cmd = if cfg!(windows) && Path::new(program).extension().is_none() {
            match find_on_path(program) {
                Some(found) if is_batch_ext(&found) => {
                    if let Some(script) = resolve_npm_node_script(&found) {
                        // Bypass cmd.exe completely: avoids BatBadBut injection and 8KB limit.
                        let mut cmd = Command::new("node");
                        cmd.arg(script);
                        cmd
                    } else {
                        via_cmd = true;
                        let mut cmd = Command::new("cmd");
                        cmd.arg("/D").arg("/C").arg(found);
                        cmd
                    }
                }
                Some(found) => Command::new(found),
                None => Command::new(program),
            }
        } else if cfg!(windows) && is_batch_ext(Path::new(program)) {
            if let Some(script) = resolve_npm_node_script(Path::new(program)) {
                let mut cmd = Command::new("node");
                cmd.arg(script);
                cmd
            } else {
                via_cmd = true;
                let mut cmd = Command::new("cmd");
                cmd.arg("/D").arg("/C").arg(program);
                cmd
            }
        } else {
            Command::new(program)
        };

        if via_cmd
            && (has_cmd_metachars(&prompt) || command[1..].iter().any(|arg| has_cmd_metachars(arg)))
        {
            return Err(ProviderError::new(format!(
                "refusing to pass prompt containing cmd.exe shell metacharacters or newlines to \
                 batch shim `{program}`; configure the underlying executable directly"
            )));
        }

        cmd.args(&command[1..])
            .arg(&prompt)
            .current_dir(workspace)
            .env_remove("GATEWAY_TOKEN")
            .env_remove("SUBAGENT_TOKEN")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(unix)]
        crate::agent::tools::shell::own_session(&mut cmd);

        let failed = |error: std::io::Error| ProviderError::new(format!("could not run {program}: {error}"));
        let child = cmd.spawn().map_err(failed)?;
        // A timeout, a cancel or a new goal drops this call. The agent's own
        // children must end with it, or they keep editing the workspace.
        let tree = ProcessTree::of(&child);
        let timeout_s = provider.timeout();
        let output = tokio::time::timeout(safe_timeout(timeout_s), child.wait_with_output())
            .await
            .map_err(|_| {
                ProviderError::new(format!(
                    "{program} did not finish within {timeout_s:.0}s (timed out). Raise it with \
                     `subagent run --timeout <secs>`, the provider's timeout_s, or \
                     SUBAGENT_PROVIDER_TIMEOUT"
                ))
            })?
            .map_err(failed)?;
        tree.release();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !output.status.success() {
            return Err(ProviderError::new(format!(
                "cli exited with {}: {}",
                output.status,
                truncate(&stderr, 800)
            )));
        }
        Ok(ModelReply {
            text: stdout.trim().to_string(),
            thinking: String::new(),
            tool_calls: Vec::new(),
            usage: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// An agent whose own child writes a file later, the way a CLI's launcher
    /// or shell command would.
    fn agent_with_a_slow_child(dir: &Path) -> Vec<String> {
        if cfg!(windows) {
            std::fs::write(dir.join("inner.cmd"), "@ping -n 4 127.0.0.1 >NUL\r\n@echo x>late.txt\r\n").unwrap();
            std::fs::write(dir.join("outer.cmd"), "@cmd /D /C .\\inner.cmd\r\n").unwrap();
            ["cmd", "/D", "/C", ".\\outer.cmd"].map(String::from).to_vec()
        } else {
            std::fs::write(dir.join("outer.sh"), "sh -c 'sleep 3; echo x > late.txt'\ntrue\n").unwrap();
            ["sh", "outer.sh"].map(String::from).to_vec()
        }
    }

    #[tokio::test]
    async fn dropping_a_cli_agent_ends_the_processes_it_started() {
        let dir = tempfile::TempDir::new().unwrap();
        let provider: Provider = serde_json::from_value(serde_json::json!({
            "name": "cli", "protocol": "cli", "command": agent_with_a_slow_child(dir.path())
        }))
        .unwrap();
        let messages = [Message::User { content: "go".into(), from: None }];
        let call = CliAgent.complete(&provider, "m", &messages, &[], dir.path());
        let early = tokio::time::timeout(Duration::from_millis(1200), call).await;
        assert!(early.is_err(), "the agent ended by itself: {early:?}");
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(!dir.path().join("late.txt").exists(), "the agent's child kept working");
    }
}
