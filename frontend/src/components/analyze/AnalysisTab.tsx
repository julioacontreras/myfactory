// Analyze: prepare the legacy code for coding. The running (or the
// latest) analysis and its report: routes, data, dependencies, security…
import { Link, useOutletContext } from "react-router";

import { formatDate, shortCommit } from "../../lib/format";
import type { AnalyzeContext } from "../../pages/Analyze";
import { AnalysisReport } from "../AnalysisReport";
import { Button, Card, ErrorText } from "../ui";

export function AnalysisTab() {
  const { latest, report, progress, running, analyze, importing, imports, error, tabUrl } =
    useOutletContext<AnalyzeContext>();
  const path = latest?.path ?? (imports.length === 1 ? `legacy/${imports[0]}` : "legacy");

  return (
    <div className="space-y-6">
      <Card
        title="Analysis"
        actions={
          <Button
            variant="secondary"
            onClick={() => void analyze(path)}
            disabled={imports.length === 0 || running || importing !== null}
          >
            {running ? "Analyzing…" : latest ? "Analyze again" : "Analyze"}
          </Button>
        }
      >
        <ErrorText error={error} />
        {!latest && imports.length === 0 && (
          <p className="text-sm text-muted">
            No code yet.{" "}
            <Link className="text-link hover:underline" to={tabUrl("")}>
              Import it in Source
            </Link>{" "}
            to get started.
          </p>
        )}
        {!latest && imports.length > 0 && (
          <p className="text-sm text-muted">
            There is code in <span className="font-mono">legacy/</span> not yet analyzed.
          </p>
        )}
        {latest?.status === "failed" && (
          <p className="rounded-lg border border-danger/40 bg-danger/10 px-3 py-2 text-sm text-danger">
            {latest.error || "The analysis failed."}
          </p>
        )}
        {running && (
          <ol className="space-y-1 text-sm">
            {progress.length === 0 && <li className="text-muted">Queued…</li>}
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
            Latest analysis: <span className="font-mono">{latest.path}/</span> · {formatDate(latest.finished_at)} ·
            commit <span className="font-mono">{shortCommit(latest.commit)}</span>
            {report?.proposed_modules?.length ? (
              <>
                {" "}
                ·{" "}
                <Link className="text-link hover:underline" to={tabUrl("code")}>
                  {report.proposed_modules.length} proposed modules →
                </Link>
              </>
            ) : null}
          </p>
        )}
      </Card>

      {report && <AnalysisReport report={report} />}
    </div>
  );
}
