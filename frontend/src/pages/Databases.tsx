// Base de datos: subir el DDL de una base de datos grande del legacy
// (databases/<nombre>/schema.sql), ver sus tablas y repartirlas por módulo.
// El reparto propuesto sale del código que usa cada tabla y de las FKs (sin
// IA); la persona lo revisa, lo guarda y lo aprueba, y entonces se escribe el
// DDL de cada servicio (databases/<nombre>/split/<módulo>.sql). También
// compara dos bases de datos del proyecto y da el SQL de una a otra.
import { useCallback, useEffect, useMemo, useState } from "react";
import { useOutletContext, useSearchParams } from "react-router";

import {
  api,
  type Analysis,
  type Database,
  type DatabaseComparison,
  type LegacyDatabase,
} from "../api/client";
import type { ProjectContext } from "../components/Layout";
import {
  Button,
  Card,
  ErrorText,
  inputClass,
  PageHeader,
} from "../components/ui";
import { useSteps } from "../hooks/useSteps";
import { formatBytes, formatDate, shortCommit } from "../lib/format";
import {
  byOwner,
  crossFks,
  DB_NAME,
  diffIsEmpty,
  issuesByTable,
  tableChanges,
  initialSplit,
  pending,
  setOwner,
  STATUS_LABEL,
  tableId,
  type DbReport,
  initialLink,
  linkByLabel,
  linkPath,
  linksByModule,
  setColumnAttribute,
  setTableTerm,
  takenTerms,
  type Link,
  type LinkReport,
  type Schema,
  type Table,
  type TableLink,
  type Target,
  type SchemaDiff,
  type Split,
  type SplitCheck,
  type SplitIssue,
  acceptSuggestion,
  hasPendingSuggestion,
} from "../lib/dbschema";
import { ANALYSIS_STATUS } from "../lib/report";

const ACTIVE = new Set(["queued", "running"]);

type Tab = "import" | "migrate";
const TABS: { id: Tab; label: string }[] = [
  { id: "import", label: "Import" },
  { id: "migrate", label: "Migrate" },
];

function Stat({ label, value }: { label: string; value: number | string }) {
  return (
    <div className="rounded-lg border border-line px-3 py-2">
      <div className="text-lg font-semibold">{value}</div>
      <div className="text-xs text-muted">{label}</div>
    </div>
  );
}

function Upload({
  projectId,
  onDone,
}: {
  projectId: string;
  onDone: (name: string, a: Analysis) => void;
}) {
  const [file, setFile] = useState<File | null>(null);
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const ok = DB_NAME.test(name);
  const upload = async () => {
    if (!file || !ok) return;
    setBusy(true);
    setError(null);
    try {
      const r = await api.importDatabase(projectId, name, file);
      onDone(r.database.name, r.analysis);
      setFile(null);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title="Subir el DDL">
      <p className="mb-3 text-sm text-muted">
        Solo la estructura, de PostgreSQL:{" "}
        <span className="font-mono">
          pg_dump --schema-only --no-owner --no-privileges &lt;bd&gt; &gt;
          schema.sql
        </span>
        , o una copia <span className="font-mono">.dump</span> de{" "}
        <span className="font-mono">pg_dump -Fc</span> (o{" "}
        <span className="font-mono">-Ft</span>). La estructura se guarda en
        databases/&lt;nombre&gt;/schema.sql y se analiza. Si la copia trae
        datos, se guarda también entera, fuera de git, y la validación prueba
        cada servicio con ellos (migración incluida).
      </p>
      <div className="grid items-start gap-3 sm:grid-cols-[1fr_14rem_auto]">
        <input
          type="file"
          accept=".sql,.dump,.backup,.tar,text/plain"
          className={inputClass}
          onChange={(e) => {
            const f = e.target.files?.[0] ?? null;
            setFile(f);
            if (f && !name)
              setName(
                f.name
                  .replace(/\.(sql|dump|backup|tar)$/i, "")
                  .toLowerCase()
                  .replace(/[^a-z0-9-]+/g, "-"),
              );
          }}
        />
        <div>
          <input
            aria-label="Nombre de la base de datos"
            className={`${inputClass} font-mono ${name && !ok ? "border-danger" : ""}`}
            placeholder="nombre"
            value={name}
            maxLength={40}
            onChange={(e) => setName(e.target.value.toLowerCase())}
          />
          {name && !ok && (
            <p className="mt-1 text-xs text-danger">
              Minúsculas, números y guiones
            </p>
          )}
        </div>
        <Button onClick={upload} disabled={!file || !ok || busy}>
          {busy ? "Subiendo…" : "Subir y analizar"}
        </Button>
      </div>
      {file && (
        <p className="mt-2 text-xs text-muted">
          {file.name} · {formatBytes(file.size)}
        </p>
      )}
      <ErrorText error={error} />
    </Card>
  );
}

/**
 * Conectar a la base de datos legacy en vivo: lee su schema (solo lectura) y,
 * al terminar, la IA lo enlaza con las bases de datos de los servicios. Con
 * un nombre que ya existe, refresca su schema. La URL no se guarda.
 */
function ConnectCard({
  projectId,
  known,
  onDone,
}: {
  projectId: string;
  known: string[];
  onDone: (name: string, a: Analysis) => void;
}) {
  const [name, setName] = useState("");
  const [url, setUrl] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const ok =
    DB_NAME.test(name) &&
    name !== "connect" &&
    /^postgres(ql)?:\/\//.test(url.trim());
  const connect = async () => {
    setBusy(true);
    setError(null);
    try {
      const r = await api.connectDatabase(projectId, name, url.trim());
      setUrl("");
      onDone(r.database.name, r.analysis);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title="Conectar a la base de datos legacy">
      <p className="mb-3 text-sm text-muted">
        Lee el schema de la base de datos PostgreSQL legacy en marcha, en una
        transacción de solo lectura (mejor con un usuario de solo lectura), y la
        IA lo enlaza con las bases de datos y tablas de cada servicio. La URL no
        se guarda. Desde los contenedores, el equipo local es{" "}
        <span className="font-mono">host.docker.internal</span>.
      </p>
      <div className="grid items-start gap-3 sm:grid-cols-[1fr_14rem_auto]">
        <input
          type="password"
          autoComplete="off"
          aria-label="URL de la base de datos"
          className={`${inputClass} font-mono`}
          placeholder="postgres://usuario:clave@host:5432/bd"
          value={url}
          onChange={(e) => setUrl(e.target.value)}
        />
        <input
          aria-label="Nombre de la base de datos"
          className={`${inputClass} font-mono`}
          placeholder="nombre"
          value={name}
          maxLength={40}
          onChange={(e) => setName(e.target.value.toLowerCase())}
        />
        <Button onClick={connect} disabled={!ok || busy}>
          {busy
            ? "Leyendo…"
            : known.includes(name)
              ? "Volver a conectar"
              : "Conectar"}
        </Button>
      </div>
      <ErrorText error={error} />
    </Card>
  );
}

const KIND_LABEL: Record<string, string> = {
  prisma: "schema.prisma",
  migrations: "migraciones SQL",
  sql: "fichero SQL",
};

/** Lo que se puede leer del código importado (schema.prisma, migraciones, .sql). */
function LegacyCard({
  projectId,
  known,
  onDone,
}: {
  projectId: string;
  known: string[];
  onDone: (name: string, a: Analysis) => void;
}) {
  const [found, setFound] = useState<LegacyDatabase[] | null>(null);
  const [names, setNames] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    api
      .detectLegacyDatabases(projectId)
      .then((r) => setFound(r.databases))
      .catch((e: Error) => setError(e.message));
  }, [projectId]);
  if (error) return <ErrorText error={error} />;
  if (!found || found.length === 0) return null;
  const key = (d: LegacyDatabase) => `${d.kind}:${d.path}`;
  const use = async (d: LegacyDatabase) => {
    const name = names[key(d)] ?? d.suggested_name;
    setBusy(key(d));
    setError(null);
    try {
      const r = await api.importLegacyDatabase(projectId, {
        name,
        kind: d.kind,
        path: d.path,
      });
      onDone(r.database.name, r.analysis);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(null);
    }
  };
  return (
    <Card title="Detectado en el legacy">
      <p className="mb-3 text-sm text-muted">
        Esquemas de base de datos en el código importado. Si hay schema.prisma y
        migraciones, las migraciones dicen lo que hay de verdad en la base de
        datos.
      </p>
      <ul className="divide-y divide-line/50 text-sm">
        {found.map((d) => {
          const name = names[key(d)] ?? d.suggested_name;
          const ok = DB_NAME.test(name);
          return (
            <li key={key(d)} className="flex flex-wrap items-center gap-3 py-2">
              <div className="min-w-0 flex-1">
                <span className="font-mono">{d.path}</span>
                <div className="text-xs text-muted">
                  {KIND_LABEL[d.kind] ?? d.kind} · {d.tables} tablas
                  {d.files > 1 ? ` · ${d.files} ficheros` : ""}
                </div>
                {d.warnings.slice(0, 3).map((w) => (
                  <div key={w} className="text-xs text-warn">
                    {w}
                  </div>
                ))}
              </div>
              <input
                aria-label={`Nombre para ${d.path}`}
                className={`${inputClass} w-44 font-mono ${ok ? "" : "border-danger"}`}
                value={name}
                onChange={(e) =>
                  setNames({ ...names, [key(d)]: e.target.value.toLowerCase() })
                }
              />
              <Button
                variant="secondary"
                disabled={!ok || busy !== null}
                onClick={() => use(d)}
              >
                {busy === key(d)
                  ? "Leyendo…"
                  : known.includes(name)
                    ? "Sustituir"
                    : "Usar"}
              </Button>
            </li>
          );
        })}
      </ul>
    </Card>
  );
}

