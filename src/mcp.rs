//! Native Model Context Protocol (MCP) stdio server + reusable HTTP gateway client.
//!
//! Run `subagent mcp` from any MCP-capable harness (Claude Code, Codex, Gemini CLI,
//! Cursor, Antigravity) to control the entire subagent-gateway over JSON-RPC 2.0:
//! providers, keys, model discovery, default models, subagent jobs, continuations,
//! cancellations, and reviews.
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Reusable HTTP client for talking to a running `subagent-gateway`.
#[derive(Clone)]
pub struct GatewayClient {
    base: String,
    token: Option<String>,
    http: reqwest::Client,
}

/// Percent-encode a single URL path segment or query value.
pub fn encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            other => {
                out.push_str(&format!("%{other:02X}"));
            }
        }
    }
    out
}

impl GatewayClient {
    pub fn new(base: &str, token: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(90))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            base: base.trim_end_matches('/').to_string(),
            token: token.filter(|t| !t.is_empty()),
            http,
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }

    pub async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, String> {
        let mut request = self.http.request(method, format!("{}{}", self.base, path));
        if let Some(token) = &self.token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request
            .send()
            .await
            .map_err(|error| format!("could not reach {}: {error}", self.base))?;
        let status = response.status();
        let text = response.text().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("HTTP {}: {}", status.as_u16(), text));
        }
        serde_json::from_str(&text).map_err(|error| format!("bad JSON: {error}"))
    }

    /// Poll a job until terminal status or `timeout_s` elapses.
    pub async fn wait_job(&self, id: &str, timeout_s: Option<u64>) -> Result<Value, String> {
        let deadline = timeout_s.map(|secs| Instant::now() + Duration::from_secs(secs.max(1)));
        let encoded = encode_component(id);
        loop {
            let job = self
                .call(reqwest::Method::GET, &format!("/jobs/{encoded}"), None)
                .await?;
            let job = for_agent(job);
            let status = job.get("status").and_then(Value::as_str).unwrap_or("");
            if matches!(status, "done" | "failed" | "cancelled") {
                let review = self
                    .call(reqwest::Method::GET, &format!("/jobs/{encoded}/review"), None)
                    .await
                    .ok();
                return Ok(json!({
                    "timed_out": false,
                    "job": job,
                    "review": review,
                }));
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return Ok(json!({
                    "timed_out": true,
                    "job": job,
                    "message": format!("job {id} is still {status}; call wait_job again to keep waiting"),
                }));
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    }
}

/// A job as the main agent needs it: without the subagent's thinking, which
/// would fill its context, and with any goal a person changed in the dashboard.
pub fn for_agent(mut job: Value) -> Value {
    let mut changes = Vec::new();
    if let Some(messages) = job.get_mut("messages").and_then(Value::as_array_mut) {
        for message in messages {
            if message["from"] == "dashboard" {
                changes.push(message["content"].clone());
            } else if message["role"] == "user" {
                // The main agent has spoken since: its word is the goal again.
                changes.clear();
            }
            if let Some(fields) = message.as_object_mut() {
                fields.remove("thought");
            }
        }
    }
    if !changes.is_empty() {
        job["goal_changed_by_user"] = Value::Array(changes);
    }
    job
}

/// Complete MCP tool catalog covering every gateway feature.
pub fn tool_definitions() -> Value {
    let mut tools = json!([
        {
            "name": "gateway_health",
            "description": "Check whether the subagent-gateway server is reachable and healthy.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "list_providers",
            "description": "List all registered model providers, their wire protocols, discovered models, default model, and API key source/warnings.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "get_provider",
            "description": "Get details for a single registered provider by name.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Provider name." }
                },
                "required": ["name"]
            }
        },
        {
            "name": "upsert_provider",
            "description": "Create or update a provider with base_url, API key (pass the key the user gives you as api_key: on Windows the gateway keeps it in Credential Manager, never in providers.json; or name an environment variable with api_key_env), optional protocol, models, default_model, timeout_s, max_tokens, or CLI command. Automatically detects the wire protocol and fetches available models when base_url is provided.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Unique provider name (no slashes or spaces)." },
                    "base_url": { "type": "string", "description": "Base API URL (e.g. https://api.openai.com/v1, http://localhost:1234/v1)." },
                    "api_key": { "type": "string", "description": "The API key itself (stored in Windows Credential Manager, never echoed back) or a $ENV_VAR reference. Pass empty string to clear a stored key." },
                    "api_key_env": { "type": "string", "description": "Name of an environment variable holding the API key, for servers and CI (e.g. OPENAI_API_KEY); it must end in _API_KEY. Never the key itself." },
                    "protocol": { "type": "string", "enum": ["auto", "openai_chat", "openai_responses", "anthropic", "gemini", "cli"], "description": "Wire protocol (default: auto)." },
                    "models": { "type": "array", "items": { "type": "string" }, "description": "Optional explicit model list; leave omitted to auto-discover from GET /models." },
                    "default_model": { "type": "string", "description": "Default model id to use for this provider." },
                    "timeout_s": { "type": "number", "description": "Optional per-reply timeout in seconds." },
                    "max_tokens": { "type": "integer", "description": "Optional max output tokens (used by Anthropic)." },
                    "command": { "type": "array", "items": { "type": "string" }, "description": "For protocol='cli': program and fixed args (e.g. ['claude', '-p'])." }
                },
                "required": ["name"]
            }
        },
        {
            "name": "detect_provider",
            "description": "Re-run wire protocol detection and fetch models from a registered provider's /models endpoint.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Provider name." },
                    "replace": { "type": "boolean", "description": "If true, replace existing model list with the freshly discovered models (default: false, merges)." }
                },
                "required": ["name"]
            }
        },
        {
            "name": "set_provider_model",
            "description": "Set a provider's default model (and optionally update its model list).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Provider name." },
                    "default_model": { "type": "string", "description": "Model id to set as default." },
                    "models": { "type": "array", "items": { "type": "string" }, "description": "Optional replacement model list." }
                },
                "required": ["name", "default_model"]
            }
        },
        {
            "name": "delete_provider",
            "description": "Remove a registered provider by name.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Provider name." }
                },
                "required": ["name"]
            }
        },
        {
            "name": "list_models",
            "description": "List every available provider/model pair and which model is each provider's default.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "run_subagent",
            "description": "Start a subagent job on a registered provider/model. Returns the job id, review_key (keep it secret; never share it with the subagent), and workspace warnings. Set wait=true to wait for completion and return output + review evidence.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task": { "type": "string", "description": "Task instructions for the subagent." },
                    "workspace": { "type": "string", "description": "Directory path the subagent's tools operate in." },
                    "provider": { "type": "string", "description": "Provider name (optional if model has provider/model prefix or only one provider exists)." },
                    "model": { "type": "string", "description": "Model name or 'provider/model'." },
                    "system": { "type": "string", "description": "Optional system prompt." },
                    "context": { "type": "string", "description": "Optional extra context appended to the task." },
                    "tools": { "type": "array", "items": { "type": "string" }, "description": "Optional tool allowlist (e.g. ['read_file', 'edit_file']) or ['*']." },
                    "skills": {
                        "type": "array",
                        "description": "Skills (SKILL.md instructions) for the subagent, at most 16. Each item is a saved skill's name (see list_skills), {\"path\": \"<SKILL.md file or skill folder>\"} read from this computer, or {\"name\", \"description\", \"content\"} inline. With tools the subagent loads them on demand with load_skill; with tools: [] or a cli provider their full text goes into its prompt. Skills grant no extra permissions.",
                        "items": {
                            "anyOf": [
                                { "type": "string" },
                                {
                                    "type": "object",
                                    "properties": {
                                        "path": { "type": "string" },
                                        "name": { "type": "string" },
                                        "description": { "type": "string" },
                                        "content": { "type": "string" }
                                    }
                                }
                            ]
                        }
                    },
                    "label": { "type": "string", "description": "Caller label shown on the dashboard." },
                    "max_turns": { "type": "integer", "description": "Max model turns before stopping (default 50)." },
                    "timeout_s": { "type": "number", "description": "Seconds to wait per model reply (default 300)." },
                    "wait": { "type": "boolean", "description": "If true, wait for the job to finish before returning (default: false)." },
                    "wait_timeout_s": { "type": "integer", "description": "Max seconds to wait when wait=true (default: 300)." }
                },
                "required": ["task"]
            }
        },
        {
            "name": "list_jobs",
            "description": "List recent subagent jobs, optionally filtered by status.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "status": { "type": "string", "enum": ["queued", "running", "done", "failed", "cancelled"] },
                    "limit": { "type": "integer", "description": "Maximum jobs to return (1-500, default 100)." }
                }
            }
        },
        {
            "name": "get_job",
            "description": "Get full details for a job, including its status, output, error, transcript messages, and event stream.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Job id." }
                },
                "required": ["id"]
            }
        },
        {
            "name": "wait_job",
            "description": "Wait for a running/queued job to finish and return its final status, output, and review report.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Job id." },
                    "timeout_s": { "type": "integer", "description": "Max seconds to wait (default 300)." }
                },
                "required": ["id"]
            }
        },
        {
            "name": "continue_job",
            "description": "Send a message to a subagent. A finished job continues with its memory. With interrupt=true a running job drops its current step and goes on with the new message in the same run: use it to change the goal without losing the work so far.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Job id." },
                    "message": { "type": "string", "description": "Follow-up message, or the new goal." },
                    "interrupt": { "type": "boolean", "description": "Reach the job even if it is queued or running (default: false, which answers an error for a running job)." },
                    "wait": { "type": "boolean", "description": "Wait for the continuation run to finish (default: false)." },
                    "wait_timeout_s": { "type": "integer", "description": "Max seconds to wait when wait=true (default: 300)." }
                },
                "required": ["id", "message"]
            }
        },
        {
            "name": "cancel_job",
            "description": "Cancel a queued or running subagent job.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Job id." }
                },
                "required": ["id"]
            }
        },
        {
            "name": "list_reviews",
            "description": "List jobs in the review queue with file counts, command counts, and open red-flag concerns.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "state": { "type": "string", "enum": ["pending", "accepted", "rejected"] },
                    "limit": { "type": "integer", "description": "Maximum reviews to return (1-500, default 200)." }
                }
            }
        },
        {
            "name": "get_review",
            "description": "Get the full review report for a job (all rounds, line diffs, attribution, stray files, commands, concerns).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Job id." }
                },
                "required": ["id"]
            }
        },
        {
            "name": "accept_review",
            "description": "Accept a subagent job's work using its review_key.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Job id." },
                    "key": { "type": "string", "description": "Review key returned when the job was started." },
                    "note": { "type": "string", "description": "Optional reviewer note." }
                },
                "required": ["id", "key"]
            }
        },
        {
            "name": "reject_review",
            "description": "Reject a subagent job's work with a required note explaining why, optionally sending the note back for retry.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Job id." },
                    "key": { "type": "string", "description": "Review key returned when the job was started." },
                    "note": { "type": "string", "description": "Reason for rejection." },
                    "retry": { "type": "boolean", "description": "Send the note back to the subagent for another attempt (default: false)." },
                    "wait": { "type": "boolean", "description": "With retry=true, wait for the new attempt to finish (default: false)." },
                    "wait_timeout_s": { "type": "integer", "description": "Max seconds to wait when wait=true (default: 300)." }
                },
                "required": ["id", "key", "note"]
            }
        }
    ]);
    if let (Some(all), Value::Array(more)) = (tools.as_array_mut(), skill_tool_definitions()) {
        all.extend(more);
    }
    tools
}

