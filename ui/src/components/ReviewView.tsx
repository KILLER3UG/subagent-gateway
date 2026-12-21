import { useEffect, useMemo, useState } from "react";
import { api } from "../api";
import { ago, firstLine, middlePath } from "../format";
import type {
  ChangeSource,
  CommandRun,
  FileChange,
  Job,
  JobReview,
  ReviewRound,
  ReviewSummary,
} from "../types";
import DiffView, { diffStats } from "./DiffView";

interface Props {
  summaries: ReviewSummary[];
  /** Jobs still working: shown so the queue says what is coming. */
  active: Job[];
  now: number;
  /** Bumped by the parent whenever a job or review event arrives. */
  version: number;
  onOpenTranscript: (id: string) => void;
  onDecided: () => void;
}

// ---------------------------------------------------------------------------
// Queue
// ---------------------------------------------------------------------------

function QueueRow({
  summary,
  selected,
  now,
  onSelect,
}: {
  summary: ReviewSummary;
  selected: boolean;
  now: number;
  onSelect: () => void;
}) {
  const { job } = summary;
  const flags = summary.concerns.length;
  return (
    <li>
      <button
        className={`rv-qrow ${selected ? "selected" : ""}`}
        onClick={onSelect}
        aria-current={selected ? "true" : undefined}
      >
        <span className={`rv-qstate rv-state-${job.review}`} aria-hidden />
        <span className="rv-qbody">
          <span className="rv-qtask">{firstLine(job.task, 120)}</span>
          <span className="rv-qmeta">
            <span>{job.label ?? job.source ?? "api"}</span>
            <span className="rv-qtime">{ago(job.finished_at ?? job.created_at, now)}</span>
          </span>
          <span className="rv-qchips">
            {flags > 0 && (
              <span className="rv-chip rv-chip-flag">
                {flags} red flag{flags === 1 ? "" : "s"}
              </span>
            )}
            {job.status === "failed" && <span className="rv-chip rv-chip-bad">run failed</span>}
            <span className="rv-chip">
              {summary.files} file{summary.files === 1 ? "" : "s"}
            </span>
            {summary.commands > 0 && (
              <span className={`rv-chip ${summary.failing_commands ? "rv-chip-bad" : ""}`}>
                {summary.failing_commands
                  ? `${summary.failing_commands} of ${summary.commands} commands failed`
                  : `${summary.commands} command${summary.commands === 1 ? "" : "s"} passed`}
              </span>
            )}
            {summary.rounds > 1 && <span className="rv-chip">run {summary.round}</span>}
          </span>
        </span>
      </button>
    </li>
  );
}

// ---------------------------------------------------------------------------
// Report pieces
// ---------------------------------------------------------------------------

const SOURCE_NOTE: Record<ChangeSource, string | null> = {
  subagent: null,
  changed_after: "changed again after the subagent wrote it",
  unverified: "not written by its file tools",
  outside: "changed by someone else",
};

const CHANGE_MARK = { created: "A", modified: "M", deleted: "D" } as const;

function FileRow({ file, stray, open, onToggle }: {
  file: FileChange;
  stray: boolean;
  open: boolean;
  onToggle: () => void;
}) {
  const stats = diffStats(file.diff);
  const note = stray ? "looks like a leftover scratch file" : SOURCE_NOTE[file.source];
  const warn = stray || file.source === "changed_after";
  return (
    <li className={`rv-file ${open ? "open" : ""}`}>
      <button className="rv-file-head" onClick={onToggle} aria-expanded={open}>
        <span className={`rv-mark rv-mark-${file.change}`} title={file.change}>
          {CHANGE_MARK[file.change]}
        </span>
        <span className="rv-path">{file.path}</span>
        {note && <span className={`rv-tag ${warn ? "rv-tag-warn" : ""}`}>{note}</span>}
        <span className="rv-stats">
          {file.diff ? (
            <>
              <span className="rv-plus">+{stats.added}</span>
              <span className="rv-minus">−{stats.removed}</span>
            </>
          ) : (
            <span className="rv-quiet">{file.no_diff ?? "no diff"}</span>
          )}
        </span>
        <span className={`chevron ${open ? "open" : ""}`} aria-hidden>
          ›
        </span>
      </button>
      {open &&
        (file.diff !== undefined ? (
          <DiffView diff={file.diff} />
        ) : (
          <p className="rv-quiet rv-nodiff">No line diff: {file.no_diff ?? "not available"}.</p>
        ))}
    </li>
  );
}

