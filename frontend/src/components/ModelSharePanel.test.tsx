// @vitest-environment jsdom
import { render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { describe, expect, it } from "vitest";

import type { CodeTask } from "../api/client";
import { ModelSharePanel } from "./ModelSharePanel";

const task = (status: string, profile: string, model: string, student_tried = false) =>
  ({ status, profile, model, student_tried }) as unknown as CodeTask;

describe("ModelSharePanel", () => {
  it("shows the split between the Student and Claude with their models", () => {
    render(
      <MemoryRouter>
        <ModelSharePanel
          projectId="p"
          tasks={[
            task("integrated", "local", "student"),
            task("integrated", "standard", "claude-sonnet-5-5", true),
            task("running", "standard", "claude-sonnet-5-5"),
            task("integrated", "local", "student"),
          ]}
        />
      </MemoryRouter>,
    );
    // Student 2 of 4; Claude after Student failed 1; Claude alone 1. One
    // legend dot per bar color.
    expect(screen.getAllByText("50 %", { selector: "strong" })).toHaveLength(1);
    expect(screen.getAllByText("25 %", { selector: "strong" })).toHaveLength(2);
    expect(screen.getByText(/Claude after Student failed/)).toBeTruthy();
    expect(screen.getByText(/50 % including the above/)).toBeTruthy();
    expect(screen.getByText(/Integrated by the Student: 2 of 3/)).toBeTruthy();
    expect(screen.getByText("student · 2")).toBeTruthy();
    expect(screen.getByText("claude-sonnet-5-5 · 2")).toBeTruthy();
  });

  it("renders nothing without tasks with a model", () => {
    const { container } = render(
      <MemoryRouter>
        <ModelSharePanel projectId="p" tasks={[task("proposed", "", "")]} />
      </MemoryRouter>,
    );
    expect(container.innerHTML).toBe("");
  });
});
