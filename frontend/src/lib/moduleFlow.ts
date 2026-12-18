// A module's flow in three steps: rules (write and approve them), generation
// plan (plan and approve its tasks) and code (generate it). This decides where
// each step stands; ModuleFlow draws it.
import type { CodePlan, ModuleRules } from "../api/client";
import { sameSet } from "./endpoints";
import { extracting, needsApproval } from "./rules";

export type StageId = "rules" | "plan" | "code";

/** pending: not due yet · todo: the person's turn · running: working · done · error. */
export type StageState = "pending" | "todo" | "running" | "done" | "error";

export type Stage<Id extends string = StageId> = { id: Id; label: string; state: StageState; detail: string };

export type Flow = {
  stages: Stage[];
  /** The first unfinished step (the last one if everything is done). */
  current: StageId;
  /** The generation plan is from the currently approved rules (not earlier ones)
   * and, in an api, from the currently selected endpoints. */
  planIsCurrent: boolean;
};

const STARTED = (t: { started_at?: string | null }) => !!t.started_at;
const OUT = new Set(["proposed", "skipped", "cancelled", "split"]);

/** The plan is newer than the last approval of the rules. */
export function planMatchesRules(plan: CodePlan | null, rules: ModuleRules | null): boolean {
  if (!plan) return false;
  const approvedAt = rules?.rules_approved_at;
  if (!approvedAt || !plan.created_at) return true;
  return Date.parse(plan.created_at) >= Date.parse(approvedAt);
}

function rulesStage(rules: ModuleRules | null): Stage {
  const base = { id: "rules" as const, label: "Rules" };
  const hasFiles = Object.keys(rules?.files ?? {}).length > 0;
  const status = rules?.extraction?.status ?? "";
  if (extracting(rules))
    return { ...base, state: "running", detail: status === "queued" ? "Queued…" : "Writing the rules…" };
  if (!hasFiles && ["failed", "blocked", "stopped"].includes(status))
    return { ...base, state: "error", detail: status === "stopped" ? "Stopped" : "Writing failed" };
  if (!hasFiles) return { ...base, state: "todo", detail: "No rules yet" };
  if (needsApproval(rules)) return { ...base, state: "todo", detail: "Pending approval" };
  return { ...base, state: "done", detail: "Approved" };
}

function planStage(plan: CodePlan | null, ready: boolean): Stage {
  const base = { id: "plan" as const, label: "Plan" };
  if (!ready) return { ...base, state: "pending", detail: "After approving the rules" };
  if (!plan) return { ...base, state: "todo", detail: "Not planned" };
  switch (plan.status) {
    case "planning":
      return { ...base, state: "running", detail: "Planning…" };
    case "proposed": {
      const n = plan.tasks.filter((t) => t.status === "proposed").length;
      return { ...base, state: "todo", detail: `${n} ${n === 1 ? "task" : "tasks"} to approve` };
    }
    case "failed":
      if (!plan.tasks.some(STARTED)) return { ...base, state: "error", detail: "Planning failed" };
      return { ...base, state: "done", detail: "Approved" };
    default:
      return { ...base, state: "done", detail: "Approved" };
  }
}

function codeStage(plan: CodePlan | null, ready: boolean): Stage {
  const base = { id: "code" as const, label: "Code" };
  if (!ready || !plan) return { ...base, state: "pending", detail: "After approving the plan" };
  const counted = plan.tasks.filter((t) => !OUT.has(t.status));
  const integrated = counted.filter((t) => t.status === "integrated").length;
  const broken = counted.filter((t) => ["failed", "blocked"].includes(t.status)).length;
  const of = `${integrated} of ${counted.length} ${counted.length === 1 ? "task" : "tasks"}`;
  if (plan.status === "running") return { ...base, state: "running", detail: `Generating · ${of}` };
  if (plan.status === "paused") return { ...base, state: "todo", detail: `Paused · ${of}` };
  if (broken > 0 || plan.status === "failed")
    return { ...base, state: "error", detail: `${broken || "Some"} failed · ${of}` };
  return { ...base, state: "done", detail: `Generated · ${of}` };
}

/** The plan is from the currently selected endpoints (`null`: not an api). */
export function planMatchesEndpoints(plan: CodePlan | null, selection: Set<string> | null): boolean {
  if (!plan || !selection) return true;
  return sameSet(selection, plan.endpoints ?? []);
}

export function moduleFlow(
  rules: ModuleRules | null,
  codePlan: CodePlan | null,
  selection: Set<string> | null = null,
): Flow {
  const planIsCurrent =
    planMatchesRules(codePlan, rules) && planMatchesEndpoints(codePlan, selection);
  const plan = planIsCurrent ? codePlan : null;
  const r = rulesStage(rules);
  const p = planStage(plan, r.state === "done");
  const c = codeStage(plan, p.state === "done");
  const stages = [r, p, c];
  const current = stages.find((s) => s.state !== "done")?.id ?? "code";
  return { stages, current, planIsCurrent };
}
