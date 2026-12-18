import { describe, expect, it } from "vitest";

import type { Analysis } from "../api/client";
import { analyzeFlow, type AnalyzeInput } from "./analyzeFlow";

const analysis = (status: string): Analysis =>
  ({ id: "a1", status, path: "legacy/web", commit: "abcdef1234567890" }) as unknown as Analysis;

const input = (o: Partial<AnalyzeInput> = {}): AnalyzeInput => ({
  imports: [],
  repos: 0,
  importing: null,
  latest: null,
  running: false,
  proposed: 0,
  created: 0,
  hasReport: false,
  ...o,
});

const states = (i: AnalyzeInput) => analyzeFlow(i).stages.map((s) => s.state);

describe("analyzeFlow", () => {
  it("with no code, importing is due", () => {
    const f = analyzeFlow(input());
    expect(states(input())).toEqual(["todo", "pending", "pending"]);
    expect(f.current).toBe("source");
  });

  it("while importing, Source is running", () => {
    const f = analyzeFlow(input({ importing: "git" }));
    expect(f.stages[0]).toMatchObject({ state: "running", detail: "Fetching the repository…" });
  });

  it("with code and no analysis, analyzing is due", () => {
    const f = analyzeFlow(input({ imports: ["web"] }));
    expect(f.stages.map((s) => s.state)).toEqual(["done", "todo", "pending"]);
    expect(f.current).toBe("analysis");
  });

  it("a running analysis shows its latest step", () => {
    const f = analyzeFlow(input({ imports: ["web"], latest: analysis("running"), running: true, progress: "Reading routes" }));
    expect(f.stages[1]).toMatchObject({ state: "running", detail: "Reading routes" });
  });

  it("a failed analysis is an error", () => {
    expect(states(input({ imports: ["web"], latest: analysis("failed") }))).toEqual(["done", "error", "pending"]);
  });

  it("with proposals, creating the modules is due", () => {
    const f = analyzeFlow(
      input({ imports: ["web"], latest: analysis("succeeded"), hasReport: true, proposed: 3, created: 1 }),
    );
    expect(f.stages.map((s) => s.state)).toEqual(["done", "done", "todo"]);
    expect(f.stages[2]!.detail).toBe("1 of 3 modules created");
    expect(f.current).toBe("code");
  });

  it("all done when the proposals are already modules", () => {
    const f = analyzeFlow(
      input({ imports: ["web"], latest: analysis("succeeded"), hasReport: true, proposed: 2, created: 2 }),
    );
    expect(f.stages.map((s) => s.state)).toEqual(["done", "done", "done"]);
    expect(f.stages[1]!.detail).toBe("Analyzed · abcdef12");
  });
});
