//! End-to-end tests: the gateway job engine against a fake provider that
//! speaks all four wire protocols.
use std::time::{Duration, Instant};

use std::collections::HashMap;
use std::sync::Mutex;

use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use tempfile::TempDir;

use subagent_gateway::agent::tools::{build_tools, execute, select_tools, ToolContext, WriteLog};
use subagent_gateway::config::Settings;
use subagent_gateway::dto::JobRequest;
use subagent_gateway::providers::detect::detect_protocol;
use subagent_gateway::providers::Provider;
use subagent_gateway::secrets::{self, SecretBackend};
use subagent_gateway::state::AppState;
use subagent_gateway::store::JobRow;

// ---------------------------------------------------------------------------
// Fake provider
// ---------------------------------------------------------------------------

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        text.chars().take(max).collect::<String>() + "..."
    }
}

/// Calls per key, for models that behave differently on each attempt.
fn bump(key: &str) -> usize {
    static CALLS: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);
    let mut calls = CALLS.lock().unwrap();
    let count = calls.get_or_insert_with(HashMap::new).entry(key.to_string()).or_default();
    *count += 1;
    *count
}

fn answer(text: &str) -> Response {
    Json(json!({
        "choices": [{ "index": 0, "message": { "role": "assistant", "content": text }, "finish_reason": "stop" }]
    }))
    .into_response()
}

fn tool_calls(calls: Vec<(&str, Value)>) -> Response {
    let calls: Vec<Value> = calls
        .into_iter()
        .enumerate()
        .map(|(index, (name, arguments))| {
            json!({ "id": format!("c{index}"), "type": "function",
                    "function": { "name": name, "arguments": arguments.to_string() } })
        })
        .collect();
    Json(json!({
        "choices": [{ "index": 0, "finish_reason": "tool_calls",
                      "message": { "role": "assistant", "content": null, "tool_calls": calls } }]
    }))
    .into_response()
}

async fn chat_handler(headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let model = body["model"].as_str().unwrap_or("").to_string();
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let first_user = messages
        .iter()
        .find(|message| message["role"] == "user")
        .and_then(|message| message["content"].as_str())
        .unwrap_or("")
        .to_string();
    let tool_outputs: Vec<String> = messages
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["content"].as_str().unwrap_or("").to_string())
        .collect();
    let last_user = messages
        .iter()
        .rfind(|message| message["role"] == "user")
        .and_then(|message| message["content"].as_str())
        .unwrap_or("");
    match model.as_str() {
        // Busy with the first goal (a slow reply, or a long command) until told otherwise.
        "steerable" => {
            if last_user.contains("new goal") {
                return answer(&format!("did the {}", &last_user[last_user.find("new goal").unwrap()..]));
            }
            if first_user == "run a long command" {
                let wait = if cfg!(windows) { "ping -n 20 127.0.0.1" } else { "sleep 20" };
                return tool_calls(vec![
                    ("run_command", json!({ "command": wait })),
                    ("write_file", json!({ "path": "old-goal.txt", "content": "x" })),
                ]);
            }
            tokio::time::sleep(Duration::from_secs(20)).await;
            return answer("did the old goal");
        }
        "thinker" => {
            return Json(json!({ "choices": [{ "message": {
                "role": "assistant", "content": "42", "reasoning_content": "six times seven"
            } }] }))
            .into_response();
        }
        "inline-thinker" => return answer("<think>\nsix times seven\n</think>\n\n42"),
        // Answers after 3s: longer than the timeout the tests set.
        "slow" => {
            bump(&format!("slow:{first_user}"));
            tokio::time::sleep(Duration::from_secs(3)).await;
            return answer("too late");
        }
        // Fails twice per task with a transient error, then answers.
        "flaky" => {
            if bump(&format!("flaky:{first_user}")) <= 2 {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    [("retry-after", "0")],
                    "overloaded",
                )
                    .into_response();
            }
            return answer("finally");
        }
        "bad-request" => {
            bump(&format!("bad:{first_user}"));
            return (StatusCode::BAD_REQUEST, "no such parameter").into_response();
        }
        "whoami" => {
            let auth = headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("none");
            return answer(auth);
        }
        // Writes its file and a scratch note, then takes a while to answer:
        // long enough for the test to edit the workspace meanwhile.
        "slow-writer" => {
            if tool_outputs.is_empty() {
                return tool_calls(vec![
                    ("write_file", json!({ "path": "mine.txt", "content": "by the subagent" })),
                    ("write_file", json!({ "path": ".scratch_edit_note.txt", "content": "todo" })),
                ]);
            }
            tokio::time::sleep(Duration::from_millis(1500)).await;
            return answer("wrote mine.txt");
        }
        // Writes shared.txt, then holds on to it for a while.
        "holder" => {
            if tool_outputs.is_empty() {
                return tool_calls(vec![("write_file", json!({ "path": "shared.txt", "content": "A" }))]);
            }
            tokio::time::sleep(Duration::from_millis(2500)).await;
            return answer("held");
        }
        // Tries to edit shared.txt and reports what the tool said.
        "taker" => {
            if tool_outputs.is_empty() {
                return tool_calls(vec![("write_file", json!({ "path": "shared.txt", "content": "B" }))]);
            }
            return answer(&format!("tool said: {}", tool_outputs[0]));
        }
        _ => {}
    }
    if model == "boom" {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": { "message": "boom" } })),
        )
            .into_response();
    }
    if model == "worker" {
        // Works whenever spoken to by the user; answers once its tools have run.
        if messages.last().is_some_and(|last| last["role"] == "tool") {
            return Json(json!({
                "choices": [{ "index": 0, "message": { "role": "assistant", "content": "All done, tests pass!" }, "finish_reason": "stop" }]
            }))
            .into_response();
        }
        let call = |id: &str, name: &str, arguments: Value| {
            json!({ "id": id, "type": "function",
                    "function": { "name": name, "arguments": arguments.to_string() } })
        };
        return Json(json!({
            "choices": [{ "index": 0, "finish_reason": "tool_calls", "message": {
                "role": "assistant", "content": null, "tool_calls": [
                    call("c1", "write_file", json!({ "path": "new.txt", "content": "new" })),
                    call("c2", "write_file", json!({ "path": "old.txt", "content": "changed" })),
                    call("c3", "run_command", json!({ "command": "echo broken && exit 3" })),
                ]
            }}]
        }))
        .into_response();
    }
    if model == "tool-user" {
        let tool_messages: Vec<Value> = messages
            .iter()
            .filter(|message| message["role"] == "tool")
            .cloned()
            .collect();
        if let Some(last) = tool_messages.last() {
            return Json(json!({
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": format!("tool said: {}", last["content"].as_str().unwrap_or("")) },
                    "finish_reason": "stop"
                }],
                "usage": { "total_tokens": 5 }
            }))
            .into_response();
        }
        return Json(json!({
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": { "name": "read_file", "arguments": "{\"path\":\"notes.txt\"}" }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": { "total_tokens": 5 }
        }))
        .into_response();
    }
    let last = messages
        .last()
        .map(|message| message["content"].as_str().unwrap_or("").to_string())
        .unwrap_or_default();
    Json(json!({
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": format!("model={model} turns={} last={}", messages.len(), truncate(&last, 80)) },
            "finish_reason": "stop"
        }],
        "usage": { "total_tokens": 7 }
    }))
    .into_response()
}

async fn responses_handler(Json(body): Json<Value>) -> Response {
    let model = body["model"].as_str().unwrap_or("").to_string();
    let input = body["input"].as_array().cloned().unwrap_or_default();
    if model == "thinker" {
        return Json(json!({ "output": [
            { "type": "reasoning", "summary": [{ "type": "summary_text", "text": "six times seven" }] },
            { "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "42" }] }
        ] }))
        .into_response();
    }
    if model == "boom" {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": { "message": "boom" } })),
        )
            .into_response();
    }
    if model == "tool-user" {
        let outputs: Vec<Value> = input
            .iter()
            .filter(|item| item["type"] == "function_call_output")
            .cloned()
            .collect();
        if let Some(last) = outputs.last() {
            return Json(json!({
                "output": [{
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": format!("tool said: {}", last["output"].as_str().unwrap_or("")) }]
                }],
                "usage": { "total_tokens": 5 }
            }))
            .into_response();
        }
        return Json(json!({
            "output": [{
                "type": "function_call",
                "call_id": "call_1",
                "name": "read_file",
                "arguments": "{\"path\":\"notes.txt\"}"
            }],
            "usage": { "total_tokens": 5 }
        }))
        .into_response();
    }
    let last = input
        .last()
        .map(|item| item["content"].as_str().unwrap_or("").to_string())
        .unwrap_or_default();
    Json(json!({
        "output": [{
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "output_text", "text": format!("model={model} turns={} last={}", input.len(), truncate(&last, 80)) }]
        }],
        "usage": { "total_tokens": 7 }
    }))
    .into_response()
}

async fn anthropic_handler(Json(body): Json<Value>) -> Response {
    let model = body["model"].as_str().unwrap_or("").to_string();
    if model == "thinker" {
        return Json(json!({ "content": [
            { "type": "thinking", "thinking": "six times seven", "signature": "x" }, { "type": "text", "text": "42" }
        ] }))
        .into_response();
    }
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    if model == "boom" {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": { "message": "boom" } })),
        )
            .into_response();
    }
    if model == "tool-user" {
        let mut tool_result: Option<String> = None;
        for message in &messages {
            if let Some(blocks) = message["content"].as_array() {
                for block in blocks {
                    if block["type"] == "tool_result" {
                        tool_result = Some(block["content"].as_str().unwrap_or("").to_string());
                    }
                }
            }
        }
        if let Some(result) = tool_result {
            return Json(json!({
                "content": [{ "type": "text", "text": format!("tool said: {result}") }],
                "usage": { "input_tokens": 3, "output_tokens": 3 }
            }))
            .into_response();
        }
        return Json(json!({
            "content": [{ "type": "tool_use", "id": "toolu_1", "name": "read_file", "input": { "path": "notes.txt" } }],
            "usage": { "input_tokens": 3, "output_tokens": 3 }
        }))
        .into_response();
    }
    Json(json!({
        "content": [{ "type": "text", "text": format!("model={model} turns={}", messages.len()) }],
        "usage": { "input_tokens": 3, "output_tokens": 3 }
    }))
    .into_response()
}

async fn gemini_models() -> Json<Value> {
    Json(json!({ "models": [{ "name": "models/gemini-pro" }] }))
}

async fn gemini_handler(Path(model_action): Path<String>, Json(body): Json<Value>) -> Response {
    let model = model_action.split(':').next().unwrap_or("").to_string();
    let contents = body["contents"].as_array().cloned().unwrap_or_default();
    if model == "thinker" {
        return Json(json!({ "candidates": [{ "content": { "role": "model", "parts": [
            { "text": "six times seven", "thought": true }, { "text": "42" }
        ] } }] }))
        .into_response();
    }
    if model == "boom" {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": { "message": "boom" } })),
        )
            .into_response();
    }
    if model == "tool-user" {
        let mut tool_result: Option<String> = None;
        for content in &contents {
            if let Some(parts) = content["parts"].as_array() {
                for part in parts {
                    if part["functionResponse"].is_object() {
                        tool_result = Some(
                            part["functionResponse"]["response"]["result"]
                                .as_str()
                                .unwrap_or("")
                                .to_string(),
                        );
                    }
                }
            }
        }
        if let Some(result) = tool_result {
            return Json(json!({
                "candidates": [{ "content": { "role": "model", "parts": [{ "text": format!("tool said: {result}") }] } }],
                "usageMetadata": { "totalTokenCount": 5 }
            }))
            .into_response();
        }
        return Json(json!({
            "candidates": [{ "content": { "role": "model", "parts": [{ "functionCall": { "name": "read_file", "args": { "path": "notes.txt" } } }] } }],
            "usageMetadata": { "totalTokenCount": 5 }
        }))
        .into_response();
    }
    let last = contents
        .last()
        .and_then(|content| content["parts"].as_array())
        .and_then(|parts| parts.last())
        .and_then(|part| part["text"].as_str())
        .unwrap_or("")
        .to_string();
    Json(json!({
        "candidates": [{ "content": { "role": "model", "parts": [{ "text": format!("model={model} turns={} last={}", contents.len(), truncate(&last, 80)) }] } }],
        "usageMetadata": { "totalTokenCount": 7 }
    }))
    .into_response()
}

fn make_fake_app(chat: bool, responses: bool, anthropic: bool, gemini: bool) -> Router {
    let mut app = Router::new().route(
        "/v1/models",
        get(|| async {
            Json(json!({
                "object": "list",
                "data": [{ "id": "model-a" }, { "id": "model-b" }, { "id": "tool-user" }, { "id": "boom" }]
            }))
        }),
    );
    if chat {
        app = app.route("/v1/chat/completions", post(chat_handler));
    }
    if responses {
        app = app.route("/v1/responses", post(responses_handler));
    }
    if anthropic {
        app = app.route("/v1/messages", post(anthropic_handler));
    }
    if gemini {
        app = app
            .route("/v1beta/models", get(gemini_models))
            .route("/v1beta/models/{model_action}", post(gemini_handler));
    }
    app
}

