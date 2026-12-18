// Time of each step of an analysis (the report's `timings`) or of a rules
// extraction (its report's `passes`), to see where it goes.
import type { RulesExtraction } from "../api/client";

export interface TimingRow {
  name: string;
  /** Wall-clock time of the step. */
  seconds: number;
  /** Share of the total (0..1). */
  share: number;
  /** Extraction only: how long the model was working (summing concurrent calls). */
  modelSeconds?: number;
  calls?: number;
  outputTokens?: number;
  /** Output tokens per model second. */
  tokensPerSecond?: number;
  retries?: number;
  /** Time lost in failed calls and in the waits before retrying them. */
  lostSeconds?: number;
}

export interface Timings {
  /** Total (wall-clock) time. */
  total: number;
  rows: TimingRow[];
  /** The slowest step. */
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

/** Stages of an analysis; `null` if the report predates measuring them. */
export function analysisTimings(report: unknown): Timings | null {
  const t = obj(obj(report).timings);
  const rows = arr(t.stages).map((s) => {
    const o = obj(s);
    return { name: String(o.stage ?? ""), seconds: num(o.seconds) };
  });
  return finish(rows, num(t.total_seconds));
}

// Keys are the pass names the backend writes in the report.
const PASS_LABEL: Record<string, string> = {
  preparación: "Preparation",
  vocabulario: "Vocabulary",
  operaciones: "Operations",
  "reglas y decisiones": "Rules and decisions",
  flujos: "Operation flows",
  pantallas: "Screens",
  "validación y reparación": "Validation and repair",
  cobertura: "Coverage",
  "escritura y commit": "Write and commit",
};

/** Phases of a finished extraction; `null` if it did not measure them. */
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
  // Without `total_seconds` (older reports): the time from start to finish.
  const span =
    e?.started_at && e?.finished_at ? (Date.parse(e.finished_at) - Date.parse(e.started_at)) / 1000 : 0;
  return finish(rows, num(r.total_seconds) || span);
}

/** 1.5 → "1.5 s", 42 → "42 s", 372 → "6 min 12 s", 3840 → "1 h 4 min". */
export function formatSpan(s: number): string {
  if (s < 10) return `${(Math.round(s * 10) / 10).toLocaleString("en")} s`;
  const total = Math.round(s);
  if (total < 60) return `${total} s`;
  if (total < 3600) {
    const sec = total % 60;
    return sec ? `${Math.floor(total / 60)} min ${sec} s` : `${total / 60} min`;
  }
  return `${Math.floor(total / 3600)} h ${Math.round((total % 3600) / 60)} min`;
}
