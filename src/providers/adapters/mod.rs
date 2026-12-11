//! Wire-protocol adapters: one internal message format, several provider APIs.
pub mod anthropic;
pub mod cli_agent;
pub mod gemini;
pub mod openai_chat;
pub mod openai_responses;

use std::sync::OnceLock;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;

use crate::messages::{Message, ModelReply, ToolSpec};
use crate::providers::Provider;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ProviderError(pub String);

impl ProviderError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

#[async_trait]
pub trait ProtocolAdapter: Send + Sync {
    fn name(&self) -> &'static str;
    async fn complete(
        &self,
        provider: &Provider,
        model: &str,
        messages: &[Message],
        tools: &[ToolSpec],
        workspace: &std::path::Path,
    ) -> Result<ModelReply, ProviderError>;
}

/// The adapter registry: protocol name -> implementation.
pub fn adapter_for(protocol: &str) -> Box<dyn ProtocolAdapter> {
    match protocol {
        "openai_responses" => Box::new(openai_responses::OpenAiResponses),
        "anthropic" => Box::new(anthropic::Anthropic),
        "gemini" => Box::new(gemini::Gemini),
        "cli" => Box::new(cli_agent::CliAgent),
        _ => Box::new(openai_chat::OpenAiChat),
    }
}

pub fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(reqwest::Client::new)
}

/// Resolve `$ENV_VAR` / `${ENV_VAR}` references so secrets can stay out of config files.
pub fn expand_env(input: &str) -> String {
    let mut out = String::new();
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        let mut name = String::new();
        if chars.peek() == Some(&'{') {
            chars.next();
            for c in chars.by_ref() {
                if c == '}' {
                    break;
                }
                name.push(c);
            }
        } else {
            while let Some(&next) = chars.peek() {
                if next.is_alphanumeric() || next == '_' {
                    name.push(next);
                    chars.next();
                } else {
                    break;
                }
            }
        }
        if name.is_empty() {
            out.push('$');
        } else {
            out.push_str(&std::env::var(&name).unwrap_or_else(|_| format!("${name}")));
        }
    }
    out
}

pub fn api_key(provider: &Provider) -> Option<String> {
    let expanded = expand_env(provider.api_key.as_deref()?);
    if expanded.is_empty() || expanded.starts_with('$') {
        None
    } else {
        Some(expanded)
    }
}

pub fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max).collect();
        out.push_str("...");
        out
    }
}

pub fn parse_arguments(raw: Option<&Value>) -> Value {
    match raw {
        Some(Value::String(text)) => {
            serde_json::from_str(text).unwrap_or_else(|_| serde_json::json!({ "raw": text }))
        }
        Some(value) => value.clone(),
        None => serde_json::json!({}),
    }
}

pub async fn post_json(
    url: &str,
    headers: &[(&str, String)],
    body: &Value,
    timeout_s: f64,
) -> Result<Value, ProviderError> {
    let mut request = client()
        .post(url)
        .timeout(Duration::from_secs_f64(timeout_s.max(1.0)))
        .json(body);
    for (name, value) in headers {
        request = request.header(*name, value);
    }
    let response = request
        .send()
        .await
        .map_err(|error| ProviderError::new(format!("could not reach {url}: {error}")))?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|error| ProviderError::new(format!("{url}: {error}")))?;
    if !status.is_success() {
        return Err(ProviderError::new(format!(
            "{url} returned HTTP {}: {}",
            status.as_u16(),
            truncate(&text, 500)
        )));
    }
    serde_json::from_str(&text)
        .map_err(|error| ProviderError::new(format!("{url} did not return JSON: {error}")))
}
