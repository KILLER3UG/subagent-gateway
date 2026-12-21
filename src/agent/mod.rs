//! The subagent loop: model turn -> tool calls -> tool results -> repeat.
pub mod tools;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::Value;

use crate::messages::{Message, ToolSpec};
use crate::providers::adapters::adapter_for;
use crate::providers::Provider;

use tools::ToolBox;

/// How to handle transient provider failures.
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    /// Extra attempts after the first.
    pub retries: u32,
    /// Wait before the first retry; doubles each time, capped at `MAX_BACKOFF`.
    pub backoff: Duration,
}

const MAX_BACKOFF: Duration = Duration::from_secs(60);

impl RetryPolicy {
    pub fn none() -> Self {
        Self {
            retries: 0,
            backoff: Duration::ZERO,
        }
    }

    /// Wait before retry number `attempt` (1-based), unless the provider named one.
    pub fn delay(&self, attempt: u32, asked: Option<Duration>) -> Duration {
        asked
            .unwrap_or_else(|| self.backoff.saturating_mul(1 << (attempt - 1).min(16)))
            .min(MAX_BACKOFF)
    }
}

/// Sleep until `cancel` flips true.
async fn wait_cancel(cancel: &AtomicBool) {
    loop {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Sleep for `delay`, waking early on cancel. Returns false when cancelled.
async fn pause(delay: Duration, cancel: &AtomicBool) -> bool {
    let step = Duration::from_millis(100);
    let mut left = delay;
    while !left.is_zero() {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let nap = left.min(step);
        tokio::time::sleep(nap).await;
        left -= nap;
    }
    !cancel.load(Ordering::Relaxed)
}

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
    retry: &RetryPolicy,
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

        let mut attempt = 0;
        let reply = loop {
            let outcome = tokio::select! {
                res = adapter.complete(provider, model, &messages, &specs, workspace) => Some(res),
                _ = wait_cancel(cancel) => None,
            };
            let Some(outcome) = outcome else {
                return RunResult {
                    output: last_text,
                    error: Some("cancelled".into()),
                    usage,
                    turns: turn,
                };
            };
            let error = match outcome {
                Ok(reply) => break reply,
                Err(error) => error,
            };
            if !error.retryable || attempt >= retry.retries {
                let mut message = error.to_string();
                if attempt > 0 {
                    message.push_str(&format!(" (gave up after {} attempts)", attempt + 1));
                }
                return RunResult {
                    output: last_text,
                    error: Some(message),
                    usage,
                    turns: turn,
                };
            }
            attempt += 1;
            let delay = retry.delay(attempt, error.retry_after);
            emit(
                "retry",
                serde_json::json!({
                    "turn": turn,
                    "attempt": attempt,
                    "of": retry.retries,
                    "delay_s": delay.as_secs_f64(),
                    "error": error.to_string(),
                }),
            );
            if !pause(delay, cancel).await {
                return RunResult {
                    output: last_text,
                    error: Some("cancelled".into()),
                    usage,
                    turns: turn,
                };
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

        let total_calls = reply.tool_calls.len();
        for (idx, call) in reply.tool_calls.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                // Close out any remaining tool calls so the persisted transcript
                // stays valid if the session is continued later.
                for remaining in &reply.tool_calls[idx..total_calls] {
                    let message = Message::Tool {
                        tool_call_id: remaining.id.clone(),
                        name: remaining.name.clone(),
                        content: "error: cancelled".to_string(),
                    };
                    messages.push(message.clone());
                    persist(&message);
                }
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
                tool_call_id: call.id.clone(),
                name: call.name.clone(),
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