function CommandRow({ run }: { run: CommandRun }) {
  const passed = run.exit_code === 0;
  const [open, setOpen] = useState(!passed);
  return (
    <li className={`rv-cmd ${passed ? "" : "failed"}`}>
      <button className="rv-cmd-head" onClick={() => setOpen((value) => !value)} aria-expanded={open}>
        <span className={`rv-exit ${passed ? "ok" : "bad"}`}>
          {run.exit_code === null ? "no exit code" : `exit ${run.exit_code}`}
        </span>
        <code className="rv-cmd-text">{run.command}</code>
        {run.cwd && <span className="rv-quiet">in {run.cwd}</span>}
        <span className={`chevron ${open ? "open" : ""}`} aria-hidden>
          ›
        </span>
      </button>
      {open && <pre className="rv-cmd-out">{run.output.trim() || "(no output)"}</pre>}
    </li>
  );
}

function Section({ title, count, children }: { title: string; count?: number; children: React.ReactNode }) {
  return (
    <section className="rv-section">
      <h3>
        {title}
        {count !== undefined && <span className="rv-count">{count}</span>}
      </h3>
      {children}
    </section>
  );
}

/** Flags from earlier runs since the last accepted one. The server already
 *  drops a failing command once a later run passes it. */
function openEarlier(rounds: ReviewRound[], shown: ReviewRound): Array<{ round: number; concern: string }> {
  const index = rounds.indexOf(shown);
  if (index !== rounds.length - 1) return [];
  const lastAccepted = rounds.map((round) => round.state).lastIndexOf("accepted");
  return rounds
    .slice(lastAccepted + 1, index)
    .flatMap((round) => round.concerns.map((concern) => ({ round: round.round, concern })));
}

function RoundReport({ round, earlier }: { round: ReviewRound; earlier: Array<{ round: number; concern: string }> }) {
  const { report } = round;
  const [openFiles, setOpenFiles] = useState<Record<string, boolean>>({});
  // Small changes open by default; big ones wait to be asked for.
  useEffect(() => {
    const initial: Record<string, boolean> = {};
    const small = report.files.length <= 4;
    for (const file of report.files) initial[file.path] = small && !!file.diff;
    setOpenFiles(initial);
  }, [round.round, report.files]);

  const toggle = (path: string) => setOpenFiles((previous) => ({ ...previous, [path]: !previous[path] }));
  const allOpen = report.files.length > 0 && report.files.every((file) => openFiles[file.path]);

  return (
    <>
      {round.concerns.length + earlier.length > 0 ? (
        <div className="rv-flags" role="alert">
          <h3>
            {round.concerns.length + earlier.length} red flag
            {round.concerns.length + earlier.length === 1 ? "" : "s"} to check before accepting
          </h3>
          <ul>
            {round.concerns.map((concern, index) => (
              <li key={`${index}:${concern}`}>{concern}</li>
            ))}
            {earlier.map(({ round: from, concern }, index) => (
              <li key={`${from}:${index}:${concern}`}>
                {concern} <span className="rv-from">still open from run {from}</span>
              </li>
            ))}
          </ul>
        </div>
      ) : (
        <p className="rv-clear">No red flags in what the gateway saw. Still read the diffs.</p>
      )}

      <ul className="rv-facts">
        <li className={report.outcome === "done" ? "" : "bad"}>
          The run {report.outcome === "done" ? "finished" : `ended ${report.outcome}`}
          {report.final_answer ? " with a final answer." : " without a final answer."}
        </li>
        {report.shared_workspace && (
          <li className="warn">Another job used this folder during the run; some changes may be its own.</li>
        )}
        {report.file_gaps.map((gap) => (
          <li key={gap} className="warn">
            The file list may be incomplete: {gap}.
          </li>
        ))}
        {report.skipped_dirs.length > 0 && (
          <li>Not checked for changes: {report.skipped_dirs.join(", ")}.</li>
        )}
      </ul>

      <Section title="Files changed" count={report.files.length}>
        {report.files.length === 0 ? (
          <p className="rv-quiet">The run changed no files.</p>
        ) : (
          <>
            {report.files.length > 1 && (
              <button
                className="rv-link"
                onClick={() =>
                  setOpenFiles(Object.fromEntries(report.files.map((file) => [file.path, !allOpen])))
                }
              >
                {allOpen ? "Collapse all diffs" : "Expand all diffs"}
              </button>
            )}
            <ul className="rv-files">
              {report.files.map((file) => (
                <FileRow
                  key={file.path}
                  file={file}
                  stray={round.stray_files.includes(file.path)}
                  open={!!openFiles[file.path]}
                  onToggle={() => toggle(file.path)}
                />
              ))}
            </ul>
          </>
        )}
      </Section>

      <Section title="Commands run" count={report.commands_visible ? report.commands.length : undefined}>
        {!report.commands_visible ? (
          <p className="rv-quiet">This is a CLI agent: it runs its own commands, which the gateway cannot see.</p>
        ) : report.commands.length === 0 ? (
          <p className="rv-quiet">The run ran no commands.</p>
        ) : (
          <ul className="rv-cmds">
            {report.commands.map((run, index) => (
              <CommandRow key={index} run={run} />
            ))}
          </ul>
        )}
      </Section>

      {report.outside_changes.length > 0 && (
        <Section title="Changed outside this job" count={report.outside_changes.length}>
          <p className="rv-quiet">
            These changed while the job ran, but not through anything it did. They are not part of its work.
          </p>
          <ul className="rv-outside">
            {report.outside_changes.map((file) => (
              <li key={file.path}>
                <span className={`rv-mark rv-mark-${file.change}`}>{CHANGE_MARK[file.change]}</span>
                <span className="rv-path">{file.path}</span>
              </li>
            ))}
          </ul>
        </Section>
      )}
    </>
  );
}

