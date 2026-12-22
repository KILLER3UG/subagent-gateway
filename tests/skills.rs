//! Skills a harness passes to its subagents: the saved library over HTTP,
//! the `load_skill` tool, inline text for models without tools, the limits,
//! and the CLI and MCP clients that read SKILL.md files on the caller's side.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use tempfile::TempDir;

use subagent_gateway::config::Settings;
use subagent_gateway::providers::Provider;
use subagent_gateway::secrets::SecretBackend;
use subagent_gateway::state::AppState;

/// The skill body. The marker shows exactly where its text reached.
const TIDY: &str = "---\nname: tidy\ndescription: Keep imports sorted and files tidy.\n---\n\
# Tidy\n\nSKILL-BODY-MARKER: sort imports alphabetically.\n";

// ---------------------------------------------------------------------------
// A fake OpenAI chat model that uses load_skill when it is offered.
// ---------------------------------------------------------------------------

type Seen = Arc<Mutex<Vec<Value>>>;

fn answer(text: &str) -> Response {
    Json(json!({
        "choices": [{ "index": 0, "message": { "role": "assistant", "content": text }, "finish_reason": "stop" }]
    }))
    .into_response()
}

async fn chat(State(seen): State<Seen>, Json(body): Json<Value>) -> Response {
    seen.lock().unwrap().push(body.clone());
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let offered = body["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|tool| tool["function"]["name"] == "load_skill"));
    // The newest tool result, if the last thing in the conversation is one.
    let tool_result = messages
        .last()
        .filter(|message| message["role"] == "tool")
        .and_then(|message| message["content"].as_str());
    match (offered, tool_result) {
        (_, Some(text)) => answer(&format!("loaded: {}", text.lines().last().unwrap_or(""))),
        (true, None) => Json(json!({
            "choices": [{ "index": 0, "finish_reason": "tool_calls", "message": {
                "role": "assistant", "content": null,
                "tool_calls": [{ "id": "c0", "type": "function",
                    "function": { "name": "load_skill", "arguments": "{\"name\":\"tidy\"}" } }]
            } }]
        }))
        .into_response(),
        (false, None) => answer("no tool needed"),
    }
}

async fn start(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

async fn fake_model() -> (String, Seen) {
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/v1/chat/completions", post(chat))
        .with_state(seen.clone());
    (format!("{}/v1", start(app).await), seen)
}

// ---------------------------------------------------------------------------
// Gateway helpers
// ---------------------------------------------------------------------------

fn make_state(dir: &std::path::Path) -> AppState {
    let mut settings = Settings::from_env();
    settings.secret_store = SecretBackend::Memory;
    settings.data_dir = dir.to_path_buf();
    settings.gateway_token = None;
    settings.max_parallel = 2;
    settings.allow_shell = false;
    settings.default_max_turns = 4;
    settings.retry_backoff_ms = 10;
    AppState::new(settings).unwrap()
}

/// Registered from JSON, so fields other features add keep their defaults.
fn add_provider(state: &AppState, provider: Value) {
    let provider: Provider = serde_json::from_value(provider).unwrap();
    state.registry.upsert(provider).unwrap();
}

struct Gateway {
    url: String,
    http: reqwest::Client,
    _dir: TempDir,
    state: AppState,
}

impl Gateway {
    async fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let state = make_state(dir.path());
        let url = start(subagent_gateway::api::router(state.clone())).await;
        Self {
            url,
            http: reqwest::Client::new(),
            _dir: dir,
            state,
        }
    }

    async fn with_model() -> (Self, Seen) {
        let gateway = Self::new().await;
        let (model_url, seen) = fake_model().await;
        add_provider(
            &gateway.state,
            json!({ "name": "fake", "base_url": model_url, "protocol": "openai_chat",
                    "models": ["m1"], "default_model": "m1", "timeout_s": 30.0 }),
        );
        (gateway, seen)
    }

    async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut request = self.http.request(method, format!("{}{path}", self.url));
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.call(reqwest::Method::POST, path, Some(body)).await
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        self.call(reqwest::Method::GET, path, None).await
    }

    async fn wait(&self, id: &str) -> Value {
        let start = Instant::now();
        loop {
            let (_, job) = self.get(&format!("/jobs/{id}")).await;
            if matches!(job["status"].as_str(), Some("done" | "failed" | "cancelled")) {
                return job;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "job did not finish: {job}");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn run(&self, body: Value) -> Value {
        let (status, created) = self.post("/jobs", body).await;
        assert_eq!(status, 202, "{created}");
        self.wait(created["id"].as_str().unwrap()).await
    }
}

fn system_prompt(request: &Value) -> String {
    request["messages"]
        .as_array()
        .and_then(|messages| messages.iter().find(|message| message["role"] == "system"))
        .and_then(|message| message["content"].as_str())
        .unwrap_or("")
        .to_string()
}

fn event<'a>(job: &'a Value, kind: &str) -> Option<&'a Value> {
    job["events"]
        .as_array()?
        .iter()
        .find(|event| event["type"] == kind)
        .map(|event| &event["payload"])
}

