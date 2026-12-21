import { useEffect, useState } from "react";
import { api } from "../api";
import { joinCommand, PRESETS, PROTOCOLS, splitCommand } from "../providerKit";
import type { Preset } from "../providerKit";
import type { ProbeResult, Provider, ProviderInput } from "../types";
import ModelPicker from "./ModelPicker";
import { CheckIcon, ChevronLeftIcon, CloseIcon, EyeIcon, PlusIcon, RefreshIcon, StarIcon } from "./icons";

type KeyMode = "env" | "paste" | "none";

interface Props {
  /** Absent when adding a new provider. */
  existing?: Provider;
  taken: string[];
  onSaved: (provider: Provider) => void;
  onCancel: () => void;
}

const NAME_RULE = /^[^\s/\\]+$/;
/** What an environment variable name looks like; a pasted key never does. */
const ENV_NAME = /^[A-Za-z_][A-Za-z0-9_]*$/;

/** A key the gateway already holds: in its key store, or (without one) in providers.json. */
const SAVED_KEY_SOURCES = ["keyring", "memory", "file"];

function initialKeyMode(existing?: Provider): KeyMode {
  const source = existing?.api_key_source ?? null;
  if (!existing) return "paste";
  if (source?.startsWith("env:")) return "env";
  if (source && SAVED_KEY_SOURCES.includes(source)) return "paste";
  return "none";
}

