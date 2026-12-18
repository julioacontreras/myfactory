// Frontend preview: myfactory-validation builds the current main commit in
// the sandbox and the factory's NGINX serves the result on a subdomain
// (http://<module>.<project>.localhost). Static files only: no backend
// behind it.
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
  // While building, poll frequently.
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
        <span className="text-sm font-medium">Preview</span>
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
            Building…
          </span>
        )}
        <span className="ml-auto">
          <Button
            variant="secondary"
            onClick={start}
            disabled={!preview || building}
          >
            {preview && preview.status !== "none"
              ? "Rebuild"
              : "Build preview"}
          </Button>
        </span>
      </div>
      <p className="mt-1 text-xs text-muted">
        {ready && preview ? (
          <>
            Commit <span className="font-mono">{shortCommit(preview.commit)}</span>{" "}
            of main, built {formatDate(preview.finished_at)}. Frontend files
            only: there is no backend behind it.
          </>
        ) : (
          <>
            Builds the current main commit in the sandbox and publishes it at{" "}
            <span className="font-mono">{url || "…"}</span>. Frontend files
            only: there is no backend behind it.
          </>
        )}
      </p>
      <ErrorText error={error} />
      {preview?.status === "failed" && (
        <div className="mt-2 rounded border border-danger/40 bg-danger/10 px-2 py-1 text-xs text-danger">
          <p>{preview.error || "The preview failed."}</p>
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
