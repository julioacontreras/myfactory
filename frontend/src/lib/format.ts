// Utilidades de presentación.

export const shortCommit = (c?: string | null) => (c ? c.slice(0, 8) : "");

export function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  const units = ["KB", "MB", "GB"];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(v < 10 ? 1 : 0)} ${units[i]}`;
}

/** Cantidad de tokens corta: 850, 35 k, 1,2 M. */
export function formatTokens(n: number): string {
  if (n < 1000) return String(n);
  if (n < 1_000_000) {
    const k = n / 1000;
    return `${k.toLocaleString("es-ES", { maximumFractionDigits: k < 10 ? 1 : 0 })} k`;
  }
  const m = n / 1_000_000;
  return `${m.toLocaleString("es-ES", { maximumFractionDigits: m < 10 ? 1 : 0 })} M`;
}

/** Tokens usados (con la suscripción el coste es 0): el total y, aparte, los escritos. */
export function formatTokenUse(u: { tokens_read: number; tokens_written: number }): string {
  const total = u.tokens_read + u.tokens_written;
  if (total === 0) return "";
  return `${formatTokens(total)} tokens (${formatTokens(u.tokens_written)} escritos)`;
}

export function formatDate(iso?: string | null): string {
  if (!iso) return "";
  return new Date(iso).toLocaleString("es-ES", { dateStyle: "short", timeStyle: "medium" });
}

export const STATUS_STYLE: Record<string, string> = {
  started: "bg-link/15 text-link",
  progress: "bg-violet/20 text-[#c4a1ff]",
  succeeded: "bg-ok/15 text-ok",
  failed: "bg-danger/15 text-danger",
  blocked: "bg-warn/15 text-warn",
};

export const STATUS_LABEL: Record<string, string> = {
  started: "Iniciado",
  progress: "En curso",
  succeeded: "Correcto",
  failed: "Fallido",
  blocked: "Bloqueado",
};

/** Inserta pasos nuevos sin duplicar y los deja del más reciente al más antiguo. */
export function mergeSteps<T extends { id: number }>(current: T[], incoming: T[]): T[] {
  const byId = new Map(current.map((s) => [s.id, s]));
  for (const s of incoming) byId.set(s.id, s);
  return [...byId.values()].sort((a, b) => b.id - a.id);
}

interface TimedStep {
  id: number;
  service: string;
  job_id?: string | null;
  occurred_at?: string | null;
}

/**
 * Tiempo gastado hasta cada paso desde el primero de su trabajo (mismo servicio
 * y job_id) entre los pasos cargados. Sin entrada para el primero de cada
 * trabajo ni para los pasos sueltos (sin job_id).
 */
export function stepDurations(steps: TimedStep[]): Map<number, number> {
  const start = new Map<string, { id: number; t: number }>();
  for (const s of steps) {
    if (!s.job_id || !s.occurred_at) continue;
    const key = `${s.service}\u0000${s.job_id}`;
    const t = Date.parse(s.occurred_at);
    const cur = start.get(key);
    if (!cur || t < cur.t || (t === cur.t && s.id < cur.id)) start.set(key, { id: s.id, t });
  }
  const out = new Map<number, number>();
  for (const s of steps) {
    if (!s.job_id || !s.occurred_at) continue;
    const first = start.get(`${s.service}\u0000${s.job_id}`);
    if (first && first.id !== s.id) out.set(s.id, Date.parse(s.occurred_at) - first.t);
  }
  return out;
}

/** Tokens de una llamada (un paso de Tracking): leídos = entrada + caché. */
export function stepTokens(u: {
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
}): { tokens_read: number; tokens_written: number } {
  return {
    tokens_read: u.input_tokens + u.cache_read_tokens + u.cache_write_tokens,
    tokens_written: u.output_tokens,
  };
}
