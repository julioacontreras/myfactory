import { describe, expect, it } from "vitest";

import { formatBytes, mergeSteps, shortCommit } from "./format";

describe("format", () => {
  it("acorta commits", () => {
    expect(shortCommit("0123456789abcdef")).toBe("01234567");
    expect(shortCommit(null)).toBe("");
  });

  it("formatea tamaños", () => {
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(20 * 1024 * 1024)).toBe("20 MB");
  });

  it("mezcla pasos sin duplicar, del más reciente al más antiguo", () => {
    const merged = mergeSteps(
      [
        { id: 3, v: "a" },
        { id: 1, v: "b" },
      ],
      [
        { id: 2, v: "c" },
        { id: 3, v: "a2" },
      ],
    );
    expect(merged).toEqual([
      { id: 3, v: "a2" },
      { id: 2, v: "c" },
      { id: 1, v: "b" },
    ]);
  });
});
