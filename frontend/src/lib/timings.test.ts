import { describe, expect, it } from "vitest";

import type { RulesExtraction } from "../api/client";
import { analysisTimings, extractionTimings, formatSpan } from "./timings";

const extraction = (report: Record<string, unknown>, extra: Partial<RulesExtraction> = {}): RulesExtraction => ({
  id: "e",
  module_id: "m",
  status: "succeeded",
  error: "",
  requested_by: "",
  commit: "",
  cost_micros_usd: 0,
  tokens_read: 0,
  tokens_written: 0,
  report,
  ...extra,
});

describe("timings", () => {
  it("lee las etapas del análisis y marca la más lenta", () => {
    const t = analysisTimings({
      timings: {
        total_seconds: 10,
        stages: [
          { stage: "Leyendo ficheros", seconds: 1 },
          { stage: "Grafo", seconds: 7 },
          { stage: "Plan", seconds: 2 },
        ],
      },
    });
    expect(t?.total).toBe(10);
    expect(t?.slowest).toBe("Grafo");
    expect(t?.rows.map((r) => r.share)).toEqual([0.1, 0.7, 0.2]);
  });

  it("sin medidas (informes antiguos) no hay tabla", () => {
    expect(analysisTimings({})).toBeNull();
    expect(extractionTimings(extraction({}))).toBeNull();
    expect(extractionTimings(null)).toBeNull();
  });

  it("lee las fases de la extracción con el modelo, los tokens por segundo y lo perdido", () => {
    const t = extractionTimings(
      extraction({
        total_seconds: 1000,
        passes: [
          { pass: "preparación", seconds: 2 },
          { pass: "flujos", seconds: 600, model_seconds: 1100, calls: 4, output_tokens: 165000, retries: 0, lost_seconds: 0 },
          { pass: "validación y reparación", seconds: 398, model_seconds: 300, calls: 3, output_tokens: 30000, retries: 1, lost_seconds: 930 },
        ],
      }),
    );
    expect(t?.slowest).toBe("Flujos de las operaciones");
    expect(t?.rows[0]?.name).toBe("Preparación");
    expect(t?.rows[1]?.tokensPerSecond).toBe(150);
    expect(t?.rows[2]?.lostSeconds).toBe(930);
    expect(t?.rows[0]?.tokensPerSecond).toBeUndefined();
  });

  it("sin total, el de empezar a terminar", () => {
    const t = extractionTimings(
      extraction(
        { passes: [{ pass: "vocabulario", seconds: 30 }] },
        { started_at: "2026-11-18T10:00:00Z", finished_at: "2026-11-18T10:01:00Z" },
      ),
    );
    expect(t?.total).toBe(60);
    expect(t?.rows[0]?.share).toBe(0.5);
  });

  it("escribe los tiempos", () => {
    expect(formatSpan(1.5)).toBe("1,5 s");
    expect(formatSpan(42)).toBe("42 s");
    expect(formatSpan(372)).toBe("6 min 12 s");
    expect(formatSpan(120)).toBe("2 min");
    expect(formatSpan(3840)).toBe("1 h 4 min");
  });
});
