import { useCallback, useEffect, useMemo, useState } from "react";
import { api } from "./api";
import type { GatewayEvent, Job, JobDetail, JobEvent, JobStatus, Provider, ReviewSummary } from "./types";
import JobCard from "./components/JobCard";
import JobChat from "./components/JobChat";
import ReviewView from "./components/ReviewView";
import Sidebar from "./components/Sidebar";
import type { Filter } from "./components/Sidebar";
import TopBar from "./components/TopBar";

export type View = "jobs" | "reviews";

export interface JobView extends Job {
  events: JobEvent[];
}

function merge(previous: Map<string, JobView>, job: Job, events: JobEvent[]): Map<string, JobView> {
  const next = new Map(previous);
  const existing = next.get(job.id);
  next.set(job.id, {
    ...existing,
    ...job,
    events: events.length ? events : (existing?.events ?? []),
  });
  return next;
}

export default function App() {
  const [jobs, setJobs] = useState<Map<string, JobView>>(new Map());
  const [providers, setProviders] = useState<Provider[]>([]);
  const [connected, setConnected] = useState(false);
  const [filter, setFilter] = useState<Filter>("all");
  const [providerFilter, setProviderFilter] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [detail, setDetail] = useState<JobDetail | null>(null);
  const [now, setNow] = useState(Date.now());
  const [view, setView] = useState<View>(() =>
    window.location.hash === "#reviews" ? "reviews" : "jobs",
  );
  const [reviews, setReviews] = useState<ReviewSummary[]>([]);
  // Bumped on every job or review event, so an open report reloads.
  const [reviewVersion, setReviewVersion] = useState(0);

  useEffect(() => {
    const hash = view === "reviews" ? "#reviews" : "";
    if (window.location.hash !== hash) {
      history.replaceState(null, "", `${window.location.pathname}${window.location.search}${hash}`);
    }
  }, [view]);

  const refreshReviews = useCallback(async () => {
    try {
      setReviews(await api.reviews());
      setReviewVersion((value) => value + 1);
    } catch {
      // The next event retries.
    }
  }, []);
  const [sidebarOpen, setSidebarOpen] = useState<boolean>(
    () => localStorage.getItem("subagent_sidebar") !== "closed",
  );

  useEffect(() => {
    localStorage.setItem("subagent_sidebar", sidebarOpen ? "open" : "closed");
  }, [sidebarOpen]);

  const refreshOne = useCallback(async (id: string) => {
    try {
      const full = await api.job(id);
      setJobs((previous) => merge(previous, full, full.events));
      setDetail((current) => (current?.id === id ? full : current));
    } catch {
      // Transient failure: the next event or refresh will pick it up.
    }
  }, []);

  const refresh = useCallback(async () => {
    try {
      const [rows, providerRows] = await Promise.all([api.jobs(), api.providers()]);
      setProviders(providerRows);
      setJobs((previous) => rows.reduce((map, job) => merge(map, job, []), previous));
      void refreshReviews();
    } catch {
      setConnected(false);
    }
  }, [refreshReviews]);

  useEffect(() => {
    void refresh();
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [refresh]);

  useEffect(() => {
    const source = new EventSource(api.eventUrl());
    source.onopen = () => setConnected(true);
    source.onerror = () => setConnected(false);
    source.onmessage = (message) => {
      const event: GatewayEvent = JSON.parse(message.data);
      setJobs((previous) => {
        const existing = previous.get(event.job_id);
        if (!existing) return previous;
        const next = new Map(previous);
        const events = [
          ...existing.events,
          { seq: event.seq, type: event.type, payload: event.payload, at: event.at },
        ].slice(-200);
        const updated: JobView = { ...existing, events };
        if (event.type === "job") {
          if (typeof event.payload.status === "string") {
            updated.status = event.payload.status as JobStatus;
          }
          if (typeof event.payload.error === "string") {
            updated.error = event.payload.error;
          }
        }
        if (event.type === "text" && typeof event.payload.text === "string") {
          updated.output = event.payload.text;
        }
        next.set(event.job_id, updated);
        return next;
      });
      // A job-level event (running/done/failed) - or the first turn of a run -
      // is the moment to sync with the server: it may be a job this tab has
      // never seen.
      if (event.type === "job" || event.type === "turn") {
        void refreshOne(event.job_id);
      }
      // A run ending opens a review; a verdict closes one.
      const ended =
        event.type === "job" &&
        ["done", "failed", "cancelled"].includes(String(event.payload.status ?? ""));
      if (ended || event.type === "review") {
        void refreshReviews();
      }
    };
    return () => source.close();
  }, [refreshOne, refreshReviews]);

  useEffect(() => {
    if (!selected) return;
    let active = true;
    api
      .job(selected)
      .then((full) => {
        if (active) setDetail(full);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [selected]);

  const all = useMemo(
    () => [...jobs.values()].sort((a, b) => b.created_at.localeCompare(a.created_at)),
    [jobs],
  );
  const counts = useMemo(() => {
    const counts: Record<string, number> = { queued: 0, running: 0, done: 0, failed: 0, cancelled: 0 };
    for (const job of all) counts[job.status] = (counts[job.status] ?? 0) + 1;
    return counts;
  }, [all]);
  const providerCounts = useMemo(() => {
    const map: Record<string, number> = {};
    for (const job of all) map[job.provider] = (map[job.provider] ?? 0) + 1;
    return map;
  }, [all]);
  const pendingReviews = reviews.filter(
    (item) => item.job.review === "pending" && !["running", "queued"].includes(item.job.status),
  ).length;
  const active = all.filter((job) => job.status === "running" || job.status === "queued");
  const visible = all.filter(
    (job) =>
      (filter === "all" || job.status === filter) &&
      (!providerFilter || job.provider === providerFilter),
  );

  const filterLabel = providerFilter
    ? `${providerFilter}${filter !== "all" ? ` · ${filter}` : ""}`
    : filter === "all"
      ? "All jobs"
      : filter.charAt(0).toUpperCase() + filter.slice(1);

  const closeChat = () => {
    setSelected(null);
    setDetail(null);
  };

  return (
    <div className={`app ${sidebarOpen ? "" : "sidebar-closed"}`}>
      <Sidebar
        filter={filter}
        counts={counts}
        providerCounts={providerCounts}
        total={all.length}
        providers={providers}
        providerFilter={providerFilter}
        onFilter={(value) => {
          setFilter(value);
          setView("jobs");
          closeChat();
        }}
        onProvider={(value) => {
          setProviderFilter(value);
          setView("jobs");
          closeChat();
        }}
        view={view}
        pendingReviews={pendingReviews}
        onReviews={() => {
          setView("reviews");
          closeChat();
        }}
        onRefresh={() => void refresh()}
      />

      <div className="main">
        <TopBar
          filterLabel={filterLabel}
          running={counts.running ?? 0}
          total={all.length}
          connected={connected}
          view={view}
          pendingReviews={pendingReviews}
          onView={(next) => {
            setView(next);
            closeChat();
          }}
          sidebarOpen={sidebarOpen}
          onToggleSidebar={() => setSidebarOpen((open) => !open)}
        />

        {selected && detail && detail.id === selected ? (
          <JobChat
            detail={detail}
            onBack={closeChat}
            onCancel={async (id) => {
              await api.cancel(id);
              void refreshOne(id);
            }}
            onContinue={async (id, message) => {
              await api.continueJob(id, message);
              void refreshOne(id);
            }}
          />
        ) : view === "reviews" ? (
          <ReviewView
            summaries={reviews}
            active={active}
            now={now}
            version={reviewVersion}
            onOpenTranscript={(id) => setSelected(id)}
            onDecided={() => void refreshReviews()}
          />
        ) : (
          <>
            <main className="content">
              <div className="content-track">
                <div className="grid">
                  {visible.map((job) => (
                    <JobCard key={job.id} job={job} now={now} onOpen={() => setSelected(job.id)} />
                  ))}
                  {visible.length === 0 && (
                    <div className="empty">
                      <h2>{all.length === 0 ? "No subagents yet" : "No matching jobs"}</h2>
                      <p>
                        {all.length === 0
                          ? "Start one from a harness or the CLI:"
                          : "Try a different filter."}
                      </p>
                      {all.length === 0 && (
                        <code>subagent run --workspace C:/Dev/repo "..."</code>
                      )}
                    </div>
                  )}
                </div>
              </div>
            </main>

            <footer className="status-strip">
              <span className="mono">127.0.0.1:8077</span>
              <span>·</span>
              <span>
                {providers.length} provider{providers.length === 1 ? "" : "s"}
              </span>
              <span>·</span>
              <span>v0.1.0</span>
            </footer>
          </>
        )}
      </div>
    </div>
  );
}
