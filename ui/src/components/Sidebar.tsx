import type { Route } from "../board";
import { routeHash } from "../board";
import { providerHealth } from "../providerKit";
import type { Provider } from "../types";
import { GearIcon, ListIcon, PlusIcon, ReviewIcon } from "./icons";

interface Props {
  view: Route["view"];
  working: number;
  pendingReviews: number;
  providers: Provider[];
  providerCounts: Record<string, number>;
  providerFilter: string | null;
  onProvider: (name: string | null) => void;
  /** False until the first load, so an empty list is not mistaken for no providers. */
  loaded: boolean;
}

export default function Sidebar({
  view,
  working,
  pendingReviews,
  providers,
  providerCounts,
  providerFilter,
  onProvider,
  loaded,
}: Props) {
  const onBoard = view === "jobs" || view === "job";
  return (
    <aside className="sidebar" id="sidebar">
      <a className="brand" href={routeHash({ view: "jobs" })}>
        <span className="brand-mark" aria-hidden>
          ◈
        </span>
        Subagent Gateway
      </a>

      <nav className="nav" aria-label="Main">
        <a className={`nav-row ${onBoard ? "active" : ""}`} href={routeHash({ view: "jobs" })} aria-current={onBoard ? "page" : undefined}>
          <span className="nav-icon">
            <ListIcon />
          </span>
          <span className="nav-label">Subagents</span>
          {working > 0 && <span className="nav-count state-working">{working} working</span>}
        </a>
        <a
          className={`nav-row ${view === "reviews" ? "active" : ""}`}
          href={routeHash({ view: "reviews", id: null })}
          aria-current={view === "reviews" ? "page" : undefined}
        >
          <span className="nav-icon">
            <ReviewIcon />
          </span>
          <span className="nav-label">Review</span>
          {pendingReviews > 0 && (
            <span className="nav-badge" aria-label={`${pendingReviews} waiting for review`}>
              {pendingReviews}
            </span>
          )}
        </a>
      </nav>

      {loaded && (
        <>
          <div className="group-label">Providers</div>
          <nav className="nav nav-providers" aria-label="Filter by provider">
            {providers.map((provider) => {
              const health = providerHealth(provider);
              const count = providerCounts[provider.name] ?? 0;
              return (
                <button
                  key={provider.name}
                  className={`nav-row ${providerFilter === provider.name ? "active" : ""}`}
                  aria-pressed={providerFilter === provider.name}
                  onClick={() => onProvider(providerFilter === provider.name ? null : provider.name)}
                  title={`${health.label}. ${provider.models.length} models, ${count} jobs`}
                >
                  <span className={`st-dot ${health.tone}`} />
                  <span className="nav-label">{provider.name}</span>
                  <span className={`nav-count ${health.tone === "ok" ? "" : "state-review"}`}>
                    {health.tone === "ok" ? count : health.label}
                  </span>
                </button>
              );
            })}
            {providers.length === 0 && (
              <a className="nav-row" href={routeHash({ view: "settings", section: "providers" })}>
                <span className="nav-icon">
                  <PlusIcon />
                </span>
                <span className="nav-label">Add a provider</span>
              </a>
            )}
          </nav>
        </>
      )}

      <div className="sidebar-foot">
        <a className="nav-row" href={routeHash({ view: "settings", section: "providers" })}>
          <span className="nav-icon">
            <GearIcon />
          </span>
          <span className="nav-label">Settings</span>
        </a>
      </div>
    </aside>
  );
}
