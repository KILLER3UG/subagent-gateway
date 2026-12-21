// Provider presets and display helpers for the Settings page.
import type { Provider } from "./types";

export interface Preset {
  id: string;
  label: string;
  hint: string;
  base_url?: string;
  protocol: string;
  api_key_env?: string;
  command?: string[];
  max_tokens?: number;
  /** Runs on this machine, so it needs no key. */
  local?: boolean;
}

export const PRESETS: Preset[] = [
  { id: "openai", label: "OpenAI", hint: "GPT models", base_url: "https://api.openai.com/v1", protocol: "auto", api_key_env: "OPENAI_API_KEY" },
  { id: "anthropic", label: "Anthropic", hint: "Claude models", base_url: "https://api.anthropic.com/v1", protocol: "anthropic", api_key_env: "ANTHROPIC_API_KEY", max_tokens: 8192 },
  { id: "gemini", label: "Google Gemini", hint: "Gemini models", base_url: "https://generativelanguage.googleapis.com/v1beta", protocol: "gemini", api_key_env: "GEMINI_API_KEY" },
  { id: "openrouter", label: "OpenRouter", hint: "Hundreds of models, one key", base_url: "https://openrouter.ai/api/v1", protocol: "auto", api_key_env: "OPENROUTER_API_KEY" },
  { id: "lmstudio", label: "LM Studio", hint: "Local, no key", base_url: "http://127.0.0.1:1234/v1", protocol: "auto", local: true },
  { id: "ollama", label: "Ollama", hint: "Local, no key", base_url: "http://127.0.0.1:11434/v1", protocol: "auto", local: true },
  { id: "claude-sub", label: "Claude Code", hint: "Your Claude subscription, via the CLI", protocol: "cli", command: ["claude", "-p"] },
  { id: "codex-sub", label: "Codex", hint: "Your ChatGPT subscription, via the CLI", protocol: "cli", command: ["codex", "exec"] },
  { id: "gemini-sub", label: "Gemini CLI", hint: "Your Google account, via the CLI", protocol: "cli", command: ["gemini", "-p"] },
];

export const PROTOCOLS: Array<{ value: string; label: string }> = [
  { value: "auto", label: "Detect automatically" },
  { value: "openai_chat", label: "OpenAI chat completions" },
  { value: "openai_responses", label: "OpenAI responses" },
  { value: "anthropic", label: "Anthropic messages" },
  { value: "gemini", label: "Gemini" },
  { value: "cli", label: "Command-line agent" },
];

export function protocolLabel(provider: Pick<Provider, "protocol" | "detected_protocol">): string {
  const value = provider.protocol === "auto" ? provider.detected_protocol : provider.protocol;
  if (!value) return "not detected";
  return PROTOCOLS.find((p) => p.value === value)?.label ?? value;
}

/** Split a command line into words, keeping "quoted parts" together. */
export function splitCommand(line: string): string[] {
  const words: string[] = [];
  for (const match of line.matchAll(/"([^"]*)"|'([^']*)'|(\S+)/g)) {
    words.push(match[1] ?? match[2] ?? match[3]);
  }
  return words;
}

export function joinCommand(words: string[] | null | undefined): string {
  return (words ?? []).map((w) => (/\s/.test(w) ? `"${w}"` : w)).join(" ");
}

export type HealthTone = "ok" | "warn" | "off";

export interface Health {
  tone: HealthTone;
  /** A few words shown next to the provider, e.g. "Ready" or "Key missing". */
  label: string;
}

/**
 * How a saved provider looks at a glance in the provider list: a colored dot
 * plus a short label. The fields to work from: `api_key_warning` (set when the
 * key's env variable is unset, or the key sits in plain text), `models`,
 * `default_model`, `protocol` ("cli" needs no models), `detected_protocol`.
 */
export function providerHealth(provider: Provider): Health {
  // TODO(human): decide which problem wins when several apply, and how to word it.
  if (provider.api_key_warning) return { tone: "warn", label: "Check key" };
  if (provider.protocol !== "cli" && provider.models.length === 0) return { tone: "off", label: "No models" };
  return { tone: "ok", label: "Ready" };
}
