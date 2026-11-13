// Analyze: importar código existente desde un zip.
import { useState, type DragEvent } from "react";
import { useOutletContext } from "react-router";

import { api, type Import } from "../api/client";
import type { ProjectContext } from "../components/Layout";
import { Button, Card, ErrorText, PageHeader, Pending } from "../components/ui";
import { formatBytes, shortCommit } from "../lib/format";

export function Analyze() {
  const { project, reload } = useOutletContext<ProjectContext>();
  const [file, setFile] = useState<File | null>(null);
  const [result, setResult] = useState<Import | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [dragging, setDragging] = useState(false);

  const onDrop = (e: DragEvent) => {
    e.preventDefault();
    setDragging(false);
    const f = e.dataTransfer.files[0];
    if (f) setFile(f);
  };

  const upload = async () => {
    if (!file) return;
    setBusy(true);
    setError(null);
    setResult(null);
    try {
      setResult(await api.importZip(project.id, file));
      await reload();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <PageHeader title="Analyze" description="Importa el código existente desde un zip para analizarlo." />
      <div className="space-y-6">
        <Card title="Importar zip">
          <label
            onDragOver={(e) => {
              e.preventDefault();
              setDragging(true);
            }}
            onDragLeave={() => setDragging(false)}
            onDrop={onDrop}
            className={`flex cursor-pointer flex-col items-center justify-center rounded-lg border-2 border-dashed px-6 py-10 text-center text-sm ${dragging ? "border-primary bg-primary/10" : "border-line hover:border-muted"}`}
          >
            <input
              type="file"
              accept=".zip,application/zip"
              className="hidden"
              onChange={(e) => setFile(e.target.files?.[0] ?? null)}
            />
            {file ? (
              <span>
                <span className="font-medium">{file.name}</span> · {formatBytes(file.size)}
              </span>
            ) : (
              <span className="text-muted">Arrastra un zip aquí o haz clic para elegirlo</span>
            )}
          </label>
          <div className="mt-4 flex items-center gap-3">
            <Button onClick={upload} disabled={!file || busy}>
              {busy ? "Importando…" : "Importar"}
            </Button>
            <p className="text-xs text-muted">
              Sustituye el contenido del workspace. El commit anterior se conserva y se puede volver a él desde Tracking.
            </p>
          </div>
          <ErrorText error={error} />
          {result && (
            <p className="mt-3 rounded-lg border border-ok/40 bg-ok/10 px-3 py-2 text-sm text-ok">
              Importados {result.file_count} ficheros · commit <span className="font-mono">{shortCommit(result.commit)}</span>
            </p>
          )}
        </Card>
        <Card title="Análisis">
          <Pending phase="Fase 2">
            myfactory-analyzer analizará la arquitectura, las vulnerabilidades y el código duplicado, y generará el
            reporte en PDF y un plan nuevo.
          </Pending>
        </Card>
      </div>
    </>
  );
}
