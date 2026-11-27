// Modules (pestaña de Code): los módulos del proyecto. Cada uno es un frontend, una API o un
// servicio interno, con su carpeta y su plan. Aquí se crean a mano, con su
// plan escrito sobre la plantilla de su tipo (de él salen sus reglas); los que
// salen de un análisis se crean en Analyze. También se importan tal cual
// desde un zip (sin legacy ni migración). Se cambia su tipo y se
// borran. El plan y las reglas de cada módulo están en su propia página
// (code/modules/:moduleId). Dos pestañas: New (crear o importar) y Modules
// (la lista).
import { useEffect, useState, type FormEvent } from "react";
import {
  Link,
  useNavigate,
  useOutletContext,
  useSearchParams,
} from "react-router";

import { api, type Module, type ModuleKind } from "../api/client";
import type { ProjectContext } from "../components/Layout";
import { ImportModuleCard } from "../components/ImportModule";
import { ModuleStatusBadge } from "../components/ModuleStatus";
import { Button, Card, ErrorText, inputClass } from "../components/ui";
import { formatDate } from "../lib/format";
import { anyProcessing } from "../lib/moduleStatus";
import {
  isUntouchedTemplate,
  planIsBlank,
  planTemplate,
} from "../lib/planTemplates";
import { MODULE_KIND_LABEL, moduleNameError } from "../lib/report";

const KINDS = Object.entries(MODULE_KIND_LABEL) as [ModuleKind, string][];

type Tab = "new" | "modules";
const TABS: { id: Tab; label: string }[] = [
  { id: "new", label: "New" },
  { id: "modules", label: "Modules" },
];

