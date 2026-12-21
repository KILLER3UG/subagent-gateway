import type { View } from "../App";
import { GearIcon } from "./icons";

interface Props {
  filterLabel: string;
  running: number;
  total: number;
  connected: boolean;
  view: View;
  pendingReviews: number;
  onView: (view: View) => void;
  sidebarOpen: boolean;
  onToggleSidebar: () => void;
  settingsLabel: string;
  onSettings: () => void;
}

function PanelIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden>
      <rect x="1.5" y="2.5" width="13" height="11" rx="2" stroke="currentColor" strokeWidth="1.2" />
      <path d="M6 2.5v11" stroke="currentColor" strokeWidth="1.2" />
    </svg>
  );
}

export default function TopBar({
  filterLabel,
  running,
  total,
  connected,
  view,
  pendingReviews,
  onView,
  sidebarOpen,
  onToggleSidebar,
  settingsLabel,
  onSettings,
}: Props) {
  return (
    <header className="topbar">
      <div className="topbar-left">
        <button
          className="panel-toggle"
          onClick={onToggleSidebar}
          title={sidebarOpen ? "Collapse sidebar" : "Expand sidebar"}
        >
          <PanelIcon />
        </button>
        {view === "settings" ? (
          <div className="crumbs">
            <span>Settings</span>
            <span className="crumb-sep">/</span>
            <span className="crumb-here">{settingsLabel}</span>
          </div>
        ) : (
        <div className="view-switch" role="tablist" aria-label="View">
          <button role="tab" aria-selected={view === "jobs"} className={view === "jobs" ? "on" : ""} onClick={() => onView("jobs")}>
            Subagents
          </button>
          <button
            role="tab"
            aria-selected={view === "reviews"}
            className={view === "reviews" ? "on" : ""}
            onClick={() => onView("reviews")}
          >
            Review
            {pendingReviews > 0 && <span className="view-badge">{pendingReviews}</span>}
          </button>
        </div>
        )}
        {view === "jobs" && (
          <span className="filter-pill">
            <span className="pill-dot" />
            {filterLabel}
          </span>
        )}
      </div>
      <div className="telemetry">
        <span className="metric">
          jobs <b>{total}</b>
        </span>
        <span className="sep">|</span>
        <span className={`metric ${running > 0 ? "metric-amber" : ""}`}>
          running <b>{running}</b>
        </span>
        <span className="sep">|</span>
        <span className="metric">
          <span className={`live-dot ${connected ? "on" : "off"}`} />
          {connected ? "live" : "offline"}
        </span>
        {view !== "settings" && (
          <button className="panel-toggle" onClick={onSettings} title="Settings" aria-label="Settings">
            <GearIcon />
          </button>
        )}
      </div>
    </header>
  );
}
