// Analyze: importar el código existente (va a legacy/) y analizarlo.
import { useCallback, useEffect, useMemo, useState, type DragEvent } from "react";
import { useOutletContext } from "react-router";

import { api, type Analysis, type Import } from "../api/client";
import { AnalysisReport } from "../components/AnalysisReport";
import type { ProjectContext } from "../components/Layout";
import { Button, Card, ErrorText, PageHeader } from "../components/ui";
import { useSteps } from "../hooks/useSteps";
import { formatBytes, formatDate, shortCommit } from "../lib/format";
import { ANALYSIS_STATUS, type Report } from "../lib/report";

const ACTIVE = new Set(["queued", "running"]);

export function Analyze() {
  const { project, reload } = useOutletContext<ProjectContext>();
  const [file, setFile] = useState<File | null>(null);
  const [imported, setImported] = useState<Import | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [dragging, setDragging] = useState(false);

  // Último análisis (puede estar en marcha) y último informe terminado.
  const [latest, setLatest] = useState<Analysis | null>(null);
  const [report, setReport] = useState<Report | null>(null);
  const { steps } = useSteps(project.id);

  const load = useCallback(async () => {
    const { analyses } = await api.listAnalyses(project.id, 10);
    setLatest(analyses[0] ?? null);
    const done = analyses.find((a) => a.status === "succeeded");
    setReport(done ? ((await api.getAnalysis(done.id)).result as unknown as Report) : null);
  }, [project.id]);

  useEffect(() => {
    load().catch((e: Error) => setError(e.message));
  }, [load]);

  // Pasos del análisis en curso, en orden; al terminar se recarga.
  const progress = useMemo(
    () => (latest ? steps.filter((s) => s.job_id === latest.id).sort((a, b) => a.id - b.id) : []),
    [steps, latest],
  );
  const finished = progress.some((s) => s.action === "analysis.finish");
  useEffect(() => {
    if (finished && latest && ACTIVE.has(latest.status)) {
      load().then(reload).catch((e: Error) => setError(e.message));
    }
  }, [finished, latest, load, reload]);

  const onDrop = (e: DragEvent) => {
    e.preventDefault();
    setDragging(false);
    const f = e.dataTransfer.files[0];
    if (f) setFile(f);
  };

  const analyze = async () => {
    setError(null);
    try {
      setLatest(await api.startAnalysis(project.id));
    } catch (e) {
      setError((e as Error).message);
    }
  };

  // Importar y, si va bien, analizar.
  const upload = async () => {
    if (!file) return;
    setBusy(true);
    setError(null);
    setImported(null);
    try {
      setImported(await api.importZip(project.id, file));
      await reload();
      await analyze();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  // El borrador sustituye al plan del proyecto solo si la persona lo confirma.
  const usePlan = async (markdown: string) => {
    if (
      project.plan_markdown.trim() &&
      !confirm("El proyecto ya tiene un plan. ¿Sustituirlo por este borrador? El plan actual se perderá.")
    ) {
      throw new Error("Cancelado");
    }
    await api.updatePlan(project.id, markdown);
    await reload();
  };

  const running = latest !== null && ACTIVE.has(latest.status) && !finished;
  const status = latest ? ANALYSIS_STATUS[latest.status] : null;

  return (
    <>
      <PageHeader title="Analyze" description="Importa el código existente desde un zip y analízalo." />
      <div className="space-y-6">
        <Card title="Importar zip">
          <label
            onDragOver={(e) => {
              e.preventDefault();
              setDragging(true);
            }}
            onDragLeave={() => setDragging(false)}
            onDrop={onDrop}
            className={`flex cursor-pointer flex-col items-center justify-center rounded-lg border-2 border-dashed px-6 py-10 text-center text-sm ${dragging ? "border-primary bg-primary/10" : "border-line hover:border-muted"}`}
          >
            <input
              type="file"
              accept=".zip,application/zip"
              className="hidden"
              onChange={(e) => setFile(e.target.files?.[0] ?? null)}
            />
            {file ? (
              <span>
                <span className="font-medium">{file.name}</span> · {formatBytes(file.size)}
              </span>
            ) : (
              <span className="text-muted">Arrastra un zip aquí o haz clic para elegirlo</span>
            )}
          </label>
          <div className="mt-4 flex items-center gap-3">
            <Button onClick={upload} disabled={!file || busy || running}>
              {busy ? "Importando…" : "Importar y analizar"}
            </Button>
            <p className="text-xs text-muted">
              Se guarda en la carpeta legacy/ del workspace y sustituye lo que hubiera en ella. El commit anterior se
              conserva y se puede volver a él desde Tracking.
            </p>
          </div>
          {imported && (
            <p className="mt-3 rounded-lg border border-ok/40 bg-ok/10 px-3 py-2 text-sm text-ok">
              Importados {imported.file_count} ficheros · commit{" "}
              <span className="font-mono">{shortCommit(imported.commit)}</span>
            </p>
          )}
        </Card>

        <Card
          title="Análisis"
          actions={
            <div className="flex items-center gap-3">
              {status && (
                <span className={`rounded px-1.5 py-0.5 text-xs font-medium ${status.style}`}>{status.label}</span>
              )}
              <Button variant="secondary" onClick={analyze} disabled={running || busy}>
                {running ? "Analizando…" : "Analizar de nuevo"}
              </Button>
            </div>
          }
        >
          <ErrorText error={error} />
          {!latest && <p className="text-sm text-muted">Todavía no hay análisis. Importa un zip o pulsa Analizar.</p>}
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
                    <span className={`mr-2 inline-block h-2 w-2 rounded-full ${current ? "animate-pulse bg-violet" : "bg-ok"}`} />
                    {s.message}
                  </li>
                );
              })}
            </ol>
          )}
          {latest && !running && latest.status === "succeeded" && (
            <p className="text-sm text-muted">
              Último análisis: {formatDate(latest.finished_at)} · commit{" "}
              <span className="font-mono">{shortCommit(latest.commit)}</span>
            </p>
          )}
        </Card>

        {report && <AnalysisReport report={report} projectId={project.id} onUsePlan={usePlan} />}
      </div>
    </>
  );
}
