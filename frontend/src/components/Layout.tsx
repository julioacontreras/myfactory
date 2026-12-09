// Barra lateral con las páginas del proyecto y el selector de módulo.
import { useCallback, useEffect, useState } from "react";
import { Link, NavLink, Outlet, useParams } from "react-router";

import { api, type Module, type Project } from "../api/client";
import { shortCommit } from "../lib/format";
import { MODULE_KIND_LABEL } from "../lib/report";
import { Logo } from "./Logo";
import { inputClass } from "./ui";

const PAGES = [
  { to: "analyze", label: "Analyze" },
  { to: "code", label: "Code" },
  { to: "database", label: "Database" },
  { to: "ship", label: "Ship" },
  { to: "verifier", label: "Verifier" },
  { to: "tracking", label: "Tracking" },
  { to: "models", label: "Models" },
  { to: "settings", label: "Settings" },
];

export type ProjectContext = {
  project: Project;
  reload: () => Promise<void>;
  /** Módulos del proyecto, por orden de creación. */
  modules: Module[];
  /** Si la lista de módulos ya se ha cargado al menos una vez. */
  modulesLoaded: boolean;
  /** Módulo elegido en el selector (null si el proyecto no tiene módulos). */
  module: Module | null;
  selectModule: (id: string) => void;
  reloadModules: () => Promise<Module[]>;
};

const storageKey = (projectId: string) => `myfactory:module:${projectId}`;

export function Layout() {
  const { projectId = "" } = useParams();
  const [project, setProject] = useState<Project | null>(null);
  const [modules, setModules] = useState<Module[]>([]);
  const [modulesLoaded, setModulesLoaded] = useState(false);
  const [moduleId, setModuleId] = useState<string>("");
  const [error, setError] = useState<string | null>(null);

  const reload = useCallback(async () => {
    try {
      setProject(await api.getProject(projectId));
    } catch (e) {
      setError((e as Error).message);
    }
  }, [projectId]);

  const reloadModules = useCallback(async () => {
    try {
      const { modules } = await api.listModules(projectId);
      setModules(modules);
      setModulesLoaded(true);
      return modules;
    } catch (e) {
      setError((e as Error).message);
      return [];
    }
  }, [projectId]);

  useEffect(() => {
    setProject(null);
    setModules([]);
    setModulesLoaded(false);
    setModuleId(localStorage.getItem(storageKey(projectId)) ?? "");
    void reload();
    void reloadModules();
  }, [projectId, reload, reloadModules]);

  const selectModule = useCallback(
    (id: string) => {
      setModuleId(id);
      localStorage.setItem(storageKey(projectId), id);
    },
    [projectId],
  );

  // Si el elegido ya no existe, el primero.
  const module = modules.find((m) => m.id === moduleId) ?? modules[0] ?? null;

  return (
    <div className="flex min-h-screen">
      <aside className="flex w-60 shrink-0 flex-col border-r border-line/60 bg-bg">
        <Link to="/" className="px-5 py-5" aria-label="MyFactory: proyectos">
          <Logo />
        </Link>
        <div className="border-y border-line/60 px-5 py-3">
          <p className="truncate text-sm font-medium">{project?.name ?? "…"}</p>
          <p className="font-mono text-xs text-muted">{shortCommit(project?.head_commit)}</p>
        </div>
        <div className="border-b border-line/60 px-5 py-3">
          <label htmlFor="module-select" className="mb-1 block text-xs text-muted">
            Módulo
          </label>
          {modules.length === 0 ? (
            <p className="text-xs text-muted/80">
              Sin módulos.{" "}
              <Link to="code/modules" className="text-link hover:underline">
                Crear uno
              </Link>
            </p>
          ) : (
            <select
              id="module-select"
              className={inputClass}
              value={module?.id ?? ""}
              onChange={(e) => selectModule(e.target.value)}
            >
              {modules.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.name} · {MODULE_KIND_LABEL[m.kind] ?? m.kind}
                </option>
              ))}
            </select>
          )}
        </div>
        <nav className="flex flex-col gap-0.5 p-3">
          {PAGES.map((p) => (
            <NavLink
              key={p.to}
              to={p.to}
              className={({ isActive }) =>
                `rounded-lg px-3 py-2 text-sm transition-colors ${isActive ? "bg-primary/15 font-medium text-fg" : "text-muted hover:bg-surface hover:text-fg"}`
              }
            >
              {p.label}
            </NavLink>
          ))}
        </nav>
      </aside>
      <main className="flex-1 overflow-x-auto p-8">
        {error && <p className="text-danger">{error}</p>}
        {project && (
          <Outlet
            context={{ project, reload, modules, modulesLoaded, module, selectModule, reloadModules } satisfies ProjectContext}
          />
        )}
      </main>
    </div>
  );
}
