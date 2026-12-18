// Data: the database tables of each service, read live and
// read-only, per environment: develop (default) = the one left by the latest
// validation in the sandbox; production = the deployed module's (over SSH,
// from ship) or its service connector's if it has one. On the left its tables; on the
// right, the structure of the chosen one and its rows, paged.
import { useCallback, useEffect, useMemo, useState } from "react";
import { useSearchParams } from "react-router";

import { api, type DataEnv, type Module } from "../../api/client";
import { Button, Card, ErrorText, inputClass } from "../ui";

type TableSummary = {
  id: string;
  schema: string;
  name: string;
  columns: number;
  rows_estimate: number;
};
type DataInfo = {
  connector: { name: string; url_hint: string };
  tables: TableSummary[];
  warnings: string[];
};
type Column = { name: string; type: string; nullable: boolean; default?: string | null };
type ForeignKey = { columns: string[]; ref_table: string; ref_columns: string[] };
type Structure = {
  columns: Column[];
  primary_key?: string[];
  foreign_keys?: ForeignKey[];
  comment?: string | null;
};
type RowsPage = {
  table: string;
  structure: Structure;
  rows: Record<string, unknown>[];
  total: number;
  limit: number;
  offset: number;
};

const PAGE = 50;

function cell(v: unknown): string {
  if (v === null || v === undefined) return "";
  if (typeof v === "object") return JSON.stringify(v);
  return String(v);
}

function count(n: number): string {
  return n < 0 ? "?" : n.toLocaleString("en");
}

