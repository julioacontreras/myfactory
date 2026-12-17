import { describe, expect, it } from "vitest";

import {
  benchmarkText,
  canActivate,
  countOf,
  distillSettings,
  evolutionOf,
  lossText,
  modelShare,
  pct,
} from "./distill";

describe("distill", () => {
  it("resume el benchmark", () => {
    const m = { benchmark: { cases: 20, compiled: 18, tests_passed: 13, rules_tested: 12, passed: 12, latency_ms_avg: 1234 } };
    expect(benchmarkText(m)).toBe("12 de 20 pasan (60 %) · 18 compilan · 1,2 s por caso");
    const withImpl = { benchmark: { ...m.benchmark, implemented: 14 } };
    expect(benchmarkText(withImpl)).toBe("12 de 20 pasan (60 %) · 14 implementan · 18 compilan · 1,2 s por caso");
    expect(benchmarkText({ benchmark: { cases: 0 } })).toBe("sin casos de benchmark");
    expect(benchmarkText({})).toBe("");
    expect(benchmarkText(null)).toBe("");
  });

  it("muestra las pérdidas", () => {
    expect(lossText({ train: { train_loss: 0.5, valid_loss: 0.71234 } })).toBe("train 0.500 · valid 0.712");
    expect(lossText({ train: {} })).toBe("");
  });

  it("cuenta y decide qué se puede activar", () => {
    expect(countOf([{ key: "approved", count: 3 }], "approved")).toBe(3);
    expect(countOf([], "approved")).toBe(0);
    expect(canActivate("evaluated")).toBe(true);
    expect(canActivate("retired")).toBe(true);
    expect(canActivate("training")).toBe(false);
  });

  it("lee los permisos del proyecto, apagados por defecto", () => {
    expect(distillSettings({})).toEqual({ collect: false, use_student: false, supervise: true });
    expect(distillSettings({ distill: { collect: true } })).toEqual({
      collect: true,
      use_student: false,
      supervise: true,
    });
    expect(distillSettings({ distill: { supervise: false } }).supervise).toBe(false);
  });

  it("ordena la evolución y salta las versiones sin benchmark", () => {
    const bench = (passed: number, compiled: number) => ({ benchmark: { cases: 20, passed, compiled } });
    const points = evolutionOf([
      { version: "m0003", status: "evaluated", trained: true, metrics: bench(5, 10) },
      { version: "m0002", status: "failed", trained: true, metrics: {} },
      { version: "m0001", status: "active", trained: false, metrics: bench(10, 15) },
      { version: "m0004", status: "evaluated", trained: true, metrics: { benchmark: { cases: 0 } } },
    ]);
    expect(points.map((p) => p.version)).toEqual(["m0001", "m0003"]);
    expect(points[0]).toMatchObject({ active: true, trained: false, passedPct: 50, compiledPct: 75 });
    expect(points[1]).toMatchObject({ active: false, passedPct: 25 });
  });
});

describe("modelShare", () => {
  it("reparte las tareas entre el Student y Claude", () => {
    const s = modelShare([
      { status: "integrated", profile: "local", model: "student" },
      { status: "running", profile: "local", model: "student" },
      { status: "integrated", profile: "standard", model: "claude-sonnet-5-5", student_tried: true },
      { status: "integrated", profile: "deep", model: "claude-opus-5-5" },
      { status: "proposed", profile: "", model: "" },
    ]);
    expect([s.total, s.student, s.escalated, s.teacher]).toEqual([4, 2, 1, 1]);
    expect([s.integrated, s.integratedByStudent]).toEqual([3, 1]);
    expect(s.models[0]).toEqual({ model: "student", student: true, count: 2 });
    expect(pct(s.student, s.total)).toBe(50);
    expect(pct(1, 0)).toBe(0);
  });
});
