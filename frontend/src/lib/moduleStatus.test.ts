import { describe, expect, it } from "vitest";

import { MODULE_STATUS, anyProcessing, moduleStatus } from "./moduleStatus";

describe("module status", () => {
  it("recognizes the API states", () => {
    expect(moduleStatus("processing")).toBe("processing");
    expect(moduleStatus("stopped")).toBe("stopped");
    expect(moduleStatus("otro")).toBeNull();
    expect(moduleStatus(undefined)).toBeNull();
    expect(MODULE_STATUS.done.label).toBe("Ready");
  });

  it("knows whether to keep refreshing", () => {
    expect(anyProcessing([{ status: "done" }, { status: "processing" }])).toBe(
      true,
    );
    expect(anyProcessing([{ status: "new" }, {}])).toBe(false);
  });
});
