import type { JobView } from "../App";
import { formatDuration, middlePath } from "../format";
import type { JobEvent } from "../types";

interface Props {
  job: JobView;
  now: number;
  onOpen: () => void;
}

interface Step {
  id: string;
  name: string;
  status: "running" | "done";
}

/** Pair tool_call/tool_result events into an auditable list of steps. */
function buildSteps(events: JobEvent[]): Step[] {
  const steps: Step[] = [];
  for (const event of events) {
    if (event.type === "tool_call") {
      steps.push({
        id: String(event.payload.id ?? ""),
        name: String(event.payload.name ?? "tool"),
        status: "running",
      });
    } else if (event.type === "tool_result") {
      const id = String(event.payload.id ?? "");
      for (let index = steps.length - 1; index >= 0; index--) {
        if (steps[index].id === id) {
          steps[index].status = "done";
          break;
        }
      }
    }
  }
  return steps.slice(-4);
}

function lastTurn(events: JobEvent[]): number | null {
  for (let index = events.length - 1; index >= 0; index--) {
    if (events[index].type === "turn") {
      const turn = events[index].payload.turn;
      return typeof turn === "number" ? turn : null;
    }
  }
  return null;
}

function FolderIcon() {
  return (
    <svg width="12" height="12" viewBox="0 0 16 16" fill="none" aria-hidden>
      <path
        d="M1.5 3.5h4l1.5 2h7.5v7a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1v-9z"
        stroke="currentColor"
        strokeWidth="1.2"
        strokeLinejoin="round"
      />
    </svg>
  );
}

export default function JobCard({ job, now, onOpen }: Props) {
  const steps = buildSteps(job.events);
  const last = job.events[job.events.length - 1];
  const thinking = job.status === "running" && last?.type !== "tool_call";
  const turn = lastTurn(job.events);
  const duration = formatDuration(job, now);
  const stamp = job.status === "done" ? `took ${duration}` : duration;

  return (
    <article className={`card status-${job.status}`} onClick={onOpen}>
      <header className="card-head">
        <span className="pill">
          <span className="dot" />
          {job.status}
        </span>
        <span className="origin">{job.label ?? job.source ?? "api"}</span>
        {job.review && job.status !== "running" && job.status !== "queued" && (
          <span className={`review-badge review-${job.review}`}>
            {job.review === "pending" ? "needs review" : job.review}
          </span>
        )}
        <span className="elapsed">{stamp}</span>
      </header>

      <div className="chat-mini">
        {job.task.trim() && <div className="mini-user">{job.task}</div>}

        <div className="mini-assistant">
          {steps.map((step, idx) => (
            <div className="step" key={`${step.id}-${idx}`}>
              {step.status === "done" ? (
                <span className="step-check">✓</span>
              ) : (
                <span className="step-ring" />
              )}
              <span className="step-name">{step.name}</span>
            </div>
          ))}
          {job.status === "queued" && (
            <div className="step">
              <span className="step-ring" />
              <span className="step-name">waiting for a slot</span>
            </div>
          )}
          {thinking && (
            <div className="step">
              <span className="spinner" />
              <span className="step-name">thinking…</span>
              {turn !== null && <span className="step-status">turn {turn}</span>}
            </div>
          )}
          {job.output && <p className="mini-output">{job.output}</p>}
          {job.status === "failed" && job.error && <p className="mini-error">{job.error}</p>}
        </div>
      </div>

      <footer className="card-foot">
        {job.skills && job.skills.length > 0 && (
          <div className="skill-chips" aria-label="Skills">
            {job.skills.map((skill) => (
              <span key={skill.name} className="skill-chip" title={skill.description}>
                {skill.name}
              </span>
            ))}
          </div>
        )}
        <div className="card-model">
          <span className="provider-tag">{job.provider}</span>
          <span className="model-name">{job.model}</span>
        </div>
        <div className="folder-row" title={job.workspace}>
          <FolderIcon />
          <span className="folder-path">{middlePath(job.workspace, 52)}</span>
        </div>
      </footer>
    </article>
  );
}
