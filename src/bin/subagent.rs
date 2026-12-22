//! `subagent`: CLI client and native MCP server for the gateway.
//!
//! Other agent harnesses (Claude Code, Codex, Gemini CLI, Cursor, Antigravity)
//! can control every aspect of subagent-gateway either through this CLI
//! (optionally with `--json`) or through `subagent mcp` (stdio MCP server).
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use subagent_gateway::mcp::{encode_component, for_agent, serve_stdio, GatewayClient};

#[derive(Parser)]
#[command(name = "subagent", about = "Control and run tasks on the subagent gateway")]
struct Cli {
    /// Gateway base URL
    #[arg(long, env = "SUBAGENT_URL", default_value = "http://127.0.0.1:8077", global = true)]
    url: String,
    /// Bearer token, when the gateway requires one (falls back to SUBAGENT_TOKEN or GATEWAY_TOKEN)
    #[arg(long, env = "SUBAGENT_TOKEN", global = true)]
    token: Option<String>,
    /// Output machine-readable JSON instead of human-formatted text
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum ProviderCommand {
    /// List registered providers
    List,
    /// Show details for one provider
    Show { name: String },
    /// Register or update a provider (auto-detects protocol and fetches models)
    #[command(visible_alias = "set")]
    Add {
        /// Unique provider name (no slashes or spaces)
        name: String,
        /// Base API URL (e.g. https://api.openai.com/v1, http://localhost:1234/v1)
        #[arg(long)]
        base_url: Option<String>,
        /// API key, or a $ENV_VAR reference. On Windows the key goes to Credential
        /// Manager, never providers.json. Prefer --api-key-stdin: this stays in shell history
        #[arg(long, conflicts_with_all = ["api_key_env", "api_key_stdin"])]
        api_key: Option<String>,
        /// Read the API key from stdin (keeps it out of shell history)
        #[arg(long, conflicts_with_all = ["api_key", "api_key_env"])]
        api_key_stdin: bool,
        /// Name of an environment variable holding the API key (servers and CI); must end in _API_KEY
        #[arg(long, conflicts_with_all = ["api_key", "api_key_stdin"])]
        api_key_env: Option<String>,
        /// Wire protocol: auto, openai_chat, openai_responses, anthropic, gemini, cli
        #[arg(long)]
        protocol: Option<String>,
        /// Default model id to configure
        #[arg(long, visible_alias = "default-model")]
        model: Option<String>,
        /// Explicit comma-separated model list (omit to auto-fetch from /models)
        #[arg(long)]
        models: Option<String>,
        /// Per-reply timeout in seconds
        #[arg(long)]
        timeout: Option<f64>,
        /// Max output tokens (used by Anthropic)
        #[arg(long)]
        max_tokens: Option<u32>,
        /// For --protocol cli: command and fixed args (repeat flag: --command-arg claude --command-arg -p)
        #[arg(long = "command-arg")]
        command_args: Vec<String>,
    },
    /// Probe protocol and fetch available models from the provider's /models endpoint
    #[command(visible_alias = "fetch-models")]
    Detect {
        name: String,
        /// Replace the existing model list with the freshly discovered models
        #[arg(long)]
        replace: bool,
    },
    /// Set a provider's default model (and optionally replace its model list)
    SetModel {
        name: String,
        /// Model id to set as default
        model: String,
        /// Optional comma-separated replacement model list
        #[arg(long)]
        models: Option<String>,
    },
    /// Remove a registered provider
    #[command(visible_alias = "delete")]
    Remove { name: String },
}

#[derive(Subcommand)]
enum SkillCommand {
    /// Save a skill from a SKILL.md file (or the folder holding one); replaces one with the same name
    Add {
        /// Path to a SKILL.md file, another .md file, or a skill folder
        path: String,
        /// Name to save it under (default: its frontmatter name, else the folder or file name)
        #[arg(long)]
        name: Option<String>,
        /// Description (default: its frontmatter description, else its first line)
        #[arg(long)]
        description: Option<String>,
    },
    /// List saved skills
    List,
    /// Print a saved skill's full text
    Show { name: String },
    /// Remove a saved skill
    #[command(visible_alias = "remove")]
    Rm { name: String },
}

#[derive(Subcommand)]
enum Command {
    /// Check gateway health
    Health,
    /// Start a subagent and wait for its answer
    Run {
        /// What the subagent should do (or use --task-file)
        #[arg(required_unless_present = "task_file", conflicts_with = "task_file")]
        task: Option<String>,
        /// Read the task from a file ("-" for stdin): for long tasks
        #[arg(long)]
        task_file: Option<String>,
        /// Directory the subagent's file/shell tools operate in
        #[arg(long)]
        workspace: Option<String>,
        /// provider/model, or a bare model name
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        system: Option<String>,
        /// Extra context appended to the task
        #[arg(long, conflicts_with = "context_file")]
        context: Option<String>,
        /// Read the context from a file ("-" for stdin)
        #[arg(long)]
        context_file: Option<String>,
        /// Comma-separated tool allowlist, or "*"
        #[arg(long)]
        tools: Option<String>,
        /// A skill for the subagent (repeatable): a saved skill's name, or a
        /// SKILL.md file or the folder holding one (a path needs a '/' or '.md',
        /// e.g. ./my-skill), read here and sent inline
        #[arg(long = "skill")]
        skills: Vec<String>,
        #[arg(long)]
        label: Option<String>,
        /// Model turns before giving up (gateway default: 50)
        #[arg(long)]
        max_turns: Option<u32>,
        /// Seconds to wait for each model reply (gateway default: 300)
        #[arg(long)]
        timeout: Option<f64>,
        /// Print the job id and return immediately
        #[arg(long)]
        detach: bool,
        /// Print live events while waiting
        #[arg(long)]
        follow: bool,
    },
    /// List jobs
    List {
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        limit: Option<i64>,
    },
    /// Show a job's transcript
    Show {
        id: String,
        /// Keep following the job until it finishes
        #[arg(long)]
        follow: bool,
    },
    /// Send a message: continue a finished job, or redirect a running one with --interrupt
    Send {
        id: String,
        /// Reach a running job too: it drops its current step and goes on with this message
        #[arg(long)]
        interrupt: bool,
        /// Follow-up message (or use --message-file)
        #[arg(required_unless_present = "message_file", conflicts_with = "message_file")]
        message: Option<String>,
        /// Read the follow-up message from a file ("-" for stdin)
        #[arg(long)]
        message_file: Option<String>,
        /// Wait for the continuation run to finish
        #[arg(long)]
        wait: bool,
        /// Print live events while waiting (implies --wait)
        #[arg(long)]
        follow: bool,
        /// Max seconds to wait (exit code 2 on timeout)
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// Ask a running subagent to stop
    Cancel { id: String },
    /// List jobs in the review queue
    Reviews {
        /// Filter by review state: pending, accepted, rejected
        #[arg(long)]
        state: Option<String>,
        #[arg(long)]
        limit: Option<i64>,
    },
    /// Show what a subagent changed and ran, to check before accepting
    Review { id: String },
    /// Accept a subagent's work after reviewing it
    Accept {
        id: String,
        /// The review key `subagent run` printed when it started the job
        #[arg(long)]
        key: String,
        #[arg(long)]
        note: Option<String>,
    },
    /// Reject a subagent's work, saying what is wrong
    Reject {
        id: String,
        note: String,
        /// The review key `subagent run` printed when it started the job
        #[arg(long)]
        key: String,
        /// Send the note back to the subagent and wait for another attempt
        #[arg(long)]
        retry: bool,
        /// With --retry: start the new attempt and return without waiting
        #[arg(long, requires = "retry")]
        detach: bool,
    },
    /// Wait for a job to finish, then print its answer and review
    Wait {
        id: String,
        /// Print live events while waiting
        #[arg(long)]
        follow: bool,
        /// Give up after this many seconds (exit code 2; the job keeps running)
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// Manage providers (add, show, detect/fetch-models, set-model, remove)
    Provider {
        #[command(subcommand)]
        action: ProviderCommand,
    },
    /// Manage the saved skills jobs can name with `run --skill` (add, list, show, rm)
    Skill {
        #[command(subcommand)]
        action: SkillCommand,
    },
    /// List providers (shortcut for `subagent provider list`)
    Providers,
    /// List models
    Models,
    /// Open the dashboard: in its own window when `subagent-app` is installed, else a browser
    Dashboard {
        /// Page to show: reviews, settings/providers, settings/gateway, settings/connect, settings/skills
        page: Option<String>,
        /// Use the default browser even when the app window is available
        #[arg(long)]
        browser: bool,
    },
    /// Start a stdio MCP (Model Context Protocol) server exposing all gateway controls
    Mcp,
    /// Install the built-in operator skill globally for Claude Code, Codex, Gemini/Antigravity, OpenCode, and Cursor
    InstallSkill {
        /// Create all harness skill folders even if the harness is not yet installed
        #[arg(long, conflicts_with = "live")]
        all: bool,
        /// Install the live skill from this gateway (GET /skill: its providers and models)
        /// instead of the built-in guide; gateway restarts keep it
        #[arg(long)]
        live: bool,
        /// With --live: only this harness (claude, codex, gemini, antigravity, opencode, cursor)
        #[arg(long, requires = "live")]
        harness: Option<String>,
    },
}

fn die(message: impl std::fmt::Display) -> ! {
    eprintln!("error: {message}");
    std::process::exit(1)
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        text.chars().take(max).collect::<String>() + "..."
    }
}

fn print_json(value: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
    );
}

fn print_provider_row(provider: &Value) {
    let protocol = provider["detected_protocol"]
        .as_str()
        .or_else(|| provider["protocol"].as_str())
        .unwrap_or("?");
    let default_model = provider["default_model"].as_str().unwrap_or("-");
    println!(
        "{:<16} {:<16} {:<40} {:<18} default={}  models=[{}]",
        provider["name"].as_str().unwrap_or(""),
        protocol,
        provider["base_url"].as_str().unwrap_or(""),
        match provider["api_key_source"].as_str() {
            Some("file") => "key: PLAIN TEXT".to_string(),
            Some("keyring") => "key: credential manager".to_string(),
            Some(source) => format!("key: {source}"),
            None => "key: none".to_string(),
        },
        default_model,
        provider["models"]
            .as_array()
            .map(|models| models
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", "))
            .unwrap_or_default()
    );
    if let Some(warning) = provider["api_key_warning"].as_str() {
        eprintln!("  warning: {warning}");
    }
}

