// Plan de un módulo: cada módulo tiene su página, con su plan en markdown, y
// genera su código por separado de los demás. Uno importado tal cual no tiene
// plan ni reglas: conserva su código y solo se despliega.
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

/** Ruta antigua `plan`: lleva al plan del módulo elegido, o a la lista si no hay. */
export function PlanRedirect() {
  const { project, module } = useOutletContext<ProjectContext>();
  const list = `/p/${project.id}/code/modules`;
  return <Navigate to={module ? `${list}/${module.id}` : list} replace />;
}

/** Rutas antiguas `modules` y `modules/:moduleId`: ahora son la pestaña Modules de Code. */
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

  // Entrar en un módulo lo elige también para Code, Ship y Tracking.
  useEffect(() => {
    if (module && selected?.id !== module.id) selectModule(module.id);
  }, [module, selected?.id, selectModule]);

  if (!module) {
    return (
      <>
        <h2 className="mb-4 text-xl font-semibold">Módulo</h2>
        <Card>
          <p className="text-sm text-muted">
            {modulesLoaded
              ? "Este módulo no existe o se ha borrado."
              : "Cargando…"}{" "}
            <Link to=".." relative="path" className="text-link hover:underline">
              Ver los módulos
            </Link>
          </p>
        </Card>
      </>
    );
  }
  if (module.imported) return <ImportedModule module={module} />;
  // La clave reinicia el estado al cambiar de módulo.
  return <ModulePlan key={module.id} module={module} />;
}

const linkButton =
  "inline-flex min-h-9 items-center justify-center rounded-lg border border-line bg-surface px-4 text-sm font-semibold text-fg transition-colors hover:border-muted hover:bg-elevated";

