//! Best-effort provider introspection: wire protocol and model list.
use std::time::Duration;

use serde_json::Value;

use super::adapters::{api_key, client};
use super::{Provider, PROTOCOL_AUTO, PROTOCOL_CLI};

fn headers(provider: &Provider) -> Vec<(&'static str, String)> {
    let mut headers = Vec::new();
    if let Some(key) = api_key(provider).ok().flatten() {
        // Send every auth style: each server ignores the headers it does not use.
        headers.push(("Authorization", format!("Bearer {key}")));
        headers.push(("x-api-key", key.clone()));
        headers.push(("x-goog-api-key", key));
    }
    headers.push(("anthropic-version", "2023-06-01".to_string()));
    headers
}

async fn models_json(provider: &Provider) -> Option<Value> {
    if provider.base_url.is_empty() {
        return None;
    }
    let url = format!("{}/models", provider.base_url.trim_end_matches('/'));
    let mut request = client().get(url).timeout(Duration::from_secs(15));
    for (name, value) in headers(provider) {
        request = request.header(name, value);
    }
    let response = request.send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.json().await.ok()
}

/// Model ids from either the OpenAI (`data[].id`) or Gemini (`models[].name`) listing shape.
pub async fn discover_models(provider: &Provider) -> Vec<String> {
    let Some(data) = models_json(provider).await else {
        return Vec::new();
    };
    let mut models = Vec::new();
    if let Some(items) = data.get("data").and_then(Value::as_array) {
        for item in items {
            if let Some(id) = item.get("id").and_then(Value::as_str) {
                models.push(id.to_string());
            }
        }
    }
    if let Some(items) = data.get("models").and_then(Value::as_array) {
        for item in items {
            if let Some(name) = item.get("name").and_then(Value::as_str) {
                models.push(name.trim_start_matches("models/").to_string());
            }
        }
    }
    models.sort();
    models.dedup();
    models
}

async fn probe(provider: &Provider, url: &str) -> bool {
    let mut request = client()
        .post(url)
        .timeout(Duration::from_secs(15))
        .json(&serde_json::json!({}));
    for (name, value) in headers(provider) {
        request = request.header(name, value);
    }
    match request.send().await {
        // An intentionally invalid body gets a validation/auth error from a
        // real route but 404/405 from a missing one: nothing is ever inferred.
        Ok(response) => !matches!(response.status().as_u16(), 404 | 405),
        Err(_) => false,
    }
}

pub async fn detect_protocol(provider: &Provider) -> Option<String> {
    if provider.protocol != PROTOCOL_AUTO {
        return Some(provider.protocol.clone());
    }
    if provider.command.is_some() {
        return Some(PROTOCOL_CLI.to_string());
    }
    if provider.base_url.is_empty() {
        return None;
    }
    let base = provider.base_url.trim_end_matches('/');

    if probe(provider, &format!("{base}/chat/completions")).await {
        return Some("openai_chat".into());
    }
    if probe(provider, &format!("{base}/responses")).await {
        return Some("openai_responses".into());
    }
    if probe(provider, &format!("{base}/messages")).await {
        return Some("anthropic".into());
    }
    // Gemini's native API has no fixed POST route without a model; its model
    // listing shape is the reliable signal.
    if let Some(data) = models_json(provider).await {
        if data.get("models").is_some() {
            return Some("gemini".into());
        }
    }
    None
}
