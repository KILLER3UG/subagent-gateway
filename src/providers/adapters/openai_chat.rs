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
        Message::User { content, .. } => json!({ "role": "user", "content": content }),
        Message::Assistant {
            content,
            tool_calls,
            ..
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

/// A new goal can follow the task directly. Some chat templates refuse two user
/// messages in a row, so those go out as one.
fn conversation(messages: &[Message]) -> Vec<Value> {
    let mut wire: Vec<Value> = Vec::new();
    for message in messages {
        match (message, wire.last_mut()) {
            (Message::User { content, .. }, Some(last)) if last["role"] == "user" => {
                let before = last["content"].as_str().unwrap_or_default();
                last["content"] = json!(format!("{before}\n\n{content}"));
            }
            _ => wire.push(to_wire(message)),
        }
    }
    wire
}

/// Local servers often leave the reasoning in the answer, as a leading
/// `<think>` block. Returns (reasoning, answer).
fn split_think(text: &str) -> (String, String) {
    let trimmed = text.trim_start();
    let found = match trimmed.strip_prefix("<think>") {
        Some(rest) => rest.split_once("</think>"),
        // Some chat templates put the opening tag in the prompt, so only the
        // closing one comes back, on a line of its own.
        None => trimmed
            .split_once("\n</think>")
            .filter(|(_, answer)| answer.is_empty() || answer.starts_with(['\n', '\r'])),
    };
    found
        .map(|(thinking, answer)| (thinking.trim().to_string(), answer.trim_start().to_string()))
        .unwrap_or_else(|| (String::new(), text.to_string()))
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
            "messages": conversation(messages),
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
        // DeepSeek, Qwen and vLLM say `reasoning_content`; OpenRouter and Ollama `reasoning`.
        let reasoning = ["reasoning_content", "reasoning"]
            .iter()
            .find_map(|key| message.get(key).and_then(Value::as_str))
            .unwrap_or_default();
        let (inline, text) = split_think(&text);
        let thinking = if reasoning.is_empty() { inline } else { reasoning.to_string() };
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
            thinking,
            tool_calls,
            usage: data.get("usage").cloned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasoning_in_the_answer_is_split_off_with_or_without_its_opening_tag() {
        let split = |text| split_think(text);
        let parts = ("why".to_string(), "42".to_string());
        assert_eq!(split("<think>\nwhy\n</think>\n\n42"), parts);
        assert_eq!(split("why\n</think>\n\n42"), parts);
        for whole in ["42", "Close it with `</think>` first.", "<think> never closed"] {
            assert_eq!(split(whole), (String::new(), whole.to_string()));
        }
    }

    #[test]
    fn a_new_goal_right_after_the_task_goes_out_as_one_message() {
        let user = |text: &str| Message::User { content: text.into(), from: None };
        assert_eq!(
            conversation(&[user("task"), user("new goal")]),
            [json!({ "role": "user", "content": "task\n\nnew goal" })]
        );
    }
}
