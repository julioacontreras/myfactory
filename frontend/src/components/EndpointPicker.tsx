// Paso Plan de un módulo api: qué endpoints se implementan. Se marcan aquí;
// al generar, se guardan en rules/endpoints.json y el plan solo trabaja los
// nuevos. Más adelante se pueden marcar más.
import { useState } from "react";

import type { ModuleEndpoint } from "../api/client";
import { filterEndpoints, groupEndpoints, newEndpoints } from "../lib/endpoints";
import { Button, Card, ErrorText, inputClass } from "./ui";

const METHOD_STYLE: Record<string, string> = {
  GET: "text-link",
  POST: "text-ok",
  PUT: "text-warn",
  PATCH: "text-warn",
  DELETE: "text-danger",
};

function Checkbox({
  checked,
  partial = false,
  onChange,
  label,
}: {
  checked: boolean;
  partial?: boolean;
  onChange: () => void;
  label: string;
}) {
  return (
    <input
      type="checkbox"
      className="accent-primary"
      checked={checked}
      ref={(el) => {
        if (el) el.indeterminate = partial;
      }}
      onChange={onChange}
      onClick={(e) => e.stopPropagation()}
      aria-label={label}
    />
  );
}

export function EndpointPicker({
  endpoints,
  chosen,
  onChange,
  onGenerate,
  dirty,
  busy,
  error,
}: {
  endpoints: ModuleEndpoint[] | null;
  chosen: Set<string>;
  onChange: (chosen: Set<string>) => void;
  /** Guarda la selección y planifica. */
  onGenerate: () => void;
  /** La selección no es la del último plan. */
  dirty: boolean;
  busy: boolean;
  error: string | null;
}) {
  const [query, setQuery] = useState("");
  if (!endpoints)
    return (
      <Card title="Endpoints">
        <p className="text-sm text-muted">Cargando los endpoints…</p>
        <ErrorText error={error} />
      </Card>
    );
  if (endpoints.length === 0)
    return (
      <Card title="Endpoints">
        <p className="text-sm text-muted">Las reglas de este módulo no tienen endpoints (operaciones públicas).</p>
        <ErrorText error={error} />
      </Card>
    );

  const shown = filterEndpoints(endpoints, query);
  const groups = groupEndpoints(shown);
  const fresh = newEndpoints(endpoints, chosen);
  const dropped = endpoints.filter((e) => e.implemented && !chosen.has(e.operation));
  const toggle = (ids: string[], on: boolean) => {
    const next = new Set(chosen);
    for (const id of ids) {
      if (on) next.add(id);
      else next.delete(id);
    }
    onChange(next);
  };

  return (
    <Card
      title="Endpoints a implementar"
      actions={
        <Button
          onClick={onGenerate}
          disabled={busy || chosen.size === 0 || !dirty}
          title={
            chosen.size === 0
              ? "Marca al menos un endpoint"
              : !dirty
                ? "El plan ya es de estos endpoints"
                : "Guarda la selección y planifica el código"
          }
        >
          {fresh.length > 0 ? `Planificar ${fresh.length} ${fresh.length === 1 ? "nuevo" : "nuevos"}` : "Planificar"}
        </Button>
      }
    >
      <p className="mb-3 text-sm text-muted">
        Marca los endpoints del legacy que quieres implementar ahora. Solo esos tendrán ruta, código y pruebas; los demás
        se quedan en las reglas y puedes marcarlos más adelante.
      </p>
      <div className="mb-3 flex flex-wrap items-center gap-3">
        <input
          className={`${inputClass} max-w-sm`}
          placeholder="Filtrar por ruta, método u operación"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        <Button variant="secondary" onClick={() => toggle(shown.map((e) => e.operation), true)} disabled={busy}>
          Marcar {query.trim() ? "los filtrados" : "todos"}
        </Button>
        <Button variant="secondary" onClick={() => toggle(shown.map((e) => e.operation), false)} disabled={busy}>
          Ninguno
        </Button>
        <span className="text-sm text-muted">
          {chosen.size} de {endpoints.length} elegidos
          {fresh.length > 0 && <span className="text-link"> · {fresh.length} nuevos</span>}
        </span>
      </div>
      {dropped.length > 0 && (
        <p className="mb-3 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-sm text-warn">
          {dropped.length === 1 ? "Un endpoint ya implementado" : `${dropped.length} endpoints ya implementados`} se
          quedarán sin ruta ({dropped.map((e) => `${e.method} ${e.path}`).join(", ")}). Su código no se borra.
        </p>
      )}
      <div className="max-h-[32rem] overflow-y-auto rounded-lg border border-line">
        {groups.length === 0 && <p className="px-3 py-2 text-sm text-muted">Ninguno coincide con el filtro.</p>}
        {groups.map((g) => {
          const ids = g.endpoints.map((e) => e.operation);
          const n = ids.filter((id) => chosen.has(id)).length;
          return (
            <details key={g.prefix} open={!!query.trim() || n > 0 || groups.length === 1} className="border-b border-line/60 last:border-b-0">
              <summary className="flex cursor-pointer items-center gap-3 bg-elevated/40 px-3 py-2 text-sm">
                <Checkbox
                  checked={n === ids.length}
                  partial={n > 0 && n < ids.length}
                  onChange={() => toggle(ids, n < ids.length)}
                  label={`Marcar ${g.prefix}`}
                />
                <span className="font-mono font-medium">{g.prefix}</span>
                <span className="text-muted">
                  {n} de {ids.length}
                </span>
              </summary>
              <ul>
                {g.endpoints.map((e) => (
                  <li key={e.operation}>
                    <label className="flex cursor-pointer items-start gap-3 px-3 py-1.5 pl-8 text-sm hover:bg-elevated/40">
                      <span className="mt-0.5">
                        <Checkbox
                          checked={chosen.has(e.operation)}
                          onChange={() => toggle([e.operation], !chosen.has(e.operation))}
                          label={`${e.method} ${e.path}`}
                        />
                      </span>
                      <span className={`w-14 shrink-0 font-mono text-xs font-semibold leading-5 ${METHOD_STYLE[e.method] ?? ""}`}>
                        {e.method}
                      </span>
                      <span className="min-w-0 flex-1">
                        <span className="font-mono">{e.path || e.operation}</span>
                        {e.description && <span className="block truncate text-xs text-muted">{e.description}</span>}
                      </span>
                      {e.implemented && (
                        <span className="shrink-0 rounded bg-ok/15 px-1.5 py-0.5 text-xs text-ok">implementado</span>
                      )}
                      {!e.implemented && chosen.has(e.operation) && (
                        <span className="shrink-0 rounded bg-primary/15 px-1.5 py-0.5 text-xs text-link">nuevo</span>
                      )}
                      {e.status === "needs_review" && (
                        <span
                          className="shrink-0 rounded bg-warn/15 px-1.5 py-0.5 text-xs text-warn"
                          title="Sus reglas se extrajeron con poca confianza: revísalas en Rules"
                        >
                          por revisar
                        </span>
                      )}
                    </label>
                  </li>
                ))}
              </ul>
            </details>
          );
        })}
      </div>
      <ErrorText error={error} />
    </Card>
  );
}
