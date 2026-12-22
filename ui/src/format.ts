import { isActive, plainLine, runStart, spanText } from "./board";
import type { Job, JobEvent } from "./types";

export function formatDuration(job: Job & { events?: JobEvent[] }, now: number): string {
  // A continued job still carries the time its previous run finished.
  const end = job.finished_at && !isActive(job) ? new Date(job.finished_at).getTime() : now;
  return spanText(end - runStart(job));
}

function compactJson(value: unknown, max = 120): string {
  const text = (typeof value === "string" ? value : JSON.stringify(value)) ?? "";
  return text.length > max ? `${text.slice(0, max)}…` : text;
}

export function eventSummary(event: JobEvent): string {
  const payload = event.payload ?? {};
  switch (event.type) {
    case "turn":
      return `turn ${String(payload.turn ?? "?")} (${String(payload.protocol ?? "")})`;
    case "text":
      return plainLine(String(payload.text ?? ""));
    case "tool_call":
      return `${String(payload.name ?? "?")}(${compactJson(payload.arguments)})`;
    case "tool_result":
      return `${String(payload.name ?? "")}: ${plainLine(String(payload.output ?? ""))}`;
    case "skills": {
      const names = Array.isArray(payload.names) ? payload.names.map(String).join(", ") : "";
      return `${names} (${payload.mode === "inline" ? "full text in the prompt" : "on demand with load_skill"})`;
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
