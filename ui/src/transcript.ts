// A job's messages as a person reads them: who asked for what, what the
// subagent thought and did, and what it answered.
// No imports at run time, so the tests can load it directly.
import type { JobEvent } from "./types";

type Raw = Record<string, unknown>;

export interface Thought {
  kind: "thought";
  key: string;
  /** Empty when the provider does not share its reasoning. */
  text: string;
  ms: number;
}

export interface ToolCall {
  kind: "tool";
  key: string;
  name: string;
  args: Raw;
  /** Missing while the call runs. */
  output?: string;
  ms?: number;
}

export type Entry =
  | { kind: "message"; key: string; text: string; from: string | null }
  | { kind: "text"; key: string; text: string }
  | { kind: "work"; key: string; steps: Array<Thought | ToolCall> };

/** A reply this quick, with no reasoning to read, is not worth a line. */
const QUICK_MS = 2000;

const text = (value: unknown) => (typeof value === "string" ? value : "");

function record(value: unknown): Raw {
  let parsed = value;
  if (typeof value === "string") {
    try {
      parsed = JSON.parse(value);
    } catch {
      return {};
    }
  }
  return parsed && typeof parsed === "object" ? (parsed as Raw) : {};
}

export function readTranscript(messages: Raw[], events: JobEvent[] = []): Entry[] {
  const entries: Entry[] = [];
  // Providers may reuse call ids across turns, so each id keeps a queue.
  const open = new Map<string, ToolCall[]>();
  const timeOf = callTimes(events);
  const work = (step: Thought | ToolCall) => {
    const last = entries[entries.length - 1];
    if (last?.kind === "work") last.steps.push(step);
    else entries.push({ kind: "work", key: `work-${step.key}`, steps: [step] });
  };

  messages.forEach((message, index) => {
    const content = text(message.content);
    if (message.role === "assistant") {
      const thought = record(message.thought);
      const reasoning = text(thought.text).trim();
      const ms = Number(thought.ms) || 0;
      if (reasoning || ms >= QUICK_MS) work({ kind: "thought", key: `t${index}`, text: reasoning, ms });
      if (content.trim()) entries.push({ kind: "text", key: `a${index}`, text: content.trim() });
      const calls = Array.isArray(message.tool_calls) ? (message.tool_calls as Raw[]) : [];
      calls.forEach((call, position) => {
        const id = String(call.id ?? `${index}_${position}`);
        const step: ToolCall = {
          kind: "tool",
          key: `c${index}_${position}`,
          name: String(call.name ?? "tool"),
          args: record(call.arguments),
          ms: timeOf(id),
        };
        open.set(id, [...(open.get(id) ?? []), step]);
        work(step);
      });
    } else if (message.role === "tool") {
      const id = String(message.tool_call_id ?? "");
      const step = open.get(id)?.shift();
      if (step) step.output = content;
      else work({ kind: "tool", key: `r${index}`, name: String(message.name ?? "tool"), args: {}, output: content });
    } else if (message.role === "user") {
      entries.push({ kind: "message", key: `u${index}`, text: content, from: text(message.from) || null });
    }
  });
  return entries;
}

/** Looks up how long each call took, in the order the calls were made. */
function callTimes(events: JobEvent[]): (id: string) => number | undefined {
  const calls = events.filter((event) => event.type === "tool_call");
  const results = events.filter((event) => event.type === "tool_result");
  return (id) => {
    const started = calls.findIndex((event) => event.payload.id === id);
    if (started < 0) return undefined;
    const [call] = calls.splice(started, 1);
    const ended = results.findIndex((event) => event.payload.id === id);
    if (ended < 0) return undefined;
    const [result] = results.splice(ended, 1);
    const ms = Date.parse(result.at) - Date.parse(call.at);
    return ms >= 0 ? ms : undefined;
  };
}

/** Who a message came from, in the words of someone watching. */
export function senderName(from: string | null, first: boolean): string {
  if (from === "dashboard") return "You";
  if (from === "review") return "Main agent sent it back";
  if (first) return "Task from the main agent";
  return "Main agent";
}

