import type { ReactNode } from "react";
import { routeHash } from "../board";
import type { Route } from "../board";
import { GearIcon, ListIcon, ReviewIcon } from "./icons";

interface Props {
  view: Route["view"];
  /** Set when a provider needs attention, to point the way to Settings. */
  warning: string | null;
}

export default function Rail({ view, warning }: Props) {
  const item = (on: boolean, href: string, label: string, icon: ReactNode, alert: string | null = null) => (
    <a className={`rail-item ${on ? "active" : ""}`} href={href} aria-current={on ? "page" : undefined} title={alert ?? undefined}>
      <span className="rail-icon">
        {icon}
        {alert && <span className="rail-alert" role="img" aria-label={alert} />}
      </span>
      {label}
    </a>
  );
  return (
    <nav className="rail" aria-label="Main">
      <a className="brand-mark" href={routeHash({ view: "jobs" })} aria-label="Subagent Gateway">
        <span aria-hidden>◈</span>
      </a>
      {item(view === "jobs" || view === "job", routeHash({ view: "jobs" }), "Jobs", <ListIcon />)}
      {item(view === "reviews", routeHash({ view: "reviews", id: null }), "Results", <ReviewIcon />)}
      <span className="rail-gap" />
      {item(view === "settings", routeHash({ view: "settings", section: "providers" }), "Settings", <GearIcon />, warning)}
    </nav>
  );
}
