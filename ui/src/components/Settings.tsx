import { useCallback, useEffect, useState } from "react";
import type { ReactElement } from "react";
import { api } from "../api";
import { PRESETS, protocolLabel, providerHealth } from "../providerKit";
import type { GatewaySettings, ProbeResult, Provider, SettingField } from "../types";
import ProviderEditor from "./ProviderEditor";
import { CheckIcon, ChevronLeftIcon, CopyIcon, PlugIcon, PlusIcon, ServerIcon, SlidersIcon, TrashIcon } from "./icons";

export type SettingsSection = "providers" | "gateway" | "connect";

export const SECTIONS: Array<{ id: SettingsSection; label: string; icon: () => ReactElement }> = [
  { id: "providers", label: "Providers", icon: ServerIcon },
  { id: "gateway", label: "Gateway", icon: SlidersIcon },
  { id: "connect", label: "Connect agents", icon: PlugIcon },
];

export function SettingsNav({
  section,
  onSection,
  onBack,
  version,
}: {
  section: SettingsSection;
  onSection: (section: SettingsSection) => void;
  onBack: () => void;
  version: string;
}) {
  return (
    <aside className="sidebar">
      <button className="st-back" onClick={onBack}>
        <ChevronLeftIcon /> Back to app
      </button>
      <div className="group-label">Settings</div>
      <nav className="nav" aria-label="Settings sections">
        {SECTIONS.map(({ id, label, icon: Icon }) => (
          <button key={id} className={`nav-row ${section === id ? "active" : ""}`} onClick={() => onSection(id)} aria-current={section === id ? "page" : undefined}>
            <span className="nav-icon">
              <Icon />
            </span>
            <span className="nav-label">{label}</span>
          </button>
        ))}
      </nav>
      <div className="sidebar-foot">
        <span className="foot-sub">Subagent Gateway {version ? `v${version}` : ""}</span>
      </div>
    </aside>
  );
}

interface Props {
  section: SettingsSection;
  providers: Provider[];
  onProvidersChanged: () => Promise<void> | void;
  onToast: (message: string) => void;
}

export default function Settings({ section, providers, onProvidersChanged, onToast }: Props) {
  return (
    <main className="content st-content">
      <div className="st-track">
        {section === "providers" && <ProvidersSection providers={providers} onChanged={onProvidersChanged} onToast={onToast} />}
        {section === "gateway" && <GatewaySection onToast={onToast} />}
        {section === "connect" && <ConnectSection onToast={onToast} />}
      </div>
    </main>
  );
}

/* ------------------------------------------------------------------ providers */

