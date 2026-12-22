//! API request/response shapes shared by the HTTP layer and the job engine.
use serde::{Deserialize, Deserializer, Serialize};

/// Tell "absent" (keep the stored value) from `null` (clear it).
pub fn nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Deserialize)]
pub struct JobRequest {
    pub task: String,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub system: Option<String>,
    #[serde(default)]
    pub context: Option<String>,
    #[serde(default)]
    pub tools: Option<Vec<String>>,
    #[serde(default)]
    pub max_turns: Option<u32>,
    #[serde(default)]
    pub label: Option<String>,
    /// Seconds to wait for each model reply, overriding the provider's.
    #[serde(default)]
    pub timeout_s: Option<f64>,
    /// Skills for the subagent: saved skills' names, or inline
    /// `{name, description, content}` objects.
    #[serde(default)]
    pub skills: Vec<crate::skills::SkillRef>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProviderIn {
    pub name: String,
    #[serde(default)]
    pub base_url: Option<String>,
    /// The key, or `$VAR`. An empty string removes the stored key.
    #[serde(default)]
    pub api_key: Option<String>,
    /// Environment variable holding the key. Replaces a stored `api_key`.
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub models: Option<Vec<String>>,
    #[serde(default)]
    pub default_model: Option<String>,
    /// Absent keeps the stored value; `null` returns to the gateway default.
    #[serde(default, deserialize_with = "nullable")]
    pub timeout_s: Option<Option<f64>>,
    /// For `cli` providers: program + fixed args; the task is appended as the last argument.
    #[serde(default)]
    pub command: Option<Vec<String>>,
    /// Absent keeps the stored value; `null` returns to the provider default.
    #[serde(default, deserialize_with = "nullable")]
    pub max_tokens: Option<Option<u32>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderOut {
    pub name: String,
    pub base_url: String,
    pub protocol: String,
    pub detected_protocol: Option<String>,
    pub models: Vec<String>,
    pub default_model: Option<String>,
    /// Seconds per reply; `None` means the gateway default.
    pub timeout_s: Option<f64>,
    /// Where the API key comes from: `env:NAME`, `file` (plain text) or none.
    pub api_key_source: Option<String>,
    /// Set when the key setup needs attention: stored in plain text, or its variable is unset.
    pub api_key_warning: Option<String>,
    pub command: Option<Vec<String>>,
    pub max_tokens: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Accept,
    Reject,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReviewRequest {
    pub decision: Decision,
    /// The `review_key` returned when the job was created.
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub note: Option<String>,
    /// On reject: send the note back to the subagent as its next message.
    #[serde(default)]
    pub retry: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MessageRequest {
    pub message: String,
    /// Also reach a job that is still running: it drops its current step and
    /// goes on with this message. Without it, a running job answers 400.
    #[serde(default)]
    pub interrupt: bool,
    /// Who sent it (`dashboard`, `mcp`, `cli`), shown in the transcript.
    #[serde(default)]
    pub from: Option<String>,
}
