//! The subagent loop: model turn -> tool calls -> tool results -> repeat.
pub mod tools;

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use crate::messages::{Message, ToolSpec};
use crate::providers::adapters::adapter_for;
use crate::providers::Provider;

use tools::ToolBox;

pub struct RunResult {
    pub output: String,
    pub error: Option<String>,
    pub usage: Option<Value>,
    pub turns: u32,
}

#[allow(clippy::too_many_arguments)]
pub async fn run_subagent<F, G>(
    provider: &Provider,
    model: &str,
    mut messages: Vec<Message>,
    tools: &ToolBox,
    workspace: &std::path::Path,
    max_turns: u32,
    cancel: &AtomicBool,
    mut emit: F,
    mut persist: G,
) -> RunResult
where
    F: FnMut(&str, Value),
    G: FnMut(&Message),
{
    let mut protocol = provider.effective_protocol();
    if protocol == "auto" {
        protocol = "openai_chat".to_string();
    }
    let adapter = adapter_for(&protocol);
    let specs: Vec<ToolSpec> = tools.values().map(|tool| tool.spec()).collect();

    let mut usage = None;
    let mut last_text = String::new();

    for turn in 1..=max_turns {
        if cancel.load(Ordering::Relaxed) {
            return RunResult {
                output: last_text,
                error: Some("cancelled".into()),
                usage,
                turns: turn - 1,
            };
        }

        emit(
            "turn",
            serde_json::json!({ "turn": turn, "protocol": adapter.name() }),
        );

        let reply = match adapter.complete(provider, model, &messages, &specs, workspace).await {
            Ok(reply) => reply,
            Err(error) => {
                return RunResult {
                    output: last_text,
                    error: Some(error.to_string()),
                    usage,
                    turns: turn,
                }
            }
        };

        if reply.usage.is_some() {
            usage = reply.usage;
        }
        if !reply.text.is_empty() {
            last_text = reply.text.clone();
            emit("text", serde_json::json!({ "text": &reply.text }));
        }
        if reply.tool_calls.is_empty() {
            // Persist the final answer too: a continued session replays it.
            persist(&Message::Assistant {
                content: reply.text.clone(),
                tool_calls: Vec::new(),
            });
            return RunResult {
                output: reply.text,
                error: None,
                usage,
                turns: turn,
            };
        }

        let assistant = Message::Assistant {
            content: reply.text.clone(),
            tool_calls: reply.tool_calls.clone(),
        };
        messages.push(assistant.clone());
        persist(&assistant);

        for call in reply.tool_calls {
            if cancel.load(Ordering::Relaxed) {
                return RunResult {
                    output: last_text,
                    error: Some("cancelled".into()),
                    usage,
                    turns: turn,
                };
            }
            emit(
                "tool_call",
                serde_json::json!({ "id": call.id, "name": call.name, "arguments": call.arguments }),
            );
            let result = tools::execute(tools, &call.name, call.arguments.clone()).await;
            emit(
                "tool_result",
                serde_json::json!({
                    "id": call.id,
                    "name": call.name,
                    "output": crate::providers::adapters::truncate(&result, 4000),
                }),
            );
            let message = Message::Tool {
                tool_call_id: call.id,
                name: call.name,
                content: result,
            };
            messages.push(message.clone());
            persist(&message);
        }
    }

    RunResult {
        output: if last_text.is_empty() {
            "[max turns reached]".into()
        } else {
            last_text
        },
        error: None,
        usage,
        turns: max_turns,
    }
}
