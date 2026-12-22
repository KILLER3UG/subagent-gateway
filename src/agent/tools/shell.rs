//! Shell tool: run commands inside the workspace (only registered when allowed).
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};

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

/// What a child pipe has produced so far. Filled in place, so the output is
/// still there when reading stops before the pipe closes.
#[derive(Default)]
struct Captured {
    bytes: Vec<u8>,
    truncated: bool,
}

impl Captured {
    /// Keep up to `MAX_STREAM_BYTES`, draining the rest so the child never
    /// blocks on a full pipe without unbounded RAM growth.
    async fn read_from<R: tokio::io::AsyncRead + Unpin>(&mut self, pipe: Option<R>) {
        let Some(mut pipe) = pipe else { return };
        let mut buf = [0u8; 8192];
        loop {
            match pipe.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let take = (MAX_STREAM_BYTES - self.bytes.len()).min(n);
                    self.bytes.extend_from_slice(&buf[..take]);
                    self.truncated |= take < n;
                }
            }
        }
    }
}

/// The shell and everything it started: a Job Object on Windows, a process
/// group elsewhere. Dropping it ends them all, so a command stopped by timeout,
/// cancel or a dropped call leaves nothing running; `release` lets them live.
///
/// Best effort: a process can leave the tree (`setsid`, a breakaway flag, or on
/// Windows starting before the shell is added to the job), so callers must not
/// rely on this to close the output pipes.
#[cfg(windows)]
pub(crate) struct ProcessTree(Option<std::os::windows::io::OwnedHandle>);

#[cfg(windows)]
impl ProcessTree {
    pub(crate) fn of(child: &Child) -> Self {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        };

        let Some(process) = child.raw_handle() else {
            return Self(None);
        };
        // SAFETY: `process` stays open while `child` is borrowed, `job` is a fresh
        // handle owned here, and `limits` outlives the call that reads it.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Self(None);
            }
            let job = OwnedHandle::from_raw_handle(job);
            // Without this, programs that ask to leave the job fail to start.
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_BREAKAWAY_OK;
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            );
            let assigned = AssignProcessToJobObject(job.as_raw_handle(), process) != 0;
            Self(assigned.then_some(job))
        }
    }

    pub(crate) fn release(mut self) {
        self.0 = None;
    }
}

#[cfg(windows)]
impl Drop for ProcessTree {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        if let Some(job) = &self.0 {
            // SAFETY: the job handle is owned by `self` and still open.
            unsafe {
                windows_sys::Win32::System::JobObjects::TerminateJobObject(job.as_raw_handle(), 1);
            }
        }
    }
}

/// See the Windows version. Holds the group id, which is the shell's pid because
/// it calls `setsid` as it starts.
#[cfg(unix)]
pub(crate) struct ProcessTree(Option<libc::pid_t>);

#[cfg(unix)]
impl ProcessTree {
    pub(crate) fn of(child: &Child) -> Self {
        Self(child.id().and_then(|pid| libc::pid_t::try_from(pid).ok()))
    }

    pub(crate) fn release(mut self) {
        self.0 = None;
    }
}

#[cfg(unix)]
impl Drop for ProcessTree {
    fn drop(&mut self) {
        if let Some(group) = self.0 {
            // SAFETY: killpg takes no pointers. The id cannot be reused while any
            // member of the group is alive; if none is, this normally finds nothing.
            unsafe {
                libc::killpg(group, libc::SIGKILL);
            }
        }
    }
}

