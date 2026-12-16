// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { api, type CodeTask } from "../api/client";
import { StudentReviewPanel } from "./StudentReviewPanel";

const review = (decision = "", note = "") => ({
  path: "invoice/src/ops/get_tenant.rs",
  diff: "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-viejo\n+// del Student",
  review: "Cumple los criterios",
  version: "m0001",
  decision,
  note,
  decided_by: decision ? "web" : "",
});

const task = (status: string, sr: ReturnType<typeof review> | null) =>
  ({ id: "t1", seq: 3, status, student_review: sr }) as unknown as CodeTask;

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("StudentReviewPanel", () => {
  it("no pinta nada si el Student no esperó revisión", () => {
    const { container } = render(<StudentReviewPanel task={task("integrated", null)} onChanged={() => {}} />);
    expect(container.innerHTML).toBe("");
  });

  it("enseña el diff y rechaza con la nota para Claude", async () => {
    const spy = vi.spyOn(api, "reviewStudentTask").mockResolvedValue({} as CodeTask);
    const changed = vi.fn();
    render(<StudentReviewPanel task={task("awaiting_review", review())} onChanged={changed} />);
    expect(screen.getByText("+// del Student")).toBeTruthy();
    expect(screen.getByText("Cumple los criterios")).toBeTruthy();
    fireEvent.change(screen.getByLabelText(/Nota sobre el trabajo del Student/), {
      target: { value: " falta validar el slug " },
    });
    fireEvent.click(screen.getByText("Rechazar: que la haga Claude"));
    await waitFor(() => expect(changed).toHaveBeenCalled());
    expect(spy).toHaveBeenCalledWith("t1", false, "falta validar el slug");
  });

  it("una vez decidido, dice qué se decidió y no deja volver a decidir", () => {
    render(<StudentReviewPanel task={task("queued", review("rejected", "mal"))} onChanged={() => {}} />);
    expect(screen.getByText(/Rechazado: la programa Claude · web · «mal»/)).toBeTruthy();
    expect(screen.queryByText("Aprobar e integrar")).toBeNull();
    // El diff, plegado: se abre a mano para comparar con lo de Claude.
    expect(screen.queryByText("+// del Student")).toBeNull();
    fireEvent.click(screen.getByText("Ver el diff del Student"));
    expect(screen.getByText("+// del Student")).toBeTruthy();
  });
});
