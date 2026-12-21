import { useEffect, useRef, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import type { JobDetail } from "../types";
import { eventSummary, formatTime } from "../format";

interface Props {
  detail: JobDetail;
  onBack: () => void;
  onCancel: (id: string) => void;
  onContinue: (id: string, message: string) => Promise<void>;
}

interface ToolRow {
  id: string;
  name: string;
  args: string;
  output?: string;
}

interface ToolGroup {
  key: string;
  rows: ToolRow[];
}

type Entry =
  | { kind: "message"; message: Record<string, unknown>; index: number }
  | { kind: "tools"; group: ToolGroup };

function compact(value: unknown, max = 70): string {
  const text = typeof value === "string" ? value : JSON.stringify(value ?? {});
  if (!text) return "";
  return text.length > max ? `${text.slice(0, max)}…` : text;
}

/** Single-argument calls read better as just the value: `list_dir src`. */
function formatArgs(value: unknown): string {
  if (value && typeof value === "object") {
    const entries = Object.entries(value as Record<string, unknown>);
    if (entries.length === 1 && typeof entries[0][1] === "string") {
      return entries[0][1] as string;
    }
  }
  return compact(value);
}

/** Fold assistant tool calls and their tool results into collapsible groups. */
function groupTools(messages: Array<Record<string, unknown>>): Entry[] {
  const entries: Entry[] = [];
  const pendingByCallId = new Map<string, ToolRow[]>();

  messages.forEach((message, index) => {
    const role = String(message.role);
    if (role === "assistant") {
      const content = typeof message.content === "string" ? message.content.trim() : "";
      const calls = Array.isArray(message.tool_calls)
        ? (message.tool_calls as Array<Record<string, unknown>>)
        : [];
      if (content) entries.push({ kind: "message", message, index });
      if (calls.length) {
        const group: ToolGroup = { key: `g${index}`, rows: [] };
        calls.forEach((call, callIndex) => {
          const callId = String(call.id ?? `call_${index}_${callIndex}`);
          const row: ToolRow = {
            id: `${callId}_${index}_${callIndex}`,
            name: String(call.name ?? "tool"),
            args: formatArgs(call.arguments),
          };
          const queue = pendingByCallId.get(callId) ?? [];
          queue.push(row);
          pendingByCallId.set(callId, queue);
          group.rows.push(row);
        });
        entries.push({ kind: "tools", group });
      }
      return;
    }
    if (role === "tool") {
      const callId = String(message.tool_call_id ?? "");
      const output = typeof message.content === "string" ? message.content : JSON.stringify(message);
      const queue = pendingByCallId.get(callId);
      const row = queue?.shift();
      if (row) {
        row.output = output;
      } else {
        entries.push({
          kind: "tools",
          group: {
            key: `t${index}`,
            rows: [{ id: `${callId || "t"}_${index}`, name: String(message.name ?? "tool"), args: "", output }],
          },
        });
      }
      return;
    }
    entries.push({ kind: "message", message, index });
  });
  return entries;
}

function ToolGroupView({ group }: { group: ToolGroup }) {
  const [open, setOpen] = useState(false);
  const [openRows, setOpenRows] = useState<Record<string, boolean>>({});
  const count = group.rows.length;
  const summary =
    count === 1
      ? `${group.rows[0].name} ${group.rows[0].args}`.trim()
      : `used ${count} tools`;

  return (
    <li className="msg-tools">
      <div className="tool-group">
        <button className="tool-summary" onClick={() => setOpen((value) => !value)}>
          <span className={`chevron ${open ? "open" : ""}`}>›</span>
          <span className="tool-summary-text">{summary}</span>
        </button>
        {open && (
          <div className="tool-card">
            {group.rows.map((row) => {
              const expanded = !!openRows[row.id];
              const failed = row.output?.startsWith("error:") ?? false;
              return (
                <div key={row.id} className={`tool-row ${failed ? "failed" : ""}`}>
                  <button
                    className="tool-row-head"
                    onClick={() =>
                      setOpenRows((previous) => ({ ...previous, [row.id]: !previous[row.id] }))
                    }
                    disabled={row.output === undefined}
                  >
                    {row.output === undefined ? (
                      <span className="step-ring" />
                    ) : failed ? (
                      <span className="step-check err">✕</span>
                    ) : (
                      <span className="step-check">✓</span>
                    )}
                    <span className="tool-row-label">
                      {row.name}
                      {row.args ? ` ${row.args}` : ""}
                    </span>
                    <span className={`chevron ${expanded ? "open" : ""}`}>›</span>
                  </button>
                  {expanded && row.output !== undefined && (
                    <pre className="tool-output">{row.output}</pre>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>
    </li>
  );
}

export default function JobChat({ detail, onBack, onCancel, onContinue }: Props) {
  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);
  const [sendError, setSendError] = useState<string | null>(null);
  const bottomRef = useRef<HTMLDivElement | null>(null);
  const running = detail.status === "running" || detail.status === "queued";

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ block: "end" });
  }, [detail.messages.length, detail.events.length]);

  const send = async () => {
    const text = draft.trim();
    if (!text || sending || running) return;
    setSending(true);
    setSendError(null);
    try {
      await onContinue(detail.id, text);
      setDraft("");
    } catch (error) {
      setSendError(error instanceof Error ? error.message : String(error));
    } finally {
      setSending(false);
    }
  };

  return (
    <section className="chat-view">
      <header className="chat-head">
        <button className="back" onClick={onBack} title="Back to the grid">
          ‹ back
        </button>
        <span className={`pill status-${detail.status}`}>
          <span className="dot" />
          {detail.status}
        </span>
        <span className="chat-title">{detail.label ?? detail.source ?? "subagent"}</span>
        {running && (
          <button className="danger" onClick={() => onCancel(detail.id)}>
            cancel
          </button>
        )}
        <span className="chat-model">
          {detail.provider}/{detail.model}
        </span>
      </header>

      <div className="chat-scroll">
        <div className="chat-inner">
          <div className="chat-meta">
            <span className="mono">{detail.id}</span>
            <span>·</span>
            <span className="mono">{detail.workspace}</span>
            <span>·</span>
            <span>{formatTime(detail.created_at)}</span>
            {detail.skills && detail.skills.length > 0 && (
              <>
                <span>·</span>
                <span className="skill-chips" aria-label="Skills">
                  {detail.skills.map((skill) => (
                    <span key={skill.name} className="skill-chip" title={`${skill.description} (${skill.source ?? "saved"})`}>
                      {skill.name}
                    </span>
                  ))}
                </span>
              </>
            )}
          </div>

          {detail.error && <pre className="output error">{detail.error}</pre>}

          <ol className="messages">
            {groupTools(detail.messages).map((entry) => {
              if (entry.kind === "tools") {
                return <ToolGroupView key={entry.group.key} group={entry.group} />;
              }
              const { message, index } = entry;
              const role = String(message.role);
              if (role === "user") {
                return (
                  <li key={index} className="msg msg-user">
                    <div className="bubble">{String(message.content ?? "")}</div>
                  </li>
                );
              }
              return (
                <li key={index} className="msg msg-assistant">
                  <span className="mrole">assistant</span>
                  <div className="md">
                    <ReactMarkdown remarkPlugins={[remarkGfm]}>
                      {String(message.content ?? "")}
                    </ReactMarkdown>
                  </div>
                </li>
              );
            })}
          </ol>

          <details className="events-fold">
            <summary>
              events <span className="count">{detail.events.length}</span>
            </summary>
            <ol className="events">
              {detail.events.map((event) => (
                <li key={event.seq}>
                  <span className={`etype etype-${event.type}`}>{event.type}</span>
                  <span>{eventSummary(event)}</span>
                </li>
              ))}
            </ol>
          </details>
          <div ref={bottomRef} />
        </div>
      </div>

      <footer className="composer">
        <div className="composer-pad">
          <div className="chat-inner">
            {sendError && (
              <p className="composer-error" role="alert">
                {sendError}
              </p>
            )}
            <div className="composer-box">
              <input
                value={draft}
                placeholder={running ? "subagent is working…" : "Send a follow-up to this subagent"}
                onChange={(event) => setDraft(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === "Enter" && !event.shiftKey) {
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
              >
                ↑
              </button>
            </div>
          </div>
        </div>
        <div className="rainbow-rule" />
      </footer>
    </section>
  );
}
