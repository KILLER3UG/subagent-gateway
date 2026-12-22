import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, ApiError, clearToken, setToken } from "./api";
import { groupOf, parseRoute, routeHash, taskTitle } from "./board";
import type { JobFilter, Route } from "./board";
import type { GatewayEvent, Job, JobDetail, JobEvent, JobStatus, Provider, ReviewSummary } from "./types";
import JobChat from "./components/JobChat";
import JobList from "./components/JobList";
import Overview from "./components/Overview";
import Rail from "./components/Rail";
import ReviewView from "./components/ReviewView";
import Settings, { SECTIONS, SettingsNav } from "./components/Settings";
import type { SettingsSection } from "./components/Settings";
import TopBar from "./components/TopBar";
import type { Connection } from "./components/TopBar";
import { providerHealth } from "./providerKit";

/** Matches the stylesheet: below this the sidebar opens over the page. */
const NARROW = "(max-width: 900px)";

function go(route: Route) {
  window.location.hash = routeHash(route);
}

export interface JobView extends Job {
  events: JobEvent[];
  /** Only for jobs loaded one by one: the list leaves the transcript out. */
  messages?: JobDetail["messages"];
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
  const [loaded, setLoaded] = useState(false);
  const [connection, setConnection] = useState<Connection>("connecting");
  const [route, setRoute] = useState<Route>(() => parseRoute(window.location.hash));
  const [filter, setFilter] = useState<JobFilter>("all");
  const [query, setQuery] = useState("");
  const [providerFilter, setProviderFilter] = useState<string | null>(null);
  const [detail, setDetail] = useState<JobDetail | null>(null);
  const [detailError, setDetailError] = useState<string | null>(null);
  const [now, setNow] = useState(Date.now());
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
  const selected = route.view === "job" ? route.id : null;
  const selectedRef = useRef<string | null>(null);
  const stream = useRef<EventSource | null>(null);
  selectedRef.current = selected;
  const section: SettingsSection =
    (route.view === "settings" && SECTIONS.find((item) => item.id === route.section)?.id) || "providers";

  const [sidebarOpen, setSidebarOpen] = useState<boolean>(
    () => localStorage.getItem("subagent_sidebar") !== "closed",
  );
  // On a narrow window the sidebar covers the page, so it always starts closed.
  const [overlayOpen, setOverlayOpen] = useState(false);
  const [narrow, setNarrow] = useState(() => window.matchMedia(NARROW).matches);

  // Every move goes through the hash: links, Back, reload and the tray's "Settings…".
  useEffect(() => {
    const onHash = () => {
      setRoute(parseRoute(window.location.hash));
      setOverlayOpen(false);
    };
    window.addEventListener("hashchange", onHash);
    return () => window.removeEventListener("hashchange", onHash);
  }, []);

