//! HTTP API and the static dashboard.
pub mod jobs;
pub mod providers;
pub mod settings;
pub mod skill;
pub mod skills;
pub mod sse;

use axum::extract::{Request, State};
use axum::http::header::{HeaderValue, AUTHORIZATION, CACHE_CONTROL, HOST, ORIGIN};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use tower_http::services::{ServeDir, ServeFile};

use crate::error::AppError;
use crate::state::AppState;

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/providers", get(providers::list).post(providers::upsert))
        .route(
            "/providers/{name}",
            get(providers::get_one)
                .patch(providers::patch_one)
                .delete(providers::delete_one),
        )
        .route("/providers/probe", post(providers::probe))
        .route("/providers/{name}/detect", post(providers::detect_one))
        .route(
            "/settings",
            get(settings::get_settings).patch(settings::patch_settings),
        )
        .route("/models", get(providers::models))
        .route("/skill", get(skill::get_skill))
        .route("/skills", get(skills::list).post(skills::save))
        .route(
            "/skills/{name}",
            get(skills::get_one).delete(skills::delete_one),
        )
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
        .layer(middleware::from_fn_with_state(state.clone(), origin_guard))
        .layer(middleware::from_fn(no_store));

    let static_dir = state.settings.static_dir.clone();
    let index = static_dir.join("index.html");
    let ui = ServeDir::new(static_dir).not_found_service(ServeFile::new(index));

    api.fallback_service(ui).with_state(state)
}

async fn health() -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({ "status": "ok" }))
}

/// Constant-time byte slice equality for bearer tokens and review keys.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn is_loopback_host(host: &str) -> bool {
    let host = host.trim().to_ascii_lowercase();
    if host.starts_with('[') {
        return host == "[::1]"
            || host
                .strip_prefix("[::1]:")
                .is_some_and(|port| !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()));
    }
    let (name, port) = match host.split_once(':') {
        Some((n, p)) => (n, Some(p)),
        None => (host.as_str(), None),
    };
    let port_ok = port.is_none_or(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
    port_ok && matches!(name, "127.0.0.1" | "localhost")
}

pub(crate) fn is_loopback_bind(bind: &str) -> bool {
    is_loopback_host(bind)
}

fn origin_host(origin: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(origin).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    Some(match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    })
}

/// Protect local gateways against DNS rebinding and cross-origin browser CSRF.
async fn origin_guard(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if request.uri().path() == "/health" {
        return next.run(request).await;
    }
    if is_loopback_bind(&state.settings.bind) {
        if let Some(raw_host) = request.headers().get(HOST) {
            let Ok(host) = raw_host.to_str() else {
                return AppError::Forbidden("invalid Host header".into()).into_response();
            };
            if !is_loopback_host(host) {
                return AppError::Forbidden(format!(
                    "rejected non-local Host header: {host}"
                ))
                .into_response();
            }
        }
    }
    if let Some(raw_origin) = request.headers().get(ORIGIN) {
        let Ok(origin) = raw_origin.to_str() else {
            return AppError::Forbidden("invalid Origin header".into()).into_response();
        };
        let allowed = match (
            origin_host(origin),
            request.headers().get(HOST).and_then(|v| v.to_str().ok()),
        ) {
            (Some(origin_h), Some(req_h)) => {
                origin_h.eq_ignore_ascii_case(req_h)
                    || (is_loopback_host(&origin_h) && is_loopback_host(req_h))
            }
            (Some(origin_h), None) => is_loopback_host(&origin_h),
            _ => false,
        };
        if !allowed {
            return AppError::Forbidden(format!(
                "cross-origin request blocked: {origin}"
            ))
            .into_response();
        }
    }
    next.run(request).await
}

/// A live dashboard must never render stale API data from the browser cache.
async fn no_store(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn query_token(query: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(&format!("http://localhost/?{query}")).ok()?;
    parsed
        .query_pairs()
        .find(|(k, _)| k == "token")
        .map(|(_, v)| v.into_owned())
}

fn is_sse_path(path: &str) -> bool {
    path == "/events" || (path.starts_with("/jobs/") && path.ends_with("/events"))
}

/// Optional bearer auth: enforced only when GATEWAY_TOKEN is set.
/// SSE clients (EventSource) cannot send headers, so `?token=` is accepted on
/// SSE routes only (properly URL-decoded).
async fn auth(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if path == "/health" {
        return next.run(request).await;
    }
    let Some(expected) = state.settings.gateway_token.clone() else {
        return next.run(request).await;
    };
    let header_ok = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|token| constant_time_eq(token.as_bytes(), expected.as_bytes()));
    let query_ok = is_sse_path(path)
        && request
            .uri()
            .query()
            .and_then(query_token)
            .is_some_and(|token| constant_time_eq(token.as_bytes(), expected.as_bytes()));
    if header_ok || query_ok {
        next.run(request).await
    } else {
        AppError::Unauthorized("invalid or missing gateway token".into()).into_response()
    }
}
