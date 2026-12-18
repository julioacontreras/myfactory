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
  it("does not alert if all is well", () => {
    expect(healthAlerts(ok, now)).toEqual([]);
  });

  it("alerts on tasks blocked by memory and by a down sandbox", () => {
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
    expect(a[0]!.text).toContain("1 task blocked by lack of memory");
    expect(a[0]!.text).toContain("#3");
    expect(a[1]!.text).toContain("sandbox could not run");
  });

  it("alerts on waiting only after half an hour", () => {
    const waiting = {
      ...ok,
      waiting_tasks: 2,
      waiting_reason: "waiting for resources: 3.1 GB of free disk out of 10.0 GB (SANDBOX_MIN_DISK_GB)",
    };
    expect(healthAlerts({ ...waiting, waiting_since: "2026-11-30T11:45:00Z" }, now)).toEqual([]);
    const [a] = healthAlerts({ ...waiting, waiting_since: "2026-11-30T10:50:00Z" }, now);
    expect(a!.text).toBe("2 tasks have been waiting for resources for 1 h 10 min: 3.1 GB of free disk out of 10.0 GB (SANDBOX_MIN_DISK_GB).");
    // Reasons already stored with the old Spanish prefix keep working.
    const [old] = healthAlerts({ ...waiting, waiting_reason: "esperando recursos: 3,1 GB", waiting_since: "2026-11-30T10:50:00Z" }, now);
    expect(old!.text).toContain("for 1 h 10 min: 3,1 GB.");
  });

  it("alerts on low resources and not on what could not be measured", () => {
    const [a] = healthAlerts({ ...ok, disk_free_bytes: 12 * GB, mem_free_bytes: 5 * GB }, now);
    expect(a!.level).toBe("warn");
    expect(a!.text).toContain("disk 12 GB free");
    expect(a!.text).toContain("memory 5.0 GB free");
    expect(healthAlerts({ ...ok, disk_free_bytes: 0, mem_free_bytes: 0 }, now)).toEqual([]);
    expect(healthAlerts({ ...ok, measured: false, disk_free_bytes: 1 }, now)).toEqual([]);
  });

  it("offers freeing memory only with a memory alert", () => {
    expect(offersFreeMemory(healthAlerts({ ...ok, disk_free_bytes: 11 * GB }, now))).toBe(false);
    expect(offersFreeMemory(healthAlerts({ ...ok, mem_free_bytes: 5 * GB }, now))).toBe(true);
    expect(
      offersFreeMemory(
        healthAlerts({ ...ok, blocked_by_machine: [blocked(3, "el sandbox se quedó sin memoria compilando")] }, now),
      ),
    ).toBe(true);
    expect(
      offersFreeMemory(
        healthAlerts({ ...ok, blocked_by_machine: [blocked(3, "the sandbox ran out of memory during the build")] }, now),
      ),
    ).toBe(true);
    expect(
      offersFreeMemory(healthAlerts({ ...ok, blocked_by_machine: [blocked(4, "el sandbox no responde")] }, now)),
    ).toBe(false);
  });
});

describe("low memory according to the real peak", () => {
  const rust = (peak: number) => [{ ecosystem: "Rust", builds: 12, peak_max_bytes: peak, oom_killed: 0 }];

  it("does not alert if another build fits with margin over the real peak", () => {
    // 5 GB free, 4 GB limit, 3 GB peak: 5 ≥ 4.5.
    expect(healthAlerts({ ...ok, mem_free_bytes: 5 * GB, build_memory: rust(3 * GB) }, now)).toEqual([]);
  });

  it("alerts if the margin over the real peak is not enough", () => {
    const [a] = healthAlerts({ ...ok, mem_free_bytes: 4.2 * GB, build_memory: rust(3 * GB) }, now);
    expect(a!.memory).toBe(true);
  });

  it("always alerts below SANDBOX_MEMORY_MB, even with a low peak", () => {
    const [a] = healthAlerts({ ...ok, mem_free_bytes: 3.5 * GB, build_memory: rust(1 * GB) }, now);
    expect(a!.text).toContain("memory 3.5 GB free");
  });
});

describe("build memory", () => {
  const mem = (ecosystem: string, peak: number, builds = 3, oom_killed = 0) => ({
    ecosystem,
    builds,
    peak_max_bytes: peak,
    oom_killed,
  });

  it("alerts if an ecosystem gets close to SANDBOX_MEMORY_MB", () => {
    const h = { ...ok, mem_need_bytes: 3 * GB, build_memory: [mem("Node", 1 * GB), mem("Rust", 2.8 * GB)] };
    const a = healthAlerts(h, now);
    expect(a).toHaveLength(1);
    expect(a[0]?.text).toContain("Rust reaches");
    expect(a[0]?.text).not.toContain("Node");
    expect(healthAlerts({ ...h, build_memory: [mem("Rust", 2 * GB)] }, now)).toEqual([]);
  });

  it("summarizes the peak per ecosystem", () => {
    expect(buildMemoryLine(ok)).toBe("");
    const line = buildMemoryLine({ ...ok, build_memory: [mem("Node", 1 * GB, 1), mem("Rust", 2 * GB, 4, 1)] });
    expect(line).toContain("Node");
    expect(line).toContain("(1 build)");
    expect(line).toContain("(4 builds, 1 out of memory)");
  });
});
