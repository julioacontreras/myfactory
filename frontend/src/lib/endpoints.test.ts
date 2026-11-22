import { describe, expect, it } from "vitest";

import type { ModuleEndpoint } from "../api/client";
import {
  endpointGroup,
  filterEndpoints,
  groupEndpoints,
  newEndpoints,
  sameSet,
  savedSelection,
} from "./endpoints";

const ep = (operation: string, method: string, path: string, o: Partial<ModuleEndpoint> = {}): ModuleEndpoint => ({
  operation,
  method,
  path,
  description: "",
  kind: "query",
  status: "extracted",
  selected: false,
  implemented: false,
  ...o,
});

const all = [
  ep("ListPatients", "GET", "/patients"),
  ep("Login", "POST", "/auth/login", { selected: true, implemented: true }),
  ep("Logout", "POST", "/auth/logout", { selected: true }),
  ep("Health", "GET", "/"),
];

describe("endpoints", () => {
  it("agrupa por el primer tramo de la ruta", () => {
    expect(endpointGroup("/auth/login")).toBe("/auth");
    expect(endpointGroup("/")).toBe("/");
    expect(groupEndpoints(all).map((g) => [g.prefix, g.endpoints.map((e) => e.operation)])).toEqual([
      ["/", ["Health"]],
      ["/auth", ["Login", "Logout"]],
      ["/patients", ["ListPatients"]],
    ]);
  });

  it("filtra por método, ruta u operación", () => {
    expect(filterEndpoints(all, "auth").map((e) => e.operation)).toEqual(["Login", "Logout"]);
    expect(filterEndpoints(all, "get ").map((e) => e.operation)).toEqual(["ListPatients", "Health"]);
    expect(filterEndpoints(all, "  ")).toHaveLength(4);
  });

  it("los nuevos son los elegidos sin implementar", () => {
    const saved = savedSelection(all);
    expect(sameSet(saved, ["Logout", "Login"])).toBe(true);
    expect(sameSet(saved, ["Login"])).toBe(false);
    expect(newEndpoints(all, new Set([...saved, "ListPatients"]))).toEqual(["ListPatients", "Logout"]);
  });
});
