// Database: upload the DDL of a large legacy database
// (databases/<name>/schema.sql), see its tables and split them by module.
// The proposed split comes from the code that uses each table and from the FKs (no
// AI); the person reviews it, saves it and approves it, and then the DDL of
// each service is written (databases/<name>/split/<module>.sql). It also
// compares two of the project's databases and gives the SQL from one to the other.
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
    <Card title="Upload the DDL">
      <p className="mb-3 text-sm text-muted">
        Structure only, from PostgreSQL:{" "}
        <span className="font-mono">
          pg_dump --schema-only --no-owner --no-privileges &lt;db&gt; &gt;
          schema.sql
        </span>
        , or a <span className="font-mono">.dump</span> backup from{" "}
        <span className="font-mono">pg_dump -Fc</span> (or{" "}
        <span className="font-mono">-Ft</span>). The structure is saved in
        databases/&lt;name&gt;/schema.sql and analyzed. If the backup includes
        data, it is also saved in full, outside git, and validation tests
        each service with it (migration included).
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
            aria-label="Database name"
            className={`${inputClass} font-mono ${name && !ok ? "border-danger" : ""}`}
            placeholder="name"
            value={name}
            maxLength={40}
            onChange={(e) => setName(e.target.value.toLowerCase())}
          />
          {name && !ok && (
            <p className="mt-1 text-xs text-danger">
              Lowercase letters, numbers and hyphens
            </p>
          )}
        </div>
        <Button onClick={upload} disabled={!file || !ok || busy}>
          {busy ? "Uploading…" : "Upload and analyze"}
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
  migrations: "SQL migrations",
  sql: "SQL file",
};

