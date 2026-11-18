// Tiempo de cada paso de un análisis (`timings` del informe) o de una
// extracción de reglas (`passes` de su informe), para ver dónde se va.
import type { RulesExtraction } from "../api/client";

export interface TimingRow {
  name: string;
  /** Tiempo de reloj del paso. */
  seconds: number;
  /** Parte del total (0..1). */
  share: number;
  /** Solo en la extracción: lo que estuvo el modelo trabajando (sumando las llamadas a la vez). */
  modelSeconds?: number;
  calls?: number;
  outputTokens?: number;
  /** Tokens de salida por segundo de modelo. */
  tokensPerSecond?: number;
  retries?: number;
  /** Lo perdido en llamadas que fallaron y en las esperas antes de repetirlas. */
  lostSeconds?: number;
}

export interface Timings {
  /** Tiempo total (de reloj). */
  total: number;
  rows: TimingRow[];
  /** El paso que más tardó. */
  slowest: string;
}

const obj = (v: unknown): Record<string, unknown> =>
  v && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, unknown>) : {};
const arr = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);
const num = (v: unknown) => (typeof v === "number" && Number.isFinite(v) ? v : 0);

function finish(rows: Omit<TimingRow, "share">[], total: number): Timings | null {
  if (rows.length === 0) return null;
  const sum = rows.reduce((a, r) => a + r.seconds, 0);
  const t = Math.max(total, sum);
  let slowest = "";
  let max = -1;
  for (const r of rows) {
    if (r.seconds > max) {
      max = r.seconds;
      slowest = r.name;
    }
  }
  return {
    total: t,
    rows: rows.map((r) => ({ ...r, share: t > 0 ? r.seconds / t : 0 })),
    slowest,
  };
}

/** Etapas de un análisis; `null` si el informe es de antes de medirlas. */
export function analysisTimings(report: unknown): Timings | null {
  const t = obj(obj(report).timings);
  const rows = arr(t.stages).map((s) => {
    const o = obj(s);
    return { name: String(o.stage ?? ""), seconds: num(o.seconds) };
  });
  return finish(rows, num(t.total_seconds));
}

const PASS_LABEL: Record<string, string> = {
  preparación: "Preparación",
  vocabulario: "Vocabulario",
  operaciones: "Operaciones",
  "reglas y decisiones": "Reglas y decisiones",
  flujos: "Flujos de las operaciones",
  pantallas: "Pantallas",
  "validación y reparación": "Validación y reparación",
  cobertura: "Cobertura",
  "escritura y commit": "Escritura y commit",
};

/** Fases de una extracción terminada; `null` si no las midió. */
export function extractionTimings(e: RulesExtraction | null | undefined): Timings | null {
  const r = obj(e?.report);
  const rows = arr(r.passes).map((p) => {
    const o = obj(p);
    const pass = String(o.pass ?? "");
    const modelSeconds = num(o.model_seconds);
    const outputTokens = num(o.output_tokens);
    return {
      name: PASS_LABEL[pass] ?? pass,
      seconds: num(o.seconds),
      modelSeconds,
      calls: num(o.calls),
      outputTokens,
      tokensPerSecond: modelSeconds > 0 ? Math.round(outputTokens / modelSeconds) : undefined,
      retries: num(o.retries),
      lostSeconds: num(o.lost_seconds),
    };
  });
  // Sin `total_seconds` (informes de antes): lo que va de empezar a terminar.
  const span =
    e?.started_at && e?.finished_at ? (Date.parse(e.finished_at) - Date.parse(e.started_at)) / 1000 : 0;
  return finish(rows, num(r.total_seconds) || span);
}

/** 1.5 → "1,5 s", 42 → "42 s", 372 → "6 min 12 s", 3840 → "1 h 4 min". */
export function formatSpan(s: number): string {
  if (s < 10) return `${(Math.round(s * 10) / 10).toLocaleString("es")} s`;
  const total = Math.round(s);
  if (total < 60) return `${total} s`;
  if (total < 3600) {
    const sec = total % 60;
    return sec ? `${Math.floor(total / 60)} min ${sec} s` : `${total / 60} min`;
  }
  return `${Math.floor(total / 3600)} h ${Math.round((total % 3600) / 60)} min`;
}
