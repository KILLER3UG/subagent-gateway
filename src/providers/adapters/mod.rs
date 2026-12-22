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
#[error("{message}")]
pub struct ProviderError {
    pub message: String,
    /// Worth another attempt: the failure is likely transient.
    pub retryable: bool,
    /// How long the provider asked us to wait (HTTP `Retry-After`).
    pub retry_after: Option<Duration>,
}

impl ProviderError {
    /// A failure that will happen again if retried as is.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
            retry_after: None,
        }
    }

    pub fn transient(message: impl Into<String>) -> Self {
        Self {
            retryable: true,
            ..Self::new(message)
        }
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

/// Shared HTTP client for provider API calls. Redirects are disabled so
/// custom auth headers (`x-api-key`, `x-goog-api-key`) cannot leak cross-host.
pub fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("build provider http client")
    })
}

/// Convert a potentially untrusted timeout in seconds into a safe `Duration`,
/// rejecting NaN/Infinity and clamping to [1s, 86400s].
pub fn safe_timeout(seconds: f64) -> Duration {
    let clamped = if seconds.is_finite() {
        seconds.clamp(1.0, 86_400.0)
    } else {
        crate::providers::DEFAULT_TIMEOUT_S
    };
    Duration::from_secs_f64(clamped)
}

/// Resolve `$ENV_VAR` / `${ENV_VAR}` references so secrets can stay out of
/// config files. Fails with the name of the first variable that is not set.
pub fn expand_env(input: &str) -> Result<String, String> {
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
            continue;
        }
        match std::env::var(&name) {
            Ok(value) if !value.is_empty() => out.push_str(&value),
            _ => return Err(name),
        }
    }
    Ok(out)
}

/// A plausible environment variable name: letters, digits and underscores,
/// not starting with a digit. A pasted key (`sk-proj-...`) never is one, so a
/// value that fails this is never shown back: it may be a secret.
pub fn is_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Shown instead of a variable name that is not one.
pub const NOT_A_VARIABLE_NAME: &str = "the API key setting holds something that is not a variable name, most likely the key itself. Re-enter it under \"Paste key\" (or pass it as api_key), and put only a name such as OPENAI_API_KEY in the variable field";

/// Where a provider's API key comes from, for display. Never the key itself:
/// `env:NAME`, `keyring` (Windows Credential Manager), or `file` (plain text).
pub fn key_source(provider: &Provider) -> Option<String> {
    if let Some(name) = &provider.api_key_env {
        if !is_env_name(name) {
            return Some("env:(not a variable name)".to_string());
        }
        return Some(format!("env:{name}"));
    }
    if let Some(reference) = provider.api_key_ref.as_deref().filter(|r| !r.is_empty()) {
        return Some(crate::secrets::source_name(reference).to_string());
    }
    let raw = provider.api_key.as_deref().filter(|key| !key.is_empty())?;
    Some(match raw.strip_prefix('$') {
        Some(name) => format!("env:{}", name.trim_start_matches('{').trim_end_matches('}')),
        None => "file".to_string(),
    })
}

/// The provider's API key, read from the environment when it is a reference.
/// An unset variable is an error: sending no key would fail later, less clearly.
pub fn api_key(provider: &Provider) -> Result<Option<String>, ProviderError> {
    let missing = |name: &str| {
        ProviderError::new(format!(
            "provider {}: environment variable {name} (its API key) is not set. Set it where the \
             gateway runs, or add it to the gateway's .env file, then restart the gateway",
            provider.name
        ))
    };
    if let Some(name) = provider.api_key_env.as_deref().filter(|name| !name.is_empty()) {
        if !is_env_name(name) {
            return Err(ProviderError::new(format!(
                "provider {}: {NOT_A_VARIABLE_NAME}",
                provider.name
            )));
        }
        return match std::env::var(name) {
            Ok(value) if !value.is_empty() => Ok(Some(value)),
            _ => Err(missing(name)),
        };
    }
    if let Some(reference) = provider.api_key_ref.as_deref().filter(|r| !r.is_empty()) {
        return crate::secrets::read(reference)
            .map(Some)
            .map_err(|error| ProviderError::new(format!("provider {}: {error}", provider.name)));
    }
    match provider.api_key.as_deref().filter(|key| !key.is_empty()) {
        None => Ok(None),
        Some(raw) if raw.starts_with('$') => expand_env(raw).map(Some).map_err(|name| missing(&name)),
        Some(raw) => Ok(Some(raw.to_string())),
    }
}

