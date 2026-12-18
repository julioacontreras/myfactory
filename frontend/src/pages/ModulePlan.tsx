// A module's plan: each module has its own page, with its plan in markdown, and
// generates its code separately from the others. One imported as is has no
// plan or rules: it keeps its code and is only deployed.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { Link, Navigate, useOutletContext, useParams } from "react-router";

import {
  api,
  type CodePlan,
  type Module,
  type ModuleEndpoint,
  type ModuleKind,
  type ModuleRules,
  type Step,
} from "../api/client";
import { CodePlanPanel } from "../components/CodePlanPanel";
import { EndpointPicker } from "../components/EndpointPicker";
import { ModuleFlow, type FlowAction } from "../components/ModuleFlow";
import { ModuleRulesCard } from "../components/ModuleRules";
import { ModuleStatusBadge } from "../components/ModuleStatus";
import { ModuleIrCard } from "../components/ModuleIr";
import type { ProjectContext } from "../components/Layout";
import { Button, Card, ErrorText, inputClass } from "../components/ui";
import { useSteps } from "../hooks/useSteps";
import {
  planIsBlank,
  planTemplate,
  withoutComments,
} from "../lib/planTemplates";
import { sameSet, savedSelection } from "../lib/endpoints";
import { moduleFlow, planMatchesRules, type StageId } from "../lib/moduleFlow";
import { extracting, needsApproval } from "../lib/rules";
import { extractionChime, planChime, playChime, type Chime } from "../lib/sound";

/** Old `plan` route: goes to the selected module's plan, or to the list if there is none. */
export function PlanRedirect() {
  const { project, module } = useOutletContext<ProjectContext>();
  const list = `/p/${project.id}/code/modules`;
  return <Navigate to={module ? `${list}/${module.id}` : list} replace />;
}

/** Old `modules` and `modules/:moduleId` routes: now Code's Modules tab. */
export function ModulesRedirect() {
  const { moduleId } = useParams();
  const { project } = useOutletContext<ProjectContext>();
  const list = `/p/${project.id}/code/modules`;
  return <Navigate to={moduleId ? `${list}/${moduleId}` : list} replace />;
}

export function ModulePage() {
  const { moduleId = "" } = useParams();
  const {
    modules,
    modulesLoaded,
    module: selected,
    selectModule,
  } = useOutletContext<ProjectContext>();
  const module = modules.find((m) => m.id === moduleId) ?? null;

  // Opening a module also selects it for Code, Ship and Tracking.
  useEffect(() => {
    if (module && selected?.id !== module.id) selectModule(module.id);
  }, [module, selected?.id, selectModule]);

  if (!module) {
    return (
      <>
        <h2 className="mb-4 text-xl font-semibold">Module</h2>
        <Card>
          <p className="text-sm text-muted">
            {modulesLoaded
              ? "This module does not exist or has been deleted."
              : "Loading…"}{" "}
            <Link to=".." relative="path" className="text-link hover:underline">
              See the modules
            </Link>
          </p>
        </Card>
      </>
    );
  }
  if (module.imported) return <ImportedModule module={module} />;
  // The key resets the state when the module changes.
  return <ModulePlan key={module.id} module={module} />;
}

const linkButton =
  "inline-flex min-h-9 items-center justify-center rounded-lg border border-line bg-surface px-4 text-sm font-semibold text-fg transition-colors hover:border-muted hover:bg-elevated";