function ProvidersSection({
  providers,
  onChanged,
  onToast,
}: {
  providers: Provider[];
  onChanged: () => Promise<void> | void;
  onToast: (message: string) => void;
}) {
  const [editing, setEditing] = useState<Provider | "new" | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);
  const [scan, setScan] = useState<Record<string, ProbeResult | "busy"> | null>(null);

  if (editing) {
    return (
      <ProviderEditor
        existing={editing === "new" ? undefined : editing}
        taken={providers.map((p) => p.name)}
        onCancel={() => setEditing(null)}
        onSaved={async (saved) => {
          await onChanged();
          setEditing(null);
          onToast(`${saved.name} saved · ${saved.models.length} models`);
        }}
      />
    );
  }

  const localPresets = PRESETS.filter((p) => p.local);
  const findLocal = async () => {
    setScan(Object.fromEntries(localPresets.map((p) => [p.id, "busy" as const])));
    await Promise.all(
      localPresets.map(async (preset) => {
        let result: ProbeResult;
        try {
          result = await api.probe({ base_url: preset.base_url, protocol: "auto" });
        } catch (err) {
          result = { ok: false, detected_protocol: null, models: [], message: err instanceof Error ? err.message : String(err) };
        }
        setScan((previous) => ({ ...previous, [preset.id]: result }));
      }),
    );
  };

  const addLocal = async (presetId: string) => {
    const preset = localPresets.find((p) => p.id === presetId);
    if (!preset) return;
    const taken = new Set(providers.map((p) => p.name));
    let name = preset.id;
    for (let n = 2; taken.has(name); n += 1) name = `${preset.id}-${n}`;
    try {
      const saved = await api.addProvider({ name, base_url: preset.base_url, protocol: "auto" });
      await onChanged();
      onToast(`${saved.name} added · ${saved.models.length} models`);
    } catch (err) {
      onToast(err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <>
      <header className="st-head">
        <h1>Providers</h1>
        <p>
          The models your agents can hand work to. An agent picks one by its ID, or names a model and the gateway finds who serves it.
        </p>
      </header>

      <section className="st-group">
        <div className="st-group-head">
          <div>
            <h2>Model providers</h2>
            <span className="st-sub">
              {providers.length === 0
                ? "None yet"
                : `${providers.filter((p) => providerHealth(p).tone === "ok").length} of ${providers.length} ready`}
            </span>
          </div>
        </div>

        <ul className="st-list">
          {providers.map((provider) => {
            const health = providerHealth(provider);
            const asking = confirmDelete === provider.name;
            return (
              <li key={provider.name} className="st-prov">
                <span className={`st-dot ${health.tone}`} title={health.label} />
                <div className="st-prov-main">
                  <div className="st-prov-title">
                    <span className="st-prov-name">{provider.name}</span>
                    <span className="st-tag">{provider.protocol === "cli" ? "CLI" : protocolLabel(provider)}</span>
                    {health.tone !== "ok" && <span className={`st-tag st-tag-${health.tone}`}>{health.label}</span>}
                  </div>
                  <div className="st-prov-meta">
                    {provider.protocol === "cli"
                      ? (provider.command ?? []).join(" ")
                      : `${provider.models.length} models · ${provider.default_model ?? "no default"}`}
                    {provider.api_key_source && <> · key from {provider.api_key_source.replace("env:", "$")}</>}
                  </div>
                  {provider.api_key_warning && <div className="st-prov-warn">{provider.api_key_warning}</div>}
                </div>
                {asking ? (
                  <div className="st-row-gap st-confirm">
                    <span>Delete {provider.name}? Past jobs keep their history.</span>
                    <button className="st-btn" onClick={() => setConfirmDelete(null)}>
                      Keep
                    </button>
                    <button
                      className="st-btn st-btn-danger"
                      onClick={async () => {
                        try {
                          await api.deleteProvider(provider.name);
                          await onChanged();
                          onToast(`${provider.name} deleted`);
                        } catch (err) {
                          onToast(err instanceof Error ? err.message : String(err));
                        }
                        setConfirmDelete(null);
                      }}
                    >
                      Delete
                    </button>
                  </div>
                ) : (
                  <div className="st-row-gap">
                    <button className="st-btn" onClick={() => setEditing(provider)}>
                      Edit
                    </button>
                    <button className="st-icon-btn" onClick={() => setConfirmDelete(provider.name)} aria-label={`Delete ${provider.name}`} title="Delete">
                      <TrashIcon />
                    </button>
                  </div>
                )}
              </li>
            );
          })}
          <li>
            <button className="st-add" onClick={() => setEditing("new")}>
              <PlusIcon /> Add provider
            </button>
          </li>
        </ul>
      </section>

      <section className="st-card">
        <div className="st-card-head">
          <div>
            <h3>Local models</h3>
            <p className="st-sub">
              Run models on this computer with LM Studio or Ollama: no key, nothing leaves the machine. Pick a model that supports tool calling.
            </p>
          </div>
          <button className="st-btn" onClick={() => void findLocal()}>
            Find local servers
          </button>
        </div>
        {scan && (
          <ul className="st-scan">
            {localPresets.map((preset) => {
              const result = scan[preset.id];
              const already = providers.some((p) => p.base_url.replace(/\/$/, "") === preset.base_url?.replace(/\/$/, ""));
              return (
                <li key={preset.id}>
                  <span className={`st-dot ${result === "busy" ? "off" : result?.ok ? "ok" : "off"}`} />
                  <span className="st-scan-name">{preset.label}</span>
                  <span className="st-mono-muted">{preset.base_url}</span>
                  <span className="st-scan-msg">
                    {result === "busy" ? "Looking…" : result?.ok ? `${result.models.length} models` : "Not running"}
                  </span>
                  {result !== "busy" && result?.ok && (already ? (
                    <span className="st-tag">added</span>
                  ) : (
                    <button className="st-btn" onClick={() => void addLocal(preset.id)}>
                      <PlusIcon /> Add
                    </button>
                  ))}
                </li>
              );
            })}
          </ul>
        )}
      </section>
    </>
  );
}

/* -------------------------------------------------------------------- gateway */

const FIELD_TEXT: Record<string, { label: string; help: string; unit?: string; group: string }> = {
  max_parallel: { label: "Jobs at once", help: "How many subagents run in parallel; more wait in the queue.", group: "Jobs" },
  default_max_turns: { label: "Turn limit", help: "Model turns a job may take when the agent sets none.", group: "Jobs" },
  provider_timeout_s: { label: "Reply timeout", help: "Seconds to wait for one model reply, unless the provider or job says otherwise.", unit: "s", group: "Model calls" },
  provider_retries: { label: "Retries", help: "Extra attempts after a connection error, 429 or 5xx.", group: "Model calls" },
  retry_backoff_ms: { label: "Retry wait", help: "Wait before the first retry; doubles each time.", unit: "ms", group: "Model calls" },
  allow_shell: { label: "Shell commands", help: "Let subagents run commands in their workspace with run_command.", group: "Permissions" },
  shell_timeout_s: { label: "Command timeout", help: "Seconds a single shell command may run.", unit: "s", group: "Permissions" },
  allow_private_fetch: { label: "Private network fetch", help: "Let web_fetch reach localhost and private addresses.", group: "Permissions" },
  allow_cli_providers: { label: "CLI providers", help: "Allow providers that run a local agent CLI (Claude Code, Codex, Gemini).", group: "Permissions" },
};

function GatewaySection({ onToast }: { onToast: (message: string) => void }) {
  const [info, setInfo] = useState<GatewaySettings | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      setInfo(await api.settings());
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, []);
  useEffect(() => {
    void load();
  }, [load]);

  // Bumped when a change is refused, so every input drops its rejected draft.
  const [rejections, setRejections] = useState(0);

  const update = async (key: string, value: boolean | number | null) => {
    try {
      setInfo(await api.updateSettings({ [key]: value }));
      setError(null);
      const field = FIELD_TEXT[key]?.label ?? key;
      onToast(value === null ? `${field} reset` : `${field} saved`);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setRejections((n) => n + 1);
    }
  };

  if (!info) {
    return error ? <div className="st-banner bad">{error}</div> : <div className="st-loading">Loading settings…</div>;
  }

  const groups = ["Jobs", "Model calls", "Permissions"];
  const restartPending = info.fields.some((f) => f.pending_restart);

  return (
    <>
      <header className="st-head">
        <h1>Gateway</h1>
        <p>How subagents run. Changes apply to the next job unless marked otherwise. A setting fixed in the environment (.env) can only be changed there.</p>
      </header>
      {error && <div className="st-banner bad">{error}</div>}
      {restartPending && (
        <div className="st-banner warn">
          <span className="st-banner-dot" />
          <span>Restart the gateway to apply all changes (tray menu → Restart).</span>
        </div>
      )}

      {groups.map((group) => (
        <section key={group} className="st-group">
          <h2>{group}</h2>
          <ul className="st-settings">
            {info.fields
              .filter((f) => FIELD_TEXT[f.key]?.group === group)
              .map((field) => (
                <SettingRow key={field.key} field={field} resetSignal={rejections} onChange={(value) => void update(field.key, value)} />
              ))}
          </ul>
        </section>
      ))}

      <section className="st-group">
        <h2>This gateway</h2>
        <dl className="st-facts">
          <dt>Address</dt>
          <dd className="mono">http://{info.bind}</dd>
          <dt>Access</dt>
          <dd>{info.token_required ? "Token required (GATEWAY_TOKEN)" : "Open to this computer only"}</dd>
          <dt>Providers file</dt>
          <dd className="mono">{info.providers_file}</dd>
          <dt>Settings file</dt>
          <dd className="mono">{info.settings_file}</dd>
          <dt>Version</dt>
          <dd className="mono">{info.version}</dd>
        </dl>
      </section>
    </>
  );
}

