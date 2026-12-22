//! Provider management endpoints.
use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::dto::{nullable, ProviderIn, ProviderOut};
use crate::error::{AppError, AppResult};
use crate::providers::adapters::{api_key, is_env_name, key_source, NOT_A_VARIABLE_NAME};
use crate::providers::detect::{detect_protocol, discover_models, models_json_checked, parse_models};
use crate::providers::{same_url, Provider};
use crate::state::AppState;

const VALID_PROTOCOLS: &[&str] = &[
    "auto",
    "openai_chat",
    "openai_responses",
    "anthropic",
    "gemini",
    "cli",
];

fn provider_out(state: &AppState, provider: &Provider) -> ProviderOut {
    let api_key_source = key_source(provider);
    let api_key_warning = match (api_key_source.as_deref(), api_key(provider)) {
        (_, Err(error)) => Some(error.to_string()),
        (Some("file"), _) if state.registry.stores_keys_securely() => Some(
            "the API key is stored in plain text in providers.json, and moving it to Windows \
             Credential Manager failed; paste it again"
                .to_string(),
        ),
        (Some("file"), _) => Some(
            "the API key is stored in plain text in providers.json: this system has no supported \
             secure key store. Prefer an environment variable (\"api_key_env\": \"VAR_NAME\")"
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
    if provider
        .api_key_env
        .as_deref()
        .is_some_and(|name| !is_env_name(name))
    {
        return Err(AppError::BadRequest(NOT_A_VARIABLE_NAME.into()));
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
    Ok(Json(state.registry.list().iter().map(|p| provider_out(&state, p)).collect()))
}

pub async fn get_one(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> AppResult<Json<ProviderOut>> {
    let provider = state.registry.get(&name)?;
    Ok(Json(provider_out(&state, &provider)))
}

async fn apply_upsert(state: &AppState, body: ProviderIn, run_enrich: bool) -> AppResult<ProviderOut> {
    check_key_variable(state, body.api_key.as_deref(), body.api_key_env.as_deref())?;
    let keep_key = body.api_key.is_none() && body.api_key_env.is_none();
    let existing = state.registry.get(&body.name).ok();
    // A save that names no URL must not undo a move made while it waits below.
    let read_url = existing.as_ref().filter(|_| body.base_url.is_none()).map(|p| p.base_url.clone());
    let new_base_url = body
        .base_url
        .clone()
        .or_else(|| existing.as_ref().map(|p| p.base_url.clone()))
        .unwrap_or_default();
    let base_url_changed = existing
        .as_ref()
        .is_some_and(|p| !same_url(&p.base_url, &new_base_url));
    // A saved key goes only to the URL it was saved for, as in a probe: a new
    // URL must name its key, or the provider is saved with none.
    let existing_key = existing.as_ref().filter(|_| !base_url_changed);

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
        // A new key or env reference replaces the stored key; the registry
        // moves a pasted key to the secret store and drops the old one.
        api_key: match (&body.api_key, &body.api_key_env) {
            (Some(key), _) => Some(key.clone()).filter(|key| !key.is_empty()),
            (None, Some(_)) => None,
            (None, None) => existing_key.and_then(|p| p.api_key.clone()),
        },
        api_key_ref: match (&body.api_key, &body.api_key_env) {
            (None, None) => existing_key.and_then(|p| p.api_key_ref.clone()),
            _ => None,
        },
        api_key_env: match body.api_key_env {
            Some(name) => Some(name.trim().trim_start_matches('$').to_string())
                .filter(|name| !name.is_empty()),
            None if body.api_key.is_some() => None,
            None => existing_key.and_then(|p| p.api_key_env.clone()),
        },
        protocol: body
            .protocol
            .or_else(|| existing.as_ref().map(|p| p.protocol.clone()))
            .unwrap_or_else(|| "auto".into()),
        models,
        default_model,
        timeout_s: match body.timeout_s {
            Some(value) => value,
            None => existing.as_ref().and_then(|p| p.timeout_s),
        },
        detected_protocol: if base_url_changed {
            None
        } else {
            existing.as_ref().and_then(|p| p.detected_protocol.clone())
        },
        command: body
            .command
            .or_else(|| existing.as_ref().and_then(|p| p.command.clone())),
        max_tokens: match body.max_tokens {
            Some(value) => value,
            None => existing.as_ref().and_then(|p| p.max_tokens),
        },
    };

    let allow_cli = state.tunables().allow_cli_providers;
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
    let provider = state.registry.upsert_after_wait(provider, keep_key, read_url.as_deref())?;
    Ok(provider_out(state, &provider))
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
    #[serde(default, deserialize_with = "nullable")]
    pub timeout_s: Option<Option<f64>>,
    #[serde(default)]
    pub command: Option<Vec<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub max_tokens: Option<Option<u32>>,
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
    let provider = state.registry.update_detection(
        &name,
        &provider.base_url,
        detected.as_deref(),
        discovered,
        replace,
    )?;
    Ok(Json(provider_out(&state, &provider)))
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

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProbeIn {
    /// An existing provider to start from, so its stored key is reused.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub command: Option<Vec<String>>,
}

/// Probing and saving both send the key to a URL the caller picks, so they may
/// read only variables that look like API keys, or ones saved providers already
/// use: never an arbitrary secret from the gateway's environment. The refusal
/// does not repeat the name, which may be a key pasted into the wrong field.
fn check_key_variable(state: &AppState, api_key: Option<&str>, api_key_env: Option<&str>) -> AppResult<()> {
    let named = api_key_env.map(|name| name.trim().trim_start_matches('$'));
    if named.is_some_and(|name| !name.is_empty() && !is_env_name(name)) {
        return Err(AppError::BadRequest(NOT_A_VARIABLE_NAME.into()));
    }
    let referenced = api_key
        .and_then(|key| key.strip_prefix('$'))
        .map(|name| name.trim_start_matches('{').trim_end_matches('}'));
    let used = state.registry.secret_env_vars();
    let allowed = |name: &str| {
        is_env_name(name)
            && (name.to_ascii_uppercase().ends_with("_API_KEY") || used.iter().any(|known| known == name))
    };
    let mut names = named.filter(|name| !name.is_empty()).into_iter().chain(referenced);
    if names.all(allowed) {
        return Ok(());
    }
    Err(AppError::BadRequest(
        "the gateway reads API keys only from variables whose name ends in _API_KEY, or ones a saved \
         provider already uses. Rename the variable, or paste the key itself (api_key) instead"
            .into(),
    ))
}

/// The first `program` on PATH, trying Windows' executable extensions too.
fn find_on_path(program: &str) -> Option<std::path::PathBuf> {
    let candidate = std::path::Path::new(program);
    if candidate.components().count() > 1 {
        return candidate.is_file().then(|| candidate.to_path_buf());
    }
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into())
            .split(';')
            .map(|ext| ext.to_ascii_lowercase())
            .chain(std::iter::once(String::new()))
            .collect()
    } else {
        vec![String::new()]
    };
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| {
        exts.iter()
            .map(|ext| dir.join(format!("{program}{ext}")))
            .find(|full| full.is_file())
    })
}

/// Try a provider without saving it: can the gateway reach it, which
/// protocol does it speak, and which models does it list?
pub async fn probe(
    State(state): State<AppState>,
    Json(body): Json<ProbeIn>,
) -> AppResult<Json<Value>> {
    let existing = body
        .name
        .as_deref()
        .and_then(|name| state.registry.get(name).ok());
    let mut provider = existing.unwrap_or_else(|| Provider {
        name: body.name.clone().unwrap_or_else(|| "probe".into()),
        base_url: String::new(),
        api_key: None,
        api_key_ref: None,
        api_key_env: None,
        protocol: "auto".into(),
        models: Vec::new(),
        default_model: None,
        timeout_s: None,
        detected_protocol: None,
        command: None,
        max_tokens: None,
    });
    if let Some(url) = body.base_url {
        let url = url.trim().to_string();
        if !same_url(&url, &provider.base_url) {
            // A saved key goes only to the URL it was saved for: a probe of a
            // new URL must name its key itself, so it cannot ship one elsewhere.
            provider.detected_protocol = None;
            provider.api_key = None;
            provider.api_key_ref = None;
            provider.api_key_env = None;
        }
        provider.base_url = url;
    }
    check_key_variable(&state, body.api_key.as_deref(), body.api_key_env.as_deref())?;
    match (body.api_key, body.api_key_env) {
        // An empty key means "no key", as when saving.
        (Some(key), _) if key.is_empty() => {
            provider.api_key = None;
            provider.api_key_ref = None;
            provider.api_key_env = None;
        }
        (Some(key), _) => {
            provider.api_key = Some(key);
            provider.api_key_ref = None;
            provider.api_key_env = None;
        }
        (None, Some(env)) if !env.trim().is_empty() => {
            provider.api_key = None;
            provider.api_key_ref = None;
            provider.api_key_env = Some(env.trim().trim_start_matches('$').to_string());
        }
        _ => {}
    }
    if let Some(protocol) = body.protocol {
        if !VALID_PROTOCOLS.contains(&protocol.as_str()) {
            return Err(AppError::BadRequest(format!("unknown protocol '{protocol}'")));
        }
        provider.protocol = protocol;
    }
    if body.command.is_some() {
        provider.command = body.command;
    }

    if provider.protocol == "cli" {
        let program = provider
            .command
            .as_ref()
            .and_then(|command| command.first())
            .cloned()
            .unwrap_or_default();
        if program.is_empty() {
            return Ok(Json(json!({
                "ok": false, "detected_protocol": "cli", "models": [],
                "message": "add the command to run, e.g. claude -p",
            })));
        }
        let found = find_on_path(&program);
        return Ok(Json(json!({
            "ok": found.is_some(),
            "detected_protocol": "cli",
            "models": [],
            "message": match found {
                Some(path) => format!("found {}", path.display()),
                None => format!("{program} is not on PATH; install it or use its full path"),
            },
        })));
    }
    if provider.base_url.is_empty() {
        return Err(AppError::BadRequest("base_url is required".into()));
    }
    if let Err(error) = api_key(&provider) {
        return Ok(Json(json!({
            "ok": false, "detected_protocol": null, "models": [],
            "message": error.to_string(),
        })));
    }
    let listing = models_json_checked(&provider).await;
    // A server that never answered will not answer the route probes either:
    // skip them so a scan of stopped local servers comes back at once.
    if let Err(error) = &listing {
        if error.status.is_none() {
            return Ok(Json(json!({
                "ok": false, "detected_protocol": null, "models": [],
                "message": error.message,
            })));
        }
    }
    let detected = detect_protocol(&provider).await;
    let (models, listing_error) = match listing {
        Ok(data) => (parse_models(&data), None),
        Err(error) => (Vec::new(), Some(error)),
    };
    // A refused key fails the test even when a chat route answered: the
    // route only proves the server exists, not that this key works there.
    let auth_failed = listing_error.as_ref().is_some_and(|error| error.is_auth());
    let ok = !auth_failed && (detected.is_some() || !models.is_empty());
    let message = match (&detected, &listing_error, models.len()) {
        (_, Some(error), _) if auth_failed => error.message.clone(),
        (Some(protocol), None, count) => format!("connected · {protocol} · {count} models"),
        (Some(protocol), Some(error), _) => {
            format!("speaks {protocol}, but the model list failed: {}", error.message)
        }
        (None, None, count) => format!("listed {count} models, but no known chat route answered"),
        (None, Some(error), _) => error.message.clone(),
    };
    Ok(Json(json!({
        "ok": ok,
        "detected_protocol": detected,
        "models": models,
        "message": message,
    })))
}
