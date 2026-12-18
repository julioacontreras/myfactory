// Endpoints of an api module in the Plan step: which ones are implemented. The
// selection is saved in rules/endpoints.json; the plan only generates those and
// plans the ones that were not implemented.
import type { ModuleEndpoint } from "../api/client";

/** Group by the first path segment (`/auth/login` → `/auth`). */
export function endpointGroup(path: string): string {
  const first = path.split("/").find((p) => p !== "");
  return first ? `/${first}` : "/";
}

export type EndpointGroup = { prefix: string; endpoints: ModuleEndpoint[] };

/** Grouped by prefix, ordered by path and method. */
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

/** Those that pass the filter (method, path, operation or description). */
export function filterEndpoints(endpoints: ModuleEndpoint[], query: string): ModuleEndpoint[] {
  const q = query.trim().toLowerCase();
  if (!q) return endpoints;
  return endpoints.filter((e) =>
    `${e.method} ${e.path} ${e.operation} ${e.description}`.toLowerCase().includes(q),
  );
}

/** Those saved in rules/endpoints.json. */
export function savedSelection(endpoints: ModuleEndpoint[]): Set<string> {
  return new Set(endpoints.filter((e) => e.selected).map((e) => e.operation));
}

export function sameSet(a: Set<string>, b: Iterable<string>): boolean {
  const bs = new Set(b);
  return a.size === bs.size && [...a].every((x) => bs.has(x));
}

/** Chosen ones not implemented yet: the ones the plan will work on. */
export function newEndpoints(endpoints: ModuleEndpoint[], chosen: Set<string>): string[] {
  return endpoints.filter((e) => chosen.has(e.operation) && !e.implemented).map((e) => e.operation);
}
