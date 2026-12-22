//! Canonical conversation messages, shared by every protocol adapter.
//!
//! Wire formats differ, but internally a conversation is always:
//!
//! - `Message::System` / `Message::User`: plain text.
//! - `Message::Assistant`: optional text plus zero or more tool calls.
//! - `Message::Tool`: one tool's output, tied back to its call id.
//!
//! Each adapter translates this to and from one provider API shape.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Message {
    System {
        content: String,
    },
    User {
        content: String,
        /// Who sent a follow-up: `dashboard`, `mcp`, `cli`. None for the task itself.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
    },
    Assistant {
        #[serde(default)]
        content: String,
        #[serde(default)]
        tool_calls: Vec<ToolCall>,
        /// Kept for people to read; never sent back to the model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thought: Option<Thought>,
    },
    Tool {
        tool_call_id: String,
        name: String,
        content: String,
    },
}

/// What the model did before it replied.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Thought {
    /// Its reasoning, when the provider returns it; often empty.
    pub text: String,
    /// How long the reply took.
    pub ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Default)]
pub struct ModelReply {
    pub text: String,
    /// Reasoning the provider returned next to the answer.
    pub thinking: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Option<Value>,
}
