import { describe, expect, it } from "vitest";

import { envNameError } from "./ModuleValues";

describe("environment variable name", () => {
  it("accepts valid names", () => {
    expect(envNameError("DATABASE_URL")).toBe("");
    expect(envNameError("_x1")).toBe("");
    expect(envNameError("")).toBe("");
  });
  it("rejects invalid ones and DEPLOY_*", () => {
    expect(envNameError("1A")).not.toBe("");
    expect(envNameError("api.X")).not.toBe("");
    expect(envNameError("DEPLOY_HOST")).toContain("project");
  });
});
