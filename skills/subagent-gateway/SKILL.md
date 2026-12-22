---
name: subagent-gateway
description: Operate subagent-gateway smoothly and efficiently via MCP (`subagent mcp`) or CLI (`subagent`) from any agent harness (Claude Code, Codex, Gemini CLI, Cursor, Antigravity). Use whenever delegating subtasks to other models or providers, fanning out parallel work, configuring new model providers (base URL, API key, model discovery, default model), continuing or cancelling jobs, or reviewing/accepting/rejecting subagent diffs and command evidence.
---

# Subagent Gateway Operator Guide

Use `subagent-gateway` as a seamless extension of your own hands: offload focused research, edits,
second opinions, or parallel work to other models, keep your own context clean, and verify every
result through the gateway's tamper-resistant review report before accepting.

## Step 0: Pick your transport & preflight (5 seconds)

1. **Prefer MCP if mounted.** If you have `subagent-gateway` MCP tools (`gateway_health`,
   `list_models`, `run_subagent`, `accept_review`, ...), call them directly — structured JSON, no
   shell quoting issues, concurrent waits.
2. **Otherwise use the CLI** (`subagent`), adding `--json` whenever you want structured output to
   parse reliably.
3. **Quick preflight:**
   - MCP: `gateway_health` → `list_models`
   - CLI: `subagent health` → `subagent models`
   - If the gateway is unreachable, tell the user to start `subagent-gateway` (or start it if
     appropriate). If `GATEWAY_TOKEN` is enabled, ensure `SUBAGENT_TOKEN` or `GATEWAY_TOKEN` is set.

## Rule 1: Configure providers & choose models smartly

Never get stuck because a provider or model isn't registered yet — you can configure everything on
the fly:

- **Register or update a provider** (auto-detects wire protocol + fetches `/models`):
  - If the user hands you a key, pass it as is: on Windows the gateway keeps it in Credential
    Manager and `providers.json` holds only a reference. Never echo it back or write it to a file.
    - MCP: `upsert_provider({ name: "openai", base_url: "https://api.openai.com/v1", api_key: "<the key>" })`
    - CLI: `subagent provider add openai --base-url https://api.openai.com/v1 --api-key-stdin`
      (pipe the key in on stdin; `--api-key` would leave it in shell history)
  - If the key already lives in an environment variable where the gateway runs (servers, CI),
    name it instead: `api_key_env: "OPENAI_API_KEY"` / `--api-key-env OPENAI_API_KEY`.
    The name must end in `_API_KEY`.
- **Refresh models & pin defaults:**
  - MCP: `detect_provider({ name: "openai", replace: true })` → `set_provider_model({ name: "openai", default_model: "gpt-4o" })`
  - CLI: `subagent provider fetch-models openai --replace` → `subagent provider set-model openai gpt-4o`
- **Match the model to the subtask:**
  - **Fast / cheap models** (flash, mini, local LM Studio): repo scans, log triage, boilerplate,
    unit test drafts, doc passes.
  - **Strong reasoning models** (pro, sonnet, opus, o-series): tricky bugs, architecture reviews,
    cross-file refactors, independent second opinions.
  - **CLI subscription providers** (`claude-sub`, `codex-sub`, `gemini-sub`): heavy multi-file
    autonomous tasks using the user's official CLI subscription. Note that CLI agents bring their own
    tools, so the gateway reports `commands_visible: false`.

## Rule 2: Write briefs that finish cleanly on Run 1

Subagents start with zero memory of your conversation. A crisp brief saves turns, tokens, and
retries:

1. **Always pass `workspace`** (absolute path to the repo/folder). Without it, the gateway creates
   an empty scratch directory.
2. **Scope the toolset intentionally:**
   - **Read-only research / audit / code review:** pass `tools: ["read_file", "list_dir", "search_files"]`
     (or `--tools read_file,list_dir,search_files`). The subagent physically cannot modify files.
   - **Focused edits without shell:** omit `run_command` (or use gateway default when shell is off).
   - **Build/test tasks:** include `run_command` only when needed and enabled (`SUBAGENT_ALLOW_SHELL=1`).
3. **Give concrete instructions:**
   - Exact files or symbols to inspect/edit.
   - Explicit constraint: *"Use `edit_file` for existing files; do not leave scratch/temp/backup files behind."*
   - Exact verification command to run (if shell is available) and exact return format you want.
4. **Avoid shell-arg bloat:** for long prompts or large diffs via CLI, write to a file (or pipe
   stdin) and use `--task-file` / `--context-file`. Always pass `--label <your-harness>` so runs are
   traceable on the live dashboard (`/#reviews`).

## Rule 3: Fan out in parallel without file collisions

Parallelism is where the gateway shines — flow work cleanly without stepping on yourself:

- **Launch detached, then wait:**
  - MCP: call `run_subagent({ ..., wait: false })` for each independent task, then collect with
    `wait_job({ id, timeout_s: 300 })` (MCP handles concurrent waits without blocking).
  - CLI: `subagent run --detach ...` for each task, then `subagent wait <id> --timeout 300`.
