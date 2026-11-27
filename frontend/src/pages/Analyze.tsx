// Analyze: del código legacy a los primeros módulos, en tres pestañas (rutas
// hijas de `analyze`), con el progreso dibujado encima:
// - Source: importar el código (zip) o traerlo de un repositorio git.
// - Analyze: analizarlo, para preparar el legacy antes de codificar.
// - Code: crear los módulos que propone el análisis (el nombre lo pone la persona).
// El contenedor guarda lo que comparten: el último análisis, su informe, su
// progreso y lo importado.
import { useCallback, useEffect, useMemo, useState } from "react";
import { NavLink, Outlet, useLocation, useNavigate, useOutletContext } from "react-router";

import { api, type Analysis, type GitRepo, type Step } from "../api/client";
import type { ProjectContext } from "../components/Layout";
import { ModuleFlow, type FlowAction } from "../components/ModuleFlow";
import { PageHeader } from "../components/ui";
import { useSteps } from "../hooks/useSteps";
import { analyzeFlow, type AnalyzeStageId } from "../lib/analyzeFlow";
import { ANALYSIS_STATUS, type Report } from "../lib/report";

const ACTIVE = new Set(["queued", "running"]);
/** Análisis de una importación (los de la carpeta de un módulo no se muestran aquí). */
const isImport = (a: Analysis) => a.path === "legacy" || a.path.startsWith("legacy/");

export type AnalyzeContext = ProjectContext & {
  /** Último análisis de legacy/ (puede estar en marcha) y último informe terminado. */
  latest: Analysis | null;
  report: Report | null;
  /** Pasos del análisis en curso, en orden. */
  progress: Step[];
  running: boolean;
  /** Encola el análisis de una carpeta de legacy/. */
  analyze: (path: string) => Promise<Analysis | null>;
  /** Carpetas de legacy/ y repositorios git guardados. */
  imports: string[];
  repos: GitRepo[];
  reloadSource: () => Promise<void>;
  importing: "zip" | "git" | null;
  setImporting: (v: "zip" | "git" | null) => void;
  error: string | null;
  setError: (e: string | null) => void;
  /** Ruta de una pestaña ("" = Source). */
  tabUrl: (tab: "" | "analysis" | "code") => string;
};

const TABS = [
  { to: "", label: "Source", end: true },
  { to: "analysis", label: "Analyze", end: false },
  { to: "code", label: "Code", end: false },
] as const;

const TAB_OF: Record<AnalyzeStageId, "" | "analysis" | "code"> = { source: "", analysis: "analysis", code: "code" };

export function Analyze() {
  const ctx = useOutletContext<ProjectContext>();
  const { project, modules, reload } = ctx;
  const base = `/p/${project.id}/analyze`;
  const tabUrl = useCallback((tab: "" | "analysis" | "code") => (tab ? `${base}/${tab}` : base), [base]);
  const navigate = useNavigate();
  const { pathname } = useLocation();

  const [latest, setLatest] = useState<Analysis | null>(null);
  const [report, setReport] = useState<Report | null>(null);
  const [imports, setImports] = useState<string[]>([]);
  const [repos, setRepos] = useState<GitRepo[]>([]);
  const [importing, setImporting] = useState<"zip" | "git" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const { steps } = useSteps(project.id);

  const load = useCallback(async () => {
    const analyses = (await api.listAnalyses(project.id, 30)).analyses.filter(isImport);
    setLatest(analyses[0] ?? null);
    const done = analyses.find((a) => a.status === "succeeded");
    setReport(done ? ((await api.getAnalysis(done.id)).result as unknown as Report) : null);
  }, [project.id]);

  const reloadSource = useCallback(async () => {
    const [files, saved] = await Promise.all([
      api.listFiles(project.id, "legacy").catch(() => ({ entries: [] as { path: string; is_dir: boolean }[] })),
      api.listGitRepos(project.id),
    ]);
    setImports(files.entries.filter((e) => e.is_dir).map((e) => e.path.replace(/^legacy\//, "")));
    setRepos(saved.repos);
  }, [project.id]);

  useEffect(() => {
    load().catch((e: Error) => setError(e.message));
    reloadSource().catch((e: Error) => setError(e.message));
  }, [load, reloadSource]);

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
  const running = latest !== null && ACTIVE.has(latest.status) && !finished;

  const analyze = useCallback(
    async (path: string) => {
      setError(null);
      try {
        const a = await api.startAnalysis(project.id, path);
        setLatest(a);
        return a;
      } catch (e) {
        setError((e as Error).message);
        return null;
      }
    },
    [project.id],
  );

  // Progreso de las tres pestañas.
  const proposed = report?.proposed_modules ?? [];
  const sources = useMemo(() => new Set(modules.map((m) => m.source_path)), [modules]);
  const flow = analyzeFlow({
    imports,
    repos: repos.length,
    importing,
    latest,
    running,
    progress: progress.at(-1)?.message,
    proposed: proposed.length,
    created: proposed.filter((p) => sources.has(p.source_path)).length,
    hasReport: report !== null,
  });
  const shown: AnalyzeStageId = pathname.startsWith(`${base}/analysis`)
    ? "analysis"
    : pathname.startsWith(`${base}/code`)
      ? "code"
      : "source";
  const analyzePath = latest?.path ?? (imports.length === 1 ? `legacy/${imports[0]}` : "legacy");
  const action: FlowAction | null = (() => {
    switch (flow.current) {
      case "source":
        return shown === "source" ? null : { label: "Importar código", onClick: () => navigate(tabUrl("")) };
      case "analysis":
        return {
          label: running ? "Analizando…" : latest ? "Analizar de nuevo" : "Analizar",
          disabled: running || importing !== null,
          onClick: () => {
            navigate(tabUrl("analysis"));
            void analyze(analyzePath);
          },
        };
      case "code":
        if (flow.stages[2]!.state === "done")
          return { label: "Ir a Modules", variant: "secondary", onClick: () => navigate(`/p/${project.id}/code/modules`) };
        return shown === "code" ? null : { label: "Crear módulos", onClick: () => navigate(tabUrl("code")) };
    }
  })();

  const status = latest ? ANALYSIS_STATUS[latest.status] : null;
  const value: AnalyzeContext = {
    ...ctx,
    latest,
    report,
    progress,
    running,
    analyze,
    imports,
    repos,
    reloadSource,
    importing,
    setImporting,
    error,
    setError,
    tabUrl,
  };

  return (
    <>
      <PageHeader
        title="Analyze"
        description="Trae el código legacy (zip o repositorio git), analízalo y crea los módulos que propone el análisis."
      />
      <div className="mb-6">
        <ModuleFlow
          flow={flow}
          selected={shown}
          onSelect={(id) => navigate(tabUrl(TAB_OF[id]))}
          action={action}
          label="Progreso de Analyze"
        />
      </div>
      <nav className="mb-6 flex items-center gap-1 border-b border-line/60" aria-label="Pestañas de Analyze">
        {TABS.map((t) => (
          <NavLink
            key={t.label}
            to={tabUrl(t.to)}
            end={t.end}
            className={({ isActive }) =>
              `-mb-px border-b-2 px-4 py-2 text-sm transition-colors ${isActive ? "border-primary font-medium text-fg" : "border-transparent text-muted hover:text-fg"}`
            }
          >
            {t.label}
          </NavLink>
        ))}
        {status && (
          <span className={`ml-auto rounded px-1.5 py-0.5 text-xs font-medium ${status.style}`}>{status.label}</span>
        )}
      </nav>
      <Outlet context={value} />
    </>
  );
}