async fn start_fake(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

// ---------------------------------------------------------------------------
// Harness helpers
// ---------------------------------------------------------------------------

fn make_state(dir: &std::path::Path) -> AppState {
    let mut settings = Settings::from_env();
    settings.data_dir = dir.to_path_buf();
    settings.gateway_token = None;
    settings.max_parallel = 2;
    settings.allow_shell = false;
    settings.default_max_turns = 4;
    settings.retry_backoff_ms = 10;
    // Keys go to an in-process store, so tests never touch the real
    // Credential Manager; `secure_key_test` opts into it on Windows.
    settings.secret_store = SecretBackend::Memory;
    AppState::new(settings).unwrap()
}

fn make_state_with(dir: &std::path::Path, store: SecretBackend) -> AppState {
    let mut settings = Settings::from_env();
    settings.data_dir = dir.to_path_buf();
    settings.gateway_token = None;
    settings.retry_backoff_ms = 10;
    settings.secret_store = store;
    AppState::new(settings).unwrap()
}

fn add_provider(state: &AppState, name: &str, base_url: &str, protocol: &str, models: &[&str]) -> Provider {
    let provider = Provider {
        name: name.to_string(),
        base_url: base_url.to_string(),
        api_key: None,
        api_key_ref: None,
        api_key_env: None,
        protocol: protocol.to_string(),
        models: models.iter().map(|model| model.to_string()).collect(),
        default_model: models.first().map(|model| model.to_string()),
        timeout_s: Some(30.0),
        detected_protocol: None,
        command: None,
        max_tokens: None,
    };
    state.registry.upsert(provider).unwrap()
}

fn request(task: &str) -> JobRequest {
    JobRequest {
        task: task.to_string(),
        workspace: None,
        provider: None,
        model: None,
        system: None,
        context: None,
        tools: None,
        max_turns: Some(4),
        label: None,
        timeout_s: None,
        skills: Vec::new(),
    }
}

async fn wait_job(state: &AppState, id: &str) -> JobRow {
    let start = Instant::now();
    loop {
        let job = state.store.get_job(id).unwrap().unwrap();
        if matches!(job.status.as_str(), "done" | "failed" | "cancelled") {
            return job;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "job did not finish, status={}",
            job.status
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn run_task(state: &AppState, body: JobRequest) -> JobRow {
    let id = subagent_gateway::jobs::submit_job(state, body, "test")
        .await
        .unwrap();
    wait_job(state, &id).await
}

// ---------------------------------------------------------------------------
// Protocol detection
// ---------------------------------------------------------------------------

#[tokio::test]
async fn detects_chat_when_every_route_exists() {
    let url = start_fake(make_fake_app(true, true, true, true)).await;
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let provider = add_provider(&state, "fake", &format!("{url}/v1"), "auto", &["model-a"]);
    assert_eq!(detect_protocol(&provider).await.as_deref(), Some("openai_chat"));
}

#[tokio::test]
async fn detects_responses_when_chat_is_missing() {
    let url = start_fake(make_fake_app(false, true, false, false)).await;
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let provider = add_provider(&state, "fake", &format!("{url}/v1"), "auto", &["model-a"]);
    assert_eq!(
        detect_protocol(&provider).await.as_deref(),
        Some("openai_responses")
    );
}

#[tokio::test]
async fn detects_anthropic_when_only_messages_exist() {
    let url = start_fake(make_fake_app(false, false, true, false)).await;
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let provider = add_provider(&state, "fake", &format!("{url}/v1"), "auto", &["model-a"]);
    assert_eq!(detect_protocol(&provider).await.as_deref(), Some("anthropic"));
}

#[tokio::test]
async fn detects_gemini_from_its_models_listing() {
    let url = start_fake(make_fake_app(false, false, false, true)).await;
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let provider = add_provider(&state, "fake", &format!("{url}/v1beta"), "auto", &[]);
    assert_eq!(detect_protocol(&provider).await.as_deref(), Some("gemini"));
}

// ---------------------------------------------------------------------------
// Jobs across protocols
// ---------------------------------------------------------------------------

#[tokio::test]
async fn runs_a_chat_completions_job() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let url = start_fake(make_fake_app(true, true, true, true)).await;
    add_provider(&state, "fake", &format!("{url}/v1"), "openai_chat", &["model-a"]);

    let job = run_task(&state, request("hello")).await;
    assert_eq!(job.status, "done", "error: {:?}", job.error);
    assert!(job.output.unwrap().contains("model=model-a turns=1"));
}

#[tokio::test]
async fn runs_a_responses_job() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let url = start_fake(make_fake_app(true, true, true, true)).await;
    add_provider(&state, "fake", &format!("{url}/v1"), "openai_responses", &["model-a"]);

    let job = run_task(&state, request("hello")).await;
    assert_eq!(job.status, "done", "error: {:?}", job.error);
    assert!(job.output.unwrap().contains("turns=1"));
}

#[tokio::test]
async fn runs_an_anthropic_job() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let url = start_fake(make_fake_app(true, true, true, true)).await;
    add_provider(&state, "fake", &format!("{url}/v1"), "anthropic", &["model-a"]);

    let job = run_task(&state, request("hello")).await;
    assert_eq!(job.status, "done", "error: {:?}", job.error);
    assert!(job.output.unwrap().contains("turns=1"));
}

#[tokio::test]
async fn runs_a_gemini_job() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let url = start_fake(make_fake_app(true, true, true, true)).await;
    add_provider(&state, "fake", &format!("{url}/v1beta"), "gemini", &["gemini-pro"]);

    let job = run_task(&state, request("hello")).await;
    assert_eq!(job.status, "done", "error: {:?}", job.error);
    assert!(job.output.unwrap().contains("turns=1"));
}

// ---------------------------------------------------------------------------
// Tool loop, sessions, failures
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tool_loop_reads_a_file_from_the_workspace() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().join("repo");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("notes.txt"), "hello from file\n").unwrap();

    let state = make_state(&dir.path().join("data"));
    let url = start_fake(make_fake_app(true, true, true, true)).await;
    add_provider(&state, "fake", &format!("{url}/v1"), "openai_chat", &["tool-user"]);

    let job = run_task(
        &state,
        JobRequest {
            workspace: Some(workspace.to_string_lossy().to_string()),
            tools: Some(vec!["read_file".to_string()]),
            ..request("read the notes")
        },
    )
    .await;
    assert_eq!(job.status, "done", "error: {:?}", job.error);
    assert!(job.output.unwrap().contains("tool said: "));

    let events = state.store.events(&job.id, 0).unwrap();
    assert!(events.iter().any(|event| event.kind == "tool_call"));
    assert!(events.iter().any(|event| event.kind == "tool_result"));
}

#[tokio::test]
async fn a_session_can_be_continued_multi_turn() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let url = start_fake(make_fake_app(true, true, true, true)).await;
    add_provider(&state, "fake", &format!("{url}/v1"), "openai_chat", &["model-a"]);

    let first = run_task(&state, request("hi")).await;
    assert!(first.output.unwrap().contains("turns=1"));

    subagent_gateway::jobs::continue_job(&state, &first.id, "again", None)
        .await
        .unwrap();
    let second = wait_job(&state, &first.id).await;
    // user, assistant, user => 3 messages reach the provider
    assert!(second.output.unwrap().contains("turns=3"));
}

#[tokio::test]
async fn a_provider_error_fails_the_job() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let url = start_fake(make_fake_app(true, true, true, true)).await;
    add_provider(&state, "fake", &format!("{url}/v1"), "openai_chat", &["boom"]);

    let job = run_task(&state, request("hello")).await;
    assert_eq!(job.status, "failed");
    assert!(job.error.unwrap().contains("HTTP 500"));
}

// ---------------------------------------------------------------------------
// Tool sandbox and gating
// ---------------------------------------------------------------------------

#[tokio::test]
async fn file_tools_reject_paths_outside_the_workspace() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("secret.txt"), "outside").unwrap();
    let workspace = dir.path().join("repo");
    std::fs::create_dir_all(&workspace).unwrap();

    let tools = build_tools(&ToolContext {
        workspace: workspace.clone(),
        allow_shell: false,
        allow_private_fetch: false,
        shell_timeout_s: 5,
        secret_env_vars: Vec::new(),
        cancel: None,
        writes: WriteLog::default(),
    });
    let result = execute(&tools, "read_file", json!({ "path": "../secret.txt" })).await;
    assert!(result.starts_with("error:"), "got: {result}");

    let ok = execute(&tools, "write_file", json!({ "path": "sub/ok.txt", "content": "fine" })).await;
    assert!(!ok.starts_with("error:"), "got: {ok}");
    assert!(workspace.join("sub/ok.txt").exists());
}

#[tokio::test]
async fn shell_is_absent_unless_enabled() {
    let dir = TempDir::new().unwrap();
    let ctx = ToolContext {
        workspace: dir.path().to_path_buf(),
        allow_shell: false,
        allow_private_fetch: false,
        shell_timeout_s: 5,
        secret_env_vars: Vec::new(),
        cancel: None,
        writes: WriteLog::default(),
    };
    let tools = build_tools(&ctx);
    assert!(!tools.contains_key("run_command"));
    assert!(select_tools(Some(&["run_command".to_string()]), tools).is_err());

    let ctx = ToolContext {
        workspace: dir.path().to_path_buf(),
        allow_shell: true,
        allow_private_fetch: false,
        shell_timeout_s: 5,
        secret_env_vars: Vec::new(),
        cancel: None,
        writes: WriteLog::default(),
    };
    let tools = build_tools(&ctx);
    assert!(tools.contains_key("run_command"));
    let result = execute(&tools, "run_command", json!({ "command": "echo hi" })).await;
    assert!(result.contains("hi"), "got: {result}");
}

// ---------------------------------------------------------------------------
// CLI-agent providers (the subscription path)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn runs_a_cli_agent_provider() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let python = if cfg!(windows) { "python" } else { "python3" };
    let provider = Provider {
        name: "cli".into(),
        base_url: String::new(),
        api_key: None,
        api_key_ref: None,
        api_key_env: None,
        protocol: "cli".into(),
        models: Vec::new(),
        default_model: None,
        timeout_s: Some(30.0),
        detected_protocol: None,
        command: Some(vec![
            python.into(),
            "-c".into(),
            "import sys; print('cli saw: ' + sys.argv[1].splitlines()[-1])".into(),
        ]),
        max_tokens: None,
    };
    state.registry.upsert(provider).unwrap();

    let job = run_task(&state, request("hello from the main agent")).await;
    assert_eq!(job.status, "done", "error: {:?}", job.error);
    assert!(job
        .output
        .unwrap()
        .contains("cli saw: hello from the main agent"));
}

#[tokio::test]
async fn run_command_runs_inside_the_workspace() {
    let dir = TempDir::new().unwrap();
    // Jobs hand the tools a canonicalized path, which is `\\?\C:\...` on Windows.
    let tools = build_tools(&ToolContext {
        workspace: dir.path().canonicalize().unwrap(),
        allow_shell: true,
        allow_private_fetch: false,
        shell_timeout_s: 10,
        secret_env_vars: Vec::new(),
        cancel: None,
        writes: WriteLog::default(),
    });
    let result = execute(&tools, "run_command", json!({ "command": "echo hi> made-here.txt" })).await;
    assert!(dir.path().join("made-here.txt").exists(), "got: {result}");
    // Quotes reach the program intact (cmd.exe on Windows, sh elsewhere).
    let python = if cfg!(windows) { "python" } else { "python3" };
    let command = format!(r#"{python} -c "import sys; print('a b' + sys.argv[1])" "c d""#);
    let result = execute(&tools, "run_command", json!({ "command": command })).await;
    assert!(result.starts_with("exit_code=0") && result.contains("a bc d"), "got: {result}");
}

#[tokio::test]
async fn a_cli_agent_runs_inside_the_workspace() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().join("repo");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("marker.txt"), "x").unwrap();
    let state = make_state(&dir.path().join("data"));
    let python = if cfg!(windows) { "python" } else { "python3" };
    let mut provider = add_provider(&state, "cli", "", "cli", &[]);
    provider.command = Some(vec![
        python.into(),
        "-c".into(),
        "import os; print('marker' if os.path.exists('marker.txt') else os.getcwd())".into(),
    ]);
    state.registry.upsert(provider).unwrap();

    let job = run_task(
        &state,
        JobRequest {
            workspace: Some(workspace.to_string_lossy().to_string()),
            ..request("look around")
        },
    )
    .await;
    assert_eq!(job.output.as_deref(), Some("marker"), "error: {:?}", job.error);
}

// ---------------------------------------------------------------------------
// Review step
// ---------------------------------------------------------------------------

/// A workspace with existing files, and a subagent that edits it and runs a
/// failing command while claiming success.
async fn worker_setup(dir: &TempDir) -> (AppState, JobRequest) {
    let workspace = dir.path().join("repo");
    std::fs::create_dir_all(workspace.join("node_modules")).unwrap();
    std::fs::write(workspace.join("old.txt"), "original").unwrap();
    std::fs::write(workspace.join("untouched.txt"), "same").unwrap();

    let mut settings = Settings::from_env();
    settings.secret_store = SecretBackend::Memory;
    settings.data_dir = dir.path().join("data");
    settings.gateway_token = None;
    settings.allow_shell = true;
    settings.retry_backoff_ms = 10;
    let state = AppState::new(settings).unwrap();
    let url = start_fake(make_fake_app(true, false, false, false)).await;
    add_provider(&state, "fake", &format!("{url}/v1"), "openai_chat", &["worker"]);
    let body = JobRequest {
        workspace: Some(workspace.to_string_lossy().to_string()),
        ..request("do the work")
    };
    (state, body)
}

