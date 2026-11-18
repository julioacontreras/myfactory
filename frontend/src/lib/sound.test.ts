import { describe, expect, it } from "vitest";

import { extractionChime, planChime } from "./sound";

describe("avisos sonoros", () => {
  it("suena al terminar de planificar o de generar, no al parar ni al cargar", () => {
    expect(planChime("planning", "proposed")).toBe("done");
    expect(planChime("planning", "failed")).toBe("failed");
    expect(planChime("running", "done")).toBe("done");
    expect(planChime("running", "proposed")).toBeNull();
    expect(planChime(undefined, "done")).toBeNull();
    expect(planChime("done", "done")).toBeNull();
  });

  it("suena al terminar una extracción, no al pararla", () => {
    expect(extractionChime("running", "succeeded")).toBe("done");
    expect(extractionChime("running", "blocked")).toBe("failed");
    expect(extractionChime("running", "stopped")).toBeNull();
    expect(extractionChime("succeeded", "succeeded")).toBeNull();
  });
});
