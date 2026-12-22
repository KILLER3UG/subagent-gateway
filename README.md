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
  ├─ provider registry (JSON)          ─ live board of subagents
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
- **Real subagent tool loop** - file tools (`read_file`, `write_file`, `edit_file`,
  `list_dir`, `search_files`), `web_fetch`, and an opt-in `run_command`. Tools are sandboxed to
  the job's workspace. `edit_file` is an exact find/replace (one edit or several, all or
  nothing), so changing a large file never means resending all of it.
- **Resilient provider calls** - a configurable reply timeout with errors that name the real
  cause, and retries with exponential backoff for connection failures, 408, 429 and 5xx
  (honouring `Retry-After`). Timeouts are not retried: the same request would time out again.
- **Multi-turn sessions** - continue any finished subagent with `POST /jobs/{id}/messages`. Add
  `"interrupt": true` to change the goal of one that is still running: it drops its current step
  and goes on in the same run. When a person does this in the dashboard, `wait_job` and `get_job`
  tell the main agent in `goal_changed_by_user`.
- **Review before accepting** - each run ends with a report of the files changed (with line
  diffs) and commands run, as seen by the gateway, and stays `pending` until the main agent
  accepts or rejects it. Subagents cannot decide their own review. Changes are attributed:
  the gateway records what the job's file tools wrote, so edits made by someone else during
  the run are listed apart, a file changed again after the subagent wrote it is flagged, and
  leftover scratch files (`.scratch_*`, `*.bak`, `tmp_*`...) are flagged.
- **No two jobs on one file** - a running job owns the files it has written; another job's
  file tools are refused until its run ends, and jobs sharing a folder get a warning.
- **Live dashboard** - every job streams over SSE, grouped by who has it (working,
  with the main agent, finished), with search and what each running job is doing right now.
  Click a job to follow its thinking, tool calls and answers, and to change its goal while it runs.
  Results lists finished runs with their red flags, line diffs and command results. The main agent
  decides on them; with the review key you can too.
- **Parallelism** - up to `SUBAGENT_MAX_PARALLEL` subagents at once (default 4), the rest queue.

## Quickstart

Requirements: Rust, Node + pnpm.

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

Or use the CLI on your PATH (`cargo install --path .` installs `subagent`, `subagent-gateway`
and `subagent-app`, the dashboard window; that one only works on Windows so far).

### Windows system tray launcher

On Windows, run `wscript.exe scripts\start_subagent_gateway.vbs` to run `subagent-gateway`
silently in the background with a tray icon. The diamond shows the state at a glance: outlined
when idle, solid blue with a number while jobs run, a blue centre when results are with the main
agent, a red slash when stopped. A notification appears when new results land. The icon and menu
follow the Windows light/dark theme. The menu has the status, Open dashboard, Results and Settings,
then **Providers** (each one's health and default model), **Connect agents** (Copy MCP config and
the other ways) and **Gateway** (Start with Windows, Open log, Restart, Stop). Restart, Stop and
Quit say how many running and waiting jobs they would end. Stop only stops the gateway on the tray's own port.

The dashboard opens in its own app window (see below): clicking the icon, the menu rows and the
notifications all go there. Without `subagent-app` installed the tray falls back to the browser.

To check the menu's look without starting anything, render it to a PNG:
`powershell -File scripts\subagent_gateway_tray.ps1 -PreviewPath menu.png -PreviewTheme dark`.
To open the dashboard window on a page exactly as the menu does, then exit:
`powershell -File scripts\subagent_gateway_tray.ps1 -Open reviews`.

### Dashboard app window (Windows)

`subagent-app` shows the dashboard as a desktop app rather than a browser tab: its own window and
taskbar entry with the diamond icon, a dark title bar, no address bar or tabs. It is a small
native shell on WebView2 (built into Windows 11) using `tao` and `wry`, the window and webview
layers Tauri is built on. The gateway stays headless; the window only loads its local URL.