#[tokio::test]
async fn a_review_reports_what_the_subagent_really_did() {
    let dir = TempDir::new().unwrap();
    let (state, body) = worker_setup(&dir).await;
    let job = run_task(&state, body).await;
    assert_eq!(job.status, "done", "error: {:?}", job.error);
    assert_eq!(job.review.as_deref(), Some("pending"));

    let rounds = state.store.reviews(&job.id).unwrap();
    let report = &rounds[0].report;
    let files: Vec<(&str, Value)> = report
        .files
        .iter()
        .map(|file| (file.path.as_str(), serde_json::to_value(file.change).unwrap()))
        .collect();
    assert_eq!(files, [("new.txt", json!("created")), ("old.txt", json!("modified"))]);
    // The diffs show the lines themselves, not just which files changed.
    let created = report.files[0].diff.as_deref().unwrap();
    assert!(created.contains("+new"), "{created}");
    let modified = report.files[1].diff.as_deref().unwrap();
    assert!(modified.contains("-original") && modified.contains("+changed"), "{modified}");
    assert_eq!(report.skipped_dirs, ["node_modules"]);
    assert!(report.file_gaps.is_empty(), "{:?}", report.file_gaps);
    assert_eq!(report.commands.len(), 1);
    assert_eq!(report.commands[0].exit_code, Some(3));
    assert!(report.commands[0].output.contains("broken"));
    assert!(report.commands_visible && report.final_answer && !report.shared_workspace);
    assert_eq!(
        subagent_gateway::review::concerns(report, &[]),
        ["command still fails (exit 3): echo broken && exit 3"]
    );
}

#[tokio::test]
async fn a_review_notices_deleted_files_and_unfinished_runs() {
    let dir = TempDir::new().unwrap();
    let (state, mut body) = worker_setup(&dir).await;
    // The same worker, but out of turns before it can answer.
    body.max_turns = Some(1);
    let workspace = dir.path().join("repo");
    std::fs::write(workspace.join("new.txt"), "already here").unwrap();
    let job = run_task(&state, body).await;
    let report = &state.store.reviews(&job.id).unwrap()[0].report;
    assert!(!report.final_answer);

    let before = subagent_gateway::review::snapshot(&workspace, dir.path());
    std::fs::remove_file(workspace.join("old.txt")).unwrap();
    let after = subagent_gateway::review::snapshot(&workspace, dir.path());
    let report = subagent_gateway::review::build_report(subagent_gateway::review::RunEvidence {
        outcome: "done",
        before: &before,
        after: &after,
        messages: &[],
        commands_visible: true,
        shared_workspace: false,
        written: &Default::default(),
    });
    // No file tool and no command of the run did it: someone else did.
    assert!(report.files.is_empty());
    assert_eq!(
        serde_json::to_value(&report.outside_changes).unwrap(),
        json!([{ "path": "old.txt", "change": "deleted", "source": "outside",
                 "diff": "@@ -1 +0,0 @@\n-changed\n\\ No newline at end of file\n" }])
    );
}

#[test]
fn diffs_leave_out_secrets_binaries_and_huge_files() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let before = subagent_gateway::review::snapshot(root, &root.join("data"));
    std::fs::write(root.join(".env"), "API_KEY=hunter2").unwrap();
    std::fs::write(root.join(".env.example"), "API_KEY=").unwrap();
    std::fs::write(root.join("image.bin"), [0u8, 159, 146, 150]).unwrap();
    std::fs::write(root.join("huge.txt"), "x\n".repeat(200_000)).unwrap();
    let after = subagent_gateway::review::snapshot(root, &root.join("data"));
    let report = subagent_gateway::review::build_report(subagent_gateway::review::RunEvidence {
        outcome: "done",
        before: &before,
        after: &after,
        messages: &[],
        commands_visible: false,
        shared_workspace: false,
        written: &Default::default(),
    });
    let reasons: Vec<(&str, Option<&str>)> = report
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.no_diff.as_deref()))
        .collect();
    assert_eq!(
        reasons,
        [
            (".env", Some("may hold secrets")),
            (".env.example", None),
            ("huge.txt", Some("file too large")),
            ("image.bin", Some("not a text file")),
        ]
    );
    assert!(!serde_json::to_string(&report).unwrap().contains("hunter2"));
}

#[test]
fn only_a_commands_last_run_counts() {
    use subagent_gateway::review::{concerns, CommandRun, Report};
    let run = |command: &str, exit_code: Option<i32>| CommandRun {
        command: command.into(),
        cwd: None,
        exit_code,
        output: String::new(),
    };
    let report = |commands: Vec<CommandRun>| Report {
        outcome: "done".into(),
        files: Vec::new(),
        outside_changes: Vec::new(),
        file_gaps: Vec::new(),
        skipped_dirs: Vec::new(),
        commands,
        commands_visible: true,
        final_answer: true,
        shared_workspace: false,
    };
    let first = report(vec![
        run("cargo test", Some(101)),
        run("cargo test", Some(0)),  // fixed: not flagged
        run("cargo build", Some(0)),
        run("cargo build", Some(1)), // broken again: flagged
        run("sleep 999", None),      // timed out: flagged
        run("make lint", Some(2)),   // fixed in the next run
    ]);
    assert_eq!(
        concerns(&first, &[]),
        [
            "command still fails (exit 1): cargo build",
            "command still fails (no exit code): sleep 999",
            "command still fails (exit 2): make lint",
        ]
    );
    let second = report(vec![run("make lint", Some(0))]);
    assert_eq!(concerns(&first, &[&second]).len(), 2);
    assert!(concerns(&second, &[]).is_empty());
}

#[tokio::test]
async fn failed_jobs_are_reviewed_too() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let url = start_fake(make_fake_app(true, false, false, false)).await;
    add_provider(&state, "fake", &format!("{url}/v1"), "openai_chat", &["boom"]);
    let job = run_task(&state, request("hello")).await;
    assert_eq!(job.status, "failed");
    assert_eq!(job.review.as_deref(), Some("pending"));
    assert_eq!(state.store.reviews(&job.id).unwrap()[0].report.outcome, "failed");
}

#[tokio::test]
async fn a_review_is_decided_once_and_rejecting_needs_a_reason() {
    use subagent_gateway::jobs::{continue_job, review_job};
    let dir = TempDir::new().unwrap();
    let (state, body) = worker_setup(&dir).await;
    let job = run_task(&state, body).await;

    let key = state.store.review_key(&job.id).unwrap().unwrap();
    assert!(review_job(&state, &job.id, &key, false, None).is_err());
    assert!(review_job(&state, &job.id, &key, false, Some("  ")).is_err());
    review_job(&state, &job.id, &key, false, Some("the command failed")).unwrap();
    assert!(review_job(&state, &job.id, &key, true, None).is_err(), "already rejected");

    // Another attempt opens a fresh round, with evidence from that run only.
    continue_job(&state, &job.id, "fix it", None).await.unwrap();
    let job = wait_job(&state, &job.id).await;
    assert_eq!(job.review.as_deref(), Some("pending"));
    let rounds = state.store.reviews(&job.id).unwrap();
    assert_eq!(rounds.len(), 2);
    assert_eq!(rounds[0].state, "rejected");
    assert!(rounds[1].report.files.is_empty(), "nothing new was written");
    assert_eq!(rounds[1].report.commands.len(), 1);

    review_job(&state, &job.id, &key, true, None).unwrap();
    let job = state.store.get_job(&job.id).unwrap().unwrap();
    assert_eq!(job.review.as_deref(), Some("accepted"));
}

#[tokio::test]
async fn a_review_needs_the_key_its_creator_got() {
    use subagent_gateway::error::AppError;
    use subagent_gateway::jobs::review_job;
    let dir = TempDir::new().unwrap();
    let (state, body) = worker_setup(&dir).await;
    let job = run_task(&state, body).await;
    let other = run_task(&state, request("another job")).await;
    let other_key = state.store.review_key(&other.id).unwrap().unwrap();

    for key in ["", "guess", other_key.as_str()] {
        let result = review_job(&state, &job.id, key, true, None);
        assert!(matches!(result, Err(AppError::Forbidden(_))), "{key:?}");
    }
    let job = state.store.get_job(&job.id).unwrap().unwrap();
    assert_eq!(job.review.as_deref(), Some("pending"));
}

#[tokio::test]
async fn the_cli_shows_the_review_and_records_the_verdict() {
    let dir = TempDir::new().unwrap();
    let (state, body) = worker_setup(&dir).await;
    let url = start_fake(subagent_gateway::api::router(state.clone())).await;
    let subagent = |args: &[&str]| {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_subagent"));
        command
            .args(args)
            .env("SUBAGENT_URL", &url)
            .env_remove("SUBAGENT_TOKEN");
        async move {
            let out = command.output().await.unwrap();
            (
                out.status.success(),
                String::from_utf8_lossy(&out.stdout).trim().to_string(),
                String::from_utf8_lossy(&out.stderr).to_string(),
            )
        }
    };

    let workspace = body.workspace.unwrap();
    // A long task travels in a file; it stays out of the subagent's workspace.
    let task_file = dir.path().join("task.md");
    std::fs::write(&task_file, "do the work").unwrap();
    let task_file = task_file.to_string_lossy().to_string();
    let (ok, stdout, stderr) =
        subagent(&["run", "--workspace", &workspace, "--task-file", &task_file]).await;
    println!("{stderr}");
    assert!(ok, "{stderr}");
    // stdout is the answer alone; harnesses capture it.
    assert_eq!(stdout, "All done, tests pass!");
    assert!(stderr.contains("created   new.txt"), "{stderr}");
    assert!(stderr.contains("      +changed"), "{stderr}");
    assert!(stderr.contains("[exit 3] echo broken && exit 3"), "{stderr}");
    assert!(stderr.contains("! command still fails (exit 3)"), "{stderr}");
    assert!(stderr.contains("NOT ACCEPTED YET"), "{stderr}");

    let id = state.store.list_jobs(None, 1).unwrap()[0].id.clone();
    let key = state.store.review_key(&id).unwrap().unwrap();
    // Shown once, up front; the closing hint never repeats it.
    assert_eq!(stderr.matches(&key).count(), 1, "{stderr}");
    assert!(stderr.contains(&format!("review key {key}")), "{stderr}");
    assert!(stderr.contains(&format!("subagent accept {id} --key <REVIEW KEY>")), "{stderr}");

    // Nothing a subagent can read shows the key.
    for path in [format!("/jobs/{id}"), "/jobs".into(), format!("/jobs/{id}/review")] {
        let text = reqwest::get(format!("{url}{path}")).await.unwrap().text().await.unwrap();
        assert!(!text.contains(&key), "{path} leaks the key");
    }
    let (_, _, stderr) = subagent(&["review", &id]).await;
    assert!(!stderr.contains(&key) && stderr.contains("--key <REVIEW KEY>"), "{stderr}");
    let (ok, _, stderr) = subagent(&["accept", &id, "--key", "guess"]).await;
    assert!(!ok && stderr.contains("HTTP 403"), "{stderr}");

    let (ok, stdout, stderr) =
        subagent(&["reject", &id, "exit 3 is a failure", "--retry", "--key", &key]).await;
    assert!(ok, "{stderr}");
    assert_eq!(stdout, "All done, tests pass!");
    assert!(!stderr.contains(&key), "reject --retry printed the key: {stderr}");
    assert!(stderr.contains("reviewer note: exit 3 is a failure"), "{stderr}");
    assert!(stderr.contains("NOT ACCEPTED YET"), "{stderr}");

    // --detach starts the new attempt and returns; `wait` collects it.
    let (ok, stdout, stderr) = subagent(&[
        "reject", &id, "still exit 3", "--retry", "--detach", "--key", &key,
    ])
    .await;
    assert!(ok, "{stderr}");
    assert_eq!(stdout, id);
    assert!(!stderr.contains(&key), "{stderr}");
    let (ok, stdout, stderr) = subagent(&["wait", &id, "--timeout", "20"]).await;
    assert!(ok, "{stderr}");
    assert_eq!(stdout, "All done, tests pass!");
    assert!(stderr.contains("reviewer note: still exit 3"), "{stderr}");
    assert!(!stderr.contains(&key), "{stderr}");

    let (ok, _, stderr) = subagent(&["accept", &id, "--key", &key]).await;
    assert!(ok, "{stderr}");
    let (_, _, stderr) = subagent(&["review", &id]).await;
    assert!(stderr.contains("review: accepted"), "{stderr}");
    let (ok, _, stderr) = subagent(&["accept", &id, "--key", &key]).await;
    assert!(!ok && stderr.contains("already accepted"), "{stderr}");
}

#[tokio::test]
async fn a_cli_agents_commands_are_reported_as_unknown() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let python = if cfg!(windows) { "python" } else { "python3" };
    let mut provider = add_provider(&state, "cli", "", "cli", &[]);
    provider.command = Some(vec![
        python.into(),
        "-c".into(),
        "open('by-cli.txt', 'w').write('x')".into(),
    ]);
    state.registry.upsert(provider).unwrap();
    let job = run_task(&state, request("write a file")).await;
    let report = &state.store.reviews(&job.id).unwrap()[0].report;
    assert!(!report.commands_visible);
    assert_eq!(report.files.len(), 1, "{:?}", report.files);
}

// ---------------------------------------------------------------------------
// edit_file
// ---------------------------------------------------------------------------

async fn edit(dir: &TempDir, arguments: Value) -> String {
    let tools = build_tools(&ToolContext {
        workspace: dir.path().canonicalize().unwrap(),
        allow_shell: false,
        allow_private_fetch: false,
        shell_timeout_s: 5,
        secret_env_vars: Vec::new(),
        cancel: None,
        writes: WriteLog::default(),
    });
    execute(&tools, "edit_file", arguments).await
}

