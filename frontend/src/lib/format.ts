// Presentation helpers.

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

/** Short token count: 850, 35 k, 1.2 M. */
export function formatTokens(n: number): string {
  if (n < 1000) return String(n);
  if (n < 1_000_000) {
    const k = n / 1000;
    return `${k.toLocaleString("en", { maximumFractionDigits: k < 10 ? 1 : 0 })} k`;
  }
  const m = n / 1_000_000;
  return `${m.toLocaleString("en", { maximumFractionDigits: m < 10 ? 1 : 0 })} M`;
}

/** Tokens used (with the subscription the cost is 0): the total and, separately, the written ones. */
export function formatTokenUse(u: { tokens_read: number; tokens_written: number }): string {
  const total = u.tokens_read + u.tokens_written;
  if (total === 0) return "";
  return `${formatTokens(total)} tokens (${formatTokens(u.tokens_written)} written)`;
}

export function formatDate(iso?: string | null): string {
  if (!iso) return "";
  return new Date(iso).toLocaleString("en", { dateStyle: "short", timeStyle: "medium" });
}

export const STATUS_STYLE: Record<string, string> = {
  started: "bg-link/15 text-link",
  progress: "bg-violet/20 text-[#c4a1ff]",
  succeeded: "bg-ok/15 text-ok",
  failed: "bg-danger/15 text-danger",
  blocked: "bg-warn/15 text-warn",
};

export const STATUS_LABEL: Record<string, string> = {
  started: "Started",
  progress: "In progress",
  succeeded: "Succeeded",
  failed: "Failed",
  blocked: "Blocked",
};

/** Inserts new steps without duplicates and orders them newest first. */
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
 * Time spent up to each step since the first step of its job (same service
 * and job_id) among the loaded steps. No entry for the first step of each job
 * nor for standalone steps (without job_id).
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

/** Tokens of a call (a Tracking step): read = input + cache. */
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
