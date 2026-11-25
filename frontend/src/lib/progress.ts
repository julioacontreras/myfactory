// Progreso de un trabajo largo (extraer reglas, generar el código): cuánto
// lleva, en qué va y cuánto queda. Lo que queda es una estimación: sale de
// lo que tardaron trabajos anteriores o de lo que va de este; sin datos no
// se inventa.
import type { CodeTask, Step } from "../api/client";

export interface Progress {
  /** "Fase 4 de 6: Flujos de las operaciones", "3 de 8 tareas". */
  label: string;
  /** Entre 0 y 1. */
  fraction: number;
  elapsedSeconds: number;
  /** Lo que queda; null si no hay con qué estimarlo. */
  remainingSeconds: number | null;
}

const seconds = (ms: number) => Math.max(0, ms / 1000);
const num = (v: unknown): number | null => (typeof v === "number" && Number.isFinite(v) ? v : null);

/**
 * Progreso de una extracción de reglas: el último paso `rules.progress`
 * (con fase y estimación en `details`) y cuándo empezó.
 */
export function extractionProgress(step: Step | null | undefined, startedAt: string | null | undefined, now: number): Progress | null {
  if (!startedAt) return null;
  const elapsed = seconds(now - Date.parse(startedAt));
  const d = (step?.details ?? {}) as Record<string, unknown>;
  const phase = num(d.phase);
  const phases = num(d.phases);
  const label =
    phase && phases ? `Fase ${phase} de ${phases}: ${String(d.label ?? "")}` : step ? step.message.replace(/^Reglas: /, "") : "Empezando…";
  // Lo que quedaba al abrir la fase, menos lo que ha pasado desde entonces.
  const left = num(d.remaining_seconds);
  const since = step?.occurred_at ? seconds(now - Date.parse(step.occurred_at)) : 0;
  const remaining = left === null ? null : Math.max(0, left - since);
  return {
    label,
    fraction: fraction(elapsed, remaining, phase && phases ? (phase - 1) / phases : 0),
    elapsedSeconds: elapsed,
    remainingSeconds: remaining,
  };
}

/** Estados en los que una tarea ya no avanza más. */
const DONE = new Set(["integrated", "failed"]);
const OUT = new Set(["skipped", "cancelled", "split"]);

/**
 * Progreso de la generación del código: tareas terminadas de las del plan.
 * Lo que queda sale del ritmo de las terminadas (así cuentan las que van en
 * paralelo); hasta que termine una, no se estima.
 */
export function tasksProgress(tasks: CodeTask[], now: number): Progress | null {
  const counted = tasks.filter((t) => !OUT.has(t.status));
  const starts = counted.map((t) => t.started_at).filter((s): s is string => !!s).map(Date.parse);
  if (counted.length === 0 || starts.length === 0) return null;
  const done = counted.filter((t) => DONE.has(t.status)).length;
  const elapsed = seconds(now - Math.min(...starts));
  const left = counted.length - done;
  const remaining = done > 0 ? (elapsed / done) * left : null;
  return {
    label: `${done} de ${counted.length} ${counted.length === 1 ? "tarea" : "tareas"}`,
    fraction: fraction(elapsed, remaining, done / counted.length),
    elapsedSeconds: elapsed,
    remainingSeconds: remaining,
  };
}

/** Con estimación, por tiempo; sin ella, por lo hecho. Nunca llega al 100 % en marcha. */
function fraction(elapsed: number, remaining: number | null, byWork: number): number {
  const f = remaining === null ? byWork : elapsed / (elapsed + remaining || 1);
  return Math.min(0.99, Math.max(0, f));
}

/** 75 → "1 min", 3700 → "1 h 2 min", 20 → "20 s". */
export function formatDuration(s: number): string {
  const total = Math.round(s);
  if (total < 60) return `${total} s`;
  const min = Math.round(total / 60);
  if (min < 60) return `${min} min`;
  return `${Math.floor(min / 60)} h ${min % 60} min`;
}

/** "quedan ~4 min", "tarda más de lo habitual" o nada. */
export function remainingText(p: Progress): string {
  if (p.remainingSeconds === null) return "";
  if (p.remainingSeconds < 30) return "tarda más de lo habitual";
  return `quedan ~${formatDuration(p.remainingSeconds)}`;
}
