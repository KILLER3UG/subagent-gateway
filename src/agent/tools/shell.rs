//! Shell tool: run commands inside the workspace (only registered when allowed).
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::process::Command;

use crate::agent::tools::files::Sandbox;
use crate::agent::tools::{Tool, ToolSpec};

const MAX_OUTPUT: usize = 20_000;

pub struct RunCommand {
    pub sandbox: Sandbox,
    pub timeout_s: u64,
}

#[async_trait]
impl Tool for RunCommand {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "run_command".into(),
            description: format!(
                "Run a shell command inside the workspace (timeout {}s). Returns exit code, stdout and stderr.",
                self.timeout_s
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Shell command line." },
                    "cwd": { "type": "string", "description": "Optional working directory relative to the workspace root." }
                },
                "required": ["command"]
            }),
        }
    }

    async fn call(&self, arguments: Value) -> Result<String, String> {
        let command = arguments
            .get("command")
            .and_then(Value::as_str)
            .ok_or("missing command")?;
        let cwd = match arguments.get("cwd").and_then(Value::as_str) {
            Some(cwd) => self.sandbox.target(cwd, true)?,
            None => self.sandbox.root()?,
        };

        #[cfg(windows)]
        let mut cmd = {
            // Passed raw: Rust's argument quoting escapes `"` with backslashes,
            // which cmd.exe does not understand, so `python -c "..."` broke.
            // With /S, cmd drops the outer quotes and runs the rest verbatim.
            let mut cmd = Command::new("cmd");
            cmd.raw_arg(format!("/D /S /C \"{command}\""));
            cmd
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut cmd = Command::new("sh");
            cmd.arg("-c").arg(command);
            cmd
        };
        cmd.current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let child = cmd
            .spawn()
            .map_err(|error| format!("could not run command: {error}"))?;
        match tokio::time::timeout(
            Duration::from_secs(self.timeout_s),
            child.wait_with_output(),
        )
        .await
        {
            Ok(Ok(output)) => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                let text = format!(
                    "exit_code={}\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}",
                    output.status.code().unwrap_or(-1)
                );
                Ok(if text.chars().count() > MAX_OUTPUT {
                    text.chars().take(MAX_OUTPUT).collect::<String>() + "\n...[truncated]"
                } else {
                    text
                })
            }
            Ok(Err(error)) => Err(format!("command failed: {error}")),
            Err(_) => Err(format!("command timed out after {}s", self.timeout_s)),
        }
    }
}
