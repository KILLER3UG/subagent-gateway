import { useEffect, useRef } from "react";
import type { JobView } from "../App";
import { groupOf, isWaiting, matchesFilter, matchesQuery, projectName, routeHash, stateOf, taskTitle } from "../board";
import type { Group, JobFilter } from "../board";
import { ago, formatDuration } from "../format";
import { SearchIcon } from "./icons";
import StateIcon from "./StateIcon";

interface Props {
  jobs: JobView[];
  /** The job on screen. */
  open: string | null;
  now: number;
  query: string;
  onQuery: (query: string) => void;
  provider: string | null;
  onProvider: (name: string | null) => void;
  /** Red flags the gateway saw, by job id. */
  flags: Map<string, number>;
  /** Opens the list when it is hidden. */
  onReveal: () => void;
  filter: JobFilter;
  onFilter: (filter: JobFilter) => void;
}

const FILTERS: Array<{ value: JobFilter; label: string }> = [
  { value: "all", label: "All jobs" },
  { value: "working", label: "Working" },
  { value: "review", label: "With the main agent" },
  { value: "finished", label: "Finished" },
  { value: "failed", label: "Failed" },
  { value: "cancelled", label: "Cancelled" },
];

const GROUPS: Array<{ id: Group; label: string }> = [
  { id: "working", label: "Working" },
  { id: "review", label: "With the main agent" },
  { id: "finished", label: "Finished" },
];

export default function JobList({ jobs, open, now, query, onQuery, provider, onProvider, flags, onReveal, filter, onFilter }: Props) {
  const search = useRef<HTMLInputElement>(null);
  const reveal = useRef(onReveal);
  reveal.current = onReveal;
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const typing = event.target instanceof HTMLElement && event.target.closest("input, textarea, select");
      if (event.key === "/" && !typing && !event.ctrlKey && !event.metaKey && !event.altKey) {
        event.preventDefault();
        reveal.current();
        // A hidden field cannot take focus: wait until the list is drawn.
        requestAnimationFrame(() => requestAnimationFrame(() => search.current?.focus()));
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const visible = jobs.filter(
    (job) => (!provider || job.provider === provider) && matchesQuery(job, query) && matchesFilter(job, filter),
  );
  const providers = [...new Set(jobs.map((job) => job.provider))].sort();

  return (
    <aside className="sidebar joblist" id="sidebar" aria-label="Jobs">
      <div className="joblist-tools">
        <label className="search">
          <SearchIcon />
          <input
            ref={search}
            type="search"
            value={query}
            placeholder="Search jobs"
            aria-label="Search jobs"
            onChange={(event) => onQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key !== "Escape") return;
              event.preventDefault();
              onQuery("");
              event.currentTarget.blur();
            }}
          />
          <kbd>/</kbd>
        </label>
        <div className="joblist-scope">
          <select className="scope" aria-label="Show" value={filter} onChange={(event) => onFilter(event.target.value as JobFilter)}>
            {FILTERS.map(({ value, label }) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </select>
          <select className="scope" aria-label="Provider" value={provider ?? ""} onChange={(event) => onProvider(event.target.value || null)}>
            <option value="">All providers</option>
            {providers.map((name) => (
              <option key={name}>{name}</option>
            ))}
          </select>
        </div>
      </div>

      <div className="joblist-scroll">
        {GROUPS.map(({ id, label }) => {
          const rows = visible.filter((job) => groupOf(job) === id);
          // Jobs waiting for a slot go below the ones that are running.
          rows.sort((a, b) => Number(isWaiting(a)) - Number(isWaiting(b)));
          if (rows.length === 0) return null;
          return (
            <section key={id} aria-labelledby={`group-${id}`}>
              <h2 id={`group-${id}`}>
                {label} <span>{rows.length}</span>
              </h2>
              {rows.map((job) => (
                <a
                  key={job.id}
                  className={`talk ${open === job.id ? "active" : ""}`}
                  href={routeHash({ view: "job", id: job.id })}
                  aria-current={open === job.id ? "page" : undefined}
                >
                  <StateIcon state={stateOf(job)} />
                  <span className="talk-body">
                    <span className="talk-title">{taskTitle(job.task)}</span>
                    <span className="talk-by">
                      <span>
                        {job.label ?? job.source ?? "api"} in {projectName(job.workspace)}
                      </span>
                      <span>
                        {id !== "working" ? ago(job.finished_at ?? job.created_at, now) : isWaiting(job) ? "waiting" : formatDuration(job, now)}
                      </span>
                    </span>
                    {id !== "working" && !!flags.get(job.id) && (
                      <span className="talk-flags">
                        {flags.get(job.id)} red flag{flags.get(job.id) === 1 ? "" : "s"}
                      </span>
                    )}
                  </span>
                </a>
              ))}
            </section>
          );
        })}
        {jobs.length > 0 && visible.length === 0 && (
          <div className="joblist-none">
            <p>No jobs match.</p>
            <button
              className="st-btn"
              onClick={() => {
                onQuery("");
                onFilter("all");
                onProvider(null);
              }}
            >
              Show all jobs
            </button>
          </div>
        )}
      </div>
    </aside>
  );
}
