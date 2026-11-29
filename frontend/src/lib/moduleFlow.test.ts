import { describe, expect, it } from "vitest";

import type { CodePlan, ModuleRules } from "../api/client";
import { moduleFlow } from "./moduleFlow";

const rules = (o: Partial<ModuleRules> & { extraction?: unknown } = {}): ModuleRules =>
  ({ approved: false, files: {}, ...o }) as unknown as ModuleRules;
const approved = rules({
  approved: true,
  files: { rules: {} },
  rules_approved_at: "2026-11-20T10:00:00Z",
});
const task = (status: string, started = true) => ({
  status,
  started_at: started ? "2026-11-20T12:00:00Z" : null,
});
const plan = (status: string, tasks: ReturnType<typeof task>[] = [], created_at = "2026-11-20T11:00:00Z") =>
  ({ status, tasks, created_at }) as unknown as CodePlan;

const states = (f: ReturnType<typeof moduleFlow>) => f.stages.map((s) => s.state);

describe("moduleFlow", () => {
  it("sin reglas, toca escribirlas", () => {
    const f = moduleFlow(rules(), null);
    expect(states(f)).toEqual(["todo", "pending", "pending"]);
    expect(f.current).toBe("rules");
  });

  it("mientras se escriben, el paso de reglas está en marcha", () => {
    const f = moduleFlow(rules({ extraction: { status: "running" } as never }), null);
    expect(f.stages[0]!.state).toBe("running");
  });

  it("una extracción fallida sin reglas es un error", () => {
    const f = moduleFlow(rules({ extraction: { status: "failed" } as never }), null);
    expect(f.stages[0]!.state).toBe("error");
  });

  it("reglas sin aprobar: toca aprobarlas", () => {
    const f = moduleFlow(rules({ files: { rules: {} } }), null);
    expect(f.stages[0]).toMatchObject({ state: "todo", detail: "Pendientes de aprobar" });
    expect(f.current).toBe("rules");
  });

  it("aprobadas y sin plan, toca planificar", () => {
    const f = moduleFlow(approved, null);
    expect(states(f)).toEqual(["done", "todo", "pending"]);
    expect(f.current).toBe("plan");
  });

  it("plan planificándose y propuesto", () => {
    expect(moduleFlow(approved, plan("planning")).stages[1]!.state).toBe("running");
    const f = moduleFlow(approved, plan("proposed", [task("proposed", false), task("proposed", false)]));
    expect(f.stages[1]).toMatchObject({ state: "todo", detail: "2 tareas por aprobar" });
  });

  it("generando: cuenta las tareas integradas", () => {
    const f = moduleFlow(approved, plan("running", [task("integrated"), task("running"), task("skipped", false)]));
    expect(states(f)).toEqual(["done", "done", "running"]);
    expect(f.stages[2]!.detail).toBe("Generando · 1 de 2 tareas");
    expect(f.current).toBe("code");
  });

  it("pausado: espera a que lo reanudes", () => {
    const f = moduleFlow(approved, plan("paused", [task("integrated"), task("queued")]));
    expect(f.stages[2]).toMatchObject({ state: "todo", detail: "Pausado · 1 de 2 tareas" });
    expect(f.current).toBe("code");
  });

  it("terminado con fallos es un error; sin ellos, hecho", () => {
    expect(moduleFlow(approved, plan("done", [task("integrated"), task("failed")])).stages[2]!.state).toBe("error");
    const ok = moduleFlow(approved, plan("done", [task("integrated")]));
    expect(states(ok)).toEqual(["done", "done", "done"]);
    expect(ok.current).toBe("code");
  });

  it("si falla la planificación, el error está en el plan", () => {
    const f = moduleFlow(approved, plan("failed"));
    expect(states(f)).toEqual(["done", "error", "pending"]);
  });

  it("un plan anterior a la aprobación de las reglas no cuenta", () => {
    const f = moduleFlow(approved, plan("done", [task("integrated")], "2026-11-19T00:00:00Z"));
    expect(f.planIsCurrent).toBe(false);
    expect(states(f)).toEqual(["done", "todo", "pending"]);
  });

  it("en una api, un plan de otros endpoints no cuenta", () => {
    const done = { ...plan("done", [task("integrated")]), endpoints: ["Login"] } as CodePlan;
    expect(moduleFlow(approved, done, new Set(["Login"])).planIsCurrent).toBe(true);
    const more = moduleFlow(approved, done, new Set(["Login", "Logout"]));
    expect(more.planIsCurrent).toBe(false);
    expect(states(more)).toEqual(["done", "todo", "pending"]);
    // Sin selección (no es una api), solo cuentan las reglas.
    expect(moduleFlow(approved, done).planIsCurrent).toBe(true);
  });
});
