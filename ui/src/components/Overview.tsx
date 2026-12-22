import type { JobView } from "../App";
import { errorSummary, groupOf, isWaiting, liveStep, projectName, routeHash, spanText, stateOf, taskTitle, traceOf } from "../board";
import { ago, formatDuration } from "../format";
import { flatText, latestThought, outcomeOf } from "../transcript";
import StateIcon from "./StateIcon";

const RECENT_SHOWN = 6;

const Byline = ({ job }: { job: JobView }) => (
  <span className="job-by">
    {job.label ?? job.source ?? "api"} in <b title={job.workspace}>{projectName(job.workspace)}</b> on{" "}
    <span title={job.provider}>{job.model}</span>
  </span>
);

/** The run so far as a timeline: blocks are tool calls, gaps are thinking. */
function LiveJob({ job, now }: { job: JobView; now: number }) {
  const step = liveStep(job);
  const spans = traceOf(job, now);
  const thought = flatText(latestThought(job.messages)).slice(0, 320);
  return (
    <a className="live" href={routeHash({ view: "job", id: job.id })}>
      <StateIcon state="working" />
      <span className="live-main">
        <span className="live-top">
          <span className="live-title">{taskTitle(job.task)}</span>
          <span className="live-clock">{formatDuration(job, now)}</span>
        </span>
        <Byline job={job} />
        {thought && <span className="live-thought">{thought}</span>}
        <span className="trace-line" aria-hidden>
          {spans.map((span, index) => (
            <span
              key={index}
              className={`trace-span trace-${span.tone}`}
              style={{ left: `${span.from * 100}%`, width: `${Math.max(0, span.to - span.from) * 100}%` }}
              title={span.label}
            />
          ))}
        </span>
        <span className="trace-step">
          <span>{step.verb}</span>
          {step.target && <code>{step.target}</code>}
          <span className="trace-since">for {spanText(now - new Date(step.since).getTime()) || "0s"}</span>
          {spans.length > 0 && (
            <span className="trace-count">
              {spans.length} tool call{spans.length === 1 ? "" : "s"}
            </span>
          )}
        </span>
      </span>
    </a>
  );
}

function JobLine({ job, now }: { job: JobView; now: number }) {
  const waiting = isWaiting(job);
  const outcome = waiting ? "Waiting for a free slot" : job.error && job.status === "failed" ? errorSummary(job.error) : outcomeOf(job.output ?? "").slice(0, 240);
  return (
    <a className="job" href={routeHash({ view: "job", id: job.id })}>
      <StateIcon state={stateOf(job)} />
      <span className="job-main">
        <span className="job-title">{taskTitle(job.task)}</span>
        {outcome && <span className={job.status === "failed" ? "job-outcome bad" : "job-outcome"}>{outcome}</span>}
      </span>
      <span className="job-when">{waiting ? "" : ago(job.finished_at ?? job.created_at, now)}</span>
    </a>
  );
}

/** A place to watch from. Results go to the main agent, so nothing here asks for a decision. */
export default function Overview({ jobs, now }: { jobs: JobView[]; now: number }) {
  const live = jobs.filter((job) => stateOf(job) === "working");
  const queued = jobs.filter((job) => stateOf(job) === "queued");
  const ended = jobs.filter((job) => groupOf(job) !== "working");
  const recent = [...ended]
    .sort((a, b) => (b.finished_at ?? b.created_at).localeCompare(a.finished_at ?? a.created_at))
    .slice(0, RECENT_SHOWN);
  const handed = ended.filter((job) => job.review === "pending").length;
  return (
    <main className="content">
      <div className="overview">
        <h2>
          {live.length === 0 ? "No subagent is running" : `${live.length} subagent${live.length === 1 ? "" : "s"} working`}
        </h2>
        <p>
          {handed > 0
            ? `${handed} finished run${handed === 1 ? " is" : "s are"} with the main agent, which checks the work and decides.`
            : "The main agent hands out the work and checks the results. Open a job to follow it or change its goal."}
        </p>
        {live.map((job) => (
          <LiveJob key={job.id} job={job} now={now} />
        ))}
        {queued.length > 0 && (
          <section>
            <h3>Up next</h3>
            {queued.map((job) => (
              <JobLine key={job.id} job={job} now={now} />
            ))}
          </section>
        )}
        {recent.length > 0 && (
          <section>
            <h3>Recently finished</h3>
            {recent.map((job) => (
              <JobLine key={job.id} job={job} now={now} />
            ))}
          </section>
        )}
      </div>
    </main>
  );
}
