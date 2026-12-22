import { useEffect, useRef } from "react";
import type { ReactNode } from "react";
import type { JobView } from "../App";
import {
  errorSummary,
  groupOf,
  isWaiting,
  liveStep,
  matchesFilter,
  matchesQuery,
  projectName,
  routeHash,
  spanText,
  STATE_LABEL,
  stateOf,
  taskTitle,
  traceOf,
} from "../board";
import type { Group, JobFilter } from "../board";
import { ago, formatDuration } from "../format";
import type { ReviewSummary } from "../types";
import { CloseIcon, SearchIcon } from "./icons";
import StateIcon from "./StateIcon";

interface Props {
  jobs: JobView[];
  summaries: ReviewSummary[];
  now: number;
  filter: JobFilter;
  onFilter: (filter: JobFilter) => void;
  query: string;
  onQuery: (query: string) => void;
  providerFilter: string | null;
  onClearProvider: () => void;
  /** Shown instead of the list when no job has ever run. */
  empty: ReactNode;
}

const FILTERS: Array<{ value: JobFilter; label: string }> = [
  { value: "all", label: "All" },
  { value: "working", label: "Working" },
  { value: "review", label: "Needs review" },
  { value: "finished", label: "Finished" },
  { value: "failed", label: "Failed" },
  { value: "cancelled", label: "Cancelled" },
];

// Working comes first: it is short (the gateway caps it) and it is what moves.
const GROUPS: Array<{ id: Group; label: string }> = [
  { id: "working", label: "Working" },
  { id: "review", label: "Needs review" },
  { id: "finished", label: "Finished" },
];

function Byline({ job }: { job: JobView }) {
  return (
    <span className="job-by">
      {job.label ?? job.source ?? "api"} in <b title={job.workspace}>{projectName(job.workspace)}</b> on{" "}
      <span title={job.provider}>{job.model}</span>
      {job.skills && job.skills.length > 0 && (
        <span title={job.skills.map((skill) => skill.name).join(", ")}>
          {" "}
          with {job.skills.length} skill{job.skills.length === 1 ? "" : "s"}
        </span>
      )}
    </span>
  );
}

/** The run so far as a timeline: blocks are tool calls, gaps are thinking. */
function Trace({ job, now }: { job: JobView; now: number }) {
  const step = liveStep(job);
  const spans = traceOf(job, now);
  return (
    <span className="trace">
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
        <span className="trace-verb">{step.verb}</span>
        {step.target && <code>{step.target}</code>}
        <span className="trace-since">for {spanText(now - new Date(step.since).getTime()) || "0s"}</span>
        {spans.length > 0 && (
          <span className="trace-count">
            {spans.length} tool call{spans.length === 1 ? "" : "s"}
          </span>
        )}
      </span>
    </span>
  );
}

function Evidence({ summary }: { summary: ReviewSummary }) {
  const flags = summary.concerns.length;
  return (
    <>
      {flags > 0 && (
        <span className="bad">
          {flags} red flag{flags === 1 ? "" : "s"}
        </span>
      )}
      {summary.failing_commands > 0 && (
        <span className="bad">
          {summary.failing_commands} of {summary.commands} commands failed
        </span>
      )}
      <span>
        {summary.files} file{summary.files === 1 ? "" : "s"} changed
      </span>
    </>
  );
}