/// The saved skill library's tools (kept apart: one `json!` this long
/// passes the macro recursion limit).
fn skill_tool_definitions() -> Value {
    json!([
        {
            "name": "list_skills",
            "description": "List the saved skills (name, description, size) that run_subagent can pass by name.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "add_skill",
            "description": "Save a skill (SKILL.md text) in the gateway's library so jobs can name it in run_subagent's skills. Give content, or path to a SKILL.md file or skill folder on this computer. Name and description default to the frontmatter. Replaces a saved skill with the same name.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "A SKILL.md file, another .md file, or a folder holding SKILL.md." },
                    "content": { "type": "string", "description": "The skill's full text (instead of path)." },
                    "name": { "type": "string", "description": "Name: 1-64 lowercase letters, digits, '-', '_' or '.'." },
                    "description": { "type": "string", "description": "When the subagent should use it (at most 1024 characters)." }
                }
            }
        },
        {
            "name": "get_skill",
            "description": "Get a saved skill, its full text included.",
            "inputSchema": {
                "type": "object",
                "properties": { "name": { "type": "string", "description": "Skill name." } },
                "required": ["name"]
            }
        },
        {
            "name": "delete_skill",
            "description": "Remove a saved skill from the library. Jobs that already ran with it keep their copy.",
            "inputSchema": {
                "type": "object",
                "properties": { "name": { "type": "string", "description": "Skill name." } },
                "required": ["name"]
            }
        }
    ])
}

