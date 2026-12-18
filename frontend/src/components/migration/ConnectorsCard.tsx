// Connectors: the legacy databases and the one of the chosen service. The URL
// is stored encrypted in myfactory-memory and never comes back: only
// user@host:port/db is shown here. A legacy connector is read when saved.
import { useState } from "react";

import { api, type Analysis, type Connector } from "../../api/client";
import { DB_NAME } from "../../lib/dbschema";
import { formatDate } from "../../lib/format";
import { Button, Card, ErrorText, inputClass } from "../ui";

const URL_OK = /^postgres(ql)?:\/\//;

/** The URL ship gives a module's DB in its compose (to start with). The
 * password must match the backend's default (`POSTGRES_DEFAULT_PASSWORD`). */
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
  return <span className="text-muted">not tested</span>;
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
            {c.kind === "legacy" ? "legacy" : `service ${c.module}`}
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
            {busy === "test" ? "Testing…" : "Test"}
          </Button>
          {c.kind === "legacy" && (
            <Button
              variant="secondary"
              disabled={busy !== null}
              onClick={() =>
                run("refresh", () => api.refreshConnector(projectId, c.name).then(saved))
              }
            >
              {busy === "refresh" ? "Reading…" : "Reread schema"}
            </Button>
          )}
          {c.kind === "legacy" && (
            <Button
              variant="secondary"
              title="pg_dump of the database: the data copy used by Migrate and validation"
              disabled={busy !== null}
              onClick={() =>
                run("snapshot", async () => {
                  const d = await api.snapshotConnector(projectId, c.name);
                  setNote(`Data copy saved: ${(d.dump_bytes / 1024 / 1024).toFixed(1)} MiB.`);
                })
              }
            >
              {busy === "snapshot" ? "Copying…" : "Save data copy"}
            </Button>
          )}
          <Button variant="secondary" disabled={busy !== null} onClick={() => setEditing((e) => !e)}>
            Change URL
          </Button>
          <Button
            variant="secondary"
            disabled={busy !== null}
            onClick={() =>
              window.confirm(
                `Delete connector ${c.name}? The database that was read and its link are kept.`,
              ) && run("delete", () => api.deleteConnector(projectId, c.name))
            }
          >
            Delete
          </Button>
        </div>
      </div>
      {editing && (
        <div className="mt-2 flex gap-2">
          <input
            type="password"
            autoComplete="off"
            aria-label={`New URL for ${c.name}`}
            className={`${inputClass} font-mono`}
            placeholder="postgres://user:password@host:5432/db"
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
            Save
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
      if (r.connector.last_error) setError(`Saved, but it could not be read: ${r.connector.last_error}`);
      if (r.analysis) onImported(r.connector.name, r.analysis);
      onChanged();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title="Connectors">
      <p className="mb-3 text-sm text-muted">
        The legacy databases the data comes from, and the database of the service{" "}
        <span className="font-mono">{module}</span>. The URL is stored encrypted and
        never shown again. A legacy database is read when saved (read only; ideally
        with a read-only user). From the containers, the local machine
        is <span className="font-mono">host.docker.internal</span>.
      </p>
      {shown.length === 0 ? (
        <p className="text-sm text-muted">No connectors yet.</p>
      ) : (
        <ul className="divide-y divide-line/60">
          {shown.map((c) => (
            <Row key={c.name} projectId={projectId} c={c} onChanged={onChanged} onImported={onImported} />
          ))}
        </ul>
      )}
      <div className="mt-4 grid items-start gap-3 border-t border-line/60 pt-4 sm:grid-cols-[9rem_12rem_1fr_auto]">
        <select
          aria-label="Connector type"
          className={inputClass}
          value={kind}
          onChange={(e) => setKind(e.target.value as "legacy" | "service")}
        >
          <option value="legacy">legacy</option>
          <option value="service" disabled={!!own}>
            service {module}
          </option>
        </select>
        <input
          aria-label="Connector name"
          className={`${inputClass} font-mono`}
          placeholder={kind === "service" ? serviceName : "DB name"}
          value={name}
          maxLength={40}
          onChange={(e) => setName(e.target.value.toLowerCase())}
        />
        <input
          type="password"
          autoComplete="off"
          aria-label="Connector URL"
          className={`${inputClass} font-mono`}
          placeholder={kind === "service" ? serviceUrlHint(module) : "postgres://user:password@host:5432/db"}
          value={url}
          onChange={(e) => setUrl(e.target.value)}
        />
        <Button onClick={add} disabled={!ok || busy}>
          {busy ? "Saving…" : "Add"}
        </Button>
      </div>
      <ErrorText error={error} />
    </Card>
  );
}