function JobRow({ job, group, summary, now }: { job: JobView; group: Group; summary?: ReviewSummary; now: number }) {
  const state = stateOf(job);
  const href = routeHash(group === "review" ? { view: "reviews", id: job.id } : { view: "job", id: job.id });
  return (
    <li>
      <a className={`job job-${group}`} href={href}>
        <StateIcon state={state} />
        <span className="job-main">
          <span className="job-title">{taskTitle(job.task)}</span>
          <Byline job={job} />
          {job.status === "failed" && job.error && <span className="job-error">{errorSummary(job.error)}</span>}
        </span>
        <span className="job-side">
          {state === "working" ? (
            <span className="job-clock">{formatDuration(job, now)}</span>
          ) : state === "queued" ? (
            <>
              <span className="job-facts">{liveStep(job).verb}</span>
              {/* When a follow-up began to wait is not recorded, so say nothing. */}
              {job.status === "queued" && <span className="job-when">for {formatDuration(job, now)}</span>}
            </>
          ) : (
            <>
              <span className="job-facts">
                {group === "review" ? (
                  summary && <Evidence summary={summary} />
                ) : (
                  <span className={`state-${state}`}>{STATE_LABEL[state]}</span>
                )}
              </span>
              <span className="job-when">{ago(job.finished_at ?? job.created_at, now)}</span>
            </>
          )}
        </span>
        {state === "working" && <Trace job={job} now={now} />}
      </a>
    </li>
  );
}

export default function Board({
  jobs,
  summaries,
  now,
  filter,
  onFilter,
  query,
  onQuery,
  providerFilter,
  onClearProvider,
  empty,
}: Props) {
  const search = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const typing = event.target instanceof HTMLElement && event.target.closest("input, textarea, select");
      if (event.key === "/" && !typing && !event.ctrlKey && !event.metaKey && !event.altKey) {
        event.preventDefault();
        search.current?.focus();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  if (jobs.length === 0) return <main className="content">{empty}</main>;

  const bySummary = new Map(summaries.map((summary) => [summary.job.id, summary]));
  const inScope = jobs.filter(
    (job) => (!providerFilter || job.provider === providerFilter) && matchesQuery(job, query),
  );
  const visible = inScope.filter((job) => matchesFilter(job, filter));
  const narrowed = filter !== "all" || query.trim() !== "" || providerFilter !== null;

  return (
    <main className="content">
      <div className="board">
        <div className="board-tools">
          <label className="search">
            <SearchIcon />
            <input
              ref={search}
              type="search"
              value={query}
              placeholder="Search tasks, projects and models"
              aria-label="Search jobs"
              onChange={(event) => onQuery(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Escape") {
                  onQuery("");
                  event.currentTarget.blur();
                }
              }}
            />
            <kbd>/</kbd>
          </label>
          <div className="filters" role="group" aria-label="Filter jobs">
            {FILTERS.map(({ value, label }) => {
              const count = inScope.filter((job) => matchesFilter(job, value)).length;
              if (count === 0 && value !== "all" && value !== filter) return null;
              return (
                <button key={value} aria-pressed={filter === value} onClick={() => onFilter(value)}>
                  {label} <span>{count}</span>
                </button>
              );
            })}
            {providerFilter && (
              <button className="filter-scope" onClick={onClearProvider} title="Show jobs from every provider">
                {providerFilter} <CloseIcon />
              </button>
            )}
          </div>
        </div>

        {GROUPS.map(({ id, label }) => {
          const rows = visible.filter((job) => groupOf(job) === id);
          // Jobs waiting for a slot go below the ones that are running.
          rows.sort((a, b) => Number(isWaiting(a)) - Number(isWaiting(b)));
          if (rows.length === 0) return null;
          return (
            <section key={id} className="group" aria-labelledby={`group-${id}`}>
              <h2 id={`group-${id}`}>
                {label} <span>{rows.length}</span>
              </h2>
              <ul>
                {rows.map((job) => (
                  <JobRow key={job.id} job={job} group={id} summary={bySummary.get(job.id)} now={now} />
                ))}
              </ul>
            </section>
          );
        })}

        {visible.length === 0 && narrowed && (
          <div className="empty">
            <h2>No jobs match</h2>
            <p>Nothing fits this search and these filters together.</p>
            <button
              className="st-btn"
              onClick={() => {
                onQuery("");
                onFilter("all");
                onClearProvider();
              }}
            >
              Show all jobs
            </button>
          </div>
        )}
      </div>
    </main>
  );
}
