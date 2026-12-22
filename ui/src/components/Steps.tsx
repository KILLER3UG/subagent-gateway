import { useState } from "react";
import type { ReactNode } from "react";
import { spanText, toolFailed, toolText } from "../board";
import { commandOutput, editsOf, flatText, stepNote } from "../transcript";
import type { DiffLine, Thought, ToolCall } from "../transcript";
import { BookIcon, ChevronRightIcon, FileIcon, FolderIcon, GlobeIcon, PencilIcon, SearchIcon, TerminalIcon, ToolIcon } from "./icons";
import Prose from "./Prose";
import Pulse from "./Pulse";
import StateIcon from "./StateIcon";

/** Long runs show their latest steps first; the rest are one click away. */
const STEPS_SHOWN = 10;
/** Reasoning this short is shown whole. */
const SHORT_THOUGHT = 220;

const ICONS: Record<string, () => ReactNode> = {
  read_file: FileIcon,
  write_file: PencilIcon,
  edit_file: PencilIcon,
  list_dir: FolderIcon,
  search_files: SearchIcon,
  web_fetch: GlobeIcon,
  run_command: TerminalIcon,
  load_skill: BookIcon,
};

const Chevron = ({ open }: { open: boolean }) => (
  <span className={`chevron ${open ? "open" : ""}`}>
    <ChevronRightIcon />
  </span>
);

function ThoughtStep({ step }: { step: Thought }) {
  const [open, setOpen] = useState(false);
  const label = step.ms >= 1000 ? `Thought for ${spanText(step.ms)}` : "Thought";
  if (!step.text) {
    return (
      <li className="step step-thought">
        <span className="step-icon">
          <StateIcon state="done" />
        </span>
        <div className="step-head" title="This provider does not share its reasoning.">
          <span className="step-text">{label}</span>
          <span className="step-note">reasoning not shared</span>
        </div>
      </li>
    );
  }
  const long = step.text.length > SHORT_THOUGHT || step.text.includes("\n");
  return (
    <li className="step step-thought">
      <span className="step-icon">
        <StateIcon state="done" />
      </span>
      {long ? (
        <button className="step-head" onClick={() => setOpen(!open)} aria-expanded={open}>
          <span className="step-text">{label}</span>
          <Chevron open={open} />
        </button>
      ) : (
        <div className="step-head">
          <span className="step-text">{label}</span>
        </div>
      )}
      {long && !open ? (
        <p className="thought clamped">{flatText(step.text)}</p>
      ) : (
        <div className="thought">
          <Prose text={step.text} breaks />
        </div>
      )}
    </li>
  );
}

function Edit({ lines }: { lines: DiffLine[] }) {
  return (
    <div className="edit" role="group" aria-label="Change">
      {lines.map((line, index) => (
        <div key={index} className={line.sign === "+" ? "edit-add" : line.sign === "-" ? "edit-del" : ""}>
          <span>{line.sign}</span>
          <code>{line.text}</code>
        </div>
      ))}
    </div>
  );
}

function ToolDetail({ step }: { step: ToolCall }) {
  const output = step.output ?? "";
  const edits = editsOf(step);
  if (edits.length > 0) {
    return (
      <>
        {edits.map((lines, index) => (
          <Edit key={index} lines={lines} />
        ))}
        {toolFailed(output) && <pre className="step-output bad">{output.trim()}</pre>}
      </>
    );
  }
  if (step.name === "run_command") {
    return (
      <pre className="step-output">
        <b>$ {String(step.args.command ?? "")}</b>
        {step.output !== undefined && `\n${commandOutput(output).body.trim() || "(no output)"}`}
      </pre>
    );
  }
  // Options the one-line summary leaves out, such as a glob or a line range.
  const more = Object.entries(step.args).length > 1;
  return (
    <>
      {more && <pre className="step-output step-input">{JSON.stringify(step.args, null, 2)}</pre>}
      {step.output !== undefined && <pre className="step-output">{output.trim() || "(no output)"}</pre>}
    </>
  );
}

function ToolStep({ step, live }: { step: ToolCall; live: boolean }) {
  const [open, setOpen] = useState(false);
  const waiting = step.output === undefined;
  const note = stepNote(step);
  const failed = !waiting && note !== "interrupted" && toolFailed(step.output ?? "");
  const { verb, target } = toolText(step.name, step.args, waiting && live);
  const Icon = ICONS[step.name] ?? ToolIcon;
  return (
    <li className={`step ${failed ? "failed" : ""}`}>
      <span className="step-icon">{waiting && live ? <Pulse busy="tool" size={18} /> : <Icon />}</span>
      <button className="step-head" onClick={() => setOpen(!open)} aria-expanded={open}>
        <span className="step-text">
          {verb} {target && <code>{target}</code>}
        </span>
        <span className="step-note">
          {waiting && !live ? "no result" : note}
        </span>
        {step.ms !== undefined && step.ms >= 1000 && <span className="step-note">{spanText(step.ms)}</span>}
        <Chevron open={open} />
      </button>
      {open && (
        <div className="step-detail">
          <ToolDetail step={step} />
        </div>
      )}
    </li>
  );
}

export default function Steps({ steps, live, children }: { steps: Array<Thought | ToolCall>; live: boolean; children?: ReactNode }) {
  const [all, setAll] = useState(false);
  const hidden = all ? 0 : Math.max(0, steps.length - STEPS_SHOWN);
  return (
    <div className="work">
      {hidden > 0 && (
        <button className="st-link" onClick={() => setAll(true)}>
          Show {hidden} earlier step{hidden === 1 ? "" : "s"}
        </button>
      )}
      <ol className="steps">
        {steps
          .slice(hidden)
          .map((step) =>
            step.kind === "thought" ? <ThoughtStep key={step.key} step={step} /> : <ToolStep key={step.key} step={step} live={live} />,
          )}
        {children}
      </ol>
    </div>
  );
}
