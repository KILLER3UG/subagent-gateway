// A unified diff (as the gateway's review stores it) drawn with old and new
// line numbers, so a reviewer can find each change in the file.

interface Row {
  kind: "hunk" | "context" | "add" | "del" | "note";
  old: number | null;
  new: number | null;
  text: string;
}

const HUNK = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@(.*)$/;

export function parseDiff(diff: string): Row[] {
  const rows: Row[] = [];
  let oldLine = 0;
  let newLine = 0;
  for (const line of diff.split("\n")) {
    if (line === "") continue;
    const hunk = HUNK.exec(line);
    if (hunk) {
      oldLine = Number(hunk[1]);
      newLine = Number(hunk[2]);
      rows.push({ kind: "hunk", old: null, new: null, text: hunk[3].trim() });
      continue;
    }
    const mark = line[0];
    const text = line.slice(1);
    if (mark === "+") {
      rows.push({ kind: "add", old: null, new: newLine++, text });
    } else if (mark === "-") {
      rows.push({ kind: "del", old: oldLine++, new: null, text });
    } else if (mark === "\\") {
      rows.push({ kind: "note", old: null, new: null, text: line.slice(2) });
    } else if (line.startsWith("...[diff truncated]")) {
      rows.push({ kind: "note", old: null, new: null, text: "diff cut short here" });
    } else {
      rows.push({ kind: "context", old: oldLine++, new: newLine++, text });
    }
  }
  return rows;
}

export function diffStats(diff: string | undefined): { added: number; removed: number } {
  let added = 0;
  let removed = 0;
  for (const row of parseDiff(diff ?? "")) {
    if (row.kind === "add") added++;
    if (row.kind === "del") removed++;
  }
  return { added, removed };
}

export default function DiffView({ diff }: { diff: string }) {
  const rows = parseDiff(diff);
  if (rows.length === 0) {
    return <p className="rv-quiet">The file changed, but no lines did (permissions or line endings).</p>;
  }
  return (
    <div className="rv-diff" role="table" aria-label="Line changes">
      {rows.map((row, index) =>
        row.kind === "hunk" ? (
          <div key={index} className="rv-diff-hunk" role="row">
            <span className="rv-diff-gap">⋯</span>
            <span>{row.text || `from line ${rows[index + 1]?.new ?? rows[index + 1]?.old ?? ""}`}</span>
          </div>
        ) : (
          <div
            key={index}
            className={`rv-diff-row ${row.kind === "note" ? "rv-dnote" : `rv-${row.kind}`}`}
            role="row"
          >
            <span className="rv-ln" aria-label="old line">{row.old ?? ""}</span>
            <span className="rv-ln" aria-label="new line">{row.new ?? ""}</span>
            <span className="rv-sign" aria-hidden>
              {row.kind === "add" ? "+" : row.kind === "del" ? "−" : ""}
            </span>
            <code className="rv-code">{row.text || " "}</code>
          </div>
        ),
      )}
    </div>
  );
}