// ---------------------------------------------------------------------------
// The saved library
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_library_saves_lists_shows_and_removes_skills() {
    let gateway = Gateway::new().await;

    // Name and description come from the frontmatter.
    let (status, saved) = gateway.post("/skills", json!({ "content": TIDY })).await;
    assert_eq!(status, 201, "{saved}");
    assert_eq!(saved["name"], "tidy");
    assert_eq!(saved["description"], "Keep imports sorted and files tidy.");
    assert_eq!(saved["bytes"], TIDY.len());

    // Saving the same name again replaces it; given fields beat the frontmatter.
    let (status, saved) = gateway
        .post("/skills", json!({ "content": TIDY, "description": "Newer words." }))
        .await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved["description"], "Newer words.");

    let (status, list) = gateway.get("/skills").await;
    assert_eq!(status, 200);
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["name"], "tidy");
    assert!(list[0].get("content").is_none(), "a listing carries no text: {list:?}");
    assert!(list[0]["updated_at"].is_string());

    let (status, one) = gateway.get("/skills/tidy").await;
    assert_eq!(status, 200);
    assert_eq!(one["content"], TIDY);

    let (status, _) = gateway.call(reqwest::Method::DELETE, "/skills/tidy", None).await;
    assert_eq!(status, 200);
    let (status, gone) = gateway.call(reqwest::Method::DELETE, "/skills/tidy", None).await;
    assert_eq!(status, 404, "{gone}");
    assert_eq!(gateway.get("/skills/tidy").await.0, 404);
    assert_eq!(gateway.get("/skills").await.1, json!([]));
}

#[tokio::test]
async fn the_library_rejects_bad_skills_with_clear_messages() {
    let gateway = Gateway::new().await;
    let cases = [
        (json!({ "content": "# no name anywhere" }), "needs a name"),
        (json!({ "name": "Bad Name", "content": "x" }), "invalid skill name"),
        (json!({ "name": "con", "content": "x" }), "Windows reserves"),
        (json!({ "name": "empty", "content": "  \n" }), "no content"),
        (
            json!({ "name": "huge", "content": "x".repeat(64 * 1024 + 1) }),
            "at most 64.0 KiB",
        ),
        (
            json!({ "name": "wordy", "description": "d".repeat(1025), "content": "x" }),
            "at most 1024 characters",
        ),
    ];
    for (body, expected) in cases {
        let (status, reply) = gateway.post("/skills", body).await;
        assert_eq!(status, 400, "{reply}");
        assert!(reply.to_string().contains(expected), "{expected}: {reply}");
    }
    // A name that tries to leave the library folder never reaches the disk.
    let (status, _) = gateway.get("/skills/..%2F..%2Fproviders").await;
    assert_eq!(status, 400);
    assert_eq!(gateway.get("/skills").await.1, json!([]));
}

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_subagent_reads_a_saved_skill_with_load_skill() {
    let (gateway, seen) = Gateway::with_model().await;
    assert_eq!(gateway.post("/skills", json!({ "content": TIDY })).await.0, 201);
    let inline = json!({ "name": "notes", "description": "How to write notes.", "content": "Write short notes." });

    let job = gateway
        .run(json!({ "task": "tidy the code", "skills": ["tidy", inline] }))
        .await;
    assert_eq!(job["status"], "done", "{job}");
    // The model called load_skill and got the full text back.
    assert_eq!(job["output"], "loaded: SKILL-BODY-MARKER: sort imports alphabetically.");

    let requests = seen.lock().unwrap().clone();
    let first = &requests[0];
    let system = system_prompt(first);
    assert!(system.contains("## Skills"), "{system}");
    assert!(system.contains("- `tidy`: Keep imports sorted and files tidy."), "{system}");
    assert!(system.contains("- `notes`: How to write notes."), "{system}");
    // Only the list goes up front: the text waits for load_skill.
    assert!(!system.contains("SKILL-BODY-MARKER"), "{system}");
    let load = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == "load_skill")
        .expect("load_skill offered");
    assert_eq!(load["function"]["parameters"]["properties"]["name"]["enum"], json!(["tidy", "notes"]));
    let tool_message = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool")
        .unwrap()
        .clone();
    assert_eq!(tool_message["content"], TIDY);

    // The job records which skills it had, without their text.
    assert_eq!(
        job["skills"],
        json!([
            { "name": "tidy", "description": "Keep imports sorted and files tidy.", "bytes": TIDY.len(), "source": "library" },
            { "name": "notes", "description": "How to write notes.", "bytes": 18, "source": "inline" }
        ])
    );
    assert_eq!(
        event(&job, "skills"),
        Some(&json!({ "names": ["tidy", "notes"], "mode": "load_skill" }))
    );
}

