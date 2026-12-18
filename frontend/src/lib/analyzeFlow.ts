// Analyze in three steps: Source (the legacy code, from a zip or a git repo),
// Analyze (analyze it to prepare the coding) and Code (create the modules the
// analysis proposes). This decides where each step stands; ModuleFlow draws
// it. A step is not due (pending) until the previous one is done.
import type { Analysis } from "../api/client";
import type { Stage } from "./moduleFlow";
import { shortCommit } from "./format";

export type AnalyzeStageId = "source" | "analysis" | "code";

export type AnalyzeInput = {
  /** Folders in legacy/ (one per import). */
  imports: string[];
  /** Saved git repositories. */
  repos: number;
  /** Importing a zip or fetching a repo right now. */
  importing: "zip" | "git" | null;
  /** Latest analysis of legacy/ (may be running). */
  latest: Analysis | null;
  /** The analysis is running (and its latest step, if any). */
  running: boolean;
  progress?: string;
  /** Proposals of the latest finished analysis, and how many are already modules. */
  proposed: number;
  created: number;
  /** There is a finished report. */
  hasReport: boolean;
};

export type AnalyzeFlow = { stages: Stage<AnalyzeStageId>[]; current: AnalyzeStageId };

const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

function sourceStage(i: AnalyzeInput): Stage<AnalyzeStageId> {
  const base = { id: "source" as const, label: "Source" };
  if (i.importing)
    return { ...base, state: "running", detail: i.importing === "git" ? "Fetching the repository…" : "Importing the zip…" };
  if (i.imports.length === 0)
    return { ...base, state: "todo", detail: i.repos > 0 ? "Fetch a repository" : "No code yet" };
  return { ...base, state: "done", detail: plural(i.imports.length, "import", "imports") };
}

function analysisStage(i: AnalyzeInput, ready: boolean): Stage<AnalyzeStageId> {
  const base = { id: "analysis" as const, label: "Analyze" };
  if (i.running) return { ...base, state: "running", detail: i.progress || "Analyzing…" };
  if (!ready) return { ...base, state: "pending", detail: "After importing the code" };
  if (!i.latest) return { ...base, state: "todo", detail: "Not analyzed" };
  if (i.latest.status === "failed") return { ...base, state: "error", detail: "Analysis failed" };
  if (i.latest.status === "succeeded")
    return { ...base, state: "done", detail: `Analyzed · ${shortCommit(i.latest.commit)}` };
  return { ...base, state: "running", detail: "Queued…" };
}

function codeStage(i: AnalyzeInput, ready: boolean): Stage<AnalyzeStageId> {
  const base = { id: "code" as const, label: "Code" };
  if (!ready) return { ...base, state: "pending", detail: "After analyzing" };
  if (i.proposed === 0)
    return { ...base, state: i.hasReport ? "done" : "todo", detail: "No proposed modules" };
  if (i.created >= i.proposed)
    return { ...base, state: "done", detail: `${plural(i.created, "module created", "modules created")}` };
  if (i.created > 0)
    return { ...base, state: "todo", detail: `${i.created} of ${plural(i.proposed, "module", "modules")} created` };
  return { ...base, state: "todo", detail: plural(i.proposed, "proposed module", "proposed modules") };
}

export function analyzeFlow(i: AnalyzeInput): AnalyzeFlow {
  const source = sourceStage(i);
  const analysis = analysisStage(i, source.state === "done");
  const code = codeStage(i, analysis.state === "done" && i.hasReport);
  const stages = [source, analysis, code];
  const current = stages.find((s) => s.state !== "done")?.id ?? "code";
  return { stages, current };
}
