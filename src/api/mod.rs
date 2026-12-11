//! HTTP API and the static dashboard.
pub mod jobs;
pub mod providers;
pub mod sse;

use axum::extract::{Request, State};
use axum::http::header::{HeaderValue, AUTHORIZATION, CACHE_CONTROL};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::Router;
use tower_http::services::{ServeDir, ServeFile};

use crate::error::AppError;
use crate::state::AppState;

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/providers", get(providers::list).post(providers::upsert))
        .route("/providers/{name}", delete(providers::delete_one))
        .route("/providers/{name}/detect", post(providers::detect_one))
        .route("/models", get(providers::models))
        .route("/jobs", get(jobs::list).post(jobs::create))
        .route("/jobs/{id}", get(jobs::get_one))
        .route("/jobs/{id}/cancel", post(jobs::cancel))
        .route("/jobs/{id}/messages", post(jobs::continue_one))
        .route(
            "/jobs/{id}/review",
            get(jobs::get_review).post(jobs::decide_review),
        )
        .route("/jobs/{id}/events", get(sse::job_events))
        .route("/reviews", get(jobs::list_reviews))
        .route("/events", get(sse::all_events))
        .route("/health", get(health))
        .layer(middleware::from_fn_with_state(state.clone(), auth))
        .layer(middleware::from_fn(no_store));

    let static_dir = state.settings.static_dir.clone();
    let index = static_dir.join("index.html");
    let ui = ServeDir::new(static_dir).not_found_service(ServeFile::new(index));

    api.fallback_service(ui).with_state(state)
}

async fn health() -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({ "status": "ok" }))
}

/// A live dashboard must never render stale API data from the browser cache.
async fn no_store(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Optional bearer auth: enforced only when GATEWAY_TOKEN is set.
/// SSE clients (EventSource) cannot send headers, so `?token=` is accepted too.
async fn auth(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if request.uri().path() == "/health" {
        return next.run(request).await;
    }
    let Some(expected) = state.settings.gateway_token.clone() else {
        return next.run(request).await;
    };
    let header_ok = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(|value| value == format!("Bearer {expected}"))
        .unwrap_or(false);
    let query_ok = request
        .uri()
        .query()
        .map(|query| query.split('&').any(|pair| pair == format!("token={expected}")))
        .unwrap_or(false);
    if header_ok || query_ok {
        next.run(request).await
    } else {
        AppError::Unauthorized("invalid or missing gateway token".into()).into_response()
    }
}
