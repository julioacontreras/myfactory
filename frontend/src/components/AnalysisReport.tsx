// Informe de un análisis de myfactory-analyzer.
import { useState, type ReactNode } from "react";
import { Link } from "react-router";

import { formatBytes, formatDate, shortCommit } from "../lib/format";
import { countByEcosystem, KIND_LABEL, STYLE_LABEL, type Report } from "../lib/report";
import { api } from "../api/client";
import { PlanSection, SecuritySection } from "./SecurityReport";
import { Card } from "./ui";
import { TimingsTable } from "./Timings";
import { analysisTimings } from "../lib/timings";

function Stat({ label, value, hint }: { label: string; value: ReactNode; hint?: string }) {
  return (
    <div className="rounded-lg border border-line bg-bg/40 px-4 py-3">
      <p className="text-xs text-muted">{label}</p>
      <p className="mt-1 font-display text-2xl font-semibold tabular-nums">{value}</p>
      {hint && <p className="mt-0.5 text-xs text-muted/80">{hint}</p>}
    </div>
  );
}

function Tag({ children, tone = "default" }: { children: ReactNode; tone?: "default" | "ok" | "warn" | "violet" }) {
  const styles = {
    default: "bg-elevated text-fg/90",
    ok: "bg-ok/15 text-ok",
    warn: "bg-warn/15 text-warn",
    violet: "bg-violet/20 text-[#c4a1ff]",
  }[tone];
  return <span className={`rounded px-1.5 py-0.5 text-xs font-medium ${styles}`}>{children}</span>;
}

/** Tabla con los primeros `initial` elementos y un botón para ver el resto. */
function Expandable<T>({
  items,
  initial = 10,
  render,
  head,
}: {
  items: T[];
  initial?: number;
  render: (item: T, i: number) => ReactNode;
  head: ReactNode;
}) {
  const [all, setAll] = useState(false);
  const shown = all ? items : items.slice(0, initial);
  return (
    <>
      <div className="overflow-x-auto">
        <table className="w-full text-left text-sm">
          <thead className="text-xs text-muted">{head}</thead>
          <tbody className="divide-y divide-line/60">{shown.map(render)}</tbody>
        </table>
      </div>
      {items.length > initial && (
        <button onClick={() => setAll(!all)} className="mt-2 text-xs text-link hover:underline">
          {all ? "Ver menos" : `Ver los ${items.length}`}
        </button>
      )}
    </>
  );
}

const METHOD_STYLE: Record<string, string> = {
  GET: "text-ok",
  POST: "text-link",
  PUT: "text-warn",
  PATCH: "text-warn",
  DELETE: "text-danger",
};

const fileRef = (file: string, line?: number) => (
  <span className="font-mono text-xs text-muted">
    {file}
    {line ? `:${line}` : ""}
  </span>
);

