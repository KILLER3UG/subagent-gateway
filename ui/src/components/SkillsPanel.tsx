import { useCallback, useEffect, useState } from "react";
import { api } from "../api";
import { ago } from "../format";
import type { Skill, SkillInfo } from "../types";
import { PlusIcon, TrashIcon } from "./icons";

/** Settings → Skills: the saved skills agents can pass to subagents by name. */
export default function SkillsPanel({ onToast }: { onToast: (message: string) => void }) {
  const [skills, setSkills] = useState<SkillInfo[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);
  const [open, setOpen] = useState<Skill | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);

  const reload = useCallback(async () => {
    try {
      setSkills(await api.skills());
      setLoadError(null);
    } catch (err) {
      setLoadError(err instanceof Error ? err.message : String(err));
    }
  }, []);

  useEffect(() => {
    void reload();
  }, [reload]);

  const view = async (name: string) => {
    if (open?.name === name) {
      setOpen(null);
      return;
    }
    try {
      setOpen(await api.getSkill(name));
    } catch (err) {
      onToast(err instanceof Error ? err.message : String(err));
    }
  };

  const remove = async (name: string) => {
    try {
      await api.deleteSkill(name);
      if (open?.name === name) setOpen(null);
      await reload();
      onToast(`Skill ${name} removed`);
    } catch (err) {
      onToast(err instanceof Error ? err.message : String(err));
    }
    setConfirmDelete(null);
  };

  const now = Date.now();
  return (
    <>
      <header className="st-head">
        <h1>Skills</h1>
        <p>
          Instructions an agent can hand to its subagents. Save one here and an agent passes it by name (
          <code>subagent run --skill name</code>), or it sends a SKILL.md inline. Skills are guidance only: they grant no
          tool or permission.
        </p>
      </header>

      <section className="st-group">
        <div className="st-group-head">
          <div>
            <h2>Saved skills</h2>
            <span className="st-sub">
              {skills === null ? "Loading…" : skills.length === 0 ? "None yet" : `${skills.length} saved`}
            </span>
          </div>
        </div>
        {loadError && <div className="st-prov-warn">{loadError}</div>}

        <ul className="st-list">
          {(skills ?? []).map((skill) => {
            const asking = confirmDelete === skill.name;
            return (
              <li key={skill.name} className="st-prov st-lib-row">
                <div className="st-prov-main">
                  <div className="st-prov-title">
                    <span className="st-prov-name">{skill.name}</span>
                    <span className="st-tag">{(skill.bytes / 1024).toFixed(1)} KiB</span>
                  </div>
                  <div className="st-prov-meta">
                    {skill.description}
                    {skill.updated_at && <> · saved {ago(skill.updated_at, now)}</>}
                  </div>
                  {open?.name === skill.name && (
                    <pre className="st-lib-text" aria-label={`${skill.name} text`}>
                      {open.content}
                    </pre>
                  )}
                </div>
                {asking ? (
                  <div className="st-row-gap st-confirm">
                    <span>Remove {skill.name}? Jobs that used it keep their copy.</span>
                    <button className="st-btn" onClick={() => setConfirmDelete(null)}>
                      Keep
                    </button>
                    <button className="st-btn st-btn-danger" onClick={() => void remove(skill.name)}>
                      Remove
                    </button>
                  </div>
                ) : (
                  <div className="st-row-gap">
                    <button className="st-btn" onClick={() => void view(skill.name)}>
                      {open?.name === skill.name ? "Hide" : "View"}
                    </button>
                    <button
                      className="st-icon-btn"
                      onClick={() => setConfirmDelete(skill.name)}
                      aria-label={`Remove ${skill.name}`}
                      title="Remove"
                    >
                      <TrashIcon />
                    </button>
                  </div>
                )}
              </li>
            );
          })}
          <li>
            {adding ? (
              <AddSkill
                onCancel={() => setAdding(false)}
                onSaved={async (saved) => {
                  setAdding(false);
                  await reload();
                  onToast(`Skill ${saved.name} saved`);
                }}
              />
            ) : (
              <button className="st-add" onClick={() => setAdding(true)}>
                <PlusIcon /> Add skill
              </button>
            )}
          </li>
        </ul>
      </section>
    </>
  );
}

function AddSkill({ onCancel, onSaved }: { onCancel: () => void; onSaved: (saved: SkillInfo) => Promise<void> }) {
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [content, setContent] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const readFile = async (file: File | undefined) => {
    if (!file) return;
    const text = await file.text();
    setContent(text);
    // Like the CLI: the frontmatter's name wins; the file name is the fallback.
    const hasName = /^\uFEFF?---\r?\n(?:(?!---)[^\n]*\n)*?name:\s*\S/.test(text);
    if (!name && !hasName) {
      const stem = file.name
        .replace(/\.md$/i, "")
        .toLowerCase()
        .replace(/[^a-z0-9._-]+/g, "-")
        .replace(/^[^a-z0-9]+/, "");
      if (stem && stem !== "skill") setName(stem);
    }
  };

  const save = async () => {
    setSaving(true);
    setError(null);
    try {
      const saved = await api.saveSkill({
        name: name.trim() || undefined,
        description: description.trim() || undefined,
        content,
      });
      await onSaved(saved);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="st-card st-lib-add">
      <div className="st-card-head">
        <div>
          <h3>Add a skill</h3>
          <p className="st-sub">
            Paste a SKILL.md or pick the file. Name and description come from its frontmatter when you leave them blank.
          </p>
        </div>
        <label className="st-btn">
          Choose file
          <input
            type="file"
            accept=".md,text/markdown,text/plain"
            hidden
            onChange={(event) => void readFile(event.target.files?.[0])}
          />
        </label>
      </div>
      <div className="st-lib-fields">
        <label className="st-field">
          <span className="st-label">Name</span>
          <input
            className="mono"
            value={name}
            placeholder="from frontmatter, e.g. code-review"
            onChange={(event) => setName(event.target.value)}
          />
        </label>
        <label className="st-field">
          <span className="st-label">Description</span>
          <input
            value={description}
            placeholder="from frontmatter: when the subagent should use it"
            onChange={(event) => setDescription(event.target.value)}
          />
        </label>
        <label className="st-field st-span">
          <span className="st-label">SKILL.md</span>
          <textarea
            className="st-lib-input"
            value={content}
            rows={12}
            placeholder={"---\nname: code-review\ndescription: Review a diff for bugs\n---\n\n# Code review\n..."}
            onChange={(event) => setContent(event.target.value)}
          />
        </label>
      </div>
      {error && (
        <p className="st-prov-warn" role="alert">
          {error}
        </p>
      )}
      <div className="st-row-gap">
        <button className="st-btn" onClick={onCancel}>
          Cancel
        </button>
        <button className="st-btn st-btn-primary" disabled={saving || !content.trim()} onClick={() => void save()}>
          {saving ? "Saving…" : "Save skill"}
        </button>
      </div>
    </div>
  );
}
