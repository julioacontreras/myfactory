// Reglas de un módulo: lo que hace el código legacy, sin código, del que se
// escribe el módulo nuevo. Se extraen solas al crear el módulo desde un
// análisis; una persona las revisa y las aprueba antes de generar.
import { Link } from "react-router";

import type { ModuleRules as Rules } from "../api/client";
import {
  decisions,
  extracting,
  extractionSummary,
  operations,
  rulesOf,
  terms,
  uncovered,
  type Trace,
} from "../lib/rules";
import { Button, Card, ErrorText } from "./ui";

function Review({ status }: { status: string }) {
  if (status !== "needs_review") return null;
  return <span className="ml-2 rounded bg-warn/15 px-1.5 py-0.5 text-xs font-medium text-warn">revisar</span>;
}

function Origin({ projectId, trace }: { projectId: string; trace: Trace[] }) {
  if (!trace.length) return null;
  return (
    <span className="ml-2 text-xs text-muted">
      {trace.slice(0, 3).map((t, i) => (
        <Link
          key={`${t.file}:${t.line}:${i}`}
          to={`/p/${projectId}/code?file=${encodeURIComponent(t.file)}`}
          className="mr-2 font-mono text-link hover:underline"
          title={t.fact ? `hecho ${t.fact}` : undefined}
        >
          {t.file.split("/").pop()}:{t.line}
        </Link>
      ))}
    </span>
  );
}

function Section({ title, count, children }: { title: string; count: number; children: React.ReactNode }) {
  if (!count) return null;
  return (
    <details className="mt-4 rounded-lg border border-line" open={count <= 20}>
      <summary className="cursor-pointer px-3 py-2 text-sm font-semibold">
        {title} <span className="font-normal text-muted">({count})</span>
      </summary>
      <div className="border-t border-line px-3 py-2">{children}</div>
    </details>
  );
}

