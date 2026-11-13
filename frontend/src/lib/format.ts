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

export function formatDate(iso?: string | null): string {
  if (!iso) return "";
  return new Date(iso).toLocaleString("es-ES", { dateStyle: "short", timeStyle: "medium" });
}

export const STATUS_STYLE: Record<string, string> = {
  started: "bg-sky-100 text-sky-800",
  progress: "bg-indigo-100 text-indigo-800",
  succeeded: "bg-emerald-100 text-emerald-800",
  failed: "bg-rose-100 text-rose-800",
  blocked: "bg-amber-100 text-amber-800",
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
