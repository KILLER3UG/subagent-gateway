import type { ReactNode } from "react";
import type { JobState } from "../board";
import { STATE_LABEL } from "../board";

// Each state has its own shape, so it reads without the colour.
const DIAMOND = "M8 1.8 14.2 8 8 14.2 1.8 8Z";
const SHAPES: Record<JobState, ReactNode> = {
  queued: <path d={DIAMOND} pathLength={48} strokeDasharray="3 3" />,
  working: (
    <>
      <path d={DIAMOND} opacity="0.3" />
      <path className="state-run" d={DIAMOND} pathLength={100} strokeDasharray="28 72" />
    </>
  ),
  review: (
    <>
      <path d={DIAMOND} />
      <path d="M8 5 11 8 8 11 5 8Z" fill="currentColor" stroke="none" />
    </>
  ),
  accepted: <path d="m3 8.6 3.3 3.3L13 4.6" />,
  rejected: <path d="m4 4 8 8M12 4l-8 8" />,
  failed: (
    <>
      <path d={DIAMOND} />
      <path d="M8 5.2v3.2M8 10.8v.1" />
    </>
  ),
  cancelled: (
    <>
      <path d={DIAMOND} />
      <path d="M6 8h4" />
    </>
  ),
  done: <path d={DIAMOND} />,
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
