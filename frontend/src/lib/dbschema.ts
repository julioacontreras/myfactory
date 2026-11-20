// Lógica de la página Base de datos (sin React): el informe de un análisis
// de base de datos (`kind: database`) y el reparto de sus tablas por módulo.

export type Column = {
  name: string;
  type: string;
  nullable: boolean;
  default?: string;
  comment?: string;
};
export type ForeignKey = {
  name?: string;
  columns: string[];
  ref_table: string;
  ref_columns?: string[];
  on_delete?: string;
};
export type Index = { name?: string; columns: string[]; unique?: boolean };
export type Table = {
  schema: string;
  name: string;
  columns: Column[];
  primary_key?: string[];
  uniques?: string[][];
  foreign_keys?: ForeignKey[];
  indexes?: Index[];
  checks?: string[];
  comment?: string;
};
export type Schema = {
  version: string;
  tables: Table[];
  enums?: { schema: string; name: string; values: string[] }[];
  views?: {
    schema: string;
    name: string;
    materialized?: boolean;
    reads?: string[];
  }[];
  sequences?: string[];
};

export type Status =
  "owned" | "read_only" | "shared" | "inherited" | "unowned" | "manual";
export type TableSplit = {
  table: string;
  owner?: string | null;
  status: Status;
  confidence: "high" | "medium" | "low";
  reason: string;
  usage?: Record<string, { reads: number; writes: number }>;
  /** Propuesta de la IA para una tabla dudosa; no se aplica sola. */
  suggestion?: { owner: string; reason: string; by: string } | null;
};
export type CrossFk = {
  table: string;
  columns: string[];
  ref_table: string;
  from_module: string;
  to_module: string;
};
export type Split = {
  version: string;
  tables: TableSplit[];
  cross_fks?: CrossFk[];
  unmatched?: string[];
};

export type DbReport = {
  kind: "database";
  database: string;
  root: string;
  commit: string;
  stats: {
    statements: number;
    tables: number;
    columns: number;
    foreign_keys: number;
    indexes: number;
    enums: number;
    views: number;
    sequences: number;
  };
  ignored: { kind: string; count: number; sample: string; unparsed: boolean }[];
  warnings: string[];
  schema: Schema;
  usage: {
    module: string;
    source_path: string;
    created: boolean;
    accesses: number;
  }[];
  proposal: Split;
  proposal_stats: Record<string, number>;
  saved_split?: Split | null;
};

export const DB_NAME = /^[a-z][a-z0-9-]{0,39}$/;

export const tableId = (t: Table) => `${t.schema}.${t.name}`;

export const STATUS_LABEL: Record<Status, { label: string; style: string }> = {
  owned: { label: "Con dueño", style: "bg-ok/15 text-ok" },
  read_only: { label: "Solo lectura", style: "bg-violet/20 text-[#c4a1ff]" },
  inherited: { label: "Por FK", style: "bg-violet/20 text-[#c4a1ff]" },
  shared: { label: "Compartida", style: "bg-warn/15 text-warn" },
  unowned: { label: "Sin dueño", style: "bg-danger/15 text-danger" },
  manual: { label: "Decidida", style: "bg-ok/15 text-ok" },
};

/** El reparto con el que se empieza a editar: el guardado o, si no hay, el propuesto. */
export function initialSplit(
  report: DbReport,
  saved: Split | null | undefined,
): Split {
  const base = saved ?? report.proposal;
  // Las tablas nuevas del schema (no estaban al guardar) entran con la propuesta.
  const have = new Set(base.tables.map((t) => t.table));
  const extra = report.proposal.tables.filter((t) => !have.has(t.table));
  // Las propuestas de la IA del último análisis, también sobre lo guardado.
  const ai = new Map(
    report.proposal.tables
      .filter((t) => t.suggestion)
      .map((t) => [t.table, t.suggestion]),
  );
  const tables = base.tables.map((t) =>
    !t.suggestion && ai.has(t.table)
      ? { ...t, suggestion: ai.get(t.table) }
      : t,
  );
  return { ...base, tables: [...tables, ...extra] };
}

/** La IA propone un dueño distinto del que tiene la tabla. */
export function hasPendingSuggestion(t: TableSplit): boolean {
  return !!t.suggestion && t.suggestion.owner !== t.owner;
}

/** Acepta la propuesta de la IA de una tabla (o de todas, sin `table`). */
export function acceptSuggestion(split: Split, table?: string): Split {
  return {
    ...split,
    tables: split.tables.map((t) =>
      (table === undefined || t.table === table) &&
      t.suggestion &&
      hasPendingSuggestion(t)
        ? {
            ...t,
            owner: t.suggestion.owner,
            status: "manual",
            reason: `propuesta de la IA: ${t.suggestion.reason}`,
          }
        : t,
    ),
  };
}

/** Cambia el dueño de una tabla: queda como decidida por la persona. */
export function setOwner(
  split: Split,
  table: string,
  owner: string | null,
): Split {
  return {
    ...split,
    tables: split.tables.map((t) =>
      t.table === table
        ? {
            ...t,
            owner,
            status: owner ? "manual" : "unowned",
            reason: owner ? `asignada a ${owner}` : t.reason,
          }
        : t,
    ),
  };
}

/** FKs entre tablas de dueños distintos (igual que myfactory-dbschema). */
export function crossFks(schema: Schema, split: Split): CrossFk[] {
  const owner = new Map(split.tables.map((t) => [t.table, t.owner ?? null]));
  const out: CrossFk[] = [];
  for (const t of schema.tables) {
    const from = owner.get(tableId(t));
    if (!from) continue;
    for (const fk of t.foreign_keys ?? []) {
      const to = owner.get(fk.ref_table);
      if (to && to !== from)
        out.push({
          table: tableId(t),
          columns: fk.columns,
          ref_table: fk.ref_table,
          from_module: from,
          to_module: to,
        });
    }
  }
  return out;
}