#[tokio::test]
async fn edit_file_replaces_exactly_one_match() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.rs");
    std::fs::write(&file, "fn a() {\n    1\n}\nfn b() {\n    1\n}\n").unwrap();

    // Ambiguous: two matches, nothing written.
    let result = edit(&dir, json!({ "path": "lib.rs", "old_string": "    1\n", "new_string": "    2\n" })).await;
    assert!(result.contains("occurs 2 times"), "{result}");
    // More context makes it unique.
    let result = edit(
        &dir,
        json!({ "path": "lib.rs", "old_string": "fn b() {\n    1", "new_string": "fn b() {\n    2" }),
    )
    .await;
    assert!(result.starts_with("edited lib.rs: 1 replacement"), "{result}");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "fn a() {\n    1\n}\nfn b() {\n    2\n}\n"
    );
    // Or replace_all says every match is meant.
    let result = edit(
        &dir,
        json!({ "path": "lib.rs", "old_string": "fn ", "new_string": "pub fn ", "replace_all": true }),
    )
    .await;
    assert!(result.contains("2 replacements"), "{result}");

    // A miss points at where the first line does appear.
    let result = edit(
        &dir,
        json!({ "path": "lib.rs", "old_string": "pub fn a() {\n    9", "new_string": "x" }),
    )
    .await;
    assert!(result.contains("not found") && result.contains("line 1"), "{result}");
    // Creating files is write_file's job; escaping the workspace is refused.
    let result = edit(&dir, json!({ "path": "new.rs", "old_string": "a", "new_string": "b" })).await;
    assert!(result.starts_with("error:"), "{result}");
    let result = edit(&dir, json!({ "path": "../x.rs", "old_string": "a", "new_string": "b" })).await;
    assert!(result.contains("escapes the workspace"), "{result}");
}

#[tokio::test]
async fn edit_file_applies_several_edits_all_or_nothing_and_keeps_crlf() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.py");
    std::fs::write(&file, "A = 1\r\nB = 2\r\nC = 3\r\n").unwrap();

    let result = edit(
        &dir,
        json!({ "path": "config.py", "edits": [
            { "old_string": "A = 1", "new_string": "A = 10" },
            { "old_string": "Z = 0", "new_string": "Z = 1" },
        ]}),
    )
    .await;
    assert!(result.contains("edit 2 of 2") && result.contains("no edits were applied"), "{result}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "A = 1\r\nB = 2\r\nC = 3\r\n");

    // Models send "\n"; the file's "\r\n" line endings survive the edit.
    let result = edit(
        &dir,
        json!({ "path": "config.py", "edits": [
            { "old_string": "A = 1\nB = 2", "new_string": "A = 10\nB = 20\nB2 = 21" },
            { "old_string": "C = 3", "new_string": "C = 30" },
        ]}),
    )
    .await;
    assert!(result.starts_with("edited"), "{result}");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "A = 10\r\nB = 20\r\nB2 = 21\r\nC = 30\r\n"
    );
}

// ---------------------------------------------------------------------------
// Provider timeouts, retries and keys
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_timeout_says_what_happened_and_how_to_raise_it() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let url = start_fake(make_fake_app(true, false, false, false)).await;
    add_provider(&state, "fake", &format!("{url}/v1"), "openai_chat", &["slow"]);

    // The job's own timeout overrides the provider's 30s.
    let task = "timeout-case";
    let job = run_task(&state, JobRequest { timeout_s: Some(1.0), ..request(task) }).await;
    assert_eq!(job.status, "failed");
    let error = job.error.unwrap();
    assert!(error.contains("within 1s (timed out)"), "{error}");
    assert!(error.contains("--timeout"), "{error}");
    assert!(!error.contains("error sending request"), "{error}");
    // A timeout is not retried: the same request would time out again.
    assert_eq!(bump(&format!("slow:{task}")), 2);
}

#[tokio::test]
async fn transient_provider_failures_are_retried_with_backoff() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let url = start_fake(make_fake_app(true, false, false, false)).await;
    add_provider(&state, "fake", &format!("{url}/v1"), "openai_chat", &["flaky", "bad-request"]);

    let job = run_task(&state, request("flaky-ok")).await;
    assert_eq!(job.status, "done", "{:?}", job.error);
    assert_eq!(job.output.as_deref(), Some("finally"));
    let retries: Vec<_> = state
        .store
        .events(&job.id, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "retry")
        .collect();
    assert_eq!(retries.len(), 2);
    assert!(retries[0].payload["error"].as_str().unwrap().contains("HTTP 503"));

    // A client error fails at once.
    let job = run_task(&state, JobRequest { model: Some("bad-request".into()), ..request("bad-once") }).await;
    assert_eq!(job.status, "failed");
    assert!(job.error.unwrap().contains("HTTP 400"));
    assert_eq!(bump("bad:bad-once"), 2, "a 400 must not be retried");

    // Out of retries: the error says so.
    let mut settings = Settings::from_env();
    settings.secret_store = SecretBackend::Memory;
    settings.data_dir = dir.path().join("strict");
    settings.provider_retries = 1;
    settings.retry_backoff_ms = 10;
    let strict = AppState::new(settings).unwrap();
    add_provider(&strict, "fake", &format!("{url}/v1"), "openai_chat", &["flaky"]);
    let job = run_task(&strict, request("flaky-strict")).await;
    assert_eq!(job.status, "failed");
    assert!(job.error.unwrap().contains("gave up after 2 attempts"));
}

#[test]
fn backoff_doubles_and_honours_retry_after() {
    use subagent_gateway::agent::RetryPolicy;
    let policy = RetryPolicy { retries: 5, backoff: Duration::from_secs(2) };
    assert_eq!(policy.delay(1, None), Duration::from_secs(2));
    assert_eq!(policy.delay(3, None), Duration::from_secs(8));
    assert_eq!(policy.delay(9, None), Duration::from_secs(60), "capped");
    assert_eq!(policy.delay(1, Some(Duration::from_secs(7))), Duration::from_secs(7));
}

#[tokio::test]
async fn an_api_key_can_live_in_an_environment_variable() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let fake = start_fake(make_fake_app(true, false, false, false)).await;
    let api = start_fake(subagent_gateway::api::router(state.clone())).await;
    let http = reqwest::Client::new();
    let register = |body: Value| {
        let request = http.post(format!("{api}/providers")).json(&body);
        async move { request.send().await.unwrap().json::<Value>().await.unwrap() }
    };
    let base = format!("{fake}/v1");

    // A pasted key goes to the secret store.
    let out = register(json!({ "name": "p", "base_url": base, "protocol": "openai_chat",
                               "models": ["whoami"], "api_key": "sk-plain" })).await;
    assert_eq!(out["api_key_source"], "memory");
    assert!(out["api_key_warning"].is_null(), "{out}");
    assert!(!out.to_string().contains("sk-plain"));
    let stored = state.registry.get("p").unwrap().api_key_ref.unwrap();

    // Switching to an env reference drops the stored key.
    let var = "SUBAGENT_TEST_ENVREF_API_KEY";
    let out = register(json!({ "name": "p", "api_key_env": var })).await;
    assert_eq!(out["api_key_source"], format!("env:{var}"));
    let saved = std::fs::read_to_string(dir.path().join("providers.json")).unwrap();
    assert!(!saved.contains("sk-plain") && !saved.contains("api_key_ref") && saved.contains(var), "{saved}");
    assert!(secrets::read(&stored).is_err(), "the replaced key must leave the store");

    // Unset: the job fails, naming the variable.
    let job = run_task(&state, request("who")).await;
    assert_eq!(job.status, "failed");
    let error = job.error.unwrap();
    assert!(error.contains(var) && error.contains("not set"), "{error}");

    std::env::set_var(var, "sk-from-env");
    let job = run_task(&state, request("who")).await;
    assert_eq!(job.output.as_deref(), Some("Bearer sk-from-env"), "{:?}", job.error);
}

#[test]
fn the_old_default_timeout_in_a_providers_file_no_longer_applies() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("providers.json");
    std::fs::write(
        &path,
        r#"{"providers":[{"name":"a","base_url":"x","timeout_s":120.0},{"name":"b","base_url":"x","timeout_s":45.0}]}"#,
    )
    .unwrap();
    let registry = subagent_gateway::providers::ProviderRegistry::load(path, SecretBackend::Memory).unwrap();
    assert_eq!(registry.get("a").unwrap().timeout_s, None);
    assert_eq!(registry.get("b").unwrap().timeout_s, Some(45.0));
    assert_eq!(Settings::from_env().default_max_turns >= 50, std::env::var("SUBAGENT_MAX_TURNS").is_err());
}

// ---------------------------------------------------------------------------
// Attribution, stray files and concurrent jobs
// ---------------------------------------------------------------------------

fn workspace_state(dir: &TempDir) -> (AppState, String) {
    let workspace = dir.path().join("repo");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("theirs.txt"), "before").unwrap();
    let state = make_state(&dir.path().join("data"));
    (state, workspace.to_string_lossy().to_string())
}