#[tokio::test]
async fn without_tools_the_skill_text_goes_into_the_prompt() {
    let (gateway, seen) = Gateway::with_model().await;
    let job = gateway
        .run(json!({ "task": "tidy", "tools": [], "skills": [{ "content": TIDY }] }))
        .await;
    assert_eq!(job["status"], "done", "{job}");
    assert_eq!(job["output"], "no tool needed");
    let request = seen.lock().unwrap()[0].clone();
    let system = system_prompt(&request);
    assert!(system.contains("<skill name=\"tidy\""), "{system}");
    assert!(system.contains("SKILL-BODY-MARKER"), "{system}");
    assert!(request["tools"].as_array().is_none_or(Vec::is_empty), "{request}");
    assert_eq!(event(&job, "skills").unwrap()["mode"], "inline");

    // Naming load_skill in an allowlist adds nothing: it is not a workspace tool.
    let job = gateway
        .run(json!({ "task": "tidy", "tools": ["load_skill"], "skills": [{ "content": TIDY }] }))
        .await;
    assert_eq!(job["status"], "done", "{job}");
    assert_eq!(event(&job, "skills").unwrap()["mode"], "inline");
}

#[tokio::test]
async fn a_cli_agent_gets_the_skill_text_in_its_prompt() {
    let gateway = Gateway::new().await;
    let python = if cfg!(windows) { "python" } else { "python3" };
    add_provider(
        &gateway.state,
        json!({ "name": "cli", "base_url": "", "protocol": "cli", "timeout_s": 30.0,
                "command": [python, "-c",
                    "import sys; print('BODY SEEN' if 'SKILL-BODY-MARKER' in sys.argv[1] else 'BODY MISSING')"] }),
    );
    let job = gateway
        .run(json!({ "task": "tidy", "skills": [{ "content": TIDY }] }))
        .await;
    assert_eq!(job["status"], "done", "{job}");
    assert_eq!(job["output"].as_str().unwrap().trim(), "BODY SEEN");
    assert_eq!(event(&job, "skills").unwrap()["mode"], "inline");

    // Its prompt is one command-line argument, so it takes less skill text:
    // refused up front instead of failing every turn at spawn time.
    let big = json!({ "name": "big", "content": "z".repeat(30 * 1024) });
    let (status, reply) = gateway.post("/jobs", json!({ "task": "t", "skills": [big] })).await;
    assert_eq!(status, 400, "{reply}");
    assert!(reply.to_string().contains("cli provider"), "{reply}");
}