export default function ProviderEditor({ existing, taken, onSaved, onCancel }: Props) {
  const editing = Boolean(existing);
  const [tab, setTab] = useState<"preset" | "custom">(editing ? "custom" : "preset");
  const [name, setName] = useState(existing?.name ?? "");
  const [baseUrl, setBaseUrl] = useState(existing?.base_url ?? "");
  const [protocol, setProtocol] = useState(existing?.protocol ?? "auto");
  const [command, setCommand] = useState(joinCommand(existing?.command));
  const [keyMode, setKeyMode] = useState<KeyMode>(initialKeyMode(existing));
  const existingEnv = existing?.api_key_source?.startsWith("env:") ? existing.api_key_source.slice(4) : "";
  const [keyEnv, setKeyEnv] = useState(existingEnv);
  const [keyValue, setKeyValue] = useState("");
  const [showKey, setShowKey] = useState(false);
  const [movedKey, setMovedKey] = useState(false);
  const hadSavedKey = SAVED_KEY_SOURCES.includes(existing?.api_key_source ?? "");
  /** The gateway sends a saved key only to the URL it was saved for. */
  const sameUrl = (a: string, b: string) => a.trim().replace(/\/+$/, "") === b.trim().replace(/\/+$/, "");
  const urlChanged = editing && !sameUrl(baseUrl, existing?.base_url ?? "");
  const hasSavedKey = hadSavedKey && !urlChanged;
  /** Where the gateway keeps a pasted key: undefined until known, null for plain text. */
  const [keyStore, setKeyStore] = useState<string | null | undefined>(undefined);
  useEffect(() => {
    let live = true;
    api.settings().then(
      (info) => live && setKeyStore(info.key_store ?? null),
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, []);

  /** A key typed into the variable field goes where keys belong, never saved as a name. */
  const onEnvInput = (value: string) => {
    const trimmed = value.trim().replace(/^\$/, "");
    if (trimmed.length >= 16 && !ENV_NAME.test(trimmed)) {
      setKeyEnv(existingEnv);
      setKeyValue(trimmed);
      setKeyMode("paste");
      setShowKey(false);
      setMovedKey(true);
      return;
    }
    setKeyEnv(value);
  };
  const [timeout, setTimeoutValue] = useState(existing?.timeout_s ? String(existing.timeout_s) : "");
  const [maxTokens, setMaxTokens] = useState(existing?.max_tokens ? String(existing.max_tokens) : "");
  const [models, setModels] = useState<string[]>(existing?.models ?? []);
  const [defaultModel, setDefaultModel] = useState<string | null>(existing?.default_model ?? null);
  const [newModel, setNewModel] = useState("");
  const [probe, setProbe] = useState<ProbeResult | null>(null);
  const [busy, setBusy] = useState<"test" | "fetch" | "save" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [picker, setPicker] = useState<string[] | null>(null);

  const isCli = protocol === "cli";

  const applyPreset = (preset: Preset) => {
    setName((current) => (current && editing ? current : uniqueName(preset.id, taken)));
    setBaseUrl(preset.base_url ?? "");
    setProtocol(preset.protocol);
    setCommand(joinCommand(preset.command));
    // Keyed presets start on Paste key; their usual variable is ready under Environment variable.
    setKeyMode(preset.api_key_env ? "paste" : "none");
    setKeyEnv(preset.api_key_env ?? "");
    setKeyValue("");
    setMaxTokens(preset.max_tokens ? String(preset.max_tokens) : "");
    setModels([]);
    setDefaultModel(null);
    setProbe(null);
    setError(null);
    setTab("custom");
  };

  /** Key fields to send: only what changed, so a stored key is never wiped by accident. */
  const keyFields = (): Pick<ProviderInput, "api_key" | "api_key_env"> => {
    if (isCli) return {};
    if (keyMode === "env") {
      const env = keyEnv.trim().replace(/^\$/, "");
      return env && (env !== existingEnv || urlChanged) ? { api_key_env: env } : {};
    }
    if (keyMode === "paste") return keyValue ? { api_key: keyValue } : {};
    return existing?.api_key_source ? { api_key: "" } : {};
  };

  const probeInput = (): ProviderInput => ({
    ...(editing ? { name } : {}),
    protocol,
    ...(isCli ? { command: splitCommand(command) } : { base_url: baseUrl.trim() }),
    ...keyFields(),
  });

  const problem = (): string | null => {
    if (!name.trim()) return "Give the provider an ID: agents use it to pick this provider.";
    if (!NAME_RULE.test(name.trim())) return "The ID cannot contain spaces or slashes.";
    if (!editing && taken.includes(name.trim())) return `A provider called ${name.trim()} already exists.`;
    if (isCli && splitCommand(command).length === 0) return "Enter the command to run, e.g. claude -p";
    if (!isCli && !/^https?:\/\/\S+$/.test(baseUrl.trim())) return "Enter the base URL, starting with http:// or https://";
    if (!isCli && keyMode === "env" && !keyEnv.trim()) return "Enter the environment variable that holds the key.";
    if (!isCli && keyMode === "env" && !ENV_NAME.test(keyEnv.trim().replace(/^\$/, "")))
      return "A variable name uses only letters, digits and underscores, e.g. OPENAI_API_KEY.";
    if (!isCli && keyMode === "paste" && !keyValue && !hasSavedKey) return "Paste the API key, or choose another key option.";
    if (timeout && !(Number(timeout) >= 1)) return "Timeout must be at least 1 second.";
    if (maxTokens && !(Number.isInteger(Number(maxTokens)) && Number(maxTokens) > 0)) return "Max tokens must be a whole number.";
    return null;
  };

  const runProbe = async (kind: "test" | "fetch") => {
    if (!isCli && !baseUrl.trim()) {
      setError("Enter the base URL first.");
      return;
    }
    setBusy(kind);
    setError(null);
    try {
      const result = await api.probe(probeInput());
      setProbe(result);
      if (kind === "fetch") {
        if (result.models.length) setPicker(result.models);
        else setError(result.ok ? "The server listed no models. Add model IDs by hand." : result.message);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(null);
    }
  };

  const save = async () => {
    const reason = problem();
    if (reason) {
      setError(reason);
      return;
    }
    setBusy("save");
    setError(null);
    const input: ProviderInput = {
      protocol,
      ...(isCli ? { command: splitCommand(command) } : { base_url: baseUrl.trim() }),
      ...keyFields(),
      // An emptied field on a saved provider clears its value; on a new one it is just left out.
      ...(timeout ? { timeout_s: Number(timeout) } : editing && existing?.timeout_s != null ? { timeout_s: null } : {}),
      ...(maxTokens ? { max_tokens: Number(maxTokens) } : editing && existing?.max_tokens != null ? { max_tokens: null } : {}),
    };
    // A new provider with no models lets the server load its full list.
    if (editing || models.length) {
      input.models = models;
      input.default_model = defaultModel && models.includes(defaultModel) ? defaultModel : (models[0] ?? "");
    }
    try {
      const saved = editing
        ? await api.updateProvider(name, input)
        : await api.addProvider({ ...input, name: name.trim() });
      onSaved(saved);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(null);
    }
  };

  const addModel = () => {
    const id = newModel.trim();
    if (!id) return;
    if (!models.includes(id)) setModels([...models, id]);
    if (!defaultModel) setDefaultModel(id);
    setNewModel("");
  };

  const removeModel = (id: string) => {
    const next = models.filter((m) => m !== id);
    setModels(next);
    if (defaultModel === id) setDefaultModel(next[0] ?? null);
  };

  return (
    <div className="st-editor">
      <div className="st-editor-head">
        <div className="st-crumbs">
          <button className="st-btn st-btn-ghost" onClick={onCancel}>
            <ChevronLeftIcon /> Providers
          </button>
          <span className="st-crumb-sep">/</span>
          <span className="st-crumb-here">{editing ? existing?.name : "Add provider"}</span>
        </div>
        {tab === "custom" && (
          <div className="st-row-gap">
            <button className="st-btn" onClick={() => void runProbe("test")} disabled={busy !== null}>
              <RefreshIcon /> {busy === "test" ? "Testing…" : "Test"}
            </button>
            <button className="st-btn st-btn-primary" onClick={() => void save()} disabled={busy !== null}>
              <CheckIcon /> {busy === "save" ? "Saving…" : editing ? "Save changes" : "Add provider"}
            </button>
          </div>
        )}
      </div>

      {!editing && (
        <div className="st-chips st-chips-lg" role="tablist" aria-label="How to add">
          <button role="tab" aria-selected={tab === "preset"} className={tab === "preset" ? "on" : ""} onClick={() => setTab("preset")}>
            Preset
          </button>
          <button role="tab" aria-selected={tab === "custom"} className={tab === "custom" ? "on" : ""} onClick={() => setTab("custom")}>
            Custom API
          </button>
        </div>
      )}

      {tab === "preset" ? (
        <div className="st-preset-grid">
          {PRESETS.map((preset) => (
            <button key={preset.id} className="st-preset" onClick={() => applyPreset(preset)}>
              <span className="st-preset-name">{preset.label}</span>
              <span className="st-preset-hint">{preset.hint}</span>
              <span className="st-tag">{preset.protocol === "cli" ? "CLI" : preset.local ? "Local" : "API"}</span>
            </button>
          ))}
        </div>
      ) : (
        <>
          {(probe || error) && (
            <div className={`st-banner ${error || !probe?.ok ? "bad" : "good"}`} role="status">
              <span className="st-banner-dot" />
              <span>{error ?? probe?.message}</span>
            </div>
          )}

          <section className="st-card st-form">
            <label className="st-field">
              <span className="st-label">Provider ID</span>
              <input
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder="e.g. openrouter"
                disabled={editing}
                spellCheck={false}
              />
              <span className="st-help">{editing ? "IDs can't be renamed; agents refer to them." : "Agents pick this provider by its ID."}</span>
            </label>
            <label className="st-field">
              <span className="st-label">API protocol</span>
              <select value={protocol} onChange={(e) => setProtocol(e.target.value)}>
                {PROTOCOLS.map((p) => (
                  <option key={p.value} value={p.value}>
                    {p.label}
                  </option>
                ))}
              </select>
              <span className="st-help">
                {protocol === "auto" ? "Probed on save and on Test." : isCli ? "Runs a local agent CLI per task." : "Used as is."}
              </span>
            </label>

            {isCli ? (
              <label className="st-field st-span">
                <span className="st-label">Command</span>
                <input value={command} onChange={(e) => setCommand(e.target.value)} placeholder="claude -p" spellCheck={false} className="mono" />
                <span className="st-help">The task is added as the last argument. Test checks that the program is installed.</span>
              </label>
            ) : (
              <>
                <label className="st-field st-span">
                  <span className="st-label">Base URL</span>
                  <input
                    value={baseUrl}
                    onChange={(e) => setBaseUrl(e.target.value)}
                    placeholder="https://api.example.com/v1"
                    spellCheck={false}
                    className="mono"
                  />
                </label>

                <div className="st-field st-span">
                  <span className="st-label">API key</span>
                  <div className="st-seg" role="radiogroup" aria-label="Where the key lives">
                    {(
                      [
                        ["paste", "Paste key"],
                        ["env", "Environment variable"],
                        ["none", "No key"],
                      ] as Array<[KeyMode, string]>
                    ).map(([mode, label]) => (
                      <button key={mode} role="radio" aria-checked={keyMode === mode} className={keyMode === mode ? "on" : ""} onClick={() => setKeyMode(mode)}>
                        {label}
                      </button>
                    ))}
                  </div>
                  {keyMode === "env" && (
                    <>
                      <input value={keyEnv} onChange={(e) => onEnvInput(e.target.value)} placeholder="OPENAI_API_KEY" spellCheck={false} className="mono" />
                      <span className="st-help">For servers and CI: the gateway reads the key from this variable when a job runs. Set it in .env and restart the gateway.</span>
                    </>
                  )}
                  {keyMode === "paste" && (
                    <>
                      <div className="st-input-btn">
                        <input
                          type={showKey ? "text" : "password"}
                          autoFocus={movedKey || !editing}
                          value={keyValue}
                          onChange={(e) => setKeyValue(e.target.value)}
                          placeholder={hasSavedKey ? "Saved: leave blank to keep it" : hadSavedKey ? "New URL: paste the key again" : "Paste your API key"}
                          autoComplete="off"
                          spellCheck={false}
                          className="mono"
                        />
                        <button className="st-icon-btn" onClick={() => setShowKey((v) => !v)} aria-label={showKey ? "Hide key" : "Show key"}>
                          <EyeIcon />
                        </button>
                      </div>
                      {movedKey && <span className="st-help st-help-good">That looked like the key itself, so it moved here.</span>}
                      {keyStore === undefined ? null : keyStore === null ? (
                        <span className="st-help st-help-warn">
                          This system has no secure key store, so the key is saved in plain text in providers.json. Prefer an
                          environment variable.
                        </span>
                      ) : (
                        <span className="st-help">
                          Kept in {keyStore}, never in a file, and never shown again.
                        </span>
                      )}
                    </>
                  )}
                  {keyMode === "none" && <span className="st-help">For local servers such as LM Studio or Ollama.</span>}
                </div>
              </>
            )}

            <details className="st-advanced st-span">
              <summary>Advanced</summary>
              <div className="st-form st-form-inner">
                <label className="st-field">
                  <span className="st-label">Reply timeout (seconds)</span>
                  <input value={timeout} onChange={(e) => setTimeoutValue(e.target.value)} placeholder="Gateway default" inputMode="decimal" />
                </label>
                <label className="st-field">
                  <span className="st-label">Max output tokens</span>
                  <input value={maxTokens} onChange={(e) => setMaxTokens(e.target.value)} placeholder="Provider default" inputMode="numeric" />
                </label>
              </div>
            </details>
          </section>

          {!isCli && (
            <section className="st-card">
              <div className="st-card-head">
                <div>
                  <h3>
                    Model catalog <span className="st-mono-muted">{models.length} models</span>
                  </h3>
                  <p className="st-sub">The star marks the default, used when an agent names this provider but no model.</p>
                </div>
                <div className="st-row-gap">
                  <button className="st-btn" onClick={() => void runProbe("fetch")} disabled={busy !== null}>
                    <RefreshIcon /> {busy === "fetch" ? "Fetching…" : "Fetch available models"}
                  </button>
                </div>
              </div>

              {models.length > 0 ? (
                <ul className="st-models">
                  {models.map((model) => (
                    <li key={model} className="st-model">
                      <button
                        className={`st-star ${defaultModel === model ? "on" : ""}`}
                        onClick={() => setDefaultModel(model)}
                        aria-label={defaultModel === model ? `${model} is the default` : `Make ${model} the default`}
                        title={defaultModel === model ? "Default model" : "Make default"}
                      >
                        <StarIcon filled={defaultModel === model} />
                      </button>
                      <span className="st-model-id">{model}</span>
                      {defaultModel === model && <span className="st-tag">default</span>}
                      <button className="st-icon-btn st-model-x" onClick={() => removeModel(model)} aria-label={`Remove ${model}`}>
                        <CloseIcon />
                      </button>
                    </li>
                  ))}
                </ul>
              ) : (
                <p className="st-empty-line">
                  {editing
                    ? "No models yet. Fetch them from the server or add an ID below."
                    : "Leave empty to load every model the server lists, or pick some with Fetch available models."}
                </p>
              )}
              <form
                className="st-add-model"
                onSubmit={(e) => {
                  e.preventDefault();
                  addModel();
                }}
              >
                <input value={newModel} onChange={(e) => setNewModel(e.target.value)} placeholder="Add a model ID by hand" spellCheck={false} className="mono" />
                <button className="st-btn" type="submit" disabled={!newModel.trim()}>
                  <PlusIcon /> Add model
                </button>
              </form>
            </section>
          )}
        </>
      )}

      {picker && (
        <ModelPicker
          providerName={name}
          available={picker}
          selected={models}
          onCancel={() => setPicker(null)}
          onApply={(next) => {
            setModels(next);
            if (!defaultModel || !next.includes(defaultModel)) setDefaultModel(next[0] ?? null);
            setPicker(null);
          }}
        />
      )}
    </div>
  );
}

function uniqueName(base: string, taken: string[]): string {
  if (!taken.includes(base)) return base;
  let n = 2;
  while (taken.includes(`${base}-${n}`)) n += 1;
  return `${base}-${n}`;
}
