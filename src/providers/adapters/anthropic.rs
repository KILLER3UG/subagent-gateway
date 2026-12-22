//! Anthropic Messages API wire format.
use async_trait::async_trait;
use serde_json::{json, Value};

use crate::messages::{Message, ModelReply, ToolCall, ToolSpec};
use crate::providers::Provider;

use super::{api_key, post_json, ProtocolAdapter, ProviderError};

const ANTHROPIC_VERSION: &str = "2023-06-01";
const DEFAULT_MAX_TOKENS: u32 = 8192;

pub struct Anthropic;

/// Append a content block, merging into the previous message when the role matches
/// (Anthropic wants alternating turns, and tool results all live in one user turn).
fn push_block(messages: &mut Vec<Value>, role: &str, block: Value) {
    if let Some(last) = messages.last_mut() {
        if last.get("role").and_then(Value::as_str) == Some(role) {
            if let Some(content) = last.get_mut("content").and_then(Value::as_array_mut) {
                content.push(block);
                return;
            }
        }
    }
    messages.push(json!({ "role": role, "content": [block] }));
}

fn to_wire(messages: &[Message]) -> (Option<String>, Vec<Value>) {
    let mut system = Vec::new();
    let mut wire = Vec::new();
    for message in messages {
        match message {
            Message::System { content } => system.push(content.clone()),
            Message::User { content, .. } => push_block(
                &mut wire,
                "user",
                json!({ "type": "text", "text": content }),
            ),
            Message::Assistant {
                content,
                tool_calls,
                ..
            } => {
                if !content.is_empty() || tool_calls.is_empty() {
                    push_block(
                        &mut wire,
                        "assistant",
                        json!({
                            "type": "text",
                            "text": if content.is_empty() { " " } else { content.as_str() }
                        }),
                    );
                }
                for call in tool_calls {
                    push_block(
                        &mut wire,
                        "assistant",
                        json!({
                            "type": "tool_use",
                            "id": call.id,
                            "name": call.name,
                            "input": call.arguments,
                        }),
                    );
                }
            }
            Message::Tool {
                tool_call_id,
                content,
                ..
            } => push_block(
                &mut wire,
                "user",
                json!({
                    "type": "tool_result",
                    "tool_use_id": tool_call_id,
                    "content": content,
                }),
            ),
        }
    }
    let system = if system.is_empty() {
        None
    } else {
        Some(system.join("\n\n"))
    };
    (system, wire)
}

#[async_trait]
impl ProtocolAdapter for Anthropic {
    fn name(&self) -> &'static str {
        "anthropic"
    }

    async fn complete(
        &self,
        provider: &Provider,
        model: &str,
        messages: &[Message],
        tools: &[ToolSpec],
        _workspace: &std::path::Path,
    ) -> Result<ModelReply, ProviderError> {
        let url = format!("{}/messages", provider.base_url.trim_end_matches('/'));
        let (system, wire) = to_wire(messages);
        let mut body = json!({
            "model": model,
            "max_tokens": provider.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
            "messages": wire,
        });
        if let Some(system) = system {
            body["system"] = Value::String(system);
        }
        if !tools.is_empty() {
            body["tools"] = Value::Array(
                tools
                    .iter()
                    .map(|tool| {
                        json!({
                            "name": tool.name,
                            "description": tool.description,
                            "input_schema": tool.parameters,
                        })
                    })
                    .collect(),
            );
        }
        let mut headers = vec![("anthropic-version", ANTHROPIC_VERSION.to_string())];
        if let Some(key) = api_key(provider)? {
            headers.push(("x-api-key", key));
        }
        let data = post_json(&url, &headers, &body, provider.timeout()).await?;

        let mut text = String::new();
        let mut thinking = String::new();
        let mut tool_calls = Vec::new();
        if let Some(blocks) = data.get("content").and_then(Value::as_array) {
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        text.push_str(block.get("text").and_then(Value::as_str).unwrap_or_default())
                    }
                    Some("thinking") => thinking.push_str(
                        block.get("thinking").and_then(Value::as_str).unwrap_or_default(),
                    ),
                    Some("tool_use") => tool_calls.push(ToolCall {
                        id: block
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        name: block
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        arguments: block.get("input").cloned().unwrap_or_else(|| json!({})),
                    }),
                    _ => {}
                }
            }
        }
        Ok(ModelReply {
            text,
            thinking,
            tool_calls,
            usage: data.get("usage").cloned(),
        })
    }
}