/** Lo que falta decidir: sin dueño y compartidas. */
export function pending(split: Split): { unowned: number; shared: number } {
  return {
    unowned: split.tables.filter((t) => !t.owner).length,
    shared: split.tables.filter((t) => t.status === "shared").length,
  };
}

/** Tablas por módulo dueño. */
export function byOwner(split: Split): Record<string, number> {
  const out: Record<string, number> = {};
  for (const t of split.tables) {
    const k = t.owner ?? "";
    out[k] = (out[k] ?? 0) + 1;
  }
  return out;
}

// Comparación de dos bases de datos (`SchemaDiff` de myfactory-dbschema).
export type ColumnChange = { name: string; from: Column; to: Column };
export type TableDiff = {
  table: string;
  columns_added: Column[];
  columns_removed: Column[];
  columns_changed: ColumnChange[];
  primary_key?: { from: string[]; to: string[] };
  foreign_keys_added: ForeignKey[];
  foreign_keys_removed: ForeignKey[];
  uniques_added: string[][];
  uniques_removed: string[][];
  indexes_added: Index[];
  indexes_removed: Index[];
  checks_added: string[];
  checks_removed: string[];
};
export type SchemaDiff = {
  tables_added: string[];
  tables_removed: string[];
  tables_changed: TableDiff[];
  enums_added: string[];
  enums_removed: string[];
  enums_changed: {
    enum: string;
    values_added: string[];
    values_removed: string[];
  }[];
  views_added: string[];
  views_removed: string[];
};

/** Columna en una línea: `varchar(20) NOT NULL DEFAULT ''`. */
export function columnText(c: Column): string {
  return [
    c.type,
    c.nullable ? "" : "NOT NULL",
    c.default ? `DEFAULT ${c.default}` : "",
  ]
    .filter(Boolean)
    .join(" ");
}

/** Los cambios de una tabla que ya estaba, como líneas `+`/`-`/`~`. */
export function tableChanges(
  t: TableDiff,
): { sign: "+" | "-" | "~"; text: string }[] {
  const out: { sign: "+" | "-" | "~"; text: string }[] = [];
  for (const c of t.columns_added)
    out.push({ sign: "+", text: `${c.name} ${columnText(c)}` });
  for (const c of t.columns_removed)
    out.push({ sign: "-", text: `${c.name} ${columnText(c)}` });
  for (const c of t.columns_changed)
    out.push({
      sign: "~",
      text: `${c.name}: ${columnText(c.from)} → ${columnText(c.to)}`,
    });
  if (t.primary_key)
    out.push({
      sign: "~",
      text: `PRIMARY KEY (${t.primary_key.from.join(", ")}) → (${t.primary_key.to.join(", ")})`,
    });
  const fk = (f: ForeignKey) => `FK (${f.columns.join(", ")}) → ${f.ref_table}`;
  for (const f of t.foreign_keys_added) out.push({ sign: "+", text: fk(f) });
  for (const f of t.foreign_keys_removed) out.push({ sign: "-", text: fk(f) });
  for (const u of t.uniques_added)
    out.push({ sign: "+", text: `UNIQUE (${u.join(", ")})` });
  for (const u of t.uniques_removed)
    out.push({ sign: "-", text: `UNIQUE (${u.join(", ")})` });
  const ix = (i: Index) =>
    `${i.unique ? "UNIQUE " : ""}INDEX ${i.name ?? ""} (${i.columns.join(", ")})`.replace(
      "  ",
      " ",
    );
  for (const i of t.indexes_added) out.push({ sign: "+", text: ix(i) });
  for (const i of t.indexes_removed) out.push({ sign: "-", text: ix(i) });
  for (const c of t.checks_added) out.push({ sign: "+", text: `CHECK (${c})` });
  for (const c of t.checks_removed)
    out.push({ sign: "-", text: `CHECK (${c})` });
  return out;
}

export function diffIsEmpty(d: SchemaDiff): boolean {
  return (
    d.tables_added.length +
      d.tables_removed.length +
      d.tables_changed.length +
      d.enums_added.length +
      d.enums_removed.length +
      d.enums_changed.length +
      d.views_added.length +
      d.views_removed.length ===
    0
  );
}

// Verificación del reparto con la IR de cada servicio.
export type SplitIssue = {
  severity: "error" | "warning" | "info";
  kind: string;
  module: string;
  table?: string;
  term?: string;
  column?: string;
  message: string;
};
export type ModuleCheck = {
  module: string;
  owned: string[];
  reads: string[];
  writes: string[];
  terms: number;
  has_ir: boolean;
  errors: number;
  warnings: number;
};
export type SplitCheck = {
  modules: ModuleCheck[];
  issues: SplitIssue[];
  errors: number;
  warnings: number;
};

/** Incidencias por tabla (sin las informativas): `{tabla: {errors, warnings}}`. */
export function issuesByTable(
  check: SplitCheck,
): Record<string, { errors: number; warnings: number }> {
  const out: Record<string, { errors: number; warnings: number }> = {};
  for (const i of check.issues) {
    if (!i.table || i.severity === "info") continue;
    const c = (out[i.table] ??= { errors: 0, warnings: 0 });
    if (i.severity === "error") c.errors++;
    else c.warnings++;
  }
  return out;
}