/** Module imported without migrating: its code is the legacy's; only Docker and Ship. */
function ImportedModule({ module }: { module: Module }) {
  const { project } = useOutletContext<ProjectContext>();
  return (
    <>
      <p className="mb-2 text-sm">
        <Link to=".." relative="path" className="text-link hover:underline">
          ← Modules
        </Link>
      </p>
      <div className="mb-6 flex flex-wrap items-start justify-between gap-4">
        <div>
          <div className="flex flex-wrap items-center gap-3">
            <h2 className="font-mono text-xl font-semibold">{module.name}/</h2>
            <ModuleStatusBadge status={module.status} detail={module.status_detail} />
          </div>
          <p className="mt-1 text-sm text-muted">
            {module.source_path ? (
              <>
                Imported as is from <span className="font-mono">{module.source_path}/</span>, not migrated.
              </>
            ) : (
              "Imported as is from a zip, not migrated."
            )}
          </p>
        </div>
        <div className="flex flex-wrap gap-2">
          <Link to="details" className={linkButton} title="Legacy analysis, environment variables and Docker">
            Details
          </Link>
          <a
            href={api.moduleZipUrl(module.id)}
            download
            className={linkButton}
            title={`Download ${module.path}/ as it is on main`}
          >
            Download code (.zip)
          </a>
        </div>
      </div>
      <Card title="Code">
        <p className="text-sm">
          {module.path}/ has the code that was imported{module.source_path ? ` from ${module.source_path}/` : ""} and
          keeps it: no rules are extracted and no new code is generated.
          Its analysis is in Details.
        </p>
        <p className="mt-2 text-sm text-muted">
          Its Dockerfile and compose are prepared automatically when it is created; you can review them in{" "}
          <Link to="details" className="text-link hover:underline">
            Details
          </Link>{" "}
          and deploy it from{" "}
          <Link to={`/p/${project.id}/ship`} className="text-link hover:underline">
            Ship
          </Link>
          .
        </p>
      </Card>
    </>
  );
}

