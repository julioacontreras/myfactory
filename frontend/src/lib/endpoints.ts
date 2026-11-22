// Endpoints de un módulo api en el paso Plan: cuáles se implementan. La
// selección se guarda en rules/endpoints.json; el plan solo genera esos y
// planifica los que no estaban implementados.
import type { ModuleEndpoint } from "../api/client";

/** Grupo por el primer tramo de la ruta (`/auth/login` → `/auth`). */
export function endpointGroup(path: string): string {
  const first = path.split("/").find((p) => p !== "");
  return first ? `/${first}` : "/";
}

export type EndpointGroup = { prefix: string; endpoints: ModuleEndpoint[] };

/** Agrupados por prefijo, en orden de ruta y método. */
export function groupEndpoints(endpoints: ModuleEndpoint[]): EndpointGroup[] {
  const sorted = [...endpoints].sort(
    (a, b) => a.path.localeCompare(b.path) || a.method.localeCompare(b.method),
  );
  const groups = new Map<string, ModuleEndpoint[]>();
  for (const e of sorted) {
    const g = endpointGroup(e.path);
    groups.set(g, [...(groups.get(g) ?? []), e]);
  }
  return [...groups].map(([prefix, endpoints]) => ({ prefix, endpoints }));
}

/** Los que pasan el filtro (método, ruta, operación o descripción). */
export function filterEndpoints(endpoints: ModuleEndpoint[], query: string): ModuleEndpoint[] {
  const q = query.trim().toLowerCase();
  if (!q) return endpoints;
  return endpoints.filter((e) =>
    `${e.method} ${e.path} ${e.operation} ${e.description}`.toLowerCase().includes(q),
  );
}

/** Los guardados en rules/endpoints.json. */
export function savedSelection(endpoints: ModuleEndpoint[]): Set<string> {
  return new Set(endpoints.filter((e) => e.selected).map((e) => e.operation));
}

export function sameSet(a: Set<string>, b: Iterable<string>): boolean {
  const bs = new Set(b);
  return a.size === bs.size && [...a].every((x) => bs.has(x));
}

/** Elegidos que aún no están implementados: los que trabajará el plan. */
export function newEndpoints(endpoints: ModuleEndpoint[], chosen: Set<string>): string[] {
  return endpoints.filter((e) => chosen.has(e.operation) && !e.implemented).map((e) => e.operation);
}