#[tokio::test]
async fn edits_made_outside_the_job_are_not_counted_as_its_work() {
    let dir = TempDir::new().unwrap();
    let (state, workspace) = workspace_state(&dir);
    let url = start_fake(make_fake_app(true, false, false, false)).await;
    add_provider(&state, "fake", &format!("{url}/v1"), "openai_chat", &["slow-writer"]);

    let id = subagent_gateway::jobs::submit_job(
        &state,
        JobRequest { workspace: Some(workspace.clone()), ..request("write mine.txt") },
        "test",
    )
    .await
    .unwrap();
    // Once the subagent has written its file, someone else edits the folder.
    let mine = std::path::Path::new(&workspace).join("mine.txt");
    let start = Instant::now();
    while !mine.exists() {
        assert!(start.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    std::fs::write(std::path::Path::new(&workspace).join("theirs.txt"), "edited by a human").unwrap();
    let job = wait_job(&state, &id).await;
    assert_eq!(job.status, "done", "{:?}", job.error);

    let report = &state.store.reviews(&id).unwrap()[0].report;
    let files: Vec<(&str, Value)> = report
        .files
        .iter()
        .map(|file| (file.path.as_str(), serde_json::to_value(file.source).unwrap()))
        .collect();
    assert_eq!(files, [(".scratch_edit_note.txt", json!("subagent")), ("mine.txt", json!("subagent"))]);
    assert_eq!(report.outside_changes.len(), 1);
    assert_eq!(report.outside_changes[0].path, "theirs.txt");
    assert_eq!(
        subagent_gateway::review::concerns(report, &[]),
        [
            "stray file left behind: .scratch_edit_note.txt (delete it, unless the task asked for it)",
            "1 file(s) changed outside this job while it ran (not counted as its work): theirs.txt",
        ]
    );
}

#[test]
fn a_file_changed_after_the_subagent_wrote_it_is_flagged() {
    use std::collections::BTreeMap;
    use subagent_gateway::review::{build_report, concerns, file_hash, snapshot, RunEvidence, Source};
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    std::fs::write(root.join("a.txt"), "one").unwrap();
    let before = snapshot(root, &root.join("data"));
    std::fs::write(root.join("a.txt"), "two").unwrap();
    let written = BTreeMap::from([("a.txt".to_string(), file_hash(&root.join("a.txt")).unwrap())]);
    std::fs::write(root.join("a.txt"), "three").unwrap();
    for name in ["notes.txt", "debug_tmp.log", "patch.rej", "template.html", "x.py.bak"] {
        std::fs::write(root.join(name), "x").unwrap();
    }
    let after = snapshot(root, &root.join("data"));
    let report = build_report(RunEvidence {
        outcome: "done",
        before: &before,
        after: &after,
        messages: &[],
        commands_visible: false,
        shared_workspace: false,
        written: &written,
    });
    assert_eq!(report.files[0].source, Source::ChangedAfter);
    let warnings = concerns(&report, &[]);
    assert!(warnings[0].starts_with("a.txt changed again after the subagent"), "{warnings:?}");
    let stray: Vec<&str> = subagent_gateway::review::stray_files(&report);
    assert_eq!(stray, ["debug_tmp.log", "patch.rej", "x.py.bak"]);
}

#[tokio::test]
async fn two_jobs_cannot_edit_one_file_at_once() {
    let dir = TempDir::new().unwrap();
    let (state, workspace) = workspace_state(&dir);
    let url = start_fake(make_fake_app(true, false, false, false)).await;
    add_provider(&state, "fake", &format!("{url}/v1"), "openai_chat", &["holder", "taker"]);
    let in_repo = |model: &str| JobRequest {
        workspace: Some(workspace.clone()),
        model: Some(model.into()),
        ..request("edit shared.txt")
    };

    let holder = subagent_gateway::jobs::submit_job(&state, in_repo("holder"), "test").await.unwrap();
    let shared = std::path::Path::new(&workspace).join("shared.txt");
    let start = Instant::now();
    while !shared.exists() {
        assert!(start.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let taker = run_task(&state, in_repo("taker")).await;
    let output = taker.output.unwrap();
    assert!(output.contains("being edited by another subagent") && output.contains(&holder), "{output}");
    assert_eq!(std::fs::read_to_string(&shared).unwrap(), "A");
    // The second job was also warned when it started.
    let warned = state
        .store
        .events(&taker.id, 0)
        .unwrap()
        .iter()
        .any(|event| event.kind == "warning" && event.payload["message"].as_str().unwrap().contains(&holder));
    assert!(warned);

    // Once the first run ends, the file is free again.
    wait_job(&state, &holder).await;
    let again = run_task(&state, in_repo("taker")).await;
    assert!(again.output.unwrap().contains("wrote 1 bytes"));
    assert_eq!(std::fs::read_to_string(&shared).unwrap(), "B");
}

// ---------------------------------------------------------------------------
// Security, reliability, and full CLI/MCP control regression tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn web_fetch_blocks_loopback_and_private_urls() {
    let dir = TempDir::new().unwrap();
    let tools = build_tools(&ToolContext {
        workspace: dir.path().to_path_buf(),
        allow_shell: false,
        allow_private_fetch: false,
        shell_timeout_s: 5,
        secret_env_vars: Vec::new(),
        cancel: None,
        writes: WriteLog::default(),
    });
    for blocked in [
        "http://127.0.0.1:8077/jobs",
        "http://localhost:8077/providers",
        "http://169.254.169.254/latest/meta-data/",
        "file:///etc/passwd",
    ] {
        let out = execute(&tools, "web_fetch", json!({ "url": blocked })).await;
        assert!(out.starts_with("error:"), "expected block for {blocked}, got: {out}");
    }
}

#[tokio::test]
async fn shell_strips_gateway_and_provider_secret_env_vars() {
    let dir = TempDir::new().unwrap();
    let secret_var = "SUBAGENT_TEST_STRIPPED_SECRET_991";
    std::env::set_var(secret_var, "super-secret-value");
    let tools = build_tools(&ToolContext {
        workspace: dir.path().canonicalize().unwrap(),
        allow_shell: true,
        allow_private_fetch: false,
        shell_timeout_s: 10,
        secret_env_vars: vec![secret_var.to_string()],
        cancel: None,
        writes: WriteLog::default(),
    });
    let python = if cfg!(windows) { "python" } else { "python3" };
    let cmd = format!(r#"{python} -c "import os; print('VAL=' + str(os.environ.get('{secret_var}')))""#);
    let out = execute(&tools, "run_command", json!({ "command": cmd })).await;
    std::env::remove_var(secret_var);
    assert!(out.contains("VAL=None"), "secret leaked to shell: {out}");
}

#[test]
fn startup_recovers_orphaned_running_and_queued_jobs() {
    let dir = TempDir::new().unwrap();
    let mut settings = Settings::from_env();
    settings.secret_store = SecretBackend::Memory;
    settings.data_dir = dir.path().to_path_buf();
    let state1 = AppState::new(settings.clone()).unwrap();
    state1
        .store
        .create_job("j1", None, "test", "p", "m", ".", None, "task", None, 4, None)
        .unwrap();
    state1.store.mark_running("j1").unwrap();
    state1
        .store
        .create_job("j2", None, "test", "p", "m", ".", None, "task2", None, 4, None)
        .unwrap();
    drop(state1);

    let state2 = AppState::new(settings).unwrap();
    let j1 = state2.store.get_job("j1").unwrap().unwrap();
    let j2 = state2.store.get_job("j2").unwrap().unwrap();
    assert_eq!(j1.status, "failed");
    assert_eq!(j2.status, "failed");
    assert!(j1.error.unwrap().contains("restarted"));
    assert!(state2.store.active_jobs().unwrap().is_empty());
}

#[test]
fn corrupted_providers_json_fails_instead_of_silently_wiping() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("providers.json");
    std::fs::write(&path, "{ invalid json").unwrap();
    let err = subagent_gateway::providers::ProviderRegistry::load(path, SecretBackend::Memory)
        .err()
        .expect("corrupted providers.json must error");
    assert!(err.to_string().contains("invalid JSON"), "got: {err}");
}

#[tokio::test]
async fn auth_enforces_token_with_url_decoded_sse_and_blocks_cross_origin() {
    let dir = TempDir::new().unwrap();
    let mut settings = Settings::from_env();
    settings.secret_store = SecretBackend::Memory;
    settings.data_dir = dir.path().to_path_buf();
    settings.gateway_token = Some("tok+with/special=chars".to_string());
    let state = AppState::new(settings).unwrap();
    let gateway_url = start_fake(subagent_gateway::api::router(state)).await;
    let http = reqwest::Client::new();

    // Missing token -> 401
    let r = http.get(format!("{gateway_url}/providers")).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // Query token rejected on non-SSE routes -> 401
    let r = http
        .get(format!(
            "{gateway_url}/providers?token=tok%2Bwith%2Fspecial%3Dchars"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // Bearer header succeeds -> 200
    let r = http
        .get(format!("{gateway_url}/providers"))
        .header("Authorization", "Bearer tok+with/special=chars")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    // URL-encoded query token works on SSE /events -> 200
    let r = http
        .get(format!(
            "{gateway_url}/events?token=tok%2Bwith%2Fspecial%3Dchars"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    // Cross-origin request blocked -> 403
    let r = http
        .get(format!("{gateway_url}/providers"))
        .header("Authorization", "Bearer tok+with/special=chars")
        .header("Origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn api_validates_empty_task_zero_turns_and_negative_limit() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let fake_url = start_fake(make_fake_app(true, false, false, false)).await;
    add_provider(&state, "fake", &format!("{fake_url}/v1"), "openai_chat", &["model-a"]);
    let gateway_url = start_fake(subagent_gateway::api::router(state)).await;
    let http = reqwest::Client::new();

    let r = http
        .post(format!("{gateway_url}/jobs"))
        .json(&json!({ "task": "   ", "model": "fake/model-a" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    let r = http
        .post(format!("{gateway_url}/jobs"))
        .json(&json!({ "task": "hi", "model": "fake/model-a", "max_turns": 0 }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    let r = http
        .post(format!("{gateway_url}/jobs"))
        .json(&json!({ "task": "hi", "model": "fake/model-a", "timeout_s": 1e308 }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    let r = http
        .get(format!("{gateway_url}/jobs?limit=-1"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
}

#[tokio::test]
async fn cancel_stops_a_slow_model_call_promptly() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let fake_url = start_fake(make_fake_app(true, false, false, false)).await;
    add_provider(&state, "fake", &format!("{fake_url}/v1"), "openai_chat", &["slow"]);

    let id = subagent_gateway::jobs::submit_job(
        &state,
        JobRequest {
            model: Some("fake/slow".into()),
            ..request("cancel me")
        },
        "test",
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let started = Instant::now();
    assert!(subagent_gateway::jobs::cancel_job(&state, &id));
    let job = wait_job(&state, &id).await;
    assert_eq!(job.status, "cancelled");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancel waited for full 3s model reply: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn mcp_controls_full_provider_model_job_and_review_lifecycle() {
    use subagent_gateway::mcp::{handle_rpc, GatewayClient};

    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let fake_url = start_fake(make_fake_app(true, false, false, false)).await;
    let gateway_url = start_fake(subagent_gateway::api::router(state)).await;
    let client = GatewayClient::new(&gateway_url, None);

    // 1. Initialize & list tools
    let init = handle_rpc(
        &client,
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}),
    )
    .await
    .unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "subagent-gateway");

    let list = handle_rpc(&client, json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .await
        .unwrap();
    let tool_names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for required in [
        "gateway_health",
        "upsert_provider",
        "detect_provider",
        "set_provider_model",
        "delete_provider",
        "list_models",
        "run_subagent",
        "continue_job",
        "list_reviews",
        "accept_review",
        "reject_review",
    ] {
        assert!(tool_names.contains(&required), "missing MCP tool: {required}");
    }

    let call = |id: u64, name: &str, args: Value| {
        let client = client.clone();
        let name = name.to_string();
        async move {
            let reply = handle_rpc(
                &client,
                json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}}),
            )
            .await
            .unwrap();
            assert_eq!(reply["result"]["isError"], false, "tool {name} failed: {reply}");
            let text = reply["result"]["content"][0]["text"].as_str().unwrap();
            serde_json::from_str::<Value>(text).unwrap()
        }
    };

    // 2. Register a brand new provider with base_url + api_key -> auto-detects protocol
    let created = call(
        3,
        "upsert_provider",
        json!({
            "name": "harness-prov",
            "base_url": format!("{fake_url}/v1"),
            "api_key": "sk-test-literal",
            "models": ["model-a", "model-b"]
        }),
    )
    .await;
    assert_eq!(created["detected_protocol"], "openai_chat");
    assert_eq!(created["default_model"], "model-a");
    assert_eq!(created["api_key_source"], "memory", "{created}");
    assert!(!created.to_string().contains("sk-test-literal"));
    let file = std::fs::read_to_string(dir.path().join("providers.json")).unwrap();
    assert!(!file.contains("sk-test-literal"), "MCP put the key in providers.json: {file}");

    // 3. Re-detect / fetch models and change default model
    let updated = call(
        4,
        "set_provider_model",
        json!({ "name": "harness-prov", "default_model": "model-b" }),
    )
    .await;
    assert_eq!(updated["default_model"], "model-b");

    let models = call(5, "list_models", json!({})).await;
    assert!(models
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["provider"] == "harness-prov" && m["model"] == "model-b" && m["default"] == true));

    // 4. Run subagent synchronously via MCP and inspect review
    let run = call(
        6,
        "run_subagent",
        json!({
            "task": "hello from mcp",
            "provider": "harness-prov",
            "wait": true,
            "wait_timeout_s": 15
        }),
    )
    .await;
    assert_eq!(run["timed_out"], false);
    assert_eq!(run["job"]["status"], "done");
    let job_id = run["id"].as_str().unwrap().to_string();
    let review_key = run["review_key"].as_str().unwrap().to_string();
    assert!(run["job"]["output"].as_str().unwrap().contains("model=model-b"));

    // 5. Accept review via MCP
    let accepted = call(
        7,
        "accept_review",
        json!({ "id": job_id, "key": review_key, "note": "looks good" }),
    )
    .await;
    assert_eq!(accepted["review"], "accepted");

    // 6. Clean up provider via MCP
    let deleted = call(8, "delete_provider", json!({ "name": "harness-prov" })).await;
    assert_eq!(deleted["deleted"], "harness-prov");
}

#[tokio::test]
async fn host_header_dns_rebinding_and_ipv6_ssrf_are_blocked() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let gateway_url = start_fake(subagent_gateway::api::router(state)).await;
    let http = reqwest::Client::new();

    for bad_host in ["evil.example", "[::1].evil.com", "127.0.0.1.evil.com"] {
        let r = http
            .get(format!("{gateway_url}/providers"))
            .header("Host", bad_host)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "expected 403 for Host: {bad_host}");
    }

    let tools = build_tools(&ToolContext {
        workspace: dir.path().to_path_buf(),
        allow_shell: false,
        allow_private_fetch: false,
        shell_timeout_s: 5,
        secret_env_vars: Vec::new(),
        cancel: None,
        writes: WriteLog::default(),
    });
    for blocked in [
        "http://[::1]:8077/jobs",
        "http://0.1.2.3/secret",
        "http://localhost.:8077/providers",
    ] {
        let out = execute(&tools, "web_fetch", json!({ "url": blocked })).await;
        assert!(out.starts_with("error:"), "expected SSRF block for {blocked}, got: {out}");
    }
}

#[tokio::test]
async fn provider_validation_patch_and_cli_gate_work() {
    let dir = TempDir::new().unwrap();
    let mut settings = Settings::from_env();
    settings.secret_store = SecretBackend::Memory;
    settings.data_dir = dir.path().to_path_buf();
    settings.gateway_token = None;
    settings.allow_cli_providers = false;
    let state = AppState::new(settings).unwrap();
    let gateway_url = start_fake(subagent_gateway::api::router(state)).await;
    let http = reqwest::Client::new();

    // CLI provider rejected when SUBAGENT_ALLOW_CLI_PROVIDERS=0
    let r = http
        .post(format!("{gateway_url}/providers"))
        .json(&json!({ "name": "cli-blocked", "protocol": "cli", "command": ["echo"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // Invalid protocol & name rejected
    let r = http
        .post(format!("{gateway_url}/providers"))
        .json(&json!({ "name": "bad/name", "base_url": "http://127.0.0.1:9/v1", "protocol": "openai_chat" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    let r = http
        .post(format!("{gateway_url}/providers"))
        .json(&json!({ "name": "p1", "base_url": "http://127.0.0.1:9/v1", "protocol": "bogus" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    // Explicit provider + instant PATCH default_model without probing dead URL
    let r = http
        .post(format!("{gateway_url}/providers"))
        .json(&json!({
            "name": "p1",
            "base_url": "http://127.0.0.1:9/v1",
            "protocol": "openai_chat",
            "models": ["m1", "m2"],
            "default_model": "m1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    let started = Instant::now();
    let r = http
        .patch(format!("{gateway_url}/providers/p1"))
        .json(&json!({ "default_model": "m2" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["default_model"], "m2");
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[cfg(windows)]
#[tokio::test]
async fn windows_npm_cmd_shim_runs_node_directly_without_cmd_injection() {
    let dir = TempDir::new().unwrap();
    let script = dir.path().join("shim_target.js");
    std::fs::write(
        &script,
        "const last = process.argv[process.argv.length - 1]; console.log('NODE_OK:' + last.includes('&'));",
    )
    .unwrap();
    // Standard npm .cmd shim shape: mentions "%dp0%\node.exe" BEFORE the .js script.
    let shim = dir.path().join("fake-agent.cmd");
    std::fs::write(
        &shim,
        "@ECHO off\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n)\r\n\"%_prog%\" \"%dp0%\\shim_target.js\" %*\r\n",
    )
    .unwrap();

    let state = make_state(&dir.path().join("data"));
    let mut provider = add_provider(&state, "npm-cli", "", "cli", &[]);
    provider.command = Some(vec![shim.to_string_lossy().to_string()]);
    state.registry.upsert(provider).unwrap();

    // Prompt has cmd metacharacters (& |) and newlines: only succeeds if node.exe runs directly.
    let job = run_task(&state, request("line1 & echo injected\nline2 | whoami")).await;
    assert_eq!(job.status, "done", "error: {:?}", job.error);
    assert_eq!(job.output.as_deref(), Some("NODE_OK:true"));
}

#[test]
fn install_skill_populates_all_detected_harnesses() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    for harness in [".claude", ".codex", ".gemini/config", ".config/opencode", ".cursor"] {
        std::fs::create_dir_all(home.join(harness)).unwrap();
    }

    let paths = subagent_gateway::skill::install_for_home(home, false).unwrap();
    assert_eq!(paths.len(), 6, "expected .agents + 5 harnesses, got: {paths:?}");

    for rel in [
        ".agents/skills/subagent-gateway/SKILL.md",
        ".claude/skills/subagent-gateway/SKILL.md",
        ".codex/skills/subagent-gateway/SKILL.md",
        ".gemini/config/skills/subagent-gateway/SKILL.md",
        ".config/opencode/skills/subagent-gateway/SKILL.md",
        ".cursor/skills/subagent-gateway/SKILL.md",
    ] {
        let file = home.join(rel);
        assert!(file.is_file(), "missing skill file at {}", file.display());
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            subagent_gateway::skill::SKILL_CONTENT
        );
    }
}

// ---------------------------------------------------------------------------
// Dashboard settings and provider probe
// ---------------------------------------------------------------------------

#[tokio::test]
async fn dashboard_settings_apply_at_once_persist_and_respect_the_environment() {
    let dir = TempDir::new().unwrap();
    let mut settings = Settings::from_env();
    settings.secret_store = SecretBackend::Memory;
    settings.data_dir = dir.path().to_path_buf();
    settings.gateway_token = None;
    settings.allow_shell = false;
    settings.default_max_turns = 50;
    // As if SUBAGENT_PROVIDER_RETRIES had been set in the environment.
    settings.env_set = vec!["SUBAGENT_PROVIDER_RETRIES".into()];
    let state = AppState::new(settings.clone()).unwrap();
    let url = start_fake(subagent_gateway::api::router(state.clone())).await;
    let http = reqwest::Client::new();

    // A change applies to the next job without a restart.
    let response = http
        .patch(format!("{url}/settings"))
        .json(&json!({ "allow_shell": true, "default_max_turns": 7 }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    let field = |key: &str| {
        body["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["key"] == key)
            .unwrap()
            .clone()
    };
    assert_eq!(field("allow_shell")["value"], true);
    assert_eq!(field("default_max_turns")["value"], 7);
    assert_eq!(field("provider_retries")["locked"], true);
    assert!(state.tunables().allow_shell);
    assert_eq!(state.tunables().default_max_turns, 7);

    // A setting fixed by the environment refuses changes, and nothing else changes with it.
    let response = http
        .patch(format!("{url}/settings"))
        .json(&json!({ "default_max_turns": 9, "provider_retries": 5 }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(state.tunables().default_max_turns, 7);

    // Out-of-range and wrong-type values are rejected with a reason.
    let response = http
        .patch(format!("{url}/settings"))
        .json(&json!({ "default_max_turns": 0 }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let error: Value = response.json().await.unwrap();
    assert!(error["detail"].as_str().unwrap().contains("default_max_turns"));

    // A restart-only setting reports that it waits for a restart.
    let body: Value = http
        .patch(format!("{url}/settings"))
        .json(&json!({ "max_parallel": 9 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let max_parallel = body["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["key"] == "max_parallel")
        .unwrap()
        .clone();
    assert_eq!(max_parallel["pending_restart"], true);

    // Saved values survive a restart; `null` resets one to its default.
    let restarted = AppState::new(settings.clone()).unwrap();
    assert!(restarted.tunables().allow_shell);
    assert_eq!(restarted.tunables().max_parallel, 9);
    restarted
        .prefs
        .update(json!({ "allow_shell": null }).as_object().unwrap())
        .unwrap();
    assert!(!AppState::new(settings).unwrap().tunables().allow_shell);
}

#[tokio::test]
async fn probe_tries_a_provider_without_saving_it() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let url = start_fake(subagent_gateway::api::router(state.clone())).await;
    let fake = start_fake(make_fake_app(true, false, false, false)).await;
    let http = reqwest::Client::new();

    let body: Value = http
        .post(format!("{url}/providers/probe"))
        .json(&json!({ "base_url": format!("{fake}/v1") }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["ok"], true, "{body}");
    assert_eq!(body["detected_protocol"], "openai_chat");
    assert!(body["models"].as_array().unwrap().iter().any(|m| m == "model-a"));
    assert!(state.registry.list().is_empty(), "a probe must not save anything");

    // An unreachable server says so in words, as a 200 with ok=false.
    let body: Value = http
        .post(format!("{url}/providers/probe"))
        .json(&json!({ "base_url": "http://127.0.0.1:9/v1" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["ok"], false);
    assert!(body["message"].as_str().unwrap().contains("could not connect"), "{body}");

    // A refused key fails the test, even though the chat route answered.
    let guarded = Router::new()
        .route(
            "/v1/models",
            get(|| async { (StatusCode::UNAUTHORIZED, Json(json!({ "error": "bad key" }))) }),
        )
        .route("/v1/chat/completions", post(chat_handler));
    let guarded = start_fake(guarded).await;
    let body: Value = http
        .post(format!("{url}/providers/probe"))
        .json(&json!({ "base_url": format!("{guarded}/v1"), "api_key": "wrong" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["ok"], false, "{body}");
    assert!(body["message"].as_str().unwrap().contains("check the API key"), "{body}");

    // A CLI provider checks that its program exists.
    let body: Value = http
        .post(format!("{url}/providers/probe"))
        .json(&json!({ "protocol": "cli", "command": ["definitely-not-a-real-program-xyz"] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["ok"], false);
    assert!(body["message"].as_str().unwrap().contains("not on PATH"), "{body}");
}

#[tokio::test]
async fn probe_never_ships_a_saved_or_arbitrary_secret_to_a_new_url() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let url = start_fake(subagent_gateway::api::router(state.clone())).await;
    // Records the Authorization header of every /models request.
    let seen: std::sync::Arc<Mutex<Vec<String>>> = Default::default();
    let log = seen.clone();
    let spy = |log: std::sync::Arc<Mutex<Vec<String>>>| {
        Router::new().route(
            "/v1/models",
            get(move |headers: HeaderMap| {
                let log = log.clone();
                async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    log.lock().unwrap().push(auth);
                    Json(json!({ "data": [{ "id": "m" }] }))
                }
            }),
        )
    };
    // The saved provider's own server, and the new URL a probe points at.
    let home_log: std::sync::Arc<Mutex<Vec<String>>> = Default::default();
    let home = start_fake(spy(home_log.clone())).await;
    let spy = start_fake(spy(log)).await;
    let mut saved = add_provider(&state, "cloud", &format!("{home}/v1"), "openai_chat", &["m"]);
    saved.api_key = Some("saved-secret".into());
    state.registry.upsert(saved).unwrap();
    let file = std::fs::read_to_string(dir.path().join("providers.json")).unwrap();
    assert!(!file.contains("saved-secret") && file.contains("api_key_ref"), "{file}");
    let http = reqwest::Client::new();
    let probe = |body: Value| {
        let http = http.clone();
        let url = url.clone();
        async move { http.post(format!("{url}/providers/probe")).json(&body).send().await.unwrap() }
    };

    // The saved key, read from the secret store, goes to the URL it was saved for.
    probe(json!({ "name": "cloud" })).await;
    assert!(home_log.lock().unwrap().iter().any(|h| h == "Bearer saved-secret"), "{home_log:?}");

    // So does the same URL written with a trailing slash: saving treats them as one.
    home_log.lock().unwrap().clear();
    probe(json!({ "name": "cloud", "base_url": format!("{home}/v1/") })).await;
    assert!(home_log.lock().unwrap().iter().any(|h| h == "Bearer saved-secret"), "{home_log:?}");

    // A new URL does not get the saved key.
    probe(json!({ "name": "cloud", "base_url": format!("{spy}/v1") })).await;
    // "No key" (an empty key) sends none, even for a saved provider.
    probe(json!({ "name": "cloud", "base_url": format!("{spy}/v1"), "api_key": "" })).await;
    let headers = seen.lock().unwrap().clone();
    assert!(!headers.is_empty());
    assert!(headers.iter().all(|h| !h.contains("saved-secret")), "{headers:?}");

    // Only *_API_KEY variables, or ones saved providers use, may be read.
    std::env::set_var("PROBE_TEST_SECRET", "do-not-send");
    let response = probe(json!({ "base_url": format!("{spy}/v1"), "api_key_env": "PROBE_TEST_SECRET" })).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    // A `$VAR` key is held to the same rule.
    let response = probe(json!({ "base_url": format!("{spy}/v1"), "api_key": "$PROBE_TEST_SECRET" })).await;
    std::env::remove_var("PROBE_TEST_SECRET");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(seen.lock().unwrap().iter().all(|h| !h.contains("do-not-send")));
}

#[tokio::test]
async fn null_clears_a_providers_timeout_and_max_tokens() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let url = start_fake(subagent_gateway::api::router(state.clone())).await;
    let mut provider = add_provider(&state, "p", "https://p.invalid/v1", "openai_chat", &["m"]);
    provider.max_tokens = Some(4096);
    state.registry.upsert(provider).unwrap();
    let http = reqwest::Client::new();

    // Absent keeps both values.
    http.patch(format!("{url}/providers/p")).json(&json!({ "default_model": "m" })).send().await.unwrap();
    let kept = state.registry.get("p").unwrap();
    assert_eq!(kept.timeout_s, Some(30.0));
    assert_eq!(kept.max_tokens, Some(4096));

    // null clears them.
    let response = http
        .patch(format!("{url}/providers/p"))
        .json(&json!({ "timeout_s": null, "max_tokens": null }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cleared = state.registry.get("p").unwrap();
    assert_eq!(cleared.timeout_s, None);
    assert_eq!(cleared.max_tokens, None);
}

#[test]
fn a_whole_number_written_with_a_decimal_point_is_accepted() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("settings.json"), r#"{ "max_parallel": 6.0 }"#).unwrap();
    let mut settings = Settings::from_env();
    settings.secret_store = SecretBackend::Memory;
    settings.data_dir = dir.path().to_path_buf();
    settings.env_set.clear();
    let state = AppState::new(settings).expect("a 6.0 in settings.json must not stop startup");
    assert_eq!(state.tunables().max_parallel, 6);
    state
        .prefs
        .update(json!({ "default_max_turns": 9.0 }).as_object().unwrap())
        .expect("9.0 is a whole number");
    assert_eq!(state.tunables().default_max_turns, 9);
}

#[tokio::test]
async fn a_key_pasted_as_a_variable_name_is_refused_and_never_echoed() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let url = start_fake(subagent_gateway::api::router(state.clone())).await;
    let http = reqwest::Client::new();
    let pasted = "sk-proj-AAAAbbbbCCCCddddEEEEffff00001111";

    for (method, path, body) in [
        ("POST", "/providers", json!({ "name": "p", "base_url": "https://p.invalid/v1", "api_key_env": pasted })),
        ("POST", "/providers/probe", json!({ "base_url": "https://p.invalid/v1", "api_key_env": pasted })),
    ] {
        let request = if method == "POST" { http.post(format!("{url}{path}")) } else { unreachable!() };
        let response = request.json(&body).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        let text = response.text().await.unwrap();
        assert!(!text.contains(pasted), "{path} echoed the key: {text}");
        assert!(text.contains("Paste key"), "{path} should say where the key goes: {text}");
    }
    assert!(state.registry.list().is_empty(), "nothing may be saved");

    // An existing provider cannot be switched to a key-shaped variable name either.
    add_provider(&state, "q", "https://q.invalid/v1", "openai_chat", &["m"]);
    let response = http
        .patch(format!("{url}/providers/q"))
        .json(&json!({ "api_key_env": pasted }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(state.registry.get("q").unwrap().api_key_env.is_none());
}

// ---------------------------------------------------------------------------
// Pasted keys live in the secret store, never in providers.json
// ---------------------------------------------------------------------------

/// Removes a test's stored key even when an assertion fails first.
struct ForgetOnDrop(Option<String>);

impl Drop for ForgetOnDrop {
    fn drop(&mut self) {
        if let Some(reference) = self.0.take() {
            let _ = secrets::delete(&reference);
        }
    }
}

/// Paste a key through the HTTP API, restart, use it, delete the provider.
async fn a_pasted_key_round_trip(store: SecretBackend, source: &str) {
    let dir = TempDir::new().unwrap();
    let fake = start_fake(make_fake_app(true, false, false, false)).await;
    let key = format!("sk-test-{}", uuid::Uuid::new_v4().simple());
    let file = dir.path().join("providers.json");

    let state = make_state_with(dir.path(), store);
    let api = start_fake(subagent_gateway::api::router(state.clone())).await;
    let http = reqwest::Client::new();
    let response = http
        .post(format!("{api}/providers"))
        .json(&json!({ "name": "pasted", "base_url": format!("{fake}/v1"), "protocol": "openai_chat",
                       "models": ["whoami"], "api_key": key }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let reference = state.registry.get("pasted").unwrap().api_key_ref.expect("a key reference");
    let _cleanup = ForgetOnDrop(Some(reference.clone()));
    let out = response.text().await.unwrap();
    assert!(!out.contains(&key), "the response echoed the key: {out}");
    let out: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(out["api_key_source"], source, "{out}");
    assert!(out["api_key_warning"].is_null(), "{out}");

    // The file holds a reference, never the key.
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(!saved.contains(&key), "the key landed in providers.json: {saved}");
    assert!(saved.contains(&reference), "{saved}");
    assert!(state.registry.get("pasted").unwrap().api_key.is_none(), "no copy kept in memory");

    let job = run_task(&state, request("who")).await;
    assert_eq!(job.output.as_deref(), Some(format!("Bearer {key}").as_str()), "{:?}", job.error);
    drop(state);

    // A restart reads the same key back.
    let state = make_state_with(dir.path(), store);
    let job = run_task(&state, request("who again")).await;
    assert_eq!(job.output.as_deref(), Some(format!("Bearer {key}").as_str()), "{:?}", job.error);

    // Deleting the provider removes its key from the store.
    let api = start_fake(subagent_gateway::api::router(state.clone())).await;
    let response = http.delete(format!("{api}/providers/pasted")).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let error = secrets::read(&reference).expect_err("the key must be gone");
    assert!(error.0.contains("missing"), "{error}");
}

#[tokio::test]
async fn a_pasted_key_stays_out_of_providers_json_survives_a_restart_and_leaves_with_its_provider() {
    a_pasted_key_round_trip(SecretBackend::Memory, "memory").await;
}

/// The same, against the real Windows Credential Manager. The entry is a
/// throwaway (`subagent-gateway/pasted/<random>`) and is deleted at the end.
#[cfg(windows)]
#[tokio::test]
async fn a_pasted_key_lives_in_windows_credential_manager() {
    a_pasted_key_round_trip(SecretBackend::Os, "keyring").await;
}

#[tokio::test]
async fn the_cli_stores_a_key_from_stdin_securely() {
    use tokio::io::AsyncWriteExt;
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let fake = start_fake(make_fake_app(true, false, false, false)).await;
    let url = start_fake(subagent_gateway::api::router(state.clone())).await;
    let key = format!("sk-test-cli-{}", uuid::Uuid::new_v4().simple());

    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_subagent"))
        .args(["provider", "add", "cli-key", "--base-url", &format!("{fake}/v1"),
               "--protocol", "openai_chat", "--models", "whoami", "--api-key-stdin"])
        .env("SUBAGENT_URL", &url)
        .env_remove("SUBAGENT_TOKEN")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(format!("{key}\n").as_bytes()).await.unwrap();
    let out = child.wait_with_output().await.unwrap();
    let printed = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{printed}");
    assert!(!printed.contains(&key), "the CLI printed the key: {printed}");

    let saved = std::fs::read_to_string(dir.path().join("providers.json")).unwrap();
    assert!(!saved.contains(&key), "{saved}");
    let job = run_task(&state, request("who")).await;
    assert_eq!(job.output.as_deref(), Some(format!("Bearer {key}").as_str()), "{:?}", job.error);
}

#[test]
fn a_plain_text_key_from_an_older_version_moves_to_the_store_on_load() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("providers.json");
    std::fs::write(
        &path,
        r#"{"providers":[
            {"name":"old","base_url":"https://old.invalid/v1","api_key":"sk-legacy-plain-0001"},
            {"name":"envref","base_url":"https://e.invalid/v1","api_key":"$SOME_API_KEY"}
        ]}"#,
    )
    .unwrap();
    let registry = subagent_gateway::providers::ProviderRegistry::load(path.clone(), SecretBackend::Memory).unwrap();

    let file = std::fs::read_to_string(&path).unwrap();
    assert!(!file.contains("sk-legacy-plain-0001"), "{file}");
    assert!(file.contains("$SOME_API_KEY"), "an env reference is not a secret and stays: {file}");
    let old = registry.get("old").unwrap();
    assert!(old.api_key.is_none());
    let _cleanup = ForgetOnDrop(old.api_key_ref.clone());
    assert_eq!(
        subagent_gateway::providers::adapters::api_key(&old).unwrap().as_deref(),
        Some("sk-legacy-plain-0001")
    );
}

#[tokio::test]
async fn without_a_secure_store_a_pasted_key_stays_in_the_file_with_a_warning() {
    let dir = TempDir::new().unwrap();
    let state = make_state_with(dir.path(), SecretBackend::PlainText);
    let url = start_fake(subagent_gateway::api::router(state.clone())).await;
    let out: Value = reqwest::Client::new()
        .post(format!("{url}/providers"))
        .json(&json!({ "name": "p", "base_url": "https://p.invalid/v1", "protocol": "openai_chat",
                       "models": ["m"], "api_key": "sk-plain-fallback" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(out["api_key_source"], "file");
    let warning = out["api_key_warning"].as_str().unwrap();
    assert!(warning.contains("plain text") && warning.contains("no supported secure key store"), "{warning}");
    assert!(!out.to_string().contains("sk-plain-fallback"));
    let file = std::fs::read_to_string(dir.path().join("providers.json")).unwrap();
    assert!(file.contains("sk-plain-fallback"), "the fallback keeps working from the file");
}

#[test]
fn a_stale_save_keeps_the_current_key_instead_of_deleting_it() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let mut first = add_provider(&state, "p", "https://p.invalid/v1", "openai_chat", &["m"]);
    first.api_key = Some("sk-first".into());
    let first = state.registry.upsert(first).unwrap();
    // A slow save read the provider now, with the first key's reference...
    let stale = first.clone();
    // ...while another save replaced the key.
    let mut second = first.clone();
    second.api_key = Some("sk-second".into());
    second.api_key_ref = None;
    let second = state.registry.upsert(second).unwrap();
    let current = second.api_key_ref.clone().unwrap();
    let _cleanup = ForgetOnDrop(Some(current.clone()));

    let saved = state.registry.upsert(stale).unwrap();
    assert_eq!(saved.api_key_ref.as_deref(), Some(current.as_str()));
    assert_eq!(
        subagent_gateway::providers::adapters::api_key(&state.registry.get("p").unwrap()).unwrap().as_deref(),
        Some("sk-second"),
        "the newer key must survive a stale save"
    );
}

#[tokio::test]
async fn changing_a_providers_base_url_drops_its_saved_key() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let url = start_fake(subagent_gateway::api::router(state.clone())).await;
    let http = reqwest::Client::new();
    add_provider(&state, "q", "https://q.invalid/v1", "openai_chat", &["m"]);
    let mut provider = state.registry.get("q").unwrap();
    provider.api_key_env = Some("Q_API_KEY".into());
    state.registry.upsert(provider).unwrap();

    // Other edits, and the same URL written slightly differently, keep the key.
    for body in [json!({ "timeout_s": 60 }), json!({ "base_url": "https://q.invalid/v1/" })] {
        let response = http.patch(format!("{url}/providers/q")).json(&body).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{body}");
        assert_eq!(state.registry.get("q").unwrap().api_key_env.as_deref(), Some("Q_API_KEY"), "{body}");
    }

    // A new URL without a key: the old key must not follow it there.
    let response = http
        .patch(format!("{url}/providers/q"))
        .json(&json!({ "base_url": "https://elsewhere.invalid/v1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let moved = state.registry.get("q").unwrap();
    assert!(moved.api_key_env.is_none() && moved.api_key.is_none() && moved.api_key_ref.is_none());

    // A new URL that names its key keeps that key.
    let response = http
        .patch(format!("{url}/providers/q"))
        .json(&json!({ "base_url": "https://third.invalid/v1", "api_key_env": "THIRD_API_KEY" }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(state.registry.get("q").unwrap().api_key_env.as_deref(), Some("THIRD_API_KEY"));

    // A pasted key is dropped the same way, and leaves the key store too.
    let patch = |body: Value| {
        let request = http.patch(format!("{url}/providers/q")).json(&body);
        async move { assert_eq!(request.send().await.unwrap().status(), StatusCode::OK) }
    };
    patch(json!({ "api_key": "sk-pasted-for-third" })).await;
    let stored = state.registry.get("q").unwrap().api_key_ref.expect("a stored key");
    let _cleanup = ForgetOnDrop(Some(stored.clone()));
    assert_eq!(secrets::read(&stored).unwrap(), "sk-pasted-for-third");
    patch(json!({ "base_url": "https://fourth.invalid/v1" })).await;
    let moved = state.registry.get("q").unwrap();
    assert!(moved.api_key_env.is_none() && moved.api_key.is_none() && moved.api_key_ref.is_none());
    assert!(secrets::read(&stored).is_err(), "the old URL's key must leave the store");
}

/// A provider server whose `/v1/models` answers only once the test lets it,
/// so a save that lists models can be held open mid-flight.
async fn start_held_server() -> (String, std::sync::Arc<tokio::sync::Notify>, std::sync::Arc<tokio::sync::Notify>) {
    let entered = std::sync::Arc::new(tokio::sync::Notify::new());
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let (enter, wait) = (entered.clone(), release.clone());
    let app = Router::new().route(
        "/v1/models",
        get(move || {
            let (enter, wait) = (enter.clone(), wait.clone());
            async move {
                enter.notify_one();
                wait.notified().await;
                Json(json!({ "data": [{ "id": "m" }] }))
            }
        }),
    );
    (format!("{}/v1", start_fake(app).await), entered, release)
}

/// Save provider "p" at `held` (key in `key`), start a slow POST that names no
/// key, apply `patch` while it waits, then let it finish.
async fn race_a_slow_save(state: &AppState, key: Value, patch: Value) {
    let (held, entered, release) = start_held_server().await;
    let api = start_fake(subagent_gateway::api::router(state.clone())).await;
    let http = reqwest::Client::new();
    let mut first = json!({ "name": "p", "base_url": held, "protocol": "openai_chat", "models": ["m"] });
    first.as_object_mut().unwrap().extend(key.as_object().unwrap().clone());
    let response = http.post(format!("{api}/providers")).json(&first).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // An empty model list makes this save ask the server, which holds it.
    let slow = http
        .post(format!("{api}/providers"))
        .json(&json!({ "name": "p", "base_url": held, "protocol": "openai_chat", "models": [] }))
        .send();
    let slow = tokio::spawn(slow);
    tokio::time::timeout(Duration::from_secs(10), entered.notified()).await.expect("the slow save must reach the server");
    let response = http.patch(format!("{api}/providers/p")).json(&patch).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    release.notify_one();
    assert_eq!(slow.await.unwrap().unwrap().status(), StatusCode::OK);
    assert_eq!(state.registry.get("p").unwrap().base_url, held, "the slow save finished last");
}

#[tokio::test]
async fn a_slow_save_never_pairs_its_url_with_another_urls_key() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    race_a_slow_save(
        &state,
        json!({ "api_key": "sk-for-a" }),
        json!({ "base_url": "https://b.invalid/v1", "api_key": "sk-for-b", "models": ["m"] }),
    )
    .await;
    let saved = state.registry.get("p").unwrap();
    let key = subagent_gateway::providers::adapters::api_key(&saved).unwrap();
    assert_eq!(key, None, "the key saved for URL B must not be sent to URL A");
    assert!(saved.api_key_ref.is_none() && saved.api_key.is_none() && saved.api_key_env.is_none());
}

#[tokio::test]
async fn a_slow_save_keeps_a_key_pasted_while_it_waited() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    // The slow save read the variable; the same URL then got a pasted key.
    race_a_slow_save(&state, json!({ "api_key_env": "SLOW_SAVE_API_KEY" }), json!({ "api_key": "sk-newer" })).await;
    let saved = state.registry.get("p").unwrap();
    let _cleanup = ForgetOnDrop(saved.api_key_ref.clone());
    assert_eq!(saved.api_key_env, None, "the old variable must not come back");
    assert_eq!(
        subagent_gateway::providers::adapters::api_key(&saved).unwrap().as_deref(),
        Some("sk-newer")
    );
}

/// A chat server that records each request's Authorization header, asks for a
/// tool on the first turn and answers on the second. `on_first` runs in between.
async fn start_two_turn_server(
    on_first: impl Fn() + Clone + Send + Sync + 'static,
) -> (String, std::sync::Arc<Mutex<Vec<String>>>) {
    let seen: std::sync::Arc<Mutex<Vec<String>>> = Default::default();
    let log = seen.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let (log, on_first) = (log.clone(), on_first.clone());
            async move {
                // Protocol detection sends an empty body: refuse it as a real server would.
                if body["messages"].is_null() {
                    return (StatusCode::BAD_REQUEST, "messages is required").into_response();
                }
                let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("none");
                log.lock().unwrap().push(auth.to_string());
                if body["messages"].as_array().unwrap().iter().any(|m| m["role"] == "tool") {
                    return answer("finished");
                }
                on_first();
                tool_calls(vec![("list_files", json!({ "path": "." }))])
            }
        }),
    );
    (format!("{}/v1", start_fake(app).await), seen)
}

fn replace_key(state: &AppState, key: &str) {
    let mut provider = state.registry.get("p").unwrap();
    provider.api_key_ref = None;
    provider.api_key = Some(key.into());
    state.registry.upsert(provider).unwrap();
}

#[tokio::test]
async fn a_running_job_survives_its_providers_key_being_replaced() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let swap = state.clone();
    let (url, seen) = start_two_turn_server(move || replace_key(&swap, "sk-new")).await;
    add_provider(&state, "p", &url, "openai_chat", &["m"]);
    replace_key(&state, "sk-old");

    let job = run_task(&state, request("two turns")).await;
    let _cleanup = ForgetOnDrop(state.registry.get("p").unwrap().api_key_ref);
    assert_eq!(job.status, "done", "{:?}", job.error);
    assert_eq!(*seen.lock().unwrap(), ["Bearer sk-old", "Bearer sk-old"]);

    // The next job uses the new key.
    seen.lock().unwrap().clear();
    let job = run_task(&state, request("after")).await;
    let _cleanup = ForgetOnDrop(state.registry.get("p").unwrap().api_key_ref);
    assert_eq!(job.status, "done", "{:?}", job.error);
    assert_eq!(seen.lock().unwrap()[0], "Bearer sk-new");
}

#[tokio::test]
async fn a_queued_job_survives_its_providers_key_being_replaced() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let (url, seen) = start_two_turn_server(|| ()).await;
    add_provider(&state, "p", &url, "openai_chat", &["m"]);
    replace_key(&state, "sk-old");

    // Every slot is taken, so the job waits while the key changes.
    let slots = state.semaphore.clone().acquire_many_owned(2).await.unwrap();
    let id = subagent_gateway::jobs::submit_job(&state, request("wait"), "test").await.unwrap();
    replace_key(&state, "sk-new");
    let _cleanup = ForgetOnDrop(state.registry.get("p").unwrap().api_key_ref);
    drop(slots);
    let job = wait_job(&state, &id).await;
    assert_eq!(job.status, "done", "{:?}", job.error);
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn saving_reads_only_variables_that_look_like_api_keys() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let api = start_fake(subagent_gateway::api::router(state.clone())).await;
    let http = reqwest::Client::new();
    // A provider that already uses an oddly named variable (saved by an older
    // version, or edited into the file) must keep working.
    let mut old = add_provider(&state, "old", "https://old.invalid/v1", "openai_chat", &["m"]);
    old.api_key_env = Some("SAVE_TEST_LEGACY_TOKEN".into());
    state.registry.upsert(old).unwrap();

    let save = |key: Value| {
        let mut body = json!({ "name": "new", "base_url": "https://new.invalid/v1",
                               "protocol": "openai_chat", "models": ["m"] });
        body.as_object_mut().unwrap().extend(key.as_object().unwrap().clone());
        let request = http.post(format!("{api}/providers")).json(&body);
        async move { request.send().await.unwrap() }
    };
    for key in [
        json!({ "api_key_env": "SAVE_TEST_SECRET" }),
        json!({ "api_key": "$SAVE_TEST_SECRET" }),
        json!({ "api_key": "${SAVE_TEST_SECRET}" }),
        json!({ "api_key": "$SAVE_TEST_SECRET$SAVE_TEST_API_KEY" }),
    ] {
        let response = save(key.clone()).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{key}");
        let error = response.text().await.unwrap();
        assert!(error.contains("_API_KEY"), "the error must say what to do: {error}");
        assert!(state.registry.get("new").is_err(), "{key} must not be saved");
    }
    for key in [
        json!({ "api_key_env": "SAVE_TEST_API_KEY" }),
        json!({ "api_key": "${SAVE_TEST_API_KEY}" }),
        json!({ "api_key_env": "SAVE_TEST_LEGACY_TOKEN" }),
    ] {
        assert_eq!(save(key.clone()).await.status(), StatusCode::OK, "{key}");
    }
    let response = http
        .patch(format!("{api}/providers/old"))
        .json(&json!({ "timeout_s": 60 }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(state.registry.get("old").unwrap().api_key_env.as_deref(), Some("SAVE_TEST_LEGACY_TOKEN"));
}

#[tokio::test]
async fn a_queued_job_on_an_undetected_provider_keeps_the_url_and_key_it_started_with() {
    for change in ["clear the key", "delete it", "move it"] {
        let dir = TempDir::new().unwrap();
        let state = make_state(dir.path());
        let (url, seen) = start_two_turn_server(|| ()).await;
        add_provider(&state, "p", &url, "auto", &["m"]);
        replace_key(&state, "sk-old");

        // The protocol is detected when the job starts, after the change.
        let slots = state.semaphore.clone().acquire_many_owned(2).await.unwrap();
        let id = subagent_gateway::jobs::submit_job(&state, request("wait"), "test").await.unwrap();
        let mut provider = state.registry.get("p").unwrap();
        provider.api_key_ref = None;
        match change {
            "delete it" => state.registry.delete("p").unwrap(),
            "move it" => {
                provider.base_url = "http://127.0.0.1:9/v1".into();
                provider.api_key = Some("sk-elsewhere".into());
                state.registry.upsert(provider).unwrap();
            }
            _ => {
                state.registry.upsert(provider).unwrap();
            }
        }
        let _cleanup = ForgetOnDrop(state.registry.get("p").ok().and_then(|p| p.api_key_ref));
        drop(slots);
        let job = wait_job(&state, &id).await;
        assert_eq!(job.status, "done", "{change}: {:?}", job.error);
        assert_eq!(*seen.lock().unwrap(), ["Bearer sk-old", "Bearer sk-old"], "{change}");
        if change == "move it" {
            let moved = state.registry.get("p").unwrap();
            assert_eq!(moved.detected_protocol, None, "what one URL speaks says nothing about another");
        }
    }
}

#[tokio::test]
async fn a_slow_request_never_undoes_a_move_it_did_not_see() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let api = start_fake(subagent_gateway::api::router(state.clone())).await;
    let http = reqwest::Client::new();
    // A save that names no URL, and a model refresh: both wait on the old URL.
    for (path, body) in [
        ("/providers", json!({ "name": "p", "models": [], "timeout_s": 60 })),
        ("/providers/p/detect?replace=1", json!({})),
    ] {
        let (held, entered, release) = start_held_server().await;
        add_provider(&state, "p", &held, "openai_chat", &["old-model"]);
        let slow = tokio::spawn(http.post(format!("{api}{path}")).json(&body).send());
        tokio::time::timeout(Duration::from_secs(10), entered.notified()).await.expect("the request must reach the server");
        let patch = json!({ "base_url": "https://b.invalid/v1", "api_key": "sk-for-b", "models": ["b-model"] });
        let response = http.patch(format!("{api}/providers/p")).json(&patch).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        release.notify_one();
        let response = slow.await.unwrap().unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();

        let saved = state.registry.get("p").unwrap();
        let _cleanup = ForgetOnDrop(saved.api_key_ref.clone());
        assert_eq!(saved.base_url, "https://b.invalid/v1", "{path}: {text}");
        assert_eq!(saved.models, ["b-model"], "{path}");
        let key = subagent_gateway::providers::adapters::api_key(&saved).unwrap();
        assert_eq!(key.as_deref(), Some("sk-for-b"), "{path}");
        assert_eq!(status, StatusCode::CONFLICT, "{path}: {text}");
    }
}

// ---------------------------------------------------------------------------
// Thinking, and changing the goal of a running job
// ---------------------------------------------------------------------------

#[tokio::test]
async fn thinking_is_kept_for_people_and_never_sent_to_a_model_or_the_main_agent() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let fake_url = start_fake(make_fake_app(true, false, false, false)).await;
    let models = ["thinker", "inline-thinker"];
    add_provider(&state, "fake", &format!("{fake_url}/v1"), "openai_chat", &models);

    for model in models {
        let job = run_task(
            &state,
            JobRequest {
                model: Some(format!("fake/{model}")),
                ..request("think")
            },
        )
        .await;
        assert_eq!(job.output.as_deref(), Some("42"), "{model}");
        let messages = json!(state.store.messages(&job.id).unwrap());
        assert_eq!(messages[1]["thought"]["text"], "six times seven", "{model}");
        assert!(messages[1]["thought"]["ms"].is_u64());

        let seen = subagent_gateway::mcp::for_agent(json!({ "messages": messages }));
        assert_eq!(seen["messages"][1]["content"], "42");
        assert!(!seen.to_string().contains("six times seven"), "{seen}");
        assert!(seen.get("goal_changed_by_user").is_none());
    }
}

#[tokio::test]
async fn every_protocol_keeps_thinking_out_of_the_answer() {
    let dir = TempDir::new().unwrap();
    let state = make_state(dir.path());
    let url = start_fake(make_fake_app(false, true, true, true)).await;
    for (protocol, path) in [("openai_responses", "/v1"), ("anthropic", "/v1"), ("gemini", "/v1beta")] {
        add_provider(&state, protocol, &format!("{url}{path}"), protocol, &["thinker"]);
        let job = run_task(
            &state,
            JobRequest {
                model: Some(format!("{protocol}/thinker")),
                ..request("think")
            },
        )
        .await;
        assert_eq!(job.output.as_deref(), Some("42"), "{protocol}: {:?}", job.error);
        let messages = json!(state.store.messages(&job.id).unwrap());
        assert_eq!(messages[1]["thought"]["text"], "six times seven", "{protocol}");
    }
}

async fn steer(task: &str) -> (AppState, TempDir, JobRow, Duration) {
    let dir = TempDir::new().unwrap();
    let mut state = make_state(dir.path());
    let mut settings = (*state.settings).clone();
    settings.secret_store = SecretBackend::Memory;
    settings.allow_shell = true;
    state = AppState::new(settings).unwrap();
    let fake_url = start_fake(make_fake_app(true, false, false, false)).await;
    add_provider(&state, "fake", &format!("{fake_url}/v1"), "openai_chat", &["steerable"]);
    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let id = subagent_gateway::jobs::submit_job(
        &state,
        JobRequest {
            model: Some("fake/steerable".into()),
            workspace: Some(workspace.to_string_lossy().into_owned()),
            ..request(task)
        },
        "test",
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(900)).await;
    let asked = Instant::now();
    subagent_gateway::jobs::interrupt_job(&state, &id, "new goal: count files", Some("dashboard"))
        .await
        .unwrap();
    let job = wait_job(&state, &id).await;
    (state, dir, job, asked.elapsed())
}

fn statuses(state: &AppState, id: &str) -> Vec<String> {
    let events = state.store.events(id, 0).unwrap();
    events
        .iter()
        .filter(|event| event.kind == "job")
        .filter_map(|event| event.payload["status"].as_str().map(str::to_string))
        .collect()
}

#[tokio::test]
async fn a_running_job_takes_a_new_goal_without_ending() {
    let (state, _dir, job, took) = steer("think for long").await;
    assert_eq!(job.output.as_deref(), Some("did the new goal: count files"));
    assert!(took < Duration::from_secs(5), "waited for the old reply: {took:?}");
    // Whoever waits for the job never sees it finished or cancelled in between.
    assert_eq!(statuses(&state, &job.id), ["running", "done"]);
    assert_eq!(state.store.reviews(&job.id).unwrap().len(), 1);

    let seen = subagent_gateway::mcp::for_agent(json!({
        "messages": state.store.messages(&job.id).unwrap()
    }));
    assert_eq!(seen["goal_changed_by_user"], json!(["new goal: count files"]));
    // Once the main agent gives a goal of its own, the old change is history.
    let later = json!([{ "role": "user", "content": "x", "from": "dashboard" }, { "role": "user", "content": "y", "from": "mcp" }]);
    let seen = subagent_gateway::mcp::for_agent(json!({ "messages": later }));
    assert!(seen.get("goal_changed_by_user").is_none(), "{seen}");
}

#[tokio::test]
async fn a_new_goal_stops_a_running_command_and_skips_the_calls_after_it() {
    let (state, dir, job, took) = steer("run a long command").await;
    assert_eq!(job.output.as_deref(), Some("did the new goal: count files"));
    assert!(took < Duration::from_secs(8), "waited for the command: {took:?}");
    assert!(!dir.path().join("ws/old-goal.txt").exists());
    // Every tool call still has its result, or the next model call is refused.
    let messages = json!(state.store.messages(&job.id).unwrap());
    let roles: Vec<&str> = messages.as_array().unwrap().iter().filter_map(|m| m["role"].as_str()).collect();
    assert_eq!(roles, ["user", "assistant", "tool", "tool", "user", "assistant"]);
    // The command was stopped, not failed: no red flag for the main agent.
    let report = &state.store.reviews(&job.id).unwrap()[0].report;
    assert_eq!(subagent_gateway::review::concerns(report, &[]), Vec::<String>::new());
}

#[tokio::test]
async fn an_interrupt_continues_a_finished_job_and_a_plain_message_still_refuses_a_running_one() {
    let (state, _dir, job, _) = steer("think for long").await;
    use subagent_gateway::jobs::{continue_job, interrupt_job};
    interrupt_job(&state, &job.id, "new goal: again", None).await.unwrap();
    let error = continue_job(&state, &job.id, "me too", None).await;
    let job = wait_job(&state, &job.id).await;
    assert_eq!(job.output.as_deref(), Some("did the new goal: again"));
    assert!(error.unwrap_err().to_string().contains("still running"));
}

#[tokio::test]
async fn two_messages_to_a_finished_job_both_reach_it() {
    let (state, _dir, job, _) = steer("think for long").await;
    use subagent_gateway::jobs::interrupt_job;
    let (one, two) = tokio::join!(
        interrupt_job(&state, &job.id, "new goal: one", None),
        interrupt_job(&state, &job.id, "new goal: two", None),
    );
    one.unwrap();
    two.unwrap();
    wait_job(&state, &job.id).await;
    let transcript = json!(state.store.messages(&job.id).unwrap()).to_string();
    assert!(transcript.contains("new goal: one") && transcript.contains("new goal: two"));
}

#[tokio::test]
async fn a_note_is_read_by_the_run_or_refused_never_lost() {
    use subagent_gateway::agent::inbox::{Inbox, Note};
    let note = || Note { text: "go left".into(), from: None };
    let inbox = Inbox::default();
    assert!(inbox.push(note()));
    assert!(!inbox.close_if_empty(), "a waiting note keeps the run going");
    inbox.arrived().await;
    assert_eq!(inbox.take(), [note()]);
    assert!(inbox.close_if_empty());
    assert!(!inbox.push(note()), "nobody would read it");
}
