// Barra lateral con las páginas del proyecto.
import { useEffect, useState } from "react";
import { Link, NavLink, Outlet, useParams } from "react-router";

import { api, type Project } from "../api/client";
import { shortCommit } from "../lib/format";
import { Logo } from "./Logo";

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
      <aside className="flex w-60 shrink-0 flex-col border-r border-line/60 bg-bg">
        <Link to="/" className="px-5 py-5" aria-label="MyFactory: proyectos">
          <Logo />
        </Link>
        <div className="border-y border-line/60 px-5 py-3">
          <p className="truncate text-sm font-medium">{project?.name ?? "…"}</p>
          <p className="font-mono text-xs text-muted">{shortCommit(project?.head_commit)}</p>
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
        {project && <Outlet context={{ project, reload } satisfies ProjectContext} />}
      </main>
    </div>
  );
}
