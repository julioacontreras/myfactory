// Code: árbol de ficheros del workspace, visor y grafo del módulo elegido.
import { useCallback, useEffect, useState } from "react";
import { useOutletContext } from "react-router";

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

export function Code() {
  const { project, module } = useOutletContext<ProjectContext>();
  const commit = project.head_commit;
  // Sin módulos, el grafo del código importado.
  const graphPrefix = module?.path ?? "legacy";
  const [selected, setSelected] = useState<string | null>(null);
  const [file, setFile] = useState<FileContent | null>(null);
  const [error, setError] = useState<string | null>(null);

  const open = useCallback(
    async (path: string) => {
      setSelected(path);
      setError(null);
      try {
        setFile(await api.readFile(project.id, path, commit));
      } catch (e) {
        setError((e as Error).message);
      }
    },
    [project.id, commit],
  );

  return (
    <>
      <PageHeader title="Code" description={`Workspace en el commit ${shortCommit(commit)}.`} />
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
      <div className="mt-6">
        <Card title={`Grafo de ${graphPrefix}/`}>
          <CodeGraph key={graphPrefix} projectId={project.id} prefix={graphPrefix} onOpenFile={(path) => {
            open(path);
            window.scrollTo({ top: 0, behavior: "smooth" });
          }} />
        </Card>
      </div>
    </>
  );
}
