// Analyze en tres pasos: Source (el código legacy, de un zip o de un repo
// git), Analyze (analizarlo para preparar la codificación) y Code (crear los
// módulos que propone el análisis). Aquí se decide en qué punto está cada
// paso; ModuleFlow lo dibuja. Un paso no toca (pending) hasta que el anterior
// está hecho.
import type { Analysis } from "../api/client";
import type { Stage } from "./moduleFlow";
import { shortCommit } from "./format";

export type AnalyzeStageId = "source" | "analysis" | "code";

export type AnalyzeInput = {
  /** Carpetas de legacy/ (una por importación). */
  imports: string[];
  /** Repositorios git guardados. */
  repos: number;
  /** Importando un zip o trayendo un repo ahora. */
  importing: "zip" | "git" | null;
  /** Último análisis de legacy/ (puede estar en marcha). */
  latest: Analysis | null;
  /** El análisis está en marcha (y su último paso, si hay). */
  running: boolean;
  progress?: string;
  /** Propuestas del último análisis terminado, y cuántas ya son módulos. */
  proposed: number;
  created: number;
  /** Hay un informe terminado. */
  hasReport: boolean;
};

export type AnalyzeFlow = { stages: Stage<AnalyzeStageId>[]; current: AnalyzeStageId };

const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

function sourceStage(i: AnalyzeInput): Stage<AnalyzeStageId> {
  const base = { id: "source" as const, label: "Source" };
  if (i.importing)
    return { ...base, state: "running", detail: i.importing === "git" ? "Trayendo el repositorio…" : "Importando el zip…" };
  if (i.imports.length === 0)
    return { ...base, state: "todo", detail: i.repos > 0 ? "Trae un repositorio" : "Sin código todavía" };
  return { ...base, state: "done", detail: plural(i.imports.length, "importación", "importaciones") };
}

function analysisStage(i: AnalyzeInput, ready: boolean): Stage<AnalyzeStageId> {
  const base = { id: "analysis" as const, label: "Analyze" };
  if (i.running) return { ...base, state: "running", detail: i.progress || "Analizando…" };
  if (!ready) return { ...base, state: "pending", detail: "Tras importar el código" };
  if (!i.latest) return { ...base, state: "todo", detail: "Sin analizar" };
  if (i.latest.status === "failed") return { ...base, state: "error", detail: "Falló el análisis" };
  if (i.latest.status === "succeeded")
    return { ...base, state: "done", detail: `Analizado · ${shortCommit(i.latest.commit)}` };
  return { ...base, state: "running", detail: "En cola…" };
}

function codeStage(i: AnalyzeInput, ready: boolean): Stage<AnalyzeStageId> {
  const base = { id: "code" as const, label: "Code" };
  if (!ready) return { ...base, state: "pending", detail: "Tras analizar" };
  if (i.proposed === 0)
    return { ...base, state: i.hasReport ? "done" : "todo", detail: "Sin módulos propuestos" };
  if (i.created >= i.proposed)
    return { ...base, state: "done", detail: `${plural(i.created, "módulo creado", "módulos creados")}` };
  if (i.created > 0)
    return { ...base, state: "todo", detail: `${i.created} de ${plural(i.proposed, "módulo", "módulos")} creados` };
  return { ...base, state: "todo", detail: plural(i.proposed, "módulo propuesto", "módulos propuestos") };
}

export function analyzeFlow(i: AnalyzeInput): AnalyzeFlow {
  const source = sourceStage(i);
  const analysis = analysisStage(i, source.state === "done");
  const code = codeStage(i, analysis.state === "done" && i.hasReport);
  const stages = [source, analysis, code];
  const current = stages.find((s) => s.state !== "done")?.id ?? "code";
  return { stages, current };
}