/** Markdown as running text, for a preview of a line or two. */
export function flatText(markdown: string): string {
  return markdown
    // Tables: the rule under the header goes, and each row reads as a list.
    .replace(/^[ \t]*\|[ \t:|-]+\|[ \t]*$/gm, "")
    .replace(/^[ \t]*\|(.+)\|[ \t]*$/gm, (_, row: string) => `${row.split("|").map((cell) => cell.trim()).join(", ")};`)
    .replace(/^\s*(?:#{1,6}|[-*>]|\d+\.)\s+/gm, "")
    .replace(/\*\*|`+/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

/** What a run came to, in its own words: the answer without its headings. */
export function outcomeOf(output: string): string {
  return flatText(output.replace(/^\s*#{1,6}\s.*$/gm, "") || output);
}

/** The subagent's latest reasoning, for the overview. */
export function latestThought(messages: Raw[] = []): string {
  for (let index = messages.length - 1; index >= 0; index--) {
    const thought = text(record(messages[index].thought).text).trim();
    if (thought) return thought;
  }
  return "";
}

/* ------------------------------------------------------------- tool calls */

export interface DiffLine {
  sign: "+" | "-" | " ";
  text: string;
}

function lineDiff(before: string, after: string): DiffLine[] {
  const old = before.split("\n");
  const now = after.split("\n");
  let head = 0;
  while (head < old.length && head < now.length && old[head] === now[head]) head++;
  let tail = 0;
  while (tail < old.length - head && tail < now.length - head && old[old.length - 1 - tail] === now[now.length - 1 - tail]) tail++;
  const line = (sign: DiffLine["sign"]) => (value: string): DiffLine => ({ sign, text: value });
  return [
    ...old.slice(0, head).map(line(" ")),
    ...old.slice(head, old.length - tail).map(line("-")),
    ...now.slice(head, now.length - tail).map(line("+")),
    ...old.slice(old.length - tail).map(line(" ")),
  ];
}

/** What a file tool was asked to change: one diff per edit. */
export function editsOf(step: ToolCall): DiffLine[][] {
  if (step.name === "write_file") {
    const lines = text(step.args.content).replace(/\n$/, "").split("\n");
    return [lines.map((value) => ({ sign: "+" as const, text: value }))];
  }
  if (step.name !== "edit_file") return [];
  const edits = Array.isArray(step.args.edits) ? step.args.edits.map(record) : [step.args];
  return edits
    .filter((edit) => typeof edit.old_string === "string" && typeof edit.new_string === "string")
    .map((edit) => lineDiff(edit.old_string as string, edit.new_string as string));
}

/** A command's exit code, and what it printed without the gateway's section marks. */
export function commandOutput(output: string): { exit: string | null; body: string } {
  const match = /^exit_code=(\S+)[ \t]*\r?\n?/.exec(output);
  if (!match) return { exit: null, body: output };
  const rest = output.slice(match[0].length);
  const streams = /^--- stdout ---\n([\s\S]*?)\n--- stderr ---\n?([\s\S]*)$/.exec(rest.replace(/\r\n/g, "\n"));
  const parts = streams ? [streams[1], streams[2]].map((part) => part.trimEnd()).filter(Boolean) : [rest];
  return { exit: match[1], body: parts.join("\n") };
}

/** The outcome in a few words, for the end of the line. */
export function stepNote(step: ToolCall): string {
  const { name, output } = step;
  if (output === undefined) return "";
  if (output.startsWith("error:")) return /interrupted|skipped/.test(output.slice(0, 40)) ? "interrupted" : "failed";
  const edits = editsOf(step).flat();
  if (edits.length > 0) {
    const count = (sign: string) => edits.filter((line) => line.sign === sign).length;
    return [`+${count("+")}`, count("-") ? `−${count("-")}` : ""].filter(Boolean).join(" ");
  }
  if (name === "run_command") {
    const { exit } = commandOutput(output);
    return exit === null ? "" : `exit ${exit}`;
  }
  const plural = (count: number, one: string, many = `${one}s`) => `${count} ${count === 1 ? one : many}`;
  if (name === "read_file") {
    // The gateway's first line: "src/a.ts (12 lines)".
    const count = /\((\d+) lines\)/.exec(output.split("\n", 1)[0])?.[1];
    return count ? plural(Number(count), "line") : "";
  }
  if (name === "search_files") {
    const count = output.split("\n").filter((line) => /^.+?:\d+: /.test(line)).length;
    return count === 0 ? "no matches" : plural(count, "match", "matches");
  }
  return "";
}
