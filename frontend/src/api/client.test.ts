import { afterEach, describe, expect, it, vi } from "vitest";

import { api, ApiError } from "./client";

afterEach(() => vi.restoreAllMocks());

/** Para pruebas con varias llamadas: una respuesta nueva cada vez. */
function mockFetchEach(status: number) {
  return vi.spyOn(globalThis, "fetch").mockImplementation(async () => new Response("{}", { status }));
}

function mockFetch(status: number, body: unknown) {
  return vi.spyOn(globalThis, "fetch").mockResolvedValue(
    new Response(body === undefined ? null : JSON.stringify(body), { status }),
  );
}

describe("api", () => {
  it("devuelve el JSON y envía el cuerpo", async () => {
    const f = mockFetch(201, { id: "1", name: "Web" });
    await expect(api.createProject("Web")).resolves.toMatchObject({ name: "Web" });
    const [url, init] = f.mock.calls[0]!;
    expect(url).toBe("/api/projects");
    expect(init?.method).toBe("POST");
    expect(JSON.parse(init?.body as string)).toEqual({ name: "Web" });
  });

  it("convierte los errores en ApiError con el detalle", async () => {
    mockFetch(409, { detail: "ya existe un proyecto llamado Web" });
    const err = await api.createProject("Web").catch((e) => e);
    expect(err).toBeInstanceOf(ApiError);
    expect(err.status).toBe(409);
    expect(err.message).toBe("ya existe un proyecto llamado Web");
  });

  it("acepta respuestas 204 sin cuerpo", async () => {
    mockFetch(204, undefined);
    await expect(api.deleteProject("1")).resolves.toBeUndefined();
  });

  it("codifica rutas y parámetros", async () => {
    const f = mockFetch(200, { commit: "x", entries: [] });
    await api.listFiles("p/1", "src/a b", "");
    expect(f.mock.calls[0]![0]).toBe("/api/projects/p%2F1/files?prefix=src%2Fa+b");
  });

  it("crea módulos confirmando las propuestas de un análisis", async () => {
    const f = mockFetch(201, { modules: [], commit: "c" });
    await api.createModules(
      "p1",
      [{ name: "web", kind: "frontend", source_path: "legacy/shop/web", plan_markdown: "Sin cupones." }],
      "a1",
    );
    const [url, init] = f.mock.calls[0]!;
    expect(url).toBe("/api/projects/p1/modules");
    expect(JSON.parse(init?.body as string)).toEqual({
      modules: [{ name: "web", kind: "frontend", source_path: "legacy/shop/web", plan_markdown: "Sin cupones." }],
      analysis_id: "a1",
    });
  });

  it("el plan y su generación son del módulo", async () => {
    const f = mockFetchEach(200);
    await api.updateModule("m1", { plan_markdown: "# Plan" });
    await api.createCodePlan("m1");
    expect(f.mock.calls[0]![0]).toBe("/api/modules/m1");
    expect(f.mock.calls[0]![1]?.method).toBe("PATCH");
    expect(f.mock.calls[1]![0]).toBe("/api/modules/m1/plans");
  });

  it("un cambio pedido va en el cuerpo del plan", async () => {
    const f = mockFetchEach(200);
    await api.createCodePlan("m1", "Añade el campo notas");
    expect(f.mock.calls[0]![0]).toBe("/api/modules/m1/plans");
    expect(f.mock.calls[0]![1]?.method).toBe("POST");
    expect(JSON.parse(f.mock.calls[0]![1]?.body as string)).toEqual({ request: "Añade el campo notas" });
  });

  it("importa con nombre y analiza una carpeta", async () => {
    const f = mockFetchEach(201);
    await api.importZip("p1", new File(["x"], "a.zip"), "tienda");
    await api.importZip("p1", new File(["x"], "a.zip"));
    await api.startAnalysis("p1", "legacy/tienda");
    expect(f.mock.calls[0]![0]).toBe("/api/projects/p1/import?name=tienda");
    expect(f.mock.calls[1]![0]).toBe("/api/projects/p1/import");
    expect(JSON.parse(f.mock.calls[2]![1]?.body as string)).toEqual({ path: "legacy/tienda" });
  });
});
