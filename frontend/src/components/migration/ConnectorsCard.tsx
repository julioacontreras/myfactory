// Conectores: las bases de datos legacy y la del servicio elegido. La URL se
// guarda cifrada en myfactory-memory y no vuelve: aquí solo se ve
// usuario@host:puerto/bd. Un conector legacy se lee al guardarlo.
import { useState } from "react";

import { api, type Analysis, type Connector } from "../../api/client";
import { DB_NAME } from "../../lib/dbschema";
import { formatDate } from "../../lib/format";
import { Button, Card, ErrorText, inputClass } from "../ui";

const URL_OK = /^postgres(ql)?:\/\//;

/** La URL que da ship a la BD de un módulo en su compose (para empezar). */
export function serviceUrlHint(module: string): string {
  return `postgres://postgres:cambia-esta-clave@${module}-db:5432/${module.replace(/-/g, "_")}`;
}

function Status({ c }: { c: Connector }) {
  if (c.last_error)
    return (
      <span className="text-danger" title={c.last_error}>
        error: {c.last_error.slice(0, 80)}
      </span>
    );
  if (c.last_ok_at) return <span className="text-ok">ok · {formatDate(c.last_ok_at)}</span>;
  return <span className="text-muted">sin probar</span>;
}

function Row({
  projectId,
  c,
  onChanged,
  onImported,
}: {
  projectId: string;
  c: Connector;
  onChanged: () => void;
  onImported: (name: string, a: Analysis) => void;
}) {
  const [busy, setBusy] = useState<string | null>(null);
  const [editing, setEditing] = useState(false);
  const [url, setUrl] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const run = async (what: string, f: () => Promise<unknown>) => {
    setBusy(what);
    setError(null);
    setNote(null);
    try {
      await f();
      onChanged();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(null);
    }
  };
  const saved = (r: { analysis?: Analysis | null }) => {
    if (r.analysis) onImported(c.name, r.analysis);
  };
  return (
    <li className="py-2">
      <div className="grid items-center gap-3 text-sm sm:grid-cols-[12rem_1fr_auto]">
        <div>
          <span className="font-mono">{c.name}</span>{" "}
          <span
            className={`rounded px-1.5 py-0.5 text-xs ${
              c.kind === "legacy" ? "bg-warn/15 text-warn" : "bg-primary/15 text-primary"
            }`}
          >
            {c.kind === "legacy" ? "legacy" : `servicio ${c.module}`}
          </span>
        </div>
        <div className="min-w-0 truncate">
          <span className="font-mono text-muted">{c.url_hint.replace("@", ":****@")}</span>{" "}
          · <Status c={c} />
        </div>
        <div className="flex flex-wrap gap-2">
          <Button
            variant="secondary"
            disabled={busy !== null}
            onClick={() => run("test", () => api.testConnector(projectId, c.name))}
          >
            {busy === "test" ? "Probando…" : "Probar"}
          </Button>
          {c.kind === "legacy" && (
            <Button
              variant="secondary"
              disabled={busy !== null}
              onClick={() =>
                run("refresh", () => api.refreshConnector(projectId, c.name).then(saved))
              }
            >
              {busy === "refresh" ? "Leyendo…" : "Releer schema"}
            </Button>
          )}
          {c.kind === "legacy" && (
            <Button
              variant="secondary"
              title="pg_dump de la base de datos: la copia con datos que usan Migrar y la validación"
              disabled={busy !== null}
              onClick={() =>
                run("snapshot", async () => {
                  const d = await api.snapshotConnector(projectId, c.name);
                  setNote(`Copia con datos guardada: ${(d.dump_bytes / 1024 / 1024).toFixed(1)} MiB.`);
                })
              }
            >
              {busy === "snapshot" ? "Copiando…" : "Guardar copia con datos"}
            </Button>
          )}
          <Button variant="secondary" disabled={busy !== null} onClick={() => setEditing((e) => !e)}>
            Cambiar URL
          </Button>
          <Button
            variant="secondary"
            disabled={busy !== null}
            onClick={() =>
              window.confirm(
                `¿Borrar el conector ${c.name}? La base de datos leída y su enlace se quedan.`,
              ) && run("delete", () => api.deleteConnector(projectId, c.name))
            }
          >
            Borrar
          </Button>
        </div>
      </div>
      {editing && (
        <div className="mt-2 flex gap-2">
          <input
            type="password"
            autoComplete="off"
            aria-label={`Nueva URL de ${c.name}`}
            className={`${inputClass} font-mono`}
            placeholder="postgres://usuario:clave@host:5432/bd"
            value={url}
            onChange={(e) => setUrl(e.target.value)}
          />
          <Button
            disabled={!URL_OK.test(url.trim()) || busy !== null}
            onClick={() =>
              run("save", async () => {
                const r = await api.updateConnector(projectId, c.name, {
                  name: c.name,
                  kind: c.kind,
                  module: c.module,
                  url: url.trim(),
                });
                setUrl("");
                setEditing(false);
                saved(r);
              })
            }
          >
            Guardar
          </Button>
        </div>
      )}
      {note && <p className="mt-2 text-sm text-ok">{note}</p>}
      <ErrorText error={error} />
    </li>
  );
}