export function ModuleRulesCard({
  projectId,
  rules,
  error,
  busy,
  onExtract,
  onApprove,
}: {
  projectId: string;
  rules: Rules | null;
  error: string | null;
  busy: boolean;
  onExtract: () => void;
  onApprove: () => void;
}) {
  const ts = rules ? terms(rules) : [];
  const rs = rules ? rulesOf(rules) : [];
  const ds = rules ? decisions(rules) : [];
  const os = rules ? operations(rules) : [];
  const missing = uncovered(rules?.extraction);
  const hasRules = ts.length > 0;
  const running = extracting(rules);
  const approvedAt = rules?.rules_approved_at ? new Date(rules.rules_approved_at).toLocaleString() : "";

  return (
    <Card
      title="Reglas"
      actions={
        <div className="flex gap-2">
          <Button
            variant="secondary"
            onClick={onExtract}
            disabled={busy || running}
            title="Vuelve a extraer las reglas de los hechos del análisis: sustituye las actuales y quita la aprobación"
          >
            {hasRules ? "Extraer de nuevo" : "Extraer"}
          </Button>
          <Button
            onClick={onApprove}
            disabled={busy || running || !hasRules || rules?.approved}
            title="Las reglas pasan el validador y quedan aprobadas: ya se puede generar"
          >
            Aprobar reglas
          </Button>
        </div>
      }
    >
      <p className="text-sm text-muted">
        El módulo no copia el código legacy: se escribe desde cero con su stack a partir de estas reglas. Revísalas y
        apruébalas antes de generar.
      </p>
      <p className="mt-3 text-sm">
        <span className="font-semibold">Extracción: </span>
        <span className={rules?.extraction?.status === "failed" || rules?.extraction?.status === "blocked" ? "text-danger" : ""}>
          {extractionSummary(rules?.extraction)}
        </span>
      </p>
      {hasRules && (
        <p className="mt-1 text-sm">
          <span className="font-semibold">Estado: </span>
          {rules?.approved ? (
            <span className="text-ok">
              Aprobadas por {rules.rules_approved_by} el {approvedAt} ({rules.rules_commit?.slice(0, 8)})
            </span>
          ) : (
            <span className="text-warn">Sin aprobar: hay que aprobarlas para poder generar.</span>
          )}
        </p>
      )}
      <ErrorText error={error} />

      <Section title="Vocabulario" count={ts.length}>
        <ul className="space-y-2 text-sm">
          {ts.map((t) => (
            <li key={t.id}>
              <span className="font-mono font-semibold">{t.id}</span>
              <span className="ml-2 text-muted">{t.name}</span>
              <Review status={t.status} />
              <Origin projectId={projectId} trace={t.trace} />
              <div className="mt-1 flex flex-wrap gap-1">
                {t.attributes.map((a) => (
                  <span key={a.id} className="rounded bg-elevated px-1.5 py-0.5 font-mono text-xs">
                    {a.id}: {a.type === "ref" ? `→ ${a.ref}${a.many ? "[]" : ""}` : a.type === "enum" ? a.values?.join("|") : a.type}
                  </span>
                ))}
              </div>
            </li>
          ))}
        </ul>
      </Section>

      <Section title="Operaciones" count={os.length}>
        <ul className="space-y-2 text-sm">
          {os.map((o) => (
            <li key={o.id}>
              <span className="font-mono font-semibold">{o.id}</span>
              <span className="ml-2 text-xs text-muted">{o.kind}</span>
              <Review status={o.status} />
              <Origin projectId={projectId} trace={o.trace} />
              <p className="text-muted">{o.description}</p>
              {(o.rules.length > 0 || o.decisions.length > 0 || o.errors.length > 0) && (
                <p className="text-xs text-muted">
                  {[...o.rules, ...o.decisions].join(", ")}
                  {o.errors.length > 0 && ` · errores: ${o.errors.map((e) => e.id).join(", ")}`}
                </p>
              )}
            </li>
          ))}
        </ul>
      </Section>

      <Section title="Reglas de negocio" count={rs.length}>
        <ul className="space-y-3 text-sm">
          {rs.map((r) => (
            <li key={r.id}>
              <span className="font-mono font-semibold">{r.id}</span>
              <span className="ml-2 text-xs text-muted">{r.kind}</span>
              <Review status={r.status} />
              <Origin projectId={projectId} trace={r.trace} />
              <p>{r.statement}</p>
              {(r.condition || r.value) && (
                <code className="mt-1 block rounded bg-elevated px-2 py-1 text-xs">
                  {r.condition ?? `${r.target} = ${r.value}`}
                </code>
              )}
              {r.applies_to.length > 0 && <p className="text-xs text-muted">en {r.applies_to.join(", ")}</p>}
            </li>
          ))}
        </ul>
      </Section>

      <Section title="Decisiones" count={ds.length}>
        {ds.map((d) => (
          <div key={d.id} className="mb-4">
            <p className="text-sm">
              <span className="font-mono font-semibold">{d.id}</span> {d.name}
              <span className="ml-2 text-xs text-muted">{d.hit_policy}</span>
              <Review status={d.status} />
              <Origin projectId={projectId} trace={d.trace} />
            </p>
            <div className="mt-1 overflow-x-auto">
              <table className="text-xs">
                <thead>
                  <tr className="text-left text-muted">
                    {d.inputs.map((i) => (
                      <th key={i.id} className="px-2 py-1 font-mono" title={i.expression}>
                        {i.id}
                      </th>
                    ))}
                    {d.outputs.map((o) => (
                      <th key={o.id} className="border-l border-line px-2 py-1 font-mono">
                        {o.id}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {d.rows.map((row, n) => (
                    <tr key={n} className="border-t border-line font-mono" title={row.description}>
                      {row.inputs.map((c, i) => (
                        <td key={`i${i}`} className="px-2 py-1">
                          {c}
                        </td>
                      ))}
                      {row.outputs.map((c, i) => (
                        <td key={`o${i}`} className="border-l border-line px-2 py-1">
                          {c}
                        </td>
                      ))}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>
        ))}
      </Section>

      <Section title="Lógica sin cubrir" count={missing.length}>
        <p className="mb-2 text-xs text-muted">
          Condiciones, validaciones y constantes del legacy que no acabaron en ninguna regla. Decide si falta una regla
          (extrae de nuevo) o si no importa.
        </p>
        <ul className="space-y-1 font-mono text-xs">
          {missing.map((u) => (
            <li key={u.id}>
              <Link
                to={`/p/${projectId}/code?file=${encodeURIComponent(u.file)}`}
                className="text-link hover:underline"
              >
                {u.file}:{u.line}
              </Link>{" "}
              <span className="text-muted">{u.summary.replace(/^\[[^\]]+\] \S+ /, "")}</span>
            </li>
          ))}
        </ul>
      </Section>
    </Card>
  );
}
