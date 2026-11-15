// Plan de un módulo: cada módulo tiene su página, con su plan en markdown, y
// genera su código por separado de los demás.
import { useCallback, useEffect, useMemo, useState } from "react";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { Link, Navigate, useOutletContext, useParams } from "react-router";

import { api, type CodePlan, type Module, type ModuleRules } from "../api/client";
import { CodePlanPanel } from "../components/CodePlanPanel";
import { ModuleRulesCard } from "../components/ModuleRules";
import type { ProjectContext } from "../components/Layout";
import { Button, Card, ErrorText, inputClass } from "../components/ui";
import { useSteps } from "../hooks/useSteps";
import { extracting, needsApproval } from "../lib/rules";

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
  const { modules, modulesLoaded, module: selected, selectModule } = useOutletContext<ProjectContext>();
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
            {modulesLoaded ? "Este módulo no existe o se ha borrado." : "Cargando…"}{" "}
            <Link to=".." relative="path" className="text-link hover:underline">
              Ver los módulos
            </Link>
          </p>
        </Card>
      </>
    );
  }
  // La clave reinicia el estado al cambiar de módulo.
  return <ModulePlan key={module.id} module={module} />;
}

function ModulePlan({ module }: { module: Module }) {
  const { project, reloadModules } = useOutletContext<ProjectContext>();
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(module.plan_markdown);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  // Último plan de generación y sus tareas, al día con los pasos en vivo.
  const [codePlan, setCodePlan] = useState<CodePlan | null>(null);
  const { steps } = useSteps(project.id);
  const lastCodeStep = useMemo(() => steps.find((st) => st.service === "myfactory-code")?.id ?? 0, [steps]);
  const loadCodePlan = useCallback(async () => {
    const { plans } = await api.listCodePlans(module.id);
    setCodePlan(plans[0] ? await api.getCodePlan(plans[0].id) : null);
  }, [module.id]);
  useEffect(() => {
    loadCodePlan().catch((e: Error) => setError(e.message));
  }, [loadCodePlan, lastCodeStep]);

  // Reglas del módulo: se recargan con cada paso de la extracción
  // (myfactory-analyzer) o de la aprobación (myfactory-memory).
  const [rules, setRules] = useState<ModuleRules | null>(null);
  const [rulesError, setRulesError] = useState<string | null>(null);
  const [rulesBusy, setRulesBusy] = useState(false);
  const lastRulesStep = useMemo(
    () =>
      steps.find(
        (st) =>
          st.service === "myfactory-analyzer" ||
          (st.service === "myfactory-memory" && st.action.startsWith("module.rules")),
      )?.id ?? 0,
    [steps],
  );
  const loadRules = useCallback(async () => setRules(await api.getModuleRules(module.id)), [module.id]);
  useEffect(() => {
    loadRules().catch((e: Error) => setRulesError(e.message));
  }, [loadRules, lastRulesStep]);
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
      if (!confirm(`Se sustituirán las reglas de ${module.name} y habrá que aprobarlas otra vez. ¿Seguir?`)) return;
    }
    void rulesAction(() => api.extractModuleRules(module.id));
  };
  const showRules = !!module.source_path || Object.keys(rules?.files ?? {}).length > 0;
  const blockedByRules = needsApproval(rules) || extracting(rules);

  const generate = async () => {
    if (codePlan && ["planning", "proposed", "running"].includes(codePlan.status)) {
      if (!confirm(`Ya hay un plan en curso para ${module.name}. ¿Planificar de nuevo con el plan actual?`)) return;
    }
    setError(null);
    try {
      await api.createCodePlan(module.id);
      await loadCodePlan();
    } catch (e) {
      setError((e as Error).message);
    }
  };

  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.updateModule(module.id, { plan_markdown: draft });
      await reloadModules();
      setEditing(false);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <p className="mb-2 text-sm">
        <Link to=".." relative="path" className="text-link hover:underline">
          ← Modules
        </Link>
      </p>
      <div className="mb-6 flex flex-wrap items-start justify-between gap-4">
        <div>
          <h2 className="font-mono text-xl font-semibold">{module.name}/</h2>
          <p className="mt-1 text-sm text-muted">
            Plan del módulo. Se genera por separado de los demás módulos y sus tareas solo escriben en {module.path}/.
          </p>
        </div>
        <a
          href={api.moduleZipUrl(module.id)}
          download
          className="inline-flex min-h-9 items-center justify-center rounded-lg border border-line bg-surface px-4 text-sm font-semibold text-fg transition-colors hover:border-muted hover:bg-elevated"
          title={`Descarga ${module.path}/ tal como está en main: el código generado, sus reglas y su contrato`}
        >
          Descargar código (.zip)
        </a>
      </div>
      {showRules && (
        <div className="mb-6">
          <ModuleRulesCard
            projectId={project.id}
            rules={rules}
            error={rulesError}
            busy={rulesBusy}
            onExtract={extractRules}
            onApprove={() => void rulesAction(() => api.approveModuleRules(module.id))}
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
        </div>
      )}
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
                    setDraft(module.plan_markdown);
                    setEditing(true);
                  }}
                >
                  Editar
                </Button>
                <Button
                  onClick={generate}
                  disabled={!module.plan_markdown.trim() || codePlan?.status === "planning" || blockedByRules}
                  title={
                    blockedByRules
                      ? "Aprueba las reglas del módulo antes de generar"
                      : "El planificador divide el plan en tareas; después las apruebas"
                  }
                >
                  Generar
                </Button>
              </>
            )}
          </div>
        }
      >
        {editing ? (
          <textarea
            className={`${inputClass} h-[60vh] font-mono`}
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
          />
        ) : module.plan_markdown ? (
          <article className="prose-plan">
            <Markdown remarkPlugins={[remarkGfm]}>{module.plan_markdown}</Markdown>
          </article>
        ) : (
          <p className="text-sm text-muted">Este módulo todavía no tiene plan. Pulsa Editar para escribirlo.</p>
        )}
        <ErrorText error={error} />
      </Card>
      {codePlan && (
        <div className="mt-6">
          <Card title="Generación de código">
            <CodePlanPanel key={`${codePlan.id}-${codePlan.status}`} plan={codePlan} projectId={project.id} onChanged={loadCodePlan} />
          </Card>
        </div>
      )}
    </>
  );
}
