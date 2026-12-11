# subagent-gateway

A local **control plane for subagents**. Register any model provider once, then let agent
harnesses (Claude Code, Codex, Gemini CLI, or anything with a shell) delegate tasks to those
models as subagents - each with its own workspace, tool loop, and live view on a dashboard.

- **Rust backend** (axum + tokio) - one small binary.
- **TypeScript dashboard** (React + Vite) - watch every subagent work in real time.
- **CLI** (`subagent`) - the integration point other harnesses call.
- No hardcoded providers: give a base URL and key, and the gateway auto-detects the wire
  protocol and discovers the model list.

## How it fits together

```
Claude Code / Codex / Gemini CLI / you
        │  subagent run --workspace DIR "task"
        ▼
subagent  (CLI client)
        │  HTTP
        ▼
subagent-gateway  ────────────────►  dashboard (React, SSE)
  ├─ provider registry (JSON)          ─ live cards per subagent
  ├─ protocol adapters                 ─ status, tool calls, output
  │    openai chat · openai responses
  │    anthropic · gemini · cli
  ├─ subagent loop (tools: files, web, shell)
  └─ SQLite (jobs, transcripts, events)
        │
        ▼
LM Studio · OpenAI · Anthropic · Gemini · OpenRouter · any CLI agent
```

## Features

- **Provider auto-detection** - `base_url` + `api_key` is enough. The gateway probes the
  endpoint to tell Chat Completions from Responses from Anthropic Messages from Gemini, and
  pulls the model list from `GET /models` when the provider supports it.
- **Five adapter types** - `openai_chat`, `openai_responses`, `anthropic`, `gemini`, and
  `cli` (runs an installed agent CLI headlessly - the clean way to use a subscription).
- **Real subagent tool loop** - file tools (`read_file`, `write_file`, `list_dir`,
  `search_files`), `web_fetch`, and an opt-in `run_command`. Tools are sandboxed to the job's
  workspace.
- **Multi-turn sessions** - continue any finished subagent with `POST /jobs/{id}/messages`.
- **Review before accepting** - each run ends with a report of the files changed (with line
  diffs) and commands run, as seen by the gateway, and stays `pending` until the main agent
  accepts or rejects it. Subagents cannot decide their own review.
- **Live dashboard** - every job streams over SSE; click a card for its transcript.
- **Parallelism** - up to `SUBAGENT_MAX_PARALLEL` subagents at once (default 4), the rest queue.

## Quickstart

Requirements: Rust (MSVC toolchain), Node + pnpm.

```bash
# 1. build the backend
cargo build --release

# 2. build the dashboard
cd ui && pnpm install && pnpm build && cd ..

# 3. run it
target/release/subagent-gateway
# → http://127.0.0.1:8077  (dashboard + API)
```

Then register a provider:

```bash
curl -X POST http://127.0.0.1:8077/providers \
  -H "Content-Type: application/json" \
  -d '{"name": "lmstudio", "base_url": "http://localhost:1234/v1"}'
```

The response shows what was detected (`detected_protocol`, `models`). Now delegate:

```bash
target/release/subagent run --workspace C:/Dev/my-repo "find why the tests fail and fix it"
```

Or use the CLI on your PATH (`cargo install --path .` installs `subagent`).

## Registering providers

Anything that speaks an OpenAI-style, Anthropic or Gemini API works. Secrets can stay in
environment variables via `$ENV_VAR` references.

```bash
# local models (LM Studio, Ollama, vLLM)
curl -X POST localhost:8077/providers -H "Content-Type: application/json" \
  -d '{"name":"lmstudio","base_url":"http://localhost:1234/v1"}'

# OpenAI (Chat Completions or Responses - auto-detected)
curl -X POST localhost:8077/providers -H "Content-Type: application/json" \
  -d '{"name":"openai","base_url":"https://api.openai.com/v1","api_key":"$OPENAI_API_KEY"}'

# Anthropic (native Messages API)
curl -X POST localhost:8077/providers -H "Content-Type: application/json" \
  -d '{"name":"anthropic","base_url":"https://api.anthropic.com/v1","api_key":"$ANTHROPIC_API_KEY","protocol":"anthropic","models":["claude-sonnet-4-5"],"default_model":"claude-sonnet-4-5"}'

# Gemini (native generateContent)
curl -X POST localhost:8077/providers -H "Content-Type: application/json" \
  -d '{"name":"gemini","base_url":"https://generativelanguage.googleapis.com/v1beta","api_key":"$GEMINI_API_KEY","protocol":"gemini","models":["gemini-2.5-flash"],"default_model":"gemini-2.5-flash"}'

# OpenRouter (one key, hundreds of models)
curl -X POST localhost:8077/providers -H "Content-Type: application/json" \
  -d '{"name":"openrouter","base_url":"https://openrouter.ai/api/v1","api_key":"$OPENROUTER_API_KEY"}'
```

Providers live in `data/providers.json` - edit by hand or through the API. See
[providers.example.json](providers.example.json) for a full file.

### Using subscriptions (Claude Code, Codex, Gemini CLI)

Subscription tokens are OAuth credentials owned by the official CLIs; reusing them from
another harness violates their terms and breaks on rotation. Instead, make the CLI itself a
provider - the subagent *is* the official client:

```bash
curl -X POST localhost:8077/providers -H "Content-Type: application/json" \
  -d '{"name":"claude-sub","protocol":"cli","command":["claude","-p"]}'
```

`command` is the program plus fixed args; the task is appended as the last argument. The
subagent then uses your Claude Code subscription exactly as if you ran `claude -p` yourself.
Same for `["codex","exec"]` and `["gemini","-p"]`. CLI providers don't use the gateway's own
tools - the CLI brings its own.

