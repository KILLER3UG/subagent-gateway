//! OpenAI Chat Completions wire format.
use async_trait::async_trait;
use serde_json::{json, Value};

use crate::messages::{Message, ModelReply, ToolCall, ToolSpec};
use crate::providers::Provider;

use super::{api_key, parse_arguments, post_json, truncate, ProtocolAdapter, ProviderError};

pub struct OpenAiChat;

fn to_wire(message: &Message) -> Value {
    match message {
        Message::System { content } => json!({ "role": "system", "content": content }),
        Message::User { content } => json!({ "role": "user", "content": content }),
        Message::Assistant {
            content,
            tool_calls,
        } => {
            let content = if content.is_empty() {
                Value::Null
            } else {
                Value::String(content.clone())
            };
            let mut item = json!({ "role": "assistant", "content": content });
            if !tool_calls.is_empty() {
                item["tool_calls"] = Value::Array(
                    tool_calls
                        .iter()
                        .map(|call| {
                            json!({
                                "id": call.id,
                                "type": "function",
                                "function": {
                                    "name": call.name,
                                    "arguments": call.arguments.to_string(),
                                }
                            })
                        })
                        .collect(),
                );
            }
            item
        }
        Message::Tool {
            tool_call_id,
            content,
            ..
        } => json!({ "role": "tool", "tool_call_id": tool_call_id, "content": content }),
    }
}

#[async_trait]
impl ProtocolAdapter for OpenAiChat {
    fn name(&self) -> &'static str {
        "openai_chat"
    }

    async fn complete(
        &self,
        provider: &Provider,
        model: &str,
        messages: &[Message],
        tools: &[ToolSpec],
        _workspace: &std::path::Path,
    ) -> Result<ModelReply, ProviderError> {
        let url = format!("{}/chat/completions", provider.base_url.trim_end_matches('/'));
        let mut body = json!({
            "model": model,
            "messages": messages.iter().map(to_wire).collect::<Vec<_>>(),
        });
        if !tools.is_empty() {
            body["tools"] = Value::Array(
                tools
                    .iter()
                    .map(|tool| {
                        json!({
                            "type": "function",
                            "function": {
                                "name": tool.name,
                                "description": tool.description,
                                "parameters": tool.parameters,
                            }
                        })
                    })
                    .collect(),
            );
        }
        let mut headers = Vec::new();
        if let Some(key) = api_key(provider)? {
            headers.push(("Authorization", format!("Bearer {key}")));
        }
        let data = post_json(&url, &headers, &body, provider.timeout()).await?;

        let message = data
            .get("choices")
            .and_then(|choices| choices.get(0))
            .and_then(|choice| choice.get("message"))
            .ok_or_else(|| {
                ProviderError::new(format!(
                    "unexpected Chat Completions response: {}",
                    truncate(&data.to_string(), 500)
                ))
            })?;

        let text = message
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let mut tool_calls = Vec::new();
        if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let function = call.get("function").cloned().unwrap_or(Value::Null);
                tool_calls.push(ToolCall {
                    id: call
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    name: function
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    arguments: parse_arguments(function.get("arguments")),
                });
            }
        }
        Ok(ModelReply {
            text,
            tool_calls,
            usage: data.get("usage").cloned(),
        })
    }
}
