import { describe, expect, it } from "vitest";

import type { CodePlan, CodeTask, Step } from "../api/client";
import { planningProgress, planTimings, taskSeconds, taskStage, taskStages, typicalPlanning } from "./codeProgress";

const T0 = Date.parse("2026-11-18T09:00:00Z");
const at = (s: number) => new Date(T0 + s * 1000).toISOString();

let nextId = 1;
const step = (job: string, action: string, s: number, message = ""): Step =>
  ({ id: nextId++, job_id: job, action, message, occurred_at: at(s) }) as unknown as Step;

const plan = (extra: Partial<CodePlan> = {}): CodePlan =>
  ({ id: "p1", status: "planning", created_at: at(0), planning_seconds: 0, tasks: [], ...extra }) as unknown as CodePlan;

const task = (extra: Partial<CodeTask> = {}): CodeTask =>
  ({
    id: "t1",
    status: "running",
    cycles: 1,
    started_at: at(0),
    finished_at: null,
    program_seconds: 0,
    checks_seconds: 0,
    review_seconds: 0,
    integrate_seconds: 0,
    ...extra,
  }) as unknown as CodeTask;

describe("planning", () => {
  it("says the planner phase and estimates with previous plans", () => {
    const steps = [
      step("p1", "plan.start", 0),
      step("p1", "plan.codegen", 5),
      step("p1", "plan.planner", 6, "The planner splits the plan into tasks with claude-opus-5-5 (12 module files)"),
      step("otro", "plan.planner", 7, "from another plan"),
    ];
    const p = planningProgress(plan(), steps, [100, 140, 0, 120], T0 + 60_000)!;
    expect(p.label).toBe("Phase 3 of 3: The planner splits the plan into tasks with claude-opus-5-5 (12 module files)");
    expect(p.elapsedSeconds).toBe(60);
    // Median of 100, 120 and 140 (0 does not count): 60 s left.
    expect(p.remainingSeconds).toBe(60);
    expect(p.fraction).toBeCloseTo(0.5);
  });

  it("without previous plans advances by phase, and no bar once no longer planning", () => {
    const p = planningProgress(plan(), [step("p1", "plan.start", 0)], [], T0 + 10_000)!;
    expect(p.label).toBe("Phase 1 of 3: preparing the module");
    expect(p.remainingSeconds).toBeNull();
    expect(p.fraction).toBe(0);
    expect(planningProgress(plan({ status: "running" }), [], [], T0)).toBeNull();
    expect(typicalPlanning([])).toBe(0);
  });
});

describe("task stage", () => {
  it("is the task's latest stage step, not the model calls", () => {
    const steps = [
      step("t1", "task.start", 0),
      step("t1", "task.program", 1, "Coding cycle 1 with claude-opus-5-5"),
      step("t1", "llm.call", 30, "code_high with claude-opus-5-5"),
    ];
    expect(taskStage(task(), steps)).toEqual({ label: "Coding cycle 1 with claude-opus-5-5", since: at(1) });
    steps.push(step("t1", "task.verify", 40, "Verifying cycle 1: 3 files changed"));
    expect(taskStage(task({ status: "verifying" }), steps)?.label).toBe("Build and tests: cycle 1: 3 files changed");
    steps.push(step("t1", "task.reviewing", 50, "Checks passed: reviewing the diff with claude-sonnet-5-5"));
    expect(taskStage(task({ status: "verifying" }), steps)?.label).toBe(
      "Checks passed: reviewing the diff with claude-sonnet-5-5",
    );
  });

  it("without loaded steps uses its status; a finished one has no stage", () => {
    expect(taskStage(task({ cycles: 2 }), [])).toEqual({ label: "Coding cycle 2", since: null });
    expect(taskStage(task({ status: "integrated" }), [])).toBeNull();
  });

  it("measures how long it has run or took, and its timed stages", () => {
    expect(taskSeconds(task(), T0 + 90_000)).toBe(90);
    expect(taskSeconds(task({ finished_at: at(300) }), T0 + 999_000)).toBe(300);
    expect(taskSeconds(task({ started_at: null }), T0)).toBeNull();
    // After stopping the plan, a pending one stops counting.
    expect(taskSeconds(task({ status: "proposed" }), T0 + 90_000)).toBeNull();
    expect(taskSeconds(task({ status: "proposed", finished_at: at(60) }), T0 + 90_000)).toBe(60);
    expect(taskStages(task({ program_seconds: 240, checks_seconds: 30, integrate_seconds: 1 }))).toEqual([
      ["coding", 240],
      ["build and tests", 30],
      ["integration", 1],
    ]);
  });
});

describe("where the plan's time goes", () => {
  it("sums each stage over all tasks and marks the slowest", () => {
    const t = planTimings(
      plan({
        status: "done",
        planning_seconds: 120,
        tasks: [
          task({ program_seconds: 400, checks_seconds: 40, review_seconds: 10 }),
          task({ id: "t2", program_seconds: 200, checks_seconds: 20, integrate_seconds: 2 }),
        ],
      }),
    )!;
    expect(t.rows.map((r) => [r.name, r.seconds])).toEqual([
      ["Planning", 120],
      ["Coding", 600],
      ["Build and tests", 60],
      ["Review", 10],
      ["Integration", 2],
    ]);
    expect(t.total).toBe(792);
    expect(t.slowest).toBe("Coding");
    expect(planTimings(plan())).toBeNull();
  });
});