export function AnalysisReport({
  report,
  projectId,
  onUsePlan,
}: {
  report: Report;
  projectId: string;
  /** Sin esto no se muestra el borrador de plan (los planes van por módulo). */
  onUsePlan?: (markdown: string) => Promise<void>;
}) {
  const t = report.totals;
  const a = report.architecture;
  const dup = report.duplication;
  const a11y = report.accessibility;
  const langs = report.languages.filter((l) => l.programming);
  const ecosystems = countByEcosystem(report.dependencies);
  const timings = analysisTimings(report);

  return (
    <div className="space-y-6">
      <Card
        title="Resumen"
        actions={
          <div className="flex items-center gap-4">
            <span className="text-xs text-muted">
              {report.root}/ · commit <span className="font-mono">{shortCommit(report.commit)}</span> ·{" "}
              {formatDate(report.generated_at)}
            </span>
            {report.has_pdf && (
              <a
                href={api.analysisPdfUrl(report.analysis_id)}
                className="inline-flex min-h-9 items-center rounded-lg bg-primary px-4 text-sm font-semibold text-white hover:bg-primary-hover"
              >
                Descargar PDF
              </a>
            )}
          </div>
        }
      >
        <div className="grid grid-cols-2 gap-3 md:grid-cols-4">
          <Stat label="Ficheros" value={t.files} hint={`${t.lines.toLocaleString("es-ES")} líneas · ${formatBytes(t.bytes)}`} />
          <Stat label="Símbolos" value={t.symbols} hint={`${t.parsed_files} ficheros analizados`} />
          <Stat label="Endpoints" value={t.endpoints} hint={`${a.route_groups.length} grupos de rutas`} />
          <Stat label="Dependencias" value={report.dependencies.length} hint={`${t.external_packages} usadas en el código`} />
          <Stat label="Código duplicado" value={`${dup.percent}%`} hint={`${dup.clone_count} bloques`} />
          <Stat label="Accesibilidad" value={a11y.total} hint={`problemas en ${a11y.files_checked} plantillas`} />
          <Stat label="Imports internos" value={t.internal_imports} />
          <Stat label="Errores de sintaxis" value={t.files_with_syntax_errors} hint="ficheros que no se analizaron bien" />
        </div>
        <p className="mt-4 text-sm">
          <Tag tone="violet">{STYLE_LABEL[a.style] ?? a.style}</Tag> <span className="ml-1">{a.summary}</span>
        </p>
        <p className="mt-3 text-sm">
          <Link to={`/p/${projectId}/code/graph`} className="text-link hover:underline">
            Ver el grafo en Code →
          </Link>
        </p>
      </Card>

      {timings && (
        <Card title="Tiempos del análisis">
          <TimingsTable timings={timings} />
        </Card>
      )}

      <SecuritySection security={report.security} />

      {onUsePlan && (
        <PlanSection markdown={report.plan_markdown} onUse={() => onUsePlan(report.plan_markdown ?? "")} />
      )}

      <div className="grid gap-6 lg:grid-cols-2">
        <Card title="Lenguajes">
          <ul className="space-y-2">
            {langs.map((l) => (
              <li key={l.name}>
                <div className="flex justify-between text-sm">
                  <span>{l.name}</span>
                  <span className="tabular-nums text-muted">
                    {l.percent}% · {l.files} ficheros
                  </span>
                </div>
                <div className="mt-1 h-1.5 rounded bg-elevated">
                  <div className="h-1.5 rounded bg-primary" style={{ width: `${Math.max(l.percent, 1)}%` }} />
                </div>
              </li>
            ))}
            {langs.length === 0 && <p className="text-sm text-muted">No se detectó código.</p>}
          </ul>
        </Card>

        <Card title="Más importados">
          <p className="mb-3 text-xs text-muted">Ficheros de los que dependen más ficheros: los más acoplados.</p>
          {report.most_imported.length === 0 ? (
            <p className="text-sm text-muted">Sin imports entre ficheros.</p>
          ) : (
            <ul className="space-y-1">
              {report.most_imported.slice(0, 10).map((h) => (
                <li key={h.file} className="flex justify-between gap-4">
                  {fileRef(h.file)}
                  <span className="text-sm tabular-nums">{h.imported_by}</span>
                </li>
              ))}
            </ul>
          )}
        </Card>
      </div>

      <Card title="Arquitectura">
        <Expandable
          items={report.modules}
          head={
            <tr>
              <th className="py-1.5 pr-4 font-medium">Módulo</th>
              <th className="py-1.5 pr-4 font-medium">Tipo</th>
              <th className="py-1.5 pr-4 font-medium">Frameworks</th>
              <th className="py-1.5 pr-4 font-medium">Lenguajes</th>
              <th className="py-1.5 pr-4 text-right font-medium">Ficheros</th>
              <th className="py-1.5 text-right font-medium">Endpoints</th>
            </tr>
          }
          render={(m) => (
            <tr key={m.path}>
              <td className="py-1.5 pr-4">
                <span className="font-medium">{m.name}</span>{" "}
                <span className="font-mono text-xs text-muted">{m.path || "/"}</span>
              </td>
              <td className="py-1.5 pr-4">
                <Tag>{KIND_LABEL[m.kind] ?? m.kind}</Tag>
              </td>
              <td className="py-1.5 pr-4">{m.frameworks.join(", ") || "—"}</td>
              <td className="py-1.5 pr-4 text-muted">{m.languages.slice(0, 3).join(", ") || "—"}</td>
              <td className="py-1.5 pr-4 text-right tabular-nums">{m.files}</td>
              <td className="py-1.5 text-right tabular-nums">{m.endpoints}</td>
            </tr>
          )}
        />
        <div className="mt-5 grid gap-6 md:grid-cols-2">
          <div>
            <h3 className="mb-2 text-sm font-semibold">Grupos de rutas</h3>
            <p className="mb-2 text-xs text-muted">Candidatos a dominio si se divide el backend.</p>
            {a.route_groups.length === 0 ? (
              <p className="text-sm text-muted">Sin endpoints.</p>
            ) : (
              <ul className="space-y-1 text-sm">
                {a.route_groups.map((g) => (
                  <li key={g.prefix} className="flex justify-between gap-4">
                    <span className="font-mono">{g.prefix}</span>
                    <span className="text-muted">
                      {g.endpoints} endpoints · {g.files.length} ficheros
                    </span>
                  </li>
                ))}
              </ul>
            )}
          </div>
          <div className="space-y-3 text-sm">
            <div>
              <h3 className="mb-1 font-semibold">Pasarelas</h3>
              {a.gateways.length ? a.gateways.map((g) => <p key={g} className="font-mono text-xs">{g}</p>) : <p className="text-muted">Ninguna detectada.</p>}
            </div>
            <div>
              <h3 className="mb-1 font-semibold">Docker</h3>
              <p className="text-muted">
                {a.dockerfiles.length} Dockerfile{a.dockerfiles.length === 1 ? "" : "s"}
                {a.compose_services.length > 0 && ` · Compose: ${a.compose_services.join(", ")}`}
              </p>
            </div>
          </div>
        </div>
        {a.frontends.length > 0 && (
          <div className="mt-5">
            <h3 className="mb-2 text-sm font-semibold">Frontend</h3>
            <ul className="space-y-2 text-sm">
              {a.frontends.map((f) => (
                <li key={f.module} className="flex flex-wrap items-center gap-2">
                  <span className="font-mono text-xs text-muted">{f.module || "/"}</span>
                  {[...f.frameworks, ...f.styling].map((x) => (
                    <Tag key={x}>{x}</Tag>
                  ))}
                  {f.on_target_stack ? (
                    <Tag tone="ok">Ya usa React + Tailwind CSS</Tag>
                  ) : (
                    f.notes.map((n) => (
                      <Tag key={n} tone="warn">
                        {n}
                      </Tag>
                    ))
                  )}
                </li>
              ))}
            </ul>
          </div>
        )}
      </Card>

      <Card title={`Endpoints (${t.endpoints})`}>
        {report.endpoints.length === 0 ? (
          <p className="text-sm text-muted">No se detectaron endpoints.</p>
        ) : (
          <Expandable
            items={report.endpoints}
            initial={15}
            head={
              <tr>
                <th className="py-1.5 pr-4 font-medium">Método</th>
                <th className="py-1.5 pr-4 font-medium">Ruta</th>
                <th className="py-1.5 pr-4 font-medium">Framework</th>
                <th className="py-1.5 font-medium">Fichero</th>
              </tr>
            }
            render={(e, i) => (
              <tr key={i}>
                <td className={`py-1.5 pr-4 font-mono text-xs font-semibold ${METHOD_STYLE[e.method] ?? "text-muted"}`}>{e.method}</td>
                <td className="py-1.5 pr-4 font-mono text-xs">{e.route}</td>
                <td className="py-1.5 pr-4 text-muted">{e.framework}</td>
                <td className="py-1.5">{fileRef(e.file, e.line)}</td>
              </tr>
            )}
          />
        )}
      </Card>

      <div className="grid gap-6 lg:grid-cols-2">
        <Card title={`Código duplicado (${dup.percent}%)`}>
          <p className="mb-3 text-xs text-muted">
            {dup.duplicated_lines.toLocaleString("es-ES")} de {dup.total_lines.toLocaleString("es-ES")} líneas significativas
            repiten código anterior (bloques de 6 líneas o más).
          </p>
          {dup.clones.length === 0 ? (
            <p className="text-sm text-muted">Sin bloques duplicados.</p>
          ) : (
            <Expandable
              items={dup.clones}
              initial={8}
              head={
                <tr>
                  <th className="py-1.5 pr-3 text-right font-medium">Líneas</th>
                  <th className="py-1.5 font-medium">Original y copia</th>
                </tr>
              }
              render={(c, i) => (
                <tr key={i}>
                  <td className="py-1.5 pr-3 text-right align-top tabular-nums">{c.lines}</td>
                  <td className="py-1.5">
                    <div>{fileRef(c.first.file, c.first.start_line)}</div>
                    <div>{fileRef(c.second.file, c.second.start_line)}</div>
                  </td>
                </tr>
              )}
            />
          )}
        </Card>

        <Card title={`Accesibilidad (${a11y.total})`}>
          {a11y.files_checked === 0 ? (
            <p className="text-sm text-muted">No hay plantillas ni componentes de interfaz.</p>
          ) : a11y.total === 0 ? (
            <p className="text-sm text-ok">Sin problemas detectados en {a11y.files_checked} plantillas.</p>
          ) : (
            <>
              <ul className="mb-3 space-y-1 text-sm">
                {Object.entries(a11y.by_rule).map(([rule, n]) => (
                  <li key={rule} className="flex justify-between gap-4">
                    <span>{rule}</span>
                    <span className="tabular-nums text-muted">{n}</span>
                  </li>
                ))}
              </ul>
              <Expandable
                items={a11y.issues}
                initial={5}
                head={null}
                render={(x, i) => (
                  <tr key={i}>
                    <td className="py-1">{fileRef(x.file, x.line)}</td>
                    <td className="py-1 text-xs text-muted">{x.rule}</td>
                  </tr>
                )}
              />
            </>
          )}
        </Card>
      </div>

      <Card title={`Dependencias (${report.dependencies.length})`}>
        <p className="mb-3 flex flex-wrap gap-2">
          {ecosystems.map(([e, n]) => (
            <Tag key={e}>
              {e}: {n}
            </Tag>
          ))}
        </p>
        {report.dependencies.length > 0 && (
          <Expandable
            items={report.dependencies}
            initial={10}
            head={
              <tr>
                <th className="py-1.5 pr-4 font-medium">Paquete</th>
                <th className="py-1.5 pr-4 font-medium">Versión</th>
                <th className="py-1.5 font-medium">Manifiesto</th>
              </tr>
            }
            render={(d, i) => (
              <tr key={i}>
                <td className="py-1.5 pr-4 font-mono text-xs">
                  {d.name} {d.dev && <Tag>dev</Tag>}
                </td>
                <td className="py-1.5 pr-4 font-mono text-xs text-muted">{d.version || "—"}</td>
                <td className="py-1.5">{fileRef(d.manifest)}</td>
              </tr>
            )}
          />
        )}
      </Card>
    </div>
  );
}