```powershell
subagent-app                       # open the dashboard, or bring the open window forward as it is
subagent-app reviews               # ...on Results
subagent-app settings/providers    # ...on Settings > Providers (also: jobs, settings/gateway, settings/connect)
subagent dashboard [PAGE]          # the same from the CLI (--browser for a browser tab)
```

- **One window per gateway.** Opening it again focuses the open window (restoring it if
  minimized) and, when a page is named, moves it there; with no page it leaves the window as it
  is, so nothing half-edited is lost. A gateway on another `--url` gets its own window.
- **Remembers its place.** Size, position and maximized state are saved in
  `%LOCALAPPDATA%\SubagentGateway\window.json`, and reused only if that spot is still on a screen.
- **Token.** With `GATEWAY_TOKEN` (or `SUBAGENT_TOKEN`) set, the window passes it to the dashboard
  once, which stores it; the tray hands its token over in the environment, not the command line.
- **Gateway not running yet?** The window shows a waiting screen and connects when it starts.
- Links to other sites, and any link that asks for a new window, open in your default browser.
  The window loads the gateway at its root, so a `--url` with a path prefix (behind a reverse
  proxy) needs `subagent dashboard --browser`. The WebView2 profile lives in
  `%LOCALAPPDATA%\SubagentGateway\WebView2`.

### Settings in the dashboard

Open **Settings** (bottom of the sidebar, or the gear in the top bar):

- **Providers**: add one from a preset (OpenAI, Anthropic, Gemini, OpenRouter, LM Studio, Ollama,
  Claude Code, Codex, Gemini CLI) or any custom API; **Test** the connection, **Fetch available
  models** and pick which ones to offer, star the default, edit or delete. **Find local servers**
  looks for LM Studio and Ollama on this machine.
- **Gateway**: parallel jobs, turn limit, timeouts, retries, and permissions (shell, private
  fetch, CLI providers). Changes apply to the next job; *Jobs at once* applies after a restart.
- **Connect agents**: copyable MCP config, CLI and HTTP snippets.

## Controlling everything via CLI or MCP

Every gateway capability — adding/updating providers with keys and base URLs, fetching models,
setting default models, running/continuing/cancelling jobs, and reviewing work — is available
from both the `subagent` CLI (with `--json` for scripts) and the built-in stdio MCP server
(`subagent mcp`).

### Provider & model management from the CLI

```bash
# Add or update a provider (auto-detects wire protocol + fetches models)
subagent provider add openai --base-url https://api.openai.com/v1 --api-key-env OPENAI_API_KEY
subagent provider add lmstudio --base-url http://localhost:1234/v1
# Pass a key directly (or via --api-key-stdin to keep it out of shell history)
subagent provider add my-proxy --base-url https://proxy.example/v1 --api-key "sk-..."

# Re-probe protocol and fetch/refresh models from /models
subagent provider fetch-models openai --replace

# Pin a provider's default model
subagent provider set-model openai gpt-4o

# Inspect or remove a provider
subagent provider show openai
subagent provider remove my-proxy
```

### Native MCP server (`subagent mcp`)

Point any MCP-capable harness (Claude Code, Codex, Gemini CLI, Cursor, Antigravity) at
`subagent mcp`:

```json
{
  "mcpServers": {
    "subagent-gateway": {
      "command": "subagent",
      "args": ["mcp"],
      "env": {
        "SUBAGENT_URL": "http://127.0.0.1:8077",
        "SUBAGENT_TOKEN": ""
      }
    }
  }
}
```

Exposed MCP tools:
- **Gateway:** `gateway_health`
- **Providers & models:** `list_providers`, `get_provider`, `upsert_provider`, `detect_provider`,
  `set_provider_model`, `delete_provider`, `list_models`