function ModulePlan({ module }: { module: Module }) {
  const { project, reloadModules } = useOutletContext<ProjectContext>();
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(module.plan_markdown);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [flowError, setFlowError] = useState<string | null>(null);

  // Latest generation plan and its tasks, kept up to date with the live steps.
  const [codePlan, setCodePlan] = useState<CodePlan | null>(null);
  // How long each previous plan took to plan: to estimate the current one.
  const [previousPlanning, setPreviousPlanning] = useState<number[]>([]);
  const { steps } = useSteps(project.id);
  const lastCodeStep = useMemo(
    () => steps.find((st) => st.service === "myfactory-code")?.id ?? 0,
    [steps],
  );
  const loadCodePlan = useCallback(async () => {
    const { plans } = await api.listCodePlans(module.id);
    setPreviousPlanning(plans.slice(1).map((p) => p.planning_seconds));
    setCodePlan(plans[0] ? await api.getCodePlan(plans[0].id) : null);
  }, [module.id]);
  useEffect(() => {
    loadCodePlan().catch((e: Error) => setError(e.message));
  }, [loadCodePlan, lastCodeStep]);

  // Module rules: reloaded on each step of the extraction
  // (myfactory-analyzer) or of the approval (myfactory-memory).
  const [rules, setRules] = useState<ModuleRules | null>(null);

  // Sound alert when a long step finishes: planning, generating the code or
  // extracting the rules. Compares with the previous status of the same job.
  useChime(codePlan?.id, codePlan?.status, planChime);
  useChime(rules?.extraction?.id, rules?.extraction?.status, extractionChime);
  const [rulesError, setRulesError] = useState<string | null>(null);
  const [rulesBusy, setRulesBusy] = useState(false);
  const lastRulesStep = useMemo(
    () =>
      steps.find(
        (st) =>
          st.service === "myfactory-analyzer" ||
          (st.service === "myfactory-memory" &&
            st.action.startsWith("module.rules")),
      )?.id ?? 0,
    [steps],
  );
  // Latest progress step of the running extraction: its phase and what is left.
  const extractionId = rules?.extraction?.id;
  const rulesProgress = useMemo(
    () =>
      steps.reduce<Step | null>(
        (last, st) =>
          st.job_id === extractionId && st.action === "rules.progress" && (!last || st.id > last.id) ? st : last,
        null,
      ),
    [steps, extractionId],
  );
  const loadRules = useCallback(
    async () => setRules(await api.getModuleRules(module.id)),
    [module.id],
  );
  useEffect(() => {
    loadRules().catch((e: Error) => setRulesError(e.message));
  }, [loadRules, lastRulesStep]);
  // An api chooses in the Plan step which endpoints it implements: those saved in
  // rules/endpoints.json and those checked now (not saved until planning).
  const isApi = module.kind === "api";
  const [endpoints, setEndpoints] = useState<ModuleEndpoint[] | null>(null);
  const [chosen, setChosen] = useState<Set<string>>(new Set());
  const [endpointsError, setEndpointsError] = useState<string | null>(null);
  const [planBusy, setPlanBusy] = useState(false);
  const saved = useMemo(() => (endpoints ? savedSelection(endpoints) : null), [endpoints]);
  const loadEndpoints = useCallback(async () => {
    if (!isApi) return;
    const r = await api.getModuleEndpoints(module.id);
    setEndpoints(r.endpoints);
    setChosen(savedSelection(r.endpoints));
  }, [isApi, module.id]);
  const rulesApproved = !!rules?.approved;
  useEffect(() => {
    if (!rulesApproved) return;
    loadEndpoints().catch((e: Error) => setEndpointsError(e.message));
  }, [loadEndpoints, rulesApproved, rules?.commit, lastCodeStep]);
  // The module status (and its current step) follows the live steps.
  useEffect(() => {
    if (lastRulesStep) void reloadModules().catch(() => {});
  }, [lastRulesStep, reloadModules]);
  const stopRules = () => {
    if (
      !confirm(
        `Stop writing the rules of ${module.name}? The running job is cut off and nothing is written.`,
      )
    )
      return;
    void rulesAction(() => api.stopModuleRules(module.id));
  };
  const rulesAction = async (action: () => Promise<unknown>) => {
    setRulesBusy(true);
    setRulesError(null);
    try {
      await action();
      await Promise.all([loadRules(), reloadModules()]);
    } catch (e) {
      setRulesError((e as Error).message);
    } finally {
      setRulesBusy(false);
    }
  };
  const extractRules = () => {
    if (needsApproval(rules) || rules?.approved) {
      if (
        !confirm(
          `The rules of ${module.name} will be replaced and will need to be approved again. Continue?`,
        )
      )
        return;
    }
    void rulesAction(() => api.extractModuleRules(module.id));
  };
  // Every module is generated from its approved rules: they come from its legacy (if
  // migrated) or from its plan.
  const migrated = !!module.source_path;
  const hasRules = Object.keys(rules?.files ?? {}).length > 0;
  const blockedByRules =
    !rules?.approved || needsApproval(rules) || extracting(rules);
  const blockedReason = extracting(rules)
    ? "Its rules are being written"
    : !hasRules
      ? migrated
        ? "Extract its rules from the legacy and approve them before generating"
        : "Write the plan: its rules come from it, and you approve them before generating"
      : "Approve the module's rules before generating";

  const generate = async () => {
    if (
      codePlan &&
      ["planning", "proposed", "running", "paused"].includes(codePlan.status)
    ) {
      if (
        !confirm(
          `There is already a plan in progress for ${module.name}. Plan again with the current plan?`,
        )
      )
        return;
    }
    if (isApi && chosen.size === 0) {
      setFlowError("Check at least one endpoint to implement in the Plan step.");
      setEndpointsError("Check at least one endpoint to implement.");
      setPicked("plan");
      return;
    }
    setFlowError(null);
    setEndpointsError(null);
    setPlanBusy(true);
    try {
      // The selection is saved before planning: the plan reads it from main.
      if (isApi && saved && !sameSet(saved, chosen))
        await api.saveModuleEndpoints(module.id, [...chosen]);
      await api.createCodePlan(module.id);
      await Promise.all([loadCodePlan(), loadEndpoints()]);
    } catch (e) {
      setFlowError((e as Error).message);
      setEndpointsError((e as Error).message);
    } finally {
      setPlanBusy(false);
    }
  };

  const save = async () => {
    // A new plan rewrites the rules and removes their approval.
    const rewrites =
      draft !== module.plan_markdown && (migrated || !planIsBlank(draft));
    if (
      rewrites &&
      !confirm(
        `Saving the plan will rewrite the rules of ${module.name}${migrated ? " (from the legacy, with these instructions)" : ""} and they will need to be approved again. Continue?`,
      )
    )
      return;
    setBusy(true);
    setError(null);
    try {
      await api.updateModule(module.id, { plan_markdown: draft });
      await Promise.all([reloadModules(), loadRules()]);
      setEditing(false);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  // Rules → Plan → Code flow: the current step and the one chosen to see its
  // details (goes back to the current step each time it advances).
  const flow = moduleFlow(rules, codePlan, isApi ? saved : null);
  // Checked endpoints that differ from the latest plan's: time to plan.
  const selectionChanged = isApi && !!codePlan && !sameSet(chosen, codePlan.endpoints ?? []);
  const [picked, setPicked] = useState<StageId | null>(null);
  useEffect(() => setPicked(null), [flow.current]);
  const shown = picked ?? flow.current;
  const detailsRef = useRef<HTMLDivElement>(null);
  const showDetails = (id: StageId) => {
    setPicked(id);
    detailsRef.current?.scrollIntoView({ behavior: "smooth", block: "start" });
  };
  const stage = flow.stages.find((s) => s.id === flow.current)!;
  const noPlanText = !migrated && planIsBlank(module.plan_markdown);
  const action: FlowAction | null = (() => {
    if (flow.current === "rules") {
      if (stage.state === "running")
        return { label: "Stop", variant: "secondary", onClick: stopRules, disabled: rulesBusy };
      if (needsApproval(rules))
        return {
          label: "Approve rules",
          onClick: () => void rulesAction(() => api.approveModuleRules(module.id)),
          disabled: rulesBusy,
          title: "Review the rules (below) and approve them to plan the code",
        };
      return {
        label: stage.state === "error" ? "Retry" : "Generate",
        onClick: extractRules,
        disabled: rulesBusy || noPlanText,
        title: noPlanText ? blockedReason : migrated ? "Extract its rules from the legacy" : "Write its rules from the plan",
      };
    }
    if (flow.current === "plan") {
      if (stage.state === "running") return null;
      if (codePlan?.status === "proposed" && flow.planIsCurrent && !selectionChanged)
        return { label: "Review and approve", onClick: () => showDetails("plan") };
      const none = isApi && chosen.size === 0;
      return {
        label: stage.state === "error" ? "Retry" : "Generate",
        onClick: () => void generate(),
        disabled: none || planBusy,
        title: none
          ? "Check below the endpoints you want to implement"
          : "Plans the code from its approved rules: proposes tasks for you to approve",
      };
    }
    if (stage.state === "error")
      return { label: "See tasks", variant: "secondary", onClick: () => showDetails("code") };
    return null;
  })();

  const codePlanCard = (title: string) =>
    codePlan && (
      <Card title={title}>
        {!flow.planIsCurrent && (
          <p className="mb-3 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-sm text-warn">
            {planMatchesRules(codePlan, rules)
              ? "This plan is for other endpoints. Click Generate in Plan to plan with the ones chosen now."
              : "This plan predates the currently approved rules. Click Generate in Plan to plan with the current ones."}
          </p>
        )}
        <CodePlanPanel
          key={`${codePlan.id}-${codePlan.status}-${codePlan.tasks.filter((t) => t.status === "proposed").length}`}
          plan={codePlan}
          projectId={project.id}
          onChanged={loadCodePlan}
          steps={steps}
          previousPlanning={previousPlanning}
        />
      </Card>
    );

  const details = (() => {
    if (shown === "rules") {
      if (migrated || hasRules || !!rules?.extraction)
        return (
          <ModuleRulesCard
            projectId={project.id}
            source={migrated ? "legacy" : "plan"}
            rules={rules}
            progressStep={rulesProgress}
            error={rulesError}
            busy={rulesBusy}
            onExtract={extractRules}
            onApprove={() =>
              void rulesAction(() => api.approveModuleRules(module.id))
            }
            onSave={async (file, value) => {
              // Validator errors go back to the editor (nothing is saved).
              setRulesBusy(true);
              try {
                await api.saveModuleRules(module.id, { [file]: value });
                await Promise.all([loadRules(), reloadModules()]);
              } finally {
                setRulesBusy(false);
              }
            }}
          />
        );
      return (
        <Card title="Rules">
          <p className="text-sm text-muted">
            {noPlanText
              ? "This module has no rules yet. Write its plan (below): its rules come from it, and you review and approve them here."
              : "This module has no rules yet. Click Generate to write them from its plan."}
          </p>
          <ErrorText error={rulesError} />
        </Card>
      );
    }
    const title = shown === "plan" ? "Generation plan" : "Code generation";
    const picker = shown === "plan" && isApi && !blockedByRules && (
      <EndpointPicker
        endpoints={endpoints}
        chosen={chosen}
        onChange={setChosen}
        onGenerate={() => void generate()}
        dirty={!codePlan || selectionChanged || !flow.planIsCurrent}
        busy={planBusy || ["planning", "running", "paused"].includes(codePlan?.status ?? "")}
        error={endpointsError}
      />
    );
    if (picker)
      return (
        <div className="space-y-4">
          {picker}
          {codePlanCard(title)}
        </div>
      );
    return (
      codePlanCard(title) || (
        <Card title={title}>
          <p className="text-sm text-muted">
            {blockedByRules
              ? `${blockedReason}.`
              : shown === "plan"
                ? "Not planned yet. Click Generate: it proposes the tasks you approve before writing the code."
                : "Approve the generation plan to start writing the code."}
          </p>
        </Card>
      )
    );
  })();

  return (
    <>
      <p className="mb-2 text-sm">
        <Link to=".." relative="path" className="text-link hover:underline">
          ← Modules
        </Link>
      </p>
      <div className="mb-6 flex flex-wrap items-start justify-between gap-4">
        <div>
          <div className="flex flex-wrap items-center gap-3">
            <h2 className="font-mono text-xl font-semibold">{module.name}/</h2>
            <ModuleStatusBadge
              status={module.status}
              detail={module.status_detail}
              onStop={stopRules}
              busy={rulesBusy}
            />
          </div>
          <p className="mt-1 text-sm text-muted">
            Module plan. It is generated separately from the other modules and its
            tasks only write to {module.path}/.
          </p>
        </div>
        <div className="flex flex-wrap gap-2">
          <Link
            to="details"
            className="inline-flex min-h-9 items-center justify-center rounded-lg border border-line bg-surface px-4 text-sm font-semibold text-fg transition-colors hover:border-muted hover:bg-elevated"
            title="Legacy analysis, environment variables and Docker"
          >
            Details
          </Link>
          <a
            href={api.moduleZipUrl(module.id)}
            download
            className="inline-flex min-h-9 items-center justify-center rounded-lg border border-line bg-surface px-4 text-sm font-semibold text-fg transition-colors hover:border-muted hover:bg-elevated"
            title={`Download ${module.path}/ as it is on main: the generated code, its rules and its contract`}
          >
            Download code (.zip)
          </a>
        </div>
      </div>
      <div className="mb-6">
        <ModuleFlow
          flow={flow}
          selected={shown}
          onSelect={setPicked}
          action={action}
        />
        <ErrorText error={flowError} />
      </div>
      <div ref={detailsRef} className="mb-6 scroll-mt-4">
        {details}
      </div>
      <div className="mb-6">
        <ModuleIrCard
          moduleId={module.id}
          refreshKey={lastRulesStep + lastCodeStep}
        />
      </div>
      <Card
        title="Plan"
        actions={
          <div className="flex gap-2">
            {editing ? (
              <>
                <Button variant="secondary" onClick={() => setEditing(false)}>
                  Cancel
                </Button>
                <Button onClick={save} disabled={busy}>
                  Save
                </Button>
              </>
            ) : (
              <>
                <Button
                  variant="secondary"
                  onClick={() => {
                    // Without a plan, start from its kind's template.
                    setDraft(
                      module.plan_markdown ||
                        planTemplate(module.kind as ModuleKind, module.name),
                    );
                    setEditing(true);
                  }}
                >
                  Edit
                </Button>
              </>
            )}
          </div>
        }
      >
        {editing ? (
          <>
            <textarea
              className={`${inputClass} h-[60vh] font-mono text-xs`}
              value={draft}
              spellCheck={false}
              onChange={(e) => setDraft(e.target.value)}
            />
            <p className="mt-1 text-xs text-muted">
              {migrated
                ? "Instructions for extracting its rules from the legacy: they take precedence over it (what to add, change or leave out)."
                : "The module's rules come from this plan."}{" "}
              <code>&lt;!-- --&gt;</code> comments are not part of the
              plan.
            </p>
          </>
        ) : !planIsBlank(module.plan_markdown) ? (
          <article className="prose-plan">
            <Markdown remarkPlugins={[remarkGfm]}>
              {withoutComments(module.plan_markdown)}
            </Markdown>
          </article>
        ) : (
          <p className="text-sm text-muted">
            {migrated
              ? "No instructions: its rules come only from the legacy. Click Edit to add what to change when migrating it."
              : "This module has no plan yet. Click Edit to write it with its kind's template: its rules come from it."}
          </p>
        )}
        <ErrorText error={error} />
      </Card>
    </>
  );
}

/** Plays a sound when a job (same id) changes status, according to `rule`. */
function useChime(
  id: string | undefined,
  status: string | undefined,
  rule: (previous: string | undefined, current: string | undefined) => Chime | null,
) {
  const last = useRef<{ id?: string; status?: string }>({});
  useEffect(() => {
    const prev = last.current;
    if (id && prev.id === id) {
      const chime = rule(prev.status, status);
      if (chime) playChime(chime);
    }
    last.current = { id, status };
  }, [id, status, rule]);
}
