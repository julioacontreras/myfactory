import { describe, expect, it } from "vitest";

import { MODULE_STATUS, anyProcessing, moduleStatus } from "./moduleStatus";

describe("estado del módulo", () => {
  it("reconoce los estados de la API", () => {
    expect(moduleStatus("processing")).toBe("processing");
    expect(moduleStatus("stopped")).toBe("stopped");
    expect(moduleStatus("otro")).toBeNull();
    expect(moduleStatus(undefined)).toBeNull();
    expect(MODULE_STATUS.done.label).toBe("Listo");
  });

  it("sabe si hay que seguir refrescando", () => {
    expect(anyProcessing([{ status: "done" }, { status: "processing" }])).toBe(
      true,
    );
    expect(anyProcessing([{ status: "new" }, {}])).toBe(false);
  });
});