- **Jobs:** `run_subagent`, `list_jobs`, `get_job`, `wait_job`, `continue_job`, `cancel_job`
- **Reviews:** `list_reviews`, `get_review`, `accept_review`, `reject_review`

## Registering providers

Anything that speaks an OpenAI-style, Anthropic or Gemini API works. Adding one takes its base URL
and its key: paste the key in the dashboard, or pass it as `api_key` (API, MCP) or with
`--api-key-stdin` (CLI).

**Where pasted keys go.** On Windows the gateway keeps a pasted key in Windows Credential Manager
(a generic credential named `subagent-gateway/<provider>/<id>`), and `providers.json` holds only a
reference to it (`"api_key_ref": "keyring:..."`). The key is never sent back by the API, the CLI or
MCP. Replacing the key, switching to an environment variable or deleting the provider removes the
stored credential; jobs already queued or running finish with the key they started with. A saved key
belongs to its base URL: change the URL and the key must be given again. Keys an older version left
in plain text move to Credential Manager the next time the gateway starts. On other systems there is
no supported store yet: a pasted key stays in `providers.json` in plain text, and `GET /providers`,
`subagent providers` and the startup log flag it.

**Environment variables** suit servers and CI: name the variable with `api_key_env` (or use a
`$ENV_VAR` reference in `api_key`). The variable is read when a job runs, so it can live in the
gateway's `.env` file; if it is unset, the job fails with a message naming it. The name must end in
`_API_KEY` (or be one a saved provider already uses), so a new provider cannot send some other
secret from the gateway's environment to its URL. Re-registering with
just the variable name removes a stored key:

```bash
curl -X POST localhost:8077/providers -H "Content-Type: application/json" \
  -d '{"name":"subq","api_key_env":"SUBQ_API_KEY"}'
```

```bash
# local models (LM Studio, Ollama, vLLM)
curl -X POST localhost:8077/providers -H "Content-Type: application/json" \
  -d '{"name":"lmstudio","base_url":"http://localhost:1234/v1"}'

# OpenAI (Chat Completions or Responses - auto-detected)
curl -X POST localhost:8077/providers -H "Content-Type: application/json" \
  -d '{"name":"openai","base_url":"https://api.openai.com/v1","api_key_env":"OPENAI_API_KEY"}'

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
Global flags:
  --url <URL>                       gateway URL (env: SUBAGENT_URL, default http://127.0.0.1:8077)
  --token <TOKEN>                   bearer token (env: SUBAGENT_TOKEN or GATEWAY_TOKEN)
  --json                            machine-readable JSON output on stdout

subagent health                    check gateway liveness
subagent mcp                       run stdio MCP server exposing all gateway controls
subagent install-skill [--all]     install/sync the built-in skill globally across harnesses

subagent provider list             registered providers (alias: `subagent providers`)
subagent provider show <NAME>      details for one provider
subagent provider add <NAME>       create/update provider (auto-detects protocol & fetches models)
  --base-url <URL>                  provider base URL
  --api-key <KEY> | --api-key-env <VAR> | --api-key-stdin
  --protocol <PROTO>                auto | openai_chat | openai_responses | anthropic | gemini | cli
  --model <ID>                      default model
  --models <CSV>                    explicit comma-separated models
  --timeout <SECS>                  per-reply timeout
  --max-tokens <N>                  max output tokens (Anthropic)
  --command-arg <ARG>               repeatable CLI command args (for --protocol cli)
subagent provider detect <NAME> [--replace]
                                   re-probe protocol and fetch models (alias: `fetch-models`)
subagent provider set-model <NAME> <MODEL> [--models <CSV>]
                                   set default model for a provider
subagent provider remove <NAME>    delete a provider (alias: `delete`)

subagent run [OPTIONS] <TASK>      start a subagent and wait for its answer
  --task-file <PATH>                read the task from a file ("-" = stdin) instead
  --workspace <DIR>                 folder the subagent's tools operate in
  --provider <NAME> --model <M>      pick a model ("provider/model" also works)
  --system <TEXT>                   steer the subagent
  --context <TEXT>                  extra material appended to the task
  --context-file <PATH>             the same, from a file ("-" = stdin)
  --tools <LIST>                    comma-separated allowlist, or "*"
  --label <NAME>                    who spawned it (shows on the dashboard)
  --max-turns <N>                   model turns before giving up (default 50)
  --timeout <SECS>                  seconds to wait for each model reply (default 300)
  --detach                          print the job id and return
  --follow                          print live events while waiting

subagent list [--status STATUS] [--limit N]  recent jobs
subagent show <ID> [--follow]      transcript + output
subagent send <ID> <MESSAGE> [--interrupt] [--wait] [--follow] [--timeout SECS]
                                  continue a finished job with a follow-up message
                                  (--interrupt: also redirect one that is still running)
subagent wait <ID> [--follow] [--timeout SECS]
                                  wait for a job, then print its answer and review
                                  (exit 1 if it failed, 2 if --timeout passed first)
subagent reviews [--state STATE]   list review queue
subagent review <ID>               files changed, commands run and their results
subagent accept <ID> --key <KEY> [--note TEXT]  accept the work
subagent reject <ID> <NOTE> --key <KEY> [--retry [--detach]]
                                  reject it; --retry sends the note back to the subagent and
                                  waits for the new attempt; --detach returns at once
                                  (collect it later with `subagent wait`)
subagent cancel <ID>              stop a running subagent
subagent providers               registered providers
subagent models                  every available provider/model
subagent dashboard [PAGE]        open the dashboard (its own window on Windows; --browser for a tab)
```

