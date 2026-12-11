//! `subagent`: CLI client for the gateway, for harnesses and humans.
//!
//! Other agent harnesses (Claude Code, Codex, Gemini CLI) call this through
//! their shell tool to spawn subagents: point one at a folder, give it a task,
//! and get the final answer back on stdout.
use std::time::Duration;

use clap::{Parser, Subcommand};
use serde_json::{json, Value};

#[derive(Parser)]
#[command(name = "subagent", about = "Run tasks on the subagent gateway")]
struct Cli {
    /// Gateway base URL
    #[arg(long, env = "SUBAGENT_URL", default_value = "http://127.0.0.1:8077", global = true)]
    url: String,
    /// Bearer token, when the gateway requires one
    #[arg(long, env = "SUBAGENT_TOKEN", global = true)]
    token: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start a subagent and wait for its answer
    Run {
        /// What the subagent should do
        task: String,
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
        #[arg(long)]
        context: Option<String>,
        /// Comma-separated tool allowlist, or "*"
        #[arg(long)]
        tools: Option<String>,
        #[arg(long)]
        label: Option<String>,
        #[arg(long)]
        max_turns: Option<u32>,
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
    },
    /// Show a job's transcript
    Show {
        id: String,
        /// Keep following the job until it finishes
        #[arg(long)]
        follow: bool,
    },
    /// Ask a running subagent to stop
    Cancel { id: String },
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
    },
    /// List providers
    Providers,
    /// List models
    Models,
    /// Open the dashboard in a browser
    Dashboard,
}

struct Client {
    base: String,
    token: Option<String>,
    http: reqwest::Client,
}

impl Client {
    fn new(base: &str, token: Option<String>) -> Self {
        Self {
            base: base.trim_end_matches('/').to_string(),
            token,
            http: reqwest::Client::new(),
        }
    }

    async fn call(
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
        _ => {}
    }
}

async fn wait_for(client: &Client, id: &str, follow: bool) -> Value {
    let mut seen = 0i64;
    loop {
        let job = match client
            .call(reqwest::Method::GET, &format!("/jobs/{id}"), None)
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
            return job;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// Print the evidence for every run since the last accepted one, on stderr:
/// stdout stays reserved for the subagent's answer.
fn print_review(review: &Value, key: Option<&str>) {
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
        for file in &files {
            eprintln!(
                "  {:<9} {}",
                file["change"].as_str().unwrap_or("?"),
                file["path"].as_str().unwrap_or("?")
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
            eprintln!("  [{code}] {}", command["command"].as_str().unwrap_or("?"));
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
            let key = key.unwrap_or("<REVIEW KEY>");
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

async fn show_review(client: &Client, id: &str, key: Option<&str>) {
    match client
        .call(reqwest::Method::GET, &format!("/jobs/{id}/review"), None)
        .await
    {
        Ok(review) => print_review(&review, key),
        Err(error) => die(format!("could not load the review: {error}")),
    }
}

async fn decide(client: &Client, id: &str, body: Value) -> Value {
    match client
        .call(reqwest::Method::POST, &format!("/jobs/{id}/review"), Some(body))
        .await
    {
        Ok(job) => job,
        Err(error) => die(error),
    }
}

/// Wait for a run, print its answer on stdout and its review on stderr.
async fn finish_run(client: &Client, id: &str, key: Option<&str>, follow: bool) {
    let job = wait_for(client, id, follow).await;
    let status = job.get("status").and_then(Value::as_str).unwrap_or("");
    let done = status == "done";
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
    show_review(client, id, key).await;
    if !done {
        std::process::exit(1);
    }
}

fn open_browser(url: &str) {
    #[cfg(windows)]
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .status();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).status();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(url).status();
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let url = cli.url.clone();
    let client = Client::new(&cli.url, cli.token);

    match cli.command {
        Command::Run {
            task,
            workspace,
            model,
            provider,
            system,
            context,
            tools,
            label,
            max_turns,
            detach,
            follow,
        } => {
            let tools = tools.map(|tools| {
                if tools == "*" {
                    vec!["*".to_string()]
                } else {
                    tools
                        .split(',')
                        .map(|tool| tool.trim().to_string())
                        .filter(|tool| !tool.is_empty())
                        .collect()
                }
            });
            let body = json!({
                "task": task,
                "workspace": workspace,
                "model": model,
                "provider": provider,
                "system": system,
                "context": context,
                "tools": tools,
                "label": label,
                "max_turns": max_turns,
            });
            let job = match client.call(reqwest::Method::POST, "/jobs", Some(body)).await {
                Ok(job) => job,
                Err(error) => die(error),
            };
            let id = job
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            // Shown up front: if this process is killed while waiting, the key
            // would otherwise be lost.
            let key = job.get("review_key").and_then(Value::as_str);
            eprintln!("job {id}");
            eprintln!("review key {} (needed to accept or reject; not shown again later)", key.unwrap_or("?"));
            if detach {
                println!("{id}");
                return;
            }
            finish_run(&client, &id, key, follow).await;
        }
        Command::List { status } => {
            let path = match status {
                Some(status) => format!("/jobs?status={status}"),
                None => "/jobs".to_string(),
            };
            let jobs = match client.call(reqwest::Method::GET, &path, None).await {
                Ok(jobs) => jobs,
                Err(error) => die(error),
            };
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
            let job = if follow {
                wait_for(&client, &id, true).await
            } else {
                match client
                    .call(reqwest::Method::GET, &format!("/jobs/{id}"), None)
                    .await
                {
                    Ok(job) => job,
                    Err(error) => die(error),
                }
            };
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
        Command::Cancel { id } => {
            match client
                .call(reqwest::Method::POST, &format!("/jobs/{id}/cancel"), None)
                .await
            {
                Ok(reply) => println!("{reply}"),
                Err(error) => die(error),
            }
        }
        Command::Review { id } => show_review(&client, &id, None).await,
        Command::Accept { id, key, note } => {
            let body = json!({ "decision": "accept", "key": key, "note": note });
            decide(&client, &id, body).await;
            println!("accepted {id}");
        }
        Command::Reject { id, note, key, retry } => {
            let body = json!({ "decision": "reject", "key": key, "note": note, "retry": retry });
            decide(&client, &id, body).await;
            if retry {
                finish_run(&client, &id, Some(&key), false).await;
            } else {
                println!("rejected {id}");
            }
        }
        Command::Providers => {
            let providers = match client.call(reqwest::Method::GET, "/providers", None).await {
                Ok(providers) => providers,
                Err(error) => die(error),
            };
            for provider in providers.as_array().cloned().unwrap_or_default() {
                let protocol = provider["detected_protocol"]
                    .as_str()
                    .or_else(|| provider["protocol"].as_str())
                    .unwrap_or("?");
                println!(
                    "{:<16} {:<16} {:<42} {}",
                    provider["name"].as_str().unwrap_or(""),
                    protocol,
                    provider["base_url"].as_str().unwrap_or(""),
                    provider["models"]
                        .as_array()
                        .map(|models| models
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", "))
                        .unwrap_or_default()
                );
            }
        }
        Command::Models => {
            let models = match client.call(reqwest::Method::GET, "/models", None).await {
                Ok(models) => models,
                Err(error) => die(error),
            };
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
        Command::Dashboard => open_browser(&url),
    }
}
