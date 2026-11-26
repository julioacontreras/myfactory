// Revisar los cambios antes de guardarlos: el SQL de la migración (lo que
// borra datos va comentado), los problemas y qué se pierde al guardar.
import { useState } from "react";

import type { DatabaseSchemaPlan } from "../../api/client";
import { formatBytes } from "../../lib/format";
import type { Issue } from "../../lib/schemaEdit";
import { Button, inputClass } from "../ui";
import type { EditorTarget } from "./SchemaEditor";

type Props = {
  plan: DatabaseSchemaPlan;
  target: EditorTarget;
  saving: boolean;
  error: string | null;
  onSave: (message: string) => void;
  onClose: () => void;
};

/** Las líneas del SQL, con lo destructivo (comentado) en rojo. */
function SqlView({ sql }: { sql: string }) {
  return (
    <pre className="max-h-[45vh] overflow-auto rounded-lg border border-line bg-bg p-3 font-mono text-xs leading-5">
      {sql.split("\n").map((l, i) => {
        const destructive = /^--\s*(ALTER TABLE .* DROP|DROP )/.test(l);
        const comment = l.startsWith("--");
        return (
          <div key={i} className={destructive ? "bg-danger/10 text-danger" : comment ? "text-muted" : "text-fg"}>
            {l || " "}
          </div>
        );
      })}
    </pre>
  );
}

export function PlanDialog({ plan, target, saving, error, onSave, onClose }: Props) {
  const db = target.kind === "database" ? target.db : null;
  const [message, setMessage] = useState("");
  const issues = (plan.issues as Issue[] | null) ?? [];
  const errors = issues.filter((i) => i.level === "error");
  const warnings = issues.filter((i) => i.level === "warning");
  const touchesOperations = warnings.some((i) => i.at.startsWith("operations.json "));
  const approved = !!db?.split_commit;
  const dump = db?.dump_bytes ?? 0;

  return (
    <div className="fixed inset-0 z-50 grid place-items-center bg-black/60 p-6" onClick={onClose}>
      <div
        role="dialog"
        aria-label="Revisar cambios"
        className="flex max-h-full w-full max-w-3xl flex-col gap-4 overflow-y-auto rounded-xl border border-line bg-surface p-5"
        onClick={(e) => e.stopPropagation()}
      >
        <header className="flex items-center justify-between">
          <h2 className="text-lg font-semibold">Revisar cambios</h2>
          <button type="button" className="text-muted hover:text-fg" onClick={onClose}>
            ✕
          </button>
        </header>

        {plan.empty ? (
          <p className="text-sm text-muted">No hay cambios respecto al schema guardado.</p>
        ) : (
          <>
            {errors.length > 0 && (
              <div className="rounded-lg border border-danger/40 bg-danger/10 p-3 text-sm text-danger">
                <p className="font-medium">Hay que corregir esto antes de guardar:</p>
                <ul className="mt-1 list-disc pl-5">
                  {errors.map((i, k) => (
                    <li key={k}>
                      <span className="font-mono">{i.at}</span>: {i.message}
                    </li>
                  ))}
                </ul>
              </div>
            )}
            {warnings.length > 0 && (
              <div className="rounded-lg border border-warn/40 bg-warn/10 p-3 text-sm text-warn">
                <ul className="list-disc pl-5">
                  {warnings.map((i, k) => (
                    <li key={k}>
                      <span className="font-mono">{i.at}</span>: {i.message}
                    </li>
                  ))}
                </ul>
              </div>
            )}
            {plan.destructive && (
              <p className="rounded-lg border border-danger/40 bg-danger/10 p-3 text-sm text-danger">
                Estos cambios quitan tablas, columnas o valores, o cambian tipos. En la migración, lo que
                borra datos va comentado (en rojo): descoméntalo solo después de revisarlo.
              </p>
            )}
            <SqlView sql={plan.migration_sql} />
            <ul className="list-disc space-y-1 pl-5 text-xs text-muted">
              {target.kind === "service" ? (
                <>
                  <li>
                    Al guardar se escribe en un commit <code>{target.module}/rules/vocabulary.json</code>: cada tabla
                    es un término y cada columna un atributo. El SQL es solo para ver el cambio: el servicio crea sus
                    tablas con <code>src/generated/schema.sql</code>, que sale del vocabulario.
                  </li>
                  {touchesOperations && (
                    <li>
                      En el mismo commit se cambia <code>{target.module}/rules/operations.json</code>: las operaciones
                      dejan de usar las tablas que se borran y usan el nombre nuevo de las que se renombran (los
                      avisos de <code>operations.json</code> dicen qué se quita).
                    </li>
                  )}
                  <li className="text-warn">
                    Las reglas de {target.module} pierden la aprobación: hay que volver a aprobarlas para regenerar el
                    servicio.
                  </li>
                </>
              ) : (
                <li>
                  Al guardar se escribe en un commit el nuevo <code>schema.sql</code> y esta migración en{" "}
                  <code>{db?.path ?? "databases/<nombre>"}/changes/</code>. No se aplica a ninguna base de datos.
                </li>
              )}
              {approved && <li className="text-warn">El reparto aprobado de esta base de datos pierde la aprobación.</li>}
              {dump > 0 && (
                <li className="text-warn">
                  La copia con datos ({formatBytes(dump)}) era del schema de antes: deja de usarse.
                </li>
              )}
            </ul>
            <label className="block space-y-1">
              <span className="text-xs text-muted">Mensaje del commit (opcional)</span>
              <input
                className={`${inputClass} w-full`}
                value={message}
                placeholder="qué cambia y por qué"
                onChange={(e) => setMessage(e.target.value)}
              />
            </label>
          </>
        )}
        {error && <p className="text-sm text-danger">{error}</p>}
        <footer className="flex justify-end gap-2">
          <Button variant="secondary" onClick={onClose}>
            Seguir editando
          </Button>
          {!plan.empty && (
            <Button disabled={saving || errors.length > 0} onClick={() => onSave(message)}>
              {saving ? "Guardando…" : "Guardar"}
            </Button>
          )}
        </footer>
      </div>
    </div>
  );
}
