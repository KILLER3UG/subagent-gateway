//! Background job engine: queue subagent runs, cap parallelism, stream events.
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use chrono::Utc;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::agent::tools::{build_tools, select_tools, ToolContext};
use crate::agent::{run_subagent, RunResult};
use crate::dto::JobRequest;
use crate::error::{AppError, AppResult};
use crate::messages::Message;
use crate::providers::detect::{detect_protocol, discover_models};
use crate::providers::Provider;
use crate::review::{build_report, snapshot_async, RunEvidence, Snapshot};
use crate::state::AppState;

struct JobParams {
    job_id: String,
    provider: Provider,
    model: String,
    workspace: PathBuf,
    system: Option<String>,
    tools: Option<Vec<String>>,
    max_turns: u32,
    first_user_message: Option<String>,
    cancel: Arc<AtomicBool>,
}

pub async fn submit_job(state: &AppState, request: JobRequest, source: &str) -> AppResult<String> {
    let (provider, model) = state
        .registry
        .resolve(request.provider.as_deref(), request.model.as_deref())?;
    let job_id = Uuid::new_v4().simple().to_string();
    let workspace = prepare_workspace(state, request.workspace.as_deref(), &job_id)?;
    let max_turns = request.max_turns.unwrap_or(state.settings.default_max_turns);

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
    )?;
    state
        .store
        .set_review_key(&job_id, &Uuid::new_v4().simple().to_string())?;

    let first_user_message = match request.context {
        Some(context) if !context.is_empty() => {
            Some(format!("{}\n\n---\nContext:\n{}", request.task, context))
        }
        _ => Some(request.task.clone()),
    };

    let cancel = Arc::new(AtomicBool::new(false));
    state
        .running
        .lock()
        .unwrap()
        .insert(job_id.clone(), cancel.clone());

    let params = JobParams {
        job_id: job_id.clone(),
        provider,
        model,
        workspace,
        system: request.system,
        tools: request.tools,
        max_turns,
        first_user_message,
        cancel,
    };
    let state = state.clone();
    tokio::spawn(async move {
        run_job(state, params).await;
    });
    Ok(job_id)
}

pub async fn continue_job(state: &AppState, job_id: &str, message: &str) -> AppResult<()> {
    let job = state
        .store
        .get_job(job_id)?
        .ok_or_else(|| AppError::NotFound(format!("unknown job: {job_id}")))?;
    if job.status == "running" || job.status == "queued" {
        return Err(AppError::BadRequest("job is still running".into()));
    }
    let (provider, model) = state
        .registry
        .resolve(Some(&job.provider), Some(&job.model))?;
    state.store.add_message(
        job_id,
        &Message::User {
            content: message.to_string(),
        },
    )?;
    state.store.mark_running(job_id)?;

    let tools: Option<Vec<String>> = job
        .tools
        .as_ref()
        .and_then(|value| serde_json::from_value(value.clone()).ok());
    let max_turns = job
        .max_turns
        .unwrap_or(state.settings.default_max_turns as i64)
        .max(1) as u32;
    let cancel = Arc::new(AtomicBool::new(false));
    state
        .running
        .lock()
        .unwrap()
        .insert(job_id.to_string(), cancel.clone());

    let params = JobParams {
        job_id: job_id.to_string(),
        provider,
        model,
        workspace: PathBuf::from(&job.workspace),
        system: job.system,
        tools,
        max_turns,
        first_user_message: None,
        cancel,
    };
    let state = state.clone();
    tokio::spawn(async move {
        run_job(state, params).await;
    });
    Ok(())
}

pub fn cancel_job(state: &AppState, job_id: &str) -> bool {
    match state.running.lock().unwrap().get(job_id) {
        Some(flag) => {
            flag.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    }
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

async fn run_job(state: AppState, params: JobParams) {
    let JobParams {
        job_id,
        provider,
        model,
        workspace,
        system,
        tools,
        max_turns,
        first_user_message,
        cancel,
    } = params;

    // Jobs beyond the parallelism cap stay queued here.
    let permit = match state.semaphore.clone().acquire_owned().await {
        Ok(permit) => permit,
        Err(_) => return,
    };

    if let Some(text) = first_user_message {
        let _ = state.store.add_message(
            &job_id,
            &Message::User { content: text },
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

    let outcome = execute_job(
        &state,
        &job_id,
        &provider,
        &model,
        &workspace,
        &system,
        tools.as_deref(),
        max_turns,
        &cancel,
    )
    .await;

    // Open the review before the job turns terminal: whoever sees it finished
    // must also see that it still needs review.
    let after = snapshot_async(workspace.clone(), data_dir).await;
    let ended = match &outcome {
        Ok(_) if cancel.load(Ordering::Relaxed) => "cancelled",
        Ok(run) if run.error.is_none() => "done",
        _ => "failed",
    };
    let run = FinishedRun {
        workspace: strip_verbatim(&workspace.to_string_lossy()).to_string(),
        started_at: run_started,
        messages_before,
        commands_visible: provider.effective_protocol() != "cli",
    };
    if let Err(error) = open_review(&state, &job_id, ended, &run, &before, &after) {
        tracing::error!("could not record the review for job {job_id}: {error}");
    }

    match outcome {
        Ok(run) if cancel.load(Ordering::Relaxed) => {
            emit(&state, &job_id, "job", json!({ "status": "cancelled" }));
            let _ = state
                .store
                .finish(&job_id, "cancelled", Some(&run.output), Some("cancelled"), None);
        }
        Ok(run) if run.error.is_none() => {
            emit(&state, &job_id, "job", json!({ "status": "done", "usage": run.usage }));
            let _ = state
                .store
                .finish(&job_id, "done", Some(&run.output), None, run.usage.as_ref());
        }
        Ok(run) => {
            let error = run.error.unwrap_or_default();
            emit(&state, &job_id, "job", json!({ "status": "failed", "error": error }));
            let _ = state.store.finish(
                &job_id,
                "failed",
                Some(&run.output),
                Some(&error),
                run.usage.as_ref(),
            );
        }
        Err(error) => {
            emit(
                &state,
                &job_id,
                "job",
                json!({ "status": "failed", "error": error.to_string() }),
            );
            let _ = state
                .store
                .finish(&job_id, "failed", None, Some(&error.to_string()), None);
        }
    }

    state.running.lock().unwrap().remove(&job_id);
    drop(permit);
}

struct FinishedRun {
    workspace: String,
    started_at: String,
    messages_before: usize,
    commands_visible: bool,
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
    if state.store.review_key(job_id)?.as_deref() != Some(key) {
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
    cancel: &AtomicBool,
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
            provider = state
                .registry
                .update_detection(&provider.name, Some(&detected), discovered)?;
            emit(state, job_id, "job", json!({ "detected_protocol": detected }));
        }
    }

    let available = build_tools(&ToolContext {
        workspace: workspace.to_path_buf(),
        allow_shell: state.settings.allow_shell,
        shell_timeout_s: state.settings.shell_timeout_s,
    });
    let tools = select_tools(requested_tools, available).map_err(AppError::BadRequest)?;

    let mut messages = Vec::new();
    if let Some(system) = system {
        if !system.is_empty() {
            messages.push(Message::System {
                content: system.clone(),
            });
        }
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
        &provider, model, messages, &tools, &cwd, max_turns, cancel, emit_cb, persist,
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