/** Módulo importado sin migrar: su código es el del legacy; solo Docker y Ship. */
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
                Importado tal cual desde <span className="font-mono">{module.source_path}/</span>, sin migrar.
              </>
            ) : (
              "Importado tal cual de un zip, sin migrar."
            )}
          </p>
        </div>
        <div className="flex flex-wrap gap-2">
          <Link to="details" className={linkButton} title="Análisis de su legacy, variables de entorno y Docker">
            Detalles
          </Link>
          <a
            href={api.moduleZipUrl(module.id)}
            download
            className={linkButton}
            title={`Descarga ${module.path}/ tal como está en main`}
          >
            Descargar código (.zip)
          </a>
        </div>
      </div>
      <Card title="Código">
        <p className="text-sm">
          {module.path}/ tiene el código que se importó{module.source_path ? ` de ${module.source_path}/` : ""} y se
          queda con él: no se extraen reglas ni se genera código nuevo.
          Su análisis está en Detalles.
        </p>
        <p className="mt-2 text-sm text-muted">
          Su Dockerfile y su compose se preparan solos al crearlo; puedes revisarlos en{" "}
          <Link to="details" className="text-link hover:underline">
            Detalles
          </Link>{" "}
          y desplegarlo desde{" "}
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

  // Último plan de generación y sus tareas, al día con los pasos en vivo.
  const [codePlan, setCodePlan] = useState<CodePlan | null>(null);
  // Lo que tardó en planificarse cada plan anterior: para estimar el actual.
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

  // Reglas del módulo: se recargan con cada paso de la extracción
  // (myfactory-analyzer) o de la aprobación (myfactory-memory).
  const [rules, setRules] = useState<ModuleRules | null>(null);

  // Aviso sonoro al terminar un paso largo: planificar, generar el código o
  // extraer las reglas. Compara con el estado anterior del mismo trabajo.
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
  // Último paso de progreso de la extracción en marcha: su fase y lo que queda.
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
  // Una api elige en el paso Plan qué endpoints implementa: los guardados en
  // rules/endpoints.json y los marcados ahora (sin guardar hasta planificar).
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
  // El estado del módulo (y su paso en curso) sigue a los pasos en vivo.
  useEffect(() => {
    if (lastRulesStep) void reloadModules().catch(() => {});
  }, [lastRulesStep, reloadModules]);
  const stopRules = () => {
    if (
      !confirm(
        `¿Parar la escritura de las reglas de ${module.name}? Se corta el trabajo en curso y no se escribe nada.`,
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
          `Se sustituirán las reglas de ${module.name} y habrá que aprobarlas otra vez. ¿Seguir?`,
        )
      )
        return;
    }
    void rulesAction(() => api.extractModuleRules(module.id));
  };
  // Todo módulo se genera desde sus reglas aprobadas: salen de su legacy (si
  // es migrado) o de su plan.
  const migrated = !!module.source_path;
  const hasRules = Object.keys(rules?.files ?? {}).length > 0;
  const blockedByRules =
    !rules?.approved || needsApproval(rules) || extracting(rules);
  const blockedReason = extracting(rules)
    ? "Sus reglas se están escribiendo"
    : !hasRules
      ? migrated
        ? "Extrae sus reglas del legacy y apruébalas antes de generar"
        : "Escribe el plan: de él salen sus reglas, que apruebas antes de generar"
      : "Aprueba las reglas del módulo antes de generar";

  const generate = async () => {
    if (
      codePlan &&
      ["planning", "proposed", "running", "paused"].includes(codePlan.status)
    ) {
      if (
        !confirm(
          `Ya hay un plan en curso para ${module.name}. ¿Planificar de nuevo con el plan actual?`,
        )
      )
        return;
    }
    if (isApi && chosen.size === 0) {
      setFlowError("Marca en el paso Plan al menos un endpoint para implementar.");
      setEndpointsError("Marca al menos un endpoint para implementar.");
      setPicked("plan");
      return;
    }
    setFlowError(null);
    setEndpointsError(null);
    setPlanBusy(true);
    try {
      // La selección se guarda antes de planificar: el plan la lee de main.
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
    // Un plan nuevo vuelve a escribir las reglas y quita su aprobación.
    const rewrites =
      draft !== module.plan_markdown && (migrated || !planIsBlank(draft));
    if (
      rewrites &&
      !confirm(
        `Al guardar el plan se volverán a escribir las reglas de ${module.name}${migrated ? " (del legacy, con estas instrucciones)" : ""} y habrá que aprobarlas otra vez. ¿Seguir?`,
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

  // Flujo Rules → Plan → Code: el paso en curso y el elegido para ver sus
  // detalles (vuelve al paso en curso cada vez que este avanza).
  const flow = moduleFlow(rules, codePlan, isApi ? saved : null);
  // Endpoints marcados que no son los del último plan: toca planificar.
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
        return { label: "Parar", variant: "secondary", onClick: stopRules, disabled: rulesBusy };
      if (needsApproval(rules))
        return {
          label: "Aprobar reglas",
          onClick: () => void rulesAction(() => api.approveModuleRules(module.id)),
          disabled: rulesBusy,
          title: "Revisa las reglas (abajo) y apruébalas para planificar el código",
        };
      return {
        label: stage.state === "error" ? "Reintentar" : "Generar",
        onClick: extractRules,
        disabled: rulesBusy || noPlanText,
        title: noPlanText ? blockedReason : migrated ? "Extrae sus reglas del legacy" : "Escribe sus reglas desde el plan",
      };
    }
    if (flow.current === "plan") {
      if (stage.state === "running") return null;
      if (codePlan?.status === "proposed" && flow.planIsCurrent && !selectionChanged)
        return { label: "Revisar y aprobar", onClick: () => showDetails("plan") };
      const none = isApi && chosen.size === 0;
      return {
        label: stage.state === "error" ? "Reintentar" : "Generar",
        onClick: () => void generate(),
        disabled: none || planBusy,
        title: none
          ? "Marca abajo los endpoints que quieres implementar"
          : "Planifica el código desde sus reglas aprobadas: propone tareas que apruebas",
      };
    }
    if (stage.state === "error")
      return { label: "Ver tareas", variant: "secondary", onClick: () => showDetails("code") };
    return null;
  })();

  const codePlanCard = (title: string) =>
    codePlan && (
      <Card title={title}>
        {!flow.planIsCurrent && (
          <p className="mb-3 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-sm text-warn">
            {planMatchesRules(codePlan, rules)
              ? "Este plan es de otros endpoints. Pulsa Generar en Plan para planificar con los elegidos ahora."
              : "Este plan es anterior a las reglas aprobadas ahora. Pulsa Generar en Plan para planificar con las actuales."}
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
              // Los errores del validador vuelven al editor (no se guarda nada).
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
        <Card title="Reglas">
          <p className="text-sm text-muted">
            {noPlanText
              ? "Este módulo aún no tiene reglas. Escribe su plan (abajo): de él salen sus reglas, que revisas y apruebas aquí."
              : "Este módulo aún no tiene reglas. Pulsa Generar para escribirlas desde su plan."}
          </p>
          <ErrorText error={rulesError} />
        </Card>
      );
    }
    const title = shown === "plan" ? "Plan de generación" : "Generación de código";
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
                ? "Sin planificar todavía. Pulsa Generar: se proponen las tareas que apruebas antes de escribir el código."
                : "Aprueba el plan de generación para empezar a escribir el código."}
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
            Plan del módulo. Se genera por separado de los demás módulos y sus
            tareas solo escriben en {module.path}/.
          </p>
        </div>
        <div className="flex flex-wrap gap-2">
          <Link
            to="details"
            className="inline-flex min-h-9 items-center justify-center rounded-lg border border-line bg-surface px-4 text-sm font-semibold text-fg transition-colors hover:border-muted hover:bg-elevated"
            title="Análisis de su legacy, variables de entorno y Docker"
          >
            Detalles
          </Link>
          <a
            href={api.moduleZipUrl(module.id)}
            download
            className="inline-flex min-h-9 items-center justify-center rounded-lg border border-line bg-surface px-4 text-sm font-semibold text-fg transition-colors hover:border-muted hover:bg-elevated"
            title={`Descarga ${module.path}/ tal como está en main: el código generado, sus reglas y su contrato`}
          >
            Descargar código (.zip)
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
                  Cancelar
                </Button>
                <Button onClick={save} disabled={busy}>
                  Guardar
                </Button>
              </>
            ) : (
              <>
                <Button
                  variant="secondary"
                  onClick={() => {
                    // Sin plan, se empieza por la plantilla de su tipo.
                    setDraft(
                      module.plan_markdown ||
                        planTemplate(module.kind as ModuleKind, module.name),
                    );
                    setEditing(true);
                  }}
                >
                  Editar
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
                ? "Instrucciones para extraer sus reglas del legacy: mandan sobre él (qué añadir, cambiar o dejar fuera)."
                : "De este plan salen las reglas del módulo."}{" "}
              Los comentarios <code>&lt;!-- --&gt;</code> no forman parte del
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
              ? "Sin instrucciones: sus reglas salen solo del legacy. Pulsa Editar para añadir qué cambiar al migrarlo."
              : "Este módulo todavía no tiene plan. Pulsa Editar para escribirlo con la plantilla de su tipo: de él salen sus reglas."}
          </p>
        )}
        <ErrorText error={error} />
      </Card>
    </>
  );
}

/** Suena al cambiar de estado un trabajo (mismo id), según `rule`. */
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
