// Vista previa de un frontend: myfactory-validation compila el commit actual
// de main en el sandbox y el NGINX de la fábrica sirve el resultado en un
// subdominio (http://<módulo>.<proyecto>.localhost). Solo los ficheros
// estáticos: sin el backend detrás.
import { useCallback, useEffect, useState } from "react";

import { api, type Preview } from "../api/client";
import { previewUrl } from "../lib/docker";
import { formatDate, shortCommit } from "../lib/format";
import { Button, ErrorText } from "./ui";

const POLL_MS = 2000;

export function PreviewPanel({ moduleId }: { moduleId: string }) {
  const [preview, setPreview] = useState<Preview | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(
    async () => setPreview(await api.getPreview(moduleId)),
    [moduleId],
  );
  useEffect(() => {
    load().catch((e: Error) => setError(e.message));
  }, [load]);

  const building = preview?.status === "building";
  // Mientras compila, se pregunta cada poco.
  useEffect(() => {
    if (!building) return;
    const t = setInterval(() => {
      load().catch((e: Error) => setError(e.message));
    }, POLL_MS);
    return () => clearInterval(t);
  }, [building, load]);

  const start = async () => {
    setError(null);
    try {
      setPreview(await api.startPreview(moduleId));
    } catch (e) {
      setError((e as Error).message);
    }
  };

  const url = preview?.host ? previewUrl(preview.host, window.location) : "";
  const ready = preview?.status === "ready";

  return (
    <div className="mt-3 rounded-lg border border-line/60 px-3 py-2">
      <div className="flex flex-wrap items-center gap-3">
        <span className="text-sm font-medium">Vista previa</span>
        {ready && (
          <a
            href={url}
            target="_blank"
            rel="noreferrer"
            className="font-mono text-sm text-link hover:underline"
          >
            {url}
          </a>
        )}
        {building && (
          <span className="flex items-center gap-2 text-sm text-muted">
            <span className="inline-block h-2 w-2 animate-pulse rounded-full bg-violet" />
            Compilando…
          </span>
        )}
        <span className="ml-auto">
          <Button
            variant="secondary"
            onClick={start}
            disabled={!preview || building}
          >
            {preview && preview.status !== "none"
              ? "Compilar de nuevo"
              : "Compilar vista previa"}
          </Button>
        </span>
      </div>
      <p className="mt-1 text-xs text-muted">
        {ready && preview ? (
          <>
            Commit <span className="font-mono">{shortCommit(preview.commit)}</span>{" "}
            de main, compilado {formatDate(preview.finished_at)}. Solo los
            ficheros del frontend: no hay backend detrás.
          </>
        ) : (
          <>
            Compila el commit actual de main en el sandbox y lo publica en{" "}
            <span className="font-mono">{url || "…"}</span>. Solo los ficheros
            del frontend: no hay backend detrás.
          </>
        )}
      </p>
      <ErrorText error={error} />
      {preview?.status === "failed" && (
        <div className="mt-2 rounded border border-danger/40 bg-danger/10 px-2 py-1 text-xs text-danger">
          <p>{preview.error || "La vista previa falló."}</p>
          {preview.output && (
            <pre className="mt-1 max-h-64 overflow-auto whitespace-pre-wrap font-mono text-[11px] text-fg/80">
              {preview.output}
            </pre>
          )}
        </div>
      )}
    </div>
  );
}
