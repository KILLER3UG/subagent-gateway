import { useEffect, useLayoutEffect, useRef, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { errorSummary, isActive, isWaiting, projectName, routeHash, stateOf, taskTitle, toolFailed, toolText } from "../board";
import { eventSummary, formatDuration, formatTime } from "../format";
import type { JobDetail } from "../types";
import { ArrowUpIcon, ChevronRightIcon } from "./icons";
import StateIcon, { StateText } from "./StateIcon";

interface Props {
  detail: JobDetail;
  now: number;
  onCancel: (id: string) => Promise<void>;
  onContinue: (id: string, message: string) => Promise<void>;
}

interface ToolRow {
  id: string;
  name: string;
  args: unknown;
  output?: string;
}

type Entry =
  | { kind: "message"; message: Record<string, unknown>; index: number }
  | { kind: "tools"; key: string; rows: ToolRow[] };

/** Long groups show their latest steps first; the rest are one click away. */
const STEPS_SHOWN = 6;
/** Tasks are often whole prompts: past this many characters they fold. */
const LONG_MESSAGE = 600;

/** Fold tool calls and their results into the run of steps they belong to. */
function groupTools(messages: Array<Record<string, unknown>>): Entry[] {
  const entries: Entry[] = [];
  const pendingByCallId = new Map<string, ToolRow[]>();
  const addRow = (row: ToolRow) => {
    const last = entries[entries.length - 1];
    if (last?.kind === "tools") last.rows.push(row);
    else entries.push({ kind: "tools", key: row.id, rows: [row] });
  };

  messages.forEach((message, index) => {
    const role = String(message.role);
    if (role === "assistant") {
      const content = typeof message.content === "string" ? message.content.trim() : "";
      if (content) entries.push({ kind: "message", message, index });
      const calls = Array.isArray(message.tool_calls)
        ? (message.tool_calls as Array<Record<string, unknown>>)
        : [];
      calls.forEach((call, callIndex) => {
        const callId = String(call.id ?? `call_${index}_${callIndex}`);
        const row: ToolRow = {
          id: `${callId}_${index}_${callIndex}`,
          name: String(call.name ?? "tool"),
          args: call.arguments,
        };
        pendingByCallId.set(callId, [...(pendingByCallId.get(callId) ?? []), row]);
        addRow(row);
      });
      return;
    }
    if (role === "tool") {
      const callId = String(message.tool_call_id ?? "");
      const output = typeof message.content === "string" ? message.content : JSON.stringify(message);
      const row = pendingByCallId.get(callId)?.shift();
      if (row) row.output = output;
      else addRow({ id: `${callId || "t"}_${index}`, name: String(message.name ?? "tool"), args: null, output });
      return;
    }
    entries.push({ kind: "message", message, index });
  });
  return entries;
}

function ToolStep({ row, live }: { row: ToolRow; live: boolean }) {
  const [open, setOpen] = useState(false);
  const waiting = row.output === undefined;
  const failed = !waiting && toolFailed(row.output ?? "");
  const { verb, target } = toolText(row.name, row.args, waiting && live);
  return (
    <li className={failed ? "step failed" : "step"}>
      <button className="step-head" onClick={() => setOpen((value) => !value)} disabled={waiting} aria-expanded={open}>
        <StateIcon state={waiting ? (live ? "working" : "cancelled") : failed ? "rejected" : "accepted"} />
        <span className="step-text">
          {verb} {target && <code>{target}</code>}
        </span>
        {failed && <span className="step-failed">failed</span>}
        {!waiting && (
          <span className={`chevron ${open ? "open" : ""}`}>
            <ChevronRightIcon />
          </span>
        )}
      </button>
      {open && !waiting && <pre className="step-output">{row.output?.trim() || "(no output)"}</pre>}
    </li>
  );
}

function ToolSteps({ rows, live }: { rows: ToolRow[]; live: boolean }) {
  const [all, setAll] = useState(false);
  const hidden = all ? 0 : Math.max(0, rows.length - STEPS_SHOWN);
  return (
    <li className="msg-tools">
      {hidden > 0 && (
        <button className="st-link" onClick={() => setAll(true)}>
          Show {hidden} earlier step{hidden === 1 ? "" : "s"}
        </button>
      )}
      <ol className="steps">
        {rows.slice(hidden).map((row) => (
          <ToolStep key={row.id} row={row} live={live} />
        ))}
      </ol>
    </li>
  );
}

function UserMessage({ text }: { text: string }) {
  const long = text.length > LONG_MESSAGE;
  const [open, setOpen] = useState(false);
  return (
    <li className="msg-user">
      <div className={long && !open ? "bubble folded" : "bubble"}>{text}</div>
      {long && (
        <button className="st-link" onClick={() => setOpen((value) => !value)} aria-expanded={open}>
          {open ? "Show less" : "Show the full message"}
        </button>
      )}
    </li>
  );
}

function StopButton({ onStop }: { onStop: () => Promise<void> }) {
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (!asking) return;
    // Capture, so Escape closes the question before it can leave the page.
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      setAsking(false);
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [asking]);
  if (!asking) {
    return (
      <button className="st-btn" onClick={() => setAsking(true)}>
        Stop
      </button>
    );
  }
  return (
    <span className="confirm" role="group" aria-label="Stop this subagent?">
      Stop this subagent?
      <button className="st-btn" autoFocus onClick={() => setAsking(false)} disabled={busy}>
        Keep running
      </button>
      <button
        className="st-btn st-btn-danger"
        disabled={busy}
        onClick={async () => {
          setBusy(true);
          await onStop();
          setBusy(false);
          setAsking(false);
        }}
      >
        Stop
      </button>
    </span>
  );
}

