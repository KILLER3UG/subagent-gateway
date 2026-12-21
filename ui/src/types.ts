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
  /** Skills the harness passed to this job (names and descriptions, not their text). */
  skills?: SkillInfo[];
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
  command: string[] | null;
  max_tokens: number | null;
}

/** Body for POST /providers and PATCH /providers/{name}. Omitted keys keep their value. */
export interface ProviderInput {
  name?: string;
  base_url?: string;
  /** The key itself; "" removes a stored key. */
  api_key?: string;
  /** Name of the environment variable that holds the key. */
  api_key_env?: string;
  protocol?: string;
  models?: string[];
  default_model?: string;
  /** `null` returns to the gateway default. */
  timeout_s?: number | null;
  command?: string[];
  /** `null` returns to the provider default. */
  max_tokens?: number | null;
}

export interface ProbeResult {
  ok: boolean;
  detected_protocol: string | null;
  models: string[];
  message: string;
}

export interface SettingField {
  key: string;
  env: string;
  kind: "bool" | "int" | "float";
  min: number | null;
  max: number | null;
  value: boolean | number;
  default: boolean | number;
  customized: boolean;
  locked: boolean;
  restart: boolean;
  pending_restart: boolean;
}

export interface GatewaySettings {
  version: string;
  bind: string;
  data_dir: string;
  providers_file: string;
  settings_file: string;
  token_required: boolean;
  /** Where a pasted provider key is kept; null when it stays in providers.json in plain text. */
  key_store: string | null;
  fields: SettingField[];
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

// Skills a harness passes to subagents (src/skills.rs, src/api/skills.rs).

export interface SkillInfo {
  name: string;
  description: string;
  bytes: number;
  /** On a job: `library` or `inline`. */
  source?: string;
  /** In the saved library: when it last changed. */
  updated_at?: string;
}

export interface Skill {
  name: string;
  description: string;
  content: string;
}

/** Body for POST /skills: name and description default to the frontmatter. */
export interface SkillInput {
  name?: string;
  description?: string;
  content: string;
}
