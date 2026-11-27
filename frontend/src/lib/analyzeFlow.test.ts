import { describe, expect, it } from "vitest";

import type { Analysis } from "../api/client";
import { analyzeFlow, type AnalyzeInput } from "./analyzeFlow";

const analysis = (status: string): Analysis =>
  ({ id: "a1", status, path: "legacy/web", commit: "abcdef1234567890" }) as unknown as Analysis;

const input = (o: Partial<AnalyzeInput> = {}): AnalyzeInput => ({
  imports: [],
  repos: 0,
  importing: null,
  latest: null,
  running: false,
  proposed: 0,
  created: 0,
  hasReport: false,
  ...o,
});

const states = (i: AnalyzeInput) => analyzeFlow(i).stages.map((s) => s.state);

describe("analyzeFlow", () => {
  it("sin código, toca importar", () => {
    const f = analyzeFlow(input());
    expect(states(input())).toEqual(["todo", "pending", "pending"]);
    expect(f.current).toBe("source");
  });

  it("importando, Source está en marcha", () => {
    const f = analyzeFlow(input({ importing: "git" }));
    expect(f.stages[0]).toMatchObject({ state: "running", detail: "Trayendo el repositorio…" });
  });

  it("con código y sin análisis, toca analizar", () => {
    const f = analyzeFlow(input({ imports: ["web"] }));
    expect(f.stages.map((s) => s.state)).toEqual(["done", "todo", "pending"]);
    expect(f.current).toBe("analysis");
  });

  it("el análisis en marcha enseña su último paso", () => {
    const f = analyzeFlow(input({ imports: ["web"], latest: analysis("running"), running: true, progress: "Leyendo rutas" }));
    expect(f.stages[1]).toMatchObject({ state: "running", detail: "Leyendo rutas" });
  });

  it("un análisis fallido es un error", () => {
    expect(states(input({ imports: ["web"], latest: analysis("failed") }))).toEqual(["done", "error", "pending"]);
  });

  it("con propuestas, toca crear los módulos", () => {
    const f = analyzeFlow(
      input({ imports: ["web"], latest: analysis("succeeded"), hasReport: true, proposed: 3, created: 1 }),
    );
    expect(f.stages.map((s) => s.state)).toEqual(["done", "done", "todo"]);
    expect(f.stages[2]!.detail).toBe("1 de 3 módulos creados");
    expect(f.current).toBe("code");
  });

  it("todo hecho cuando las propuestas ya son módulos", () => {
    const f = analyzeFlow(
      input({ imports: ["web"], latest: analysis("succeeded"), hasReport: true, proposed: 2, created: 2 }),
    );
    expect(f.stages.map((s) => s.state)).toEqual(["done", "done", "done"]);
    expect(f.stages[1]!.detail).toBe("Analizado · abcdef12");
  });
});