function SettingRow({
  field,
  resetSignal,
  onChange,
}: {
  field: SettingField;
  resetSignal: number;
  onChange: (value: boolean | number | null) => void;
}) {
  const text = FIELD_TEXT[field.key] ?? { label: field.key, help: "", group: "" };
  const [draft, setDraft] = useState(String(field.value));
  useEffect(() => setDraft(String(field.value)), [field.value, resetSignal]);

  const commit = () => {
    const n = Number(draft);
    if (draft.trim() === "" || Number.isNaN(n)) {
      setDraft(String(field.value));
      return;
    }
    if (n !== field.value) onChange(n);
  };

  return (
    <li className={`st-setting ${field.locked ? "locked" : ""}`}>
      <div className="st-setting-text">
        <span className="st-setting-label">
          {text.label}
          {field.locked && <span className="st-tag" title={`Change ${field.env} in .env and restart`}>set by {field.env}</span>}
          {field.restart && !field.locked && <span className={`st-tag ${field.pending_restart ? "st-tag-warn" : ""}`}>{field.pending_restart ? "restart to apply" : "applies on restart"}</span>}
        </span>
        <span className="st-help">{text.help}</span>
      </div>
      <div className="st-setting-ctl">
        {field.customized && !field.locked && (
          <button className="st-link" onClick={() => onChange(null)} title={`Back to ${String(field.default)}`}>
            Reset
          </button>
        )}
        {field.kind === "bool" ? (
          <button
            role="switch"
            aria-checked={Boolean(field.value)}
            aria-label={text.label}
            className={`st-switch ${field.value ? "on" : ""}`}
            disabled={field.locked}
            onClick={() => onChange(!field.value)}
          >
            <span />
          </button>
        ) : (
          <label className="st-num">
            <input
              aria-label={text.label}
              value={draft}
              disabled={field.locked}
              inputMode={field.kind === "float" ? "decimal" : "numeric"}
              onChange={(e) => setDraft(e.target.value)}
              onBlur={commit}
              onKeyDown={(e) => {
                if (e.key === "Enter") (e.target as HTMLInputElement).blur();
                if (e.key === "Escape") setDraft(String(field.value));
              }}
            />
            {text.unit && <span>{text.unit}</span>}
          </label>
        )}
      </div>
    </li>
  );
}

