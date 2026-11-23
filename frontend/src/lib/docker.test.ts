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

describe("compose del proyecto", () => {
  it("cada módulo con sus servicios de apoyo, y la pasarela si algo se publica", () => {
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

  it("sin nada publicado, sin pasarela", () => {
    const s = composeServices("p", [mod({ name: "motor", kind: "service" })]);
    expect(s.map((x) => x.service)).toEqual(["motor"]);
  });
});

describe("nombre del proyecto en Docker", () => {
  it("como myfactory-ship", () => {
    expect(projectSlug("Mi Tienda!")).toBe("mi-tienda");
    expect(projectSlug("ñ")).toBe("proyecto");
  });
});

describe("URL de la vista previa", () => {
  it("un subdominio de localhost en el puerto de la fábrica", () => {
    expect(
      previewUrl("frontend-login.maia", { protocol: "http:", port: "8080" }),
    ).toBe("http://frontend-login.maia.localhost:8080/");
    expect(previewUrl("web.maia", { protocol: "http:", port: "" })).toBe(
      "http://web.maia.localhost/",
    );
  });
});
