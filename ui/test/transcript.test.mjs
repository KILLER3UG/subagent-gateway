import assert from "node:assert/strict";
import { test } from "node:test";
import { commandOutput, editsOf, flatText, latestThought, outcomeOf, readTranscript, senderName, stepNote } from "../src/transcript.ts";

const call = (id, name, args = {}) => ({ id, name, arguments: args });
const event = (type, id, second) => ({ seq: 0, type, at: new Date(second * 1000).toISOString(), payload: { id } });
const tool = (name, args, output) => ({ kind: "tool", key: "k", name, args, output });

test("thinking, tools and answers come out in the order they happened", () => {
  const entries = readTranscript(
    [
      { role: "user", content: "do it" },
      { role: "assistant", content: "", thought: { text: "look first", ms: 1200 }, tool_calls: [call("a", "read_file", { path: "x" })] },
      { role: "tool", tool_call_id: "a", name: "read_file", content: "x (3 lines)\n..." },
      { role: "user", content: "new goal", from: "dashboard" },
      { role: "assistant", content: "done", tool_calls: [], thought: { text: "", ms: 300 } },
    ],
    [event("tool_call", "a", 1), event("tool_result", "a", 4)],
  );
  assert.deepEqual(entries.map((entry) => entry.kind), ["message", "work", "message", "text"]);
  assert.deepEqual(entries[1].steps.map((step) => step.kind), ["thought", "tool"]);
  assert.equal(entries[1].steps[1].ms, 3000);
  assert.equal(stepNote(entries[1].steps[1]), "3 lines");
  assert.equal(entries[2].from, "dashboard");
});

test("a slow reply without reasoning still says it took time; old jobs have none", () => {
  const slow = readTranscript([{ role: "assistant", content: "ok", thought: { text: "", ms: 9000 } }]);
  assert.deepEqual(slow.map((entry) => entry.kind), ["work", "text"]);
  assert.deepEqual(readTranscript([{ role: "assistant", content: "ok" }]).map((entry) => entry.kind), ["text"]);
});

test("a reused call id keeps each result with its own call", () => {
  const turn = (output) => [
    { role: "assistant", content: "", tool_calls: [call("c0", "read_file")] },
    { role: "tool", tool_call_id: "c0", content: output },
  ];
  const [work] = readTranscript([...turn("one"), ...turn("two"), { role: "assistant", content: "", tool_calls: [call("c0", "x")] }]);
  assert.deepEqual(work.steps.map((step) => step.output), ["one", "two", undefined]);
});

test("edits show only the lines that change", () => {
  const [lines] = editsOf(tool("edit_file", { old_string: "a\nb\nc", new_string: "a\nB\nc" }));
  assert.deepEqual(lines.map((line) => line.sign + line.text), [" a", "-b", "+B", " c"]);
  assert.equal(editsOf(tool("edit_file", { edits: [{ old_string: "a", new_string: "b" }, { old_string: "c", new_string: "d" }] })).length, 2);
  assert.equal(stepNote(tool("write_file", { content: "one\ntwo\n" }, "wrote 8 bytes")), "+2");
  assert.equal(stepNote(tool("edit_file", { old_string: "a", new_string: "b" }, "error: not found")), "failed");
});

test("commands show their exit code and output without the section marks", () => {
  const output = "exit_code=1\n--- stdout ---\none\n\n--- stderr ---\ntwo\n";
  assert.deepEqual(commandOutput(output), { exit: "1", body: "one\ntwo" });
  assert.equal(stepNote(tool("run_command", { command: "x" }, output)), "exit 1");
  assert.equal(stepNote(tool("run_command", { command: "x" }, "error: interrupted by a new message")), "interrupted");
  assert.equal(stepNote(tool("search_files", { pattern: "x" }, "no matches")), "no matches");
  assert.equal(stepNote(tool("search_files", { pattern: "x" }, "a.ts:3: x\nb.ts:9: x")), "2 matches");
});

test("each message says who sent it", () => {
  assert.equal(senderName(null, true), "Task from the main agent");
  assert.equal(senderName("dashboard", false), "You");
  assert.equal(senderName("mcp", false), "Main agent");
  assert.equal(latestThought([{ thought: { text: "a" } }, { thought: { text: "" } }, {}]), "a");
});

test("previews drop the Markdown, and an outcome skips its headings", () => {
  assert.equal(flatText("- **a** `b`\n\n1. c"), "a b c");
  assert.equal(outcomeOf("## Cart totals\n\nI fixed **it**."), "I fixed it.");
  assert.equal(outcomeOf("# Only a title"), "Only a title");
  assert.equal(flatText("Done.\n\n| File | Change |\n|---|:--:|\n| a.ts | new |\n\nBye"), "Done. File, Change; a.ts, new; Bye");
  assert.equal(flatText("Run `ls | wc` now"), "Run ls | wc now");
});
