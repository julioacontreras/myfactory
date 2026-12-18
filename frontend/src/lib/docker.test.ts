import { describe, expect, it } from "vitest";

import type { ShipModule } from "../api/client";
import { composeServices, previewUrl, projectSlug } from "./docker";

const mod = (m: Partial<ShipModule>): ShipModule =>
  ({
    module_id: "",
    name: "",
    kind: "api",
    ecosystem: "node",
    framework: "",
    port: 3000,
    route: "",
    files: [],
    kept: [],
    warnings: [],
    used_llm: false,
    skipped: false,
    backing: [],
    ...m,
  }) as ShipModule;

describe("project compose", () => {
  it("each module with its backing services, and the gateway if something is published", () => {
    const s = composeServices("tienda", [
      mod({ name: "web", kind: "frontend", route: "/", port: 8080 }),
      mod({
        name: "pagos",
        route: "/api/pagos/",
        backing: ["postgres", "redis"],
      }),
      mod({ name: "raro", skipped: true, backing: ["mysql"] }),
    ]);
    expect(s.map((x) => x.service)).toEqual([
      "web",
      "pagos",
      "pagos-db",
      "pagos-redis",
      "gateway",
    ]);
    expect(s[2]).toMatchObject({
      image: "postgres:17-alpine",
      module: "pagos",
      role: "apoyo",
    });
    expect(s[0]!.image).toBe("tienda/web");
  });

  it("nothing published, no gateway", () => {
    const s = composeServices("p", [mod({ name: "motor", kind: "service" })]);
    expect(s.map((x) => x.service)).toEqual(["motor"]);
  });
});

describe("project name in Docker", () => {
  it("like myfactory-ship", () => {
    expect(projectSlug("Mi Tienda!")).toBe("mi-tienda");
    expect(projectSlug("ñ")).toBe("proyecto");
  });
});

describe("preview URL", () => {
  it("a localhost subdomain on the factory port", () => {
    expect(
      previewUrl("frontend-login.maia", { protocol: "http:", port: "8080" }),
    ).toBe("http://frontend-login.maia.localhost:8080/");
    expect(previewUrl("web.maia", { protocol: "http:", port: "" })).toBe(
      "http://web.maia.localhost/",
    );
  });
});
