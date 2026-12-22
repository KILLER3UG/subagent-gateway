// What the dashboard says about a job, worked out from its row and events.
// No React and no imports at run time, so the tests can load it directly.
import type { Job, JobEvent } from "./types";

/* ---------------------------------------------------------------- routes */

export type Route =
  | { view: "jobs" }
  | { view: "job"; id: string }
  | { view: "reviews"; id: string | null }
  | { view: "settings"; section: string | null };

/** The URL hash is the only record of where the user is, so Back, reload and
 *  the tray's links all work the same way. */
export function parseRoute(hash: string): Route {
  const [view, ...rest] = hash.replace(/^#/, "").split("/");
  let id: string | null = rest.join("/") || null;
  try {
    id = id && decodeURIComponent(id);
  } catch {
    id = null;
  }
  if (view === "job" && id) return { view: "job", id };
  if (view === "reviews") return { view: "reviews", id };
  if (view === "settings") return { view: "settings", section: id };
  return { view: "jobs" };
}

export function routeHash(route: Route): string {
  switch (route.view) {
    case "job":
      return `#job/${encodeURIComponent(route.id)}`;
    case "reviews":
      return route.id ? `#reviews/${encodeURIComponent(route.id)}` : "#reviews";
    case "settings":
      return route.section ? `#settings/${route.section}` : "#settings";
    default:
      return "#";
  }
}

/* ---------------------------------------------------------------- groups */

/** Who holds a job right now: the subagent, the main agent that reviews it, or nobody. */
export type Group = "working" | "review" | "finished";
export type JobFilter = "all" | Group | "failed" | "cancelled";
export type JobState =
  | "queued"
  | "working"
  | "review"
  | "accepted"
  | "rejected"
  | "failed"
  | "cancelled"
  | "done";

type Standing = Pick<Job, "status" | "review"> & { events?: JobEvent[] };

export function isActive(job: Pick<Job, "status">): boolean {
  return job.status === "queued" || job.status === "running";
}

export function groupOf(job: Standing): Group {
  if (isActive(job)) return "working";
  return job.review === "pending" ? "review" : "finished";
}

/** Waiting for a free slot. The gateway calls a follow-up "running" from the
 *  moment it is sent; until it gets a slot, the last status it reported is
 *  still the end of the run before. */
export function isWaiting(job: Pick<Job, "status"> & { events?: JobEvent[] }): boolean {
  if (job.status !== "running") return job.status === "queued";
  const last = job.events?.filter((event) => event.type === "job" && typeof event.payload.status === "string").pop();
  return last !== undefined && last.payload.status !== "running";
}

/** A verdict outranks how the run ended; a failed run stays "failed" until then. */
export function stateOf(job: Standing): JobState {
  if (isWaiting(job)) return "queued";
  if (job.status === "running") return "working";
  if (job.review === "accepted" || job.review === "rejected") return job.review;
  if (job.status === "failed" || job.status === "cancelled") return job.status;
  return job.review === "pending" ? "review" : "done";
}

export const STATE_LABEL: Record<JobState, string> = {
  queued: "Queued",
  working: "Working",
  review: "With the main agent",
  accepted: "Accepted",
  rejected: "Rejected",
  failed: "Failed",
  cancelled: "Cancelled",
  done: "Done",
};

export function matchesFilter(job: Standing, filter: JobFilter): boolean {
  if (filter === "all") return true;
  if (filter === "failed" || filter === "cancelled") return job.status === filter;
  return groupOf(job) === filter;
}

/** Every word must appear somewhere in the job, in any order. */
export function matchesQuery(job: Job, query: string): boolean {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (words.length === 0) return true;
  const text = [job.task, job.label, job.source, job.provider, job.model, job.workspace, job.id]
    .join("\n")
    .toLowerCase();
  return words.every((word) => text.includes(word));
}

/* ---------------------------------------------------------------- wording */

export function projectName(workspace: string): string {
  return workspace.split(/[\\/]/).filter(Boolean).pop() ?? workspace;
}

/** The first line that says something, without its Markdown marks. */
export function plainLine(text: string, max = 180): string {
  for (const raw of text.split(/\r?\n/)) {
    const line = raw
      .trim()
      .replace(/^(#{1,6}|[-*>]|\d+\.)\s+/, "")
      .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
      .replace(/\*\*|`/g, "")
      .trim();
    if (!/[\p{L}\p{N}]/u.test(line) || line.startsWith("|")) continue;
    return line.length > max ? `${line.slice(0, max).trimEnd()}…` : line;
  }
  return "";
}

/** Agents write tasks as whole prompts: context first, then a "TASK:" line.
 *  Titled by their first line, those would all read the same. */
export function taskTitle(task: string): string {
  for (const label of ["task", "goal"]) {
    const stated = new RegExp(`^(?:#{1,6} +)?(?:\\*\\*)?${label}(?:\\*\\*)?:`, "im").exec(task);
    const rest = stated ? task.slice(stated.index + stated[0].length) : "";
    // Nothing before the next heading: the label is empty.
    const title = /^\s*#/.test(rest) ? "" : plainLine(rest);
    if (title) return title.charAt(0).toUpperCase() + title.slice(1);
  }
  const withoutRepo = task.replace(/^\s*(?:repo|workspace|project):[^\n]*?(?:\.\s+|\n)/i, "");
  return plainLine(withoutRepo) || plainLine(task) || "Untitled task";
}

export function spanText(ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) return "";
  const seconds = Math.round(ms / 1000);
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m ${seconds % 60}s`;
  return `${Math.floor(minutes / 60)}h ${minutes % 60}m`;
}

function messageIn(body: string): string {
  // The gateway may add a note after the provider's JSON.
  const end = body.lastIndexOf("}") + 1;
  const note = plainLine(body.slice(end));
  try {
    const parsed = JSON.parse(body.slice(0, end)) as Record<string, unknown>;
    const error = parsed.error;
    const nested = error && typeof error === "object" ? (error as Record<string, unknown>).message : error;
    for (const value of [nested, parsed.message, parsed.detail]) {
      if (typeof value === "string" && value.trim()) return `${value.trim()} ${note}`.trim();
    }
  } catch {
    // Not JSON: the text itself is the message.
  }
  return plainLine(body);
}

/** A provider error as one readable line. The full text stays in the transcript. */
export function errorSummary(error: string): string {
  const http = /returned HTTP (\d{3})[^:]*:\s*([\s\S]*)$/.exec(error);
  if (!http) return plainLine(error.replace(/^\s*https?:\/\/\S+\s/, "The provider "));
  const message = messageIn(http[2]);
  const lead = http[1] === "401" ? "The provider refused the key (HTTP 401)" : `The provider returned HTTP ${http[1]}`;
  return message ? `${lead}: ${message}` : lead;
}

/* ---------------------------------------------------------------- tools */

const VERBS: Record<string, [now: string, past: string]> = {
  read_file: ["Reading", "Read"],
  write_file: ["Writing", "Wrote"],
  edit_file: ["Editing", "Edited"],
  list_dir: ["Listing", "Listed"],
  search_files: ["Searching for", "Searched for"],
  web_fetch: ["Fetching", "Fetched"],
  run_command: ["Running", "Ran"],
  load_skill: ["Loading skill", "Loaded skill"],
};
const TARGETS = ["command", "path", "pattern", "query", "url", "name"];

export interface ToolText {
  verb: string;
  target: string;
}

export function toolText(name: string, args: unknown, running: boolean): ToolText {
  let values = args;
  if (typeof args === "string") {
    try {
      values = JSON.parse(args);
    } catch {
      values = null;
    }
  }
  const fields = (values && typeof values === "object" ? values : {}) as Record<string, unknown>;
  const verbs = VERBS[name];
  if (!verbs) {
    const first = Object.values(fields).find((value) => typeof value === "string") as string | undefined;
    return { verb: running ? "Using" : "Used", target: first ? `${name} ${first}` : name };
  }
  const key = TARGETS.find((candidate) => typeof fields[candidate] === "string");
  const target = key ? (fields[key] as string) : "";
  const wholeFolder = name === "list_dir" && (target === "" || target === ".");
  return { verb: verbs[running ? 0 : 1], target: wholeFolder ? "the project folder" : target };
}

export function toolFailed(output: string): boolean {
  return output.startsWith("error:") || /^exit_code=(?!0\b)/.test(output);
}

/* ---------------------------------------------------------------- live run */

type Run = Pick<Job, "status" | "created_at" | "started_at"> & { events: JobEvent[] };

interface Call {
  event: JobEvent;
  result?: JobEvent;
}

/** Pair each tool call with its result. Providers may reuse call ids across turns. */
function calls(events: JobEvent[]): Call[] {
  const all: Call[] = [];
  for (const event of events) {
    if (event.type === "tool_call") all.push({ event });
    if (event.type === "tool_result") {
      const open = all.find((call) => !call.result && call.event.payload.id === event.payload.id);
      if (open) open.result = event;
    }
  }
  return all;
}

/** When the current run began. A follow-up keeps the job's first `started_at`,
 *  so the latest "running" event is the better answer when there is one. */
export function runStart(run: Pick<Job, "created_at" | "started_at"> & { events?: JobEvent[] }): number {
  const began = run.events?.filter((event) => event.type === "job" && event.payload.status === "running").pop();
  return new Date(began?.at ?? run.started_at ?? run.created_at).getTime();
}

export interface LiveStep extends ToolText {
  /** When this step began, so the board can say how long it has lasted. */
  since: string;
}

export function liveStep(run: Run): LiveStep {
  if (isWaiting(run)) {
    return { verb: "Waiting for a free slot", target: "", since: run.created_at };
  }
  const open = calls(run.events).filter((call) => !call.result).pop();
  if (open) {
    const { name, arguments: args } = open.event.payload;
    return { ...toolText(String(name ?? "tool"), args, true), since: open.event.at };
  }
  const last = run.events[run.events.length - 1];
  return { verb: "Thinking", target: "", since: last?.at ?? run.started_at ?? run.created_at };
}

export interface TraceSpan {
  /** Where the call sits in the run so far, from 0 to 1. */
  from: number;
  to: number;
  tone: "ok" | "failed" | "open";
  label: string;
}

/** The run as a timeline: a span per tool call, and gaps while the model thinks. */
export function traceOf(run: Run, now: number): TraceSpan[] {
  const start = runStart(run);
  const total = now - start;
  if (!Number.isFinite(total) || total <= 0) return [];
  const place = (iso: string) => (new Date(iso).getTime() - start) / total;
  const spans: TraceSpan[] = [];
  for (const { event, result } of calls(run.events)) {
    const from = place(event.at);
    // A follow-up keeps the earlier run's events: only this run is drawn.
    if (!(from >= 0)) continue;
    const text = toolText(String(event.payload.name ?? "tool"), event.payload.arguments, !result);
    const failed = result !== undefined && toolFailed(String(result.payload.output ?? ""));
    spans.push({
      from: Math.min(from, 1),
      to: Math.min(result ? place(result.at) : 1, 1),
      tone: result ? (failed ? "failed" : "ok") : "open",
      label: `${text.verb} ${text.target}`.trim(),
    });
  }
  return spans;
}
