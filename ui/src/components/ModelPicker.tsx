import { useEffect, useMemo, useRef, useState } from "react";
import { CloseIcon, SearchIcon } from "./icons";

interface Props {
  providerName: string;
  available: string[];
  selected: string[];
  onCancel: () => void;
  onApply: (models: string[]) => void;
}

/** Choose which of a provider's listed models make up its catalog. */
export default function ModelPicker({ providerName, available, selected, onCancel, onApply }: Props) {
  // Models already in the catalog stay listed even if the server no longer reports them.
  const all = useMemo(() => {
    const extra = selected.filter((m) => !available.includes(m));
    return [...extra, ...available];
  }, [available, selected]);
  const [checked, setChecked] = useState<Set<string>>(() => new Set(selected));
  const [query, setQuery] = useState("");
  const [onlyChecked, setOnlyChecked] = useState(false);
  const filterRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    filterRef.current?.focus();
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onCancel();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onCancel]);

  const shown = all.filter(
    (model) =>
      (!onlyChecked || checked.has(model)) && model.toLowerCase().includes(query.trim().toLowerCase()),
  );
  const allShownChecked = shown.length > 0 && shown.every((m) => checked.has(m));

  const toggle = (model: string) =>
    setChecked((previous) => {
      const next = new Set(previous);
      if (next.has(model)) next.delete(model);
      else next.add(model);
      return next;
    });

  const toggleShown = () =>
    setChecked((previous) => {
      const next = new Set(previous);
      for (const model of shown) {
        if (allShownChecked) next.delete(model);
        else next.add(model);
      }
      return next;
    });

  return (
    <div className="st-modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onCancel()}>
      <div className="st-modal" role="dialog" aria-modal="true" aria-labelledby="picker-title">
        <header className="st-modal-head">
          <div>
            <h3 id="picker-title">Choose models · {providerName || "new provider"}</h3>
            <p>Checked models are the ones agents can ask this provider for.</p>
          </div>
          <button className="st-icon-btn" onClick={onCancel} aria-label="Close">
            <CloseIcon />
          </button>
        </header>

        <div className="st-picker-tools">
          <label className="st-search">
            <SearchIcon />
            <input
              ref={filterRef}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Filter models"
              aria-label="Filter models"
            />
          </label>
          <button className="st-btn" onClick={toggleShown} disabled={shown.length === 0}>
            {allShownChecked ? "Clear" : "Select"} {query || onlyChecked ? "shown" : "all"} ({shown.length})
          </button>
        </div>
        <div className="st-picker-bar">
          <div className="st-chips" role="tablist">
            <button role="tab" aria-selected={!onlyChecked} className={!onlyChecked ? "on" : ""} onClick={() => setOnlyChecked(false)}>
              All
            </button>
            <button role="tab" aria-selected={onlyChecked} className={onlyChecked ? "on" : ""} onClick={() => setOnlyChecked(true)}>
              Checked
            </button>
          </div>
          <span className="st-mono-muted">
            {shown.length} shown · {checked.size} checked
          </span>
        </div>

        <ul className="st-picker-list">
          {shown.map((model) => (
            <li key={model}>
              <label className={`st-picker-row ${checked.has(model) ? "on" : ""}`}>
                <input type="checkbox" checked={checked.has(model)} onChange={() => toggle(model)} />
                <span className="st-picker-id">{model}</span>
                {!available.includes(model) && <span className="st-tag">not listed</span>}
              </label>
            </li>
          ))}
          {shown.length === 0 && <li className="st-picker-empty">No models match “{query}”.</li>}
        </ul>

        <footer className="st-modal-foot">
          <span className="st-mono-muted">Defaults and order are kept for models that stay checked.</span>
          <div className="st-row-gap">
            <button className="st-btn" onClick={onCancel}>
              Cancel
            </button>
            <button
              className="st-btn st-btn-primary"
              onClick={() =>
                onApply([
                  ...selected.filter((model) => checked.has(model)),
                  ...available.filter((model) => checked.has(model) && !selected.includes(model)),
                ])
              }
            >
              Update list ({checked.size})
            </button>
          </div>
        </footer>
      </div>
    </div>
  );
}