/// A skill given to the MCP server as `{path}` (read here, on the caller's
/// computer), `{content}` or a plain name, made ready for the gateway: it
/// never reads a path itself.
fn skill_from_arg(item: &Value) -> Result<Value, String> {
    let Some(object) = item.as_object() else {
        return match item {
            Value::String(_) => Ok(item.clone()),
            _ => Err("each skill is a saved skill's name, {\"path\"} or {\"content\"}".into()),
        };
    };
    let mut skill = match object.get("path").and_then(Value::as_str) {
        Some(path) => {
            if object.contains_key("content") {
                return Err("give a skill's path or its content, not both".into());
            }
            serde_json::to_value(crate::skills::read_skill_file(std::path::Path::new(path))?)
                .map_err(|error| error.to_string())?
        }
        None => json!({ "content": object.get("content").cloned().unwrap_or(Value::Null) }),
    };
    for field in ["name", "description"] {
        if let Some(value) = object.get(field).filter(|value| !value.is_null()) {
            skill[field] = value.clone();
        }
    }
    Ok(skill)
}

fn require_str<'a>(args: &'a Value, field: &str) -> Result<&'a str, String> {
    args.get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing required string argument: {field}"))
}

async fn execute_tool(client: &GatewayClient, name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "gateway_health" => client.call(reqwest::Method::GET, "/health", None).await,
        "list_providers" => client.call(reqwest::Method::GET, "/providers", None).await,
        "get_provider" => {
            let provider = encode_component(require_str(args, "name")?);
            client
                .call(reqwest::Method::GET, &format!("/providers/{provider}"), None)
                .await
        }
        "upsert_provider" => {
            let _ = require_str(args, "name")?;
            client
                .call(reqwest::Method::POST, "/providers", Some(args.clone()))
                .await
        }
        "detect_provider" => {
            let provider = encode_component(require_str(args, "name")?);
            let replace = args
                .get("replace")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let path = if replace {
                format!("/providers/{provider}/detect?replace=true")
            } else {
                format!("/providers/{provider}/detect")
            };
            client.call(reqwest::Method::POST, &path, None).await
        }
        "set_provider_model" => {
            let provider = encode_component(require_str(args, "name")?);
            let default_model = require_str(args, "default_model")?;
            let mut body = json!({ "default_model": default_model });
            if let Some(models) = args.get("models") {
                body["models"] = models.clone();
            }
            client
                .call(
                    reqwest::Method::PATCH,
                    &format!("/providers/{provider}"),
                    Some(body),
                )
                .await
        }
        "delete_provider" => {
            let provider = encode_component(require_str(args, "name")?);
            client
                .call(reqwest::Method::DELETE, &format!("/providers/{provider}"), None)
                .await
        }
        "list_models" => client.call(reqwest::Method::GET, "/models", None).await,
        "run_subagent" => {
            let _ = require_str(args, "task")?;
            let wait = args.get("wait").and_then(Value::as_bool).unwrap_or(false);
            let wait_timeout_s = args.get("wait_timeout_s").and_then(Value::as_u64).unwrap_or(300);
            let mut body = args.clone();
            if let Some(obj) = body.as_object_mut() {
                obj.remove("wait");
                obj.remove("wait_timeout_s");
                if let Some(skills) = obj.get("skills").and_then(Value::as_array) {
                    let skills = skills
                        .iter()
                        .map(skill_from_arg)
                        .collect::<Result<Vec<_>, _>>()?;
                    obj.insert("skills".into(), Value::Array(skills));
                }
            }
            let created = client
                .call(reqwest::Method::POST, "/jobs", Some(body))
                .await?;
            if !wait {
                return Ok(created);
            }
            let id = created
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| "gateway returned job without id".to_string())?;
            let waited = client.wait_job(id, Some(wait_timeout_s)).await?;
            Ok(json!({
                "id": id,
                "review_key": created.get("review_key"),
                "warnings": created.get("warnings"),
                "timed_out": waited.get("timed_out"),
                "job": waited.get("job"),
                "review": waited.get("review"),
            }))
        }
        "list_jobs" => {
            let mut params = Vec::new();
            if let Some(status) = args.get("status").and_then(Value::as_str) {
                params.push(format!("status={}", encode_component(status)));
            }
            if let Some(limit) = args.get("limit").and_then(Value::as_i64) {
                params.push(format!("limit={limit}"));
            }
            let path = if params.is_empty() {
                "/jobs".to_string()
            } else {
                format!("/jobs?{}", params.join("&"))
            };
            client.call(reqwest::Method::GET, &path, None).await
        }
        "get_job" => {
            let id = encode_component(require_str(args, "id")?);
            client
                .call(reqwest::Method::GET, &format!("/jobs/{id}"), None)
                .await
                .map(for_agent)
        }
        "wait_job" => {
            let id = require_str(args, "id")?;
            let timeout_s = args.get("timeout_s").and_then(Value::as_u64).unwrap_or(300);
            client.wait_job(id, Some(timeout_s)).await
        }
        "continue_job" => {
            let id_raw = require_str(args, "id")?;
            let id = encode_component(id_raw);
            let message = require_str(args, "message")?;
            let wait = args.get("wait").and_then(Value::as_bool).unwrap_or(false);
            let wait_timeout_s = args.get("wait_timeout_s").and_then(Value::as_u64).unwrap_or(300);
            let job = client
                .call(
                    reqwest::Method::POST,
                    &format!("/jobs/{id}/messages"),
                    Some(json!({
                        "message": message,
                        "interrupt": args.get("interrupt").and_then(Value::as_bool).unwrap_or(false),
                        "from": "mcp",
                    })),
                )
                .await?;
            if wait {
                client.wait_job(id_raw, Some(wait_timeout_s)).await
            } else {
                Ok(job)
            }
        }
        "cancel_job" => {
            let id = encode_component(require_str(args, "id")?);
            client
                .call(reqwest::Method::POST, &format!("/jobs/{id}/cancel"), None)
                .await
        }
        "list_reviews" => {
            let mut params = Vec::new();
            if let Some(state) = args.get("state").and_then(Value::as_str) {
                params.push(format!("state={}", encode_component(state)));
            }
            if let Some(limit) = args.get("limit").and_then(Value::as_i64) {
                params.push(format!("limit={limit}"));
            }
            let path = if params.is_empty() {
                "/reviews".to_string()
            } else {
                format!("/reviews?{}", params.join("&"))
            };
            client.call(reqwest::Method::GET, &path, None).await
        }
        "get_review" => {
            let id = encode_component(require_str(args, "id")?);
            client
                .call(reqwest::Method::GET, &format!("/jobs/{id}/review"), None)
                .await
        }
        "accept_review" => {
            let id = encode_component(require_str(args, "id")?);
            let key = require_str(args, "key")?;
            let note = args.get("note").and_then(Value::as_str);
            client
                .call(
                    reqwest::Method::POST,
                    &format!("/jobs/{id}/review"),
                    Some(json!({ "decision": "accept", "key": key, "note": note })),
                )
                .await
        }
        "reject_review" => {
            let id_raw = require_str(args, "id")?;
            let id = encode_component(id_raw);
            let key = require_str(args, "key")?;
            let note = require_str(args, "note")?;
            let retry = args.get("retry").and_then(Value::as_bool).unwrap_or(false);
            let wait = args.get("wait").and_then(Value::as_bool).unwrap_or(false);
            let wait_timeout_s = args.get("wait_timeout_s").and_then(Value::as_u64).unwrap_or(300);
            let job = client
                .call(
                    reqwest::Method::POST,
                    &format!("/jobs/{id}/review"),
                    Some(json!({ "decision": "reject", "key": key, "note": note, "retry": retry })),
                )
                .await?;
            if retry && wait {
                client.wait_job(id_raw, Some(wait_timeout_s)).await
            } else {
                Ok(job)
            }
        }
        "list_skills" => client.call(reqwest::Method::GET, "/skills", None).await,
        "add_skill" => {
            if args.get("path").is_none() && args.get("content").is_none() {
                return Err("give the skill's content, or the path of its SKILL.md".into());
            }
            let skill = skill_from_arg(args)?;
            client
                .call(reqwest::Method::POST, "/skills", Some(skill))
                .await
        }
        "get_skill" => {
            let name = encode_component(require_str(args, "name")?);
            client
                .call(reqwest::Method::GET, &format!("/skills/{name}"), None)
                .await
        }
        "delete_skill" => {
            let name = encode_component(require_str(args, "name")?);
            client
                .call(reqwest::Method::DELETE, &format!("/skills/{name}"), None)
                .await
        }
        other => Err(format!("unknown MCP tool: {other}")),
    }
}

