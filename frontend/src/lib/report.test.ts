import { describe, expect, it } from "vitest";

import { countByEcosystem, moduleNameError, severityOf, type Dependency } from "./report";
import type { Value } from "../api/client";
import { DEPLOY_VALUES, deployValueProblem } from "../components/DeployCard";

describe("report", () => {
  it("cuenta dependencias por ecosistema", () => {
    const d = (ecosystem: string): Dependency => ({ ecosystem, name: "x", version: "", dev: false, manifest: "" });
    expect(countByEcosystem([d("npm"), d("PyPI"), d("npm")])).toEqual([
      ["npm", 2],
      ["PyPI", 1],
    ]);
  });

  it("traduce la gravedad y acepta valores desconocidos", () => {
    expect(severityOf("HIGH").label).toBe("Alta");
    expect(severityOf("RARA").label).toBe("Desconocida");
  });
});

describe("moduleNameError", () => {
  it("acepta nombres válidos como carpeta", () => {
    for (const ok of ["web", "api-pagos", "worker2", "a"]) expect(moduleNameError(ok)).toBe("");
  });

  it("rechaza lo que myfactory-memory rechazaría", () => {
    for (const bad of ["", "Web", "1api", "mi web", "a/b", "-x", "ñu", "a".repeat(41)]) {
      expect(moduleNameError(bad), bad).not.toBe("");
    }
    expect(moduleNameError("legacy")).toContain("reservado");
    expect(moduleNameError("web", ["api", "web"])).toContain("Ya hay");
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
  it("pide los obligatorios y que la clave SSH sea secreta", () => {
    const [host, key] = DEPLOY_VALUES;
    expect(deployValueProblem(host!, undefined)).toBe("falta");
    expect(deployValueProblem(host!, value(false))).toBe("");
    expect(deployValueProblem(key!, value(false))).toBe("debe ser secreto");
    expect(deployValueProblem(key!, value(true))).toBe("");
    const optional = DEPLOY_VALUES.find((d) => d.name === "DEPLOY_USER")!;
    expect(deployValueProblem(optional, undefined)).toBe("");
  });
});
