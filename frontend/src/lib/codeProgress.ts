// Progreso y tiempos de la generación de código: en qué etapa está el plan
// (planificación) y cada tarea (programar, build y tests, revisión,
// integración), cuánto lleva y dónde se fue el tiempo al terminar.
import type { CodePlan, CodeTask, Step } from "../api/client";
import type { Progress } from "./progress";
import type { Timings } from "./timings";

const seconds = (ms: number) => Math.max(0, ms / 1000);

/** El último paso de un trabajo con una de esas acciones. */
function lastStep(steps: Step[], jobId: string, actions: Set<string>): Step | null {
  let last: Step | null = null;
  for (const s of steps) {
    if (s.job_id === jobId && actions.has(s.action) && (!last || s.id > last.id)) last = s;
  }
  return last;
}

const PLAN_ACTIONS = new Set(["plan.start", "plan.codegen", "plan.planner"]);

/** Mediana de lo que tardaron en planificarse los planes anteriores (0 = sin datos). */
export function typicalPlanning(previous: number[]): number {
  const v = previous.filter((s) => s > 0).sort((a, b) => a - b);
  if (v.length === 0) return 0;
  const mid = Math.floor(v.length / 2);
  const at = (i: number) => v[i] ?? 0;
  return v.length % 2 ? at(mid) : (at(mid - 1) + at(mid)) / 2;
}

/**
 * Progreso de la planificación: en qué fase va (preparar, generar el código
 * desde las reglas, el planificador) y, si hay planes anteriores, cuánto
 * suele quedar.
 */
export function planningProgress(plan: CodePlan, steps: Step[], previous: number[], now: number): Progress | null {
  if (plan.status !== "planning" || !plan.created_at) return null;
  const elapsed = seconds(now - Date.parse(plan.created_at));
  const step = lastStep(steps, plan.id, PLAN_ACTIONS);
  const phase = step?.action === "plan.planner" ? 3 : step?.action === "plan.codegen" ? 2 : 1;
  const label =
    phase === 3
      ? `Fase 3 de 3: ${step!.message}`
      : phase === 2
        ? "Fase 2 de 3: código generado desde las reglas, preparando el planificador"
        : "Fase 1 de 3: preparando el módulo";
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
  /** "Programando el ciclo 1 con claude-opus-5-5". */
  label: string;
  /** Cuándo empezó la etapa (ISO); null si no se sabe. */
  since: string | null;
}

/** Etapa en la que está una tarea en marcha; null si no está en marcha. */
export function taskStage(task: CodeTask, steps: Step[]): TaskStage | null {
  if (task.status !== "running" && task.status !== "verifying") return null;
  const step = lastStep(steps, task.id, TASK_ACTIONS);
  if (!step) {
    // Sin sus pasos cargados: lo que dice su estado.
    return {
      label: task.status === "verifying" ? "Verificando (build, tests y revisión)" : `Programando el ciclo ${task.cycles || 1}`,
      since: null,
    };
  }
  const label: Record<string, string> = {
    "task.start": "Preparando la rama de la tarea",
    "task.verify": `Build y tests: ${step.message.replace(/^Verificando /, "")}`,
    "task.checks": "Las comprobaciones fallan: vuelve al programador",
    "task.rules": step.message,
    "task.review": "Revisión rechazada: vuelve al programador",
  };
  return { label: label[step.action] ?? step.message, since: step.occurred_at ?? null };
}

/** Lo que lleva o lo que tardó una tarea (segundos); null si no ha empezado. */
export function taskSeconds(task: CodeTask, now: number): number | null {
  if (!task.started_at) return null;
  // Pendiente otra vez (se paró su plan): lo del intento anterior, si se sabe.
  if (task.status === "proposed" && !task.finished_at) return null;
  const end = task.finished_at ? Date.parse(task.finished_at) : now;
  return seconds(end - Date.parse(task.started_at));
}

const STAGES: [keyof CodeTask, string][] = [
  ["program_seconds", "programar"],
  ["checks_seconds", "build y tests"],
  ["review_seconds", "revisión"],
  ["integrate_seconds", "integración"],
];

/** Etapas de una tarea con tiempo: [["programar", 420], ...]. */
export function taskStages(task: CodeTask): [string, number][] {
  return STAGES.map(([k, name]) => [name, Number(task[k]) || 0] as [string, number]).filter(([, s]) => s > 0);
}

/**
 * Dónde se fue el tiempo de un plan: la planificación y cada etapa sumando
 * todas las tareas. Las tareas van en paralelo, así que el total es la suma
 * de las etapas y puede pasar del tiempo de reloj. Null si no hay nada medido.
 */
export function planTimings(plan: CodePlan): Timings | null {
  const rows: { name: string; seconds: number }[] = [];
  if (plan.planning_seconds > 0) rows.push({ name: "Planificación", seconds: plan.planning_seconds });
  for (const [k, name] of STAGES) {
    const total = plan.tasks.reduce((a, t) => a + (Number(t[k]) || 0), 0);
    if (total > 0) rows.push({ name: name.charAt(0).toUpperCase() + name.slice(1), seconds: total });
  }
  if (rows.length === 0) return null;
  const total = rows.reduce((a, r) => a + r.seconds, 0);
  const slowest = rows.reduce((a, r) => (r.seconds > a.seconds ? r : a));
  return { total, rows: rows.map((r) => ({ ...r, share: total > 0 ? r.seconds / total : 0 })), slowest: slowest.name };
}
