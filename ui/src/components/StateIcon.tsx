import type { ReactNode } from "react";
import type { JobState } from "../board";
import { STATE_LABEL } from "../board";

// Each state has its own shape, so it reads without the colour.
const SHAPES: Record<JobState, ReactNode> = {
  queued: <circle cx="8" cy="8" r="5.5" strokeDasharray="2.2 2.4" />,
  working: (
    <>
      <circle cx="8" cy="8" r="5.5" opacity="0.28" />
      <path className="state-sweep" d="M8 2.5A5.5 5.5 0 0 1 13.5 8" />
    </>
  ),
  review: (
    <>
      <circle cx="8" cy="8" r="5.5" />
      <circle cx="8" cy="8" r="2.4" fill="currentColor" stroke="none" />
    </>
  ),
  accepted: <path d="m3 8.6 3.3 3.3L13 4.6" />,
  rejected: <path d="m4 4 8 8M12 4l-8 8" />,
  failed: <path d="M8 2.2 14.3 13H1.7L8 2.2ZM8 6.6v2.8M8 11.2v.1" />,
  cancelled: <path d="M3.5 8h9" />,
  done: <circle cx="8" cy="8" r="5.5" />,
};

export default function StateIcon({ state }: { state: JobState }) {
  return (
    <svg
      className={`state-icon state-${state}`}
      width="16"
      height="16"
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden
    >
      {SHAPES[state]}
    </svg>
  );
}

export function StateText({ state }: { state: JobState }) {
  return (
    <span className={`state-text state-${state}`}>
      <StateIcon state={state} />
      {STATE_LABEL[state]}
    </span>
  );
}
