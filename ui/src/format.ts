import type { Job, JobEvent } from "./types";

export function formatDuration(job: Job, now: number): string {
  const start = job.started_at ?? job.created_at;
  const end = job.finished_at ?? new Date(now).toISOString();
  const ms = new Date(end).getTime() - new Date(start).getTime();
  if (!Number.isFinite(ms) || ms < 0) return "";
  const seconds = Math.round(ms / 1000);
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  return `${minutes}m ${seconds % 60}s`;
}

export function shortenPath(path: string, max = 44): string {
  if (path.length <= max) return path;
  const parts = path.split(/[\\/]/).filter(Boolean);
  let out = parts[parts.length - 1] ?? path;
  for (let index = parts.length - 2; index >= 0; index--) {
    const candidate = `${parts[index]}/${out}`;
    if (candidate.length + 2 > max) break;
    out = candidate;
  }
  return `…/${out}`;
}

/** Keep both ends of a long path: the drive and the leaf folder matter most. */
export function middlePath(path: string, max = 64): string {
  if (path.length <= max) return path;
  const budget = max - 1;
  const head = path.slice(0, Math.ceil(budget / 3));
  const tail = path.slice(path.length - Math.floor((budget * 2) / 3));
  return `${head}…${tail}`;
}

export function firstLine(text: string, max = 140): string {
  const line = text.split(/\r?\n/).find((candidate) => candidate.trim().length > 0) ?? "";
  return line.length > max ? `${line.slice(0, max)}…` : line;
}

export function compactJson(value: unknown, max = 120): string {
  const text = typeof value === "string" ? value : JSON.stringify(value);
  return text.length > max ? `${text.slice(0, max)}…` : text;
}

export function eventSummary(event: JobEvent): string {
  const payload = event.payload ?? {};
  switch (event.type) {
    case "turn":
      return `turn ${String(payload.turn ?? "?")} · ${String(payload.protocol ?? "")}`;
    case "text":
      return firstLine(String(payload.text ?? ""));
    case "tool_call":
      return `→ ${String(payload.name ?? "?")}(${compactJson(payload.arguments)})`;
    case "tool_result":
      return `← ${String(payload.name ?? "")}: ${firstLine(String(payload.output ?? ""))}`;
    case "skills": {
      const names = Array.isArray(payload.names) ? payload.names.map(String).join(", ") : "";
      return `${names} · ${payload.mode === "inline" ? "full text in the prompt" : "on demand with load_skill"}`;
    }
    case "job": {
      const entries = Object.entries(payload)
        .map(([key, value]) => `${key}=${compactJson(value, 60)}`)
        .join(" ");
      return entries || "update";
    }
    default:
      return compactJson(payload);
  }
}

export function formatTime(iso: string): string {
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? iso : date.toLocaleString();
}

/** "just now", "4 min ago", "3 h ago", or the date for anything older than a day. */
export function ago(iso: string | null | undefined, now: number): string {
  if (!iso) return "";
  const then = new Date(iso).getTime();
  if (Number.isNaN(then)) return "";
  const seconds = Math.max(0, Math.round((now - then) / 1000));
  if (seconds < 45) return "just now";
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes} min ago`;
  const hours = Math.round(minutes / 60);
  if (hours < 24) return `${hours} h ago`;
  return new Date(iso).toLocaleDateString();
}
