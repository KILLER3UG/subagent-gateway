import type { ReactNode } from "react";
import { RefreshIcon, SidebarIcon } from "./icons";

export type Connection = "connecting" | "live" | "lost";

interface Props {
  title: ReactNode;
  connection: Connection;
  sidebarOpen: boolean;
  /** Left out where the page has no sidebar. */
  onToggleSidebar?: () => void;
  onRefresh: () => void;
}

const CONNECTION_TEXT: Record<Connection, string> = {
  connecting: "Connecting",
  live: "Live",
  lost: "Reconnecting",
};

export default function TopBar({ title, connection, sidebarOpen, onToggleSidebar, onRefresh }: Props) {
  const toggle = sidebarOpen ? "Hide sidebar" : "Show sidebar";
  return (
    <header className="topbar">
      {onToggleSidebar && (
        <button
          className="icon-btn"
          onClick={onToggleSidebar}
          title={toggle}
          aria-label={toggle}
          aria-expanded={sidebarOpen}
          aria-controls="sidebar"
        >
          <SidebarIcon />
        </button>
      )}
      <h1 className="topbar-title">{title}</h1>
      <span className={`connection connection-${connection}`} role="status">
        {CONNECTION_TEXT[connection]}
      </span>
      <button className="icon-btn" onClick={onRefresh} title="Refresh now" aria-label="Refresh now">
        <RefreshIcon />
      </button>
    </header>
  );
}
