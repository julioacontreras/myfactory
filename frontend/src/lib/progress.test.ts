import { describe, expect, it } from "vitest";

import type { CodeTask, Step } from "../api/client";
import { extractionProgress, formatDuration, remainingText, tasksProgress } from "./progress";

const T0 = Date.parse("2026-11-18T09:00:00Z");
const at = (s: number) => new Date(T0 + s * 1000).toISOString();

const step = (s: number, details: Record<string, unknown>, message = "Reglas: flujos de las operaciones"): Step =>
  ({ id: 1, message, details, occurred_at: at(s) }) as unknown as Step;

const task = (status: string, started?: number): CodeTask =>
  ({ status, started_at: started === undefined ? null : at(started) }) as unknown as CodeTask;

describe("progreso de una extracción", () => {
  it("dice la fase y descuenta lo que pasó desde que empezó", () => {
    const s = step(240, { phase: 4, phases: 6, label: "Flujos de las operaciones", remaining_seconds: 300 });
    const p = extractionProgress(s, at(0), T0 + 300_000)!;
    expect(p.label).toBe("Fase 4 de 6: Flujos de las operaciones");
    expect(p.elapsedSeconds).toBe(300);
    // 300 al abrir la fase, 60 s después.
    expect(p.remainingSeconds).toBe(240);
    expect(p.fraction).toBeCloseTo(300 / 540);
  });

  it("sin estimación, avanza por fases", () => {
    const p = extractionProgress(step(10, { phase: 2, phases: 6, label: "Operaciones" }), at(0), T0 + 20_000)!;
    expect(p.remainingSeconds).toBeNull();
    expect(p.fraction).toBeCloseTo(1 / 6);
    expect(remainingText(p)).toBe("");
  });

  it("antes del primer paso, solo el tiempo", () => {
    const p = extractionProgress(null, at(0), T0 + 5_000)!;
    expect(p.label).toBe("Empezando…");
    expect(p.fraction).toBe(0);
    expect(extractionProgress(null, null, T0)).toBeNull();
  });

  it("pasado lo previsto, no da tiempos negativos", () => {
    const p = extractionProgress(step(0, { phase: 5, phases: 6, label: "x", remaining_seconds: 60 }), at(0), T0 + 600_000)!;
    expect(p.remainingSeconds).toBe(0);
    expect(p.fraction).toBe(0.99);
    expect(remainingText(p)).toBe("tarda más de lo habitual");
  });
});

describe("progreso de la generación", () => {
  it("estima con el ritmo de las tareas terminadas", () => {
    const tasks = [task("integrated", 0), task("integrated", 0), task("running", 300), task("queued"), task("skipped")];
    const p = tasksProgress(tasks, T0 + 600_000)!;
    expect(p.label).toBe("2 de 4 tareas");
    // 600 s para 2: quedan 2 a 300 s.
    expect(p.remainingSeconds).toBe(600);
    expect(p.fraction).toBeCloseTo(0.5);
  });

  it("hasta que termina una, no estima", () => {
    const p = tasksProgress([task("running", 0), task("queued")], T0 + 60_000)!;
    expect(p.remainingSeconds).toBeNull();
    expect(p.fraction).toBe(0);
    expect(tasksProgress([task("queued")], T0)).toBeNull();
  });
});

describe("duraciones", () => {
  it("en segundos, minutos u horas", () => {
    expect(formatDuration(20)).toBe("20 s");
    expect(formatDuration(75)).toBe("1 min");
    expect(formatDuration(3700)).toBe("1 h 2 min");
  });
});
