//! Provider management endpoints.
use axum::extract::{Path, State};
use axum::Json;
use serde_json::{json, Value};

use crate::dto::{ProviderIn, ProviderOut};
use crate::error::{AppError, AppResult};
use crate::providers::adapters::{api_key, key_source};
use crate::providers::detect::{detect_protocol, discover_models};
use crate::providers::Provider;
use crate::state::AppState;

fn provider_out(provider: &Provider) -> ProviderOut {
    let api_key_source = key_source(provider);
    let api_key_warning = match (api_key_source.as_deref(), api_key(provider)) {
        (_, Err(error)) => Some(error.to_string()),
        (Some("file"), _) => Some(
            "the API key is stored in plain text in providers.json; set it in an environment \
             variable and re-register the provider with \"api_key_env\": \"VAR_NAME\""
                .to_string(),
        ),
        _ => None,
    };
    ProviderOut {
        api_key_source,
        api_key_warning,
        name: provider.name.clone(),
        base_url: provider.base_url.clone(),
        protocol: provider.protocol.clone(),
        detected_protocol: provider.detected_protocol.clone(),
        models: provider.models.clone(),
        default_model: provider.default_model.clone(),
        timeout_s: provider.timeout_s,
        command: provider.command.clone(),
        max_tokens: provider.max_tokens,
    }
}

/// Fill in what the caller did not hardcode: protocol and model list.
async fn enrich(provider: &mut Provider) {
    if provider.protocol == "auto" {
        if let Some(detected) = detect_protocol(provider).await {
            provider.detected_protocol = Some(detected);
        }
    }
    if provider.models.is_empty() {
        provider.models = discover_models(provider).await;
    }
    if provider.default_model.is_none() {
        provider.default_model = provider.models.first().cloned();
    }
}

fn validate(provider: &Provider) -> AppResult<()> {
    if provider.name.trim().is_empty() {
        return Err(AppError::BadRequest("provider name is required".into()));
    }
    if provider.protocol == "cli" {
        if provider
            .command
            .as_deref()
            .map(|command| command.is_empty())
            .unwrap_or(true)
        {
            return Err(AppError::BadRequest(
                "cli providers need `command`: [program, args...]".into(),
            ));
        }
    } else if provider.base_url.is_empty() {
        return Err(AppError::BadRequest("base_url is required".into()));
    }
    Ok(())
}

pub async fn list(State(state): State<AppState>) -> AppResult<Json<Vec<ProviderOut>>> {
    Ok(Json(state.registry.list().iter().map(provider_out).collect()))
}

pub async fn upsert(
    State(state): State<AppState>,
    Json(body): Json<ProviderIn>,
) -> AppResult<Json<ProviderOut>> {
    let existing = state.registry.get(&body.name).ok();
    let mut provider = Provider {
        name: body.name,
        base_url: body
            .base_url
            .or_else(|| existing.as_ref().map(|p| p.base_url.clone()))
            .unwrap_or_default(),
        // A new env reference replaces a stored key, so the plain-text copy is dropped.
        api_key: match (&body.api_key, &body.api_key_env) {
            (Some(key), _) => Some(key.clone()).filter(|key| !key.is_empty()),
            (None, Some(_)) => None,
            (None, None) => existing.as_ref().and_then(|p| p.api_key.clone()),
        },
        api_key_env: match body.api_key_env {
            Some(name) => Some(name.trim().trim_start_matches('$').to_string())
                .filter(|name| !name.is_empty()),
            None if body.api_key.is_some() => None,
            None => existing.as_ref().and_then(|p| p.api_key_env.clone()),
        },
        protocol: body
            .protocol
            .or_else(|| existing.as_ref().map(|p| p.protocol.clone()))
            .unwrap_or_else(|| "auto".into()),
        models: body
            .models
            .or_else(|| existing.as_ref().map(|p| p.models.clone()))
            .unwrap_or_default(),
        default_model: body
            .default_model
            .or_else(|| existing.as_ref().and_then(|p| p.default_model.clone())),
        timeout_s: body
            .timeout_s
            .or_else(|| existing.as_ref().and_then(|p| p.timeout_s)),
        detected_protocol: existing.as_ref().and_then(|p| p.detected_protocol.clone()),
        command: body
            .command
            .or_else(|| existing.as_ref().and_then(|p| p.command.clone())),
        max_tokens: body
            .max_tokens
            .or_else(|| existing.as_ref().and_then(|p| p.max_tokens)),
    };

    validate(&provider)?;
    enrich(&mut provider).await;
    validate(&provider)?;
    let provider = state.registry.upsert(provider)?;
    Ok(Json(provider_out(&provider)))
}

pub async fn delete_one(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> AppResult<Json<Value>> {
    state.registry.delete(&name)?;
    Ok(Json(json!({ "deleted": name })))
}

pub async fn detect_one(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> AppResult<Json<ProviderOut>> {
    let provider = state.registry.get(&name)?;
    let detected = detect_protocol(&provider).await;
    let discovered = discover_models(&provider).await;
    let provider = state
        .registry
        .update_detection(&name, detected.as_deref(), discovered)?;
    Ok(Json(provider_out(&provider)))
}

pub async fn models(State(state): State<AppState>) -> Json<Vec<Value>> {
    let mut rows = Vec::new();
    for provider in state.registry.list() {
        for model in &provider.models {
            rows.push(json!({
                "provider": provider.name,
                "model": model,
                "default": provider.default_model.as_deref() == Some(model.as_str()),
            }));
        }
    }
    Json(rows)
}
