import { describe, expect, it } from "vitest";

import type { CodeTask } from "../api/client";
import { approvable, canStart, canStop, startBlockedBy, toggleSelection, waitingOn } from "./plan";

const task = (seq: number, depends_on: number[] = [], status = "proposed"): CodeTask =>
  ({ seq, depends_on, status }) as unknown as CodeTask;

describe("plan", () => {
  const tasks = [task(1), task(2, [1]), task(3, [2]), task(4)];

  it("al desmarcar quita las que dependen de ella", () => {
    expect([...toggleSelection(tasks, new Set([1, 2, 3, 4]), 1)].sort()).toEqual([4]);
  });

  it("al marcar añade sus dependencias", () => {
    expect([...toggleSelection(tasks, new Set(), 3)].sort()).toEqual([1, 2, 3]);
  });

  it("dice a qué tareas espera una en cola", () => {
    const run = [task(1, [], "integrated"), task(2, [1], "blocked"), task(3, [1, 2], "queued")];
    expect(waitingOn(run[2]!, run)).toEqual([2]);
  });
});

describe("parar y volver a elegir", () => {
  it("al elegir, no arrastra las dependencias ya integradas", () => {
    const tasks = [task(1, [], "integrated"), task(2, [1]), task(3, [2])];
    expect([...toggleSelection(tasks, new Set(), 3)].sort()).toEqual([2, 3]);
    expect(approvable(tasks).map((t) => t.seq)).toEqual([2, 3]);
  });

  it("se para en marcha, o terminado con tareas sin integrar", () => {
    expect(canStop({ status: "running", tasks: [] })).toBe(true);
    expect(canStop({ status: "done", tasks: [task(1, [], "integrated"), task(2, [], "skipped")] })).toBe(true);
    expect(canStop({ status: "done", tasks: [task(1, [], "integrated")] })).toBe(false);
    expect(canStop({ status: "proposed", tasks: [task(1)] })).toBe(false);
  });
});

describe("empezar una tarea omitida", () => {
  it("solo las omitidas, y cuando sus dependencias están integradas o en marcha", () => {
    const tasks = [task(1, [], "blocked"), task(2, [1], "skipped"), task(3, [], "integrated"), task(4, [3], "skipped")];
    expect(canStart(tasks[1]!)).toBe(true);
    expect(canStart(tasks[0]!)).toBe(false);
    expect(startBlockedBy(tasks[1]!, tasks)).toEqual([1]);
    expect(startBlockedBy(tasks[3]!, tasks)).toEqual([]);
  });
});
