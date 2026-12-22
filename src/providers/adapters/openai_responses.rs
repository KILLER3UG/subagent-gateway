//! OpenAI Responses API wire format.
use async_trait::async_trait;
use serde_json::{json, Value};

use crate::messages::{Message, ModelReply, ToolCall, ToolSpec};
use crate::providers::Provider;

use super::{api_key, parse_arguments, post_json, truncate, ProtocolAdapter, ProviderError};

pub struct OpenAiResponses;

fn to_input(messages: &[Message]) -> (Option<String>, Vec<Value>) {
    let mut instructions = Vec::new();
    let mut items = Vec::new();
    for message in messages {
        match message {
            Message::System { content } => instructions.push(content.clone()),
            Message::User { content, .. } => items.push(json!({ "role": "user", "content": content })),
            Message::Assistant {
                content,
                tool_calls,
                ..
            } => {
                if !content.is_empty() {
                    items.push(json!({ "role": "assistant", "content": content }));
                }
                for call in tool_calls {
                    items.push(json!({
                        "type": "function_call",
                        "call_id": call.id,
                        "name": call.name,
                        "arguments": call.arguments.to_string(),
                    }));
                }
            }
            Message::Tool {
                tool_call_id,
                content,
                ..
            } => items.push(json!({
                "type": "function_call_output",
                "call_id": tool_call_id,
                "output": content,
            })),
        }
    }
    let instructions = if instructions.is_empty() {
        None
    } else {
        Some(instructions.join("\n\n"))
    };
    (instructions, items)
}

#[async_trait]
impl ProtocolAdapter for OpenAiResponses {
    fn name(&self) -> &'static str {
        "openai_responses"
    }

    async fn complete(
        &self,
        provider: &Provider,
        model: &str,
        messages: &[Message],
        tools: &[ToolSpec],
        _workspace: &std::path::Path,
    ) -> Result<ModelReply, ProviderError> {
        let url = format!("{}/responses", provider.base_url.trim_end_matches('/'));
        let (instructions, input) = to_input(messages);
        let mut body = json!({ "model": model, "input": input });
        if let Some(instructions) = instructions {
            body["instructions"] = Value::String(instructions);
        }
        if !tools.is_empty() {
            body["tools"] = Value::Array(
                tools
                    .iter()
                    .map(|tool| {
                        json!({
                            "type": "function",
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.parameters,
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
        if data.get("status").and_then(Value::as_str) == Some("failed")
            || data.get("error").is_some_and(|err| !err.is_null())
        {
            return Err(ProviderError::new(format!(
                "Responses API returned an error: {}",
                truncate(&data.to_string(), 500)
            )));
        }
        let Some(output) = data.get("output").and_then(Value::as_array) else {
            return Err(ProviderError::new(format!(
                "unexpected Responses API payload (missing output): {}",
                truncate(&data.to_string(), 500)
            )));
        };

        let mut text = String::new();
        let mut thinking: Vec<&str> = Vec::new();
        let mut tool_calls = Vec::new();
        for item in output {
                match item.get("type").and_then(Value::as_str) {
                    Some("message") => {
                        if let Some(parts) = item.get("content").and_then(Value::as_array) {
                            for part in parts {
                                if matches!(
                                    part.get("type").and_then(Value::as_str),
                                    Some("output_text") | Some("text")
                                ) {
                                    text.push_str(
                                        part.get("text").and_then(Value::as_str).unwrap_or_default(),
                                    );
                                }
                            }
                        }
                    }
                    Some("reasoning") => {
                        for key in ["summary", "content"] {
                            let parts = item.get(key).and_then(Value::as_array);
                            thinking.extend(
                                parts
                                    .into_iter()
                                    .flatten()
                                    .filter_map(|part| part.get("text").and_then(Value::as_str)),
                            );
                        }
                    }
                    Some("function_call") => tool_calls.push(ToolCall {
                        id: item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        name: item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        arguments: parse_arguments(item.get("arguments")),
                    }),
                    _ => {}
                }
            }
        Ok(ModelReply {
            text,
            thinking: thinking.join("\n\n"),
            tool_calls,
            usage: data.get("usage").cloned(),
        })
    }
}
