// Barra lateral con las páginas del proyecto.
import { useEffect, useState } from "react";
import { Link, NavLink, Outlet, useParams } from "react-router";

import { api, type Project } from "../api/client";
import { shortCommit } from "../lib/format";

const PAGES = [
  { to: "analyze", label: "Analyze" },
  { to: "plan", label: "Plan" },
  { to: "code", label: "Code" },
  { to: "ship", label: "Ship" },
  { to: "tracking", label: "Tracking" },
  { to: "settings", label: "Settings" },
];

export type ProjectContext = { project: Project; reload: () => Promise<void> };

export function Layout() {
  const { projectId = "" } = useParams();
  const [project, setProject] = useState<Project | null>(null);
  const [error, setError] = useState<string | null>(null);

  const reload = async () => {
    try {
      setProject(await api.getProject(projectId));
    } catch (e) {
      setError((e as Error).message);
    }
  };

  useEffect(() => {
    setProject(null);
    void reload();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [projectId]);

  return (
    <div className="flex min-h-screen">
      <aside className="flex w-56 shrink-0 flex-col border-r border-slate-200 bg-white">
        <Link to="/" className="px-5 py-4 text-lg font-semibold tracking-tight text-indigo-700">
          MyFactory
        </Link>
        <div className="border-y border-slate-100 px-5 py-3">
          <p className="truncate text-sm font-medium">{project?.name ?? "…"}</p>
          <p className="font-mono text-xs text-slate-500">{shortCommit(project?.head_commit)}</p>
        </div>
        <nav className="flex flex-col gap-0.5 p-3">
          {PAGES.map((p) => (
            <NavLink
              key={p.to}
              to={p.to}
              className={({ isActive }) =>
                `rounded-md px-3 py-2 text-sm ${isActive ? "bg-indigo-50 font-medium text-indigo-700" : "text-slate-700 hover:bg-slate-50"}`
              }
            >
              {p.label}
            </NavLink>
          ))}
        </nav>
      </aside>
      <main className="flex-1 overflow-x-auto p-8">
        {error && <p className="text-rose-700">{error}</p>}
        {project && <Outlet context={{ project, reload } satisfies ProjectContext} />}
      </main>
    </div>
  );
}
