// Progress and timings of code generation: which stage the plan (planning)
// and each task (coding, build and tests, review, integration) is in, how long
// it has run and where the time went when it finished.
import type { CodePlan, CodeTask, Step } from "../api/client";
import type { Progress } from "./progress";
import type { Timings } from "./timings";

const seconds = (ms: number) => Math.max(0, ms / 1000);

/** The latest step of a job with one of those actions. */
function lastStep(steps: Step[], jobId: string, actions: Set<string>): Step | null {
  let last: Step | null = null;
  for (const s of steps) {
    if (s.job_id === jobId && actions.has(s.action) && (!last || s.id > last.id)) last = s;
  }
  return last;
}

const PLAN_ACTIONS = new Set(["plan.start", "plan.codegen", "plan.planner"]);

/** Median planning time of the previous plans (0 = no data). */
export function typicalPlanning(previous: number[]): number {
  const v = previous.filter((s) => s > 0).sort((a, b) => a - b);
  if (v.length === 0) return 0;
  const mid = Math.floor(v.length / 2);
  const at = (i: number) => v[i] ?? 0;
  return v.length % 2 ? at(mid) : (at(mid - 1) + at(mid)) / 2;
}

/**
 * Planning progress: which phase it is in (prepare, generate the code from
 * the rules, the planner) and, if there are previous plans, how much is
 * usually left.
 */
export function planningProgress(plan: CodePlan, steps: Step[], previous: number[], now: number): Progress | null {
  if (plan.status !== "planning" || !plan.created_at) return null;
  const elapsed = seconds(now - Date.parse(plan.created_at));
  const step = lastStep(steps, plan.id, PLAN_ACTIONS);
  const phase = step?.action === "plan.planner" ? 3 : step?.action === "plan.codegen" ? 2 : 1;
  const label =
    phase === 3
      ? `Phase 3 of 3: ${step!.message}`
      : phase === 2
        ? "Phase 2 of 3: code generated from the rules, preparing the planner"
        : "Phase 1 of 3: preparing the module";
  const typical = typicalPlanning(previous);
  const remaining = typical > 0 ? Math.max(0, typical - elapsed) : null;
  const byWork = (phase - 1) / 3;
  const fraction = remaining === null ? byWork : elapsed / (elapsed + remaining || 1);
  return { label, fraction: Math.min(0.99, Math.max(0, fraction)), elapsedSeconds: elapsed, remainingSeconds: remaining };
}

const TASK_ACTIONS = new Set([
  "task.start",
  "task.program",
  "task.verify",
  "task.reviewing",
  "task.checks",
  "task.rules",
  "task.review",
  "task.escalate",
]);

export interface TaskStage {
  /** "Coding cycle 1 with claude-opus-5-5". */
  label: string;
  /** When the stage started (ISO); null if unknown. */
  since: string | null;
}

/** Stage a running task is in; null if it is not running. */
export function taskStage(task: CodeTask, steps: Step[]): TaskStage | null {
  if (task.status !== "running" && task.status !== "verifying") return null;
  const step = lastStep(steps, task.id, TASK_ACTIONS);
  if (!step) {
    // Without its steps loaded: what its status says.
    return {
      label: task.status === "verifying" ? "Verifying (build, tests and review)" : `Coding cycle ${task.cycles || 1}`,
      since: null,
    };
  }
  const label: Record<string, string> = {
    "task.start": "Preparing the task branch",
    // The step message comes from the backend, prefixed with "Verificando " (or "Verifying ").
    "task.verify": `Build and tests: ${step.message.replace(/^(Verificando|Verifying) /, "")}`,
    "task.checks": "Checks fail: back to the coder",
    "task.rules": step.message,
    "task.review": "Review rejected: back to the coder",
  };
  return { label: label[step.action] ?? step.message, since: step.occurred_at ?? null };
}

/** How long a task has run or took (seconds); null if it has not started. */
export function taskSeconds(task: CodeTask, now: number): number | null {
  if (!task.started_at) return null;
  // Pending again (its plan was stopped): the previous attempt's time, if known.
  if (task.status === "proposed" && !task.finished_at) return null;
  const end = task.finished_at ? Date.parse(task.finished_at) : now;
  return seconds(end - Date.parse(task.started_at));
}

const STAGES: [keyof CodeTask, string][] = [
  ["program_seconds", "coding"],
  ["checks_seconds", "build and tests"],
  ["review_seconds", "review"],
  ["integrate_seconds", "integration"],
];

/** A task's stages with time: [["coding", 420], ...]. */
export function taskStages(task: CodeTask): [string, number][] {
  return STAGES.map(([k, name]) => [name, Number(task[k]) || 0] as [string, number]).filter(([, s]) => s > 0);
}

/**
 * Where a plan's time went: planning and each stage summed over all tasks.
 * Tasks run in parallel, so the total is the sum of the stages and can exceed
 * wall-clock time. Null if nothing was measured.
 */
export function planTimings(plan: CodePlan): Timings | null {
  const rows: { name: string; seconds: number }[] = [];
  if (plan.planning_seconds > 0) rows.push({ name: "Planning", seconds: plan.planning_seconds });
  for (const [k, name] of STAGES) {
    const total = plan.tasks.reduce((a, t) => a + (Number(t[k]) || 0), 0);
    if (total > 0) rows.push({ name: name.charAt(0).toUpperCase() + name.slice(1), seconds: total });
  }
  if (rows.length === 0) return null;
  const total = rows.reduce((a, r) => a + r.seconds, 0);
  const slowest = rows.reduce((a, r) => (r.seconds > a.seconds ? r : a));
  return { total, rows: rows.map((r) => ({ ...r, share: total > 0 ? r.seconds / total : 0 })), slowest: slowest.name };
}