/// Process a single JSON-RPC 2.0 request. Returns `None` for notifications.
pub async fn handle_rpc(client: &GatewayClient, req: Value) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");

    // JSON-RPC notifications have no `id` and must not receive a response.
    if id.is_none() || method.starts_with("notifications/") {
        return None;
    }
    let id = id.unwrap();

    match method {
        "initialize" => {
            let requested = req
                .get("params")
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .unwrap_or("2024-11-05");
            Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": requested,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "subagent-gateway",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }
            }))
        }
        "ping" => Some(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
        "tools/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": tool_definitions()
            }
        })),
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
            let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let (text, is_error) = match execute_tool(client, tool_name, &arguments).await {
                Ok(value) => (
                    serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string()),
                    false,
                ),
                Err(message) => (message, true),
            };
            Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{ "type": "text", "text": text }],
                    "isError": is_error
                }
            }))
        }
        _ => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32601,
                "message": format!("Method not found: {method}")
            }
        })),
    }
}

/// Run the stdio JSON-RPC 2.0 MCP server until stdin closes.
/// Requests run concurrently on spawned tasks so long-running `wait_job` /
/// `run_subagent(wait=true)` calls never block `ping`, `cancel_job`, or other RPCs.
pub async fn serve_stdio(base_url: &str, token: Option<String>) -> anyhow::Result<()> {
    let client = GatewayClient::new(base_url, token);
    let stdin = tokio::io::stdin();
    let mut lines = BufReader::new(stdin).lines();

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(reply) = rx.recv().await {
            if let Ok(mut encoded) = serde_json::to_string(&reply) {
                encoded.push('\n');
                if stdout.write_all(encoded.as_bytes()).await.is_err() {
                    break;
                }
                let _ = stdout.flush().await;
            }
        }
    });

    let mut handles = Vec::new();
    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(trimmed) {
            Ok(req) => {
                let client = client.clone();
                let tx = tx.clone();
                handles.push(tokio::spawn(async move {
                    if let Some(reply) = handle_rpc(&client, req).await {
                        let _ = tx.send(reply);
                    }
                }));
            }
            Err(error) => {
                let _ = tx.send(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {
                        "code": -32700,
                        "message": format!("Parse error: {error}")
                    }
                }));
            }
        }
    }

    for handle in handles {
        let _ = handle.await;
    }
    drop(tx);
    let _ = writer.await;
    Ok(())
}
