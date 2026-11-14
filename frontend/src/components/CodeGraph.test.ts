import { describe, expect, it } from "vitest";

import type { Graph } from "../api/client";
import { toElements } from "./CodeGraph";

const node = (id: string, kind: string) => ({ id, kind, label: id, path: "", detail: "", line: 0 });

describe("toElements", () => {
  it("quita los nodos ocultos y sus relaciones", () => {
    const graph: Graph = {
      commit: "c",
      analyzed_commit: "c",
      truncated: false,
      nodes: [node("dir:legacy", "dir"), node("file:legacy/a.ts", "file"), node("symbol:x", "symbol")],
      edges: [
        { source: "dir:legacy", target: "file:legacy/a.ts", kind: "CONTAINS" },
        { source: "file:legacy/a.ts", target: "symbol:x", kind: "DEFINES" },
      ],
    };
    const els = toElements(graph, new Set(["dir", "file"]));
    expect(els.map((e) => e.data.id)).toEqual([
      "dir:legacy",
      "file:legacy/a.ts",
      "CONTAINS:dir:legacy->file:legacy/a.ts",
    ]);
  });
});
