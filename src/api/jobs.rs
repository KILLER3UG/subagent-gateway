//! Job endpoints: create, list, inspect, cancel, continue, review.
use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Serialize;
use serde_json::{json, Value};

use crate::dto::{Decision, JobRequest, MessageRequest, ReviewRequest};
use crate::error::{AppError, AppResult};
use crate::jobs::{cancel_job, continue_job, review_job, submit_job};
use crate::review::{concerns, Report};
use crate::state::AppState;
use crate::store::{JobEvent, JobRow};

#[derive(Serialize)]
pub struct JobDetail {
    #[serde(flatten)]
    pub job: JobRow,
    pub messages: Vec<Value>,
    pub events: Vec<JobEvent>,
}

/// The only response that carries the review key.
#[derive(Serialize)]
pub struct CreatedJob {
    #[serde(flatten)]
    pub job: JobRow,
    pub review_key: Option<String>,
}

pub async fn create(
    State(state): State<AppState>,
    Json(body): Json<JobRequest>,
) -> AppResult<(StatusCode, Json<CreatedJob>)> {
    let id = submit_job(&state, body, "api").await?;
    let job = state
        .store
        .get_job(&id)?
        .ok_or_else(|| AppError::Internal("job disappeared".into()))?;
    let review_key = state.store.review_key(&id)?;
    Ok((StatusCode::ACCEPTED, Json(CreatedJob { job, review_key })))
}

pub async fn list(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Vec<JobRow>>> {
    let status = params.get("status").map(String::as_str);
    let limit = params
        .get("limit")
        .and_then(|value| value.parse().ok())
        .unwrap_or(100);
    Ok(Json(state.store.list_jobs(status, limit)?))
}

pub async fn get_one(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<JobDetail>> {
    let job = state
        .store
        .get_job(&id)?
        .ok_or_else(|| AppError::NotFound(format!("unknown job: {id}")))?;
    let messages = state
        .store
        .messages(&id)?
        .iter()
        .map(|message| serde_json::to_value(message).unwrap_or(Value::Null))
        .collect();
    let events = state.store.events(&id, 0)?;
    Ok(Json(JobDetail {
        job,
        messages,
        events,
    }))
}

pub async fn cancel(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    let job = state
        .store
        .get_job(&id)?
        .ok_or_else(|| AppError::NotFound(format!("unknown job: {id}")))?;
    let cancelled = cancel_job(&state, &id);
    Ok(Json(json!({ "cancelled": cancelled, "status": job.status })))
}

pub async fn continue_one(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<MessageRequest>,
) -> AppResult<(StatusCode, Json<JobRow>)> {
    continue_job(&state, &id, &body.message).await?;
    let job = state
        .store
        .get_job(&id)?
        .ok_or_else(|| AppError::Internal("job disappeared".into()))?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

pub async fn get_review(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    let job = state
        .store
        .get_job(&id)?
        .ok_or_else(|| AppError::NotFound(format!("unknown job: {id}")))?;
    let rounds = state.store.reviews(&id)?;
    let reports: Vec<&Report> = rounds.iter().map(|round| &round.report).collect();
    let rounds: Vec<Value> = rounds
        .iter()
        .enumerate()
        .map(|(index, round)| {
            let warnings = concerns(&round.report, &reports[index + 1..]);
            let mut value = serde_json::to_value(round).unwrap_or(Value::Null);
            value["concerns"] = json!(warnings);
            value
        })
        .collect();
    Ok(Json(json!({
        "job_id": job.id,
        "status": job.status,
        "review": job.review,
        "rounds": rounds,
    })))
}

pub async fn decide_review(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<ReviewRequest>,
) -> AppResult<Json<JobRow>> {
    let accept = body.decision == Decision::Accept;
    if accept && body.retry {
        return Err(AppError::BadRequest("retry only applies to a rejection".into()));
    }
    review_job(&state, &id, &body.key, accept, body.note.as_deref())?;
    if body.retry {
        let note = body.note.unwrap_or_default();
        let message = format!("Your work was reviewed and rejected. Fix this:\n{note}");
        continue_job(&state, &id, &message).await?;
    }
    let job = state
        .store
        .get_job(&id)?
        .ok_or_else(|| AppError::Internal("job disappeared".into()))?;
    Ok(Json(job))
}