/** What can be read from the imported code (schema.prisma, migrations, .sql). */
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
    <Card title="Detected in the legacy">
      <p className="mb-3 text-sm text-muted">
        Database schemas in the imported code. If there are both schema.prisma and
        migrations, the migrations tell what is really in the
        database.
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
                  {KIND_LABEL[d.kind] ?? d.kind} · {d.tables} tables
                  {d.files > 1 ? ` · ${d.files} files` : ""}
                </div>
                {d.warnings.slice(0, 3).map((w) => (
                  <div key={w} className="text-xs text-warn">
                    {w}
                  </div>
                ))}
              </div>
              <input
                aria-label={`Name for ${d.path}`}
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
                  ? "Reading…"
                  : known.includes(name)
                    ? "Replace"
                    : "Use"}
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
  // A table is shown if its name or one of its columns' names contains the text.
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
      title={`Tables (${report.schema.tables.length})`}
      actions={
        <Button
          variant="secondary"
          onClick={() =>
            setOpen(allOpen ? new Set() : new Set(tables.map(tableId)))
          }
        >
          {allOpen ? "Collapse all" : "Expand all"}
        </Button>
      }
    >
      <input
        className={`${inputClass} mb-3`}
        placeholder="Search table or column"
        value={q}
        onChange={(e) => setQ(e.target.value)}
      />
      {tables.length === 0 && (
        <p className="text-sm text-muted">No table or column matches.</p>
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
                  {t.columns.length} columns
                  {t.foreign_keys?.length
                    ? ` · ${t.foreign_keys.length} FK`
                    : ""}
                  {t.indexes?.length ? ` · ${t.indexes.length} indexes` : ""}
                </span>
              </button>
              {open.has(id) && (
                <div className="mt-2 space-y-2 pl-4 text-xs">
                  {t.comment && <p className="text-muted">{t.comment}</p>}
                  <table className="w-full">
                    <thead className="text-left text-muted">
                      <tr>
                        <th className="pb-1 pr-2 font-medium">Column</th>
                        <th className="pb-1 pr-2 font-medium">Type</th>
                        <th className="pb-1 pr-2 font-medium">Nullable</th>
                        <th className="pb-1 font-medium">Default</th>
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
                            {c.nullable ? "yes" : "NOT NULL"}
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
    label: "Errors",
    style: "text-danger",
    badge: "bg-danger/15 text-danger",
  },
  warning: {
    label: "Warnings",
    style: "text-warn",
    badge: "bg-warn/15 text-warn",
  },
  info: {
    label: "Info",
    style: "text-muted",
    badge: "bg-elevated text-muted",
  },
} as const;

/** Result of verifying the split against each service's IR. */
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
        <span className="font-semibold">Verification against the IR</span>
        {check.errors === 0 && check.warnings === 0 ? (
          <span className="text-ok">No errors or warnings</span>
        ) : (
          <span>
            <span className="text-danger">{check.errors} errors</span> ·{" "}
            <span className="text-warn">{check.warnings} warnings</span>
          </span>
        )}
        {stale && (
          <span className="text-xs text-warn">
            The split has changed since the verification: verify again.
          </span>
        )}
      </div>
      {check.modules.length === 0 ? (
        <p className="text-muted">
          No service has tables from this database, either in the split
          or in its vocabulary.
        </p>
      ) : (
        <table className="mb-3 w-full text-left text-xs">
          <thead className="text-muted">
            <tr>
              <th className="py-1">Service</th>
              <th>Owned in the split</th>
              <th>Its IR reads</th>
              <th>Its IR writes</th>
              <th>Terms with a table</th>
              <th>Status</th>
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
                      no IR
                    </span>
                  )}
                  {m.errors > 0 && (
                    <span
                      className={`mr-1 rounded px-1 ${SEVERITY.error.badge}`}
                    >
                      {m.errors} errors
                    </span>
                  )}
                  {m.warnings > 0 && (
                    <span
                      className={`mr-1 rounded px-1 ${SEVERITY.warning.badge}`}
                    >
                      {m.warnings} warnings
                    </span>
                  )}
                  {m.has_ir && m.errors === 0 && m.warnings === 0 && (
                    <span className="text-ok">ok</span>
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
                  ? `All (${check.issues.length})`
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
  own: "writes",
  read: "reads",
  child: "child",
};

/** The `id` of a table's row in the split, to scroll to it. */
const splitRowId = (table: string) => `split-row-${table}`;

function goToSplitRow(table: string) {
  document
    .getElementById(splitRowId(table))
    ?.scrollIntoView({ behavior: "smooth", block: "center" });
}

/** What "Link tables" found for a service. */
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
          ? "no table in this database matches its terms."
          : `${links.tables.length - mine.length} tables proposed`}
        {conflicts.length > 0 &&
          ` (${conflicts.length} currently owned by another service: ${conflicts
            .map((t) => `${t.table} of ${t.current_owner}`)
            .join(", ")})`}
        {mine.length > 0 && `, ${mine.length} already its own`}.
        {assigned > 0 &&
          ` ${assigned} are assigned to ${links.module} below: review them and save.`}
        {conflicts.length > 0 &&
          " Those of another service do not change until you click \"Accept\"."}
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
                  title="Go to its row"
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
          Its rules are not lowered to IR: it is unknown what it writes and everything counts as a
          read.
        </p>
      )}
      {links.cross_reads.length > 0 && (
        <p className="text-muted">
          Reads from other services (through their contract):{" "}
          {links.cross_reads.map((c) => `${c.table} of ${c.owner}`).join(", ")}
        </p>
      )}
      {links.unmatched_terms.length > 0 && (
        <p className="text-muted">
          Terms with no table here: {links.unmatched_terms.join(", ")}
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
  /** The module selected above in Migrate: "Link tables" proposes its tables. */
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
  // The current "Link tables" proposal, also for the effect below.
  const linkedRef = useRef<TableLinks | null>(null);
  const setLinked = (l: TableLinks | null) => {
    linkedRef.current = l;
    setLinkedState(l);
  };
  useEffect(() => setLinked(null), [db.name, linkModule]);
  // If the split reloads (an analysis finishes, it is saved) while a "Link
  // tables" proposal is shown, it is reapplied on top of the reloaded one:
  // otherwise the summary would say there are proposed tables and the rows would not.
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
  // With no owner at all there is nothing to approve.
  const affectedNone = todo.unowned === split.tables.length;
  const dirty =
    JSON.stringify(split.tables) !==
    JSON.stringify(initialSplit(report, saved).tables);
  // The project's modules and the proposed ones that do not exist yet.
  const choices = useMemo(() => {
    const set = new Set(modules);
    for (const t of split.tables) if (t.owner) set.add(t.owner);
    return [...set].sort();
  }, [modules, split.tables]);
  const missing = choices.filter((m) => !modules.includes(m));
  // The tables of the "Link tables" proposal: highlighted and kept visible
  // under "To decide" even if they already have an owner, so they can be reviewed.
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
  // When a proposal arrives, the view scrolls to its first row.
  useEffect(() => {
    const first = split.tables.find((t) => linkedTables.has(t.table));
    if (first) goToSplitRow(first.table);
    // Only when the proposal changes, not on every split change.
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
      // The previous verification was for another split (and maybe another
      // service): leaving it next to the proposal would confuse the two.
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
        ? ` ${todo.unowned} tables with no owner are left out of the DDL and the migration until you assign one and approve again.`
        : "";
    if (
      affected.length > 0 &&
      !confirm(
        `Approving will re-extract the rules of ${affected.join(", ")} (those with a legacy or plan), so the AI notes which table and column each term comes from. Their rules are replaced and lose their approval.${left} Approve the split?`,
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
      title="Split by service"
      actions={
        <div className="flex items-center gap-2">
          {db.split_commit ? (
            <span className="rounded bg-ok/15 px-1.5 py-0.5 text-xs font-medium text-ok">
              Approved by {db.approved_by} · {shortCommit(db.split_commit)}
            </span>
          ) : saved ? (
            <span className="rounded bg-warn/15 px-1.5 py-0.5 text-xs font-medium text-warn">
              Saved, not approved
            </span>
          ) : (
            <span className="rounded bg-elevated px-1.5 py-0.5 text-xs text-muted">
              Proposal
            </span>
          )}
          <Button variant="secondary" onClick={verify} disabled={busy}>
            Verify against the IR
          </Button>
          <Button
            variant="secondary"
            onClick={save}
            disabled={busy || missing.length > 0}
          >
            Save
          </Button>
          <Button
            onClick={approve}
            disabled={busy || dirty || !saved || affectedNone}
            title={
              db.split_commit
                ? "Rewrites the DDL and re-extracts the owners' rules with the split"
                : undefined
            }
          >
            {db.split_commit ? "Approve again" : "Approve"}
          </Button>
        </div>
      }
    >
      <p className="mb-3 text-sm text-muted">
        Each table goes to the module that writes it in the code; if nobody uses it,
        with its FK neighbors. Tables written by several modules are a
        conflict: choose an owner, and the others will request it through its contract. For
        ambiguous ones, the AI proposes an owner with its reason ("Accept"). On
        approval, each service's DDL is written and its rules are re-extracted;
        tables with no owner are left out until you assign one.
        You can approve again whenever you want to fix what is left.
        "Verify against the IR" checks the split against what each service
        reads and writes according to its rules.
      </p>
      {requeued && (
        <p className="mb-3 rounded bg-elevated px-3 py-2 text-sm text-muted">
          {requeued.length > 0
            ? `Re-extracting the rules of ${requeued.join(", ")}. When they finish, review and approve their rules and prepare the data migration.`
            : "No module had a source to re-extract its rules from."}
        </p>
      )}
      <div className="mb-3 flex flex-wrap items-center gap-2 text-sm">
        <Button
          variant="secondary"
          onClick={linkTables}
          disabled={busy || !linkModule}
          title={`Looks at which terms the IR of ${linkModule} reads and writes and proposes the tables of this database they come from`}
        >
          Link tables of {linkModule}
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
            <Stat key={m} label={m} value={`${n} tables`} />
          ))}
        <Stat label="no owner" value={todo.unowned} />
        <Stat label="shared" value={todo.shared} />
        <Stat label="Crossing FKs" value={cross.length} />
      </div>
      {missing.length > 0 && (
        <p className="mb-3 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-sm text-warn">
          Proposed modules that do not exist yet: {missing.join(", ")}. Create them
          in Analyze or reassign their tables before saving.
        </p>
      )}
      <ErrorText error={error} />
      <div className="mb-2 flex gap-3 text-xs">
        <button
          className={filter === "todo" ? "text-link" : "text-muted"}
          onClick={() => setFilter("todo")}
        >
          To decide ({todo.unowned + todo.shared})
        </button>
        <button
          className={filter === "all" ? "text-link" : "text-muted"}
          onClick={() => setFilter("all")}
        >
          All ({split.tables.length})
        </button>
        {aiPending > 0 && (
          <button
            className="ml-auto text-link"
            onClick={() => setSplit(acceptSuggestion(split))}
          >
            Accept all proposals ({aiPending})
          </button>
        )}
      </div>
      <table className="w-full text-left text-xs">
        <thead className="text-muted">
          <tr>
            <th className="py-1">Table</th>
            <th>Usage in code</th>
            <th>Why</th>
            <th>Owner</th>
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
                      title="Issues from the verification against the IR"
                    >
                      {ti.errors + ti.warnings}
                    </span>
                  )}
                </td>
                <td className="pr-2 text-muted">
                  {Object.entries(t.usage ?? {}).map(([m, c]) => (
                    <div key={m}>
                      {m}: {c.writes} writes, {c.reads} reads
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
                        {t.suggestion.by === "ir" ? "IR" : "AI"} →{" "}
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
                        Accept
                      </button>
                    </div>
                  )}
                </td>
                <td>
                  <select
                    aria-label={`Owner of ${t.table}`}
                    className={inputClass}
                    value={t.owner ?? ""}
                    onChange={(e) =>
                      setSplit(setOwner(split, t.table, e.target.value || null))
                    }
                  >
                    <option value="">— no owner —</option>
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
            FKs crossing services ({cross.length})
          </summary>
          <p className="my-1 text-muted">
            Separate databases cannot have FKs: each service stores
            the id and requests the rest through the other's contract.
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
          DDL per service:{" "}
          <span className="font-mono">{db.ddl_files.join(", ")}</span>
        </p>
      )}
      {report.proposal.unmatched && report.proposal.unmatched.length > 0 && (
        <details className="mt-3 text-xs">
          <summary className="cursor-pointer text-muted">
            The code names {report.proposal.unmatched.length} entities that are not
            in the schema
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

/** Compares the selected database with another one in the project: what changes and the
 * SQL to go from one to the other (it is not applied anywhere). */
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
    a.download = `${result.from}-to-${result.to}.sql`;
    a.click();
    URL.revokeObjectURL(url);
  };
  return (
    <Card title="Compare with another database">
      <p className="mb-3 text-sm text-muted">
        What changes from <span className="font-mono">{from}</span> to the other one
        (tables, columns, keys, indexes and enums) and the SQL to go from one to
        the other. Statements that delete data are commented out. It is not applied to any
        database.
      </p>
      <div className="flex flex-wrap items-center gap-3 text-sm">
        <span className="font-mono">{from}</span>
        <span className="text-muted">→</span>
        <select
          aria-label="Compare with"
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
          {busy ? "Comparing…" : "Compare"}
        </Button>
      </div>
      <ErrorText error={error} />
      {result && diff && (
        <div className="mt-4 space-y-4">
          {diffIsEmpty(diff) ? (
            <p className="text-sm text-ok">Both schemas are identical.</p>
          ) : (
            <>
              <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                <Stat label="new tables" value={diff.tables_added.length} />
                <Stat
                  label="removed tables"
                  value={diff.tables_removed.length}
                />
                <Stat
                  label="changed tables"
                  value={diff.tables_changed.length}
                />
                <Stat
                  label="changed enums"
                  value={
                    diff.enums_added.length +
                    diff.enums_removed.length +
                    diff.enums_changed.length
                  }
                />
              </div>
              <div className="grid gap-4 sm:grid-cols-2">
                <DiffList
                  title="New tables"
                  items={diff.tables_added}
                  sign="+"
                />
                <DiffList
                  title="Removed tables"
                  items={diff.tables_removed}
                  sign="-"
                />
                <DiffList
                  title="New enums"
                  items={diff.enums_added}
                  sign="+"
                />
                <DiffList
                  title="Removed enums"
                  items={diff.enums_removed}
                  sign="-"
                />
                <DiffList
                  title="Changed enums"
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
                  title="New views"
                  items={diff.views_added}
                  sign="+"
                />
                <DiffList
                  title="Removed views"
                  items={diff.views_removed}
                  sign="-"
                />
              </div>
              {diff.tables_changed.length > 0 && (
                <div>
                  <h4 className="mb-1 text-xs font-medium text-muted">
                    Changed tables ({diff.tables_changed.length})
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
                Migration from {result.from} to {result.to}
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
                  {copied ? "Copied" : "Copy"}
                </Button>
                <Button variant="secondary" onClick={download}>
                  Download .sql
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
  // Frontend modules have no database: neither Data nor Migrate.
  const modules = useMemo(() => allModules.filter((m) => m.kind !== "frontend"), [allModules]);
  const [dbs, setDbs] = useState<Database[]>([]);
  // Internal services whose tables come from their rules: edited in Edit.
  const services = useMemo(() => modules.filter((m) => !m.imported), [modules]);
  const [editServiceId, setEditServiceId] = useState<string | null>(null);
  // With no databases, the first service.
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

  // Tabs: Import (bring in the schema and view it) and Migrate (connect to the live
  // legacy DB, split, link with the services and migrate).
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
        title="Database"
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
              {running ? "Analyzing…" : "Analyze again"}
            </Button>
          </div>
        }
      >
        <div className="flex flex-wrap items-center gap-3 text-sm">
          <select
            aria-label="Database"
            className={`${inputClass} w-56`}
            value={selected}
            onChange={(e) => setSelected(e.target.value)}
          >
            {dbs.map((d) => (
              <option key={d.name} value={d.name}>
                {d.name} ({d.tables} tables)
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
                ? `with data (${formatBytes(db.dump_bytes)})`
                : "structure only"}
            </span>
          )}
        </div>
        {latest?.status === "failed" && (
          <p className="mt-3 rounded-lg border border-danger/40 bg-danger/10 px-3 py-2 text-sm text-danger">
            {latest.error || "The analysis failed."}
          </p>
        )}
        {running && (
          <ol className="mt-3 space-y-1 text-sm">
            {progress.length === 0 && (
              <li className="text-muted">Queued…</li>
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
              <Stat label="tables" value={report.stats.tables} />
              <Stat label="columns" value={report.stats.columns} />
              <Stat label="FKs" value={report.stats.foreign_keys} />
              <Stat label="indexes" value={report.stats.indexes} />
              <Stat label="enums" value={report.stats.enums} />
              <Stat label="views" value={report.stats.views} />
            </div>
            {report.usage.length === 0 && (
              <p className="mt-3 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-sm text-warn">
                There is no code analysis of the legacy: without it, it is unknown which
                module uses each table. Import and analyze the code in
                Analyze and analyze this database again.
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
                  Statements that are not modeled (
                  {report.ignored.reduce((n, i) => n + i.count, 0)} of{" "}
                  {report.stats.statements})
                </summary>
                <ul className="mt-1 space-y-0.5">
                  {report.ignored.map((i) => (
                    <li
                      key={i.kind}
                      className={i.unparsed ? "text-warn" : "text-muted"}
                    >
                      {i.kind} × {i.count}
                      {i.unparsed ? " (not understood)" : ""} ·{" "}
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
        description="Import: bring in the schema of a legacy database and review it. Edit: change its schema in a diagram (tables, columns, keys, FKs, indexes, enums); saving writes schema.sql and the SQL migration in databases/<name>/changes/, without touching any database. Also the tables of each internal service: they come from its vocabulary and saving writes <service>/rules/vocabulary.json. Migrate: per service, its connectors, which legacy tables (from one or more databases) fill its own and which column each field comes from; it is saved so the migration can be generated as many times as needed. Data: the tables of each service's database, live and read-only: develop, the one from the latest validation in the sandbox; production, the one on the project's server (or its service connector's)."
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
              No database yet: bring one in first in Import.
            </p>
          ) : (
            <>
              <div className="flex items-center gap-3 text-sm">
                <select
                  aria-label="Database"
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
                    <optgroup label="Databases">
                      {dbs.map((d) => (
                        <option key={d.name} value={d.name}>
                          {d.name} ({d.tables} tables)
                        </option>
                      ))}
                    </optgroup>
                  )}
                  {services.length > 0 && (
                    <optgroup label="Internal services">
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
                    {editService.rules_commit ? "rules approved" : "rules not approved"}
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
                <h2 className="pt-4 text-lg font-semibold">Split of each legacy database</h2>
                <p className="-mt-4 text-sm text-muted">
                  Which service owns each legacy table. It must be approved to
                  link and generate the migration of that database.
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