#[tokio::test]
async fn a_continued_job_keeps_its_skills_after_the_library_copy_is_gone() {
    let (gateway, seen) = Gateway::with_model().await;
    assert_eq!(gateway.post("/skills", json!({ "content": TIDY })).await.0, 201);
    let job = gateway
        .run(json!({ "task": "tidy", "tools": [], "skills": ["tidy"] }))
        .await;
    assert_eq!(job["status"], "done", "{job}");
    let id = job["id"].as_str().unwrap();
    assert_eq!(gateway.call(reqwest::Method::DELETE, "/skills/tidy", None).await.0, 200);

    let (status, reply) = gateway
        .post(&format!("/jobs/{id}/messages"), json!({ "message": "again" }))
        .await;
    assert!(status < 300, "{reply}");
    let job = gateway.wait(id).await;
    assert_eq!(job["status"], "done", "{job}");
    let requests = seen.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert!(system_prompt(&requests[1]).contains("SKILL-BODY-MARKER"));
    assert_eq!(job["skills"][0]["name"], "tidy");
}

#[tokio::test]
async fn bad_job_skills_are_refused_before_anything_runs() {
    let (gateway, seen) = Gateway::with_model().await;
    let small = |name: String| json!({ "name": name, "content": "x" });
    let big = |name: &str| json!({ "name": name, "content": "y".repeat(60 * 1024) });
    let cases = [
        (json!(["nope"]), "unknown skill 'nope'"),
        (json!([small("a".into()), small("a".into())]), "given twice"),
        (json!((0..17).map(|i| small(format!("s{i}"))).collect::<Vec<_>>()), "at most 16 skills"),
        (json!([big("b1"), big("b2"), big("b3"), big("b4"), big("b5")]), "at most 256.0 KiB"),
        (json!([{ "content": "no name" }]), "needs a name"),
        (json!(["../providers"]), "invalid skill name"),
    ];
    for (skills, expected) in cases {
        let (status, reply) = gateway.post("/jobs", json!({ "task": "t", "skills": skills })).await;
        assert_eq!(status, 400, "{expected}: {reply}");
        assert!(reply.to_string().contains(expected), "{expected}: {reply}");
    }
    // A malformed entry is refused by the request parser with the shape it wants.
    let (status, reply) = gateway
        .post("/jobs", json!({ "task": "t", "skills": [{ "text": "x" }] }))
        .await;
    assert!((400..500).contains(&status), "{reply}");
    assert!(reply.to_string().contains("an inline skill is"), "{reply}");
    assert_eq!(gateway.get("/jobs").await.1, json!([]));
    assert!(seen.lock().unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// Clients: the CLI and MCP read SKILL.md files on the caller's side.
// ---------------------------------------------------------------------------

fn skill_folder(dir: &std::path::Path) -> std::path::PathBuf {
    let folder = dir.join("tidy-folder");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("SKILL.md"), TIDY).unwrap();
    folder
}

#[tokio::test]
async fn the_cli_saves_skills_and_passes_them_to_a_run() {
    let (gateway, seen) = Gateway::with_model().await;
    let files = TempDir::new().unwrap();
    let folder = skill_folder(files.path());
    let notes = files.path().join("notes.md");
    std::fs::write(&notes, "Write short notes.\n").unwrap();
    let url = gateway.url.clone();
    let subagent = |args: Vec<String>| {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_subagent"));
        command
            .args(args)
            .env("SUBAGENT_URL", &url)
            .env_remove("SUBAGENT_TOKEN")
            .env_remove("GATEWAY_TOKEN");
        async move {
            let out = command.output().await.unwrap();
            (
                out.status.success(),
                String::from_utf8_lossy(&out.stdout).trim().to_string(),
                String::from_utf8_lossy(&out.stderr).to_string(),
            )
        }
    };
    let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();

    let (ok, stdout, stderr) = subagent(args(&["skill", "add", folder.to_str().unwrap()])).await;
    assert!(ok, "{stderr}");
    assert!(stdout.contains("saved skill tidy"), "{stdout}");

    let (ok, stdout, stderr) = subagent(args(&["skill", "list"])).await;
    assert!(ok, "{stderr}");
    assert!(stdout.contains("tidy") && stdout.contains("Keep imports sorted"), "{stdout}");

    let (ok, stdout, _) = subagent(args(&["skill", "show", "tidy"])).await;
    assert!(ok);
    assert!(stdout.contains("SKILL-BODY-MARKER"), "{stdout}");

    // One saved skill by name, one file read here and sent inline.
    let (ok, stdout, stderr) = subagent(args(&[
        "run",
        "tidy up",
        "--skill",
        "tidy",
        "--skill",
        notes.to_str().unwrap(),
        "--follow",
    ]))
    .await;
    assert!(ok, "{stderr}");
    assert_eq!(stdout, "loaded: SKILL-BODY-MARKER: sort imports alphabetically.");
    assert!(stderr.contains("skills: tidy, notes (via load_skill)"), "{stderr}");
    let system = system_prompt(&seen.lock().unwrap()[0]);
    assert!(system.contains("- `notes`: Write short notes."), "{system}");

    let (_, jobs) = gateway.get("/jobs").await;
    let id = jobs[0]["id"].as_str().unwrap().to_string();
    let (ok, stdout, _) = subagent(args(&["show", &id])).await;
    assert!(ok);
    assert!(stdout.contains("skills: tidy (library), notes (inline)"), "{stdout}");

    let (ok, _, stderr) = subagent(args(&["run", "x", "--skill", "missing-skill"])).await;
    assert!(!ok);
    assert!(stderr.contains("unknown skill 'missing-skill'"), "{stderr}");

    let (ok, stdout, stderr) = subagent(args(&["skill", "rm", "tidy"])).await;
    assert!(ok, "{stderr}");
    assert!(stdout.contains("removed skill tidy"));
    let (ok, _, stderr) = subagent(args(&["skill", "rm", "tidy"])).await;
    assert!(!ok);
    assert!(stderr.contains("404"), "{stderr}");
}

#[tokio::test]
async fn mcp_tools_manage_skills_and_pass_them_by_path() {
    use subagent_gateway::mcp::{handle_rpc, GatewayClient};

    let (gateway, seen) = Gateway::with_model().await;
    let files = TempDir::new().unwrap();
    let folder = skill_folder(files.path());
    let client = GatewayClient::new(&gateway.url, None);
    let call = |name: &str, args: Value| {
        let client = client.clone();
        let request = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                              "params": { "name": name, "arguments": args } });
        async move {
            let reply = handle_rpc(&client, request).await.unwrap();
            let text = reply["result"]["content"][0]["text"].as_str().unwrap().to_string();
            (reply["result"]["isError"] == true, text)
        }
    };

    let list = handle_rpc(&client, json!({ "jsonrpc": "2.0", "id": 0, "method": "tools/list" }))
        .await
        .unwrap();
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for tool in ["list_skills", "add_skill", "get_skill", "delete_skill", "run_subagent"] {
        assert!(names.contains(&tool), "missing {tool}");
    }

    let (error, text) = call("add_skill", json!({ "path": folder.to_str().unwrap(), "name": "tidy-mcp" })).await;
    assert!(!error, "{text}");
    assert!(text.contains("\"tidy-mcp\""), "{text}");
    let (_, text) = call("list_skills", json!({})).await;
    assert!(text.contains("tidy-mcp"), "{text}");
    let (_, text) = call("get_skill", json!({ "name": "tidy-mcp" })).await;
    assert!(text.contains("SKILL-BODY-MARKER"), "{text}");
    let (error, text) = call("add_skill", json!({ "name": "x" })).await;
    assert!(error && text.contains("content"), "{text}");

    // {path} is read by the MCP process; the gateway gets the text inline.
    let (error, text) = call(
        "run_subagent",
        json!({ "task": "tidy", "skills": [{ "path": folder.to_str().unwrap() }], "wait": true, "wait_timeout_s": 20 }),
    )
    .await;
    assert!(!error, "{text}");
    let reply: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(reply["job"]["output"], "loaded: SKILL-BODY-MARKER: sort imports alphabetically.");
    assert_eq!(reply["job"]["skills"][0]["source"], "inline");
    assert!(system_prompt(&seen.lock().unwrap()[0]).contains("- `tidy`:"));

    let (error, text) = call("run_subagent", json!({ "task": "t", "skills": [{ "path": "C:/no/such/SKILL.md" }] })).await;
    assert!(error && text.contains("could not read skill"), "{text}");

    let (error, text) = call("delete_skill", json!({ "name": "tidy-mcp" })).await;
    assert!(!error, "{text}");
    let (_, text) = call("list_skills", json!({})).await;
    assert_eq!(text.trim(), "[]");
}
