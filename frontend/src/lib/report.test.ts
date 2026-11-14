import { describe, expect, it } from "vitest";

import { countByEcosystem, severityOf, type Dependency } from "./report";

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
