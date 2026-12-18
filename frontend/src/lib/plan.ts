// Code generation helpers (myfactory-code plans and tasks).
import type { CodeTask } from "../api/client";

export const TASK_STATUS: Record<string, { label: string; style: string }> = {
  proposed: { label: "Proposed", style: "bg-elevated text-fg/80" },
  queued: { label: "Queued", style: "bg-link/15 text-link" },
  running: { label: "Coding", style: "bg-violet/20 text-[#c4a1ff]" },
  verifying: { label: "Verifying", style: "bg-violet/20 text-[#c4a1ff]" },
  integrated: { label: "Integrated", style: "bg-ok/15 text-ok" },
  blocked: { label: "Blocked", style: "bg-warn/15 text-warn" },
  failed: { label: "Failed", style: "bg-danger/15 text-danger" },
  cancelled: { label: "Cancelled", style: "bg-elevated text-muted" },
  skipped: { label: "Skipped", style: "bg-elevated text-muted" },
  split: { label: "Split", style: "bg-elevated text-muted" },
  awaiting_review: { label: "Awaiting your review", style: "bg-warn/15 text-warn" },
};

export const PLAN_STATUS: Record<string, { label: string; style: string }> = {
  planning: { label: "Planning", style: "bg-violet/20 text-[#c4a1ff]" },
  proposed: { label: "Awaiting approval", style: "bg-warn/15 text-warn" },
  running: { label: "Generating code", style: "bg-link/15 text-link" },
  paused: { label: "Paused", style: "bg-warn/15 text-warn" },
  done: { label: "Finished", style: "bg-ok/15 text-ok" },
  failed: { label: "Failed", style: "bg-danger/15 text-danger" },
};

export const COMPLEXITY_LABEL: Record<string, string> = { low: "Low", medium: "Medium", high: "High" };

export const canRetry = (t: CodeTask) => ["blocked", "failed", "cancelled"].includes(t.status);
/** Its cycles can be changed now (proposed ones on approval; finished ones, never). */
export const canSetCycles = (t: CodeTask) => !t.split_requested && !["proposed", "integrated", "split"].includes(t.status);
/** The coding model can be chosen (until it finishes). */
export const canSetProfile = (t: CodeTask) => !t.split_requested && !["integrated", "split"].includes(t.status);
export const canCancel = (t: CodeTask) => ["queued", "running", "verifying"].includes(t.status);

/** Can be split into subtasks: not integrated, not split, not being split. */
export const canSplit = (t: CodeTask) => !t.split_requested && !["integrated", "split"].includes(t.status);

/** States that do not count in the plan total (split tasks are replaced by their subtasks). */
export const NOT_COUNTED = new Set(["skipped", "split"]);

/** Tasks in list order: each subtask right after the task it comes from. */
export function orderTasks(tasks: CodeTask[]): CodeTask[] {
  const seqs = new Set(tasks.map((t) => t.seq));
  const children = new Map<number, CodeTask[]>();
  for (const t of tasks) {
    if (t.split_from != null && seqs.has(t.split_from)) {
      children.set(t.split_from, [...(children.get(t.split_from) ?? []), t]);
    }
  }
  const out: CodeTask[] = [];
  const visit = (t: CodeTask) => {
    out.push(t);
    for (const c of children.get(t.seq) ?? []) visit(c);
  };
  for (const t of tasks) if (t.split_from == null || !seqs.has(t.split_from)) visit(t);
  return out;
}

/** Can be started on its own: it was not approved (skipped) in an already approved plan. */
export const canStart = (t: CodeTask) => t.status === "skipped";

/** Dependencies that prevent starting it: those neither integrated nor running. */
export function startBlockedBy(task: CodeTask, tasks: CodeTask[]): number[] {
  const started = new Set(["integrated", "queued", "running", "verifying"]);
  return task.depends_on.filter((d) => !started.has(tasks.find((t) => t.seq === d)?.status ?? ""));
}

/**
 * Toggles the selection of a proposed task respecting dependencies: checking
 * it checks the tasks it depends on; unchecking it unchecks the tasks that
 * depend on it.
 */
export function toggleSelection(tasks: CodeTask[], selected: Set<number>, seq: number): Set<number> {
  const next = new Set(selected);
  const bySeq = new Map(tasks.map((t) => [t.seq, t]));
  if (next.has(seq)) {
    const unselect = (s: number) => {
      next.delete(s);
      for (const t of tasks) if (t.depends_on.includes(s) && next.has(t.seq)) unselect(t.seq);
    };
    unselect(seq);
  } else {
    // Integrated dependencies are already done: no need to select them.
    const select = (s: number) => {
      next.add(s);
      for (const d of bySeq.get(s)?.depends_on ?? [])
        if (!next.has(d) && bySeq.get(d)?.status !== "integrated") select(d);
    };
    select(seq);
  }
  return next;
}

/** Tasks that can be approved (pending ones: after stopping a plan, not the integrated ones). */
export const approvable = (tasks: CodeTask[]) => tasks.filter((t) => t.status === "proposed");

/** The plan can be stopped and re-chosen: running or paused, or finished with non-integrated tasks. */
export function canStop(plan: { status: string; tasks: CodeTask[] }): boolean {
  if (plan.status === "running" || plan.status === "paused") return true;
  return plan.status === "done" && plan.tasks.some((t) => ["skipped", "blocked", "failed", "cancelled"].includes(t.status));
}

/** Tasks a queued task waits on (non-integrated dependencies). */
export function waitingOn(task: CodeTask, tasks: CodeTask[]): number[] {
  if (task.status !== "queued") return [];
  return task.depends_on.filter((d) => tasks.find((t) => t.seq === d)?.status !== "integrated");
}

