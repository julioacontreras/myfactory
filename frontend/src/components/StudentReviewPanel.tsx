// Student supervised mode: work the verifier approved waits here for a
// person, with its diff and the reviewer's verdict. Approving integrates it
// (checked again on main, no AI); rejecting sends it to Claude, who reads the
// note. Afterwards the decision stays visible.
import { useState } from "react";

import { api, type CodeTask } from "../api/client";
import { Button, ErrorText, inputClass } from "./ui";

/** Color of each line of the unified diff. */
function lineClass(line: string): string {
  if (line.startsWith("+++") || line.startsWith("---")) return "text-muted";
  if (line.startsWith("@@")) return "text-link";
  if (line.startsWith("+")) return "bg-ok/10 text-ok";
  if (line.startsWith("-")) return "bg-danger/10 text-danger";
  return "text-fg/80";
}

const DECISION: Record<string, string> = {
  approved: "Approved: the Student's work is integrated",
  rejected: "Rejected: Claude codes it",
};

export function StudentReviewPanel({ task, onChanged }: { task: CodeTask; onChanged: () => void }) {
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [showDiff, setShowDiff] = useState(task.status === "awaiting_review");
  const sr = task.student_review;
  if (!sr) return null;
  const waiting = task.status === "awaiting_review";

  const decide = async (approve: boolean) => {
    setBusy(true);
    setError(null);
    try {
      await api.reviewStudentTask(task.id, approve, note.trim());
      onChanged();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <section
      className={`mt-2 space-y-2 rounded-lg border p-3 text-sm ${waiting ? "border-warn/40 bg-warn/5" : "border-line bg-bg/40"}`}
      aria-label={`Student work on task ${task.seq}`}
    >
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <span className="font-semibold">
          Student work <span className="font-mono font-normal text-muted">{sr.version}</span>
        </span>
        <span className="font-mono text-xs text-muted">{sr.path}</span>
      </div>
      <p className="text-xs text-muted">
        Passed build, tests and per-rule tests. Reviewer: <span className="text-fg/90">{sr.review}</span>
      </p>
      {sr.decision && (
        <p className={`text-xs ${sr.decision === "approved" ? "text-ok" : "text-warn"}`}>
          {DECISION[sr.decision] ?? sr.decision}
          {sr.decided_by && ` · ${sr.decided_by}`}
          {sr.note && ` · “${sr.note}”`}
        </p>
      )}
      <button className="text-xs text-link hover:underline" onClick={() => setShowDiff(!showDiff)}>
        {showDiff ? "Hide the diff" : "View the Student's diff"}
      </button>
      {showDiff && (
        <pre className="max-h-96 overflow-auto rounded border border-line bg-bg p-2 font-mono text-xs leading-5">
          {sr.diff.split("\n").map((line, i) => (
            <div key={i} className={lineClass(line)}>
              {line || " "}
            </div>
          ))}
        </pre>
      )}
      {waiting && (
        <div className="space-y-2">
          <textarea
            className={`${inputClass} h-16 text-sm`}
            value={note}
            onChange={(e) => setNote(e.target.value)}
            placeholder="Note (optional). If you reject it, Claude reads it before coding the task."
            aria-label={`Note on the Student's work on task ${task.seq}`}
          />
          <div className="flex flex-wrap gap-2">
            <Button disabled={busy} onClick={() => decide(true)}>
              Approve and integrate
            </Button>
            <Button variant="secondary" disabled={busy} onClick={() => decide(false)}>
              Reject: let Claude do it
            </Button>
          </div>
        </div>
      )}
      <ErrorText error={error} />
    </section>
  );
}
