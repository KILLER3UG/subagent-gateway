import type { Job, JobDetail, JobReview, Provider, ReviewSummary } from "./types";

const TOKEN_KEY = "subagent_token";

function token(): string | null {
  const fromUrl = new URLSearchParams(window.location.search).get("token");
  if (fromUrl) {
    localStorage.setItem(TOKEN_KEY, fromUrl);
    return fromUrl;
  }
  return localStorage.getItem(TOKEN_KEY);
}

function headers(): HeadersInit {
  const value = token();
  return value ? { Authorization: `Bearer ${value}` } : {};
}

/** The server's `detail` message when it sent one, else the HTTP status. */
async function failure(response: Response): Promise<Error> {
  try {
    const body = (await response.json()) as { detail?: string };
    if (body.detail) return new Error(body.detail);
  } catch {
    // Not JSON: fall through.
  }
  return new Error(`${response.status} ${response.statusText}`);
}

async function get<T>(path: string): Promise<T> {
  const response = await fetch(path, { headers: headers() });
  if (!response.ok) {
    throw new Error(`${response.status} ${response.statusText}`);
  }
  return (await response.json()) as T;
}

export const api = {
  jobs: () => get<Job[]>("/jobs"),
  job: (id: string) => get<JobDetail>(`/jobs/${id}`),
  providers: () => get<Provider[]>("/providers"),
  reviews: () => get<ReviewSummary[]>("/reviews"),
  review: (id: string) => get<JobReview>(`/jobs/${id}/review`),
  /** The key proves the caller started the job; the server rejects anything else. */
  decide: async (
    id: string,
    decision: { decision: "accept" | "reject"; key: string; note?: string; retry?: boolean },
  ): Promise<Job> => {
    const response = await fetch(`/jobs/${id}/review`, {
      method: "POST",
      headers: { ...headers(), "Content-Type": "application/json" },
      body: JSON.stringify(decision),
    });
    if (!response.ok) throw await failure(response);
    return (await response.json()) as Job;
  },
  cancel: async (id: string): Promise<unknown> => {
    const response = await fetch(`/jobs/${id}/cancel`, {
      method: "POST",
      headers: headers(),
    });
    return response.json();
  },
  continueJob: async (id: string, message: string): Promise<unknown> => {
    const response = await fetch(`/jobs/${id}/messages`, {
      method: "POST",
      headers: { ...headers(), "Content-Type": "application/json" },
      body: JSON.stringify({ message }),
    });
    if (!response.ok) {
      throw new Error(`${response.status} ${response.statusText}`);
    }
    return response.json();
  },
  // EventSource cannot send headers, so the token rides as a query param.
  eventUrl: () => {
    const value = token();
    return value ? `/events?token=${encodeURIComponent(value)}` : "/events";
  },
};