  useEffect(() => {
    const media = window.matchMedia(NARROW);
    const onChange = () => setNarrow(media.matches);
    media.addEventListener("change", onChange);
    return () => media.removeEventListener("change", onChange);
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

  // An open narrow sidebar behaves like a dialog: focus moves in, the page
  // behind is inert, and Escape or any choice in it closes it.
  const covering = narrow && overlayOpen;
  useEffect(() => {
    if (!covering) return;
    document.querySelector<HTMLElement>("#sidebar a, #sidebar button")?.focus();
    const close = (event: Event) => {
      const chosen = event.target instanceof Element && event.target.closest("#sidebar a, #sidebar button");
      if (event instanceof KeyboardEvent ? event.key === "Escape" : chosen) setOverlayOpen(false);
    };
    window.addEventListener("keydown", close);
    window.addEventListener("click", close);
    return () => {
      window.removeEventListener("keydown", close);
      window.removeEventListener("click", close);
      // The page is inert until React has drawn the closed state.
      requestAnimationFrame(() => document.querySelector<HTMLElement>("[aria-controls=sidebar]")?.focus());
    };
  }, [covering]);

  const refreshReviews = useCallback(async () => {
    try {
      setReviews(await api.reviews());
      setReviewVersion((value) => value + 1);
    } catch {
      // The next event retries.
    }
  }, []);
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
      setLoaded(true);
      // One failed request must not leave the warning up while events still flow.
      if (stream.current?.readyState === EventSource.OPEN) setConnection("live");
      void refreshReviews();
      // The list has no events: without this a reload would blank the live rows.
      for (const job of rows) if (job.status === "running") void refreshOne(job.id);
    } catch (error) {
      setConnection("lost");
      if (error instanceof ApiError && error.status === 401) {
        setAuthRequired(true);
      }
    }
  }, [refreshReviews, refreshOne]);

  useEffect(() => {
    void refresh();
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [refresh, authVersion]);

  useEffect(() => {
    if (authRequired) return;
    const source = new EventSource(api.eventUrl());
    stream.current = source;
    source.onopen = () => {
      setConnection("live");
      void refresh();
    };
    source.onerror = () => setConnection("lost");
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
        // A refresh may already have fetched this event.
        const known = existing.events.some((item) => item.seq === event.seq);
        const events = known
          ? existing.events
          : [...existing.events, { seq: event.seq, type: event.type, payload: event.payload, at: event.at }];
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
    setDetail(null);
    setDetailError(null);
  }, [selected]);

  // Loads again on reconnect, so a job opened while the gateway was down appears.
  useEffect(() => {
    if (!selected || authRequired) return;
    let active = true;
    api
      .job(selected)
      .then((full) => {
        if (!active) return;
        setDetail(full);
        setDetailError(null);
      })
      .catch((error: unknown) => {
        if (!active) return;
        // fetch throws a TypeError when nothing answers.
        const offline = error instanceof TypeError;
        setDetailError(
          offline
            ? "The gateway is not answering. The job opens here once it is back."
            : error instanceof Error
              ? error.message
              : String(error),
        );
      });
    return () => {
      active = false;
    };
  }, [selected, authRequired, authVersion, connection]);

  const all = useMemo(
    () => [...jobs.values()].sort((a, b) => b.created_at.localeCompare(a.created_at)),
    [jobs],
  );
  const active = all.filter((job) => groupOf(job) === "working");
  const flags = useMemo(() => new Map(reviews.map((item) => [item.job.id, item.concerns.length])), [reviews]);
  const unwell = providers.find((provider) => providerHealth(provider).tone !== "ok");
  const warning = unwell ? `${unwell.name}: ${providerHealth(unwell).label}` : null;

  const navOpen = narrow ? overlayOpen : sidebarOpen;
  const title =
    route.view === "settings"
      ? "Settings"
      : route.view === "reviews"
        ? "Results"
        : route.view === "job"
          ? detail && taskTitle(detail.task)
          : "Overview";

  const emptyBoard = !loaded ? null : providers.length === 0 ? (
    <div className="empty">
      <h2>Connect a model to get started</h2>
      <p>Subagents run on the providers you add: an API, a server on this computer, or a CLI like Claude Code.</p>
      <a className="st-btn st-btn-primary" href={routeHash({ view: "settings", section: "providers" })}>
        Add a provider
      </a>
    </div>
  ) : (
    <div className="empty">
      <h2>No subagents yet</h2>
      <p>Your provider is ready. Hand over a first task from any terminal:</p>
      <code>subagent run --workspace ./my-repo "find why the tests fail"</code>
      <a className="st-btn" href={routeHash({ view: "settings", section: "connect" })}>
        Connect an agent instead
      </a>
    </div>
  );

  return (
    <div className={`app ${navOpen ? "" : "sidebar-closed"}`}>
      <Rail view={route.view} warning={warning} />
      {route.view === "settings" ? (
        <SettingsNav section={section} onSection={(next) => go({ view: "settings", section: next })} version={version} />
      ) : (
        // Results has a list of its own.
        route.view !== "reviews" && (
          <JobList
            jobs={all}
            open={selected}
            now={now}
            query={query}
            onQuery={setQuery}
            provider={providerFilter}
            onProvider={setProviderFilter}
            flags={flags}
            onReveal={() => {
              if (window.matchMedia(NARROW).matches) setOverlayOpen(true);
              else setSidebarOpen(true);
            }}
            filter={filter}
            onFilter={setFilter}
          />
        )
      )}
      {covering && <div className="nav-backdrop" onClick={() => setOverlayOpen(false)} />}

      <div className="main" inert={covering}>
        <TopBar
          title={title}
          connection={connection}
          sidebarOpen={navOpen}
          onToggleSidebar={route.view === "reviews" ? undefined : () => {
            // Ask now: right after a resize the state can still hold the old width.
            const isNarrow = window.matchMedia(NARROW).matches;
            setNarrow(isNarrow);
            if (isNarrow) setOverlayOpen(!covering);
            else setSidebarOpen(!sidebarOpen);
          }}
          onRefresh={() => void refresh()}
        />
        {connection === "lost" && !authRequired && (
          <p className="offline" role="alert">
            Lost the connection to the gateway at {window.location.host}. Trying again; what you see may be out of date.
          </p>
        )}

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
              <h2>Unlock the dashboard</h2>
              <p>This gateway asks for a token. Use the value of <code>GATEWAY_TOKEN</code> it was started with.</p>
              <div className="auth-row">
                <input
                  type="password"
                  autoComplete="off"
                  aria-label="Gateway token"
                  value={tokenInput}
                  onChange={(e) => setTokenInput(e.target.value)}
                />
                <button type="submit" className="st-btn st-btn-primary" disabled={!tokenInput.trim()}>
                  Unlock
                </button>
              </div>
              {tokenError && <p className="form-error" role="alert">{tokenError}</p>}
            </form>
          </main>
        ) : route.view === "job" ? (
          detail && detail.id === route.id ? (
            <JobChat
              key={detail.id}
              detail={detail}
              now={now}
              onCancel={async (id) => {
                try {
                  await api.cancel(id);
                } catch (error) {
                  showToast(`Could not stop it: ${error instanceof Error ? error.message : String(error)}`);
                }
                void refreshOne(id);
              }}
              onContinue={async (id, message) => {
                await api.continueJob(id, message);
                void refreshOne(id);
              }}
            />
          ) : (
            <main className="content">
              {detailError && (
                <div className="empty">
                  <h2>Could not open this job</h2>
                  <p>{detailError}</p>
                  <a className="st-btn" href={routeHash({ view: "jobs" })}>
                    Back to subagents
                  </a>
                </div>
              )}
            </main>
          )
        ) : route.view === "settings" ? (
          <Settings section={section} providers={providers} onProvidersChanged={refreshProviders} onToast={showToast} />
        ) : route.view === "reviews" ? (
          <ReviewView
            selected={route.id}
            onSelect={(id) => go({ view: "reviews", id })}
            summaries={reviews}
            active={active}
            now={now}
            version={reviewVersion}
            onDecided={() => void refreshReviews()}
          />
        ) : all.length === 0 ? (
          <main className="content">{emptyBoard}</main>
        ) : (
          <Overview jobs={all} now={now} />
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
