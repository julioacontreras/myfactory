import { describe, expect, it } from "vitest";

import type { CodePlan, ModuleRules } from "../api/client";
import { moduleFlow } from "./moduleFlow";

const rules = (o: Partial<ModuleRules> & { extraction?: unknown } = {}): ModuleRules =>
  ({ approved: false, files: {}, ...o }) as unknown as ModuleRules;
const approved = rules({
  approved: true,
  files: { rules: {} },
  rules_approved_at: "2026-11-20T10:00:00Z",
});
const task = (status: string, started = true) => ({
  status,
  started_at: started ? "2026-11-20T12:00:00Z" : null,
});
const plan = (status: string, tasks: ReturnType<typeof task>[] = [], created_at = "2026-11-20T11:00:00Z") =>
  ({ status, tasks, created_at }) as unknown as CodePlan;

const states = (f: ReturnType<typeof moduleFlow>) => f.stages.map((s) => s.state);

describe("moduleFlow", () => {
  it("with no rules, writing them is due", () => {
    const f = moduleFlow(rules(), null);
    expect(states(f)).toEqual(["todo", "pending", "pending"]);
    expect(f.current).toBe("rules");
  });

  it("while they are being written, the rules step is running", () => {
    const f = moduleFlow(rules({ extraction: { status: "running" } as never }), null);
    expect(f.stages[0]!.state).toBe("running");
  });

  it("a failed extraction with no rules is an error", () => {
    const f = moduleFlow(rules({ extraction: { status: "failed" } as never }), null);
    expect(f.stages[0]!.state).toBe("error");
  });

  it("unapproved rules: approving them is due", () => {
    const f = moduleFlow(rules({ files: { rules: {} } }), null);
    expect(f.stages[0]).toMatchObject({ state: "todo", detail: "Pending approval" });
    expect(f.current).toBe("rules");
  });

  it("approved and with no plan, planning is due", () => {
    const f = moduleFlow(approved, null);
    expect(states(f)).toEqual(["done", "todo", "pending"]);
    expect(f.current).toBe("plan");
  });

  it("plan being planned and proposed", () => {
    expect(moduleFlow(approved, plan("planning")).stages[1]!.state).toBe("running");
    const f = moduleFlow(approved, plan("proposed", [task("proposed", false), task("proposed", false)]));
    expect(f.stages[1]).toMatchObject({ state: "todo", detail: "2 tasks to approve" });
  });

  it("generating: counts the integrated tasks", () => {
    const f = moduleFlow(approved, plan("running", [task("integrated"), task("running"), task("skipped", false)]));
    expect(states(f)).toEqual(["done", "done", "running"]);
    expect(f.stages[2]!.detail).toBe("Generating · 1 of 2 tasks");
    expect(f.current).toBe("code");
  });

  it("paused: waits for you to resume it", () => {
    const f = moduleFlow(approved, plan("paused", [task("integrated"), task("queued")]));
    expect(f.stages[2]).toMatchObject({ state: "todo", detail: "Paused · 1 of 2 tasks" });
    expect(f.current).toBe("code");
  });

  it("finished with failures is an error; without them, done", () => {
    expect(moduleFlow(approved, plan("done", [task("integrated"), task("failed")])).stages[2]!.state).toBe("error");
    const ok = moduleFlow(approved, plan("done", [task("integrated")]));
    expect(states(ok)).toEqual(["done", "done", "done"]);
    expect(ok.current).toBe("code");
  });

  it("if planning fails, the error is in the plan", () => {
    const f = moduleFlow(approved, plan("failed"));
    expect(states(f)).toEqual(["done", "error", "pending"]);
  });

  it("a plan older than the rules approval does not count", () => {
    const f = moduleFlow(approved, plan("done", [task("integrated")], "2026-11-19T00:00:00Z"));
    expect(f.planIsCurrent).toBe(false);
    expect(states(f)).toEqual(["done", "todo", "pending"]);
  });

  it("in an api, a plan for other endpoints does not count", () => {
    const done = { ...plan("done", [task("integrated")]), endpoints: ["Login"] } as CodePlan;
    expect(moduleFlow(approved, done, new Set(["Login"])).planIsCurrent).toBe(true);
    const more = moduleFlow(approved, done, new Set(["Login", "Logout"]));
    expect(more.planIsCurrent).toBe(false);
    expect(states(more)).toEqual(["done", "todo", "pending"]);
    // Without a selection (not an api), only the rules count.
    expect(moduleFlow(approved, done).planIsCurrent).toBe(true);
  });
});
