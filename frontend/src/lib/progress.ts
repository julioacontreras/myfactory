// Progress of a long job (extracting rules, generating the code): how long it
// has run, where it is and how much is left. What is left is an estimate: it
// comes from how long earlier jobs took or from this one so far; without data
// nothing is made up.
import type { CodeTask, Step } from "../api/client";

export interface Progress {
  /** "Phase 4 of 6: Operation flows", "3 of 8 tasks". */
  label: string;
  /** Between 0 and 1. */
  fraction: number;
  elapsedSeconds: number;
  /** What is left; null if there is nothing to estimate it with. */
  remainingSeconds: number | null;
}

const seconds = (ms: number) => Math.max(0, ms / 1000);
const num = (v: unknown): number | null => (typeof v === "number" && Number.isFinite(v) ? v : null);

/**
 * Progress of a rules extraction: the latest `rules.progress` step
 * (with phase and estimate in `details`) and when it started.
 */
export function extractionProgress(step: Step | null | undefined, startedAt: string | null | undefined, now: number): Progress | null {
  if (!startedAt) return null;
  const elapsed = seconds(now - Date.parse(startedAt));
  const d = (step?.details ?? {}) as Record<string, unknown>;
  const phase = num(d.phase);
  const phases = num(d.phases);
  const label =
    phase && phases
      ? `Phase ${phase} of ${phases}: ${String(d.label ?? "")}`
      : step
        ? // The step message comes from the backend, prefixed with "Reglas: " (or "Rules: ").
          step.message.replace(/^(Reglas|Rules): /, "")
        : "Starting…";
  // What was left when the phase opened, minus what has passed since then.
  const left = num(d.remaining_seconds);
  const since = step?.occurred_at ? seconds(now - Date.parse(step.occurred_at)) : 0;
  const remaining = left === null ? null : Math.max(0, left - since);
  return {
    label,
    fraction: fraction(elapsed, remaining, phase && phases ? (phase - 1) / phases : 0),
    elapsedSeconds: elapsed,
    remainingSeconds: remaining,
  };
}

/** States in which a task does not advance any further. */
const DONE = new Set(["integrated", "failed"]);
const OUT = new Set(["skipped", "cancelled", "split"]);

/**
 * Progress of the code generation: finished tasks out of the plan's tasks.
 * What is left comes from the pace of the finished ones (so tasks running in
 * parallel count); until one finishes, nothing is estimated.
 */
export function tasksProgress(tasks: CodeTask[], now: number): Progress | null {
  const counted = tasks.filter((t) => !OUT.has(t.status));
  const starts = counted.map((t) => t.started_at).filter((s): s is string => !!s).map(Date.parse);
  if (counted.length === 0 || starts.length === 0) return null;
  const done = counted.filter((t) => DONE.has(t.status)).length;
  const elapsed = seconds(now - Math.min(...starts));
  const left = counted.length - done;
  const remaining = done > 0 ? (elapsed / done) * left : null;
  return {
    label: `${done} of ${counted.length} ${counted.length === 1 ? "task" : "tasks"}`,
    fraction: fraction(elapsed, remaining, done / counted.length),
    elapsedSeconds: elapsed,
    remainingSeconds: remaining,
  };
}

/** With an estimate, by time; without it, by work done. Never reaches 100 % while running. */
function fraction(elapsed: number, remaining: number | null, byWork: number): number {
  const f = remaining === null ? byWork : elapsed / (elapsed + remaining || 1);
  return Math.min(0.99, Math.max(0, f));
}

/** 75 → "1 min", 3700 → "1 h 2 min", 20 → "20 s". */
export function formatDuration(s: number): string {
  const total = Math.round(s);
  if (total < 60) return `${total} s`;
  const min = Math.round(total / 60);
  if (min < 60) return `${min} min`;
  return `${Math.floor(min / 60)} h ${min % 60} min`;
}

/** "~4 min left", "taking longer than usual" or nothing. */
export function remainingText(p: Progress): string {
  if (p.remainingSeconds === null) return "";
  if (p.remainingSeconds < 30) return "taking longer than usual";
  return `~${formatDuration(p.remainingSeconds)} left`;
}
