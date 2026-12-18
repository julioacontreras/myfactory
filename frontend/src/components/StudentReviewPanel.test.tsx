// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { api, type CodeTask } from "../api/client";
import { StudentReviewPanel } from "./StudentReviewPanel";

const review = (decision = "", note = "") => ({
  path: "invoice/src/ops/get_tenant.rs",
  diff: "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+// by the Student",
  review: "Meets the criteria",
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
  it("renders nothing if the Student did not wait for review", () => {
    const { container } = render(<StudentReviewPanel task={task("integrated", null)} onChanged={() => {}} />);
    expect(container.innerHTML).toBe("");
  });

  it("shows the diff and rejects with the note for Claude", async () => {
    const spy = vi.spyOn(api, "reviewStudentTask").mockResolvedValue({} as CodeTask);
    const changed = vi.fn();
    render(<StudentReviewPanel task={task("awaiting_review", review())} onChanged={changed} />);
    expect(screen.getByText("+// by the Student")).toBeTruthy();
    expect(screen.getByText("Meets the criteria")).toBeTruthy();
    fireEvent.change(screen.getByLabelText(/Note on the Student's work/), {
      target: { value: " slug validation missing " },
    });
    fireEvent.click(screen.getByText("Reject: let Claude do it"));
    await waitFor(() => expect(changed).toHaveBeenCalled());
    expect(spy).toHaveBeenCalledWith("t1", false, "slug validation missing");
  });

  it("once decided, shows the decision and does not allow deciding again", () => {
    render(<StudentReviewPanel task={task("queued", review("rejected", "bad"))} onChanged={() => {}} />);
    expect(screen.getByText(/Rejected: Claude codes it · web · “bad”/)).toBeTruthy();
    expect(screen.queryByText("Approve and integrate")).toBeNull();
    // The diff is collapsed: opened by hand to compare with Claude's.
    expect(screen.queryByText("+// by the Student")).toBeNull();
    fireEvent.click(screen.getByText("View the Student's diff"));
    expect(screen.getByText("+// by the Student")).toBeTruthy();
  });
});
