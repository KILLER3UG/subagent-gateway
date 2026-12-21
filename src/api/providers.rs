//! Provider management endpoints.
use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::dto::{ProviderIn, ProviderOut};
use crate::error::{AppError, AppResult};
use crate::providers::adapters::{api_key, key_source};
use crate::providers::detect::{detect_protocol, discover_models};
use crate::providers::Provider;
use crate::state::AppState;

const VALID_PROTOCOLS: &[&str] = &[
    "auto",
    "openai_chat",
    "openai_responses",
    "anthropic",
    "gemini",
    "cli",
];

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

fn validate(provider: &Provider, allow_cli: bool) -> AppResult<()> {
    let name = provider.name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("provider name is required".into()));
    }
    if name
        .chars()
        .any(|c| c == '/' || c == '\\' || c.is_whitespace() || c.is_control())
    {
        return Err(AppError::BadRequest(
            "provider name cannot contain slashes, whitespace, or control characters".into(),
        ));
    }
    if !VALID_PROTOCOLS.contains(&provider.protocol.as_str()) {
        return Err(AppError::BadRequest(format!(
            "unknown protocol '{}': expected one of {}",
            provider.protocol,
            VALID_PROTOCOLS.join(", ")
        )));
    }
    if let Some(seconds) = provider.timeout_s {
        if !seconds.is_finite() || !(1.0..=86_400.0).contains(&seconds) {
            return Err(AppError::BadRequest(
                "timeout_s must be a finite number between 1 and 86400".into(),
            ));
        }
    }
    if provider.protocol == "cli" {
        if !allow_cli {
            return Err(AppError::Forbidden(
                "cli providers are disabled (SUBAGENT_ALLOW_CLI_PROVIDERS=0)".into(),
            ));
        }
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

pub async fn get_one(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> AppResult<Json<ProviderOut>> {
    let provider = state.registry.get(&name)?;
    Ok(Json(provider_out(&provider)))
}

async fn apply_upsert(state: &AppState, body: ProviderIn, run_enrich: bool) -> AppResult<ProviderOut> {
    let existing = state.registry.get(&body.name).ok();
    let new_base_url = body
        .base_url
        .clone()
        .or_else(|| existing.as_ref().map(|p| p.base_url.clone()))
        .unwrap_or_default();
    let base_url_changed = existing
        .as_ref()
        .is_some_and(|p| p.base_url != new_base_url);

    let models = match body.models {
        Some(models) => models,
        None if base_url_changed => Vec::new(),
        None => existing
            .as_ref()
            .map(|p| p.models.clone())
            .unwrap_or_default(),
    };
    let default_model = match body.default_model {
        Some(dm) => Some(dm).filter(|s| !s.trim().is_empty()),
        None if base_url_changed => None,
        None => existing.as_ref().and_then(|p| p.default_model.clone()),
    };

    let mut provider = Provider {
        name: body.name,
        base_url: new_base_url,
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
        models,
        default_model,
        timeout_s: body
            .timeout_s
            .or_else(|| existing.as_ref().and_then(|p| p.timeout_s)),
        detected_protocol: if base_url_changed {
            None
        } else {
            existing.as_ref().and_then(|p| p.detected_protocol.clone())
        },
        command: body
            .command
            .or_else(|| existing.as_ref().and_then(|p| p.command.clone())),
        max_tokens: body
            .max_tokens
            .or_else(|| existing.as_ref().and_then(|p| p.max_tokens)),
    };

    let allow_cli = state.settings.allow_cli_providers;
    validate(&provider, allow_cli)?;
    let needs_enrich = run_enrich
        || existing.is_none()
        || base_url_changed
        || (provider.protocol == "auto" && provider.detected_protocol.is_none());
    if needs_enrich {
        enrich(&mut provider).await;
    }
    if let Some(ref dm) = provider.default_model {
        if !dm.is_empty() && !provider.models.contains(dm) {
            provider.models.push(dm.clone());
        }
    }
    validate(&provider, allow_cli)?;
    let provider = state.registry.upsert(provider)?;
    Ok(provider_out(&provider))
}

pub async fn upsert(
    State(state): State<AppState>,
    Json(body): Json<ProviderIn>,
) -> AppResult<Json<ProviderOut>> {
    Ok(Json(apply_upsert(&state, body, true).await?))
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProviderPatch {
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub models: Option<Vec<String>>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub timeout_s: Option<f64>,
    #[serde(default)]
    pub command: Option<Vec<String>>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
}

pub async fn patch_one(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(patch): Json<ProviderPatch>,
) -> AppResult<Json<ProviderOut>> {
    // Ensure the provider exists before patching.
    state.registry.get(&name)?;
    let body = ProviderIn {
        name,
        base_url: patch.base_url,
        api_key: patch.api_key,
        api_key_env: patch.api_key_env,
        protocol: patch.protocol,
        models: patch.models,
        default_model: patch.default_model,
        timeout_s: patch.timeout_s,
        command: patch.command,
        max_tokens: patch.max_tokens,
    };
    Ok(Json(apply_upsert(&state, body, false).await?))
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
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<ProviderOut>> {
    let provider = state.registry.get(&name)?;
    let replace = params
        .get("replace")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let detected = detect_protocol(&provider).await;
    let discovered = discover_models(&provider).await;
    let provider = state.registry.update_detection_with_mode(
        &name,
        detected.as_deref(),
        discovered,
        replace,
    )?;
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