export function Modules() {
  const { project, reload, modules, module, selectModule, reloadModules } =
    useOutletContext<ProjectContext>();
  const [name, setName] = useState("");
  const [kind, setKind] = useState<ModuleKind>("api");
  const [plan, setPlan] = useState(() => planTemplate("api", ""));
  const [adopt, setAdopt] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const navigate = useNavigate();
  // Pestaña en `?tab=`; sin ella, Modules si ya hay alguno y New si no.
  const [params, setParams] = useSearchParams();
  const tabParam = params.get("tab");
  const tab: Tab =
    tabParam === "new" || tabParam === "modules"
      ? tabParam
      : modules.length === 0
        ? "new"
        : "modules";
  const selectTab = (next: Tab) => {
    setError(null);
    setParams({ tab: next }, { replace: true });
  };

  const hasOldPlan = project.pending_plan_markdown.trim() !== "";
  const nameError = name
    ? moduleNameError(
        name,
        modules.map((m) => m.name),
      )
    : "";
  const usesOldPlan = adopt && hasOldPlan;
  const planMissing = !usesOldPlan && planIsBlank(plan);

  // La plantilla sigue al nombre y al tipo mientras no se haya tocado; si ya
  // se escribió algo, cambiar el tipo pregunta antes de sustituirlo.
  const changeName = (next: string) => {
    setName(next);
    if (isUntouchedTemplate(plan)) setPlan(planTemplate(kind, next));
  };
  const changeNewKind = (next: ModuleKind) => {
    setKind(next);
    if (
      isUntouchedTemplate(plan) ||
      confirm(
        `¿Sustituir lo que has escrito por la plantilla de ${MODULE_KIND_LABEL[next]}?`,
      )
    )
      setPlan(planTemplate(next, name));
  };

  // Mientras alguno se procesa, la lista se refresca sola (su paso en curso).
  const processing = anyProcessing(modules);
  useEffect(() => {
    if (!processing) return;
    const t = setInterval(() => void reloadModules().catch(() => {}), 4000);
    return () => clearInterval(t);
  }, [processing, reloadModules]);

  const [stopping, setStopping] = useState<string | null>(null);
  const stop = async (m: Module) => {
    if (
      !confirm(
        `¿Parar la escritura de las reglas de ${m.name}? Se corta el trabajo en curso y no se escribe nada.`,
      )
    )
      return;
    setStopping(m.id);
    setError(null);
    try {
      await api.stopModuleRules(m.id);
      await reloadModules();
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setStopping(null);
    }
  };

  const refresh = async () => {
    await reloadModules();
    await reload();
  };

  const create = async (e: FormEvent) => {
    e.preventDefault();
    if (
      moduleNameError(
        name,
        modules.map((m) => m.name),
      )
    )
      return;
    setBusy(true);
    setError(null);
    try {
      const r = await api.createModules(project.id, [
        {
          name,
          kind,
          plan_markdown: usesOldPlan ? undefined : plan,
          from_project_plan: usesOldPlan,
        },
      ]);
      setName("");
      setPlan(planTemplate(kind, ""));
      setAdopt(false);
      await refresh();
      // Al crearlo, a su página: allí se ven sus reglas mientras se escriben.
      if (r.modules[0]) navigate(r.modules[0].id);
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const changeKind = async (m: Module, next: ModuleKind) => {
    setError(null);
    try {
      await api.updateModule(m.id, { kind: next });
      await reloadModules();
    } catch (err) {
      setError((err as Error).message);
    }
  };

  const rename = async (m: Module) => {
    const name = prompt(
      `Nombre nuevo para ${m.name}. Su carpeta se mueve en un commit y las tareas siguientes escriben en la nueva.`,
      m.name,
    );
    if (name === null || name.trim() === m.name) return;
    const problem = moduleNameError(
      name.trim(),
      modules.filter((x) => x.id !== m.id).map((x) => x.name),
    );
    if (problem) {
      setError(`${name.trim()}: ${problem}`);
      return;
    }
    setError(null);
    try {
      await api.renameModule(m.id, name.trim());
      await refresh();
    } catch (err) {
      setError((err as Error).message);
    }
  };

  const remove = async (m: Module) => {
    if (
      !confirm(
        `¿Borrar el módulo ${m.name}? Se borra su carpeta ${m.path}/ y su plan. ` +
          "Sus planes, tickets y despliegues anteriores quedan como historial. " +
          "Queda un commit: se puede volver atrás desde Tracking.",
      )
    )
      return;
    setError(null);
    try {
      await api.deleteModule(m.id);
      await refresh();
    } catch (err) {
      setError((err as Error).message);
    }
  };

  return (
    <>
      <p className="mb-4 text-sm text-muted">
        Cada módulo es un frontend, una API o un servicio interno, con su
        carpeta y su propio plan. Entra en un módulo para ver su plan y generar
        su código.
      </p>
      <nav
        className="mb-6 flex gap-1 border-b border-line/60"
        role="tablist"
        aria-label="Pestañas de Modules"
      >
        {TABS.map((t) => (
          <button
            key={t.id}
            type="button"
            role="tab"
            aria-selected={tab === t.id}
            onClick={() => selectTab(t.id)}
            className={`-mb-px border-b-2 px-4 py-2 text-sm transition-colors ${tab === t.id ? "border-primary font-medium text-fg" : "border-transparent text-muted hover:text-fg"}`}
          >
            {t.label}
            {t.id === "modules" && modules.length > 0 && (
              <span className="ml-1.5 text-xs text-muted">
                {modules.length}
              </span>
            )}
          </button>
        ))}
      </nav>
      {tab === "new" ? (
        <div className="space-y-6">
          {hasOldPlan && (
            <div className="rounded-xl border border-warn/40 bg-warn/10 p-4 text-sm">
              Este proyecto tiene un plan anterior a los módulos. Crea un
              módulo, ponle nombre y marca «Usar el plan anterior del proyecto»
              para asignárselo.
            </div>
          )}
          <Card title="Nuevo módulo">
            <form
              onSubmit={create}
              className="grid items-start gap-3 sm:grid-cols-[1fr_12rem_auto]"
            >
              <div>
                <label
                  className="mb-1 block text-xs text-muted"
                  htmlFor="module-name"
                >
                  Nombre
                </label>
                <input
                  id="module-name"
                  className={`${inputClass} font-mono ${nameError ? "border-danger" : ""}`}
                  placeholder="por ejemplo, web o api-pagos"
                  value={name}
                  maxLength={40}
                  required
                  onChange={(e) => changeName(e.target.value.toLowerCase())}
                />
                <p
                  className={`mt-1 text-xs ${nameError ? "text-danger" : "text-muted"}`}
                >
                  {nameError ||
                    "Es también el nombre de su carpeta. Si lo cambias después, la carpeta se mueve."}
                </p>
              </div>
              <div>
                <label
                  className="mb-1 block text-xs text-muted"
                  htmlFor="module-kind"
                >
                  Tipo
                </label>
                <select
                  id="module-kind"
                  className={inputClass}
                  value={kind}
                  onChange={(e) => changeNewKind(e.target.value as ModuleKind)}
                >
                  {KINDS.map(([k, label]) => (
                    <option key={k} value={k}>
                      {label}
                    </option>
                  ))}
                </select>
              </div>
              <Button
                type="submit"
                className="sm:mt-5"
                disabled={busy || !name || nameError !== "" || planMissing}
                title={
                  planMissing
                    ? "Completa el plan: de él salen las reglas del módulo"
                    : undefined
                }
              >
                Crear
              </Button>
              <div className="sm:col-span-3">
                <label
                  className="mb-1 block text-xs text-muted"
                  htmlFor="module-plan"
                >
                  Plan
                </label>
                <textarea
                  id="module-plan"
                  className={`${inputClass} h-80 font-mono text-xs`}
                  value={usesOldPlan ? project.pending_plan_markdown : plan}
                  disabled={usesOldPlan}
                  spellCheck={false}
                  onChange={(e) => setPlan(e.target.value)}
                />
                <p className="mt-1 text-xs text-muted">
                  Completa la plantilla de su tipo: qué hace, sus datos, sus
                  operaciones o pantallas y sus reglas. Los comentarios{" "}
                  <code>&lt;!-- --&gt;</code> son instrucciones y no forman
                  parte del plan. Del plan salen las reglas del módulo, que
                  revisas y apruebas antes de generar su código.
                </p>
              </div>
              {hasOldPlan && (
                <label className="flex items-center gap-2 text-sm sm:col-span-3">
                  <input
                    type="checkbox"
                    checked={adopt}
                    onChange={(e) => setAdopt(e.target.checked)}
                  />
                  Usar el plan anterior del proyecto como plan de este módulo
                </label>
              )}
            </form>
            <p className="mt-3 text-xs text-muted">
              El módulo empieza con la carpeta vacía. Para crear módulos a
              partir de código existente,{" "}
              <Link
                to={`/p/${project.id}/analyze`}
                className="text-link hover:underline"
              >
                importa el código (zip o repositorio git) en Analyze
              </Link>
              : el análisis propone uno por cada parte que detecta.
            </p>
            <ErrorText error={error} />
          </Card>

          <ImportModuleCard
            projectId={project.id}
            modules={modules}
            onImported={async (m) => {
              await refresh();
              navigate(m.id);
            }}
          />
        </div>
      ) : (
        <div className="space-y-6">
          <Card title="Módulos del proyecto">
            {modules.length === 0 ? (
              <p className="text-sm text-muted">Todavía no hay módulos.</p>
            ) : (
              <ul className="divide-y divide-line/60">
                {modules.map((m) => (
                  <li
                    key={m.id}
                    className="flex flex-wrap items-center justify-between gap-3 py-3"
                  >
                    <div className="min-w-0">
                      <p className="text-sm">
                        <Link
                          to={m.id}
                          className="font-mono font-medium text-link hover:underline"
                        >
                          {m.name}/
                        </Link>
                        {module?.id === m.id && (
                          <span className="ml-2 rounded bg-primary/15 px-1.5 py-0.5 text-xs font-medium">
                            elegido
                          </span>
                        )}
                      </p>
                      <div className="mt-1">
                        <ModuleStatusBadge
                          status={m.status}
                          detail={m.status_detail}
                          onStop={() => void stop(m)}
                          busy={stopping === m.id}
                        />
                      </div>
                      <p className="mt-0.5 text-xs text-muted">
                        {m.source_path ? (
                          <>
                            {m.imported ? "Importado tal cual de" : "Sale de"}{" "}
                            <span className="font-mono">{m.source_path}/</span>
                          </>
                        ) : m.imported ? (
                          "Importado de un zip, sin migrar"
                        ) : (
                          "Creado a mano"
                        )}
                        {" · "}
                        puerto <span className="font-mono">{m.port}</span>
                        {" · "}
                        {!m.imported &&
                          (m.plan_markdown.trim()
                            ? "con plan · "
                            : "sin plan · ")}
                        {formatDate(m.created_at)}
                      </p>
                    </div>
                    <div className="flex flex-wrap items-center gap-2">
                      <select
                        aria-label={`Tipo de ${m.name}`}
                        className={`${inputClass} w-44`}
                        value={m.kind}
                        onChange={(e) =>
                          changeKind(m, e.target.value as ModuleKind)
                        }
                      >
                        {KINDS.map(([k, label]) => (
                          <option key={k} value={k}>
                            {label}
                          </option>
                        ))}
                      </select>
                      <Button onClick={() => navigate(m.id)}>Plan</Button>
                      <Button
                        variant="secondary"
                        onClick={() => navigate(`${m.id}/details`)}
                        title="Análisis de su legacy, variables de entorno y Docker"
                      >
                        Detalles
                      </Button>
                      <Button
                        variant="secondary"
                        onClick={() => selectModule(m.id)}
                        disabled={module?.id === m.id}
                      >
                        Elegir
                      </Button>
                      <a
                        href={api.moduleZipUrl(m.id)}
                        download
                        className="inline-flex min-h-9 items-center justify-center rounded-lg border border-line bg-surface px-4 text-sm font-semibold text-fg transition-colors hover:border-muted hover:bg-elevated"
                        title={`Descarga ${m.path}/ tal como está en main (.zip)`}
                      >
                        Descargar
                      </a>
                      <Button variant="secondary" onClick={() => rename(m)}>
                        Renombrar
                      </Button>
                      <Button variant="secondary" onClick={() => remove(m)}>
                        Borrar
                      </Button>
                    </div>
                  </li>
                ))}
              </ul>
            )}
            <ErrorText error={error} />
          </Card>
        </div>
      )}
    </>
  );
}
