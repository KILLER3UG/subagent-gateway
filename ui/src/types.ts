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
}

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
  timeout_s: number;
}

export interface GatewayEvent {
  job_id: string;
  seq: number;
  type: string;
  payload: Record<string, unknown>;
  at: string;
}