/* -------------------------------------------------------------------- connect */

function Snippet({ title, text, onToast }: { title: string; text: string; onToast: (m: string) => void }) {
  const [copied, setCopied] = useState(false);
  return (
    <div className="st-snippet">
      <div className="st-snippet-head">
        <span>{title}</span>
        <button
          className="st-btn st-btn-ghost"
          onClick={async () => {
            try {
              await navigator.clipboard.writeText(text);
              setCopied(true);
              window.setTimeout(() => setCopied(false), 1500);
            } catch {
              onToast("Copy failed: select the text instead");
            }
          }}
        >
          {copied ? <CheckIcon /> : <CopyIcon />} {copied ? "Copied" : "Copy"}
        </button>
      </div>
      <pre>{text}</pre>
    </div>
  );
}

function ConnectSection({ onToast }: { onToast: (message: string) => void }) {
  const url = window.location.origin;
  const mcp = JSON.stringify(
    { mcpServers: { "subagent-gateway": { command: "subagent", args: ["mcp"], env: { SUBAGENT_URL: url } } } },
    null,
    2,
  );
  return (
    <>
      <header className="st-head">
        <h1>Connect agents</h1>
        <p>Any harness can hand work to the gateway: Claude Code, Codex, Gemini CLI, Cursor. Use MCP where the harness supports it, or the CLI anywhere.</p>
      </header>
      <section className="st-group">
        <h2>MCP server</h2>
        <p className="st-sub">Add this to the harness's MCP config (for Claude Code: <code>claude mcp add</code> or <code>.mcp.json</code>).</p>
        <Snippet title="mcp config" text={mcp} onToast={onToast} />
      </section>
      <section className="st-group">
        <h2>Command line</h2>
        <Snippet
          title="shell"
          text={`subagent providers\nsubagent run --workspace ./my-repo "Add tests for the parser"\nsubagent review <job-id>`}
          onToast={onToast}
        />
      </section>
      <section className="st-group">
        <h2>HTTP</h2>
        <Snippet
          title="curl"
          text={`curl -X POST ${url}/jobs -H "Content-Type: application/json" \\\n  -d '{"task": "Summarise README.md", "workspace": "./my-repo"}'`}
          onToast={onToast}
        />
      </section>
    </>
  );
}