/// `ProcessTree` needs this on Unix: it ends the group the child leads.
///
/// A new session, not just a new process group: a background group that still
/// has the gateway's terminal is frozen when it touches /dev/tty.
#[cfg(unix)]
pub(crate) fn own_session(cmd: &mut Command) {
    // SAFETY: setsid is async-signal-safe and touches no memory.
    unsafe {
        cmd.pre_exec(|| match libc::setsid() {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
}

/// Why `call` stopped waiting for a command.
enum Stop {
    Finished,
    TimedOut,
    Cancelled,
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
            own_session(&mut cmd);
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
        let tree = ProcessTree::of(&child);
        let (stdout_pipe, stderr_pipe) = (child.stdout.take(), child.stderr.take());
        let (mut out, mut err) = (Captured::default(), Captured::default());
        let mut exit = None;

        // The pipes close only when every process holding them is gone, so a
        // background child keeps the reads open after the shell exits. The limit
        // and the cancel must therefore cover the reads as well as the wait.
        let stop = {
            let run = async {
                tokio::join!(
                    async { exit = Some(child.wait().await) },
                    out.read_from(stdout_pipe),
                    err.read_from(stderr_pipe),
                )
            };
            tokio::select! {
                // Timers first: a command that floods its output uses up the task's
                // poll budget, and timers polled after that never report they are due.
                biased;
                _ = wait_cancelled(self.cancel.clone()) => Stop::Cancelled,
                _ = tokio::time::sleep(Duration::from_secs(self.timeout_s.max(1))) => Stop::TimedOut,
                _ = run => Stop::Finished,
            }
        };
        if matches!(stop, Stop::Finished) {
            tree.release();
        } else {
            drop(tree);
            let _ = child.kill().await;
        }

        let status = match (&stop, exit) {
            (Stop::Cancelled, _) => return Err("command cancelled".to_string()),
            (_, Some(Ok(status))) => status,
            (_, Some(Err(error))) => return Err(format!("command failed: {error}")),
            (_, None) => return Err(format!("command timed out after {}s", self.timeout_s)),
        };
        let stdout = String::from_utf8_lossy(&out.bytes);
        let stderr = String::from_utf8_lossy(&err.bytes);
        let text = format!(
            "exit_code={}\n--- stdout ---\n{stdout}{}\n--- stderr ---\n{stderr}{}",
            status.code().unwrap_or(-1),
            if out.truncated { "\n...[stdout truncated]" } else { "" },
            if err.truncated { "\n...[stderr truncated]" } else { "" },
        );
        let mut text = if text.chars().count() > MAX_OUTPUT {
            text.chars().take(MAX_OUTPUT).collect::<String>() + "\n...[truncated]"
        } else {
            text
        };
        // Added after the cut above, so long output cannot hide it.
        if matches!(stop, Stop::TimedOut) {
            text += &format!(
                "\n...[the command exited, but a background process was still holding the output \
                 after {}s; stopped reading and tried to end the processes it left running, but one \
                 that detached itself may still be running]",
                self.timeout_s
            );
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::Instant;
    use tempfile::TempDir;

    fn tool(dir: &Path, timeout_s: u64, cancel: Option<Arc<AtomicBool>>) -> RunCommand {
        RunCommand {
            sandbox: Sandbox::new(dir.canonicalize().unwrap()),
            timeout_s,
            secret_env_vars: Vec::new(),
            cancel,
        }
    }

    /// Prints "started", then leaves a child running for about 12 s that holds both pipes.
    const HOLDS_PIPES: &str = if cfg!(windows) {
        "echo started& start /b ping -n 13 127.0.0.1"
    } else {
        "echo started; sleep 12 &"
    };
    /// Leaves a child holding both pipes that writes early.txt at once and late.txt
    /// after about 5 s.
    const WRITES_LATE: &str = if cfg!(windows) {
        r#"start /b cmd /c "echo early> early.txt& ping -n 6 127.0.0.1 >nul & echo late> late.txt""#
    } else {
        "(echo early > early.txt; sleep 5; echo late > late.txt) &"
    };

    #[tokio::test]
    async fn timeout_covers_a_background_child_holding_the_pipes() {
        let dir = TempDir::new().unwrap();
        let started = Instant::now();
        let result = tool(dir.path(), 2, None).call(json!({ "command": HOLDS_PIPES })).await;
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_secs(6), "took {elapsed:?}: {result:?}");
        // The shell itself finished, so its exit code and output still count.
        let text = result.unwrap();
        assert!(text.starts_with("exit_code=0"), "got: {text}");
        assert!(text.contains("started"), "got: {text}");
        assert!(text.contains("background process was still holding the output"), "got: {text}");
    }

    #[tokio::test]
    async fn cancel_covers_a_background_child_holding_the_pipes() {
        let dir = TempDir::new().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            flag.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        let result = tool(dir.path(), 60, Some(cancel)).call(json!({ "command": HOLDS_PIPES })).await;
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_secs(5), "took {elapsed:?}: {result:?}");
        assert_eq!(result.unwrap_err(), "command cancelled");
    }

    /// Timeout and cancel while the shell is still running, and a dropped call:
    /// each must also end what the shell started.
    #[tokio::test]
    async fn stopping_a_command_ends_its_background_children() {
        let wait = if cfg!(windows) { "ping -n 13 127.0.0.1 >nul" } else { "wait" };
        let joiner = if cfg!(windows) { "&" } else { "" };
        let command = json!({ "command": format!("{WRITES_LATE} {joiner} {wait}") });
        let dirs: Vec<TempDir> = (0..3).map(|_| TempDir::new().unwrap()).collect();

        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            flag.store(true, Ordering::Relaxed);
        });
        let (by_timeout, by_cancel, by_drop) = (
            tool(dirs[0].path(), 2, None),
            tool(dirs[1].path(), 60, Some(cancel)),
            tool(dirs[2].path(), 60, None),
        );
        let (timed_out, cancelled, dropped) = tokio::join!(
            by_timeout.call(command.clone()),
            by_cancel.call(command.clone()),
            tokio::time::timeout(Duration::from_secs(2), by_drop.call(command.clone())),
        );
        assert_eq!(timed_out.unwrap_err(), "command timed out after 2s");
        assert_eq!(cancelled.unwrap_err(), "command cancelled");
        assert!(dropped.is_err(), "the call should still have been running");

        tokio::time::sleep(Duration::from_secs(6)).await;
        let wrote = |name: &str| -> Vec<bool> { dirs.iter().map(|d| d.path().join(name).exists()).collect() };
        assert_eq!(wrote("early.txt"), [true; 3], "started [timeout, cancel, drop]");
        assert_eq!(wrote("late.txt"), [false; 3], "survived [timeout, cancel, drop]");
    }

    /// A command that finishes normally keeps the background work it detached.
    #[tokio::test]
    async fn a_detached_child_outlives_a_command_that_finished() {
        let dir = TempDir::new().unwrap();
        // `start /b ... >nul` still leaks the shell's pipes to the child on Windows;
        // Python's Popen passes on only the handles it is given.
        let command = if cfg!(windows) {
            std::fs::write(
                dir.path().join("late.py"),
                "import time; time.sleep(4); open('late.txt', 'w').close()",
            )
            .unwrap();
            r#"python -c "from subprocess import *; Popen(['python', 'late.py'], stdin=DEVNULL, stdout=DEVNULL, stderr=DEVNULL)""#.to_string()
        } else {
            WRITES_LATE.replace(") &", ") >/dev/null 2>&1 &")
        };
        let text = tool(dir.path(), 30, None).call(json!({ "command": command })).await.unwrap();
        assert!(!dir.path().join("late.txt").exists(), "waited for the detached child");
        assert!(text.starts_with("exit_code=0") && !text.contains("background"), "got: {text}");
        tokio::time::sleep(Duration::from_secs(7)).await;
        assert!(dir.path().join("late.txt").exists());
    }
}
