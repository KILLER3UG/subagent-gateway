import type {
  GatewaySettings,
  Job,
  JobDetail,
  JobReview,
  ProbeResult,
  Provider,
  ProviderInput,
  ReviewSummary,
  Skill,
  SkillInfo,
  SkillInput,
} from "./types";

const TOKEN_KEY = "subagent_token";

export class ApiError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

export function getToken(): string | null {
  const params = new URLSearchParams(window.location.search);
  const fromUrl = params.get("token");
  if (fromUrl) {
    localStorage.setItem(TOKEN_KEY, fromUrl);
    // Strip ?token= from the address bar so it doesn't linger in history or screenshots.
    params.delete("token");
    const search = params.toString();
    const clean = `${window.location.pathname}${search ? `?${search}` : ""}${window.location.hash}`;
    history.replaceState(null, "", clean);
    return fromUrl;
  }
  return localStorage.getItem(TOKEN_KEY);
}

export function setToken(value: string): void {
  const trimmed = value.trim();
  if (trimmed) {
    localStorage.setItem(TOKEN_KEY, trimmed);
  } else {
    localStorage.removeItem(TOKEN_KEY);
  }
}

export function clearToken(): void {
  localStorage.removeItem(TOKEN_KEY);
}

function headers(): HeadersInit {
  const value = getToken();
  return value ? { Authorization: `Bearer ${value}` } : {};
}

/** The server's `detail` message when it sent one, else the HTTP status. */
async function failure(response: Response): Promise<ApiError> {
  try {
    const body = (await response.json()) as { detail?: string };
    if (body.detail) return new ApiError(response.status, body.detail);
  } catch {
    // Not JSON: fall through.
  }
  return new ApiError(response.status, `${response.status} ${response.statusText}`);
}

async function get<T>(path: string): Promise<T> {
  const response = await fetch(path, { headers: headers() });
  if (!response.ok) {
    throw await failure(response);
  }
  return (await response.json()) as T;
}

async function send<T>(method: string, path: string, body?: unknown): Promise<T> {
  const response = await fetch(path, {
    method,
    headers: body === undefined ? headers() : { ...headers(), "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!response.ok) throw await failure(response);
  return (await response.json()) as T;
}

export const api = {
  settings: () => get<GatewaySettings>("/settings"),
  /** `null` resets a setting to its default. */
  updateSettings: (patch: Record<string, boolean | number | null>) =>
    send<GatewaySettings>("PATCH", "/settings", patch),
  addProvider: (input: ProviderInput & { name: string }) => send<Provider>("POST", "/providers", input),
  updateProvider: (name: string, input: ProviderInput) =>
    send<Provider>("PATCH", `/providers/${encodeURIComponent(name)}`, input),
  deleteProvider: (name: string) => send<unknown>("DELETE", `/providers/${encodeURIComponent(name)}`),
  /** Try a provider without saving it. `name` reuses a saved provider's key. */
  probe: (input: ProviderInput) => send<ProbeResult>("POST", "/providers/probe", input),
  jobs: () => get<Job[]>("/jobs"),
  job: (id: string) => get<JobDetail>(`/jobs/${encodeURIComponent(id)}`),
  providers: () => get<Provider[]>("/providers"),
  reviews: () => get<ReviewSummary[]>("/reviews"),
  review: (id: string) => get<JobReview>(`/jobs/${encodeURIComponent(id)}/review`),
  /** The key proves the caller started the job; the server rejects anything else. */
  decide: async (
    id: string,
    decision: { decision: "accept" | "reject"; key: string; note?: string; retry?: boolean },
  ): Promise<Job> => {
    const response = await fetch(`/jobs/${encodeURIComponent(id)}/review`, {
      method: "POST",
      headers: { ...headers(), "Content-Type": "application/json" },
      body: JSON.stringify(decision),
    });
    if (!response.ok) throw await failure(response);
    return (await response.json()) as Job;
  },
  cancel: async (id: string): Promise<unknown> => {
    const response = await fetch(`/jobs/${encodeURIComponent(id)}/cancel`, {
      method: "POST",
      headers: headers(),
    });
    if (!response.ok) throw await failure(response);
    return response.json();
  },
  /** Continues a finished job, or interrupts a running one and gives it this message. */
  continueJob: async (id: string, message: string): Promise<unknown> => {
    const response = await fetch(`/jobs/${encodeURIComponent(id)}/messages`, {
      method: "POST",
      headers: { ...headers(), "Content-Type": "application/json" },
      body: JSON.stringify({ message, interrupt: true, from: "dashboard" }),
    });
    if (!response.ok) {
      throw await failure(response);
    }
    return response.json();
  },
  /** The live guide other harnesses paste in: `skill` (SKILL.md), `agents` (AGENTS.md) or `prompt`. */
  skill: async (format: "skill" | "agents" | "prompt"): Promise<string> => {
    const response = await fetch(`/skill?format=${format}`, { headers: headers() });
    if (!response.ok) throw await failure(response);
    return response.text();
  },
  /** The saved skill library jobs can name in `skills`. */
  skills: () => get<SkillInfo[]>("/skills"),
  getSkill: (name: string) => get<Skill>(`/skills/${encodeURIComponent(name)}`),
  saveSkill: (input: SkillInput) => send<SkillInfo>("POST", "/skills", input),
  deleteSkill: (name: string) => send<unknown>("DELETE", `/skills/${encodeURIComponent(name)}`),
  // EventSource cannot send headers, so the token rides as a query param on SSE routes.
  eventUrl: () => {
    const value = getToken();
    return value ? `/events?token=${encodeURIComponent(value)}` : "/events";
  },
};
