// Base de datos: subir el DDL de una base de datos grande del legacy
// (databases/<nombre>/schema.sql), ver sus tablas y repartirlas por módulo.
// El reparto propuesto sale del código que usa cada tabla y de las FKs (sin
// IA); la persona lo revisa, lo guarda y lo aprueba, y entonces se escribe el
// DDL de cada servicio (databases/<nombre>/split/<módulo>.sql). También
// compara dos bases de datos del proyecto y da el SQL de una a otra.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useOutletContext, useSearchParams } from "react-router";

import {
  api,
  type Analysis,
  type Database,
  type DatabaseComparison,
  type LegacyDatabase,
  type TableLinks,
} from "../api/client";
import type { ProjectContext } from "../components/Layout";
import { ServiceData } from "../components/data/ServiceData";
import { ServiceMigration } from "../components/migration/ServiceMigration";
import { SchemaEditor } from "../components/schema-editor/SchemaEditor";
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
  type SchemaDiff,
  type Split,
  type SplitCheck,
  type SplitIssue,
  acceptSuggestion,
  applyLink,
  hasPendingSuggestion,
} from "../lib/dbschema";
import { ANALYSIS_STATUS } from "../lib/report";

const ACTIVE = new Set(["queued", "running"]);

type Tab = "import" | "edit" | "migrate" | "data";
const TABS: { id: Tab; label: string }[] = [
  { id: "import", label: "Import" },
  { id: "edit", label: "Edit" },
  { id: "migrate", label: "Migrate" },
  { id: "data", label: "Data" },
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

const ROLE_LABEL: Record<TableLinks["tables"][number]["role"], string> = {
  own: "escribe",
  read: "lee",
  child: "hija",
};

/** El `id` de la fila de una tabla en el reparto, para ir hasta ella. */
const splitRowId = (table: string) => `split-row-${table}`;

function goToSplitRow(table: string) {
  document
    .getElementById(splitRowId(table))
    ?.scrollIntoView({ behavior: "smooth", block: "center" });
}

/** Lo que encontró «Linkar tablas» para un servicio. */
function LinkSummary({ links }: { links: TableLinks }) {
  const conflicts = links.tables.filter(
    (t) => t.current_owner && t.current_owner !== links.module,
  );
  const mine = links.tables.filter((t) => t.current_owner === links.module);
  const assigned = links.tables.length - mine.length - conflicts.length;
  return (
    <div className="mb-3 rounded bg-elevated px-3 py-2 text-sm">
      <p>
        <span className="font-medium">{links.module}</span>:{" "}
        {links.tables.length === 0
          ? "ninguna tabla de esta base de datos encaja con sus términos."
          : `${links.tables.length - mine.length} tablas propuestas`}
        {conflicts.length > 0 &&
          ` (${conflicts.length} hoy de otro servicio: ${conflicts
            .map((t) => `${t.table} de ${t.current_owner}`)
            .join(", ")})`}
        {mine.length > 0 && `, ${mine.length} ya suyas`}.
        {assigned > 0 &&
          ` ${assigned} quedan asignadas a ${links.module} abajo: revísalas y guarda.`}
        {conflicts.length > 0 &&
          " Las de otro servicio no cambian hasta que pulses «Aceptar»."}
      </p>
      {links.tables.length > mine.length && (
        <p className="text-muted">
          {links.tables
            .filter((t) => t.current_owner !== links.module)
            .map((t, i) => (
              <span key={t.table}>
                {i > 0 && ", "}
                <button
                  type="button"
                  className="hover:text-link hover:underline"
                  title="Ir a su fila"
                  onClick={() => goToSplitRow(t.table)}
                >
                  {t.table}
                </button>{" "}
                ({ROLE_LABEL[t.role]})
              </span>
            ))}
        </p>
      )}
      {!links.has_ir && (
        <p className="text-warn">
          Sus reglas no bajan a IR: no se sabe qué escribe y todo cuenta como
          lectura.
        </p>
      )}
      {links.cross_reads.length > 0 && (
        <p className="text-muted">
          Lee de otros servicios (por su contrato):{" "}
          {links.cross_reads.map((c) => `${c.table} de ${c.owner}`).join(", ")}
        </p>
      )}
      {links.unmatched_terms.length > 0 && (
        <p className="text-muted">
          Términos sin tabla aquí: {links.unmatched_terms.join(", ")}
        </p>
      )}
    </div>
  );
}

function SplitCard({
  projectId,
  report,
  db,
  modules,
  linkModule,
  onSaved,
}: {
  projectId: string;
  report: DbReport;
  db: Database;
  modules: string[];
  /** El módulo elegido arriba en Migrate: «Linkar tablas» propone las suyas. */
  linkModule: string;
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
  const [linked, setLinkedState] = useState<TableLinks | null>(null);
  // La propuesta de «Linkar tablas» vigente, también para el efecto de abajo.
  const linkedRef = useRef<TableLinks | null>(null);
  const setLinked = (l: TableLinks | null) => {
    linkedRef.current = l;
    setLinkedState(l);
  };
  useEffect(() => setLinked(null), [db.name, linkModule]);
  // Si el reparto se recarga (acaba un análisis, se guarda) con una propuesta
  // de «Linkar tablas» a la vista, se vuelve a poner sobre lo recargado: si
  // no, el resumen diría que hay tablas propuestas y las filas no.
  useEffect(() => {
    const base = initialSplit(report, saved);
    setSplit(linkedRef.current ? applyLink(base, linkedRef.current) : base);
  }, [report, saved]);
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
  // Las tablas de la propuesta de «Linkar tablas»: se resaltan y siguen a la
  // vista en «Por decidir» aunque ya tengan dueño, para poder revisarlas.
  const linkedTables = useMemo(
    () => new Set(linked?.tables.map((t) => t.table)),
    [linked],
  );
  const rows = split.tables.filter(
    (t) =>
      filter === "all" ||
      !t.owner ||
      t.status === "shared" ||
      hasPendingSuggestion(t) ||
      linkedTables.has(t.table),
  );
  // Al llegar una propuesta, la vista va hasta su primera fila.
  useEffect(() => {
    const first = split.tables.find((t) => linkedTables.has(t.table));
    if (first) goToSplitRow(first.table);
    // Solo al cambiar la propuesta, no con cada cambio del reparto.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [linked]);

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
  const linkTables = async () => {
    if (!linkModule) return;
    setBusy(true);
    setError(null);
    try {
      const r = await api.linkModuleTables(projectId, db.name, linkModule, {
        ...split,
        cross_fks: cross,
      });
      setLinked(r);
      setSplit(applyLink(split, r));
      // La verificación anterior era de otro reparto (y quizá de otro
      // servicio): dejarla junto a la propuesta la confunde con ella.
      setCheck(null);
      setFilter("todo");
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
      <div className="mb-3 flex flex-wrap items-center gap-2 text-sm">
        <Button
          variant="secondary"
          onClick={linkTables}
          disabled={busy || !linkModule}
          title={`Mira qué términos lee y escribe la IR de ${linkModule} y propone las tablas de esta base de datos de las que salen`}
        >
          Linkar tablas de {linkModule}
        </Button>
      </div>
      {linked && <LinkSummary links={linked} />}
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
            Aceptar todas las propuestas ({aiPending})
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
              <tr
                key={t.table}
                id={splitRowId(t.table)}
                className={`align-top ${linkedTables.has(t.table) ? "bg-violet/10" : ""}`}
              >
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
                        {t.suggestion.by === "ir" ? "IR" : "IA"} →{" "}
                        {t.suggestion.owner}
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

export function Databases() {
  const {
    project,
    modules: allModules,
    module,
    reloadModules,
  } = useOutletContext<ProjectContext>();
  // Los módulos frontend no tienen base de datos: ni Data ni Migrate.
  const modules = useMemo(() => allModules.filter((m) => m.kind !== "frontend"), [allModules]);
  const [dbs, setDbs] = useState<Database[]>([]);
  // Servicios internos cuyas tablas salen de sus reglas: se editan en Edit.
  const services = useMemo(() => modules.filter((m) => !m.imported), [modules]);
  const [editServiceId, setEditServiceId] = useState<string | null>(null);
  // Sin bases de datos, el primer servicio.
  const editService =
    services.find((m) => m.id === editServiceId) ?? (dbs.length === 0 ? (services[0] ?? null) : null);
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
  const tab: Tab = TABS.some((t) => t.id === params.get("tab"))
    ? (params.get("tab") as Tab)
    : "import";
  const selectTab = (next: Tab) => setParams({ tab: next }, { replace: true });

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
        description="Import: trae el schema de una base de datos del legacy y revísalo. Edit: cambia su schema en un diagrama (tablas, columnas, claves, FKs, índices, enums); al guardar se escribe schema.sql y la migración SQL en databases/<nombre>/changes/, sin tocar ninguna base de datos. También las tablas de cada servicio interno: salen de su vocabulario y al guardar se escribe <servicio>/rules/vocabulary.json. Migrate: por servicio, sus conectores, qué tablas legacy (de una o varias bases de datos) llenan las suyas y de qué columna sale cada campo; queda guardado para generar la migración cuantas veces haga falta. Data: las tablas de la base de datos de cada servicio, en vivo y en solo lectura: develop, la de la última validación en el sandbox; production, la del servidor del proyecto (o la de su conector de servicio)."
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
        {tab === "edit" &&
          (dbs.length === 0 && services.length === 0 ? (
            <p className="text-sm text-muted">
              Aún no hay ninguna base de datos: tráela primero en Import.
            </p>
          ) : (
            <>
              <div className="flex items-center gap-3 text-sm">
                <select
                  aria-label="Base de datos"
                  className={`${inputClass} w-64`}
                  value={editService ? `svc:${editService.id}` : selected}
                  onChange={(e) => {
                    const v = e.target.value;
                    if (v.startsWith("svc:")) setEditServiceId(v.slice(4));
                    else {
                      setEditServiceId(null);
                      setSelected(v);
                    }
                  }}
                >
                  {dbs.length > 0 && (
                    <optgroup label="Bases de datos">
                      {dbs.map((d) => (
                        <option key={d.name} value={d.name}>
                          {d.name} ({d.tables} tablas)
                        </option>
                      ))}
                    </optgroup>
                  )}
                  {services.length > 0 && (
                    <optgroup label="Servicios internos">
                      {services.map((m) => (
                        <option key={m.id} value={`svc:${m.id}`}>
                          {m.name}
                        </option>
                      ))}
                    </optgroup>
                  )}
                </select>
                {editService ? (
                  <span className="text-muted">
                    <span className="font-mono">{editService.path}/rules/vocabulary.json</span> ·{" "}
                    {editService.rules_commit ? "reglas aprobadas" : "reglas sin aprobar"}
                  </span>
                ) : (
                  db && (
                    <span className="text-muted">
                      <span className="font-mono">{db.path}/schema.sql</span> · {db.source}
                    </span>
                  )
                )}
              </div>
              {editService ? (
                <SchemaEditor
                  key={`svc:${editService.id}`}
                  projectId={project.id}
                  target={{
                    kind: "service",
                    moduleId: editService.id,
                    module: editService.name,
                    onSaved: () => reloadModules().catch((e: Error) => setError(e.message)),
                  }}
                />
              ) : (
                selected && (
                  <SchemaEditor
                    key={selected}
                    projectId={project.id}
                    target={{
                      kind: "database",
                      name: selected,
                      db: db?.name === selected ? db : null,
                      onSaved: (r) => imported(r.database.name, r.analysis),
                    }}
                  />
                )
              )}
            </>
          ))}
        {tab === "data" && (
          <ServiceData
            projectId={project.id}
            modules={modules}
            initialModule={module?.name ?? null}
          />
        )}
        {tab === "migrate" && (
          <ServiceMigration
            projectId={project.id}
            modules={modules}
            initialModule={module?.name ?? null}
            steps={steps}
            databases={dbs}
            onImported={imported}
            onDatabasesChanged={() => loadList().catch((e: Error) => setError(e.message))}
            reparto={(selectedModule) => (
              <>
                <h2 className="pt-4 text-lg font-semibold">Reparto de cada base de datos legacy</h2>
                <p className="-mt-4 text-sm text-muted">
                  Qué servicio es dueño de cada tabla legacy. Hay que aprobarlo para
                  linkar y generar la migración de esa base de datos.
                </p>
                <ErrorText error={error} />
                {dbPanel}
                {report && db && (
                  <SplitCard
                    projectId={project.id}
                    report={report}
                    db={db}
                    modules={modules.map((m) => m.name)}
                    linkModule={selectedModule}
                    onSaved={savedDb}
                  />
                )}
              </>
            )}
          />
        )}
      </div>
    </>
  );
}