export default function JobChat({ detail, now, onCancel, onContinue }: Props) {
  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);
  const [sendError, setSendError] = useState<string | null>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const composer = useRef<HTMLTextAreaElement>(null);
  const following = useRef(true);
  const [away, setAway] = useState(false);
  const running = isActive(detail);
  const title = taskTitle(detail.task);

  const toLatest = () => {
    const el = scroller.current;
    if (el) el.scrollTop = el.scrollHeight;
  };

  // Follow new activity only while the reader is already at the end.
  useLayoutEffect(() => {
    if (following.current) toLatest();
  }, [detail.messages.length, detail.events.length]);

  // Escape goes back to the board, but never at the cost of an unsent message.
  const unsent = draft.trim() !== "";
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      if (event.target instanceof HTMLTextAreaElement) event.target.blur();
      else if (!unsent) window.location.hash = routeHash({ view: "jobs" });
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [unsent]);

  // Grow with the text, up to the CSS max-height.
  useLayoutEffect(() => {
    const el = composer.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${el.scrollHeight}px`;
  }, [draft]);

  const send = async () => {
    const text = draft.trim();
    if (!text || sending || running) return;
    setSending(true);
    setSendError(null);
    try {
      await onContinue(detail.id, text);
      setDraft("");
      following.current = true;
    } catch (error) {
      setSendError(error instanceof Error ? error.message : String(error));
    } finally {
      setSending(false);
    }
  };

  const entries = groupTools(detail.messages).filter(
    // A one-line task is already the title.
    (entry) => !(entry.kind === "message" && entry.index === 0 && String(entry.message.content ?? "").trim() === title),
  );

  return (
    <section className="chat-view">
      <header className="chat-head">
        <div className="chat-inner chat-head-row">
          <div className="chat-about">
            <h2>{title}</h2>
            <p>
              <StateText state={stateOf(detail)} />
              <span>
                {detail.label ?? detail.source ?? "api"} in <b title={detail.workspace}>{projectName(detail.workspace)}</b> on{" "}
                {detail.provider}/{detail.model}
              </span>
              <span title={formatTime(detail.created_at)}>
                {isWaiting(detail)
                  ? "waiting for a free slot"
                  : `${running ? "running for" : "took"} ${formatDuration(detail, now)}`}
              </span>
            </p>
            {detail.skills && detail.skills.length > 0 && (
              <p>
                Skills:{" "}
                {detail.skills.map((skill) => (
                  <span key={skill.name} className="st-tag" title={`${skill.description} (${skill.source ?? "saved"})`}>
                    {skill.name}
                  </span>
                ))}
              </p>
            )}
          </div>
          {running ? (
            <StopButton onStop={() => onCancel(detail.id)} />
          ) : (
            detail.review && (
              <a
                className={`st-btn ${detail.review === "pending" ? "st-btn-primary" : ""}`}
                href={routeHash({ view: "reviews", id: detail.id })}
              >
                {detail.review === "pending" ? "Review changes" : "See changes"}
              </a>
            )
          )}
        </div>
      </header>

      <div
        className="chat-scroll"
        ref={scroller}
        onScroll={(event) => {
          const el = event.currentTarget;
          following.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
          setAway(!following.current);
        }}
      >
        <div className="chat-inner">
          <ol className="messages">
            {entries.map((entry, position) => {
              if (entry.kind === "tools") {
                return <ToolSteps key={entry.key} rows={entry.rows} live={running && position === entries.length - 1} />;
              }
              const text = String(entry.message.content ?? "");
              if (entry.message.role === "user") return <UserMessage key={entry.index} text={text} />;
              return (
                <li key={entry.index} className="md">
                  <ReactMarkdown remarkPlugins={[remarkGfm]}>{text}</ReactMarkdown>
                </li>
              );
            })}
          </ol>

          {detail.error && (
            <div className="run-error" role="alert">
              <p>{errorSummary(detail.error)}</p>
              {errorSummary(detail.error) !== detail.error.trim() && (
                <details>
                  <summary>Full error</summary>
                  <pre>{detail.error}</pre>
                </details>
              )}
            </div>
          )}

          <details className="event-log">
            <summary>Event log ({detail.events.length})</summary>
            <ol>
              {detail.events.map((event) => (
                <li key={event.seq}>
                  <span>{event.type}</span>
                  <span>{eventSummary(event)}</span>
                </li>
              ))}
            </ol>
            <p>Job {detail.id}</p>
          </details>
        </div>
      </div>

      <footer className="composer">
        <div className="chat-inner">
          {away && (
            <button className="st-btn jump" onClick={toLatest}>
              Jump to latest
            </button>
          )}
          {sendError && (
            <p className="form-error" role="alert">
              {sendError}
            </p>
          )}
          <div className="composer-box">
            <textarea
              ref={composer}
              rows={1}
              value={draft}
              aria-label="Follow-up message"
              placeholder={running ? "You can send a follow-up when this run ends" : "Send a follow-up to this subagent"}
              onChange={(event) => setDraft(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
                  event.preventDefault();
                  void send();
                }
              }}
              disabled={running}
            />
            <button
              className="send"
              disabled={running || sending || !draft.trim()}
              onClick={() => void send()}
              title="Send"
              aria-label="Send"
            >
              <ArrowUpIcon />
            </button>
          </div>
        </div>
      </footer>
    </section>
  );
}