function TablesCard({ report }: { report: DbReport }) {
  const [q, setQ] = useState("");
  const [open, setOpen] = useState<Set<string>>(new Set());
  const needle = q.trim().toLowerCase();
  // Una tabla sale si su nombre o el de alguna columna tiene el texto.
  const tables = report.schema.tables.filter(
    (t) =>
      !needle ||
      tableId(t).toLowerCase().includes(needle) ||
      t.columns.some((c) => c.name.toLowerCase().includes(needle)),
  );
  const allOpen =
    tables.length > 0 && tables.every((t) => open.has(tableId(t)));
  const toggle = (id: string) =>
    setOpen((o) => {
      const n = new Set(o);
      if (n.has(id)) n.delete(id);
      else n.add(id);
      return n;
    });
  return (
    <Card
      title={`Tablas (${report.schema.tables.length})`}
      actions={
        <Button
          variant="secondary"
          onClick={() =>
            setOpen(allOpen ? new Set() : new Set(tables.map(tableId)))
          }
        >
          {allOpen ? "Cerrar todas" : "Abrir todas"}
        </Button>
      }
    >
      <input
        className={`${inputClass} mb-3`}
        placeholder="Buscar tabla o columna"
        value={q}
        onChange={(e) => setQ(e.target.value)}
      />
      {tables.length === 0 && (
        <p className="text-sm text-muted">Ninguna tabla ni columna coincide.</p>
      )}
      <ul className="divide-y divide-line/50 text-sm">
        {tables.map((t) => {
          const id = tableId(t);
          const fkCols = new Set(t.foreign_keys?.flatMap((f) => f.columns));
          return (
            <li key={id} className="py-1.5">
              <button
                className="flex w-full justify-between text-left"
                onClick={() => toggle(id)}
              >
                <span className="font-mono">
                  {open.has(id) ? "▾" : "▸"} {id}
                </span>
                <span className="text-xs text-muted">
                  {t.columns.length} columnas
                  {t.foreign_keys?.length
                    ? ` · ${t.foreign_keys.length} FK`
                    : ""}
                  {t.indexes?.length ? ` · ${t.indexes.length} índices` : ""}
                </span>
              </button>
              {open.has(id) && (
                <div className="mt-2 space-y-2 pl-4 text-xs">
                  {t.comment && <p className="text-muted">{t.comment}</p>}
                  <table className="w-full">
                    <thead className="text-left text-muted">
                      <tr>
                        <th className="pb-1 pr-2 font-medium">Columna</th>
                        <th className="pb-1 pr-2 font-medium">Tipo</th>
                        <th className="pb-1 pr-2 font-medium">Nulos</th>
                        <th className="pb-1 font-medium">Por defecto</th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-line/40">
                      {t.columns.map((c) => (
                        <tr
                          key={c.name}
                          className={
                            needle && c.name.toLowerCase().includes(needle)
                              ? "bg-warn/10"
                              : ""
                          }
                        >
                          <td className="py-0.5 pr-2 font-mono">
                            {t.primary_key?.includes(c.name) ? "🔑 " : ""}
                            {fkCols.has(c.name) ? "🔗 " : ""}
                            {c.name}
                            {c.comment && (
                              <span className="ml-2 font-sans text-muted">
                                {c.comment}
                              </span>
                            )}
                          </td>
                          <td className="pr-2 font-mono text-muted">
                            {c.type}
                          </td>
                          <td className="pr-2 text-muted">
                            {c.nullable ? "sí" : "NOT NULL"}
                          </td>
                          <td className="font-mono text-muted">
                            {c.default ?? ""}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                  <ul className="space-y-0.5 font-mono text-muted">
                    {t.foreign_keys?.map((f, i) => (
                      <li key={`fk${i}`}>
                        🔗 FK ({f.columns.join(", ")}) → {f.ref_table}
                        {f.ref_columns?.length
                          ? ` (${f.ref_columns.join(", ")})`
                          : ""}
                        {f.on_delete ? ` ON DELETE ${f.on_delete}` : ""}
                      </li>
                    ))}
                    {t.uniques?.map((u, i) => (
                      <li key={`uq${i}`}>UNIQUE ({u.join(", ")})</li>
                    ))}
                    {t.indexes?.map((x, i) => (
                      <li key={`ix${i}`}>
                        {x.unique ? "UNIQUE " : ""}INDEX {x.name ?? ""} (
                        {x.columns.join(", ")})
                      </li>
                    ))}
                    {t.checks?.map((c, i) => (
                      <li key={`ck${i}`}>CHECK ({c})</li>
                    ))}
                  </ul>
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </Card>
  );
}

const SEVERITY = {
  error: {
    label: "Errores",
    style: "text-danger",
    badge: "bg-danger/15 text-danger",
  },
  warning: {
    label: "Avisos",
    style: "text-warn",
    badge: "bg-warn/15 text-warn",
  },
  info: {
    label: "Información",
    style: "text-muted",
    badge: "bg-elevated text-muted",
  },
} as const;

/** Resultado de verificar el reparto con la IR de cada servicio. */
function VerifyPanel({ check, stale }: { check: SplitCheck; stale: boolean }) {
  const [show, setShow] = useState<SplitIssue["severity"] | "all">("all");
  const issues = check.issues.filter(
    (i) => show === "all" || i.severity === show,
  );
  const count = (s: SplitIssue["severity"]) =>
    check.issues.filter((i) => i.severity === s).length;
  return (
    <div className="mb-4 rounded-lg border border-line px-3 py-3 text-sm">
      <div className="mb-2 flex flex-wrap items-center gap-3">
        <span className="font-semibold">Verificación con la IR</span>
        {check.errors === 0 && check.warnings === 0 ? (
          <span className="text-ok">Sin errores ni avisos</span>
        ) : (
          <span>
            <span className="text-danger">{check.errors} errores</span> ·{" "}
            <span className="text-warn">{check.warnings} avisos</span>
          </span>
        )}
        {stale && (
          <span className="text-xs text-warn">
            El reparto ha cambiado desde la verificación: vuelve a verificar.
          </span>
        )}
      </div>
      {check.modules.length === 0 ? (
        <p className="text-muted">
          Ningún servicio tiene tablas de esta base de datos, ni en el reparto
          ni en su vocabulario.
        </p>
      ) : (
        <table className="mb-3 w-full text-left text-xs">
          <thead className="text-muted">
            <tr>
              <th className="py-1">Servicio</th>
              <th>Suyas en el reparto</th>
              <th>Su IR lee</th>
              <th>Su IR escribe</th>
              <th>Términos con tabla</th>
              <th>Estado</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-line/50">
            {check.modules.map((m) => (
              <tr key={m.module} className="align-top">
                <td className="py-1 pr-2 font-mono">{m.module}</td>
                <td className="pr-2">{m.owned.length}</td>
                <td
                  className="pr-2 font-mono text-muted"
                  title={m.reads.join("\n")}
                >
                  {m.reads.length}
                </td>
                <td
                  className="pr-2 font-mono text-muted"
                  title={m.writes.join("\n")}
                >
                  {m.writes.length}
                </td>
                <td className="pr-2">{m.terms}</td>
                <td>
                  {!m.has_ir && (
                    <span
                      className={`mr-1 rounded px-1 ${SEVERITY.info.badge}`}
                    >
                      sin IR
                    </span>
                  )}
                  {m.errors > 0 && (
                    <span
                      className={`mr-1 rounded px-1 ${SEVERITY.error.badge}`}
                    >
                      {m.errors} errores
                    </span>
                  )}
                  {m.warnings > 0 && (
                    <span
                      className={`mr-1 rounded px-1 ${SEVERITY.warning.badge}`}
                    >
                      {m.warnings} avisos
                    </span>
                  )}
                  {m.has_ir && m.errors === 0 && m.warnings === 0 && (
                    <span className="text-ok">bien</span>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {check.issues.length > 0 && (
        <>
          <div className="mb-1 flex gap-3 text-xs">
            {(["all", "error", "warning", "info"] as const).map((s) => (
              <button
                key={s}
                className={show === s ? "text-link" : "text-muted"}
                onClick={() => setShow(s)}
              >
                {s === "all"
                  ? `Todas (${check.issues.length})`
                  : `${SEVERITY[s].label} (${count(s)})`}
              </button>
            ))}
          </div>
          <ul className="max-h-80 space-y-1 overflow-auto text-xs">
            {issues.map((i, n) => (
              <li key={n} className={SEVERITY[i.severity].style}>
                <span className="font-mono">{i.module}</span>
                {i.table && (
                  <span className="font-mono text-muted">
                    {" "}
                    · {i.table}
                    {i.column ? `.${i.column}` : ""}
                  </span>
                )}
                : {i.message}
              </li>
            ))}
          </ul>
        </>
      )}
    </div>
  );
}

function SplitCard({
  projectId,
  report,
  db,
  modules,
  onSaved,
}: {
  projectId: string;
  report: DbReport;
  db: Database;
  modules: string[];
  onSaved: (d: Database) => void;
}) {
  const saved = (db.split as Split | null | undefined) ?? null;
  const [split, setSplit] = useState<Split>(() => initialSplit(report, saved));
  const [filter, setFilter] = useState<"all" | "todo">("todo");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [check, setCheck] = useState<{
    result: SplitCheck;
    tables: string;
  } | null>(null);
  useEffect(() => setSplit(initialSplit(report, saved)), [report, saved]);
  useEffect(() => setCheck(null), [db.name]);

  const cross = useMemo(
    () => crossFks(report.schema, split),
    [report.schema, split],
  );
  const todo = pending(split);
  const aiPending = split.tables.filter(hasPendingSuggestion).length;
  const owners = byOwner(split);
  // Sin ningún dueño no hay nada que aprobar.
  const affectedNone = todo.unowned === split.tables.length;
  const dirty =
    JSON.stringify(split.tables) !==
    JSON.stringify(initialSplit(report, saved).tables);
  // Módulos del proyecto y los propuestos que aún no existen.
  const choices = useMemo(() => {
    const set = new Set(modules);
    for (const t of split.tables) if (t.owner) set.add(t.owner);
    return [...set].sort();
  }, [modules, split.tables]);
  const missing = choices.filter((m) => !modules.includes(m));
  const rows = split.tables.filter(
    (t) =>
      filter === "all" ||
      !t.owner ||
      t.status === "shared" ||
      hasPendingSuggestion(t),
  );

  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      onSaved(
        await api.saveDatabaseSplit(projectId, db.name, {
          ...split,
          cross_fks: cross,
        }),
      );
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  const verify = async () => {
    setBusy(true);
    setError(null);
    try {
      const r = await api.verifyDatabaseSplit(projectId, db.name, {
        ...split,
        cross_fks: cross,
      });
      setCheck({
        result: r as unknown as SplitCheck,
        tables: JSON.stringify(split.tables),
      });
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  const tableIssues = useMemo(
    () => (check ? issuesByTable(check.result) : {}),
    [check],
  );
  const [requeued, setRequeued] = useState<string[] | null>(null);
  useEffect(() => setRequeued(null), [db.name]);
  const approve = async () => {
    const affected = Object.keys(owners).filter((m) => m);
    const left =
      todo.unowned > 0
        ? ` ${todo.unowned} tablas sin dueño se quedan fuera del DDL y de la migración hasta que les asignes uno y vuelvas a aprobar.`
        : "";
    if (
      affected.length > 0 &&
      !confirm(
        `Al aprobar se volverán a extraer las reglas de ${affected.join(", ")} (los que tengan legacy o plan), para que la IA anote de qué tabla y columna sale cada término. Sus reglas se sustituyen y pierden su aprobación.${left} ¿Aprobar el reparto?`,
      )
    )
      return;
    setBusy(true);
    setError(null);
    try {
      const d = await api.approveDatabaseSplit(projectId, db.name);
      setRequeued(d.rules_requeued);
      onSaved(d);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Card
      title="Reparto por servicio"
      actions={
        <div className="flex items-center gap-2">
          {db.split_commit ? (
            <span className="rounded bg-ok/15 px-1.5 py-0.5 text-xs font-medium text-ok">
              Aprobado por {db.approved_by} · {shortCommit(db.split_commit)}
            </span>
          ) : saved ? (
            <span className="rounded bg-warn/15 px-1.5 py-0.5 text-xs font-medium text-warn">
              Guardado sin aprobar
            </span>
          ) : (
            <span className="rounded bg-elevated px-1.5 py-0.5 text-xs text-muted">
              Propuesta
            </span>
          )}
          <Button variant="secondary" onClick={verify} disabled={busy}>
            Verificar con la IR
          </Button>
          <Button
            variant="secondary"
            onClick={save}
            disabled={busy || missing.length > 0}
          >
            Guardar
          </Button>
          <Button
            onClick={approve}
            disabled={busy || dirty || !saved || affectedNone}
            title={
              db.split_commit
                ? "Vuelve a escribir el DDL y a extraer las reglas de los dueños con el reparto"
                : undefined
            }
          >
            {db.split_commit ? "Aprobar otra vez" : "Aprobar"}
          </Button>
        </div>
      }
    >
      <p className="mb-3 text-sm text-muted">
        Cada tabla va al módulo que la escribe en el código; si nadie la usa,
        con sus vecinas por FK. Las que escriben varios módulos son un
        conflicto: elige un dueño, y los demás la pedirán por su contrato. En
        las dudosas, la IA propone un dueño con su motivo («Aceptar»). Al
        aprobar se escribe el DDL de cada servicio y se vuelven a extraer sus
        reglas; las tablas sin dueño se quedan fuera hasta que se lo asignes.
        Puedes aprobar otra vez cuando quieras para corregir lo que quede.
        «Verificar con la IR» contrasta el reparto con lo que lee y escribe
        cada servicio según sus reglas.
      </p>
      {requeued && (
        <p className="mb-3 rounded bg-elevated px-3 py-2 text-sm text-muted">
          {requeued.length > 0
            ? `Extrayendo otra vez las reglas de ${requeued.join(", ")}. Cuando terminen, revisa y aprueba sus reglas y prepara la migración de datos.`
            : "Ningún módulo tenía de dónde volver a extraer sus reglas."}
        </p>
      )}
      {check && (
        <VerifyPanel
          check={check.result}
          stale={check.tables !== JSON.stringify(split.tables)}
        />
      )}
      <div className="mb-3 grid grid-cols-2 gap-2 sm:grid-cols-5">
        {Object.entries(owners)
          .filter(([m]) => m)
          .map(([m, n]) => (
            <Stat key={m} label={m} value={`${n} tablas`} />
          ))}
        <Stat label="sin dueño" value={todo.unowned} />
        <Stat label="compartidas" value={todo.shared} />
        <Stat label="FKs que cruzan" value={cross.length} />
      </div>
      {missing.length > 0 && (
        <p className="mb-3 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-sm text-warn">
          Módulos propuestos que aún no existen: {missing.join(", ")}. Créalos
          en Analyze o reasigna sus tablas antes de guardar.
        </p>
      )}
      <ErrorText error={error} />
      <div className="mb-2 flex gap-3 text-xs">
        <button
          className={filter === "todo" ? "text-link" : "text-muted"}
          onClick={() => setFilter("todo")}
        >
          Por decidir ({todo.unowned + todo.shared})
        </button>
        <button
          className={filter === "all" ? "text-link" : "text-muted"}
          onClick={() => setFilter("all")}
        >
          Todas ({split.tables.length})
        </button>
        {aiPending > 0 && (
          <button
            className="ml-auto text-link"
            onClick={() => setSplit(acceptSuggestion(split))}
          >
            Aceptar todas las de la IA ({aiPending})
          </button>
        )}
      </div>
      <table className="w-full text-left text-xs">
        <thead className="text-muted">
          <tr>
            <th className="py-1">Tabla</th>
            <th>Uso en el código</th>
            <th>Por qué</th>
            <th>Dueño</th>
          </tr>
        </thead>
        <tbody className="divide-y divide-line/50">
          {rows.map((t) => {
            const st = STATUS_LABEL[t.status];
            const ti = tableIssues[t.table];
            return (
              <tr key={t.table} className="align-top">
                <td className="py-1 pr-2 font-mono">
                  {t.table}
                  {ti && (
                    <span
                      className={`ml-1 rounded px-1 font-sans ${
                        ti.errors > 0
                          ? SEVERITY.error.badge
                          : SEVERITY.warning.badge
                      }`}
                      title="Incidencias de la verificación con la IR"
                    >
                      {ti.errors + ti.warnings}
                    </span>
                  )}
                </td>
                <td className="pr-2 text-muted">
                  {Object.entries(t.usage ?? {}).map(([m, c]) => (
                    <div key={m}>
                      {m}: {c.writes} escrituras, {c.reads} lecturas
                    </div>
                  ))}
                </td>
                <td className="max-w-sm pr-2">
                  <span className={`mr-1 rounded px-1 py-0.5 ${st.style}`}>
                    {st.label}
                  </span>
                  <span className="text-muted">{t.reason}</span>
                  {t.suggestion && hasPendingSuggestion(t) && (
                    <div className="mt-1 flex items-start gap-2">
                      <span className="rounded bg-violet/20 px-1 py-0.5 text-[#c4a1ff]">
                        IA → {t.suggestion.owner}
                      </span>
                      <span className="text-muted">{t.suggestion.reason}</span>
                      <button
                        type="button"
                        className="text-link"
                        onClick={() =>
                          setSplit(acceptSuggestion(split, t.table))
                        }
                      >
                        Aceptar
                      </button>
                    </div>
                  )}
                </td>
                <td>
                  <select
                    aria-label={`Dueño de ${t.table}`}
                    className={inputClass}
                    value={t.owner ?? ""}
                    onChange={(e) =>
                      setSplit(setOwner(split, t.table, e.target.value || null))
                    }
                  >
                    <option value="">— sin dueño —</option>
                    {choices.map((m) => (
                      <option key={m} value={m}>
                        {m}
                      </option>
                    ))}
                  </select>
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
      {cross.length > 0 && (
        <details className="mt-4 text-xs">
          <summary className="cursor-pointer text-sm font-semibold">
            FKs que cruzan servicios ({cross.length})
          </summary>
          <p className="my-1 text-muted">
            En bases de datos separadas no puede haber FK: cada servicio guarda
            el id y pide el resto por el contrato del otro.
          </p>
          <ul className="space-y-0.5 font-mono">
            {cross.map((c, i) => (
              <li key={i}>
                {c.table} ({c.columns.join(", ")}) → {c.ref_table} ·{" "}
                {c.from_module} → {c.to_module}
              </li>
            ))}
          </ul>
        </details>
      )}
      {db.ddl_files.length > 0 && (
        <p className="mt-3 text-xs text-muted">
          DDL por servicio:{" "}
          <span className="font-mono">{db.ddl_files.join(", ")}</span>
        </p>
      )}
      {report.proposal.unmatched && report.proposal.unmatched.length > 0 && (
        <details className="mt-3 text-xs">
          <summary className="cursor-pointer text-muted">
            El código nombra {report.proposal.unmatched.length} entidades que no
            están en el schema
          </summary>
          <ul className="mt-1 font-mono text-muted">
            {report.proposal.unmatched.map((u) => (
              <li key={u}>{u}</li>
            ))}
          </ul>
        </details>
      )}
    </Card>
  );
}

const SIGN_STYLE = {
  "+": "text-ok",
  "-": "text-danger",
  "~": "text-warn",
} as const;

function DiffList({
  title,
  items,
  sign,
}: {
  title: string;
  items: string[];
  sign: "+" | "-" | "~";
}) {
  if (items.length === 0) return null;
  return (
    <div>
      <h4 className="mb-1 text-xs font-medium text-muted">
        {title} ({items.length})
      </h4>
      <ul className="font-mono text-xs">
        {items.map((i) => (
          <li key={i} className={SIGN_STYLE[sign]}>
            {sign} {i}
          </li>
        ))}
      </ul>
    </div>
  );
}

/** Compara la base de datos elegida con otra del proyecto: qué cambia y el
 * SQL para pasar de una a otra (no se aplica en ningún sitio). */
function CompareCard({
  projectId,
  from,
  others,
}: {
  projectId: string;
  from: string;
  others: string[];
}) {
  const [to, setTo] = useState("");
  const [result, setResult] = useState<DatabaseComparison | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    setResult(null);
    setError(null);
    setTo((t) => (others.includes(t) ? t : (others[0] ?? "")));
  }, [from, others]);
  const compare = async () => {
    if (!to) return;
    setBusy(true);
    setError(null);
    try {
      setResult(await api.compareDatabases(projectId, from, to));
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  const diff = result?.diff as SchemaDiff | undefined;
  const download = () => {
    if (!result) return;
    const url = URL.createObjectURL(
      new Blob([result.migration_sql], { type: "application/sql" }),
    );
    const a = document.createElement("a");
    a.href = url;
    a.download = `${result.from}-a-${result.to}.sql`;
    a.click();
    URL.revokeObjectURL(url);
  };
  return (
    <Card title="Comparar con otra base de datos">
      <p className="mb-3 text-sm text-muted">
        Qué cambia de <span className="font-mono">{from}</span> a la otra
        (tablas, columnas, claves, índices y enums) y el SQL para pasar de una a
        otra. Lo que borra datos va comentado. No se aplica en ninguna base de
        datos.
      </p>
      <div className="flex flex-wrap items-center gap-3 text-sm">
        <span className="font-mono">{from}</span>
        <span className="text-muted">→</span>
        <select
          aria-label="Comparar con"
          className={`${inputClass} w-56`}
          value={to}
          onChange={(e) => {
            setTo(e.target.value);
            setResult(null);
          }}
        >
          {others.map((n) => (
            <option key={n} value={n}>
              {n}
            </option>
          ))}
        </select>
        <Button onClick={compare} disabled={!to || busy}>
          {busy ? "Comparando…" : "Comparar"}
        </Button>
      </div>
      <ErrorText error={error} />
      {result && diff && (
        <div className="mt-4 space-y-4">
          {diffIsEmpty(diff) ? (
            <p className="text-sm text-ok">Los dos schemas son iguales.</p>
          ) : (
            <>
              <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                <Stat label="tablas nuevas" value={diff.tables_added.length} />
                <Stat
                  label="tablas que ya no están"
                  value={diff.tables_removed.length}
                />
                <Stat
                  label="tablas que cambian"
                  value={diff.tables_changed.length}
                />
                <Stat
                  label="enums que cambian"
                  value={
                    diff.enums_added.length +
                    diff.enums_removed.length +
                    diff.enums_changed.length
                  }
                />
              </div>
              <div className="grid gap-4 sm:grid-cols-2">
                <DiffList
                  title="Tablas nuevas"
                  items={diff.tables_added}
                  sign="+"
                />
                <DiffList
                  title="Tablas que ya no están"
                  items={diff.tables_removed}
                  sign="-"
                />
                <DiffList
                  title="Enums nuevos"
                  items={diff.enums_added}
                  sign="+"
                />
                <DiffList
                  title="Enums que ya no están"
                  items={diff.enums_removed}
                  sign="-"
                />
                <DiffList
                  title="Enums que cambian"
                  items={diff.enums_changed.map(
                    (e) =>
                      `${e.enum}: ${[
                        ...e.values_added.map((v) => `+${v}`),
                        ...e.values_removed.map((v) => `-${v}`),
                      ].join(" ")}`,
                  )}
                  sign="~"
                />
                <DiffList
                  title="Vistas nuevas"
                  items={diff.views_added}
                  sign="+"
                />
                <DiffList
                  title="Vistas que ya no están"
                  items={diff.views_removed}
                  sign="-"
                />
              </div>
              {diff.tables_changed.length > 0 && (
                <div>
                  <h4 className="mb-1 text-xs font-medium text-muted">
                    Tablas que cambian ({diff.tables_changed.length})
                  </h4>
                  <ul className="divide-y divide-line/50">
                    {diff.tables_changed.map((t) => (
                      <li key={t.table} className="py-1.5">
                        <div className="font-mono text-sm">{t.table}</div>
                        <ul className="mt-1 pl-3 font-mono text-xs">
                          {tableChanges(t).map((c, i) => (
                            <li key={i} className={SIGN_STYLE[c.sign]}>
                              {c.sign} {c.text}
                            </li>
                          ))}
                        </ul>
                      </li>
                    ))}
                  </ul>
                </div>
              )}
            </>
          )}
          <div>
            <div className="mb-1 flex items-center justify-between">
              <h4 className="text-xs font-medium text-muted">
                Migración de {result.from} a {result.to}
              </h4>
              <div className="flex gap-2">
                <Button
                  variant="secondary"
                  onClick={() =>
                    navigator.clipboard
                      .writeText(result.migration_sql)
                      .then(() => {
                        setCopied(true);
                        setTimeout(() => setCopied(false), 1500);
                      })
                      .catch((e: Error) => setError(e.message))
                  }
                >
                  {copied ? "Copiado" : "Copiar"}
                </Button>
                <Button variant="secondary" onClick={download}>
                  Descargar .sql
                </Button>
              </div>
            </div>
            <pre className="max-h-96 overflow-auto rounded-lg border border-line bg-black/20 p-3 font-mono text-xs">
              {result.migration_sql}
            </pre>
          </div>
        </div>
      )}
    </Card>
  );
}

/** Una tabla legacy enlazada: su término y, desplegada, columna → atributo. */
function LinkRow({
  link,
  row,
  table,
  target,
  onChange,
}: {
  link: Link;
  row: TableLink;
  table: Table | undefined;
  target: Target | undefined;
  onChange: (l: Link) => void;
}) {
  const term = target?.terms.find((t) => t.id === row.term);
  const taken = takenTerms(link, row.module, row.legacy_table);
  const byColumn = new Map(
    (row.columns ?? []).map((c) => [c.legacy_column, c]),
  );
  const usedAttrs = new Set((row.columns ?? []).map((c) => c.attribute));
  const by = linkByLabel(row.by);
  const missing = term
    ? term.attributes.filter((a) => !usedAttrs.has(a.id)).length
    : 0;
  return (
    <details className="rounded-lg border border-line">
      <summary className="flex cursor-pointer flex-wrap items-center gap-2 px-3 py-2 text-sm">
        <span className="font-mono">{row.legacy_table}</span>
        <span className="text-muted">→</span>
        <select
          aria-label={`Término de ${row.legacy_table}`}
          className={`${inputClass} w-48 py-1`}
          value={row.term}
          onClick={(e) => e.stopPropagation()}
          onChange={(e) =>
            onChange(
              setTableTerm(
                link,
                row.legacy_table,
                row.module,
                e.target.value || null,
              ),
            )
          }
        >
          <option value="">— sin enlazar</option>
          {(target?.terms ?? []).map((t) => (
            <option key={t.id} value={t.id} disabled={taken.has(t.id)}>
              {t.id} · {t.name}
            </option>
          ))}
        </select>
        <span className={`rounded px-1.5 py-0.5 text-xs ${by.style}`}>
          {by.label}
        </span>
        {row.by === "ia" && (
          <span className="text-xs text-muted">
            confianza {CONFIDENCE_LABEL[row.confidence]}
          </span>
        )}
        <span className="text-xs text-muted">
          {(row.columns ?? []).length} columnas
          {missing > 0 && (
            <span className="text-warn"> · {missing} atributos sin columna</span>
          )}
        </span>
        {row.reason && (
          <span className="w-full text-xs text-muted">{row.reason}</span>
        )}
      </summary>
      <div className="border-t border-line px-3 py-2">
        {!table && (
          <p className="text-xs text-muted">
            Analiza la base de datos para ver sus columnas.
          </p>
        )}
        {table && term && (
          <table className="w-full text-sm">
            <thead>
              <tr className="text-left text-xs text-muted">
                <th className="py-1 font-normal">Columna legacy</th>
                <th className="py-1 font-normal">Atributo de {term.id}</th>
                <th className="py-1 font-normal" />
              </tr>
            </thead>
            <tbody>
              {table.columns.map((c) => {
                const cur = byColumn.get(c.name);
                const cb = cur ? linkByLabel(cur.by) : null;
                return (
                  <tr key={c.name} className="border-t border-line/50">
                    <td className="py-1 font-mono text-xs">
                      {c.name}{" "}
                      <span className="text-muted">{c.type}</span>
                      {table.primary_key?.includes(c.name) && (
                        <span className="text-muted"> PK</span>
                      )}
                    </td>
                    <td className="py-1">
                      <select
                        aria-label={`Atributo de ${row.legacy_table}.${c.name}`}
                        className={`${inputClass} w-56 py-1`}
                        value={cur?.attribute ?? ""}
                        onChange={(e) =>
                          onChange(
                            setColumnAttribute(
                              link,
                              row.legacy_table,
                              c.name,
                              e.target.value || null,
                            ),
                          )
                        }
                      >
                        <option value="">—</option>
                        {term.attributes.map((a) => (
                          <option key={a.id} value={a.id}>
                            {a.id} ({a.type})
                            {usedAttrs.has(a.id) && cur?.attribute !== a.id
                              ? " · ya enlazado"
                              : ""}
                          </option>
                        ))}
                      </select>
                    </td>
                    <td className="py-1">
                      {cb && (
                        <span
                          className={`rounded px-1.5 py-0.5 text-xs ${cb.style}`}
                        >
                          {cb.label}
                        </span>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        )}
      </div>
    </details>
  );
}

const CONFIDENCE_LABEL: Record<string, string> = {
  high: "alta",
  medium: "media",
  low: "baja",
};

/**
 * Enlace de la BD legacy con las de los servicios: de qué término (tabla
 * destino) de qué módulo (BD destino) es cada tabla legacy y de qué columna
 * sale cada atributo. Lo propone un análisis (regla + IA); se corrige aquí y
 * se guarda en databases/<nombre>/link.json.
 */
function LinkCard({
  projectId,
  db,
  schema,
  latest,
  report,
  progress,
  running,
  onRelink,
  onSaved,
}: {
  projectId: string;
  db: Database;
  schema: Schema | null;
  latest: Analysis | null;
  report: LinkReport | null;
  progress: { id: number; message: string }[];
  running: boolean;
  onRelink: () => void;
  onSaved: (d: Database) => void;
}) {
  const saved = (db.link as Link | null | undefined) ?? null;
  const [link, setLink] = useState<Link>(() => initialLink(report, saved));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => setLink(initialLink(report, saved)), [report, saved]);

  const dirty =
    JSON.stringify(link) !== JSON.stringify(initialLink(report, saved));
  const tables = useMemo(
    () => new Map((schema?.tables ?? []).map((t) => [tableId(t), t])),
    [schema],
  );
  const targets = report?.targets ?? [];
  const target = (m: string) => targets.find((t) => t.module === m);
  const groups = linksByModule(link);
  const columns = link.tables.reduce((n, t) => n + (t.columns?.length ?? 0), 0);
  const status = latest ? ANALYSIS_STATUS[latest.status] : null;
  // Para enlazar una tabla sin término: los términos de todos los módulos.
  const choices = targets.flatMap((t) =>
    t.terms.map((x) => ({ module: t.module, term: x.id, name: x.name })),
  );

  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      onSaved(await api.saveDatabaseLink(projectId, db.name, link));
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Card
      title="Enlace con las bases de datos de los servicios"
      actions={
        <div className="flex items-center gap-3">
          {status && (
            <span
              className={`rounded px-1.5 py-0.5 text-xs font-medium ${status.style}`}
            >
              {status.label}
            </span>
          )}
          <Button variant="secondary" onClick={onRelink} disabled={running}>
            {running
              ? "Enlazando…"
              : report
                ? "Enlazar de nuevo"
                : "Enlazar con la IA"}
          </Button>
          <Button onClick={save} disabled={busy || running || !dirty}>
            Guardar
          </Button>
        </div>
      }
    >
      <p className="mb-3 text-sm text-muted">
        Para cada tabla legacy, a qué servicio va (su base de datos), de qué
        término es la tabla y qué atributo guarda cada columna. Primero lo que
        dicen el vocabulario y los nombres; la IA propone el resto. La migración
        de datos usa este enlace por encima del vocabulario.
      </p>
      {latest?.status === "failed" && (
        <p className="mb-3 rounded-lg border border-danger/40 bg-danger/10 px-3 py-2 text-sm text-danger">
          {latest.error || "El enlace falló."}
        </p>
      )}
      {running && (
        <ol className="mb-3 space-y-1 text-sm">
          {progress.length === 0 && <li className="text-muted">En cola…</li>}
          {progress.map((s) => (
            <li key={s.id} className="text-muted">
              {s.message}
            </li>
          ))}
        </ol>
      )}
      {!report && !saved && !running && (
        <p className="text-sm text-muted">
          Aún no hay enlace. Conecta la base de datos legacy o pulsa «Enlazar con
          la IA».
        </p>
      )}
      {report && (
        <>
          <div className="mb-3 grid grid-cols-2 gap-2 sm:grid-cols-5">
            <Stat label="tablas legacy" value={report.stats.tables} />
            <Stat label="con término" value={link.tables.length} />
            <Stat label="sin enlazar" value={link.unlinked?.length ?? 0} />
            <Stat label="columnas enlazadas" value={columns} />
            <Stat label="enlaces de la IA" value={report.stats.ai_links} />
          </div>
          {report.split_source === "proposal" && (
            <p className="mb-3 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-sm text-warn">
              El servicio de cada tabla sale del reparto propuesto: guarda el
              reparto y vuelve a enlazar para usar el tuyo.
            </p>
          )}
          {targets.every((t) => t.terms.length === 0) && (
            <p className="mb-3 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-sm text-warn">
              Ningún módulo tiene vocabulario todavía: extrae sus reglas para
              tener tablas y columnas destino.
            </p>
          )}
          {report.warnings.length > 0 && (
            <ul className="mb-3 list-disc pl-5 text-xs text-warn">
              {report.warnings.map((w) => (
                <li key={w}>{w}</li>
              ))}
            </ul>
          )}
          {saved && !dirty && (
            <p className="mb-3 text-xs text-muted">
              Mostrando el enlace guardado.{" "}
              <button
                type="button"
                className="underline"
                onClick={() => setLink(report.proposal)}
              >
                Ver la propuesta nueva
              </button>
            </p>
          )}
        </>
      )}
      <div className="space-y-4">
        {groups.map(([module, rows]) => (
          <section key={module}>
            <h3 className="mb-2 text-sm font-medium">
              Servicio <span className="font-mono">{module}</span>{" "}
              <span className="font-normal text-muted">
                ({rows.length} tablas)
              </span>
            </h3>
            <div className="space-y-2">
              {rows.map((row) => (
                <LinkRow
                  key={row.legacy_table}
                  link={link}
                  row={row}
                  table={tables.get(row.legacy_table)}
                  target={target(module)}
                  onChange={setLink}
                />
              ))}
            </div>
          </section>
        ))}
      </div>
      {(link.unlinked?.length ?? 0) > 0 && (
        <details className="mt-4 text-sm" open={link.tables.length === 0}>
          <summary className="cursor-pointer text-muted">
            Sin enlazar ({link.unlinked?.length})
          </summary>
          <ul className="mt-2 space-y-1">
            {link.unlinked?.map((u) => (
              <li
                key={u.legacy_table}
                className="flex flex-wrap items-center gap-2"
              >
                <span className="font-mono">{u.legacy_table}</span>
                {u.module && (
                  <span className="text-xs text-muted">({u.module})</span>
                )}
                <span className="text-xs text-muted">{u.reason}</span>
                {choices.length > 0 && (
                  <select
                    aria-label={`Enlazar ${u.legacy_table}`}
                    className={`${inputClass} w-56 py-1`}
                    value=""
                    onChange={(e) => {
                      const [m, t] = e.target.value.split("/");
                      if (m && t)
                        setLink(setTableTerm(link, u.legacy_table, m, t));
                    }}
                  >
                    <option value="">Enlazar con…</option>
                    {choices.map((c) => (
                      <option
                        key={`${c.module}/${c.term}`}
                        value={`${c.module}/${c.term}`}
                        disabled={takenTerms(link, c.module, u.legacy_table).has(
                          c.term,
                        )}
                      >
                        {c.module} · {c.term} ({c.name})
                      </option>
                    ))}
                  </select>
                )}
              </li>
            ))}
          </ul>
        </details>
      )}
      <ErrorText error={error} />
    </Card>
  );
}

/** Con el reparto aprobado: el SQL que copia los datos a cada servicio. */
function MigrationCard({
  projectId,
  db,
  onSaved,
}: {
  projectId: string;
  db: Database;
  onSaved: (d: Database) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const migrate = async () => {
    setBusy(true);
    setError(null);
    try {
      onSaved(await api.writeDatabaseMigration(projectId, db.name));
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card
      title="Migración de datos"
      actions={
        <Button
          variant="secondary"
          onClick={migrate}
          disabled={busy || !db.split_commit}
        >
          Preparar migración de datos
        </Button>
      }
    >
      <p className="text-sm text-muted">
        Un <span className="font-mono">INSERT … SELECT</span> por tabla desde la
        BD legacy a la de cada servicio, con el enlace guardado
        {db.link ? "" : " (aún no hay: se usa solo el vocabulario)"} y el
        vocabulario de cada módulo (<span className="font-mono">table</span> y{" "}
        <span className="font-mono">column</span>).
        {!db.split_commit && " Aprueba antes el reparto."}
      </p>
      {db.migration_files.length > 0 && (
        <p className="mt-2 text-xs text-muted">
          <span className="font-mono">{db.migration_files.join(", ")}</span>
        </p>
      )}
      <ErrorText error={error} />
    </Card>
  );
}

export function Databases() {
  const { project, modules } = useOutletContext<ProjectContext>();
  const [dbs, setDbs] = useState<Database[]>([]);
  const [selected, setSelected] = useState<string>("");
  const [db, setDb] = useState<Database | null>(null);
  const [latest, setLatest] = useState<Analysis | null>(null);
  const [report, setReport] = useState<DbReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const { steps } = useSteps(project.id);

  const loadList = useCallback(async () => {
    const r = await api.listDatabases(project.id);
    setDbs(r.databases);
    setSelected((s) => s || r.databases[0]?.name || "");
  }, [project.id]);

  const load = useCallback(async () => {
    if (!selected) return;
    const [d, analyses] = await Promise.all([
      api.getDatabase(project.id, selected),
      api.listAnalyses(project.id, 50),
    ]);
    setDb(d);
    const mine = analyses.analyses.filter((a) => a.path === d.path);
    setLatest(mine[0] ?? null);
    const done = mine.find((a) => a.status === "succeeded");
    setReport(
      done
        ? ((await api.getAnalysis(done.id)).result as unknown as DbReport)
        : null,
    );
  }, [project.id, selected]);

  useEffect(() => {
    loadList().catch((e: Error) => setError(e.message));
  }, [loadList]);
  useEffect(() => {
    load().catch((e: Error) => setError(e.message));
  }, [load]);

  const progress = useMemo(
    () =>
      latest
        ? steps
            .filter((s) => s.job_id === latest.id)
            .sort((a, b) => a.id - b.id)
        : [],
    [steps, latest],
  );
  const finished = progress.some((s) => s.action === "analysis.finish");
  useEffect(() => {
    if (finished && latest && ACTIVE.has(latest.status))
      load().catch((e: Error) => setError(e.message));
  }, [finished, latest, load]);
  const running = latest !== null && ACTIVE.has(latest.status) && !finished;
  const others = useMemo(
    () => dbs.map((d) => d.name).filter((n) => n !== db?.name),
    [dbs, db?.name],
  );
  const status = latest ? ANALYSIS_STATUS[latest.status] : null;

  // Pestañas: Import (traer el schema y verlo) y Migrate (conectar a la BD
  // legacy en vivo, repartir, enlazar con los servicios y migrar).
  const [params, setParams] = useSearchParams();
  const tab: Tab = params.get("tab") === "migrate" ? "migrate" : "import";
  const selectTab = (next: Tab) => setParams({ tab: next }, { replace: true });

  // El análisis de enlace (databases/<nombre>/link) de la BD elegida.
  const [linkLatest, setLinkLatest] = useState<Analysis | null>(null);
  const [linkReport, setLinkReport] = useState<LinkReport | null>(null);
  const dbPath = db?.path;
  const loadLink = useCallback(async () => {
    if (!dbPath) {
      setLinkLatest(null);
      setLinkReport(null);
      return;
    }
    const path = linkPath(dbPath);
    const analyses = await api.listAnalyses(project.id, 50);
    const mine = analyses.analyses.filter((a) => a.path === path);
    setLinkLatest(mine[0] ?? null);
    const done = mine.find((a) => a.status === "succeeded");
    setLinkReport(
      done
        ? ((await api.getAnalysis(done.id)).result as unknown as LinkReport)
        : null,
    );
  }, [project.id, dbPath]);
  useEffect(() => {
    loadLink().catch((e: Error) => setError(e.message));
  }, [loadLink]);
  const linkProgress = useMemo(
    () =>
      linkLatest
        ? steps
            .filter((s) => s.job_id === linkLatest.id)
            .sort((a, b) => a.id - b.id)
        : [],
    [steps, linkLatest],
  );
  const linkFinished = linkProgress.some((s) => s.action === "analysis.finish");
  useEffect(() => {
    if (linkFinished && linkLatest && ACTIVE.has(linkLatest.status))
      loadLink().catch((e: Error) => setError(e.message));
  }, [linkFinished, linkLatest, loadLink]);
  const linkRunning =
    linkLatest !== null && ACTIVE.has(linkLatest.status) && !linkFinished;
  const relink = (name: string) =>
    api
      .linkDatabase(project.id, name)
      .then(setLinkLatest)
      .catch((e: Error) => setError(e.message));

  const imported = (name: string, a: Analysis) => {
    setSelected(name);
    setLatest(a);
    loadList().catch((e: Error) => setError(e.message));
  };
  const savedDb = (d: Database) => {
    setDb(d);
    loadList().catch(() => {});
  };

  const dbPanel = dbs.length > 0 && (
      <Card
        title="Base de datos"
        actions={
          <div className="flex items-center gap-3">
            {status && (
              <span
                className={`rounded px-1.5 py-0.5 text-xs font-medium ${status.style}`}
              >
                {status.label}
              </span>
            )}
            <Button
              variant="secondary"
              disabled={!db || running}
              onClick={() =>
                db &&
                api
                  .startAnalysis(project.id, db.path)
                  .then(setLatest)
                  .catch((e: Error) => setError(e.message))
              }
            >
              {running ? "Analizando…" : "Analizar de nuevo"}
            </Button>
          </div>
        }
      >
        <div className="flex flex-wrap items-center gap-3 text-sm">
          <select
            aria-label="Base de datos"
            className={`${inputClass} w-56`}
            value={selected}
            onChange={(e) => setSelected(e.target.value)}
          >
            {dbs.map((d) => (
              <option key={d.name} value={d.name}>
                {d.name} ({d.tables} tablas)
              </option>
            ))}
          </select>
          {db && (
            <span className="text-muted">
              <span className="font-mono">{db.path}/schema.sql</span> ·{" "}
              {db.source} · commit{" "}
              <span className="font-mono">
                {shortCommit(db.schema_commit)}
              </span>{" "}
              · {formatDate(db.updated_at)} ·{" "}
              {db.dump_bytes > 0
                ? `con datos (${formatBytes(db.dump_bytes)})`
                : "solo la estructura"}
            </span>
          )}
        </div>
        {latest?.status === "failed" && (
          <p className="mt-3 rounded-lg border border-danger/40 bg-danger/10 px-3 py-2 text-sm text-danger">
            {latest.error || "El análisis falló."}
          </p>
        )}
        {running && (
          <ol className="mt-3 space-y-1 text-sm">
            {progress.length === 0 && (
              <li className="text-muted">En cola…</li>
            )}
            {progress.map((s) => (
              <li key={s.id} className="text-muted">
                {s.message}
              </li>
            ))}
          </ol>
        )}
        {report && (
          <>
            <div className="mt-4 grid grid-cols-2 gap-2 sm:grid-cols-6">
              <Stat label="tablas" value={report.stats.tables} />
              <Stat label="columnas" value={report.stats.columns} />
              <Stat label="FKs" value={report.stats.foreign_keys} />
              <Stat label="índices" value={report.stats.indexes} />
              <Stat label="enums" value={report.stats.enums} />
              <Stat label="vistas" value={report.stats.views} />
            </div>
            {report.usage.length === 0 && (
              <p className="mt-3 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-sm text-warn">
                No hay análisis de código del legacy: sin él no se sabe qué
                módulo usa cada tabla. Importa y analiza el código en
                Analyze y vuelve a analizar esta base de datos.
              </p>
            )}
            {report.warnings.length > 0 && (
              <ul className="mt-3 list-disc pl-5 text-xs text-warn">
                {report.warnings.slice(0, 20).map((w) => (
                  <li key={w}>{w}</li>
                ))}
              </ul>
            )}
            {report.ignored.length > 0 && (
              <details className="mt-3 text-xs">
                <summary className="cursor-pointer text-muted">
                  Sentencias que no se modelan (
                  {report.ignored.reduce((n, i) => n + i.count, 0)} de{" "}
                  {report.stats.statements})
                </summary>
                <ul className="mt-1 space-y-0.5">
                  {report.ignored.map((i) => (
                    <li
                      key={i.kind}
                      className={i.unparsed ? "text-warn" : "text-muted"}
                    >
                      {i.kind} × {i.count}
                      {i.unparsed ? " (no se entendió)" : ""} ·{" "}
                      <span className="font-mono">{i.sample}</span>
                    </li>
                  ))}
                </ul>
              </details>
            )}
          </>
        )}
      </Card>
  );

  return (
    <>
      <PageHeader
        title="Database"
        description="Import: trae el schema de una base de datos del legacy y revísalo. Migrate: conéctate a la base de datos legacy en vivo, reparte sus tablas por servicio, enlázalas con las de cada servicio y prepara la migración de datos."
      />
      <nav className="mb-6 flex gap-1 border-b border-line/60" role="tablist">
        {TABS.map((t) => (
          <button
            key={t.id}
            type="button"
            role="tab"
            aria-selected={tab === t.id}
            onClick={() => selectTab(t.id)}
            className={`-mb-px border-b-2 px-4 py-2 text-sm ${
              tab === t.id
                ? "border-primary font-medium text-fg"
                : "border-transparent text-muted hover:text-fg"
            }`}
          >
            {t.label}
          </button>
        ))}
      </nav>
      <div className="space-y-6">
        {tab === "import" && (
          <>
            <Upload projectId={project.id} onDone={imported} />
            <LegacyCard
              projectId={project.id}
              known={dbs.map((d) => d.name)}
              onDone={imported}
            />
            <ErrorText error={error} />
            {dbPanel}
            {report && <TablesCard report={report} />}
            {db && dbs.length > 1 && (
              <CompareCard
                projectId={project.id}
                from={db.name}
                others={others}
              />
            )}
          </>
        )}
        {tab === "migrate" && (
          <>
            <ConnectCard
              projectId={project.id}
              known={dbs.map((d) => d.name)}
              onDone={(name, a) => {
                imported(name, a);
                // Conectada: la IA enlaza enseguida su schema con los servicios.
                relink(name);
              }}
            />
            <ErrorText error={error} />
            {dbPanel}
            {report && db && (
              <SplitCard
                projectId={project.id}
                report={report}
                db={db}
                modules={modules.map((m) => m.name)}
                onSaved={savedDb}
              />
            )}
            {db && (
              <LinkCard
                projectId={project.id}
                db={db}
                schema={report?.schema ?? null}
                latest={linkLatest}
                report={linkReport}
                progress={linkProgress}
                running={linkRunning}
                onRelink={() => relink(db.name)}
                onSaved={savedDb}
              />
            )}
            {db && (
              <MigrationCard
                projectId={project.id}
                db={db}
                onSaved={savedDb}
              />
            )}
          </>
        )}
      </div>
    </>
  );
}
