// What the provider editor sends as a provider's API key, kept apart from the
// form so it can be tested (ui/test/providerKey.test.mjs).

export type KeyMode = "env" | "paste" | "none";

/** What an environment variable name looks like; a pasted key never does. */
export const ENV_NAME = /^[A-Za-z_][A-Za-z0-9_]*$/;

/** The gateway sends a saved key only to the URL it was saved for. */
export function sameUrl(a: string, b: string): boolean {
  const plain = (url: string) => url.trim().replace(/\/+$/, "");
  return plain(a) === plain(b);
}

export interface KeyForm {
  mode: KeyMode;
  /** The variable the saved provider uses, or "". */
  savedEnv: string;
  /** What was typed in the variable field; null until it is touched. */
  typedEnv: string | null;
  /** A key typed in the paste field, or "". */
  pasted: string;
  /** The provider has a pasted key saved. */
  hadSavedKey: boolean;
  /** Editing, and the base URL is no longer the saved one. */
  urlChanged: boolean;
}

/**
 * The variable field's text. The saved variable is not carried over to a new
 * URL: like a pasted key, it goes there only when named again.
 */
export function envField(form: KeyForm): string {
  return form.typedEnv ?? (form.urlChanged ? "" : form.savedEnv);
}

/** Key fields to send: only what changed, so a stored key is never wiped by accident. */
export function keyFields(form: KeyForm): { api_key?: string; api_key_env?: string } {
  if (form.mode === "env") {
    const env = envField(form).trim().replace(/^\$/, "");
    return env && (env !== form.savedEnv || form.urlChanged) ? { api_key_env: env } : {};
  }
  if (form.mode === "paste") return form.pasted ? { api_key: form.pasted } : {};
  return form.savedEnv || form.hadSavedKey ? { api_key: "" } : {};
}

/**
 * The base URL to send with a save. An untouched one is left out, so saving
 * another field cannot undo a move made elsewhere while the form was open. A
 * key always goes with the URL it was entered for.
 */
export function urlField(baseUrl: string, form: KeyForm, editing: boolean): { base_url?: string } {
  const needed = !editing || form.urlChanged || Object.keys(keyFields(form)).length > 0;
  return needed ? { base_url: baseUrl.trim() } : {};
}

/** Why the key part of the form cannot be saved yet, or null. */
export function keyProblem(form: KeyForm): string | null {
  if (form.mode === "env") {
    const env = envField(form).trim().replace(/^\$/, "");
    if (!env)
      return form.urlChanged && form.savedEnv
        ? `The base URL changed, and ${form.savedEnv} was saved for the old one. Enter the variable to send to the new URL.`
        : "Enter the environment variable that holds the key.";
    if (!ENV_NAME.test(env)) return "A variable name uses only letters, digits and underscores, e.g. OPENAI_API_KEY.";
    return null;
  }
  if (form.mode === "paste" && !form.pasted) {
    if (form.hadSavedKey && form.urlChanged)
      return "The base URL changed, and the saved key goes only to the old one. Paste the key for the new URL.";
    if (!form.hadSavedKey) return "Paste the API key, or choose another key option.";
  }
  return null;
}
