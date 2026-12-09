import { describe, expect, it } from "vitest";
import type { FactoryHealth } from "../api/client";
import { buildMemoryLine, healthAlerts, offersFreeMemory } from "./factoryHealth";

const GB = 1024 ** 3;
const ok: FactoryHealth = {
  measured: true,
  disk_free_bytes: 35 * GB,
  disk_need_bytes: 10 * GB,
  mem_free_bytes: 7 * GB,
  mem_need_bytes: 4 * GB,
  builds_running: 0,
  builds_total: 1,
  waiting_tasks: 0,
  waiting_since: null,
  waiting_reason: "",
  blocked_by_machine: [],
  last_cleanup_at: null,
  last_cleanup: "",
  build_memory: [],
};
const now = Date.parse("2026-11-30T12:00:00Z");
const blocked = (seq: number, reason: string) => ({
  task_id: `t${seq}`,
  plan_id: "p",
  project_id: "pr",
  seq,
  title: "",
  reason,
  blocked_at: "2026-11-30T11:00:00Z",
});

describe("healthAlerts", () => {
  it("no avisa si todo va bien", () => {
    expect(healthAlerts(ok, now)).toEqual([]);
  });

  it("avisa de las tareas bloqueadas por memoria y por el sandbox caído", () => {
    const a = healthAlerts(
      {
        ...ok,
        blocked_by_machine: [
          blocked(3, "/: el sandbox se quedó sin memoria compilando (rustc terminó con SIGKILL)"),
          blocked(5, "El sandbox no pudo ejecutar las comprobaciones de /: ..."),
        ],
      },
      now,
    );
    expect(a.map((x) => x.level)).toEqual(["danger", "danger"]);
    expect(a[0]!.text).toContain("1 tarea bloqueada por falta de memoria");
    expect(a[0]!.text).toContain("#3");
    expect(a[1]!.text).toContain("sandbox no pudo ejecutarse");
  });

  it("avisa de la espera solo pasada media hora", () => {
    const waiting = {
      ...ok,
      waiting_tasks: 2,
      waiting_reason: "esperando recursos: 3,1 GB de disco libres de 10,0 GB (SANDBOX_MIN_DISK_GB)",
    };
    expect(healthAlerts({ ...waiting, waiting_since: "2026-11-30T11:45:00Z" }, now)).toEqual([]);
    const [a] = healthAlerts({ ...waiting, waiting_since: "2026-11-30T10:50:00Z" }, now);
    expect(a!.text).toBe("2 tareas esperan recursos desde hace 1 h 10 min: 3,1 GB de disco libres de 10,0 GB (SANDBOX_MIN_DISK_GB).");
  });

  it("avisa de los recursos justos y no de lo que no se pudo medir", () => {
    const [a] = healthAlerts({ ...ok, disk_free_bytes: 12 * GB, mem_free_bytes: 5 * GB }, now);
    expect(a!.level).toBe("warn");
    expect(a!.text).toContain("disco 12 GB libres");
    expect(a!.text).toContain("memoria 5.0 GB libres");
    expect(healthAlerts({ ...ok, disk_free_bytes: 0, mem_free_bytes: 0 }, now)).toEqual([]);
    expect(healthAlerts({ ...ok, measured: false, disk_free_bytes: 1 }, now)).toEqual([]);
  });

  it("ofrece liberar memoria solo con un aviso de memoria", () => {
    expect(offersFreeMemory(healthAlerts({ ...ok, disk_free_bytes: 11 * GB }, now))).toBe(false);
    expect(offersFreeMemory(healthAlerts({ ...ok, mem_free_bytes: 5 * GB }, now))).toBe(true);
    expect(
      offersFreeMemory(
        healthAlerts({ ...ok, blocked_by_machine: [blocked(3, "el sandbox se quedó sin memoria compilando")] }, now),
      ),
    ).toBe(true);
    expect(
      offersFreeMemory(healthAlerts({ ...ok, blocked_by_machine: [blocked(4, "el sandbox no responde")] }, now)),
    ).toBe(false);
  });
});

describe("memoria justa según el pico real", () => {
  const rust = (peak: number) => [{ ecosystem: "Rust", builds: 12, peak_max_bytes: peak, oom_killed: 0 }];

  it("no avisa si cabe otro build con margen sobre el pico real", () => {
    // 5 GB libres, límite 4 GB, pico 3 GB: 5 ≥ 4,5.
    expect(healthAlerts({ ...ok, mem_free_bytes: 5 * GB, build_memory: rust(3 * GB) }, now)).toEqual([]);
  });

  it("avisa si el margen sobre el pico real no llega", () => {
    const [a] = healthAlerts({ ...ok, mem_free_bytes: 4.2 * GB, build_memory: rust(3 * GB) }, now);
    expect(a!.memory).toBe(true);
  });

  it("avisa siempre si no llega a SANDBOX_MEMORY_MB, aunque el pico sea bajo", () => {
    const [a] = healthAlerts({ ...ok, mem_free_bytes: 3.5 * GB, build_memory: rust(1 * GB) }, now);
    expect(a!.text).toContain("memoria 3.5 GB libres");
  });
});

describe("memoria de los builds", () => {
  const mem = (ecosystem: string, peak: number, builds = 3, oom_killed = 0) => ({
    ecosystem,
    builds,
    peak_max_bytes: peak,
    oom_killed,
  });

  it("avisa si un ecosistema llega cerca de SANDBOX_MEMORY_MB", () => {
    const h = { ...ok, mem_need_bytes: 3 * GB, build_memory: [mem("Node", 1 * GB), mem("Rust", 2.8 * GB)] };
    const a = healthAlerts(h, now);
    expect(a).toHaveLength(1);
    expect(a[0]?.text).toContain("Rust llega a");
    expect(a[0]?.text).not.toContain("Node");
    expect(healthAlerts({ ...h, build_memory: [mem("Rust", 2 * GB)] }, now)).toEqual([]);
  });

  it("resume el pico por ecosistema", () => {
    expect(buildMemoryLine(ok)).toBe("");
    const line = buildMemoryLine({ ...ok, build_memory: [mem("Node", 1 * GB, 1), mem("Rust", 2 * GB, 4, 1)] });
    expect(line).toContain("Node");
    expect(line).toContain("(1 build)");
    expect(line).toContain("(4 builds, 1 sin memoria)");
  });
});
