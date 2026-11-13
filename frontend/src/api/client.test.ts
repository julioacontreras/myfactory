import { afterEach, describe, expect, it, vi } from "vitest";

import { api, ApiError } from "./client";

afterEach(() => vi.restoreAllMocks());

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
});
