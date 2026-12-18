import { describe, expect, it } from "vitest";

import { countByEcosystem, moduleNameError, severityOf, type Dependency } from "./report";
import type { Deploy, Value } from "../api/client";
import { currentRelease, DEPLOY_VALUES, deployValueProblem, publicUrl } from "../components/DeployCard";
import { budgetRatio } from "../pages/Settings";

describe("report", () => {
  it("counts dependencies by ecosystem", () => {
    const d = (ecosystem: string): Dependency => ({ ecosystem, name: "x", version: "", dev: false, manifest: "" });
    expect(countByEcosystem([d("npm"), d("PyPI"), d("npm")])).toEqual([
      ["npm", 2],
      ["PyPI", 1],
    ]);
  });

  it("labels severity and accepts unknown values", () => {
    expect(severityOf("HIGH").label).toBe("High");
    expect(severityOf("RARA").label).toBe("Unknown");
  });
});

describe("moduleNameError", () => {
  it("accepts names valid as a folder", () => {
    for (const ok of ["web", "api-pagos", "worker2", "a"]) expect(moduleNameError(ok)).toBe("");
  });

  it("rejects what myfactory-memory would reject", () => {
    for (const bad of ["", "Web", "1api", "mi web", "a/b", "-x", "ñu", "a".repeat(41)]) {
      expect(moduleNameError(bad), bad).not.toBe("");
    }
    expect(moduleNameError("legacy")).toContain("reserved");
    expect(moduleNameError("web", ["api", "web"])).toContain("already exists");
  });
});

describe("deployValueProblem", () => {
  const value = (is_secret: boolean): Value => ({
    name: "x",
    is_secret,
    destination: "",
    environment: "",
    updated_at: null,
    value: is_secret ? null : "v",
  });
  it("requires the mandatory ones and a secret SSH key", () => {
    const [host, key] = DEPLOY_VALUES;
    expect(deployValueProblem(host!, undefined)).toBe("missing");
    expect(deployValueProblem(host!, value(false))).toBe("");
    expect(deployValueProblem(key!, value(false))).toBe("must be secret");
    expect(deployValueProblem(key!, value(true))).toBe("");
    const optional = DEPLOY_VALUES.find((d) => d.name === "DEPLOY_USER")!;
    expect(deployValueProblem(optional, undefined)).toBe("");
  });
  it("the domain password is optional but secret", () => {
    const auth = DEPLOY_VALUES.find((d) => d.name === "DEPLOY_BASIC_AUTH")!;
    expect(deployValueProblem(auth, undefined)).toBe("");
    expect(deployValueProblem(auth, value(false))).toBe("must be secret");
  });
});

describe("publicUrl", () => {
  it("uses the domain with HTTPS and, without it, port 8080", () => {
    expect(publicUrl(" Pruebas.Ejemplo.com ", "1.2.3.4")).toBe("https://pruebas.ejemplo.com");
    expect(publicUrl("", "1.2.3.4")).toBe("http://1.2.3.4:8080");
    expect(publicUrl(undefined, undefined)).toBeUndefined();
  });
});

describe("currentRelease", () => {
  const d = (status: string, release: string): Deploy =>
    ({ status, release, id: release, env: [], warnings: [] }) as unknown as Deploy;
  it("is the one from the latest successful deployment", () => {
    expect(currentRelease([d("failed", "r3"), d("succeeded", "r1"), d("succeeded", "r2")])).toBe("r1");
    expect(currentRelease([d("failed", "r1")])).toBe("");
  });
});

describe("budgetRatio", () => {
  it("is the spent fraction, between 0 and 1", () => {
    expect(budgetRatio(50, 200)).toBe(0.25);
    expect(budgetRatio(300, 200)).toBe(1);
    expect(budgetRatio(5, 0)).toBe(0);
  });
});
