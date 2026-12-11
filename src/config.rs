//! Runtime settings, all overridable with environment variables.
use std::env;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Settings {
    pub data_dir: PathBuf,
    pub gateway_token: Option<String>,
    pub max_parallel: usize,
    pub allow_shell: bool,
    pub shell_timeout_s: u64,
    pub default_max_turns: u32,
    pub bind: String,
    pub static_dir: PathBuf,
}

impl Settings {
    pub fn from_env() -> Self {
        Self {
            data_dir: env::var("SUBAGENT_DATA_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("data")),
            gateway_token: env::var("GATEWAY_TOKEN").ok().filter(|value| !value.is_empty()),
            max_parallel: env::var("SUBAGENT_MAX_PARALLEL")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(4),
            allow_shell: env::var("SUBAGENT_ALLOW_SHELL")
                .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
                .unwrap_or(false),
            shell_timeout_s: env::var("SUBAGENT_SHELL_TIMEOUT")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(120),
            default_max_turns: env::var("SUBAGENT_MAX_TURNS")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(16),
            bind: env::var("SUBAGENT_BIND").unwrap_or_else(|_| "127.0.0.1:8077".to_string()),
            static_dir: env::var("SUBAGENT_UI_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("ui/dist")),
        }
    }
}