fn print_event(event: &Value) {
    let kind = event.get("type").and_then(Value::as_str).unwrap_or("?");
    let payload = event.get("payload").cloned().unwrap_or(Value::Null);
    match kind {
        "tool_call" => eprintln!(
            "  -> {}({})",
            payload.get("name").and_then(Value::as_str).unwrap_or("?"),
            payload
                .get("arguments")
                .map(|value| truncate(&value.to_string(), 160))
                .unwrap_or_default()
        ),
        "tool_result" => eprintln!(
            "  <- {}",
            payload
                .get("output")
                .and_then(Value::as_str)
                .unwrap_or("")
                .lines()
                .next()
                .unwrap_or("")
        ),
        "job" => eprintln!("  · {}", payload),
        "retry" => eprintln!(
            "  ! provider failed, retry {} of {} in {:.0}s: {}",
            payload["attempt"],
            payload["of"],
            payload["delay_s"].as_f64().unwrap_or(0.0),
            payload["error"].as_str().unwrap_or("")
        ),
        "warning" => eprintln!("  ! {}", payload["message"].as_str().unwrap_or("")),
        "skills" => eprintln!(
            "  · skills: {} (via {})",
            list(&payload["names"]).join(", "),
            payload["mode"].as_str().unwrap_or("?")
        ),
        _ => {}
    }
}

