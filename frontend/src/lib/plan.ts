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
};

export const PLAN_STATUS: Record<string, { label: string; style: string }> = {
  planning: { label: "Planificando", style: "bg-violet/20 text-[#c4a1ff]" },
  proposed: { label: "Pendiente de aprobación", style: "bg-warn/15 text-warn" },
  running: { label: "Generando código", style: "bg-link/15 text-link" },
  done: { label: "Terminado", style: "bg-ok/15 text-ok" },
  failed: { label: "Fallido", style: "bg-danger/15 text-danger" },
};

export const COMPLEXITY_LABEL: Record<string, string> = { low: "Baja", medium: "Media", high: "Alta" };

export const canRetry = (t: CodeTask) => ["blocked", "failed", "cancelled"].includes(t.status);
export const canCancel = (t: CodeTask) => ["queued", "running", "verifying"].includes(t.status);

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
    const select = (s: number) => {
      next.add(s);
      for (const d of bySeq.get(s)?.depends_on ?? []) if (!next.has(d)) select(d);
    };
    select(seq);
  }
  return next;
}

/** Tareas de las que espera una tarea en cola (dependencias sin integrar). */
export function waitingOn(task: CodeTask, tasks: CodeTask[]): number[] {
  if (task.status !== "queued") return [];
  return task.depends_on.filter((d) => tasks.find((t) => t.seq === d)?.status !== "integrated");
}

export const formatUsd = (n: number) => `$${n.toFixed(n < 1 ? 3 : 2)}`;
