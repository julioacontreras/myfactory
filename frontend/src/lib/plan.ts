// Utilidades de la generación de código (planes y tareas de myfactory-code).
import type { CodeTask } from "../api/client";

export const TASK_STATUS: Record<string, { label: string; style: string }> = {
  proposed: { label: "Propuesta", style: "bg-elevated text-fg/80" },
  queued: { label: "En cola", style: "bg-link/15 text-link" },
  running: { label: "Programando", style: "bg-violet/20 text-[#c4a1ff]" },
  verifying: { label: "Verificando", style: "bg-violet/20 text-[#c4a1ff]" },
  integrated: { label: "Integrada", style: "bg-ok/15 text-ok" },
  blocked: { label: "Bloqueada", style: "bg-warn/15 text-warn" },
  failed: { label: "Fallida", style: "bg-danger/15 text-danger" },
  cancelled: { label: "Cancelada", style: "bg-elevated text-muted" },
  skipped: { label: "Omitida", style: "bg-elevated text-muted" },
  split: { label: "Quebrada", style: "bg-elevated text-muted" },
  awaiting_review: { label: "Espera tu revisión", style: "bg-warn/15 text-warn" },
};

export const PLAN_STATUS: Record<string, { label: string; style: string }> = {
  planning: { label: "Planificando", style: "bg-violet/20 text-[#c4a1ff]" },
  proposed: { label: "Pendiente de aprobación", style: "bg-warn/15 text-warn" },
  running: { label: "Generando código", style: "bg-link/15 text-link" },
  paused: { label: "Pausado", style: "bg-warn/15 text-warn" },
  done: { label: "Terminado", style: "bg-ok/15 text-ok" },
  failed: { label: "Fallido", style: "bg-danger/15 text-danger" },
};

export const COMPLEXITY_LABEL: Record<string, string> = { low: "Baja", medium: "Media", high: "Alta" };

export const canRetry = (t: CodeTask) => ["blocked", "failed", "cancelled"].includes(t.status);
/** Sus ciclos se cambian ya (las propuestas, al aprobar; las terminadas, no). */
export const canSetCycles = (t: CodeTask) => !t.split_requested && !["proposed", "integrated", "split"].includes(t.status);
/** Se puede elegir el modelo con el que se programa (hasta que termina). */
export const canSetProfile = (t: CodeTask) => !t.split_requested && !["integrated", "split"].includes(t.status);
export const canCancel = (t: CodeTask) => ["queued", "running", "verifying"].includes(t.status);

/** Se puede quebrar en subtareas: no integrada, ni quebrada, ni quebrándose. */
export const canSplit = (t: CodeTask) => !t.split_requested && !["integrated", "split"].includes(t.status);

/** Estados que no cuentan en el total del plan (las quebradas las sustituyen sus subtareas). */
export const NOT_COUNTED = new Set(["skipped", "split"]);

/** Tareas en orden de lista: cada subtarea justo después de la tarea de la que sale. */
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

/** Se puede empezar suelta: no se aprobó (omitida) en un plan ya aprobado. */
export const canStart = (t: CodeTask) => t.status === "skipped";

/** Dependencias que impiden empezarla: las que no están integradas ni en marcha. */
export function startBlockedBy(task: CodeTask, tasks: CodeTask[]): number[] {
  const started = new Set(["integrated", "queued", "running", "verifying"]);
  return task.depends_on.filter((d) => !started.has(tasks.find((t) => t.seq === d)?.status ?? ""));
}

/**
 * Cambia la selección de una tarea propuesta respetando las dependencias:
 * al marcarla se marcan las tareas de las que depende; al desmarcarla, las
 * que dependen de ella.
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
    // Las dependencias integradas ya están hechas: no hace falta elegirlas.
    const select = (s: number) => {
      next.add(s);
      for (const d of bySeq.get(s)?.depends_on ?? [])
        if (!next.has(d) && bySeq.get(d)?.status !== "integrated") select(d);
    };
    select(seq);
  }
  return next;
}

/** Tareas que se pueden aprobar (las pendientes: tras parar un plan, no las integradas). */
export const approvable = (tasks: CodeTask[]) => tasks.filter((t) => t.status === "proposed");

/** Se puede parar el plan y volver a elegir: en marcha o pausado, o terminado con tareas sin integrar. */
export function canStop(plan: { status: string; tasks: CodeTask[] }): boolean {
  if (plan.status === "running" || plan.status === "paused") return true;
  return plan.status === "done" && plan.tasks.some((t) => ["skipped", "blocked", "failed", "cancelled"].includes(t.status));
}

/** Tareas de las que espera una tarea en cola (dependencias sin integrar). */
export function waitingOn(task: CodeTask, tasks: CodeTask[]): number[] {
  if (task.status !== "queued") return [];
  return task.depends_on.filter((d) => tasks.find((t) => t.seq === d)?.status !== "integrated");
}

