// Señales de alarma de la fábrica: lo que hace esperar o bloquea tareas por
// la máquina y no por su código.
import type { FactoryHealth } from "../api/client";
import { formatBytes } from "./format";

/** `memory`: el aviso es por memoria (se ofrece liberarla). */
export type Alert = { level: "warn" | "danger"; text: string; memory?: boolean };

/** Minutos esperando recursos a partir de los que se avisa. */
export const WAITING_MINUTES = 30;
/** Se avisa si lo libre baja de esto veces lo que hace falta. */
export const LOW_FACTOR = 1.5;

/** Las alarmas que hay ahora, la más grave primero. Vacío si todo va bien. */
export function healthAlerts(h: FactoryHealth, now: number = Date.now()): Alert[] {
  const out: Alert[] = [];
  const memBlocked = h.blocked_by_machine.filter((t) => t.reason.includes("sin memoria"));
  if (memBlocked.length > 0) {
    out.push({
      level: "danger",
      memory: true,
      text:
        `${plural(memBlocked.length, "tarea bloqueada", "tareas bloqueadas")} por falta de memoria en las últimas 24 h ` +
        `(${memBlocked.map((t) => `#${t.seq}`).join(", ")}): el build necesita más que SANDBOX_MEMORY_MB.`,
    });
  }
  const down = h.blocked_by_machine.length - memBlocked.length;
  if (down > 0) {
    out.push({
      level: "danger",
      text: `${plural(down, "tarea bloqueada", "tareas bloqueadas")} porque el sandbox no pudo ejecutarse en las últimas 24 h.`,
    });
  }
  if (h.waiting_tasks > 0 && h.waiting_since) {
    const minutes = Math.floor((now - Date.parse(h.waiting_since)) / 60_000);
    if (minutes >= WAITING_MINUTES) {
      out.push({
        level: "warn",
        text: `${plural(h.waiting_tasks, "tarea espera", "tareas esperan")} recursos desde hace ${formatMinutes(minutes)}: ${h.waiting_reason.replace(/^esperando recursos: /, "")}.`,
      });
    }
  }
  if (h.measured) {
    const low: string[] = [];
    let memLow = false;
    if (h.disk_free_bytes > 0 && h.disk_free_bytes < h.disk_need_bytes * LOW_FACTOR) {
      low.push(`disco ${formatBytes(h.disk_free_bytes)} libres (hacen falta ${formatBytes(h.disk_need_bytes)})`);
    }
    if (h.mem_free_bytes > 0 && h.mem_free_bytes < h.mem_need_bytes * LOW_FACTOR) {
      memLow = true;
      low.push(`memoria ${formatBytes(h.mem_free_bytes)} libres (un build usa hasta ${formatBytes(h.mem_need_bytes)})`);
    }
    if (low.length > 0) out.push({ level: "warn", memory: memLow, text: `Recursos justos: ${low.join("; ")}.` });
  }
  return out;
}

/** Si hay que ofrecer liberar memoria: algún aviso es por memoria. */
export function offersFreeMemory(alerts: Alert[]): boolean {
  return alerts.some((a) => a.memory);
}

function plural(n: number, one: string, many: string): string {
  return n === 1 ? `1 ${one}` : `${n} ${many}`;
}

function formatMinutes(m: number): string {
  if (m < 60) return `${m} min`;
  const h = Math.floor(m / 60);
  return m % 60 ? `${h} h ${m % 60} min` : `${h} h`;
}
