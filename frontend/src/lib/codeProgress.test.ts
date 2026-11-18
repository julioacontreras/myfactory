import { describe, expect, it } from "vitest";

import type { CodePlan, CodeTask, Step } from "../api/client";
import { planningProgress, planTimings, taskSeconds, taskStage, taskStages, typicalPlanning } from "./codeProgress";

const T0 = Date.parse("2026-11-18T09:00:00Z");
const at = (s: number) => new Date(T0 + s * 1000).toISOString();

let nextId = 1;
const step = (job: string, action: string, s: number, message = ""): Step =>
  ({ id: nextId++, job_id: job, action, message, occurred_at: at(s) }) as unknown as Step;

const plan = (extra: Partial<CodePlan> = {}): CodePlan =>
  ({ id: "p1", status: "planning", created_at: at(0), planning_seconds: 0, tasks: [], ...extra }) as unknown as CodePlan;

const task = (extra: Partial<CodeTask> = {}): CodeTask =>
  ({
    id: "t1",
    status: "running",
    cycles: 1,
    started_at: at(0),
    finished_at: null,
    program_seconds: 0,
    checks_seconds: 0,
    review_seconds: 0,
    integrate_seconds: 0,
    ...extra,
  }) as unknown as CodeTask;

describe("planificación", () => {
  it("dice la fase del planificador y estima con los planes anteriores", () => {
    const steps = [
      step("p1", "plan.start", 0),
      step("p1", "plan.codegen", 5),
      step("p1", "plan.planner", 6, "El planificador divide el plan en tareas con claude-opus-5-5 (12 ficheros del módulo)"),
      step("otro", "plan.planner", 7, "de otro plan"),
    ];
    const p = planningProgress(plan(), steps, [100, 140, 0, 120], T0 + 60_000)!;
    expect(p.label).toBe("Fase 3 de 3: El planificador divide el plan en tareas con claude-opus-5-5 (12 ficheros del módulo)");
    expect(p.elapsedSeconds).toBe(60);
    // Mediana de 100, 120 y 140 (el 0 no cuenta): quedan 60 s.
    expect(p.remainingSeconds).toBe(60);
    expect(p.fraction).toBeCloseTo(0.5);
  });

  it("sin planes anteriores avanza por fases, y no hay barra si ya no planifica", () => {
    const p = planningProgress(plan(), [step("p1", "plan.start", 0)], [], T0 + 10_000)!;
    expect(p.label).toBe("Fase 1 de 3: preparando el módulo");
    expect(p.remainingSeconds).toBeNull();
    expect(p.fraction).toBe(0);
    expect(planningProgress(plan({ status: "running" }), [], [], T0)).toBeNull();
    expect(typicalPlanning([])).toBe(0);
  });
});

describe("etapa de una tarea", () => {
  it("es el último paso de etapa de la tarea, no las llamadas al modelo", () => {
    const steps = [
      step("t1", "task.start", 0),
      step("t1", "task.program", 1, "Programando el ciclo 1 con claude-opus-5-5"),
      step("t1", "llm.call", 30, "code_high con claude-opus-5-5"),
    ];
    expect(taskStage(task(), steps)).toEqual({ label: "Programando el ciclo 1 con claude-opus-5-5", since: at(1) });
    steps.push(step("t1", "task.verify", 40, "Verificando el ciclo 1: 3 ficheros cambiados"));
    expect(taskStage(task({ status: "verifying" }), steps)?.label).toBe("Build y tests: el ciclo 1: 3 ficheros cambiados");
    steps.push(step("t1", "task.reviewing", 50, "Comprobaciones correctas: revisando el diff con claude-sonnet-5-5"));
    expect(taskStage(task({ status: "verifying" }), steps)?.label).toBe(
      "Comprobaciones correctas: revisando el diff con claude-sonnet-5-5",
    );
  });

  it("sin pasos cargados usa su estado; terminada no tiene etapa", () => {
    expect(taskStage(task({ cycles: 2 }), [])).toEqual({ label: "Programando el ciclo 2", since: null });
    expect(taskStage(task({ status: "integrated" }), [])).toBeNull();
  });

  it("mide lo que lleva o lo que tardó, y sus etapas con tiempo", () => {
    expect(taskSeconds(task(), T0 + 90_000)).toBe(90);
    expect(taskSeconds(task({ finished_at: at(300) }), T0 + 999_000)).toBe(300);
    expect(taskSeconds(task({ started_at: null }), T0)).toBeNull();
    // Tras parar el plan, una pendiente no sigue contando.
    expect(taskSeconds(task({ status: "proposed" }), T0 + 90_000)).toBeNull();
    expect(taskSeconds(task({ status: "proposed", finished_at: at(60) }), T0 + 90_000)).toBe(60);
    expect(taskStages(task({ program_seconds: 240, checks_seconds: 30, integrate_seconds: 1 }))).toEqual([
      ["programar", 240],
      ["build y tests", 30],
      ["integración", 1],
    ]);
  });
});

describe("dónde se va el tiempo del plan", () => {
  it("suma cada etapa de todas las tareas y marca la más lenta", () => {
    const t = planTimings(
      plan({
        status: "done",
        planning_seconds: 120,
        tasks: [
          task({ program_seconds: 400, checks_seconds: 40, review_seconds: 10 }),
          task({ id: "t2", program_seconds: 200, checks_seconds: 20, integrate_seconds: 2 }),
        ],
      }),
    )!;
    expect(t.rows.map((r) => [r.name, r.seconds])).toEqual([
      ["Planificación", 120],
      ["Programar", 600],
      ["Build y tests", 60],
      ["Revisión", 10],
      ["Integración", 2],
    ]);
    expect(t.total).toBe(792);
    expect(t.slowest).toBe("Programar");
    expect(planTimings(plan())).toBeNull();
  });
});
