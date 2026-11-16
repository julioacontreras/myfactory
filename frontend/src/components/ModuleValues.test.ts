import { describe, expect, it } from "vitest";

import { envNameError } from "./ModuleValues";

describe("nombre de variable de entorno", () => {
  it("acepta nombres válidos", () => {
    expect(envNameError("DATABASE_URL")).toBe("");
    expect(envNameError("_x1")).toBe("");
    expect(envNameError("")).toBe("");
  });
  it("rechaza los que no lo son y los DEPLOY_*", () => {
    expect(envNameError("1A")).not.toBe("");
    expect(envNameError("api.X")).not.toBe("");
    expect(envNameError("DEPLOY_HOST")).toContain("proyecto");
  });
});
