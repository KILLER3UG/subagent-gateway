import type { View } from "../App";
import type { JobStatus, Provider } from "../types";

export type Filter = "all" | JobStatus;

interface Props {
  filter: Filter;
  counts: Record<string, number>;
  providerCounts: Record<string, number>;
  total: number;
  providers: Provider[];
  providerFilter: string | null;
  onFilter: (filter: Filter) => void;
  onProvider: (name: string | null) => void;
  onRefresh: () => void;
  view: View;
  pendingReviews: number;
  onReviews: () => void;
}

const STATUS_ROWS: Array<{ value: Filter; label: string; dot: string }> = [
  { value: "all", label: "All jobs", dot: "dot-neutral" },
  { value: "running", label: "Running", dot: "dot-amber" },
  { value: "queued", label: "Queued", dot: "dot-gray" },
  { value: "done", label: "Done", dot: "dot-green" },
  { value: "failed", label: "Failed", dot: "dot-red" },
  { value: "cancelled", label: "Cancelled", dot: "dot-gray" },
];

export default function Sidebar({
  filter,
  counts,
  providerCounts,
  total,
  providers,
  providerFilter,
  onFilter,
  onProvider,
  onRefresh,
  view,
  pendingReviews,
  onReviews,
}: Props) {
  return (
    <aside className="sidebar">
      <div className="brand-row">
        <div className="brand-mark">◈</div>
        <span className="brand-name">Subagent Gateway</span>
        <button className="icon-btn" onClick={onRefresh} title="Refresh">
          ⟳
        </button>
      </div>

      <nav className="nav">
        <button
          className={`nav-row nav-review ${view === "reviews" ? "active" : ""} ${pendingReviews ? "has-pending" : ""}`}
          onClick={onReviews}
        >
          <span className="nav-glyph" aria-hidden>
            ✓
          </span>
          <span className="nav-label">Needs review</span>
          <span className="nav-count">{pendingReviews}</span>
        </button>
      </nav>
      <div className="divider" />

      <nav className="nav">
        {STATUS_ROWS.map((row) => {
          const count = row.value === "all" ? total : (counts[row.value] ?? 0);
          return (
            <button
              key={row.value}
              className={`nav-row ${view === "jobs" && filter === row.value ? "active" : ""}`}
              onClick={() => onFilter(row.value)}
            >
              <span className={`nav-dot ${row.dot}`} />
              <span className="nav-label">{row.label}</span>
              <span className="nav-count">{count}</span>
            </button>
          );
        })}
      </nav>

      {providers.length > 0 && (
        <>
          <div className="divider" />
          <div className="group-label">Providers</div>
          <nav className="nav">
            {providers.map((provider) => (
              <button
                key={provider.name}
                className={`nav-row ${providerFilter === provider.name ? "active" : ""}`}
                onClick={() => onProvider(providerFilter === provider.name ? null : provider.name)}
                title={`${provider.base_url} · ${provider.models.length} models · ${providerCounts[provider.name] ?? 0} jobs`}
              >
                <span className="nav-dot dot-blue" />
                <span className="nav-label">{provider.name}</span>
                <span className="nav-count">{providerCounts[provider.name] ?? 0}</span>
              </button>
            ))}
          </nav>
        </>
      )}

      <div className="sidebar-foot">
        <div className="avatar">◈</div>
        <div className="foot-text">
          <span className="foot-name">local</span>
          <span className="foot-sub">v0.1.0</span>
        </div>
      </div>
    </aside>
  );
}
