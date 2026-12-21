//! Server-sent events: the dashboard's live feed.
use std::convert::Infallible;

use axum::extract::{Path, Query, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use futures::stream::{self, Stream, StreamExt};
use serde::Deserialize;
use serde_json::Value;
use tokio_stream::wrappers::BroadcastStream;

use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::store::JobEvent;

#[derive(Deserialize)]
pub struct AfterQuery {
    #[serde(default)]
    pub after: i64,
}

pub async fn all_events(
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let receiver = state.bus.subscribe();
    let stream = BroadcastStream::new(receiver).filter_map(|item| async move {
        match item {
            Ok(value) => Some(Ok(Event::default().data(value.to_string()))),
            Err(_) => None, // lagged consumer: skip the missed events
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

fn to_event(job_id: &str, event: &JobEvent) -> Event {
    let value = serde_json::json!({
        "job_id": job_id,
        "seq": event.seq,
        "type": event.kind,
        "payload": event.payload,
        "at": event.at,
    });
    Event::default().data(value.to_string())
}

pub async fn job_events(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<AfterQuery>,
) -> AppResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    state
        .store
        .get_job(&id)?
        .ok_or_else(|| AppError::NotFound(format!("unknown job: {id}")))?;
    // Subscribe BEFORE reading past events so nothing emitted during the
    // replay query can be dropped between replay and live streaming.
    let receiver = state.bus.subscribe();
    let past = state.store.events(&id, query.after)?;
    let seen = past
        .iter()
        .map(|event| event.seq)
        .max()
        .unwrap_or(query.after);

    let replay_job = id.clone();
    let replay = stream::iter(
        past.into_iter()
            .map(move |event| Ok(to_event(&replay_job, &event))),
    );

    let live_job = id;
    let live = BroadcastStream::new(receiver).filter_map(move |item| {
        let job = live_job.clone();
        async move {
            match item {
                Ok(value)
                    if value.get("job_id").and_then(Value::as_str) == Some(job.as_str())
                        && value.get("seq").and_then(Value::as_i64).unwrap_or(0) > seen =>
                {
                    Some(Ok(Event::default().data(value.to_string())))
                }
                _ => None,
            }
        }
    });

    Ok(Sse::new(replay.chain(live)).keep_alive(KeepAlive::default()))
}
