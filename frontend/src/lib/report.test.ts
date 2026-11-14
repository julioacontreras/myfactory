import { describe, expect, it } from "vitest";

import { countByEcosystem, moduleNameError, severityOf, type Dependency } from "./report";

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
