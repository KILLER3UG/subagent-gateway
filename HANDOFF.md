# Handoff: subagent-gateway fixes and review dashboard

Session: 44c97be5-1747-5fe2-9bcf-dd15f5cacc69 · 2026-12-12

## Current state

- **Branch:** merged into `main` locally, and `main` is checked out. The repo had no `main`
  before, and history was linear (`review-step` → `gateway-fixes-ui`), so `main` was created
  at the tip of `gateway-fixes-ui`: a fast-forward, with no merge commit. It contains all of
  `review-step`. `gateway-fixes-ui` and `review-step` are kept. Nothing is pushed; there is
  no remote.
- **Commits on top of `review-step`:**
  - `276213e` Fix the issues from the first real subagent runs (backend, items 1-12)
  - `6aaaadb` Add a review view to the dashboard; fix quoting in run_command on Windows
  - `a3a0a83` Add the handoff note
  - plus, on `main` only, the commit recording the merge in this file
- **Tests:** `cargo test` on `main` passes 35 of 35 (25 existing plus 10 new). `cargo clippy --all-targets`
  is clean. The dashboard type-checks and builds.
- **Uncommitted:** nothing. `ui/dist` and `data/` are gitignored. They are rebuilt and kept
  locally, not committed.
- **Not touched:** Agentic-Trading, augustHarness, and the live `data/providers.json` /
  `data/sessions.db`.

## What was done (the trading session's list, in order)

1. **`edit_file` tool.** Exact find/replace. It takes either one `old_string`/`new_string`
   (`replace_all` is optional) or an `edits` array that is applied all or nothing. It matches
   CRLF files even when the model sends `\n`. When `old_string` misses, the error names the
   lines where its first line appears; when it is ambiguous, the error says how many matches
   there are. The `write_file` description now steers models to `edit_file`.
2. **Timeout.** There is now a per-job `timeout_s` (`subagent run --timeout`), the
   provider's `timeout_s`, and `SUBAGENT_PROVIDER_TIMEOUT` (default 300s). Errors are
   classified by root cause: timeouts say "did not finish its reply within Ns (timed out)"
   and how to raise the limit, and connection errors give reqwest's full source chain. CLI
   agents also get the timeout. A `timeout_s: 120` stored by older provider files is read as
   unset, and this is logged at startup.
3. **Retries.** Connection errors, 408, 429 and 5xx (except 501) get `SUBAGENT_PROVIDER_RETRIES`
   (default 2) extra attempts. The backoff is exponential from `SUBAGENT_RETRY_BACKOFF_MS`
   (default 2000ms, capped at 60s) and honours `Retry-After`. Timeouts are deliberately not
   retried. Each retry is a `retry` event, shown by `--follow`. A cancel stops the wait.
4. **Key not repeated.** `print_review` never prints the key now, so the closing hint shows
   `--key <REVIEW KEY>`. `run` prints the key once, up front.
5. **`reject --retry --detach`** returns as soon as the new attempt starts.
6. **Attribution.** Each job has a `WriteLog`, a ledger of path → fingerprint after its file
   tools' last write. A change in the review is classed as:
   - `subagent`: the job wrote it and it is still as the job left it;
   - `changed_after`: the job wrote it, but it changed again afterwards (flagged);
   - `unverified`: the run also ran commands or is a CLI agent, so it can't be told apart;
   - `outside`: the run had no way to make it. These go to a separate `outside_changes`
     list and are not counted as the job's work.

   The snapshot is still taken when the run starts executing.
7. **`--task-file` and `--context-file`.** Both accept `-` for stdin.
8. **`subagent wait <id> [--follow] [--timeout SECS]`.** Exits 0 when done, 1 when the job
   failed, 2 on timeout (the job keeps running).
9. **Max turns.** The default `--max-turns` is now 50.
10. **Lock and warning.** A running job claims each file its file tools write (`AppState.claims`).
    Another job's write or edit to a claimed file is refused with a message the model can act
    on. Claims are released when the run ends. A job whose folder overlaps a queued or running
    job's folder gets a `warning` event, which is returned in `POST /jobs` → `warnings` and
    printed by the CLI.
