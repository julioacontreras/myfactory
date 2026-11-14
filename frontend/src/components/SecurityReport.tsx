// Seguridad (Trivy) y borrador de plan de un análisis.
import { useState } from "react";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";

import { severityOf, SEVERITIES, type Security } from "../lib/report";
import { Button, Card } from "./ui";

function Severity({ value }: { value: string }) {
  const s = severityOf(value);
  return <span className={`rounded px-1.5 py-0.5 text-xs font-medium ${s.style}`}>{s.label}</span>;
}

const loc = (file: string, line: number) => (
  <span className="font-mono text-xs text-muted">
    {file}
    {line > 0 ? `:${line}` : ""}
  </span>
);

export function SecuritySection({ security }: { security?: Security }) {
  const [all, setAll] = useState(false);
  if (!security) {
    return (
      <Card title="Seguridad">
        <p className="text-sm text-muted">Este análisis es anterior al escaneo de vulnerabilidades. Analiza de nuevo.</p>
      </Card>
    );
  }
  if (!security.available) {
    return (
      <Card title="Seguridad">
        <p className="rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-sm text-warn">
          No se pudo analizar la seguridad: {security.error}
        </p>
      </Card>
    );
  }
  const total = security.vulnerability_count + security.secret_count + security.misconfiguration_count;
  const vulns = all ? security.vulnerabilities : security.vulnerabilities.slice(0, 12);
  return (
    <Card
      title={`Seguridad (${total})`}
      actions={<span className="text-xs text-muted">Trivy · dependencias, secretos y configuración</span>}
    >
      <div className="grid grid-cols-2 gap-3 md:grid-cols-4">
        {SEVERITIES.slice(0, 4).map((s) => (
          <div key={s.key} className="rounded-lg border border-line bg-bg/40 px-4 py-3">
            <span className={`rounded px-1.5 py-0.5 text-xs font-medium ${s.style}`}>{s.label}</span>
            <p className="mt-2 font-display text-2xl font-semibold tabular-nums">{security.by_severity[s.key] ?? 0}</p>
          </div>
        ))}
      </div>
      {total === 0 && <p className="mt-4 text-sm text-ok">Sin vulnerabilidades, secretos ni errores de configuración conocidos.</p>}

      {security.secret_count > 0 && (
        <div className="mt-5">
          <h3 className="mb-1 text-sm font-semibold">Secretos en el código ({security.secret_count})</h3>
          <p className="mb-2 text-xs text-muted">Hay que darlos por expuestos: rotarlos y sacarlos del código. No se guarda su valor.</p>
          <ul className="space-y-1">
            {security.secrets.map((s, i) => (
              <li key={i} className="flex flex-wrap items-center gap-2 text-sm">
                <Severity value={s.severity} /> {s.title} {loc(s.file, s.line)}
              </li>
            ))}
          </ul>
        </div>
      )}

      {security.vulnerability_count > 0 && (
        <div className="mt-5">
          <h3 className="mb-2 text-sm font-semibold">Dependencias con vulnerabilidades ({security.vulnerability_count})</h3>
          <div className="overflow-x-auto">
            <table className="w-full text-left text-sm">
              <thead className="text-xs text-muted">
                <tr>
                  <th className="py-1.5 pr-4 font-medium">Gravedad</th>
                  <th className="py-1.5 pr-4 font-medium">Paquete</th>
                  <th className="py-1.5 pr-4 font-medium">Corregida en</th>
                  <th className="py-1.5 font-medium">Vulnerabilidad</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-line/60">
                {vulns.map((v, i) => (
                  <tr key={i}>
                    <td className="py-1.5 pr-4 align-top">
                      <Severity value={v.severity} />
                    </td>
                    <td className="py-1.5 pr-4 align-top font-mono text-xs">
                      {v.package} <span className="text-muted">{v.installed_version}</span>
                    </td>
                    <td className="py-1.5 pr-4 align-top font-mono text-xs">{v.fixed_version || "—"}</td>
                    <td className="py-1.5">
                      {v.url.startsWith("https://") ? (
                        <a href={v.url} target="_blank" rel="noreferrer noopener" className="font-mono text-xs text-link hover:underline">
                          {v.id}
                        </a>
                      ) : (
                        <span className="font-mono text-xs">{v.id}</span>
                      )}
                      <p className="text-xs text-muted">{v.title}</p>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          {security.vulnerabilities.length > 12 && (
            <button onClick={() => setAll(!all)} className="mt-2 text-xs text-link hover:underline">
              {all ? "Ver menos" : `Ver las ${security.vulnerabilities.length}`}
            </button>
          )}
        </div>
      )}

      {security.misconfiguration_count > 0 && (
        <div className="mt-5">
          <h3 className="mb-2 text-sm font-semibold">Configuración ({security.misconfiguration_count})</h3>
          <ul className="space-y-2">
            {security.misconfigurations.slice(0, 20).map((m, i) => (
              <li key={i} className="text-sm">
                <div className="flex flex-wrap items-center gap-2">
                  <Severity value={m.severity} /> <span className="font-mono text-xs text-muted">{m.id}</span> {m.title}{" "}
                  {loc(m.file, m.line)}
                </div>
                {m.resolution && <p className="mt-0.5 text-xs text-muted">{m.resolution}</p>}
              </li>
            ))}
          </ul>
        </div>
      )}
    </Card>
  );
}

export function PlanSection({ markdown, onUse }: { markdown?: string; onUse: () => Promise<void> }) {
  const [state, setState] = useState<"idle" | "saving" | "saved" | string>("idle");
  if (!markdown) return null;
  const use = async () => {
    setState("saving");
    try {
      await onUse();
      setState("saved");
    } catch (e) {
      setState((e as Error).message);
    }
  };
  return (
    <Card
      title="Borrador de plan"
      actions={
        <div className="flex items-center gap-3">
          {state === "saved" && <span className="text-xs text-ok">Guardado como plan del proyecto</span>}
          {!["idle", "saving", "saved"].includes(state) && <span className="text-xs text-danger">{state}</span>}
          <Button variant="secondary" onClick={use} disabled={state === "saving"}>
            Usar como plan
          </Button>
        </div>
      }
    >
      <div className="prose-plan max-h-[32rem] overflow-auto">
        <Markdown remarkPlugins={[remarkGfm]}>{markdown}</Markdown>
      </div>
    </Card>
  );
}
