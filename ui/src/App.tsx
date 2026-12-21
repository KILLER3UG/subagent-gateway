import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, ApiError, clearToken, setToken } from "./api";
import type { GatewayEvent, Job, JobDetail, JobEvent, JobStatus, Provider, ReviewSummary } from "./types";
import JobCard from "./components/JobCard";
import JobChat from "./components/JobChat";
import ReviewView from "./components/ReviewView";
import Settings, { SECTIONS, SettingsNav } from "./components/Settings";
import type { SettingsSection } from "./components/Settings";
import Sidebar from "./components/Sidebar";
import type { Filter } from "./components/Sidebar";
import TopBar from "./components/TopBar";

export type View = "jobs" | "reviews" | "settings";

function viewFromHash(): View {
  const hash = window.location.hash;
  if (hash.startsWith("#settings")) return "settings";
  return hash === "#reviews" ? "reviews" : "jobs";
}

function sectionFromHash(): SettingsSection {
  const part = window.location.hash.split("/")[1];
  return SECTIONS.some((s) => s.id === part) ? (part as SettingsSection) : "providers";
}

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
  const [view, setView] = useState<View>(viewFromHash);
  const [section, setSection] = useState<SettingsSection>(sectionFromHash);
  const [toast, setToast] = useState<string | null>(null);
  const toastTimer = useRef<number | undefined>(undefined);
  const showToast = useCallback((message: string) => {
    setToast(message);
    window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(null), 2600);
  }, []);
  const [reviews, setReviews] = useState<ReviewSummary[]>([]);
  // Bumped on every job or review event, so an open report reloads.
  const [reviewVersion, setReviewVersion] = useState(0);
  const [authRequired, setAuthRequired] = useState(false);
  const [tokenInput, setTokenInput] = useState("");
  const [tokenError, setTokenError] = useState<string | null>(null);
  const [authVersion, setAuthVersion] = useState(0);
  const selectedRef = useRef<string | null>(null);
  selectedRef.current = selected;

  useEffect(() => {
    const hash = view === "reviews" ? "#reviews" : view === "settings" ? `#settings/${section}` : "";
    if (window.location.hash !== hash) {
      history.replaceState(null, "", `${window.location.pathname}${window.location.search}${hash}`);
    }
  }, [view, section]);

  // Links such as the tray's "Settings…" change the hash of an open tab.
  useEffect(() => {
    const onHash = () => {
      setView(viewFromHash());
      setSection(sectionFromHash());
    };
    window.addEventListener("hashchange", onHash);
    return () => window.removeEventListener("hashchange", onHash);
  }, []);

  const [version, setVersion] = useState("");
  useEffect(() => {
    if (authRequired) return;
    api
      .settings()
      .then((s) => setVersion(s.version))
      .catch(() => {});
  }, [authRequired, authVersion]);

  const refreshProviders = useCallback(async () => {
    try {
      setProviders(await api.providers());
    } catch {
      // The next refresh retries.
    }
  }, []);

  const openSettings = (next: SettingsSection = "providers") => {
    setSection(next);
    setView("settings");
    setSelected(null);
    setDetail(null);
  };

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
      setAuthRequired(false);
      setTokenError(null);
      setProviders(providerRows);
      setJobs((previous) => rows.reduce((map, job) => merge(map, job, []), previous));
      void refreshReviews();
    } catch (error) {
      setConnected(false);
      if (error instanceof ApiError && error.status === 401) {
        setAuthRequired(true);
      }
    }
  }, [refreshReviews]);

  useEffect(() => {
    void refresh();
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [refresh, authVersion]);

  useEffect(() => {
    if (authRequired) return;
    const source = new EventSource(api.eventUrl());
    source.onopen = () => {
      setConnected(true);
      void refresh();
    };
    source.onerror = () => setConnected(false);
    source.onmessage = (message) => {
      let event: GatewayEvent;
      try {
        event = JSON.parse(message.data) as GatewayEvent;
      } catch {
        return;
      }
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
      // Sync on lifecycle events, or whenever the currently open transcript receives activity.
      if (
        event.type === "job" ||
        event.type === "turn" ||
        event.job_id === selectedRef.current
      ) {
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
  }, [authRequired, authVersion, refresh, refreshOne, refreshReviews]);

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
      {view === "settings" ? (
        <SettingsNav section={section} onSection={setSection} onBack={() => setView("jobs")} version={version} />
      ) : (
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
        onSettings={() => openSettings()}
      />
      )}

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
          settingsLabel={SECTIONS.find((s) => s.id === section)?.label ?? ""}
          onSettings={() => openSettings()}
        />

        {authRequired ? (
          <main className="content">
            <form
              className="auth-gate"
              onSubmit={async (event) => {
                event.preventDefault();
                setToken(tokenInput);
                setTokenError(null);
                try {
                  await api.providers();
                  setAuthRequired(false);
                  setTokenInput("");
                  setAuthVersion((v) => v + 1);
                } catch (err) {
                  clearToken();
                  setTokenError(err instanceof Error ? err.message : "Invalid gateway token");
                }
              }}
            >
              <h2>Gateway token required</h2>
              <p>This gateway has <code>GATEWAY_TOKEN</code> enabled. Enter it to connect the dashboard.</p>
              <div className="auth-row">
                <input
                  type="password"
                  autoComplete="off"
                  placeholder="Enter GATEWAY_TOKEN"
                  value={tokenInput}
                  onChange={(e) => setTokenInput(e.target.value)}
                />
                <button type="submit" className="rv-btn rv-btn-accept" disabled={!tokenInput.trim()}>
                  Unlock
                </button>
              </div>
              {tokenError && <p className="rv-dock-error">{tokenError}</p>}
            </form>
          </main>
        ) : selected && detail && detail.id === selected ? (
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
        ) : view === "settings" ? (
          <Settings section={section} providers={providers} onProvidersChanged={refreshProviders} onToast={showToast} />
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
                      {all.length === 0 && providers.length === 0 ? (
                        <>
                          <h2>Add a provider to get started</h2>
                          <p>Subagents run on the models you connect: an API, a local server, or a CLI like Claude Code.</p>
                          <button className="st-btn st-btn-primary" onClick={() => openSettings("providers")}>
                            Add provider
                          </button>
                        </>
                      ) : (
                        <>
                          <h2>{all.length === 0 ? "No subagents yet" : "No matching jobs"}</h2>
                          <p>
                            {all.length === 0
                              ? "Start one from a harness or the CLI:"
                              : "Try a different filter."}
                          </p>
                          {all.length === 0 && (
                            <>
                              <code>subagent run --workspace ./my-repo "..."</code>
                              <button className="st-link" onClick={() => openSettings("connect")}>
                                Connect an agent
                              </button>
                            </>
                          )}
                        </>
                      )}
                    </div>
                  )}
                </div>
              </div>
            </main>

            <footer className="status-strip">
              <span className="mono">{window.location.host}</span>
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
      {toast && (
        <div className="st-toast" role="status" aria-live="polite">
          {toast}
        </div>
      )}
    </div>
  );
}
