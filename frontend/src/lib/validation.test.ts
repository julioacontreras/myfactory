import { describe, expect, it } from "vitest";

import type { Module, Validation, ValidationCase } from "../api/client";
import { casesByPhase, latestFor, moduleState, verifiable } from "./validation";

const val = (v: Partial<Validation>): Validation =>
  ({
    id: "v1",
    project_id: "p",
    module_ids: [],
    status: "passed",
    requested_by: "",
    commit: "",
    error: "",
    stage: "",
    modules: [],
    cases: [],
    passed: 0,
    failed: 0,
    skipped: 0,
    ...v,
  }) as Validation;

const mod = (m: Partial<Validation["modules"][number]>) => ({
  module_id: "m1",
  module: "pedidos",
  kind: "service",
  built: true,
  build_output: "",
  started: true,
  start_output: "",
  passed: 3,
  failed: 0,
  skipped: 0,
  ...m,
});

const kase = (c: Partial<ValidationCase>): ValidationCase =>
  ({
    id: "c1",
    module: "pedidos",
    phase: "isolated",
    transport: "grpc",
    operation: "GetOrder",
    kind: "minimal",
    description: "",
    request: "",
    expected: "",
    actual: "",
    passed: true,
    skipped: false,
    ms: 1,
    tracking_id: "v1:c1",
    ...c,
  }) as ValidationCase;

describe("Verifier", () => {
  it("only api and service modules are verified", () => {
    const ms = [
      { id: "1", kind: "frontend" },
      { id: "2", kind: "api" },
      { id: "3", kind: "service" },
    ] as Module[];
    expect(verifiable(ms).map((m) => m.id)).toEqual(["2", "3"]);
  });

  it("a module's latest validation: its own or the all-modules one", () => {
    const vs = [val({ id: "a", module_ids: ["otro"] }), val({ id: "b", module_ids: [] }), val({ id: "c", module_ids: ["m1"] })];
    expect(latestFor(vs, "m1")?.id).toBe("b");
    expect(latestFor(vs, "otro")?.id).toBe("a");
  });

  it("a module's state says why it fails", () => {
    expect(moduleState(undefined, "pedidos").label).toBe("Not verified");
    expect(moduleState(val({ status: "running", stage: "build" }), "pedidos").detail).toBe("Building");
    const noBuild = val({ status: "failed", modules: [mod({ built: false, build_output: "Compiling\nerror[E0425]: cannot find value\nmore" })] });
    expect(moduleState(noBuild, "pedidos")).toMatchObject({ label: "Does not build", detail: "error[E0425]: cannot find value" });
    expect(moduleState(val({ modules: [mod({ started: false, start_output: "pedidos no escucha en pedidos:50051" })] }), "pedidos").label).toBe("Does not start");
    expect(moduleState(val({ modules: [mod({ failed: 2, passed: 1 })] }), "pedidos").label).toBe("2 failing");
    expect(moduleState(val({ modules: [mod({})] }), "pedidos")).toMatchObject({ label: "Passes", detail: "3 cases" });
  });

  it("cases by phase, failures first", () => {
    const g = casesByPhase(
      [
        kase({ id: "c1", phase: "connected" }),
        kase({ id: "c2", passed: false }),
        kase({ id: "c3" }),
        kase({ id: "c4", module: "otro" }),
      ],
      "pedidos",
    );
    expect(g.map((x) => x.phase.id)).toEqual(["isolated", "connected"]);
    expect(g[0]?.cases.map((c) => c.id)).toEqual(["c2", "c3"]);
  });
});
