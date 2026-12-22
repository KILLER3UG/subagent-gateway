import { useCallback, useEffect, useRef, useState } from "react";
import type { ReactElement } from "react";
import { api } from "../api";
import { PRESETS, protocolLabel, providerHealth } from "../providerKit";
import type { GatewaySettings, ProbeResult, Provider, SettingField } from "../types";
import ProviderEditor from "./ProviderEditor";
import SkillsPanel from "./SkillsPanel";
import { BookIcon, CheckIcon, ChevronLeftIcon, CopyIcon, PlugIcon, PlusIcon, ServerIcon, SlidersIcon, TrashIcon } from "./icons";

export type SettingsSection = "providers" | "gateway" | "connect" | "skills";

export const SECTIONS: Array<{ id: SettingsSection; label: string; icon: () => ReactElement }> = [
  { id: "providers", label: "Providers", icon: ServerIcon },
  { id: "gateway", label: "Gateway", icon: SlidersIcon },
  { id: "connect", label: "Connect agents", icon: PlugIcon },
  { id: "skills", label: "Skills", icon: BookIcon },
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
    <aside className="sidebar" id="sidebar">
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
        {section === "connect" && <ConnectSection providers={providers} onToast={onToast} />}
        {section === "skills" && <SkillsPanel onToast={onToast} />}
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
                    {provider.api_key_source && <> · {keySourceLabel(provider.api_key_source)}</>}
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

/** Clipboard API first; a hidden textarea where a webview refuses it. */
async function copyText(text: string): Promise<void> {
  try {
    await navigator.clipboard.writeText(text);
    return;
  } catch {
    const area = document.createElement("textarea");
    area.value = text;
    area.setAttribute("readonly", "");
    area.style.position = "fixed";
    area.style.opacity = "0";
    document.body.appendChild(area);
    area.select();
    const ok = document.execCommand("copy");
    area.remove();
    if (!ok) throw new Error("copy refused");
  }
}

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
              await copyText(text);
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

type SkillFormat = "skill" | "agents" | "prompt";

const SKILL_FILES: Record<SkillFormat, string> = {
  skill: "SKILL.md",
  agents: "AGENTS.md",
  prompt: "subagent-gateway-prompt.md",
};

/** Where the skill goes in each harness; `install` is its `subagent install-skill --harness` id. */
const HARNESSES: Array<{ id: string; label: string; format: SkillFormat; where: string; install?: string }> = [
  { id: "claude", label: "Claude Code", format: "skill", install: "claude", where: "A skill: ~/.claude/skills/subagent-gateway/SKILL.md, or paste it into the chat." },
  { id: "codex", label: "Codex", format: "agents", install: "codex", where: "Append to AGENTS.md in the repo (or ~/.codex/AGENTS.md), or install it as a skill." },
  { id: "gemini", label: "Gemini CLI", format: "agents", install: "gemini", where: "Append to GEMINI.md in the repo (or ~/.gemini/GEMINI.md), or install it as a skill." },
  { id: "cursor", label: "Cursor", format: "agents", install: "cursor", where: "Append to AGENTS.md in the project root, or install it as a skill." },
  { id: "antigravity", label: "Antigravity", format: "skill", install: "antigravity", where: "A skill folder named subagent-gateway holding this SKILL.md." },
  { id: "opencode", label: "OpenCode", format: "agents", install: "opencode", where: "Append to AGENTS.md in the repo (or ~/.config/opencode/AGENTS.md), or install it as a skill." },
  { id: "any", label: "Any agent", format: "prompt", where: "Paste it into the agent's system prompt or first message." },
];

function useFlash(): [boolean, () => void] {
  const [on, setOn] = useState(false);
  return [on, () => {
    setOn(true);
    window.setTimeout(() => setOn(false), 1500);
  }];
}

function SkillCard({ providers, onToast }: { providers: Provider[]; onToast: (message: string) => void }) {
  const [copied, flashCopied] = useFlash();
  const [copiedVariant, flashVariant] = useFlash();
  const [harness, setHarness] = useState(HARNESSES[0]);
  const [preview, setPreview] = useState<{ format: SkillFormat; text: string } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const latest = useRef(0);

  // The skill carries the live catalog: fetch it again whenever the harness
  // (its format) or the provider list changes, and drop answers that arrive
  // after a newer request, so the preview never shows one format under another's name.
  const load = useCallback(async () => {
    const request = ++latest.current;
    setPreview(null);
    setError(null);
    try {
      const text = await api.skill(harness.format);
      if (request === latest.current) setPreview({ format: harness.format, text });
    } catch (err) {
      if (request === latest.current) setError(err instanceof Error ? err.message : String(err));
    }
  }, [harness.format]);
  // Keyed on what the skill shows, not the array's identity, which changes on every refresh.
  const catalogKey = providers.map((p) => `${p.name}:${p.default_model ?? ""}:${p.models.length}:${p.api_key_warning ?? ""}`).join("|");
  useEffect(() => {
    void load();
  }, [load, catalogKey]);

  // Copy always asks the gateway again: a copy made now must list today's models.
  const copy = async (format: SkillFormat, done: () => void, where: string) => {
    try {
      await copyText(await api.skill(format));
      done();
      onToast(`Skill copied · paste it into ${where}`);
    } catch (err) {
      onToast(`Copy failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  };

  const download = () => {
    if (!preview) return;
    const link = document.createElement("a");
    link.href = URL.createObjectURL(new Blob([preview.text], { type: "text/markdown;charset=utf-8" }));
    link.download = SKILL_FILES[preview.format];
    document.body.appendChild(link);
    link.click();
    link.remove();
    window.setTimeout(() => URL.revokeObjectURL(link.href), 1000);
    onToast(`${SKILL_FILES[preview.format]} downloaded`);
  };

  const file = SKILL_FILES[harness.format];
  const count = `${providers.length} provider${providers.length === 1 ? "" : "s"}`;

  return (
    <section className="st-card st-skill">
      <div className="st-skill-hero">
        <div>
          <h3>Copy the skill</h3>
          <p className="st-sub">
            Paste it into any other agent (Claude Code, Codex, Gemini CLI, Cursor, Antigravity, OpenCode) as a skill, in AGENTS.md, or straight into the chat. It teaches the agent this gateway, its {count} and their models, and how to run, wait for and review jobs. Your token and API keys are never in it.
          </p>
        </div>
        <button className="st-btn st-btn-primary st-skill-copy" onClick={() => void copy("skill", flashCopied, "any harness")} aria-label="Copy skill">
          {copied ? <CheckIcon /> : <CopyIcon />} {copied ? "Copied" : "Copy skill"}
        </button>
      </div>

      <details className="st-skill-more">
        <summary>More ways to add it: per harness, download, install, preview</summary>
        <div className="st-skill-body">
          <div className="st-seg" role="group" aria-label="Harness">
            {HARNESSES.map((h) => (
              <button key={h.id} className={harness.id === h.id ? "on" : ""} aria-pressed={harness.id === h.id} onClick={() => setHarness(h)}>
                {h.label}
              </button>
            ))}
          </div>
          <span className="st-help">{harness.where}</span>

          <div className="st-row-gap">
            <button className="st-btn" onClick={() => void copy(harness.format, flashVariant, harness.label)} aria-label={`Copy ${file}`}>
              {copiedVariant ? <CheckIcon /> : <CopyIcon />} {copiedVariant ? "Copied" : `Copy ${file}`}
            </button>
            <button className="st-btn" onClick={download} disabled={!preview}>
              Download {file}
            </button>
          </div>

          {harness.install && (
            <Snippet
              title={`install for ${harness.label} (writes its skills folder; gateway restarts keep it)`}
              text={`subagent install-skill --live --harness ${harness.install} --url ${window.location.origin}`}
              onToast={onToast}
            />
          )}

          {error && <div className="st-banner bad">{error}</div>}
          <div className="st-snippet">
            <div className="st-snippet-head">
              <span>{preview ? `${SKILL_FILES[preview.format]} · ${preview.text.split("\n").length} lines · ${count}` : "loading…"}</span>
              <button className="st-btn st-btn-ghost" onClick={() => void load()} title="Fetch again from the gateway">
                Refresh
              </button>
            </div>
            <pre className="st-skill-preview" aria-label="Skill preview">{preview?.text ?? ""}</pre>
          </div>
        </div>
      </details>
    </section>
  );
}

function ConnectSection({ providers, onToast }: { providers: Provider[]; onToast: (message: string) => void }) {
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
        <p>Any harness can hand work to the gateway: Claude Code, Codex, Gemini CLI, Cursor, Antigravity, OpenCode. Copy the skill below, or wire up MCP, the CLI or HTTP by hand.</p>
      </header>
      <SkillCard providers={providers} onToast={onToast} />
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

/** Where a provider's key lives, in a few words. Never the key itself. */
function keySourceLabel(source: string): string {
  if (source.startsWith("env:")) return `key from $${source.slice(4)}`;
  if (source === "keyring") return "key in Credential Manager";
  if (source === "file") return "key in plain text";
  return `key from ${source}`;
}
