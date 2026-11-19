// Code: tres pestañas. Workspace (árbol de ficheros y visor), Graph (grafo del
// módulo elegido) y Modules (los módulos del proyecto y la página de cada uno).
import { useCallback, useEffect, useState } from "react";
import { NavLink, Outlet, useNavigate, useOutletContext, useSearchParams } from "react-router";

import { api, type FileContent, type FileEntry } from "../api/client";
import type { ProjectContext } from "../components/Layout";
import { CodeGraph } from "../components/CodeGraph";
import { Card, ErrorText, PageHeader } from "../components/ui";
import { formatBytes, shortCommit } from "../lib/format";

function Dir({
  projectId,
  commit,
  prefix,
  depth,
  selected,
  onSelect,
}: {
  projectId: string;
  commit: string;
  prefix: string;
  depth: number;
  selected: string | null;
  onSelect: (path: string) => void;
}) {
  const [entries, setEntries] = useState<FileEntry[] | null>(null);
  const [open, setOpen] = useState<Record<string, boolean>>({});

  useEffect(() => {
    api.listFiles(projectId, prefix, commit).then((r) => setEntries(r.entries)).catch(() => setEntries([]));
  }, [projectId, prefix, commit]);

  if (!entries) return <p className="py-1 text-xs text-muted/70" style={{ paddingLeft: depth * 12 }}>…</p>;
  const sorted = [...entries].sort((a, b) => Number(b.is_dir) - Number(a.is_dir) || a.path.localeCompare(b.path));
  return (
    <ul>
      {sorted.map((e) => {
        const name = e.path.split("/").pop();
        return (
          <li key={e.path}>
            <button
              onClick={() => (e.is_dir ? setOpen((o) => ({ ...o, [e.path]: !o[e.path] })) : onSelect(e.path))}
              className={`flex w-full items-center gap-1 rounded px-1 py-0.5 text-left text-sm hover:bg-elevated ${selected === e.path ? "bg-primary/15 text-fg" : "text-fg/90"}`}
              style={{ paddingLeft: depth * 12 + 4 }}
            >
              <span className="w-3 text-muted/60">{e.is_dir ? (open[e.path] ? "▾" : "▸") : ""}</span>
              <span className={e.is_dir ? "font-medium" : ""}>{name}</span>
            </button>
            {e.is_dir && open[e.path] && (
              <Dir
                projectId={projectId}
                commit={commit}
                prefix={e.path}
                depth={depth + 1}
                selected={selected}
                onSelect={onSelect}
              />
            )}
          </li>
        );
      })}
    </ul>
  );
}

const TABS = [
  { to: "", label: "Workspace", end: true },
  { to: "graph", label: "Graph", end: false },
  { to: "modules", label: "Modules", end: false },
  { to: "ticket", label: "Ticket", end: false },
];

/** Contenedor de las pestañas; cada pestaña es una ruta hija de `code`. */
export function Code() {
  const ctx = useOutletContext<ProjectContext>();
  const base = `/p/${ctx.project.id}/code`;
  return (
    <>
      <PageHeader title="Code" />
      <nav className="mb-6 flex gap-1 border-b border-line/60" aria-label="Pestañas de Code">
        {TABS.map((t) => (
          <NavLink
            key={t.label}
            to={t.to ? `${base}/${t.to}` : base}
            end={t.end}
            className={({ isActive }) =>
              `-mb-px border-b-2 px-4 py-2 text-sm transition-colors ${isActive ? "border-primary font-medium text-fg" : "border-transparent text-muted hover:text-fg"}`
            }
          >
            {t.label}
          </NavLink>
        ))}
      </nav>
      <Outlet context={ctx} />
    </>
  );
}

/** Pestaña Workspace: árbol de ficheros y visor. El fichero abierto va en `?file=`. */
export function CodeWorkspace() {
  const { project } = useOutletContext<ProjectContext>();
  const commit = project.head_commit;
  const [params, setParams] = useSearchParams();
  const selected = params.get("file");
  const [file, setFile] = useState<FileContent | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!selected) {
      setFile(null);
      return;
    }
    let live = true;
    setError(null);
    api
      .readFile(project.id, selected, commit)
      .then((f) => live && setFile(f))
      .catch((e) => live && setError((e as Error).message));
    return () => {
      live = false;
    };
  }, [project.id, selected, commit]);

  const open = useCallback((path: string) => setParams({ file: path }), [setParams]);

  return (
    <>
      <p className="mb-4 text-sm text-muted">Workspace en el commit {shortCommit(commit)}.</p>
      <div className="grid grid-cols-[18rem_1fr] gap-6">
        <Card title="Ficheros">
          <div className="max-h-[70vh] overflow-auto">
            <Dir projectId={project.id} commit={commit} prefix="" depth={0} selected={selected} onSelect={open} />
          </div>
        </Card>
        <Card title={file?.path ?? "Visor"}>
          <ErrorText error={error} />
          {file ? (
            file.encoding === "base64" ? (
              <p className="text-sm text-muted">Fichero binario ({formatBytes(atob(file.content).length)}).</p>
            ) : (
              <>
                <pre className="max-h-[70vh] overflow-auto rounded-lg border border-line bg-bg p-4 font-mono text-xs leading-relaxed text-fg/90">
                  {file.content}
                </pre>
                {file.truncated && (
                  <p className="mt-2 text-xs text-warn">Se muestra solo el principio: el fichero es demasiado grande.</p>
                )}
              </>
            )
          ) : (
            <p className="text-sm text-muted">Elige un fichero.</p>
          )}
        </Card>
      </div>
    </>
  );
}

/** Pestaña Graph: grafo del módulo elegido. Abrir un fichero lleva a Workspace. */
export function CodeGraphTab() {
  const { project, module } = useOutletContext<ProjectContext>();
  // Sin módulos, el grafo del código importado.
  const graphPrefix = module?.path ?? "legacy";
  const navigate = useNavigate();
  return (
    <Card title={`Grafo de ${graphPrefix}/`}>
      <CodeGraph
        key={graphPrefix}
        projectId={project.id}
        prefix={graphPrefix}
        onOpenFile={(path) =>
          navigate({ pathname: `/p/${project.id}/code`, search: `?${new URLSearchParams({ file: path })}` })
        }
      />
    </Card>
  );
}
