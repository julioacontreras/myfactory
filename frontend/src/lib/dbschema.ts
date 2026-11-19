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
  return { ...base, tables: [...base.tables, ...extra] };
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
