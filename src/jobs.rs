//! Background job engine: queue subagent runs, cap parallelism, stream events.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use chrono::Utc;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::agent::inbox::{Inbox, Note};
use crate::agent::tools::{build_tools, select_tools, ToolContext, WriteLog};
use crate::agent::{run_subagent, RetryPolicy, RunResult};
use crate::dto::JobRequest;
use crate::error::{AppError, AppResult};
use crate::messages::Message;
use crate::providers::adapters::pin_key;
use crate::providers::detect::{detect_protocol, discover_models};
use crate::providers::Provider;
use crate::review::{build_report, snapshot_async, RunEvidence, Snapshot};
use crate::skills::{
    check_cli_skills, prompt_section, resolve, JobSkill, LoadSkill, LOAD_SKILL_TOOL,
};
use crate::state::{AppState, RunHandle};

struct JobParams {
    job_id: String,
    provider: Provider,
    model: String,
    workspace: PathBuf,
    system: Option<String>,
    tools: Option<Vec<String>>,
    max_turns: u32,
    timeout_s: Option<f64>,
    first_user_message: Option<String>,
    skills: Vec<JobSkill>,
    handle: RunHandle,
}

/// The provider and model for a job, with the key read once: the job keeps the
/// URL and key it was started with, whatever happens to the saved provider.
fn resolve_with_key(
    state: &AppState,
    provider: Option<&str>,
    model: Option<&str>,
) -> AppResult<(Provider, String)> {
    let mut resolved = state.registry.resolve(provider, model)?;
    if !pin_key(&mut resolved.0) {
        // The key may have been replaced since that line: look once more.
        resolved = state.registry.resolve(provider, model)?;
        pin_key(&mut resolved.0);
    }
    Ok(resolved)
}

pub async fn submit_job(state: &AppState, request: JobRequest, source: &str) -> AppResult<String> {
    if request.task.trim().is_empty() {
        return Err(AppError::BadRequest("task cannot be empty".into()));
    }
    if request.max_turns == Some(0) {
        return Err(AppError::BadRequest("max_turns must be at least 1".into()));
    }
    if let Some(seconds) = request.timeout_s {
        if !seconds.is_finite() || !(1.0..=86_400.0).contains(&seconds) {
            return Err(AppError::BadRequest(
                "timeout_s must be a finite number between 1 and 86400".into(),
            ));
        }
    }
    let skills = resolve(&request.skills, &state.skills)?;
    let (provider, model) =
        resolve_with_key(state, request.provider.as_deref(), request.model.as_deref())?;
    if provider.effective_protocol() == "cli" {
        check_cli_skills(&skills)?;
    }
    let job_id = Uuid::new_v4().simple().to_string();
    let workspace = prepare_workspace(state, request.workspace.as_deref(), &job_id)?;
    let max_turns = request.max_turns.unwrap_or(state.tunables().default_max_turns);
    let timeout_s = request.timeout_s.filter(|seconds| seconds.is_finite() && *seconds > 0.0);

    state.store.create_job(
        &job_id,
        request.label.as_deref(),
        source,
        &provider.name,
        &model,
        strip_verbatim(&workspace.to_string_lossy()),
        request.system.as_deref(),
        &request.task,
        request.tools.as_deref(),
        max_turns,
        timeout_s,
    )?;
    state
        .store
        .set_review_key(&job_id, &Uuid::new_v4().simple().to_string())?;
    state.store.set_job_skills(&job_id, &skills)?;

    let first_user_message = match request.context {
        Some(context) if !context.is_empty() => {
            Some(format!("{}\n\n---\nContext:\n{}", request.task, context))
        }
        _ => Some(request.task.clone()),
    };

    let handle = RunHandle::default();
    state
        .running
        .lock()
        .unwrap()
        .insert(job_id.clone(), handle.clone());
    warn_about_shared_workspace(state, &job_id, &workspace)?;

    let params = JobParams {
        job_id: job_id.clone(),
        provider,
        model,
        workspace,
        system: request.system,
        tools: request.tools,
        max_turns,
        timeout_s,
        first_user_message,
        skills,
        handle,
    };
    let state = state.clone();
    tokio::spawn(async move {
        run_job(state, params).await;
    });
    Ok(job_id)
}