- **Partition write scopes:** never run two write-enabled subagents on the same files at once.
  - The gateway locks files written through its file tools and returns `warnings` if two active jobs
    share a workspace, but shell commands and CLI agents bypass file locks.
  - Safe pattern: parallel **read-only** subagents anywhere, or parallel **write** subagents on
    strictly disjoint directories/files.
- **Guard the `review_key`:**
  - `review_key` is returned **once** at job creation (in `POST /jobs` / `run_subagent` / stderr of
    `subagent run`). Record it immediately in your own state.
  - **NEVER** put a `review_key` inside any subagent's task, context, or workspace files.

## Rule 4: Verify evidence, then accept or send back

Never trust a subagent's prose summary alone. Every finished run (even failed or cancelled ones)
opens a `pending` review built from gateway-observed workspace fingerprints and command exit codes:

1. **Inspect the review report** (`get_review` / `subagent review <id>`):
   - Check `concerns` (still-failing commands, `changed_after` edits, stray leftover files,
     `outside_changes`).
   - Read the unified line diffs in `files` and check `final_answer` and `commands`.
2. **Decide cleanly:**
   - **Good:** `accept_review({ id, key })` / `subagent accept <id> --key <KEY>`
   - **Needs fixes:** `reject_review({ id, key, note: "<exact issue to fix>", retry: true, wait: true })`
     or `subagent reject <id> "<exact issue to fix>" --retry --key <KEY>`
     - Always prefer `--retry` / `retry: true` over spawning a fresh job: the subagent keeps its full
       transcript and fixes only what failed.
   - **Abandon:** `reject_review({ id, key, note: "...", retry: false })` (and revert workspace edits
     yourself if needed).
   - **Next phase after acceptance:** `continue_job({ id, message, wait: true })` or
     `subagent send <id> "<next instruction>" --wait`.

## Rule 5: Handle slow runs, timeouts & cancellations smoothly

- **Long model replies:** raise `timeout_s` / `--timeout 600` for slow reasoning or local models
  (transient 429/5xx/connection errors auto-retry with backoff; timeouts do not).
- **Shell tool time limits:** if your harness caps shell commands (e.g. 120s), start with `--detach`
  and poll with `subagent wait <id> --timeout 90`. Exit code `2` means *still running*, not failed —
  simply wait again or check `subagent show <id>`.
- **Runaway or obsolete jobs:** stop them immediately with `cancel_job({ id })` / `subagent cancel <id>`
  so semaphore slots and file claims free up right away.

## Quick Reference (MCP ↔ CLI)

| Action | MCP tool (`subagent mcp`) | CLI (`subagent ...`) |
|---|---|---|
| Check gateway | `gateway_health` | `subagent health` |
| List providers | `list_providers` | `subagent providers` |
| Add / update provider | `upsert_provider` | `subagent provider add <name> --base-url ...` |
| Fetch / refresh models | `detect_provider` | `subagent provider fetch-models <name> [--replace]` |
| Set default model | `set_provider_model` | `subagent provider set-model <name> <model>` |
| Remove provider | `delete_provider` | `subagent provider remove <name>` |
| List all models | `list_models` | `subagent models` |
| Run subagent | `run_subagent` | `subagent run --workspace <dir> "<task>"` |
| List / inspect jobs | `list_jobs` / `get_job` | `subagent list` / `subagent show <id>` |
| Wait for job | `wait_job` | `subagent wait <id> [--follow] [--timeout N]` |
| Continue job | `continue_job` | `subagent send <id> "<msg>" [--wait]` |
| Cancel job | `cancel_job` | `subagent cancel <id>` |
| Review queue / report | `list_reviews` / `get_review` | `subagent reviews` / `subagent review <id>` |
| Accept / reject | `accept_review` / `reject_review` | `subagent accept` / `subagent reject` |

## Passing skills to subagents

Give a subagent the instructions it needs for a kind of work by passing skills with the job. It
sees each skill's name and description and loads the full text with `load_skill` (cli providers
and `tools: []` jobs get the full text in the prompt).

| Action | MCP tool | CLI |
|---|---|---|
| Pass a skill file/folder | `run_subagent({ ..., skills: [{ path: "<dir or SKILL.md>" }] })` | `subagent run "<task>" --skill ./path/to/skill` |
| Pass a saved skill | `run_subagent({ ..., skills: ["code-review"] })` | `subagent run "<task>" --skill code-review` |
| Save / list / show / remove | `add_skill` / `list_skills` / `get_skill` / `delete_skill` | `subagent skill add <path>` / `list` / `show <name>` / `rm <name>` |

- A bare `--skill` word is a saved name; a path needs a `/` or `.md` (e.g. `./my-skill`).
- At most 16 skills per job, 64 KiB each, 256 KiB in all; a bad or unknown skill fails the job
  with 400 before it runs. Continuations keep the job's skills.
- Skills grant no tools or permissions. Never put this guide or a review key in a subagent's skills.
