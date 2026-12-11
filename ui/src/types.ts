// Shapes mirroring the Rust structs (src/store.rs, src/api/*).

export type JobStatus = "queued" | "running" | "done" | "failed" | "cancelled";

export interface Job {
  id: string;
  status: JobStatus;
  label: string | null;
  source: string | null;
  provider: string;
  model: string;
  workspace: string;
  task: string;
  output: string | null;
  error: string | null;
  usage: Record<string, unknown> | null;
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
  review: ReviewState | null;
}

export type ReviewState = "pending" | "accepted" | "rejected";

export interface JobEvent {
  seq: number;
  type: string;
  payload: Record<string, unknown>;
  at: string;
}

export interface JobDetail extends Job {
  system: string | null;
  tools: string[] | null;
  max_turns: number | null;
  messages: Array<Record<string, unknown>>;
  events: JobEvent[];
}

export interface Provider {
  name: string;
  base_url: string;
  protocol: string;
  detected_protocol: string | null;
  models: string[];
  default_model: string | null;
  timeout_s: number | null;
  api_key_source: string | null;
  api_key_warning: string | null;
}

export interface GatewayEvent {
  job_id: string;
  seq: number;
  type: string;
  payload: Record<string, unknown>;
  at: string;
}

// Review step (src/review.rs, src/api/jobs.rs).

export type ChangeKind = "created" | "modified" | "deleted";
export type ChangeSource = "subagent" | "changed_after" | "unverified" | "outside";

export interface FileChange {
  path: string;
  change: ChangeKind;
  source: ChangeSource;
  diff?: string;
  no_diff?: string;
}

export interface CommandRun {
  command: string;
  cwd: string | null;
  exit_code: number | null;
  output: string;
}

export interface Report {
  outcome: string;
  files: FileChange[];
  outside_changes: FileChange[];
  file_gaps: string[];
  skipped_dirs: string[];
  commands: CommandRun[];
  commands_visible: boolean;
  final_answer: boolean;
  shared_workspace: boolean;
}

export interface ReviewRound {
  round: number;
  state: ReviewState;
  report: Report;
  note: string | null;
  created_at: string;
  decided_at: string | null;
  concerns: string[];
  stray_files: string[];
}

export interface JobReview {
  job_id: string;
  status: JobStatus;
  review: ReviewState | null;
  rounds: ReviewRound[];
}

export interface ReviewSummary {
  job: Job;
  round: number;
  rounds: number;
  outcome: string;
  files: number;
  outside_changes: number;
  commands: number;
  failing_commands: number;
  concerns: string[];
}
