import assert from "node:assert/strict";
import { test } from "node:test";
import {
  errorSummary, groupOf, isWaiting, liveStep, matchesFilter, matchesQuery, parseRoute, plainLine,
  projectName, routeHash, runStart, spanText, stateOf, taskTitle, toolFailed, toolText, traceOf,
} from "../src/board.ts";

const T0 = Date.parse("2026-01-01T00:00:00Z");
const at = (seconds) => new Date(T0 + seconds * 1000).toISOString();
const call = (seconds, id, name, args = {}) => ({ seq: 0, type: "tool_call", at: at(seconds), payload: { id, name, arguments: args } });
const result = (seconds, id, output = "ok") => ({ seq: 0, type: "tool_result", at: at(seconds), payload: { id, output } });
const run = (events, over = {}) => ({ status: "running", created_at: at(0), started_at: at(0), events, ...over });

test("routes survive a round trip, and unknown ones land on the board", () => {
  for (const route of [
    { view: "jobs" }, { view: "job", id: "a/b c" }, { view: "reviews", id: null },
    { view: "reviews", id: "j1" }, { view: "settings", section: "skills" },
  ]) assert.deepEqual(parseRoute(routeHash(route)), route);
  assert.deepEqual(parseRoute(""), { view: "jobs" });
  assert.deepEqual(parseRoute("#nope/x"), { view: "jobs" });
  assert.deepEqual(parseRoute("#job/%E0%A4%A"), { view: "jobs" }, "a malformed id must not throw");
});

test("a job sent back for another attempt is working, not rejected", () => {
  const retry = { status: "running", review: "rejected" };
  assert.equal(groupOf(retry), "working");
  assert.equal(stateOf(retry), "working");
});

test("a failed run waits for review and still shows as failed until a verdict", () => {
  assert.equal(groupOf({ status: "failed", review: "pending" }), "review");
  assert.equal(stateOf({ status: "failed", review: "pending" }), "failed");
  assert.equal(stateOf({ status: "failed", review: "accepted" }), "accepted");
  assert.ok(matchesFilter({ status: "failed", review: "pending" }, "failed"));
});

test("search needs every word, in any field", () => {
  const job = { task: "Fix the rounding", label: "codex", source: null, provider: "lmstudio", model: "glm", workspace: "C:\\Dev\\checkout-api", id: "j1" };
  assert.ok(matchesQuery(job, "checkout ROUNDING"));
  assert.ok(!matchesQuery(job, "checkout invoices"));
  assert.ok(matchesQuery(job, "  "));
  assert.equal(projectName(job.workspace), "checkout-api");
  assert.equal(projectName("/srv/app/"), "app");
});

test("titles drop Markdown marks but keep code names intact", () => {
  assert.equal(plainLine("\n---\n## Fix `__init__.py` in **core**\nmore"), "Fix __init__.py in core");
  assert.equal(plainLine("| a | b |\n\nReal text"), "Real text");
  assert.equal(plainLine("***"), "");
});

test("a title is the stated task, not the context in front of it", () => {
  const context = "Repo: C:/Dev/shop (React app). Read AGENTS.md and docs/v2.md first.";
  assert.equal(taskTitle(`${context}\n\nTASK: add a retry to checkout.\nYOUR FILES: a.ts`), "Add a retry to checkout.");
  assert.equal(taskTitle(`${context}\n\n**Goal:** keep the evidence\n`), "Keep the evidence");
  assert.equal(taskTitle(`${context}\n\nGOAL: be fast\n\nTASK:\n- write the cache`), "Write the cache", "the task wins over the goal");
  assert.equal(taskTitle(context), "Read AGENTS.md and docs/v2.md first.", "the board already names the project");
  assert.equal(taskTitle("Review the code. Repo C:/x.\nGOAL OF THE CODE: honesty"), "Review the code. Repo C:/x.");
  assert.equal(taskTitle("Repo: C:/Dev/shop"), "Repo: C:/Dev/shop");
  assert.equal(taskTitle("  "), "Untitled task");
  assert.equal(taskTitle("Repo: C:/Dev/shop\n\nFix the checkout total"), "Fix the checkout total", "no period after the repo");
  assert.equal(taskTitle("Fix the parser.\n\nExample config:\n  task: build\n"), "Fix the parser.", "an indented example is not the task");
  assert.equal(taskTitle("Repo: C:/x. Fix it.\n\nGoal: \n\n## Files\n- a.ts"), "Fix it.", "an empty label does not take the next heading");
});

test("a title is quick to find in a prompt full of blank lines", () => {
  const began = performance.now();
  assert.equal(taskTitle(`${"\n".repeat(5000)}${"# \n".repeat(5000)}Fix it`), "Fix it");
  assert.ok(performance.now() - began < 200, `took ${Math.round(performance.now() - began)} ms`);
});

