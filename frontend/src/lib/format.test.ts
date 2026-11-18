import { describe, expect, it } from "vitest";

import { formatBytes, mergeSteps, shortCommit, stepDurations } from "./format";

describe("format", () => {
  it("acorta commits", () => {
    expect(shortCommit("0123456789abcdef")).toBe("01234567");
    expect(shortCommit(null)).toBe("");
  });

  it("formatea tamaños", () => {
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(20 * 1024 * 1024)).toBe("20 MB");
  });

  it("mezcla pasos sin duplicar, del más reciente al más antiguo", () => {
    const merged = mergeSteps(
      [
        { id: 3, v: "a" },
        { id: 1, v: "b" },
      ],
      [
        { id: 2, v: "c" },
        { id: 3, v: "a2" },
      ],
    );
    expect(merged).toEqual([
      { id: 3, v: "a2" },
      { id: 2, v: "c" },
      { id: 1, v: "b" },
    ]);
  });

  it("mide cada paso desde el primero de su trabajo", () => {
    const at = (s: number) => new Date(Date.UTC(2026, 10, 18, 15, 0, s)).toISOString();
    const d = stepDurations([
      { id: 4, service: "ship", job_id: "j1", occurred_at: at(50) },
      { id: 3, service: "memory", job_id: null, occurred_at: at(40) },
      { id: 2, service: "ship", job_id: "j1", occurred_at: at(20) },
      { id: 1, service: "ship", job_id: "j1", occurred_at: at(5) },
    ]);
    expect(d.get(4)).toBe(45_000);
    expect(d.get(2)).toBe(15_000);
    expect(d.has(1)).toBe(false);
    expect(d.has(3)).toBe(false);
  });
});