// ---------------------------------------------------------------------------
// Verdict
// ---------------------------------------------------------------------------

function VerdictDock({ jobId, onDecided }: { jobId: string; onDecided: (message: string) => void }) {
  const [key, setKey] = useState("");
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setKey("");
    setNote("");
    setError(null);
  }, [jobId]);

  const decide = async (decision: "accept" | "reject", retry = false) => {
    setBusy(true);
    setError(null);
    try {
      await api.decide(jobId, { decision, key: key.trim(), note: note.trim() || undefined, retry });
      setKey("");
      setNote("");
      onDecided(
        decision === "accept"
          ? "Accepted."
          : retry
            ? "Rejected and sent back. The subagent is working on another attempt."
            : "Rejected.",
      );
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(false);
    }
  };

  const noKey = key.trim() === "";
  const noNote = note.trim() === "";
  return (
    <form className="rv-dock" onSubmit={(event) => event.preventDefault()}>
      <div className="rv-dock-fields">
        <label className="rv-field rv-field-key">
          <span>Review key</span>
          <input
            type="password"
            autoComplete="off"
            spellCheck={false}
            value={key}
            onChange={(event) => setKey(event.target.value)}
            placeholder="printed by subagent run"
          />
        </label>
        <label className="rv-field rv-field-note">
          <span>Note {noNote ? "(needed to reject)" : ""}</span>
          <textarea
            rows={2}
            value={note}
            onChange={(event) => setNote(event.target.value)}
            placeholder="What is wrong, or anything worth recording"
          />
        </label>
      </div>
      <div className="rv-dock-actions">
        {error && (
          <p className="rv-dock-error" role="alert">
            {error}
          </p>
        )}
        <button className="rv-btn rv-btn-reject" disabled={busy || noKey || noNote} onClick={() => void decide("reject")}>
          Reject
        </button>
        <button
          className="rv-btn rv-btn-retry"
          disabled={busy || noKey || noNote}
          onClick={() => void decide("reject", true)}
          title="Reject, and send the note back to the subagent as its next task"
        >
          Reject and send back
        </button>
        <button className="rv-btn rv-btn-accept" disabled={busy || noKey} onClick={() => void decide("accept")}>
          Accept
        </button>
      </div>
    </form>
  );
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

