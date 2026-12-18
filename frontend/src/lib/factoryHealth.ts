// Factory alarm signals: what makes tasks wait or blocks them because of the
// machine and not their code.
import type { FactoryHealth } from "../api/client";
import { formatBytes } from "./format";

/** `memory`: the alert is about memory (freeing it is offered). */
export type Alert = { level: "warn" | "danger"; text: string; memory?: boolean };

/** Minutes waiting for resources after which an alert is raised. */
export const WAITING_MINUTES = 30;
/** Alert if the free amount drops below this many times what is needed. For
 *  memory, what is needed is the real peak of the measured builds (if any). */
export const LOW_FACTOR = 1.5;
/** Alert if a build's peak goes over this fraction of SANDBOX_MEMORY_MB. */
export const NEAR_LIMIT = 0.9;

/** Current alarms, most severe first. Empty if all is well. */
export function healthAlerts(h: FactoryHealth, now: number = Date.now()): Alert[] {
  const out: Alert[] = [];
  // "out of memory" (or the older "sin memoria") comes from the backend (task block reason).
  const memBlocked = h.blocked_by_machine.filter((t) => /out of memory|sin memoria/.test(t.reason));
  if (memBlocked.length > 0) {
    out.push({
      level: "danger",
      memory: true,
      text:
        `${plural(memBlocked.length, "task blocked", "tasks blocked")} by lack of memory in the last 24 h ` +
        `(${memBlocked.map((t) => `#${t.seq}`).join(", ")}): the build needs more than SANDBOX_MEMORY_MB.`,
    });
  }
  const down = h.blocked_by_machine.length - memBlocked.length;
  if (down > 0) {
    out.push({
      level: "danger",
      text: `${plural(down, "task blocked", "tasks blocked")} because the sandbox could not run in the last 24 h.`,
    });
  }
  if (h.waiting_tasks > 0 && h.waiting_since) {
    const minutes = Math.floor((now - Date.parse(h.waiting_since)) / 60_000);
    if (minutes >= WAITING_MINUTES) {
      out.push({
        level: "warn",
        // "waiting for resources: " (older: "esperando recursos: ") is the backend's prefix for the waiting reason.
        text: `${plural(h.waiting_tasks, "task has", "tasks have")} been waiting for resources for ${formatMinutes(minutes)}: ${h.waiting_reason.replace(/^(waiting for resources|esperando recursos): /, "")}.`,
      });
    }
  }
  if (h.measured) {
    const low: string[] = [];
    let memLow = false;
    if (h.disk_free_bytes > 0 && h.disk_free_bytes < h.disk_need_bytes * LOW_FACTOR) {
      low.push(`disk ${formatBytes(h.disk_free_bytes)} free (${formatBytes(h.disk_need_bytes)} needed)`);
    }
    if (h.mem_free_bytes > 0 && h.mem_free_bytes < memLowThreshold(h)) {
      memLow = true;
      low.push(`memory ${formatBytes(h.mem_free_bytes)} free (a build uses up to ${formatBytes(h.mem_need_bytes)})`);
    }
    if (low.length > 0) out.push({ level: "warn", memory: memLow, text: `Low resources: ${low.join("; ")}.` });
    const near = h.build_memory.filter((b) => h.mem_need_bytes > 0 && b.peak_max_bytes >= h.mem_need_bytes * NEAR_LIMIT);
    if (near.length > 0) {
      out.push({
        level: "warn",
        text:
          `Builds near their memory limit (${formatBytes(h.mem_need_bytes)}, SANDBOX_MEMORY_MB): ` +
          `${near.map((b) => `${b.ecosystem} reaches ${formatBytes(b.peak_max_bytes)}`).join(", ")}.`,
      });
    }
  }
  return out;
}

/** Free memory below which an alert is raised. The next build waits if the
 *  free amount does not reach SANDBOX_MEMORY_MB, so that always alerts. Above
 *  it, the margin is taken over the real peak of the measured builds, which
 *  usually stays well below the limit; without measurements, over the limit. */
export function memLowThreshold(h: FactoryHealth): number {
  const peak = Math.max(0, ...h.build_memory.map((b) => b.peak_max_bytes));
  if (peak === 0) return h.mem_need_bytes * LOW_FACTOR;
  return Math.max(h.mem_need_bytes, Math.min(peak, h.mem_need_bytes) * LOW_FACTOR);
}

/** "Memory peak per build: Node 1.2 GB (12) · Rust 2.6 GB (4)", or empty
 *  if none has been measured yet. */
export function buildMemoryLine(h: FactoryHealth): string {
  if (h.build_memory.length === 0) return "";
  const parts = h.build_memory.map((b) => {
    const oom = b.oom_killed > 0 ? `, ${b.oom_killed} out of memory` : "";
    return `${b.ecosystem} ${formatBytes(b.peak_max_bytes)} (${plural(b.builds, "build", "builds")}${oom})`;
  });
  return `Memory peak per build: ${parts.join(" · ")} · limit ${formatBytes(h.mem_need_bytes)}`;
}

/** Whether to offer freeing memory: some alert is about memory. */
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
