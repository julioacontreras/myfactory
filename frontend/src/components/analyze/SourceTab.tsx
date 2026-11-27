// Source: de dónde sale el código legacy. Un zip subido o un repositorio git
// guardado; los dos acaban en legacy/<nombre>/ y, al terminar, se analizan.
import { useState, type DragEvent } from "react";
import { useNavigate, useOutletContext } from "react-router";

import { api, type Import } from "../../api/client";
import { formatBytes, shortCommit } from "../../lib/format";
import type { AnalyzeContext } from "../../pages/Analyze";
import { Button, Card, ErrorText, inputClass } from "../ui";
import { GitReposCard, IMPORT_NAME } from "./GitReposCard";

export function SourceTab() {
  const ctx = useOutletContext<AnalyzeContext>();
  const { project, reload, analyze, reloadSource, importing, setImporting, running, imports, tabUrl } = ctx;
  const navigate = useNavigate();
  const [file, setFile] = useState<File | null>(null);
  const [importName, setImportName] = useState("");
  const [imported, setImported] = useState<Import | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);

  const onDrop = (e: DragEvent) => {
    e.preventDefault();
    setDragging(false);
    const f = e.dataTransfer.files[0];
    if (f) setFile(f);
  };

  /** Tras importar: recarga, analiza y se va a la pestaña Analyze. */
  const afterImport = async (done: Import) => {
    await reload();
    await reloadSource();
    if (await analyze(done.path)) navigate(tabUrl("analysis"));
  };

  const upload = async () => {
    if (!file) return;
    setImporting("zip");
    setError(null);
    setImported(null);
    try {
      const done = await api.importZip(project.id, file, importName);
      setImported(done);
      await afterImport(done);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setImporting(null);
    }
  };

  const nameOk = importName === "" || IMPORT_NAME.test(importName);
  const busy = importing !== null;

  return (
    <div className="space-y-6">
      <ErrorText error={ctx.error} />
      {imports.length > 0 && (
        <p className="text-sm text-muted">
          En legacy/:{" "}
          {imports.map((n, i) => (
            <span key={n}>
              {i > 0 && ", "}
              <span className="font-mono text-fg">{n}/</span>
            </span>
          ))}
        </p>
      )}

      <GitReposCard disabled={busy || running} onSynced={afterImport} />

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
        <div className="mt-4 grid items-start gap-3 sm:grid-cols-[16rem_auto_1fr]">
          <div>
            <label className="mb-1 block text-xs text-muted" htmlFor="import-name">
              Nombre de la importación (opcional)
            </label>
            <input
              id="import-name"
              className={`${inputClass} font-mono ${nameOk ? "" : "border-danger"}`}
              placeholder="el del fichero"
              value={importName}
              maxLength={40}
              onChange={(e) => setImportName(e.target.value.toLowerCase())}
            />
            {!nameOk && <p className="mt-1 text-xs text-danger">Minúsculas, números y guiones; empieza por una letra</p>}
          </div>
          <Button className="sm:mt-5" onClick={upload} disabled={!file || busy || running || !nameOk}>
            {importing === "zip" ? "Importando…" : "Importar y analizar"}
          </Button>
          <p className="text-xs text-muted sm:mt-5">
            Se guarda en legacy/&lt;nombre&gt;/. Un proyecto admite varios zips; importar otra vez con el mismo nombre
            sustituye esa carpeta. Nadie escribe en legacy/ después: los módulos trabajan sobre su copia.
          </p>
        </div>
        <ErrorText error={error} />
        {imported && (
          <p className="mt-3 rounded-lg border border-ok/40 bg-ok/10 px-3 py-2 text-sm text-ok">
            Importados {imported.file_count} ficheros en <span className="font-mono">{imported.path}/</span> · commit{" "}
            <span className="font-mono">{shortCommit(imported.commit)}</span>
          </p>
        )}
      </Card>
    </div>
  );
}