export function ConnectorsCard({
  projectId,
  module,
  connectors,
  onChanged,
  onImported,
}: {
  projectId: string;
  module: string;
  connectors: Connector[];
  onChanged: () => void;
  onImported: (name: string, a: Analysis) => void;
}) {
  const own = connectors.find((c) => c.kind === "service" && c.module === module);
  const shown = connectors.filter((c) => c.kind === "legacy" || c === own);
  const [kind, setKind] = useState<"legacy" | "service">("legacy");
  const [name, setName] = useState("");
  const [url, setUrl] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const serviceName = `${module}-db`.slice(0, 40);
  const finalName = kind === "service" ? name || serviceName : name;
  const ok =
    DB_NAME.test(finalName) &&
    finalName !== "connect" &&
    URL_OK.test(url.trim()) &&
    !(kind === "service" && own);
  const add = async () => {
    setBusy(true);
    setError(null);
    try {
      const r = await api.createConnector(projectId, {
        name: finalName,
        kind,
        module: kind === "service" ? module : "",
        url: url.trim(),
      });
      setUrl("");
      setName("");
      if (r.connector.last_error) setError(`Guardado, pero no se pudo leer: ${r.connector.last_error}`);
      if (r.analysis) onImported(r.connector.name, r.analysis);
      onChanged();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title="Conectores">
      <p className="mb-3 text-sm text-muted">
        Las bases de datos legacy de las que salen los datos y la del servicio{" "}
        <span className="font-mono">{module}</span>. La URL se guarda cifrada y no
        se vuelve a enseñar. Una legacy se lee al guardarla (solo lectura; mejor
        con un usuario de solo lectura). Desde los contenedores, el equipo local
        es <span className="font-mono">host.docker.internal</span>.
      </p>
      {shown.length === 0 ? (
        <p className="text-sm text-muted">Aún no hay conectores.</p>
      ) : (
        <ul className="divide-y divide-line/60">
          {shown.map((c) => (
            <Row key={c.name} projectId={projectId} c={c} onChanged={onChanged} onImported={onImported} />
          ))}
        </ul>
      )}
      <div className="mt-4 grid items-start gap-3 border-t border-line/60 pt-4 sm:grid-cols-[9rem_12rem_1fr_auto]">
        <select
          aria-label="Tipo de conector"
          className={inputClass}
          value={kind}
          onChange={(e) => setKind(e.target.value as "legacy" | "service")}
        >
          <option value="legacy">legacy</option>
          <option value="service" disabled={!!own}>
            servicio {module}
          </option>
        </select>
        <input
          aria-label="Nombre del conector"
          className={`${inputClass} font-mono`}
          placeholder={kind === "service" ? serviceName : "nombre de la BD"}
          value={name}
          maxLength={40}
          onChange={(e) => setName(e.target.value.toLowerCase())}
        />
        <input
          type="password"
          autoComplete="off"
          aria-label="URL del conector"
          className={`${inputClass} font-mono`}
          placeholder={kind === "service" ? serviceUrlHint(module) : "postgres://usuario:clave@host:5432/bd"}
          value={url}
          onChange={(e) => setUrl(e.target.value)}
        />
        <Button onClick={add} disabled={!ok || busy}>
          {busy ? "Guardando…" : "Añadir"}
        </Button>
      </div>
      <ErrorText error={error} />
    </Card>
  );
}
