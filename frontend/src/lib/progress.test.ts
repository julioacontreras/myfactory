import { describe, expect, it } from "vitest";

import type { CodeTask, Step } from "../api/client";
import { extractionProgress, formatDuration, remainingText, tasksProgress } from "./progress";

const T0 = Date.parse("2026-11-18T09:00:00Z");
const at = (s: number) => new Date(T0 + s * 1000).toISOString();

const step = (s: number, details: Record<string, unknown>, message = "Rules: operation flows"): Step =>
  ({ id: 1, message, details, occurred_at: at(s) }) as unknown as Step;

const task = (status: string, started?: number): CodeTask =>
  ({ status, started_at: started === undefined ? null : at(started) }) as unknown as CodeTask;

describe("extraction progress", () => {
  it("says the phase and subtracts what passed since it started", () => {
    const s = step(240, { phase: 4, phases: 6, label: "Operation flows", remaining_seconds: 300 });
    const p = extractionProgress(s, at(0), T0 + 300_000)!;
    expect(p.label).toBe("Phase 4 of 6: Operation flows");
    expect(p.elapsedSeconds).toBe(300);
    // 300 when the phase opened, 60 s later.
    expect(p.remainingSeconds).toBe(240);
    expect(p.fraction).toBeCloseTo(300 / 540);
  });

  it("without an estimate, advances by phase", () => {
    const p = extractionProgress(step(10, { phase: 2, phases: 6, label: "Operations" }), at(0), T0 + 20_000)!;
    expect(p.remainingSeconds).toBeNull();
    expect(p.fraction).toBeCloseTo(1 / 6);
    expect(remainingText(p)).toBe("");
  });

  it("before the first step, only the time", () => {
    const p = extractionProgress(null, at(0), T0 + 5_000)!;
    expect(p.label).toBe("Starting…");
    expect(p.fraction).toBe(0);
    expect(extractionProgress(null, null, T0)).toBeNull();
  });

  it("past the estimate, gives no negative times", () => {
    const p = extractionProgress(step(0, { phase: 5, phases: 6, label: "x", remaining_seconds: 60 }), at(0), T0 + 600_000)!;
    expect(p.remainingSeconds).toBe(0);
    expect(p.fraction).toBe(0.99);
    expect(remainingText(p)).toBe("taking longer than usual");
  });
});

describe("generation progress", () => {
  it("estimates with the pace of finished tasks", () => {
    const tasks = [task("integrated", 0), task("integrated", 0), task("running", 300), task("queued"), task("skipped")];
    const p = tasksProgress(tasks, T0 + 600_000)!;
    expect(p.label).toBe("2 of 4 tasks");
    // 600 s for 2: 2 left at 300 s each.
    expect(p.remainingSeconds).toBe(600);
    expect(p.fraction).toBeCloseTo(0.5);
  });

  it("does not estimate until one finishes", () => {
    const p = tasksProgress([task("running", 0), task("queued")], T0 + 60_000)!;
    expect(p.remainingSeconds).toBeNull();
    expect(p.fraction).toBe(0);
    expect(tasksProgress([task("queued")], T0)).toBeNull();
  });
});

describe("durations", () => {
  it("in seconds, minutes or hours", () => {
    expect(formatDuration(20)).toBe("20 s");
    expect(formatDuration(75)).toBe("1 min");
    expect(formatDuration(3700)).toBe("1 h 2 min");
  });
});
