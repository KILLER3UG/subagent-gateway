import type { Job, JobDetail, Provider } from "./types";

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
