//! Shell tool: run commands inside the workspace (only registered when allowed).
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::agent::tools::files::Sandbox;
use crate::agent::tools::{Tool, ToolSpec};

const MAX_OUTPUT: usize = 20_000;
const MAX_STREAM_BYTES: usize = 512 * 1024;

pub struct RunCommand {
    pub sandbox: Sandbox,
    pub timeout_s: u64,
    pub secret_env_vars: Vec<String>,
    pub cancel: Option<Arc<AtomicBool>>,
}

/// Read up to `MAX_STREAM_BYTES` from a child pipe, draining the rest so the
/// child never blocks on a full pipe without unbounded RAM growth.
async fn read_bounded<R: tokio::io::AsyncRead + Unpin>(mut reader: R) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    let mut truncated = false;
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if out.len() < MAX_STREAM_BYTES {
                    let take = (MAX_STREAM_BYTES - out.len()).min(n);
                    out.extend_from_slice(&buf[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
        }
    }
    (out, truncated)
}

async fn wait_cancelled(cancel: Option<Arc<AtomicBool>>) {
    let Some(flag) = cancel else {
        std::future::pending::<()>().await;
        return;
    };
    loop {
        if flag.load(Ordering::Relaxed) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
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
        // Strip gateway & provider secrets so subagent commands cannot inspect them.
        cmd.env_remove("GATEWAY_TOKEN")
            .env_remove("SUBAGENT_TOKEN");
        for var in &self.secret_env_vars {
            cmd.env_remove(var);
        }

        let mut child = cmd
            .spawn()
            .map_err(|error| format!("could not run command: {error}"))?;
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let out_task = tokio::spawn(async move {
            match stdout_pipe {
                Some(pipe) => read_bounded(pipe).await,
                None => (Vec::new(), false),
            }
        });
        let err_task = tokio::spawn(async move {
            match stderr_pipe {
                Some(pipe) => read_bounded(pipe).await,
                None => (Vec::new(), false),
            }
        });

        let wait_result = tokio::select! {
            status = tokio::time::timeout(Duration::from_secs(self.timeout_s.max(1)), child.wait()) => {
                match status {
                    Ok(Ok(status)) => Ok(status),
                    Ok(Err(error)) => Err(format!("command failed: {error}")),
                    Err(_) => {
                        let _ = child.kill().await;
                        Err(format!("command timed out after {}s", self.timeout_s))
                    }
                }
            }
            _ = wait_cancelled(self.cancel.clone()) => {
                let _ = child.kill().await;
                Err("command cancelled".to_string())
            }
        };

        let status = match wait_result {
            Ok(status) => status,
            Err(message) => {
                out_task.abort();
                err_task.abort();
                return Err(message);
            }
        };
        let (stdout_bytes, out_trunc) = out_task.await.unwrap_or_default();
        let (stderr_bytes, err_trunc) = err_task.await.unwrap_or_default();
        let stdout = String::from_utf8_lossy(&stdout_bytes);
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        let text = format!(
            "exit_code={}\n--- stdout ---\n{stdout}{}\n--- stderr ---\n{stderr}{}",
            status.code().unwrap_or(-1),
            if out_trunc { "\n...[stdout truncated]" } else { "" },
            if err_trunc { "\n...[stderr truncated]" } else { "" },
        );
        Ok(if text.chars().count() > MAX_OUTPUT {
            text.chars().take(MAX_OUTPUT).collect::<String>() + "\n...[truncated]"
        } else {
            text
        })
    }
}