export function ServiceData({
  projectId,
  modules,
  initialModule,
}: {
  projectId: string;
  modules: Module[];
  initialModule: string | null;
}) {
  const [module, setModule] = useState<string>(
    () =>
      (initialModule && modules.some((m) => m.name === initialModule)
        ? initialModule
        : modules[0]?.name) ?? "",
  );
  useEffect(() => {
    if (!module && modules[0]) setModule(modules[0].name);
  }, [module, modules]);
  const [params, setParams] = useSearchParams();
  const env: DataEnv = params.get("env") === "production" ? "production" : "develop";
  const setEnv = (e: DataEnv) =>
    setParams(
      (p) => {
        const n = new URLSearchParams(p);
        if (e === "develop") n.delete("env");
        else n.set("env", e);
        return n;
      },
      { replace: true },
    );
  const [info, setInfo] = useState<DataInfo | null>(null);
  const [table, setTable] = useState<string | null>(null);
  const [page, setPage] = useState<RowsPage | null>(null);
  const [offset, setOffset] = useState(0);
  const [loading, setLoading] = useState<"tables" | "rows" | null>(null);
  const [error, setError] = useState<string | null>(null);

  const loadInfo = useCallback(async () => {
    if (!module) return;
    setLoading("tables");
    setError(null);
    setInfo(null);
    setTable(null);
    setPage(null);
    try {
      const r = await api.getServiceData(projectId, module, env);
      setInfo(r.data as unknown as DataInfo);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setLoading(null);
    }
  }, [projectId, module, env]);
  useEffect(() => {
    loadInfo();
  }, [loadInfo]);

  const loadRows = useCallback(
    async (id: string, from: number) => {
      setLoading("rows");
      setError(null);
      try {
        const r = (await api.getServiceRows(projectId, module, env, id, PAGE, from)) as RowsPage;
        setPage(r);
        setOffset(from);
      } catch (e) {
        setError((e as Error).message);
      } finally {
        setLoading(null);
      }
    },
    [projectId, module, env],
  );

  const bySchema = useMemo(() => {
    const m = new Map<string, TableSummary[]>();
    for (const t of info?.tables ?? []) m.set(t.schema, [...(m.get(t.schema) ?? []), t]);
    return [...m.entries()].sort(([a], [b]) => a.localeCompare(b));
  }, [info]);

  const columns = page?.structure.columns.map((c) => c.name) ?? [];
  const pk = new Set(page?.structure.primary_key ?? []);
  const fkOf = (col: string) => page?.structure.foreign_keys?.find((f) => f.columns.includes(col));
  const last = page ? page.offset + page.rows.length : 0;

  if (modules.length === 0)
    return (
      <Card title="Data">
        <p className="text-sm text-muted">The project has no modules yet.</p>
      </Card>
    );
  return (
    <>
      <div className="flex flex-wrap items-center gap-3">
        <select
          aria-label="Service"
          className={`${inputClass} w-72 font-semibold`}
          value={module}
          onChange={(e) => setModule(e.target.value)}
        >
          {modules.map((m) => (
            <option key={m.id} value={m.name}>
              {m.name} ({m.kind})
            </option>
          ))}
        </select>
        <select
          aria-label="Environment"
          title="develop: the database from the latest validation (sandbox) · production: the server's"
          className={`${inputClass} w-40`}
          value={env}
          onChange={(e) => setEnv(e.target.value as DataEnv)}
        >
          <option value="develop">develop</option>
          <option value="production">production</option>
        </select>
        {info && (
          <span className="text-sm text-muted">
            <span className="font-mono">{info.connector.name}</span> ·{" "}
            <span className="font-mono">{info.connector.url_hint.replace("@", ":****@")}</span> · read-only
          </span>
        )}
        <Button className="ml-auto" variant="secondary" disabled={loading !== null} onClick={loadInfo}>
          {loading === "tables" ? "Reading…" : "Reload"}
        </Button>
      </div>
      <ErrorText error={error} />
      {info?.warnings.map((w) => (
        <p key={w} className="text-sm text-warn">
          {w}
        </p>
      ))}
      {info && (
        <div className="space-y-6">
          {info.tables.length === 0 ? (
            <Card>
              <p className="text-sm text-muted">
                The database has no tables: has the service started yet (it creates its own on startup)?
              </p>
            </Card>
          ) : (
            <select
              aria-label="Table"
              className={`${inputClass} w-full max-w-xl font-mono`}
              value={table ?? ""}
              onChange={(e) => {
                const id = e.target.value;
                if (!id) return;
                setTable(id);
                loadRows(id, 0);
              }}
            >
              <option value="" disabled>
                Choose a table ({info.tables.length})…
              </option>
              {bySchema.map(([schema, tables]) => (
                <optgroup key={schema} label={schema}>
                  {tables.map((t) => (
                    <option key={t.id} value={t.id}>
                      {t.name} · {count(t.rows_estimate)} rows · {t.columns} columns
                    </option>
                  ))}
                </optgroup>
              ))}
            </select>
          )}
          <div className="min-w-0 space-y-6">
            {!table && info.tables.length > 0 && (
              <Card>
                <p className="text-sm text-muted">Choose a table to see its structure and rows.</p>
              </Card>
            )}
            {table && page && page.table === table && (
              <Card
                title={`Rows (${count(page.total)})`}
                actions={
                  <div className="flex items-center gap-2 text-sm">
                    <span className="text-muted">
                      {page.rows.length === 0 ? "0" : `${page.offset + 1}–${last}`}
                    </span>
                    <Button
                      variant="secondary"
                      disabled={loading !== null || offset === 0}
                      onClick={() => loadRows(table, Math.max(0, offset - PAGE))}
                    >
                      ←
                    </Button>
                    <Button
                      variant="secondary"
                      disabled={
                        loading !== null ||
                        page.rows.length < PAGE ||
                        (page.total >= 0 && last >= page.total)
                      }
                      onClick={() => loadRows(table, offset + PAGE)}
                    >
                      →
                    </Button>
                  </div>
                }
              >
                {page.rows.length === 0 ? (
                  <p className="text-sm text-muted">No rows.</p>
                ) : (
                  <div className="max-h-[36rem] overflow-auto">
                    <table className="text-sm">
                      <thead className="sticky top-0 bg-surface text-left text-xs text-muted">
                        <tr>
                          {columns.map((c) => (
                            <th key={c} className="whitespace-nowrap px-2 py-1 font-mono">
                              {c}
                            </th>
                          ))}
                        </tr>
                      </thead>
                      <tbody>
                        {page.rows.map((r, i) => (
                          <tr key={i} className="border-t border-line/60">
                            {columns.map((c) => (
                              <td
                                key={c}
                                className={`max-w-xs truncate whitespace-nowrap px-2 py-1 font-mono ${
                                  r[c] === null ? "text-muted/60" : ""
                                }`}
                                title={cell(r[c])}
                              >
                                {r[c] === null ? "NULL" : cell(r[c])}
                              </td>
                            ))}
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </Card>
            )}
            {table && loading === "rows" && !page && <p className="text-sm text-muted">Reading…</p>}
          </div>
        </div>
      )}
      {/* The structure, below and full width. */}
      {info && table && page && page.table === table && (
        <Card title={`Structure of ${table}`}>
          {page.structure.comment && <p className="mb-2 text-sm text-muted">{page.structure.comment}</p>}
          <table className="w-full text-sm">
            <thead className="text-left text-xs text-muted">
              <tr>
                <th className="py-1">column</th>
                <th>type</th>
                <th>null</th>
                <th>default</th>
                <th>key</th>
              </tr>
            </thead>
            <tbody>
              {page.structure.columns.map((c) => {
                const fk = fkOf(c.name);
                return (
                  <tr key={c.name} className="border-t border-line/60">
                    <td className="py-1 font-mono">{c.name}</td>
                    <td className="font-mono text-muted">{c.type}</td>
                    <td>{c.nullable ? "yes" : "no"}</td>
                    <td className="font-mono text-xs text-muted">{c.default ?? ""}</td>
                    <td className="text-xs">
                      {pk.has(c.name) && <span className="mr-1 rounded bg-primary/15 px-1 text-primary">PK</span>}
                      {fk && (
                        <span className="font-mono text-muted">→ {fk.ref_table}</span>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </Card>
      )}
    </>
  );
}
