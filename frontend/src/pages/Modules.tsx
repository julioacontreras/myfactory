// Modules (Code tab): the project's modules. Each one is a frontend, an API or an
// internal service, with its folder and its plan. Here they are created by hand, with
// their plan written on top of their kind's template (their rules come from it); those
// that come from an analysis are created in Analyze. They can also be imported as is
// from a zip (no legacy, no migration). Their kind can be changed and they can be
// deleted. Each module's plan and rules are on its own page
// (code/modules/:moduleId). Two tabs: New (create or import) and Modules
// (the list).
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
  // Tab in `?tab=`; without it, Modules if there are any and New otherwise.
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

  // The template follows the name and kind while untouched; if something
  // was already written, changing the kind asks before replacing it.
  const changeName = (next: string) => {
    setName(next);
    if (isUntouchedTemplate(plan)) setPlan(planTemplate(kind, next));
  };
  const changeNewKind = (next: ModuleKind) => {
    setKind(next);
    if (
      isUntouchedTemplate(plan) ||
      confirm(
        `Replace what you wrote with the ${MODULE_KIND_LABEL[next]} template?`,
      )
    )
      setPlan(planTemplate(next, name));
  };

  // While any is processing, the list refreshes itself (its current step).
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
        `Stop writing the rules of ${m.name}? The running job is cut off and nothing is written.`,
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
      // Once created, go to its page: its rules show there while being written.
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
      `New name for ${m.name}. Its folder is moved in a commit and later tasks write to the new one.`,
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
        `Delete module ${m.name}? Its folder ${m.path}/ and its plan are deleted. ` +
          "Its previous plans, tickets and deployments are kept as history. " +
          "A commit is left: you can go back from Tracking.",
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
        Each module is a frontend, an API or an internal service, with its own
        folder and plan. Open a module to see its plan and generate
        its code.
      </p>
      <nav
        className="mb-6 flex gap-1 border-b border-line/60"
        role="tablist"
        aria-label="Modules tabs"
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
              This project has a plan from before modules. Create a
              module, name it and check "Use the project's previous plan"
              to assign it.
            </div>
          )}
          <Card title="New module">
            <form
              onSubmit={create}
              className="grid items-start gap-3 sm:grid-cols-[1fr_12rem_auto]"
            >
              <div>
                <label
                  className="mb-1 block text-xs text-muted"
                  htmlFor="module-name"
                >
                  Name
                </label>
                <input
                  id="module-name"
                  className={`${inputClass} font-mono ${nameError ? "border-danger" : ""}`}
                  placeholder="for example, web or payments-api"
                  value={name}
                  maxLength={40}
                  required
                  onChange={(e) => changeName(e.target.value.toLowerCase())}
                />
                <p
                  className={`mt-1 text-xs ${nameError ? "text-danger" : "text-muted"}`}
                >
                  {nameError ||
                    "It is also its folder name. If you change it later, the folder is moved."}
                </p>
              </div>
              <div>
                <label
                  className="mb-1 block text-xs text-muted"
                  htmlFor="module-kind"
                >
                  Kind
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
                    ? "Fill in the plan: the module's rules come from it"
                    : undefined
                }
              >
                Create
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
                  Fill in its kind's template: what it does, its data, its
                  operations or screens and its rules. The{" "}
                  <code>&lt;!-- --&gt;</code> comments are instructions and are not
                  part of the plan. The module's rules come from the plan; you
                  review and approve them before generating its code.
                </p>
              </div>
              {hasOldPlan && (
                <label className="flex items-center gap-2 text-sm sm:col-span-3">
                  <input
                    type="checkbox"
                    checked={adopt}
                    onChange={(e) => setAdopt(e.target.checked)}
                  />
                  Use the project's previous plan as this module's plan
                </label>
              )}
            </form>
            <p className="mt-3 text-xs text-muted">
              The module starts with an empty folder. To create modules
              from existing code,{" "}
              <Link
                to={`/p/${project.id}/analyze`}
                className="text-link hover:underline"
              >
                import the code (zip or git repository) in Analyze
              </Link>
              : the analysis proposes one for each part it detects.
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
          <Card title="Project modules">
            {modules.length === 0 ? (
              <p className="text-sm text-muted">No modules yet.</p>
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
                            selected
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
                            {m.imported ? "Imported as is from" : "Comes from"}{" "}
                            <span className="font-mono">{m.source_path}/</span>
                          </>
                        ) : m.imported ? (
                          "Imported from a zip, not migrated"
                        ) : (
                          "Created by hand"
                        )}
                        {" · "}
                        port <span className="font-mono">{m.port}</span>
                        {" · "}
                        {!m.imported &&
                          (m.plan_markdown.trim()
                            ? "with plan · "
                            : "no plan · ")}
                        {formatDate(m.created_at)}
                      </p>
                    </div>
                    <div className="flex flex-wrap items-center gap-2">
                      <select
                        aria-label={`Kind of ${m.name}`}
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
                        title="Legacy analysis, environment variables and Docker"
                      >
                        Details
                      </Button>
                      <Button
                        variant="secondary"
                        onClick={() => selectModule(m.id)}
                        disabled={module?.id === m.id}
                      >
                        Select
                      </Button>
                      <a
                        href={api.moduleZipUrl(m.id)}
                        download
                        className="inline-flex min-h-9 items-center justify-center rounded-lg border border-line bg-surface px-4 text-sm font-semibold text-fg transition-colors hover:border-muted hover:bg-elevated"
                        title={`Download ${m.path}/ as it is on main (.zip)`}
                      >
                        Download
                      </a>
                      <Button variant="secondary" onClick={() => rename(m)}>
                        Rename
                      </Button>
                      <Button variant="secondary" onClick={() => remove(m)}>
                        Delete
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
