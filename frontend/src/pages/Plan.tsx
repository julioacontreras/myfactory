// Plan: ver y editar el plan del módulo elegido, en markdown, y generar su
// código con agentes.
import { useCallback, useEffect, useMemo, useState } from "react";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { Link, useOutletContext } from "react-router";

import { api, type CodePlan, type Module } from "../api/client";
import { CodePlanPanel } from "../components/CodePlanPanel";
import type { ProjectContext } from "../components/Layout";
import { Button, Card, ErrorText, inputClass, PageHeader } from "../components/ui";
import { useSteps } from "../hooks/useSteps";

export function Plan() {
  const { module } = useOutletContext<ProjectContext>();
  if (!module) {
    return (
      <>
        <PageHeader title="Plan" description="Cada módulo tiene su propio plan." />
        <Card>
          <p className="text-sm text-muted">
            El proyecto todavía no tiene módulos.{" "}
            <Link to="../analyze" className="text-link hover:underline">
              Importa un zip en Analyze
            </Link>{" "}
            para que el análisis los proponga, o{" "}
            <Link to="../modules" className="text-link hover:underline">
              crea uno a mano
            </Link>
            .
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
      <PageHeader
        title="Plan"
        description={`Plan del módulo ${module.name}. Las tareas solo escriben en ${module.path}/.`}
      />
      <Card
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
                  disabled={!module.plan_markdown.trim() || codePlan?.status === "planning"}
                  title="El planificador divide el plan en tareas; después las apruebas"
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
