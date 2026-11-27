// Analyze: preparar el legacy para codificar. El análisis en curso (o el
// último) y su informe: rutas, datos, dependencias, seguridad…
import { Link, useOutletContext } from "react-router";

import { formatDate, shortCommit } from "../../lib/format";
import type { AnalyzeContext } from "../../pages/Analyze";
import { AnalysisReport } from "../AnalysisReport";
import { Button, Card, ErrorText } from "../ui";

export function AnalysisTab() {
  const { project, latest, report, progress, running, analyze, importing, imports, error, tabUrl } =
    useOutletContext<AnalyzeContext>();
  const path = latest?.path ?? (imports.length === 1 ? `legacy/${imports[0]}` : "legacy");

  return (
    <div className="space-y-6">
      <Card
        title="Análisis"
        actions={
          <Button
            variant="secondary"
            onClick={() => void analyze(path)}
            disabled={imports.length === 0 || running || importing !== null}
          >
            {running ? "Analizando…" : latest ? "Analizar de nuevo" : "Analizar"}
          </Button>
        }
      >
        <ErrorText error={error} />
        {!latest && imports.length === 0 && (
          <p className="text-sm text-muted">
            Todavía no hay código.{" "}
            <Link className="text-link hover:underline" to={tabUrl("")}>
              Impórtalo en Source
            </Link>{" "}
            para empezar.
          </p>
        )}
        {!latest && imports.length > 0 && (
          <p className="text-sm text-muted">
            Hay código en <span className="font-mono">legacy/</span> sin analizar.
          </p>
        )}
        {latest?.status === "failed" && (
          <p className="rounded-lg border border-danger/40 bg-danger/10 px-3 py-2 text-sm text-danger">
            {latest.error || "El análisis falló."}
          </p>
        )}
        {running && (
          <ol className="space-y-1 text-sm">
            {progress.length === 0 && <li className="text-muted">En cola…</li>}
            {progress.map((s, i) => {
              const current = i === progress.length - 1;
              return (
                <li key={s.id} className={current ? "text-fg" : "text-muted"}>
                  <span
                    className={`mr-2 inline-block h-2 w-2 rounded-full ${current ? "animate-pulse bg-violet" : "bg-ok"}`}
                  />
                  {s.message}
                </li>
              );
            })}
          </ol>
        )}
        {latest && !running && latest.status === "succeeded" && (
          <p className="text-sm text-muted">
            Último análisis: <span className="font-mono">{latest.path}/</span> · {formatDate(latest.finished_at)} ·
            commit <span className="font-mono">{shortCommit(latest.commit)}</span>
            {report?.proposed_modules?.length ? (
              <>
                {" "}
                ·{" "}
                <Link className="text-link hover:underline" to={tabUrl("code")}>
                  {report.proposed_modules.length} módulos propuestos →
                </Link>
              </>
            ) : null}
          </p>
        )}
      </Card>

      {report && <AnalysisReport report={report} projectId={project.id} />}
    </div>
  );
}