export default function ReviewView({ summaries, active, now, version, onOpenTranscript, onDecided }: Props) {
  const pending = useMemo(
    () => summaries.filter((item) => item.job.review === "pending" && !["running", "queued"].includes(item.job.status)),
    [summaries],
  );
  const decided = useMemo(() => summaries.filter((item) => item.job.review !== "pending").slice(0, 12), [summaries]);

  const [selected, setSelected] = useState<string | null>(null);
  const [review, setReview] = useState<JobReview | null>(null);
  const [roundIndex, setRoundIndex] = useState<number | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);

  // Keep a selection: the first pending job, unless the user picked one.
  const current = selected ?? pending[0]?.job.id ?? null;
  const job = summaries.find((item) => item.job.id === current)?.job ?? active.find((item) => item.id === current);

  useEffect(() => {
    if (!current) {
      setReview(null);
      return;
    }
    let live = true;
    api
      .review(current)
      .then((data) => {
        if (!live) return;
        setReview(data);
        setLoadError(null);
      })
      .catch((failure: unknown) => {
        if (live) setLoadError(failure instanceof Error ? failure.message : String(failure));
      });
    return () => {
      live = false;
    };
  }, [current, version]);

  useEffect(() => {
    setRoundIndex(null);
    setNotice(null);
  }, [current]);

  // A new run's report replaces the "sent back" notice.
  const roundCount = review?.job_id === current ? review.rounds.length : 0;
  useEffect(() => {
    setNotice(null);
    setRoundIndex(null);
  }, [roundCount]);

  const rounds = review?.job_id === current ? review.rounds : [];
  const shown = rounds[roundIndex ?? rounds.length - 1];
  const latest = shown && shown === rounds[rounds.length - 1];
  const running = job ? ["running", "queued"].includes(job.status) : false;
  const canDecide = latest && shown.state === "pending" && !running;

  return (
    <div className="rv">
      <aside className="rv-queue" aria-label="Review queue">
        <div className="rv-queue-scroll">
          <h2 className="rv-qtitle">
            Waiting for your review <span className="rv-count">{pending.length}</span>
          </h2>
          {pending.length === 0 ? (
            <p className="rv-qempty">Nothing to review. Finished subagent runs appear here until you accept or reject them.</p>
          ) : (
            <ul className="rv-qlist">
              {pending.map((summary) => (
                <QueueRow
                  key={summary.job.id}
                  summary={summary}
                  selected={summary.job.id === current}
                  now={now}
                  onSelect={() => setSelected(summary.job.id)}
                />
              ))}
            </ul>
          )}

          {active.length > 0 && (
            <>
              <h2 className="rv-qtitle rv-qtitle-sub">
                Still working <span className="rv-count">{active.length}</span>
              </h2>
              <ul className="rv-qlist rv-qlist-quiet">
                {active.map((item) => (
                  <li key={item.id} className="rv-qactive">
                    <span className={`rv-qstate rv-state-${item.status}`} aria-hidden />
                    <span className="rv-qtask">{firstLine(item.task, 80)}</span>
                  </li>
                ))}
              </ul>
            </>
          )}

          {decided.length > 0 && (
            <>
              <h2 className="rv-qtitle rv-qtitle-sub">Decided</h2>
              <ul className="rv-qlist rv-qlist-quiet">
                {decided.map((summary) => (
                  <QueueRow
                    key={summary.job.id}
                    summary={summary}
                    selected={summary.job.id === current}
                    now={now}
                    onSelect={() => setSelected(summary.job.id)}
                  />
                ))}
              </ul>
            </>
          )}
        </div>
      </aside>

      <section className="rv-report" aria-label="Report">
        {!job || !current ? (
          <div className="rv-blank">
            <h2>All caught up</h2>
            <p>When a subagent finishes, its changed files, commands and red flags show up here for you to check.</p>
          </div>
        ) : (
          <>
            <div className="rv-report-scroll">
              <div className="rv-report-inner">
                <header className="rv-head">
                  <div className="rv-head-row">
                    <span className={`pill status-${job.status}`}>
                      <span className="dot" />
                      {job.status}
                    </span>
                    {job.review && (
                      <span className={`rv-verdict rv-verdict-${job.review}`}>
                        {job.review === "pending" ? "awaiting review" : job.review}
                      </span>
                    )}
                    <button className="rv-link rv-head-link" onClick={() => onOpenTranscript(job.id)}>
                      Open transcript
                    </button>
                  </div>
                  <h2 className="rv-task">{firstLine(job.task, 200)}</h2>
                  {job.task.trim().includes("\n") && (
                    <details className="rv-fulltask">
                      <summary>Full task</summary>
                      <pre>{job.task}</pre>
                    </details>
                  )}
                  <p className="rv-sub">
                    {job.label ?? job.source ?? "api"} ran this on <b>{job.provider}/{job.model}</b> in{" "}
                    <span className="rv-mono" title={job.workspace}>
                      {middlePath(job.workspace, 60)}
                    </span>
                    , finished {ago(job.finished_at, now) || "not yet"}.
                  </p>
                  {job.error && <pre className="rv-joberror">{job.error}</pre>}
                </header>

                {notice && <p className="rv-notice" role="status">{notice}</p>}
                {loadError && <p className="rv-dock-error">Could not load the report: {loadError}</p>}

                {rounds.length > 1 && (
                  <nav className="rv-rounds" aria-label="Runs of this job">
                    {rounds.map((round, index) => (
                      <button
                        key={round.round}
                        className={`rv-round ${round === shown ? "active" : ""}`}
                        onClick={() => setRoundIndex(index)}
                      >
                        Run {round.round}
                        <span className={`rv-round-state rv-state-text-${round.state}`}>{round.state}</span>
                      </button>
                    ))}
                  </nav>
                )}
                {shown?.note && (
                  <blockquote className="rv-note">
                    <span>Reviewer note on run {shown.round}</span>
                    {shown.note}
                  </blockquote>
                )}

                {running && (
                  <p className="rv-notice">
                    The subagent is working on another attempt. Its report will appear here when it finishes.
                  </p>
                )}
                {shown ? <RoundReport round={shown} earlier={openEarlier(rounds, shown)} /> : !loadError && <p className="rv-quiet">Loading the report…</p>}
              </div>
            </div>
            {canDecide && (
              <VerdictDock
                jobId={job.id}
                onDecided={(message) => {
                  // Stay on this job so the confirmation stays in view.
                  setSelected(job.id);
                  setNotice(message);
                  onDecided();
                }}
              />
            )}
          </>
        )}
      </section>
    </div>
  );
}