/// Poll until the job ends. `None` when `deadline` passes first.
async fn wait_for(
    client: &GatewayClient,
    id: &str,
    follow: bool,
    deadline: Option<Instant>,
) -> Option<Value> {
    let mut seen = 0i64;
    let encoded = encode_component(id);
    loop {
        let job = match client
            .call(reqwest::Method::GET, &format!("/jobs/{encoded}"), None)
            .await
        {
            Ok(job) => job,
            Err(error) => die(error),
        };
        if follow {
            if let Some(events) = job.get("events").and_then(Value::as_array) {
                for event in events {
                    let seq = event.get("seq").and_then(Value::as_i64).unwrap_or(0);
                    if seq <= seen {
                        continue;
                    }
                    seen = seq;
                    print_event(event);
                }
            }
        }
        let status = job.get("status").and_then(Value::as_str).unwrap_or("");
        if matches!(status, "done" | "failed" | "cancelled") {
            return Some(for_agent(job));
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// Print the evidence for every run since the last accepted one, on stderr:
/// stdout stays reserved for the subagent's answer. Never prints the review
/// key: `subagent run` shows it once, when the job starts.
fn print_review(review: &Value) {
    let id = review["job_id"].as_str().unwrap_or("");
    let rounds = review["rounds"].as_array().cloned().unwrap_or_default();
    let open = rounds
        .iter()
        .rposition(|round| round["state"] == "accepted")
        .map_or(0, |index| index + 1);
    for round in &rounds[open..] {
        let report = &round["report"];
        eprintln!(
            "\n--- review: run {} [{}], ended {} ---",
            round["round"],
            round["state"].as_str().unwrap_or("?"),
            report["outcome"].as_str().unwrap_or("?")
        );
        for concern in list(&round["concerns"]) {
            eprintln!("! {concern}");
        }
        if let Some(note) = round["note"].as_str() {
            eprintln!("reviewer note: {note}");
        }
        if report["final_answer"] == false {
            eprintln!("stopped without a final answer");
        }

        let files = report["files"].as_array().cloned().unwrap_or_default();
        eprintln!("files changed: {}", files.len());
        let stray = list(&round["stray_files"]);
        for file in &files {
            let path = file["path"].as_str().unwrap_or("?");
            let tag = match (file["source"].as_str(), stray.contains(&path)) {
                (_, true) => "  [stray]",
                (Some("changed_after"), _) => "  [changed again after the subagent wrote it]",
                (Some("unverified"), _) if report["commands_visible"] == true => {
                    "  [not by its file tools: a command or someone else]"
                }
                _ => "",
            };
            eprintln!(
                "  {:<9} {path}{tag}",
                file["change"].as_str().unwrap_or("?"),
            );
            for line in file["diff"].as_str().unwrap_or("").lines() {
                eprintln!("      {line}");
            }
            if let Some(reason) = file["no_diff"].as_str() {
                eprintln!("      (no diff: {reason})");
            }
        }
        for gap in list(&report["file_gaps"]) {
            eprintln!("  (incomplete: {gap})");
        }
        let skipped = list(&report["skipped_dirs"]);
        if !skipped.is_empty() {
            eprintln!("  (not checked: {})", skipped.join(", "));
        }
        let outside = report["outside_changes"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if !outside.is_empty() {
            eprintln!(
                "changed outside this job while it ran (not its work): {}",
                outside.len()
            );
            for file in &outside {
                eprintln!(
                    "  {:<9} {}",
                    file["change"].as_str().unwrap_or("?"),
                    file["path"].as_str().unwrap_or("?")
                );
            }
        }
        if report["shared_workspace"] == true {
            eprintln!("  (another job used this workspace; some changes may be its own)");
        }

        if report["commands_visible"] == false {
            eprintln!("commands run: unknown (a CLI agent runs its own commands)");
            continue;
        }
        let commands = report["commands"].as_array().cloned().unwrap_or_default();
        eprintln!("commands run: {}", commands.len());
        for command in &commands {
            let code = command["exit_code"]
                .as_i64()
                .map_or("no exit code".to_string(), |code| format!("exit {code}"));
            eprintln!(
                "  [{code}] {}",
                command["command"].as_str().unwrap_or("?")
            );
            if command["exit_code"] != 0 {
                for line in command["output"].as_str().unwrap_or("").lines() {
                    eprintln!("      {line}");
                }
            }
        }
    }
    match review["review"].as_str() {
        Some("pending") if matches!(review["status"].as_str(), Some("queued" | "running")) => {
            eprintln!("\nstill running; wait for it to finish before deciding")
        }
        Some("pending") => {
            let key = "<REVIEW KEY>";
            eprintln!(
                "\nNOT ACCEPTED YET. Check the work above, then run one of:\n  subagent accept {id} --key {key}\n  subagent reject {id} \"what is wrong\" --retry --key {key}"
            )
        }
        Some(state) => eprintln!("\nreview: {state}"),
        None => eprintln!("\nno review recorded for this job"),
    }
}

fn list(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

async fn show_review(client: &GatewayClient, id: &str, as_json: bool) {
    let encoded = encode_component(id);
    match client
        .call(reqwest::Method::GET, &format!("/jobs/{encoded}/review"), None)
        .await
    {
        Ok(review) => {
            if as_json {
                print_json(&review);
            } else {
                print_review(&review);
            }
        }
        Err(error) => die(format!("could not load the review: {error}")),
    }
}

async fn decide(client: &GatewayClient, id: &str, body: Value) -> Value {
    let encoded = encode_component(id);
    match client
        .call(
            reqwest::Method::POST,
            &format!("/jobs/{encoded}/review"),
            Some(body),
        )
        .await
    {
        Ok(job) => job,
        Err(error) => die(error),
    }
}

/// Wait for a run, print its answer on stdout and its review on stderr (or JSON).
/// Exits 1 when the run failed, 2 when `deadline` passed first.
async fn finish_run(
    client: &GatewayClient,
    id: &str,
    follow: bool,
    deadline: Option<Instant>,
    as_json: bool,
    extra: Option<(&Option<String>, &Value)>,
) {
    let Some(job) = wait_for(client, id, follow, deadline).await else {
        if as_json {
            print_json(&json!({ "id": id, "timed_out": true }));
        } else {
            eprintln!("job {id} is still running; `subagent wait {id}` waits again");
        }
        std::process::exit(2);
    };
    let status = job.get("status").and_then(Value::as_str).unwrap_or("");
    let done = status == "done";
    if as_json {
        let encoded = encode_component(id);
        let review = client
            .call(reqwest::Method::GET, &format!("/jobs/{encoded}/review"), None)
            .await
            .ok();
        let mut out = json!({ "job": job, "review": review });
        if let Some((key, warnings)) = extra {
            out["review_key"] = json!(key);
            out["warnings"] = warnings.clone();
        }
        print_json(&out);
    } else {
        for goal in job["goal_changed_by_user"].as_array().into_iter().flatten() {
            eprintln!("goal changed by the user: {}", goal.as_str().unwrap_or_default());
        }
        if done {
            if let Some(output) = job.get("output").and_then(Value::as_str) {
                println!("{output}");
            }
        } else {
            eprintln!(
                "{}",
                job.get("error").and_then(Value::as_str).unwrap_or(status)
            );
        }
        show_review(client, id, false).await;
    }
    if !done {
        std::process::exit(1);
    }
}

/// A file's text, or stdin's for "-".
fn read_text(path: &str, what: &str) -> String {
    let result = if path == "-" {
        std::io::read_to_string(std::io::stdin())
    } else {
        std::fs::read_to_string(path)
    };
    result.unwrap_or_else(|error| die(format!("could not read the {what} from {path}: {error}")))
}

/// Open the dashboard in its own window when `subagent-app` sits next to this
/// CLI, as `cargo install --path .` puts it. False when there is no app here.
fn open_app_window(url: &str, token: Option<&str>, page: &str) -> bool {
    if !cfg!(windows) {
        return false;
    }
    let Some(app) = std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name(format!("subagent-app{}", std::env::consts::EXE_SUFFIX)))
        .filter(|path| path.is_file())
    else {
        return false;
    };
    let mut command = std::process::Command::new(app);
    // The window outlives this command: don't hold its caller's pipes open.
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    command.arg("--url").arg(url);
    if !page.is_empty() {
        command.arg("--").arg(page);
    }
    // The token goes in the environment, not on a command line other processes can read.
    if let Some(token) = token {
        command.env("SUBAGENT_TOKEN", token);
    }
    command.spawn().is_ok()
}

fn open_browser(raw_url: &str) {
    let parsed = reqwest::Url::parse(raw_url)
        .unwrap_or_else(|error| die(format!("invalid dashboard URL '{raw_url}': {error}")));
    if !matches!(parsed.scheme(), "http" | "https") {
        die(format!(
            "refusing to open non-http(s) URL: {}",
            parsed.scheme()
        ));
    }
    let safe_url = parsed.as_str();
    if safe_url
        .chars()
        .any(|c| matches!(c, '\r' | '\n' | '"' | '&' | '|' | '<' | '>' | '^' | '%'))
    {
        die("refusing to open URL containing unsafe shell characters");
    }
    #[cfg(windows)]
    let _ = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", safe_url])
        .status();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(safe_url).status();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(safe_url).status();
}

fn parse_csv(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect()
}

/// The live skill (`SKILL.md` format) from the gateway's `GET /skill`.
async fn fetch_live_skill(base: &str, token: Option<&str>) -> Result<String, String> {
    let url = format!("{}/skill?format=skill", base.trim_end_matches('/'));
    let mut request = reqwest::Client::new().get(&url);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("could not reach {base}: {error}"))?;
    let status = response.status();
    let text = response.text().await.map_err(|error| error.to_string())?;
    if !status.is_success() {
        return Err(format!("GET /skill: HTTP {}: {text}", status.as_u16()));
    }
    Ok(text)
}

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();
    let cli = Cli::parse();
    let token = cli
        .token
        .filter(|v| !v.is_empty())
        .or_else(|| {
            std::env::var("GATEWAY_TOKEN")
                .ok()
                .filter(|v| !v.is_empty())
        });
    let url = cli.url.clone();
    let as_json = cli.json;
    let client = GatewayClient::new(&cli.url, token.clone());

    match cli.command {
        Command::Health => {
            let reply = client
                .call(reqwest::Method::GET, "/health", None)
                .await
                .unwrap_or_else(|error| die(error));
            if as_json {
                print_json(&reply);
            } else {
                println!(
                    "ok ({} — {})",
                    url,
                    reply["status"].as_str().unwrap_or("ok")
                );
            }
        }
        Command::Mcp => {
            if let Err(error) = serve_stdio(&url, token).await {
                die(error);
            }
        }
        Command::InstallSkill { all, live, harness } => {
            let paths = if live {
                let content = fetch_live_skill(&url, token.as_deref())
                    .await
                    .unwrap_or_else(|error| die(error));
                let home = subagent_gateway::skill::user_home()
                    .unwrap_or_else(|| die("could not determine home directory"));
                let paths = subagent_gateway::skill::install_live(&home, &content, harness.as_deref())
                    .unwrap_or_else(|error| die(format!("could not install skill: {error}")));
                if paths.is_empty() {
                    die("no harness found on this computer: name one with --harness");
                }
                paths
            } else {
                subagent_gateway::skill::install_global(all)
                    .unwrap_or_else(|error| die(format!("could not install skill: {error}")))
            };
            if as_json {
                let strings: Vec<String> = paths
                    .iter()
                    .map(|p| p.to_string_lossy().to_string())
                    .collect();
                print_json(&json!({
                    "skill": subagent_gateway::skill::SKILL_NAME,
                    "installed": strings,
                }));
            } else {
                println!(
                    "installed {} skill '{}' ({} locations):",
                    if live { "live" } else { "global" },
                    subagent_gateway::skill::SKILL_NAME,
                    paths.len()
                );
                for path in paths {
                    println!("  {}", path.display());
                }
            }
        }
        Command::Run {
            task,
            task_file,
            workspace,
            model,
            provider,
            system,
            context,
            context_file,
            tools,
            skills,
            label,
            max_turns,
            timeout,
            detach,
            follow,
        } => {
            if task_file.as_deref() == Some("-") && context_file.as_deref() == Some("-") {
                die("cannot read both --task-file and --context-file from stdin ('-')");
            }
            let task = match (task, task_file) {
                (Some(task), _) => task,
                (None, Some(path)) => read_text(&path, "task"),
                (None, None) => die("give a task, or --task-file"),
            };
            if task.trim().is_empty() {
                die("the task is empty");
            }
            let context =
                context.or_else(|| context_file.map(|path| read_text(&path, "context")));
            let tools = tools.map(|tools| {
                if tools == "*" {
                    vec!["*".to_string()]
                } else {
                    parse_csv(&tools)
                }
            });
            let skills: Vec<Value> = skills
                .iter()
                .map(|raw| {
                    subagent_gateway::skills::skill_arg(raw)
                        .and_then(|skill| serde_json::to_value(skill).map_err(|e| e.to_string()))
                        .unwrap_or_else(|error| die(error))
                })
                .collect();
            let body = json!({
                "task": task,
                "workspace": workspace,
                "model": model,
                "provider": provider,
                "system": system,
                "context": context,
                "tools": tools,
                "skills": skills,
                "label": label,
                "max_turns": max_turns,
                "timeout_s": timeout,
            });
            let job = client
                .call(reqwest::Method::POST, "/jobs", Some(body))
                .await
                .unwrap_or_else(|error| die(error));
            let id = job
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let key = job
                .get("review_key")
                .and_then(Value::as_str)
                .map(str::to_string);
            let warnings = job.get("warnings").cloned().unwrap_or_else(|| json!([]));
            if !as_json {
                eprintln!("job {id}");
                eprintln!(
                    "review key {} (needed to accept or reject; not shown again later)",
                    key.as_deref().unwrap_or("?")
                );
                for warning in list(&warnings) {
                    eprintln!("warning: {warning}");
                }
            }
            if detach {
                if as_json {
                    print_json(&job);
                } else {
                    println!("{id}");
                }
                return;
            }
            finish_run(
                &client,
                &id,
                follow && !as_json,
                None,
                as_json,
                Some((&key, &warnings)),
            )
            .await;
        }
        Command::List { status, limit } => {
            let mut params = Vec::new();
            if let Some(status) = status {
                params.push(format!("status={}", encode_component(&status)));
            }
            if let Some(limit) = limit {
                params.push(format!("limit={limit}"));
            }
            let path = if params.is_empty() {
                "/jobs".to_string()
            } else {
                format!("/jobs?{}", params.join("&"))
            };
            let jobs = client
                .call(reqwest::Method::GET, &path, None)
                .await
                .unwrap_or_else(|error| die(error));
            if as_json {
                print_json(&jobs);
                return;
            }
            for job in jobs.as_array().cloned().unwrap_or_default() {
                println!(
                    "{}  {:<9} {:<24} {}",
                    job["id"].as_str().unwrap_or(""),
                    job["status"].as_str().unwrap_or(""),
                    format!(
                        "{}/{}",
                        job["provider"].as_str().unwrap_or(""),
                        job["model"].as_str().unwrap_or("")
                    ),
                    truncate(job["task"].as_str().unwrap_or(""), 60)
                );
            }
        }
        Command::Show { id, follow } => {
            let encoded = encode_component(&id);
            let job = if follow {
                wait_for(&client, &id, !as_json, None)
                    .await
                    .unwrap_or_default()
            } else {
                client
                    .call(reqwest::Method::GET, &format!("/jobs/{encoded}"), None)
                    .await
                    .unwrap_or_else(|error| die(error))
            };
            if as_json {
                print_json(&job);
                return;
            }
            println!(
                "job {}  [{}]",
                job["id"].as_str().unwrap_or(""),
                job["status"].as_str().unwrap_or("")
            );
            println!(
                "{}/{}  {}",
                job["provider"].as_str().unwrap_or(""),
                job["model"].as_str().unwrap_or(""),
                job["workspace"].as_str().unwrap_or("")
            );
            println!("task: {}", job["task"].as_str().unwrap_or(""));
            if let Some(skills) = job["skills"].as_array().filter(|skills| !skills.is_empty()) {
                let names: Vec<String> = skills
                    .iter()
                    .map(|skill| {
                        format!(
                            "{} ({})",
                            skill["name"].as_str().unwrap_or("?"),
                            skill["source"].as_str().unwrap_or("?")
                        )
                    })
                    .collect();
                println!("skills: {}", names.join(", "));
            }
            if !follow {
                if let Some(events) = job.get("events").and_then(Value::as_array) {
                    for event in events {
                        print_event(event);
                    }
                }
            }
            if let Some(output) = job.get("output").and_then(Value::as_str) {
                println!("\n--- output ---\n{output}");
            }
            if let Some(error) = job.get("error").and_then(Value::as_str) {
                eprintln!("\n--- error ---\n{error}");
            }
        }
        Command::Send {
            id,
            interrupt,
            message,
            message_file,
            wait,
            follow,
            timeout,
        } => {
            let text = match (message, message_file) {
                (Some(text), _) => text,
                (None, Some(path)) => read_text(&path, "message"),
                (None, None) => die("give a message, or --message-file"),
            };
            if text.trim().is_empty() {
                die("the message is empty");
            }
            let encoded = encode_component(&id);
            let reply = client
                .call(
                    reqwest::Method::POST,
                    &format!("/jobs/{encoded}/messages"),
                    Some(json!({ "message": text, "interrupt": interrupt, "from": "cli" })),
                )
                .await
                .unwrap_or_else(|error| die(error));
            if wait || follow {
                let deadline =
                    timeout.map(|seconds| Instant::now() + Duration::from_secs(seconds));
                finish_run(&client, &id, follow && !as_json, deadline, as_json, None).await;
            } else if as_json {
                print_json(&reply);
            } else {
                println!("continued {id}");
            }
        }
        Command::Cancel { id } => {
            let encoded = encode_component(&id);
            let reply = client
                .call(reqwest::Method::POST, &format!("/jobs/{encoded}/cancel"), None)
                .await
                .unwrap_or_else(|error| die(error));
            if as_json {
                print_json(&reply);
            } else {
                println!("{reply}");
            }
        }
        Command::Reviews { state, limit } => {
            let mut params = Vec::new();
            if let Some(state) = state {
                params.push(format!("state={}", encode_component(&state)));
            }
            if let Some(limit) = limit {
                params.push(format!("limit={limit}"));
            }
            let path = if params.is_empty() {
                "/reviews".to_string()
            } else {
                format!("/reviews?{}", params.join("&"))
            };
            let reviews = client
                .call(reqwest::Method::GET, &path, None)
                .await
                .unwrap_or_else(|error| die(error));
            if as_json {
                print_json(&reviews);
                return;
            }
            for item in reviews.as_array().cloned().unwrap_or_default() {
                let job = &item["job"];
                let flags = item["concerns"].as_array().map_or(0, Vec::len);
                println!(
                    "{}  {:<9} {:<9} run {}  files={}  flags={}  {}",
                    job["id"].as_str().unwrap_or(""),
                    job["review"].as_str().unwrap_or("-"),
                    job["status"].as_str().unwrap_or(""),
                    item["round"],
                    item["files"],
                    flags,
                    truncate(job["task"].as_str().unwrap_or(""), 50)
                );
            }
        }
        Command::Review { id } => show_review(&client, &id, as_json).await,
        Command::Wait {
            id,
            follow,
            timeout,
        } => {
            let deadline = timeout.map(|seconds| Instant::now() + Duration::from_secs(seconds));
            finish_run(&client, &id, follow && !as_json, deadline, as_json, None).await;
        }
        Command::Accept { id, key, note } => {
            let body = json!({ "decision": "accept", "key": key, "note": note });
            let job = decide(&client, &id, body).await;
            if as_json {
                print_json(&job);
            } else {
                println!("accepted {id}");
            }
        }
        Command::Reject {
            id,
            note,
            key,
            retry,
            detach,
        } => {
            let body =
                json!({ "decision": "reject", "key": key, "note": note, "retry": retry });
            let job = decide(&client, &id, body).await;
            if detach {
                if as_json {
                    print_json(&job);
                } else {
                    eprintln!(
                        "rejected {id}; the subagent is trying again. `subagent wait {id}` waits for it"
                    );
                    println!("{id}");
                }
            } else if retry {
                finish_run(&client, &id, false, None, as_json, None).await;
            } else if as_json {
                print_json(&job);
            } else {
                println!("rejected {id}");
            }
        }
        Command::Provider { action } => match action {
            ProviderCommand::List => {
                let providers = client
                    .call(reqwest::Method::GET, "/providers", None)
                    .await
                    .unwrap_or_else(|error| die(error));
                if as_json {
                    print_json(&providers);
                    return;
                }
                for provider in providers.as_array().cloned().unwrap_or_default() {
                    print_provider_row(&provider);
                }
            }
            ProviderCommand::Show { name } => {
                let encoded = encode_component(&name);
                let provider = client
                    .call(reqwest::Method::GET, &format!("/providers/{encoded}"), None)
                    .await
                    .unwrap_or_else(|error| die(error));
                if as_json {
                    print_json(&provider);
                } else {
                    print_provider_row(&provider);
                }
            }
            ProviderCommand::Add {
                name,
                base_url,
                api_key,
                api_key_stdin,
                api_key_env,
                protocol,
                model,
                models,
                timeout,
                max_tokens,
                command_args,
            } => {
                let api_key = if api_key_stdin {
                    Some(
                        read_text("-", "API key")
                            .trim_end_matches(&['\r', '\n'][..])
                            .to_string(),
                    )
                } else {
                    api_key
                };
                let models = models.map(|raw| parse_csv(&raw));
                let command = if command_args.is_empty() {
                    None
                } else {
                    Some(command_args)
                };
                let mut body = json!({ "name": name });
                let obj = body.as_object_mut().unwrap();
                if let Some(v) = base_url {
                    obj.insert("base_url".into(), json!(v));
                }
                if let Some(v) = api_key {
                    obj.insert("api_key".into(), json!(v));
                }
                if let Some(v) = api_key_env {
                    obj.insert("api_key_env".into(), json!(v));
                }
                if let Some(v) = protocol {
                    obj.insert("protocol".into(), json!(v));
                }
                if let Some(v) = models {
                    obj.insert("models".into(), json!(v));
                }
                if let Some(v) = model {
                    obj.insert("default_model".into(), json!(v));
                }
                if let Some(v) = timeout {
                    obj.insert("timeout_s".into(), json!(v));
                }
                if let Some(v) = max_tokens {
                    obj.insert("max_tokens".into(), json!(v));
                }
                if let Some(v) = command {
                    obj.insert("command".into(), json!(v));
                }
                let saved = client
                    .call(reqwest::Method::POST, "/providers", Some(body))
                    .await
                    .unwrap_or_else(|error| die(error));
                if as_json {
                    print_json(&saved);
                } else {
                    print_provider_row(&saved);
                }
            }
            ProviderCommand::Detect { name, replace } => {
                let encoded = encode_component(&name);
                let path = if replace {
                    format!("/providers/{encoded}/detect?replace=true")
                } else {
                    format!("/providers/{encoded}/detect")
                };
                let updated = client
                    .call(reqwest::Method::POST, &path, None)
                    .await
                    .unwrap_or_else(|error| die(error));
                if as_json {
                    print_json(&updated);
                } else {
                    print_provider_row(&updated);
                }
            }
            ProviderCommand::SetModel {
                name,
                model,
                models,
            } => {
                let encoded = encode_component(&name);
                let mut body = json!({ "default_model": model });
                if let Some(raw) = models {
                    body["models"] = json!(parse_csv(&raw));
                }
                let updated = client
                    .call(
                        reqwest::Method::PATCH,
                        &format!("/providers/{encoded}"),
                        Some(body),
                    )
                    .await
                    .unwrap_or_else(|error| die(error));
                if as_json {
                    print_json(&updated);
                } else {
                    print_provider_row(&updated);
                }
            }
            ProviderCommand::Remove { name } => {
                let encoded = encode_component(&name);
                let deleted = client
                    .call(
                        reqwest::Method::DELETE,
                        &format!("/providers/{encoded}"),
                        None,
                    )
                    .await
                    .unwrap_or_else(|error| die(error));
                if as_json {
                    print_json(&deleted);
                } else {
                    println!("removed provider {name}");
                }
            }
        },
        Command::Skill { action } => match action {
            SkillCommand::Add {
                path,
                name,
                description,
            } => {
                let mut skill = subagent_gateway::skills::read_skill_file(std::path::Path::new(&path))
                    .unwrap_or_else(|error| die(error));
                if name.is_some() {
                    skill.name = name;
                }
                if description.is_some() {
                    skill.description = description;
                }
                let body = serde_json::to_value(&skill).unwrap_or_else(|error| die(error));
                let saved = client
                    .call(reqwest::Method::POST, "/skills", Some(body))
                    .await
                    .unwrap_or_else(|error| die(error));
                if as_json {
                    print_json(&saved);
                } else {
                    println!(
                        "saved skill {} ({} bytes): {}",
                        saved["name"].as_str().unwrap_or("?"),
                        saved["bytes"],
                        saved["description"].as_str().unwrap_or("")
                    );
                }
            }
            SkillCommand::List => {
                let skills = client
                    .call(reqwest::Method::GET, "/skills", None)
                    .await
                    .unwrap_or_else(|error| die(error));
                if as_json {
                    print_json(&skills);
                    return;
                }
                let skills = skills.as_array().cloned().unwrap_or_default();
                if skills.is_empty() {
                    eprintln!("no saved skills: add one with `subagent skill add <path>`");
                }
                for skill in skills {
                    println!(
                        "{:<24} {:>7}  {}",
                        skill["name"].as_str().unwrap_or(""),
                        skill["bytes"],
                        truncate(skill["description"].as_str().unwrap_or(""), 90)
                    );
                }
            }
            SkillCommand::Show { name } => {
                let encoded = encode_component(&name);
                let skill = client
                    .call(reqwest::Method::GET, &format!("/skills/{encoded}"), None)
                    .await
                    .unwrap_or_else(|error| die(error));
                if as_json {
                    print_json(&skill);
                } else {
                    eprintln!(
                        "{}: {}",
                        skill["name"].as_str().unwrap_or("?"),
                        skill["description"].as_str().unwrap_or("")
                    );
                    println!("{}", skill["content"].as_str().unwrap_or(""));
                }
            }
            SkillCommand::Rm { name } => {
                let encoded = encode_component(&name);
                let deleted = client
                    .call(reqwest::Method::DELETE, &format!("/skills/{encoded}"), None)
                    .await
                    .unwrap_or_else(|error| die(error));
                if as_json {
                    print_json(&deleted);
                } else {
                    println!("removed skill {name}");
                }
            }
        },
        Command::Providers => {
            let providers = client
                .call(reqwest::Method::GET, "/providers", None)
                .await
                .unwrap_or_else(|error| die(error));
            if as_json {
                print_json(&providers);
                return;
            }
            for provider in providers.as_array().cloned().unwrap_or_default() {
                print_provider_row(&provider);
            }
        }
        Command::Models => {
            let models = client
                .call(reqwest::Method::GET, "/models", None)
                .await
                .unwrap_or_else(|error| die(error));
            if as_json {
                print_json(&models);
                return;
            }
            for model in models.as_array().cloned().unwrap_or_default() {
                let star = if model["default"].as_bool().unwrap_or(false) {
                    "*"
                } else {
                    " "
                };
                println!(
                    "{star} {}/{}",
                    model["provider"].as_str().unwrap_or(""),
                    model["model"].as_str().unwrap_or("")
                );
            }
        }
        Command::Dashboard { page, browser } => {
            let page = page.unwrap_or_default();
            let page = page.trim().trim_start_matches('#').trim_matches('/');
            if !page
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.'))
            {
                die(format!("'{page}' is not a dashboard page (try reviews or settings/providers)"));
            }
            if browser || !open_app_window(&url, token.as_deref(), page) {
                if page.is_empty() {
                    open_browser(&url);
                } else {
                    open_browser(&format!("{}/#{page}", url.trim_end_matches('/')));
                }
            }
        }
    }
}