`subagent run` prints only the final answer on stdout (exit 0), so a harness can capture it
cleanly; diagnostics and the review report go to stderr, and failures exit 1.

`<KEY>` is the job's review key, which `subagent run` prints once on stderr when the job
starts. No other command prints it again. It is given only to whoever started the job; a lost
key cannot be recovered.

## Built-in Agent Skill (Auto-Installed Globally)

This repository embeds a ready-to-use Agent Skill at
[skills/subagent-gateway/SKILL.md](skills/subagent-gateway/SKILL.md) so any skill-aware harness
(Claude Code, Codex, Gemini CLI, Antigravity, OpenCode, Cursor) knows how to configure providers,
pick models, fan out parallel jobs without file collisions, guard review keys, and run the
accept/reject loop.

**Automatic setup:** Starting `subagent-gateway` automatically installs/syncs the skill into
`~/.agents/skills/subagent-gateway` and links it into every detected harness on your computer
(`~/.claude/skills`, `~/.codex/skills`, `~/.gemini/config/skills`, `~/.config/opencode/skills`,
`~/.cursor/skills`). Set `SUBAGENT_AUTO_INSTALL_SKILL=0` to disable this.

You can also run it manually at any time:

```bash
subagent install-skill          # install/sync for every detected harness
subagent install-skill --all    # create links for all supported harnesses
```

Invoke it explicitly with `/subagent-gateway` (Claude Code, Antigravity, Gemini CLI) or
`$subagent-gateway` (Codex) — or let your harness auto-trigger it.

## Wiring other harnesses

Any harness with a shell tool can call the CLI. For example, tell Claude Code:

```text
When you need a subtask done by another model, run:
  subagent run --workspace <repo> --label claude-code --follow "<task>"
`subagent models` lists what is available. Do not trust its answer yet: read the review on
stderr, inspect the changed files yourself and check the commands' results. Then run
`subagent accept <id> --key <key>`, or `subagent reject <id> "what is wrong" --retry --key <key>`.
The review key is on stderr too: keep it, and never put it in a subagent's task or context.
For a long task, write it to a file and pass --task-file. If your shell tool has a time limit,
start with --detach and collect the result with `subagent wait <id> --timeout 300`.
```

