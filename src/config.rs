//! Runtime settings, all overridable with environment variables.
use std::env;
use std::path::PathBuf;
use std::str::FromStr;

use crate::secrets::SecretBackend;

#[derive(Debug, Clone)]
pub struct Settings {
    pub data_dir: PathBuf,
    pub gateway_token: Option<String>,
    pub max_parallel: usize,
    pub allow_shell: bool,
    pub allow_cli_providers: bool,
    pub allow_private_fetch: bool,
    pub shell_timeout_s: u64,
    pub default_max_turns: u32,
    /// Seconds to wait for one model reply, unless the job or provider says otherwise.
    pub provider_timeout_s: f64,
    /// Extra attempts after a transient provider failure (connection, 429, 5xx).
    pub provider_retries: u32,
    /// Wait before the first retry; doubles on each later one.
    pub retry_backoff_ms: u64,
    pub bind: String,
    pub static_dir: PathBuf,
    /// Where pasted provider API keys are kept (Windows Credential Manager on Windows).
    pub secret_store: SecretBackend,
    /// Environment variables that were set at startup. A setting fixed by the
    /// environment cannot be changed from the dashboard.
    pub env_set: Vec<String>,
}

fn parsed<T: FromStr>(name: &str, default: T) -> T {
    env::var(name)
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(default)
}

impl Settings {
    pub fn from_env() -> Self {
        Self {
            data_dir: env::var("SUBAGENT_DATA_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("data")),
            gateway_token: env::var("GATEWAY_TOKEN").ok().filter(|value| !value.is_empty()),
            max_parallel: parsed("SUBAGENT_MAX_PARALLEL", 4),
            allow_shell: env::var("SUBAGENT_ALLOW_SHELL")
                .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
                .unwrap_or(false),
            allow_cli_providers: env::var("SUBAGENT_ALLOW_CLI_PROVIDERS")
                .map(|value| !(value == "0" || value.eq_ignore_ascii_case("false")))
                .unwrap_or(true),
            allow_private_fetch: env::var("SUBAGENT_ALLOW_PRIVATE_FETCH")
                .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
                .unwrap_or(false),
            shell_timeout_s: parsed("SUBAGENT_SHELL_TIMEOUT", 120),
            default_max_turns: parsed("SUBAGENT_MAX_TURNS", 50),
            provider_timeout_s: parsed("SUBAGENT_PROVIDER_TIMEOUT", 300.0),
            provider_retries: parsed("SUBAGENT_PROVIDER_RETRIES", 2),
            retry_backoff_ms: parsed("SUBAGENT_RETRY_BACKOFF_MS", 2000),
            bind: env::var("SUBAGENT_BIND").unwrap_or_else(|_| "127.0.0.1:8077".to_string()),
            static_dir: env::var("SUBAGENT_UI_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("ui/dist")),
            secret_store: SecretBackend::platform_default(),
            env_set: crate::prefs::FIELDS
                .iter()
                .map(|field| field.env)
                .filter(|name| env::var(name).is_ok_and(|value| !value.trim().is_empty()))
                .map(str::to_string)
                .collect(),
        }
    }
}