/// Redirect a job. A queued or running one drops its current step, reads the
/// message and goes on in the same run; a finished one starts a follow-up run.
pub async fn interrupt_job(
    state: &AppState,
    job_id: &str,
    message: &str,
    from: Option<&str>,
) -> AppResult<()> {
    if message.trim().is_empty() {
        return Err(AppError::BadRequest("message cannot be empty".into()));
    }
    let deadline = std::time::Instant::now() + INTERRUPT_WAIT;
    loop {
        let run = {
            let running = state.running.lock().unwrap_or_else(|e| e.into_inner());
            running.get(job_id).cloned()
        };
        // A run that is stopping or already ending will not read it: wait for
        // the end, then continue the job as usual.
        if run.is_some_and(|run| {
            !run.cancel.load(Ordering::Relaxed)
                && run.inbox.push(Note {
                    text: message.to_string(),
                    from: from.map(str::to_string),
                })
        }) {
            return Ok(());
        }
        let job = state
            .store
            .get_job(job_id)?
            .ok_or_else(|| AppError::NotFound(format!("unknown job: {job_id}")))?;
        if !matches!(job.status.as_str(), "queued" | "running") {
            if try_continue(state, job_id, message, from).await? {
                return Ok(());
            }
            // Someone else continued it first: reach that run instead.
            continue;
        }
        if std::time::Instant::now() >= deadline {
            return Err(AppError::Conflict(
                "the job is still stopping; send the message again in a moment".into(),
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// How long `interrupt_job` waits for a run that is already ending.
const INTERRUPT_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// The run reads nothing more. Notes it never got to stay in the transcript.
fn end_inbox(state: &AppState, job_id: &str, inbox: &Inbox) {
    for note in inbox.close() {
        let _ = state.store.add_message(
            job_id,
            &Message::User {
                content: note.text,
                from: note.from,
            },
        );
    }
}

pub async fn continue_job(
    state: &AppState,
    job_id: &str,
    message: &str,
    from: Option<&str>,
) -> AppResult<()> {
    if try_continue(state, job_id, message, from).await? {
        return Ok(());
    }
    Err(AppError::BadRequest("job is still running".into()))
}

/// False when the job is queued or running already.
async fn try_continue(
    state: &AppState,
    job_id: &str,
    message: &str,
    from: Option<&str>,
) -> AppResult<bool> {
    if message.trim().is_empty() {
        return Err(AppError::BadRequest("message cannot be empty".into()));
    }
    let job = state
        .store
        .get_job(job_id)?
        .ok_or_else(|| AppError::NotFound(format!("unknown job: {job_id}")))?;
    let (provider, model) = resolve_with_key(state, Some(&job.provider), Some(&job.model))?;
    // Before the job is marked running, so a failure here cannot strand it.
    let skills = state.store.job_skills(job_id)?;
    // Atomically transition from terminal -> running so two concurrent
    // continue calls can never spawn duplicate runs for the same job.
    if !state.store.try_mark_running(job_id)? {
        return Ok(false);
    }
    if let Err(error) = state.store.add_message(
        job_id,
        &Message::User {
            content: message.to_string(),
            from: from.map(str::to_string),
        },
    ) {
        let _ = state.store.finish(
            job_id,
            "failed",
            None,
            Some(&format!("failed to record continuation message: {error}")),
            None,
        );
        return Err(error);
    }

    let tools: Option<Vec<String>> = job
        .tools
        .as_ref()
        .and_then(|value| serde_json::from_value(value.clone()).ok());
    let max_turns = job
        .max_turns
        .unwrap_or(state.tunables().default_max_turns as i64)
        .max(1) as u32;
    let handle = RunHandle::default();
    state
        .running
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(job_id.to_string(), handle.clone());
    // Re-canonicalize so data_dir comparisons match verbatim paths on Windows.
    let workspace = PathBuf::from(&job.workspace)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(&job.workspace));
    let _ = warn_about_shared_workspace(state, job_id, &workspace);

    let params = JobParams {
        job_id: job_id.to_string(),
        provider,
        model,
        workspace,
        system: job.system,
        tools,
        max_turns,
        timeout_s: job.timeout_s,
        first_user_message: None,
        skills,
        handle,
    };
    let state = state.clone();
    tokio::spawn(async move {
        run_job(state, params).await;
    });
    Ok(true)
}

pub fn cancel_job(state: &AppState, job_id: &str) -> bool {
    match state.running.lock().unwrap().get(job_id) {
        Some(run) => {
            run.cancel.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

/// Other queued or running jobs whose workspace overlaps `workspace`: the same
/// folder, or one inside the other.
pub fn workspace_conflicts(state: &AppState, job_id: &str, workspace: &Path) -> AppResult<Vec<String>> {
    let mine = PathBuf::from(strip_verbatim(&workspace.to_string_lossy()));
    let overlap = |other: &Path| {
        let (a, b) = (lower(&mine), lower(other));
        a.starts_with(&b) || b.starts_with(&a)
    };
    Ok(state
        .store
        .active_jobs()?
        .into_iter()
        .filter(|(id, other)| id != job_id && overlap(Path::new(other)))
        .map(|(id, other)| format!("job {id} is also working in {other}"))
        .collect())
}

/// Windows paths compare case-insensitively.
fn lower(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path.to_path_buf()
    }
}

/// Record a warning event when another job works in the same place. File
/// tools refuse to edit a file another running job has written; commands
/// are not covered, so the warning matters.
fn warn_about_shared_workspace(state: &AppState, job_id: &str, workspace: &Path) -> AppResult<()> {
    for conflict in workspace_conflicts(state, job_id, workspace)? {
        emit(
            state,
            job_id,
            "warning",
            json!({
                "message": format!(
                    "{conflict}: both may edit the same files. The gateway stops two jobs \
                     writing one file through its file tools, but not through commands"
                )
            }),
        );
    }
    Ok(())
}

/// Windows canonicalize returns `\\?\C:\...` - strip the verbatim prefix for display.
fn strip_verbatim(path: &str) -> &str {
    path.strip_prefix(r"\\?\").unwrap_or(path)
}

fn prepare_workspace(state: &AppState, requested: Option<&str>, job_id: &str) -> AppResult<PathBuf> {
    match requested {
        Some(path) => {
            let path = PathBuf::from(path);
            let canonical = path.canonicalize().map_err(|error| {
                AppError::BadRequest(format!("workspace {}: {error}", path.display()))
            })?;
            if !canonical.is_dir() {
                return Err(AppError::BadRequest(format!(
                    "workspace is not a directory: {}",
                    path.display()
                )));
            }
            Ok(canonical)
        }
        None => {
            let path = state.settings.data_dir.join("workspaces").join(job_id);
            std::fs::create_dir_all(&path)?;
            path.canonicalize()
                .map_err(|error| AppError::BadRequest(format!("workspace: {error}")))
        }
    }
}

fn remove_running_if_same(state: &AppState, job_id: &str, cancel: &Arc<AtomicBool>) {
    let mut running = state.running.lock().unwrap_or_else(|e| e.into_inner());
    if running.get(job_id).is_some_and(|current| Arc::ptr_eq(&current.cancel, cancel)) {
        running.remove(job_id);
    }
}

async fn wait_cancelled_flag(cancel: &AtomicBool) {
    loop {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

async fn run_job(state: AppState, params: JobParams) {
    let JobParams {
        job_id,
        provider,
        model,
        workspace,
        system,
        tools,
        max_turns,
        timeout_s,
        first_user_message,
        skills,
        handle: RunHandle { cancel, inbox },
    } = params;

    // Jobs beyond the parallelism cap stay queued here, waking immediately if cancelled.
    let permit = tokio::select! {
        res = state.semaphore.clone().acquire_owned() => match res {
            Ok(permit) => Some(permit),
            Err(_) => {
                remove_running_if_same(&state, &job_id, &cancel);
                return;
            }
        },
        _ = wait_cancelled_flag(&cancel) => None,
    };

    let Some(permit) = permit else {
        end_inbox(&state, &job_id, &inbox);
        remove_running_if_same(&state, &job_id, &cancel);
        let _ = state
            .store
            .finish(&job_id, "cancelled", None, Some("cancelled"), None);
        emit(&state, &job_id, "job", json!({ "status": "cancelled" }));
        return;
    };

    if cancel.load(Ordering::Relaxed) {
        end_inbox(&state, &job_id, &inbox);
        remove_running_if_same(&state, &job_id, &cancel);
        let _ = state
            .store
            .finish(&job_id, "cancelled", None, Some("cancelled"), None);
        emit(&state, &job_id, "job", json!({ "status": "cancelled" }));
        drop(permit);
        return;
    }

    if let Some(text) = first_user_message {
        let _ = state.store.add_message(
            &job_id,
            &Message::User { content: text, from: None },
        );
    }
    let _ = state.store.mark_running(&job_id);
    emit(
        &state,
        &job_id,
        "job",
        json!({ "status": "running", "provider": provider.name, "model": model }),
    );

    let run_started = Utc::now().to_rfc3339();
    let messages_before = state.store.messages(&job_id).map_or(0, |all| all.len());
    let data_dir = state.settings.data_dir.clone();
    let before = snapshot_async(workspace.clone(), data_dir.clone()).await;
    let writes = WriteLog::new(&job_id, state.claims.clone());

    let outcome = execute_job(
        &state,
        &job_id,
        &provider,
        &model,
        &workspace,
        &system,
        tools.as_deref(),
        max_turns,
        timeout_s,
        &skills,
        &writes,
        cancel.clone(),
        &inbox,
    )
    .await;
    end_inbox(&state, &job_id, &inbox);
    let was_cancelled = cancel.load(Ordering::Relaxed);
    writes.release();

    // Open the review before the job turns terminal: whoever sees it finished
    // must also see that it still needs review.
    let after = snapshot_async(workspace.clone(), data_dir).await;
    let ended = match &outcome {
        Ok(_) if was_cancelled => "cancelled",
        Ok(run) if run.error.is_none() => "done",
        _ => "failed",
    };
    let run = FinishedRun {
        workspace: strip_verbatim(&workspace.to_string_lossy()).to_string(),
        started_at: run_started,
        messages_before,
        commands_visible: provider.effective_protocol() != "cli",
        written: writes.written(),
    };
    if let Err(error) = open_review(&state, &job_id, ended, &run, &before, &after) {
        tracing::error!("could not record the review for job {job_id}: {error}");
    }

    // Remove this run's cancel entry BEFORE marking terminal in SQLite so a
    // fast continuation never has its own cancel entry deleted by run #1.
    remove_running_if_same(&state, &job_id, &cancel);

    // Commit terminal status to SQLite BEFORE emitting SSE so reacting clients
    // always observe the committed state immediately.
    match outcome {
        Ok(run) if was_cancelled => {
            let _ = state
                .store
                .finish(&job_id, "cancelled", Some(&run.output), Some("cancelled"), None);
            emit(&state, &job_id, "job", json!({ "status": "cancelled" }));
        }
        Ok(run) if run.error.is_none() => {
            let _ = state
                .store
                .finish(&job_id, "done", Some(&run.output), None, run.usage.as_ref());
            emit(&state, &job_id, "job", json!({ "status": "done", "usage": run.usage }));
        }
        Ok(run) => {
            let error = run.error.unwrap_or_default();
            let _ = state.store.finish(
                &job_id,
                "failed",
                Some(&run.output),
                Some(&error),
                run.usage.as_ref(),
            );
            emit(&state, &job_id, "job", json!({ "status": "failed", "error": error }));
        }
        Err(error) => {
            let message = error.to_string();
            let _ = state
                .store
                .finish(&job_id, "failed", None, Some(&message), None);
            emit(
                &state,
                &job_id,
                "job",
                json!({ "status": "failed", "error": message }),
            );
        }
    }

    drop(permit);
}

struct FinishedRun {
    workspace: String,
    started_at: String,
    messages_before: usize,
    commands_visible: bool,
    written: std::collections::BTreeMap<String, u64>,
}

fn open_review(
    state: &AppState,
    job_id: &str,
    outcome: &str,
    run: &FinishedRun,
    before: &Snapshot,
    after: &Snapshot,
) -> AppResult<()> {
    let messages = state.store.messages(job_id)?;
    let report = build_report(RunEvidence {
        outcome,
        before,
        after,
        messages: messages.get(run.messages_before..).unwrap_or_default(),
        commands_visible: run.commands_visible,
        shared_workspace: state
            .store
            .workspace_shared(job_id, &run.workspace, &run.started_at)?,
        written: &run.written,
    });
    state.store.open_review(job_id, &report)
}

/// Record the main agent's verdict on a job's latest run.
///
/// `key` proves the caller started the job. Only the reply to "create job"
/// contains it, so the subagent doing the work never sees it.
pub fn review_job(
    state: &AppState,
    job_id: &str,
    key: &str,
    accept: bool,
    note: Option<&str>,
) -> AppResult<()> {
    let job = state
        .store
        .get_job(job_id)?
        .ok_or_else(|| AppError::NotFound(format!("unknown job: {job_id}")))?;
    let expected = state.store.review_key(job_id)?;
    let matches = expected
        .as_deref()
        .is_some_and(|exp| crate::api::constant_time_eq(exp.as_bytes(), key.as_bytes()));
    if !matches {
        return Err(AppError::Forbidden(
            "wrong or missing review key: only whoever started this job can accept or reject it"
                .into(),
        ));
    }
    if job.status == "running" || job.status == "queued" {
        return Err(AppError::BadRequest("job is still running".into()));
    }
    let note = note.map(str::trim).filter(|note| !note.is_empty());
    if !accept && note.is_none() {
        return Err(AppError::BadRequest("rejecting needs a note saying why".into()));
    }
    let verdict = if accept { "accepted" } else { "rejected" };
    if !state.store.decide_review(job_id, verdict, note)? {
        return Err(AppError::BadRequest(match job.review {
            Some(review) => format!("job is already {review}"),
            None => "job has no review to decide (it ran before reviews existed)".into(),
        }));
    }
    emit(state, job_id, "review", json!({ "state": verdict, "note": note }));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn execute_job(
    state: &AppState,
    job_id: &str,
    provider: &Provider,
    model: &str,
    workspace: &std::path::Path,
    system: &Option<String>,
    requested_tools: Option<&[String]>,
    max_turns: u32,
    timeout_s: Option<f64>,
    skills: &[JobSkill],
    writes: &WriteLog,
    cancel: Arc<AtomicBool>,
    inbox: &Inbox,
) -> AppResult<RunResult> {
    // Resolve the wire protocol lazily and cache it on the provider.
    let mut provider = provider.clone();
    if provider.effective_protocol() == "auto" {
        if let Some(detected) = detect_protocol(&provider).await {
            let discovered = if provider.models.is_empty() {
                discover_models(&provider).await
            } else {
                Vec::new()
            };
            // Saved for the next job only: this one keeps its own copy, and
            // the provider may have been moved or deleted since.
            if let Err(error) = state.registry.update_detection(
                &provider.name,
                &provider.base_url,
                Some(&detected),
                discovered,
                false,
            ) {
                tracing::warn!("job {job_id}: did not save the detected protocol: {error}");
            }
            provider.detected_protocol = Some(detected.clone());
            emit(state, job_id, "job", json!({ "detected_protocol": detected }));
        }
    }

    // The job's own timeout wins, then the provider's, then the gateway's.
    provider.timeout_s = timeout_s
        .or(provider.timeout_s)
        .or(Some(state.tunables().provider_timeout_s));
    let tunables = state.tunables();
    let retry = RetryPolicy {
        retries: tunables.provider_retries,
        backoff: std::time::Duration::from_millis(tunables.retry_backoff_ms),
    };

    let available = build_tools(&ToolContext {
        workspace: workspace.to_path_buf(),
        allow_shell: tunables.allow_shell,
        allow_private_fetch: tunables.allow_private_fetch,
        shell_timeout_s: tunables.shell_timeout_s,
        secret_env_vars: state.registry.secret_env_vars(),
        cancel: Some(cancel.clone()),
        writes: writes.clone(),
    });
    // `load_skill` is not a workspace tool: drop it from the allowlist.
    let requested: Option<Vec<String>> = requested_tools.map(|names| {
        names.iter().filter(|name| *name != LOAD_SKILL_TOOL).cloned().collect()
    });
    let mut tools = select_tools(requested.as_deref(), available).map_err(AppError::BadRequest)?;

    // Skills reach the model through `load_skill` when it can call tools;
    // a CLI agent, or a job that asked for no tools, gets their full text.
    let mut system_text = system.clone().unwrap_or_default();
    if !skills.is_empty() {
        let tool_mode = provider.effective_protocol() != "cli" && !tools.is_empty();
        if tool_mode {
            tools.insert(
                LOAD_SKILL_TOOL.into(),
                Arc::new(LoadSkill {
                    skills: skills.iter().map(|skill| skill.skill.clone()).collect(),
                }),
            );
        }
        if !system_text.is_empty() {
            system_text.push_str("\n\n");
        }
        system_text.push_str(&prompt_section(skills, tool_mode));
        emit(
            state,
            job_id,
            "skills",
            json!({
                "names": skills.iter().map(|skill| &skill.skill.name).collect::<Vec<_>>(),
                "mode": if tool_mode { "load_skill" } else { "inline" },
            }),
        );
    }

    let mut messages = Vec::new();
    if !system_text.is_empty() {
        messages.push(Message::System {
            content: system_text,
        });
    }
    messages.extend(state.store.messages(job_id)?);

    let store = state.store.clone();
    let bus_state = state.clone();
    let emit_job = job_id.to_string();
    let emit_cb = move |kind: &str, payload: Value| emit(&bus_state, &emit_job, kind, payload);
    let persist_job = job_id.to_string();
    let persist = move |message: &Message| {
        let _ = store.add_message(&persist_job, message);
    };

    // External programs get a plain path: not all of them accept the `\\?\` form.
    let cwd = PathBuf::from(strip_verbatim(&workspace.to_string_lossy()));
    Ok(run_subagent(
        &provider, model, messages, &tools, &cwd, max_turns, &retry, &cancel, inbox, emit_cb, persist,
    )
    .await)
}

fn emit(state: &AppState, job_id: &str, kind: &str, payload: Value) {
    let seq = state.store.add_event(job_id, kind, &payload).unwrap_or(0);
    state.bus.publish(json!({
        "job_id": job_id,
        "seq": seq,
        "type": kind,
        "payload": payload,
        "at": Utc::now().to_rfc3339(),
    }));
}