## CLI

```
subagent run [OPTIONS] <TASK>      start a subagent and wait for its answer
  --workspace <DIR>                 folder the subagent's tools operate in
  --provider <NAME> --model <M>      pick a model ("provider/model" also works)
  --system <TEXT>                   steer the subagent
  --context <TEXT>                  extra material appended to the task
  --tools <LIST>                    comma-separated allowlist, or "*"
  --label <NAME>                    who spawned it (shows on the dashboard)
  --max-turns <N>                   model turns before giving up
  --detach                          print the job id and return
  --follow                          print live events while waiting

subagent list [--status STATUS]    recent jobs
subagent show <ID> [--follow]      transcript + output
subagent review <ID>               files changed, commands run and their results
subagent accept <ID> --key <KEY> [--note TEXT]  accept the work
subagent reject <ID> <NOTE> --key <KEY> [--retry]  reject it; --retry sends the note back to the subagent
subagent cancel <ID>              stop a running subagent
subagent providers               registered providers
subagent models                  every available provider/model
subagent dashboard               open the dashboard
```

`subagent run` prints only the final answer on stdout (exit 0), so a harness can capture it
cleanly; diagnostics and the review report go to stderr, and failures exit 1.

`<KEY>` is the job's review key, which `subagent run` prints on stderr. It is given only to
whoever started the job; a lost key cannot be recovered.

## Wiring other harnesses

Any harness with a shell tool can call the CLI. For example, tell Claude Code:

```text
When you need a subtask done by another model, run:
  subagent run --workspace <repo> --label claude-code --follow "<task>"
`subagent models` lists what is available. Do not trust its answer yet: read the review on
stderr, inspect the changed files yourself and check the commands' results. Then run
`subagent accept <id> --key <key>`, or `subagent reject <id> "what is wrong" --retry --key <key>`.
The review key is on stderr too: keep it, and never put it in a subagent's task or context.
```

Codex CLI and Gemini CLI work the same way through their shell tools. A native MCP server
for harnesses that prefer tools over shells is on the roadmap.

## API

| Method | Path | Meaning |
|---|---|---|
| GET | `/health` | liveness |
| GET/POST | `/providers` | list / upsert a provider (auto-detects protocol + models) |
| DELETE | `/providers/{name}` | remove a provider |
| POST | `/providers/{name}/detect` | re-run detection and discovery |
| GET | `/models` | flat list of provider/models |
| POST | `/jobs` | start a subagent `{task, workspace?, provider?, model?, system?, context?, tools?, max_turns?, label?}`; the reply's `review_key` is needed to review it |
| GET | `/jobs?status=&limit=` | list jobs |
| GET | `/jobs/{id}` | job detail: transcript + events |
| POST | `/jobs/{id}/cancel` | ask a running job to stop |
| POST | `/jobs/{id}/messages` | continue the session `{message}` |
| GET | `/jobs/{id}/review` | review state plus the evidence from each run |
| POST | `/jobs/{id}/review` | decide it `{decision: "accept" or "reject", key, note?, retry?}` |
| GET | `/jobs/{id}/events` | SSE stream for one job (replays history, then live) |
| GET | `/events` | SSE stream for all jobs (the dashboard) |
| GET | `/` | dashboard |

## Configuration

Environment variables (or a `.env` file):

| Variable | Default | Meaning |
|---|---|---|
| `SUBAGENT_BIND` | `127.0.0.1:8077` | listen address |
| `SUBAGENT_DATA_DIR` | `data` | providers.json, sessions.db, workspaces |
| `SUBAGENT_UI_DIR` | `ui/dist` | built dashboard |
| `SUBAGENT_MAX_PARALLEL` | `4` | concurrent subagents |
| `SUBAGENT_MAX_TURNS` | `16` | model turns per subagent |
| `SUBAGENT_ALLOW_SHELL` | `0` | expose the `run_command` tool |
| `SUBAGENT_SHELL_TIMEOUT` | `120` | seconds per command |
| `GATEWAY_TOKEN` | unset | require `Authorization: Bearer …` on API calls |

## Security notes

- Binds to localhost by default; set `GATEWAY_TOKEN` before exposing it further.
- The shell tool can run anything on your machine - it is off unless `SUBAGENT_ALLOW_SHELL=1`.
- The review key stops a subagent from approving itself through the CLI or API. It is not full
  isolation: a subagent with a shell (or a CLI agent) runs as your user, so it could still edit
  the gateway's database directly.
- File tools are sandboxed to the job's workspace, and API keys never leave the server
  (responses omit them).

## Project layout

```
src/
  main.rs                server entry
  bin/subagent.rs        CLI client
  config.rs              env-driven settings
  dto.rs                 API request/response shapes
  messages.rs            canonical conversation format
  providers/
    mod.rs               provider registry (JSON file)
    detect.rs            protocol detection + model discovery
    adapters/            openai_chat · openai_responses · anthropic · gemini · cli_agent
  agent/
    mod.rs               the subagent loop
    tools/               file · web · shell tools
  jobs.rs                background job engine
  review.rs              evidence for reviewing a run
  store.rs               SQLite jobs/transcripts/events
  events.rs              SSE broadcast bus
  api/                   axum routes
ui/                      React + TypeScript dashboard
tests/gateway.rs         end-to-end tests against a fake multi-protocol provider
```

## Tests

```bash
cargo test        # backend: registry, all four protocols, tool loop, sessions, CLI provider
cd ui && pnpm build   # type-check + build the dashboard
```
