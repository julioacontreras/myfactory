// Review the changes before saving them: the migration SQL (whatever
// deletes data is commented out), the problems and what is lost on save.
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

/** The SQL lines, with the destructive ones (commented out) in red. */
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
        aria-label="Review changes"
        className="flex max-h-full w-full max-w-3xl flex-col gap-4 overflow-y-auto rounded-xl border border-line bg-surface p-5"
        onClick={(e) => e.stopPropagation()}
      >
        <header className="flex items-center justify-between">
          <h2 className="text-lg font-semibold">Review changes</h2>
          <button type="button" className="text-muted hover:text-fg" onClick={onClose}>
            ✕
          </button>
        </header>

        {plan.empty ? (
          <p className="text-sm text-muted">No changes from the saved schema.</p>
        ) : (
          <>
            {errors.length > 0 && (
              <div className="rounded-lg border border-danger/40 bg-danger/10 p-3 text-sm text-danger">
                <p className="font-medium">Fix these before saving:</p>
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
                These changes remove tables, columns or values, or change types. In the migration, whatever
                deletes data is commented out (in red): uncomment it only after reviewing it.
              </p>
            )}
            <SqlView sql={plan.migration_sql} />
            <ul className="list-disc space-y-1 pl-5 text-xs text-muted">
              {target.kind === "service" ? (
                <>
                  <li>
                    Saving writes <code>{target.module}/rules/vocabulary.json</code> in a commit: each table is a
                    term and each column an attribute. The SQL is only to show the change: the service creates its
                    tables with <code>src/generated/schema.sql</code>, which comes from the vocabulary.
                  </li>
                  {touchesOperations && (
                    <li>
                      The same commit changes <code>{target.module}/rules/operations.json</code>: operations stop
                      using the tables that are deleted and use the new name of the ones that are renamed (the
                      <code>operations.json</code> warnings say what is removed).
                    </li>
                  )}
                  <li className="text-warn">
                    The rules of {target.module} lose their approval: approve them again to regenerate the
                    service.
                  </li>
                </>
              ) : (
                <li>
                  Saving writes the new <code>schema.sql</code> and this migration to{" "}
                  <code>{db?.path ?? "databases/<name>"}/changes/</code> in a commit. It is not applied to any database.
                </li>
              )}
              {approved && <li className="text-warn">The approved split of this database loses its approval.</li>}
              {dump > 0 && (
                <li className="text-warn">
                  The data copy ({formatBytes(dump)}) was from the previous schema: it is no longer used.
                </li>
              )}
            </ul>
            <label className="block space-y-1">
              <span className="text-xs text-muted">Commit message (optional)</span>
              <input
                className={`${inputClass} w-full`}
                value={message}
                placeholder="what changes and why"
                onChange={(e) => setMessage(e.target.value)}
              />
            </label>
          </>
        )}
        {error && <p className="text-sm text-danger">{error}</p>}
        <footer className="flex justify-end gap-2">
          <Button variant="secondary" onClick={onClose}>
            Keep editing
          </Button>
          {!plan.empty && (
            <Button disabled={saving || errors.length > 0} onClick={() => onSave(message)}>
              {saving ? "Saving…" : "Save"}
            </Button>
          )}
        </footer>
      </div>
    </div>
  );
}
