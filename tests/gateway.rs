//! End-to-end tests: the gateway job engine against a fake provider that
//! speaks all four wire protocols.
use std::time::{Duration, Instant};

use axum::extract::Path;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use tempfile::TempDir;

use subagent_gateway::agent::tools::{build_tools, execute, select_tools, ToolContext};
use subagent_gateway::config::Settings;
use subagent_gateway::dto::JobRequest;
use subagent_gateway::providers::detect::detect_protocol;
use subagent_gateway::providers::Provider;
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

async fn chat_handler(Json(body): Json<Value>) -> Response {
    let model = body["model"].as_str().unwrap_or("").to_string();
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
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
    AppState::new(settings).unwrap()
}

fn add_provider(state: &AppState, name: &str, base_url: &str, protocol: &str, models: &[&str]) -> Provider {
    let provider = Provider {
        name: name.to_string(),
        base_url: base_url.to_string(),
        api_key: None,
        protocol: protocol.to_string(),
        models: models.iter().map(|model| model.to_string()).collect(),
        default_model: models.first().map(|model| model.to_string()),
        timeout_s: 30.0,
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
    let state = make_state(TempDir::new().unwrap().path());
    let provider = add_provider(&state, "fake", &format!("{url}/v1"), "auto", &["model-a"]);
    assert_eq!(detect_protocol(&provider).await.as_deref(), Some("openai_chat"));
}

#[tokio::test]
async fn detects_responses_when_chat_is_missing() {
    let url = start_fake(make_fake_app(false, true, false, false)).await;
    let state = make_state(TempDir::new().unwrap().path());
    let provider = add_provider(&state, "fake", &format!("{url}/v1"), "auto", &["model-a"]);
    assert_eq!(
        detect_protocol(&provider).await.as_deref(),
        Some("openai_responses")
    );
}

#[tokio::test]
async fn detects_anthropic_when_only_messages_exist() {
    let url = start_fake(make_fake_app(false, false, true, false)).await;
    let state = make_state(TempDir::new().unwrap().path());
    let provider = add_provider(&state, "fake", &format!("{url}/v1"), "auto", &["model-a"]);
    assert_eq!(detect_protocol(&provider).await.as_deref(), Some("anthropic"));
}

#[tokio::test]
async fn detects_gemini_from_its_models_listing() {
    let url = start_fake(make_fake_app(false, false, false, true)).await;
    let state = make_state(TempDir::new().unwrap().path());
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

    subagent_gateway::jobs::continue_job(&state, &first.id, "again")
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
        shell_timeout_s: 5,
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
        shell_timeout_s: 5,
    };
    let tools = build_tools(&ctx);
    assert!(!tools.contains_key("run_command"));
    assert!(select_tools(Some(&["run_command".to_string()]), tools).is_err());

    let ctx = ToolContext {
        workspace: dir.path().to_path_buf(),
        allow_shell: true,
        shell_timeout_s: 5,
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
        protocol: "cli".into(),
        models: Vec::new(),
        default_model: None,
        timeout_s: 30.0,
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
        shell_timeout_s: 10,
    });
    let result = execute(&tools, "run_command", json!({ "command": "echo hi> made-here.txt" })).await;
    assert!(dir.path().join("made-here.txt").exists(), "got: {result}");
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
    settings.data_dir = dir.path().join("data");
    settings.gateway_token = None;
    settings.allow_shell = true;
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
    });
    assert_eq!(
        serde_json::to_value(&report.files).unwrap(),
        json!([{ "path": "old.txt", "change": "deleted",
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
        commands_visible: true,
        shared_workspace: false,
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
    continue_job(&state, &job.id, "fix it").await.unwrap();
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
    let (ok, stdout, stderr) =
        subagent(&["run", "--workspace", &workspace, "do the work"]).await;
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
    assert!(stderr.contains(&format!("review key {key}")), "{stderr}");
    assert!(stderr.contains(&format!("subagent accept {id} --key {key}")), "{stderr}");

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
    assert!(stderr.contains("reviewer note: exit 3 is a failure"), "{stderr}");
    assert!(stderr.contains("NOT ACCEPTED YET"), "{stderr}");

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
