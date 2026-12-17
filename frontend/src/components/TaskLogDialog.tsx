// Log de una task del tablero: lo que va haciendo quien la resuelve. Mientras
// está abierto pide las líneas nuevas cada segundo y medio.
import { useEffect, useRef, useState } from "react";

import { api, type BoardLogLine, type BoardTask } from "../api/client";
import { Button, ErrorText } from "./ui";

const POLL_MS = 1500;

const COLUMN: Record<string, string> = {
  todo: "en To do",
  doing: "en curso",
  blocked: "bloqueada",
  done: "resuelta",
};

export function TaskLogDialog({
  task,
  projectId,
  onClose,
}: {
  task: BoardTask;
  projectId: string;
  onClose: () => void;
}) {
  const [lines, setLines] = useState<BoardLogLine[]>([]);
  const [column, setColumn] = useState(task.column);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const box = useRef<HTMLDivElement>(null);
  // Si el usuario sube a leer, no se le arrastra al final con cada línea.
  const follow = useRef(true);

  useEffect(() => {
    let alive = true;
    let after = 0;
    let timer: ReturnType<typeof setTimeout>;
    const load = async () => {
      try {
        const log = await api.getBoardTaskLog(projectId, task.id, after);
        if (!alive) return;
        const last = log.lines[log.lines.length - 1];
        if (last) {
          after = last.seq;
          setLines((prev) => [...prev, ...log.lines]);
        }
        setColumn(log.column);
        setLoaded(true);
        setError(null);
      } catch (e) {
        if (alive) setError(e instanceof Error ? e.message : String(e));
      }
      if (alive) timer = setTimeout(load, POLL_MS);
    };
    load();
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [projectId, task.id]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  useEffect(() => {
    if (follow.current && box.current) box.current.scrollTop = box.current.scrollHeight;
  }, [lines]);

  return (
    <div
      className="fixed inset-0 z-50 grid place-items-center bg-black/60 p-6"
      onClick={onClose}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={`Logs de ${task.issue_key}`}
        className="flex h-[80vh] w-full max-w-4xl flex-col rounded-xl border border-line bg-surface shadow-xl"
        onClick={(e) => e.stopPropagation()}
      >
        <header className="flex items-center justify-between gap-4 border-b border-line px-4 py-3">
          <div className="min-w-0">
            <h2 className="truncate text-sm font-medium">
              <span className="font-mono">{task.issue_key}</span> · {task.summary}
            </h2>
            <p className="mt-0.5 flex items-center gap-2 text-xs text-muted">
              {column === "doing" && (
                <span className="inline-block h-2 w-2 animate-pulse rounded-full bg-ok" />
              )}
              {COLUMN[column] ?? column}
              {column === "doing" && " · en directo"}
            </p>
          </div>
          <Button variant="secondary" className="min-h-7 px-2 text-xs" onClick={onClose}>
            Cerrar
          </Button>
        </header>
        <div
          ref={box}
          onScroll={(e) => {
            const el = e.currentTarget;
            follow.current = el.scrollHeight - el.scrollTop - el.clientHeight < 40;
          }}
          className="flex-1 overflow-y-auto bg-elevated px-4 py-3 font-mono text-xs leading-relaxed"
        >
          {loaded && lines.length === 0 && (
            <p className="text-muted">
              {column === "todo"
                ? "Todavía no ha empezado."
                : "Sin logs: esta task se resolvió antes de que se guardaran."}
            </p>
          )}
          {lines.map((l) => (
            <div key={l.seq} className="flex gap-3 py-0.5">
              <time className="shrink-0 text-muted">
                {l.at ? new Date(l.at).toLocaleTimeString() : ""}
              </time>
              <span
                className={`min-w-0 whitespace-pre-wrap break-words ${
                  l.text.startsWith("✗") ? "text-warn" : l.text.startsWith("$") ? "text-fg" : ""
                }`}
              >
                {l.text}
              </span>
            </div>
          ))}
        </div>
        {error && (
          <div className="border-t border-line px-4 py-2">
            <ErrorText error={error} />
          </div>
        )}
      </div>
    </div>
  );
}
