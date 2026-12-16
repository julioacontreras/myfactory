// @vitest-environment jsdom
import { render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { describe, expect, it } from "vitest";

import type { CodeTask } from "../api/client";
import { ModelSharePanel } from "./ModelSharePanel";

const task = (status: string, profile: string, model: string, student_tried = false) =>
  ({ status, profile, model, student_tried }) as unknown as CodeTask;

describe("ModelSharePanel", () => {
  it("muestra el reparto entre el Student y Claude con sus modelos", () => {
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
    // Student 2 de 4; Claude tras fallar el Student 1; Claude solo 1. Un
    // punto de leyenda por color de la barra.
    expect(screen.getAllByText("50 %", { selector: "strong" })).toHaveLength(1);
    expect(screen.getAllByText("25 %", { selector: "strong" })).toHaveLength(2);
    expect(screen.getByText(/Claude tras fallar el Student/)).toBeTruthy();
    expect(screen.getByText(/50 % con las anteriores/)).toBeTruthy();
    expect(screen.getByText(/Integradas por el Student: 2 de 3/)).toBeTruthy();
    expect(screen.getByText("student · 2")).toBeTruthy();
    expect(screen.getByText("claude-sonnet-5-5 · 2")).toBeTruthy();
  });

  it("no sale sin tareas con modelo", () => {
    const { container } = render(
      <MemoryRouter>
        <ModelSharePanel projectId="p" tasks={[task("proposed", "", "")]} />
      </MemoryRouter>,
    );
    expect(container.innerHTML).toBe("");
  });
});