test("provider errors read as one line", () => {
  assert.equal(
    errorSummary('http://x returned HTTP 502: {"error":{"message":"Model down."}} (gave up after 3 attempts)'),
    "The provider returned HTTP 502: Model down. (gave up after 3 attempts)",
  );
  assert.equal(
    errorSummary('http://x/v1 returned HTTP 401 Unauthorized: {"error":{"message":"Invalid API key"}}'),
    "The provider refused the key (HTTP 401): Invalid API key",
  );
  assert.equal(errorSummary("http://x returned HTTP 502: <html>"), "The provider returned HTTP 502: <html>");
  assert.equal(errorSummary("connection refused\nstack"), "connection refused");
  assert.equal(errorSummary("http://x/v1/chat did not finish its reply within 300s"), "The provider did not finish its reply within 300s");
});

test("tool text says what happened to what", () => {
  assert.deepEqual(toolText("read_file", { path: "a.js" }, true), { verb: "Reading", target: "a.js" });
  assert.deepEqual(toolText("run_command", '{"command":"npm test"}', false), { verb: "Ran", target: "npm test" });
  assert.deepEqual(toolText("list_dir", {}, false), { verb: "Listed", target: "the project folder" });
  assert.deepEqual(toolText("mcp_thing", { q: "x" }, false), { verb: "Used", target: "mcp_thing x" });
  assert.ok(toolFailed("exit_code=1\n") && toolFailed("error: no") && toolFailed("exit_code=10"));
  assert.ok(!toolFailed("exit_code=0\n") && !toolFailed("fine"));
});

test("the live step is the open call, else thinking since the last event", () => {
  const events = [call(1, "c", "read_file", { path: "a" }), result(2, "c")];
  assert.deepEqual(liveStep(run(events)), { verb: "Thinking", target: "", since: at(2) });
  // The same id again in a later turn must not count as answered.
  const again = [...events, call(5, "c", "run_command", { command: "npm test" })];
  assert.deepEqual(liveStep(run(again)), { verb: "Running", target: "npm test", since: at(5) });
  assert.equal(liveStep(run([], { status: "queued" })).verb, "Waiting for a free slot");
});

test("the trace places calls in time and leaves an empty tail when nothing happens", () => {
  const events = [call(10, "a", "read_file", { path: "a" }), result(20, "a", "error: gone")];
  const spans = traceOf(run(events), T0 + 100_000);
  assert.deepEqual([spans[0].from, spans[0].to, spans[0].tone], [0.1, 0.2, "failed"]);
  const open = traceOf(run([call(50, "b", "run_command")]), T0 + 100_000);
  assert.deepEqual([open[0].from, open[0].to, open[0].tone], [0.5, 1, "open"]);
  assert.deepEqual(traceOf(run(events), T0), []);
});

test("a follow-up is timed and drawn from its own start", () => {
  // The gateway keeps the first run's started_at when a job is continued.
  const began = (seconds) => ({ seq: 0, type: "job", at: at(seconds), payload: { status: "running" } });
  const events = [began(0), call(1, "a", "read_file"), result(2, "a"), began(3600), call(3650, "b", "read_file"), result(3660, "b")];
  assert.equal(runStart(run(events)), T0 + 3600_000);
  const spans = traceOf(run(events), T0 + 3700_000);
  assert.deepEqual(spans.map((span) => [span.from, span.to]), [[0.5, 0.6]]);
  assert.equal(runStart(run([])), T0);
});

test("a follow-up without a slot is queued, though the gateway says running", () => {
  const status = (seconds, value) => ({ seq: 0, type: "job", at: at(seconds), payload: { status: value } });
  const detected = { seq: 0, type: "job", at: at(9), payload: { detected_protocol: "openai_chat" } };
  const waiting = run([status(0, "running"), status(5, "done"), detected], { review: "accepted" });
  assert.ok(isWaiting(waiting));
  assert.equal(stateOf(waiting), "queued");
  assert.equal(liveStep(waiting).verb, "Waiting for a free slot");
  const started = run([...waiting.events, status(60, "running")], { review: "accepted" });
  assert.ok(!isWaiting(started));
  assert.equal(stateOf(started), "working");
  assert.ok(!isWaiting(run([])), "a job whose events are not loaded is taken at its word");
});

test("spans read as a person would say them", () => {
  assert.deepEqual([400, 59_000, 61_000, 3_720_000].map(spanText), ["0s", "59s", "1m 1s", "1h 2m"]);
  assert.equal(spanText(NaN), "");
});
