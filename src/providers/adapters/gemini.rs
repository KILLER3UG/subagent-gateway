//! Google Gemini generateContent wire format.
use async_trait::async_trait;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::messages::{Message, ModelReply, ToolCall, ToolSpec};
use crate::providers::Provider;

use super::{api_key, post_json, truncate, ProtocolAdapter, ProviderError};

pub struct Gemini;

fn push_part(contents: &mut Vec<Value>, role: &str, part: Value) {
    if let Some(last) = contents.last_mut() {
        if last.get("role").and_then(Value::as_str) == Some(role) {
            if let Some(parts) = last.get_mut("parts").and_then(Value::as_array_mut) {
                parts.push(part);
                return;
            }
        }
    }
    contents.push(json!({ "role": role, "parts": [part] }));
}

fn to_wire(messages: &[Message]) -> (Option<String>, Vec<Value>) {
    let mut system = Vec::new();
    let mut contents = Vec::new();
    for message in messages {
        match message {
            Message::System { content } => system.push(content.clone()),
            Message::User { content, .. } => push_part(&mut contents, "user", json!({ "text": content })),
            Message::Assistant {
                content,
                tool_calls,
                ..
            } => {
                if !content.is_empty() {
                    push_part(&mut contents, "model", json!({ "text": content }));
                }
                for call in tool_calls {
                    push_part(
                        &mut contents,
                        "model",
                        json!({ "functionCall": { "name": call.name, "args": call.arguments } }),
                    );
                }
            }
            Message::Tool { name, content, .. } => push_part(
                &mut contents,
                "user",
                json!({ "functionResponse": { "name": name, "response": { "result": content } } }),
            ),
        }
    }
    let system = if system.is_empty() {
        None
    } else {
        Some(system.join("\n\n"))
    };
    (system, contents)
}

#[async_trait]
impl ProtocolAdapter for Gemini {
    fn name(&self) -> &'static str {
        "gemini"
    }

    async fn complete(
        &self,
        provider: &Provider,
        model: &str,
        messages: &[Message],
        tools: &[ToolSpec],
        _workspace: &std::path::Path,
    ) -> Result<ModelReply, ProviderError> {
        let model = model.trim_start_matches("models/");
        let url = format!(
            "{}/models/{}:generateContent",
            provider.base_url.trim_end_matches('/'),
            model
        );
        let (system, contents) = to_wire(messages);
        let mut body = json!({ "contents": contents });
        if let Some(system) = system {
            body["systemInstruction"] = json!({ "parts": [{ "text": system }] });
        }
        if !tools.is_empty() {
            body["tools"] = json!([{
                "functionDeclarations": tools
                    .iter()
                    .map(|tool| json!({
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
                    }))
                    .collect::<Vec<_>>()
            }]);
        }
        let mut headers = Vec::new();
        if let Some(key) = api_key(provider)? {
            headers.push(("x-goog-api-key", key));
        }
        let data = post_json(&url, &headers, &body, provider.timeout()).await?;

        let mut text = String::new();
        let mut thinking = String::new();
        let mut tool_calls: Vec<ToolCall> = Vec::new();
        let Some(candidates) = data.get("candidates").and_then(Value::as_array) else {
            let reason = data
                .get("promptFeedback")
                .and_then(|fb| fb.get("blockReason"))
                .and_then(Value::as_str);
            return Err(ProviderError::new(match reason {
                Some(reason) => format!("Gemini blocked the prompt ({reason})"),
                None => format!(
                    "unexpected Gemini response (no candidates): {}",
                    truncate(&data.to_string(), 500)
                ),
            }));
        };
        if candidates.is_empty() {
            return Err(ProviderError::new(format!(
                "Gemini returned zero candidates: {}",
                truncate(&data.to_string(), 500)
            )));
        }
        if let Some(parts) = candidates
            .first()
            .and_then(|candidate| candidate.get("content"))
            .and_then(|content| content.get("parts"))
            .and_then(Value::as_array)
        {
            for part in parts {
                if let Some(chunk) = part.get("text").and_then(Value::as_str) {
                    // Thought parts are not part of the answer.
                    if part.get("thought").and_then(Value::as_bool) == Some(true) {
                        thinking.push_str(chunk);
                    } else {
                        text.push_str(chunk);
                    }
                }
                if let Some(call) = part.get("functionCall") {
                    // Gemini function calls carry no id; synthesize a unique one across turns & restarts.
                    let id = format!("call_{}", &Uuid::new_v4().simple().to_string()[..12]);
                    tool_calls.push(ToolCall {
                        id,
                        name: call
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        arguments: call.get("args").cloned().unwrap_or_else(|| json!({})),
                    });
                }
            }
        }
        Ok(ModelReply {
            text,
            thinking,
            tool_calls,
            usage: data.get("usageMetadata").cloned(),
        })
    }
}