Codex CLI and Gemini CLI work the same way through their shell tools, or connect directly via
the built-in MCP server (`subagent mcp`).

## Passing skills to subagents

A harness can hand its subagents skills: `SKILL.md`-style instructions for a kind of work (a
review checklist, a house style, a release process). They work on every provider and model.

```bash
# Pass a skill file or folder: the CLI reads it and sends the text with the job.
subagent run "Review the diff in this repo" --workspace . --skill ./skills/code-review

# Or save it once in the gateway's library and pass it by name from anywhere.
subagent skill add ./skills/code-review     # name and description from the frontmatter
subagent skill list
subagent run "Review the diff" --skill code-review --skill ./notes/style.md
subagent skill show code-review
subagent skill rm code-review
```

A bare word is always a saved skill's name; a value with a `/` or `\` or ending in `.md` is a path
(write `./code-review` for a folder in the current directory). Over MCP, `run_subagent` takes
`skills: ["code-review", {"path": "C:/skills/qa"}, {"name": "...", "content": "..."}]`; the MCP
server reads `{path}` on your computer. `list_skills`, `add_skill`, `get_skill` and `delete_skill`
manage the library, and the dashboard has the same list under **Settings → Skills**.

How the subagent gets them:

- **Models that call tools** see each skill's name and description in the system prompt and read
  the full text with a `load_skill` tool when the task matches, as Agent Skills do.
- **`cli` providers, and jobs with `tools: []`,** get each skill's full text in the prompt instead.
  Use `--tools ""` for a model that cannot call tools.

Limits: 16 skills per job, 64 KiB each, 256 KiB in all; names are 1-64 lowercase letters, digits,
`-`, `_` or `.`; descriptions at most 1024 characters. Bad or unknown skills refuse the job with a
400 before anything runs. A job keeps its own copy, so `subagent send` continues it with the same
skills even after the library copy changes or is removed. `subagent show <id>` and the dashboard list
the skills each job had. Skills are instructions only: they add no tool and widen no permission.
The gateway never reads a path it is given; the library lives in `<data dir>/skills/`.

## API