11. **Stray files.** Created files named like scratch, tmp, temp, wip or junk, or ending in
    `.bak`, `.orig`, `.rej`, `.swp`, `.old`, `.tmp` or `~`, or `note*.txt`, are flagged. They
    are computed on read (`review::stray_files`), so changing the rule also applies to
    stored reports.
12. **API key from the environment.** Providers have an `api_key_env` field. `$VAR` in
    `api_key` still works. An unset variable fails the job, naming the variable, instead of
    silently sending no key. `GET /providers` has `api_key_source` and `api_key_warning`,
    the CLI's `providers` command shows them, and plain-text keys are logged at startup.
    Registering with `api_key_env` removes a stored plain-text key.

**Found during the end-to-end run and fixed:** on Windows, `run_command` broke every command
containing `"`. `cmd.exe` doesn't understand Rust's backslash escaping, so the command line is
now passed raw to `cmd /D /S /C "…"`. A test covers it.

**Dashboard.** A Review view (top-bar switch, a "Needs review" count in the sidebar, and
`/#reviews`) contains:
- a queue with red-flag, file and command counts, jobs still working, and recently decided jobs;
- a report with red flags (including flags still open from earlier rejected runs), line diffs
  with old/new line numbers, attribution and stray tags, commands with exit codes and output,
  outside changes, and run tabs with reviewer notes;
- a verdict dock (Accept / Reject / Reject and send back) that requires the review key and
  never stores it.

Job cards show their review state. There is a new `GET /reviews` endpoint behind the queue.

**Verified end to end** with a fake OpenAI-style provider (scratchpad script, not in the repo)
against the release build:
- the CLI review output;
- a wrong key refused in the dashboard, then the right key accepted;
- "Reject and send back" opening run 2;
- a real 300s timeout showing the new error message;
- screenshots at desktop and phone width.

## Known issues / limits

- Queue chips in the dashboard count only the latest run. A run 2 with nothing new shows
  "0 files" and no red flags in the queue, although the report shows run 1's open flags.
  `/reviews` could include the carried-over flags.
- The file lock covers the gateway's file tools only. Commands and CLI agents bypass it; the
  warning and the attribution are the guard there.
- Attribution can't separate a job's own command edits from outside edits. Both are
  `unverified` whenever the run ran any command.
- The stray-file rule is a name heuristic. `review::looks_stray` is the place to tune it.
- Dropping the legacy `timeout_s: 120` applies to every provider that stored exactly 120,
  including any that chose it deliberately. Use 121 to pin it.
- The live `data/providers.json` still holds the `subq` key in plain text. It now works with
  a warning; see next steps.
- No frontend tests. The UI was checked by type-check, build and screenshots only.

## Next steps

1. Move the subq key: add `SUBQ_API_KEY=...` to `.env`, restart the gateway, then run
   `curl -X POST localhost:8077/providers -H "Content-Type: application/json" -d '{"name":"subq","api_key_env":"SUBQ_API_KEY"}'`.
2. Re-run the trading session's two failed jobs. They should now use `edit_file`, survive
   slow replies (`--timeout 600` if needed), and show only their own changes.
3. Add a remote and push `main` when wanted. The repo has no remote yet.
4. Optional: carry earlier runs' open flags into `/reviews`, add `--exclusive` to wait for a
   folder to be free, and add an MCP server for harnesses.

## Rebuild and start

```bash
cd C:/Dev/subagent-gateway
cargo build --release                       # gateway + CLI
cd ui && pnpm install && pnpm build && cd .. # dashboard
#   (no pnpm on PATH here: `node node_modules/vite/bin/vite.js build` inside ui/ works too)
target/release/subagent-gateway             # http://127.0.0.1:8077, Review view at /#reviews
cargo install --path .                      # optional: puts `subagent` on PATH
```

Stop any gateway that is already running first: the Windows build can't replace a running
`.exe`.
