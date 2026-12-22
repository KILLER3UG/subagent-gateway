import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { errorSummary, isActive, isWaiting, liveStep, projectName, routeHash, spanText, stateOf } from "../board";
import { eventSummary, formatDuration, formatTime } from "../format";
import { readTranscript, senderName } from "../transcript";
import type { JobDetail } from "../types";
import { ArrowUpIcon } from "./icons";
import Prose from "./Prose";
import Pulse from "./Pulse";
import StateIcon, { StateText } from "./StateIcon";
import Steps from "./Steps";

interface Props {
  detail: JobDetail;
  now: number;
  onCancel: (id: string) => Promise<void>;
  onContinue: (id: string, message: string) => Promise<void>;
}

/** Tasks are often whole prompts: past this many characters they fold. */
const LONG_MESSAGE = 700;

function Message({ text, from, first }: { text: string; from: string | null; first: boolean }) {
  const long = text.length > LONG_MESSAGE;
  const [open, setOpen] = useState(false);
  return (
    <li className={`msg ${from === "dashboard" ? "msg-you" : ""}`}>
      <span className="msg-from">{senderName(from, first)}</span>
      <div className={long && !open ? "bubble folded" : "bubble"}>
        <Prose text={text} breaks />
      </div>
      {long && (
        <button className="st-link" onClick={() => setOpen(!open)} aria-expanded={open}>
          {open ? "Show less" : "Show the full message"}
        </button>
      )}
    </li>
  );
}

/** What the subagent is doing this second, when no tool row already says it. */
function LiveLine({ detail, now }: { detail: JobDetail; now: number }) {
  const { verb, since } = liveStep(detail);
  return (
    <li className="step step-live" role="status">
      <span className="step-icon">
        {isWaiting(detail) ? <StateIcon state="queued" /> : <Pulse busy="thinking" size={18} />}
      </span>
      <div className="step-head">
        <span className="step-text glint">{verb}</span>
        <span className="step-note" aria-hidden>
          {spanText(now - new Date(since).getTime())}
        </span>
      </div>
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
  // Messages the subagent has not read yet: a queued job reads them when it starts.
  const [sent, setSent] = useState<string[]>([]);

  const toLatest = () => {
    const el = scroller.current;
    if (el) el.scrollTop = el.scrollHeight;
  };

  // Follow new activity only while the reader is already at the end.
  useLayoutEffect(() => {
    if (following.current) toLatest();
  }, [detail.messages.length, detail.events.length, sent.length]);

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
    if (!text || sending) return;
    setSending(true);
    setSendError(null);
    try {
      await onContinue(detail.id, text);
      setDraft("");
      setSent((all) => [...all, text]);
      following.current = true;
    } catch (error) {
      setSendError(error instanceof Error ? error.message : String(error));
    } finally {
      setSending(false);
    }
  };

  const entries = readTranscript(detail.messages, detail.events);
  const unread = sent.filter((text) => !entries.some((entry) => entry.kind === "message" && entry.text === text));
  const last = entries[entries.length - 1];
  const lastStep = last?.kind === "work" ? last.steps[last.steps.length - 1] : undefined;
  const toolOpen = lastStep?.kind === "tool" && lastStep.output === undefined;
  const liveLine = running && !toolOpen && <LiveLine detail={detail} now={now} />;

  return (
    <section className="chat-view">
      <header className="chat-head">
        <div className="chat-inner chat-head-row">
          <p className="chat-about">
            <StateText state={stateOf(detail)} />
            <span title={formatTime(detail.created_at)}>
              {isWaiting(detail) ? "waiting for a free slot" : `${running ? "running for" : "took"} ${formatDuration(detail, now)}`}
            </span>
            <span>
              {detail.label ?? detail.source ?? "api"} in <b title={detail.workspace}>{projectName(detail.workspace)}</b>
            </span>
            <span title={detail.provider}>{detail.model}</span>
            {detail.skills?.map((skill) => (
              <span key={skill.name} className="st-tag" title={`Skill: ${skill.description} (${skill.source ?? "saved"})`}>
                {skill.name}
              </span>
            ))}
          </p>
          {running ? (
            <StopButton onStop={() => onCancel(detail.id)} />
          ) : (
            detail.review && (
              <a className="st-btn" href={routeHash({ view: "reviews", id: detail.id })}>
                See result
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
              if (entry.kind === "message") {
                return <Message key={entry.key} text={entry.text} from={entry.from} first={position === 0} />;
              }
              if (entry.kind === "text") {
                return (
                  <li key={entry.key}>
                    <Prose text={entry.text} />
                  </li>
                );
              }
              return (
                <li key={entry.key}>
                  <Steps steps={entry.steps} live={running && entry === last}>
                    {entry === last && liveLine}
                  </Steps>
                </li>
              );
            })}
            {last?.kind !== "work" && liveLine && (
              <li>
                <Steps steps={[]} live>
                  {liveLine}
                </Steps>
              </li>
            )}
            {unread.map((text, index) => (
              <li key={index} className="msg msg-you">
                <span className="msg-from">You, not read yet</span>
                <div className="bubble">
                  <Prose text={text} breaks />
                </div>
              </li>
            ))}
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
              aria-label={running ? "New goal or detail" : "Follow-up message"}
              placeholder={running ? "Change the goal or add a detail" : "Send a follow-up to this subagent"}
              onChange={(event) => setDraft(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
                  event.preventDefault();
                  void send();
                }
              }}
            />
            <button
              className="send"
              disabled={sending || !draft.trim()}
              onClick={() => void send()}
              title={running ? "Interrupt and send" : "Send"}
              aria-label={running ? "Interrupt and send" : "Send"}
            >
              <ArrowUpIcon />
            </button>
          </div>
          {running && unsent && (
            <p className="composer-hint">Sending interrupts the current step. The subagent keeps its work so far, and the main agent sees the change.</p>
          )}
        </div>
      </footer>
    </section>
  );
}
