interface Props {
  filterLabel: string;
  running: number;
  total: number;
  connected: boolean;
  sidebarOpen: boolean;
  onToggleSidebar: () => void;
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
  sidebarOpen,
  onToggleSidebar,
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
        <span className="topbar-title">Subagents</span>
        <span className="filter-pill">
          <span className="pill-dot" />
          {filterLabel}
        </span>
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
      </div>
    </header>
  );
}
