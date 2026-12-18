import { describe, expect, it } from "vitest";

import { LOGS_LINE, isUntouchedTemplate, planIsBlank, planTemplate, withoutComments } from "./planTemplates";

describe("plan templates", () => {
  it("there is one per kind, with the module name", () => {
    expect(planTemplate("frontend", "web")).toMatch(/^# Plan for web/);
    expect(planTemplate("frontend", "web")).toContain("## Screens");
    expect(planTemplate("api", "shop")).toContain("## Resources and endpoints");
    expect(planTemplate("service", "payments")).toContain("## What each operation does");
    expect(planTemplate("service", " ")).toMatch(/^# Plan for the module/);
  });

  it("APIs and internal services include the logs line; the frontend does not", () => {
    expect(planTemplate("api", "shop")).toContain(`- ${LOGS_LINE}`);
    expect(planTemplate("service", "payments")).toContain(`- ${LOGS_LINE}`);
    expect(planTemplate("frontend", "web")).not.toContain(LOGS_LINE);
  });

  it("an unfilled template is blank", () => {
    for (const kind of ["frontend", "api", "service"] as const) {
      const t = planTemplate(kind, "x");
      expect(planIsBlank(t)).toBe(true);
      expect(isUntouchedTemplate(t)).toBe(true);
      const filled = t.replace("## Goal", "## Goal\nSell online.").replace("## Responsibility", "## Responsibility\nCharge.");
      expect(planIsBlank(filled)).toBe(false);
      expect(isUntouchedTemplate(filled)).toBe(false);
    }
    expect(planIsBlank("")).toBe(true);
    expect(planIsBlank("## Operations\n- Charge an order")).toBe(false);
  });

  it("changing the name does not count as touching it", () => {
    expect(isUntouchedTemplate(planTemplate("api", "other"))).toBe(true);
  });

  it("comments are not part of the plan", () => {
    expect(withoutComments("a <!-- b --> c\n<!-- unclosed")).toBe("a  c\n");
  });
});