/// Read a stored key into this copy of the provider, for a job that must keep
/// working when the saved key is replaced or deleted under it. The copy then
/// holds the key itself: never save or show it. Returns false when a stored
/// key could not be read; it is left as it is, so using it reports why.
pub fn pin_key(provider: &mut Provider) -> bool {
    if provider.api_key_env.as_deref().is_some_and(|name| !name.is_empty()) {
        return true;
    }
    match provider.api_key_ref.as_deref().map(crate::secrets::read) {
        None => true,
        Some(Ok(key)) => {
            provider.api_key = Some(key);
            provider.api_key_ref = None;
            true
        }
        Some(Err(_)) => false,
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

/// A transport failure (no HTTP status), described by its root cause:
/// reqwest's own message is only "error sending request for url".
fn transport_error(url: &str, error: &reqwest::Error, timeout_s: f64) -> ProviderError {
    if error.is_timeout() {
        // Not retried: the same request would most likely time out again.
        return ProviderError::new(format!(
            "{url} did not finish its reply within {timeout_s:.0}s (timed out). Long replies, such \
             as rewriting a large file, need more time: raise it with `subagent run --timeout \
             <secs>`, the provider's timeout_s, or SUBAGENT_PROVIDER_TIMEOUT"
        ));
    }
    let mut causes: Vec<String> = Vec::new();
    let mut source: Option<&dyn std::error::Error> = Some(error);
    while let Some(current) = source {
        let text = current.to_string();
        if !causes.iter().any(|seen| seen.contains(&text)) {
            causes.push(text);
        }
        source = current.source();
    }
    let what = if error.is_connect() {
        "could not connect to"
    } else {
        "request failed:"
    };
    let detail = causes.get(1..).map(|rest| rest.join(": ")).unwrap_or_default();
    let detail = if detail.is_empty() { causes.join(": ") } else { detail };
    if error.is_builder() {
        return ProviderError::new(format!("invalid request to {url}: {detail}"));
    }
    ProviderError::transient(format!("{what} {url}: {detail}"))
}

/// Rate limits and server-side failures pass; client errors will not.
fn status_retryable(status: reqwest::StatusCode) -> bool {
    status.as_u16() == 429 || status.as_u16() == 408 || (status.is_server_error() && status.as_u16() != 501)
}

pub async fn post_json(
    url: &str,
    headers: &[(&str, String)],
    body: &Value,
    timeout_s: f64,
) -> Result<Value, ProviderError> {
    let mut request = client()
        .post(url)
        .timeout(safe_timeout(timeout_s))
        .json(body);
    for (name, value) in headers {
        request = request.header(*name, value);
    }
    let response = request
        .send()
        .await
        .map_err(|error| transport_error(url, &error, timeout_s))?;
    let status = response.status();
    let retry_after = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite())
        .map(|seconds| Duration::from_secs_f64(seconds.clamp(0.0, 300.0)));
    let text = response
        .text()
        .await
        .map_err(|error| transport_error(url, &error, timeout_s))?;
    if !status.is_success() {
        let message = format!(
            "{url} returned HTTP {}: {}",
            status.as_u16(),
            truncate(&text, 500)
        );
        return Err(ProviderError {
            retryable: status_retryable(status),
            retry_after,
            ..ProviderError::new(message)
        });
    }
    serde_json::from_str(&text)
        .map_err(|error| ProviderError::new(format!("{url} did not return JSON: {error}")))
}
