// Flujo de un módulo en tres pasos: reglas (escribirlas y aprobarlas), plan de
// generación (planificar y aprobar sus tareas) y código (generarlo). Aquí se
// decide en qué punto está cada paso; ModuleFlow lo dibuja.
import type { CodePlan, ModuleRules } from "../api/client";
import { sameSet } from "./endpoints";
import { extracting, needsApproval } from "./rules";

export type StageId = "rules" | "plan" | "code";

/** pending: aún no toca · todo: le toca a la persona · running: trabajando · done · error. */
export type StageState = "pending" | "todo" | "running" | "done" | "error";

export type Stage<Id extends string = StageId> = { id: Id; label: string; state: StageState; detail: string };

export type Flow = {
  stages: Stage[];
  /** El primer paso sin terminar (el último si todo está hecho). */
  current: StageId;
  /** El plan de generación es de las reglas aprobadas ahora (no de unas anteriores)
   * y, en una api, de los endpoints elegidos ahora. */
  planIsCurrent: boolean;
};

const STARTED = (t: { started_at?: string | null }) => !!t.started_at;
const OUT = new Set(["proposed", "skipped", "cancelled", "split"]);

/** El plan es posterior a la última aprobación de las reglas. */
export function planMatchesRules(plan: CodePlan | null, rules: ModuleRules | null): boolean {
  if (!plan) return false;
  const approvedAt = rules?.rules_approved_at;
  if (!approvedAt || !plan.created_at) return true;
  return Date.parse(plan.created_at) >= Date.parse(approvedAt);
}

function rulesStage(rules: ModuleRules | null): Stage {
  const base = { id: "rules" as const, label: "Rules" };
  const hasFiles = Object.keys(rules?.files ?? {}).length > 0;
  const status = rules?.extraction?.status ?? "";
  if (extracting(rules))
    return { ...base, state: "running", detail: status === "queued" ? "En cola…" : "Escribiendo las reglas…" };
  if (!hasFiles && ["failed", "blocked", "stopped"].includes(status))
    return { ...base, state: "error", detail: status === "stopped" ? "Parada" : "Falló la escritura" };
  if (!hasFiles) return { ...base, state: "todo", detail: "Sin reglas todavía" };
  if (needsApproval(rules)) return { ...base, state: "todo", detail: "Pendientes de aprobar" };
  return { ...base, state: "done", detail: "Aprobadas" };
}

function planStage(plan: CodePlan | null, ready: boolean): Stage {
  const base = { id: "plan" as const, label: "Plan" };
  if (!ready) return { ...base, state: "pending", detail: "Tras aprobar las reglas" };
  if (!plan) return { ...base, state: "todo", detail: "Sin planificar" };
  switch (plan.status) {
    case "planning":
      return { ...base, state: "running", detail: "Planificando…" };
    case "proposed": {
      const n = plan.tasks.filter((t) => t.status === "proposed").length;
      return { ...base, state: "todo", detail: `${n} ${n === 1 ? "tarea" : "tareas"} por aprobar` };
    }
    case "failed":
      if (!plan.tasks.some(STARTED)) return { ...base, state: "error", detail: "Falló la planificación" };
      return { ...base, state: "done", detail: "Aprobado" };
    default:
      return { ...base, state: "done", detail: "Aprobado" };
  }
}

function codeStage(plan: CodePlan | null, ready: boolean): Stage {
  const base = { id: "code" as const, label: "Code" };
  if (!ready || !plan) return { ...base, state: "pending", detail: "Tras aprobar el plan" };
  const counted = plan.tasks.filter((t) => !OUT.has(t.status));
  const integrated = counted.filter((t) => t.status === "integrated").length;
  const broken = counted.filter((t) => ["failed", "blocked"].includes(t.status)).length;
  const of = `${integrated} de ${counted.length} ${counted.length === 1 ? "tarea" : "tareas"}`;
  if (plan.status === "running") return { ...base, state: "running", detail: `Generando · ${of}` };
  if (plan.status === "paused") return { ...base, state: "todo", detail: `Pausado · ${of}` };
  if (broken > 0 || plan.status === "failed")
    return { ...base, state: "error", detail: `${broken || "Alguna"} con fallo · ${of}` };
  return { ...base, state: "done", detail: `Generado · ${of}` };
}

/** El plan es de los endpoints elegidos ahora (`null`: no es una api). */
export function planMatchesEndpoints(plan: CodePlan | null, selection: Set<string> | null): boolean {
  if (!plan || !selection) return true;
  return sameSet(selection, plan.endpoints ?? []);
}

export function moduleFlow(
  rules: ModuleRules | null,
  codePlan: CodePlan | null,
  selection: Set<string> | null = null,
): Flow {
  const planIsCurrent =
    planMatchesRules(codePlan, rules) && planMatchesEndpoints(codePlan, selection);
  const plan = planIsCurrent ? codePlan : null;
  const r = rulesStage(rules);
  const p = planStage(plan, r.state === "done");
  const c = codeStage(plan, p.state === "done");
  const stages = [r, p, c];
  const current = stages.find((s) => s.state !== "done")?.id ?? "code";
  return { stages, current, planIsCurrent };
}
