import { describe, expect, it } from "vitest";

import { extractionChime, planChime } from "./sound";

describe("sound alerts", () => {
  it("chimes when planning or generating finishes, not on stop or load", () => {
    expect(planChime("planning", "proposed")).toBe("done");
    expect(planChime("planning", "failed")).toBe("failed");
    expect(planChime("running", "done")).toBe("done");
    expect(planChime("running", "proposed")).toBeNull();
    expect(planChime(undefined, "done")).toBeNull();
    expect(planChime("done", "done")).toBeNull();
  });

  it("chimes when an extraction finishes, not when stopped", () => {
    expect(extractionChime("running", "succeeded")).toBe("done");
    expect(extractionChime("running", "blocked")).toBe("failed");
    expect(extractionChime("running", "stopped")).toBeNull();
    expect(extractionChime("succeeded", "succeeded")).toBeNull();
  });
});