| Method | Path | Meaning |
|---|---|---|
| GET | `/health` | liveness |
| GET/POST | `/providers` | list / upsert a provider (auto-detects protocol + models) |
| GET/PATCH/DELETE | `/providers/{name}` | inspect / update / remove a provider |
| POST | `/providers/{name}/detect?replace=` | re-run detection and model discovery |
| POST | `/providers/probe` | try a provider without saving it `{name?, base_url?, api_key?, api_key_env?, protocol?, command?}`: `{ok, detected_protocol, models, message}`; `name` reuses a saved provider's key |
| GET/PATCH | `/settings` | runtime settings with their env lock and restart state; PATCH `{key: value}` (`null` resets) |
| GET | `/models` | flat list of provider/models |
| GET/POST | `/skills` | list saved skills / save one `{content, name?, description?}` (201 new, 200 replaced) |
| GET/DELETE | `/skills/{name}` | one saved skill with its text / remove it |
| POST | `/jobs` | start a subagent `{task, workspace?, provider?, model?, system?, context?, tools?, skills?, max_turns?, timeout_s?, label?}` (`skills`: saved names or `{name?, description?, content}`); the reply's `review_key` is needed to review it, and `warnings` lists other jobs in the same folder |
| GET | `/jobs?status=&limit=` | list jobs |
| GET | `/jobs/{id}` | job detail: transcript + events |
| POST | `/jobs/{id}/cancel` | ask a running job to stop |
| POST | `/jobs/{id}/messages` | continue the session `{message, interrupt?, from?}` |
| GET | `/jobs/{id}/review` | review state plus the evidence from each run |
| POST | `/jobs/{id}/review` | decide it `{decision: "accept" or "reject", key, note?, retry?}` |
| GET | `/jobs/{id}/events` | SSE stream for one job (replays history, then live) |
| GET | `/reviews?state=` | jobs with a review, each with a summary of its latest run (the dashboard's queue) |
| GET | `/events` | SSE stream for all jobs (the dashboard) |
| GET | `/` | dashboard |

## Configuration

Environment variables (or a `.env` file). The settings marked † can also be changed from the
dashboard (Settings → Gateway), which saves them to `data/settings.json`. An environment
variable wins over that file: a setting it fixes shows as locked in the dashboard.

| Variable | Default | Meaning |
|---|---|---|
| `SUBAGENT_BIND` | `127.0.0.1:8077` | listen address |
| `SUBAGENT_DATA_DIR` | `data` | providers.json, sessions.db, workspaces |
| `SUBAGENT_UI_DIR` | `ui/dist` | built dashboard |
| `SUBAGENT_MAX_PARALLEL` † | `4` | concurrent subagents |
| `SUBAGENT_MAX_TURNS` † | `50` | model turns per subagent |
| `SUBAGENT_PROVIDER_TIMEOUT` † | `300` | seconds per model reply, unless the job or provider sets `timeout_s` |
| `SUBAGENT_PROVIDER_RETRIES` † | `2` | extra attempts after a transient provider failure |
| `SUBAGENT_RETRY_BACKOFF_MS` † | `2000` | wait before the first retry; doubles each time (max 60s) |
| `SUBAGENT_ALLOW_SHELL` † | `0` | expose the `run_command` tool |
| `SUBAGENT_ALLOW_CLI_PROVIDERS` † | `1` | allow registering `protocol: "cli"` providers (`0` to disable) |
| `SUBAGENT_ALLOW_PRIVATE_FETCH` † | `0` | allow `web_fetch` to reach loopback/private IPs (`0` blocks SSRF) |
| `SUBAGENT_SHELL_TIMEOUT` † | `120` | seconds per command |
| `GATEWAY_TOKEN` | unset | require `Authorization: Bearer …` on API calls (also read by CLI & dashboard prompt) |

## Security notes

- Binds to localhost by default, rejects non-local `Host` headers and cross-origin browser requests (DNS-rebinding / CSRF protection); set `GATEWAY_TOKEN` before exposing it further.
- The shell tool can run anything on your machine - it is off unless `SUBAGENT_ALLOW_SHELL=1`, and strips `GATEWAY_TOKEN` and provider API-key env vars from child environments.
- `web_fetch` blocks loopback, private, link-local, and cloud-metadata IPs by default (SSRF protection) and caps response downloads at 2 MB.
- File tools are sandboxed to the job's workspace, refuse to write through symbolic links, and API keys never leave the server (responses omit them).
- The file lock between jobs covers the gateway's file tools only. Commands (and CLI agents)
  can still write anything; the workspace warning and the review's attribution are the guard
  there.

Provider files written before `timeout_s` became optional stored `120` on every provider; that
value is now read as "use the gateway default". Set any other value to pin a provider's timeout.

## Project layout

```
src/
  main.rs                server entry
  bin/subagent.rs        CLI client + `subagent mcp` entry
  bin/subagent-app/      Windows dashboard window (tao + wry / WebView2)
  mcp.rs                 native stdio MCP server + reusable HTTP client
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
skills/
  subagent-gateway/SKILL.md   built-in operator skill for external harnesses
ui/                      React + TypeScript dashboard
ui/src/transcript.ts               thinking, tool calls and answers as one timeline
ui/src/components/JobChat.tsx      a job's transcript, and changing its goal
ui/src/components/ReviewView.tsx   results: report and verdict
ui/src/components/DiffView.tsx     line diffs with old/new line numbers
tests/gateway.rs         end-to-end tests against a fake multi-protocol provider
```

## Tests

```bash
cargo test        # backend: registry, all four protocols, tool loop, sessions, CLI provider
cd ui && pnpm build   # type-check + build the dashboard
```
