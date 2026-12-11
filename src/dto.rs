//! API request/response shapes shared by the HTTP layer and the job engine.
use serde::{Deserialize, Serialize};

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
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProviderIn {
    pub name: String,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub models: Option<Vec<String>>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub timeout_s: Option<f64>,
    /// For `cli` providers: program + fixed args; the task is appended as the last argument.
    #[serde(default)]
    pub command: Option<Vec<String>>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderOut {
    pub name: String,
    pub base_url: String,
    pub protocol: String,
    pub detected_protocol: Option<String>,
    pub models: Vec<String>,
    pub default_model: Option<String>,
    pub timeout_s: f64,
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
}
