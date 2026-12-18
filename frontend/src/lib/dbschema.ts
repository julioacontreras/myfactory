// Logic for the Database page (no React): the report of a database analysis
// (`kind: database`) and the split of its tables by module.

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
  /** AI proposal for an uncertain table; it is not applied automatically. */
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
  owned: { label: "Owned", style: "bg-ok/15 text-ok" },
  read_only: { label: "Read only", style: "bg-violet/20 text-[#c4a1ff]" },
  inherited: { label: "Via FK", style: "bg-violet/20 text-[#c4a1ff]" },
  shared: { label: "Shared", style: "bg-warn/15 text-warn" },
  unowned: { label: "No owner", style: "bg-danger/15 text-danger" },
  manual: { label: "Decided", style: "bg-ok/15 text-ok" },
};

/** The split editing starts from: the saved one or, if there is none, the proposed one. */
export function initialSplit(
  report: DbReport,
  saved: Split | null | undefined,
): Split {
  const base = saved ?? report.proposal;
  // New tables in the schema (not there when it was saved) come in with the proposal.
  const have = new Set(base.tables.map((t) => t.table));
  const extra = report.proposal.tables.filter((t) => !have.has(t.table));
  // The AI proposals from the last analysis, also on top of the saved split.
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

/** The AI proposes a different owner from the table's current one. */
export function hasPendingSuggestion(t: TableSplit): boolean {
  return !!t.suggestion && t.suggestion.owner !== t.owner;
}

/** Accepts the AI proposal for one table (or for all of them, without `table`). */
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
            reason: `proposed by the ${t.suggestion.by === "ir" ? "IR" : "AI"}: ${t.suggestion.reason}`,
          }
        : t,
    ),
  };
}

/** What "Link tables" returns for a module (the part used here). */
export type ModuleTableLinks = {
  module: string;
  tables: {
    table: string;
    role: "own" | "read" | "child";
    reason: string;
    current_owner?: string | null;
  }[];
};

/**
 * Brings into the split the tables a module needs according to its IR. Tables
 * with no owner go to the module (unsaved: the user reviews and saves). Tables
 * that currently belong to another service keep their owner: they stay as a
 * proposal (`by: "ir"`) to be accepted by hand. Tables it already owns are left alone.
 */
export function applyLink(split: Split, links: ModuleTableLinks): Split {
  const byTable = new Map(links.tables.map((l) => [l.table, l]));
  return {
    ...split,
    tables: split.tables.map((t): TableSplit => {
      const l = byTable.get(t.table);
      if (!l || t.owner === links.module) return t;
      if (!t.owner) {
        return {
          ...t,
          owner: links.module,
          status: "manual",
          reason: `proposed by the IR: ${l.reason}`,
          // Replaces the AI proposal: if it stayed pending,
          // "Accept all" would take the table away from the module.
          suggestion: { owner: links.module, reason: l.reason, by: "ir" },
        };
      }
      return {
        ...t,
        suggestion: {
          owner: links.module,
          reason: `${l.reason} (currently owned by ${t.owner})`,
          by: "ir",
        },
      };
    }),
  };
}

/** Changes a table's owner: it is marked as decided by the user. */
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
            reason: owner ? `assigned to ${owner}` : t.reason,
          }
        : t,
    ),
  };
}

/** FKs between tables with different owners (same as myfactory-dbschema). */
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

/** What is left to decide: tables with no owner and shared tables. */
export function pending(split: Split): { unowned: number; shared: number } {
  return {
    unowned: split.tables.filter((t) => !t.owner).length,
    shared: split.tables.filter((t) => t.status === "shared").length,
  };
}

/** Tables per owning module. */
export function byOwner(split: Split): Record<string, number> {
  const out: Record<string, number> = {};
  for (const t of split.tables) {
    const k = t.owner ?? "";
    out[k] = (out[k] ?? 0) + 1;
  }
  return out;
}

// Comparison of two databases (`SchemaDiff` from myfactory-dbschema).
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

/** A column on one line: `varchar(20) NOT NULL DEFAULT ''`. */
export function columnText(c: Column): string {
  return [
    c.type,
    c.nullable ? "" : "NOT NULL",
    c.default ? `DEFAULT ${c.default}` : "",
  ]
    .filter(Boolean)
    .join(" ");
}

/** The changes to an existing table, as `+`/`-`/`~` lines. */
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

// Checking the split against each service's IR.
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

/** Issues per table (excluding informational ones): `{table: {errors, warnings}}`. */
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

// --- Link from the legacy DB to the services' DBs (in Postgres) -------------
// For each legacy table, the term (target table) in its module (target DB)
// and, per column, the attribute (target column). A separate analysis proposes
// it (`kind: database_link`: what is known without AI, the AI does the rest);
// the user corrects and saves it.

export const LINK_VERSION = "2";

export type LinkBy = "regla" | "ia" | "usuario";
export type ColumnLink = {
  legacy_column: string;
  attribute: string;
  by: LinkBy | string;
  reason?: string;
};
export type TableLink = {
  /** The legacy DB; empty in a single-DB link (the one in context). */
  legacy_db?: string;
  legacy_table: string;
  module: string;
  term: string;
  by: LinkBy | string;
  confidence: "high" | "medium" | "low";
  reason?: string;
  columns?: ColumnLink[];
};
export type Unlinked = {
  legacy_db?: string;
  legacy_table: string;
  module?: string | null;
  reason: string;
};
export type Link = { version: string; tables: TableLink[]; unlinked?: Unlinked[] };

export type TargetAttribute = { id: string; type: string; column?: string | null };
export type TargetTerm = {
  id: string;
  name: string;
  table?: string | null;
  attributes: TargetAttribute[];
};
export type Target = { module: string; terms: TargetTerm[] };

export type LinkReport = {
  kind: "database_link";
  database: string;
  root: string;
  commit: string;
  /** Where each table's owner came from: the saved split or the proposed one. */
  split_source: "saved" | "proposal";
  targets: Target[];
  proposal: Link;
  problems: string[];
  warnings: string[];
  stats: {
    tables: number;
    linked: number;
    unlinked: number;
    columns: number;
    by_rule: number;
    ai_links: number;
  };
};

export const LINK_BY_LABEL: Record<string, { label: string; style: string }> = {
  regla: { label: "rule", style: "bg-muted/40 text-muted" },
  ia: { label: "AI", style: "bg-primary/15 text-primary" },
  usuario: { label: "you", style: "bg-ok/15 text-ok" },
};

/** Label for who set a link. */
export function linkByLabel(by: string): { label: string; style: string } {
  return LINK_BY_LABEL[by] ?? { label: by, style: "bg-muted/40 text-muted" };
}

/** Path of a database's link analysis (`databases/<n>/link`). */
export const linkPath = (dbPath: string) => `${dbPath}/link`;

/** The link to start from: the saved one or, if there is none, the proposal. */
export function initialLink(report: LinkReport | null, saved: Link | null): Link {
  return saved ?? report?.proposal ?? { version: LINK_VERSION, tables: [], unlinked: [] };
}

/**
 * Sets (or clears, with a null `term`) the term of a legacy table. If the term
 * changes, its columns are emptied: they were attributes of the other one.
 */
export function setTableTerm(
  link: Link,
  table: string,
  module: string | null,
  term: string | null,
): Link {
  const current = link.tables.find((t) => t.legacy_table === table);
  const others = link.tables.filter((t) => t.legacy_table !== table);
  const unlinked = (link.unlinked ?? []).filter((u) => u.legacy_table !== table);
  if (!module || !term) {
    return {
      ...link,
      tables: others,
      unlinked: [
        ...unlinked,
        {
          legacy_table: table,
          module: module ?? current?.module ?? null,
          reason: "no term (you removed it)",
        },
      ].sort((a, b) => a.legacy_table.localeCompare(b.legacy_table)),
    };
  }
  const same = current && current.module === module && current.term === term;
  const next: TableLink = {
    legacy_table: table,
    module,
    term,
    by: same ? current.by : "usuario",
    confidence: same ? current.confidence : "high",
    reason: same ? current.reason : "",
    columns: same ? current.columns : [],
  };
  return {
    ...link,
    tables: [...others, next].sort(
      (a, b) =>
        a.module.localeCompare(b.module) ||
        a.legacy_table.localeCompare(b.legacy_table),
    ),
    unlinked,
  };
}

/**
 * Sets (or clears, with a null `attribute`) the attribute of a legacy column.
 * A column feeds a single attribute and an attribute comes from a single column.
 */
export function setColumnAttribute(
  link: Link,
  table: string,
  column: string,
  attribute: string | null,
): Link {
  return {
    ...link,
    tables: link.tables.map((t) => {
      if (t.legacy_table !== table) return t;
      const columns = (t.columns ?? []).filter(
        (c) => c.legacy_column !== column && c.attribute !== attribute,
      );
      if (attribute)
        columns.push({ legacy_column: column, attribute, by: "usuario" });
      return { ...t, columns };
    }),
  };
}

/** The linked tables per module (the target DB), in order. */
export function linksByModule(link: Link): [string, TableLink[]][] {
  const by = new Map<string, TableLink[]>();
  for (const t of link.tables) {
    const list = by.get(t.module) ?? [];
    list.push(t);
    by.set(t.module, list);
  }
  return [...by.entries()].sort(([a], [b]) => a.localeCompare(b));
}

/** Terms that already come from another table of the same module. */
export function takenTerms(link: Link, module: string, except: string): Set<string> {
  return new Set(
    link.tables
      .filter((t) => t.module === module && t.legacy_table !== except)
      .map((t) => t.term),
  );
}

// --- Migration per service ---------------------------------------------------
// A service receives tables from one or more legacy DBs: each row carries its
// `legacy_db`. This is what GET /migration/{module} returns.

export type LegacyColumn = { name: string; data_type: string };
export type LegacyTable = { id: string; columns: LegacyColumn[] };
export type LegacyDb = {
  name: string;
  source: string;
  /** `user@host:port/db` of the legacy connector, if any. */
  connector: string | null;
  /** Whether its split is approved (needed to generate the migration). */
  approved: boolean;
  tables: LegacyTable[];
  /** The tables this DB's split gives to the service. */
  owned: string[];
};
export type ModuleMigration = {
  module: string;
  link: Link;
  target: Target;
  databases: LegacyDb[];
  problems: string[];
};

const same = (t: { legacy_db?: string; legacy_table: string }, db: string, table: string) =>
  (t.legacy_db ?? "") === db && t.legacy_table === table;

/** The legacy table `db.table` among a service's DBs. */
export function legacyTable(dbs: LegacyDb[], db: string, table: string): LegacyTable | undefined {
  return dbs.find((d) => d.name === db)?.tables.find((t) => t.id === table);
}

function norm(s: string): string {
  return s.replace(/[^\p{L}\p{N}]/gu, "").toLowerCase();
}

/**
 * Columns that link automatically when a table is paired with a term (like
 * `seed_columns` in Rust): the one the vocabulary names or the one with the
 * same name (`<attribute>_id` for a `ref`).
 */
export function seedColumns(table: LegacyTable, term: TargetTerm): ColumnLink[] {
  const used = new Set<string>();
  const out: ColumnLink[] = [];
  for (const a of term.attributes) {
    const byVocabulary =
      a.column && table.columns.some((c) => c.name === a.column) ? a.column : null;
    const wanted = a.type === "ref" ? [norm(`${a.id}_id`), norm(a.id)] : [norm(a.id)];
    const byName =
      wanted
        .map((w) => table.columns.find((c) => norm(c.name) === w)?.name)
        .find(Boolean) ?? null;
    const column = byVocabulary ?? byName;
    if (!column || used.has(column)) continue;
    used.add(column);
    out.push({
      legacy_column: column,
      attribute: a.id,
      by: "regla",
      reason: byVocabulary ? "per the vocabulary" : "same name",
    });
  }
  return out;
}

/**
 * Pairs (or, with a null `term`, unpairs) the table `db.table` with a term of
 * the service. A term comes from a single table: if it already came from
 * another one, that one is unpaired. Columns are proposed by name.
 */
export function setModuleTable(
  mig: ModuleMigration,
  link: Link,
  db: string,
  table: string,
  term: string | null,
): Link {
  const current = link.tables.find((t) => same(t, db, table));
  let tables = link.tables.filter((t) => !same(t, db, table));
  if (term) {
    tables = tables.filter((t) => t.term !== term);
    const keep = current && current.term === term;
    const legacy = legacyTable(mig.databases, db, table);
    const target = mig.target.terms.find((t) => t.id === term);
    tables.push(
      keep
        ? current
        : {
            legacy_db: db,
            legacy_table: table,
            module: mig.module,
            term,
            by: "usuario",
            confidence: "high",
            reason: "",
            columns: legacy && target ? seedColumns(legacy, target) : [],
          },
    );
  }
  tables.sort(
    (a, b) =>
      (a.legacy_db ?? "").localeCompare(b.legacy_db ?? "") ||
      a.legacy_table.localeCompare(b.legacy_table),
  );
  return { ...link, version: LINK_VERSION, tables };
}

/**
 * Pairs (or unpairs, with a null `attribute`) the legacy column of `db.table`
 * with an attribute. A column feeds one attribute and an attribute comes from one column.
 */
export function setModuleColumn(
  link: Link,
  db: string,
  table: string,
  column: string,
  attribute: string | null,
): Link {
  return {
    ...link,
    tables: link.tables.map((t) => {
      if (!same(t, db, table)) return t;
      const columns = (t.columns ?? []).filter(
        (c) => c.legacy_column !== column && (attribute === null || c.attribute !== attribute),
      );
      if (attribute) columns.push({ legacy_column: column, attribute, by: "usuario" });
      return { ...t, columns };
    }),
  };
}

/**
 * What the AI (each DB's link analysis) proposes for the service that is not
 * there yet: tables from any DB with a free term.
 */
export function moduleSuggestions(
  mig: ModuleMigration,
  link: Link,
  reports: LinkReport[],
): TableLink[] {
  const taken = new Set(link.tables.map((t) => t.term));
  const out: TableLink[] = [];
  for (const r of reports) {
    for (const t of r.proposal.tables) {
      if (t.module !== mig.module || taken.has(t.term)) continue;
      if (link.tables.some((x) => same(x, r.database, t.legacy_table))) continue;
      out.push({ ...t, legacy_db: r.database });
      taken.add(t.term);
    }
  }
  return out;
}

/**
 * A problem in a service's link, with where it is so the user can be taken to
 * fix it: the legacy table and, if it is about a field, its column or attribute.
 */
export type LinkIssue = {
  db: string;
  table: string;
  column?: string;
  attribute?: string;
  /** What is wrong, without the table (given by `db`/`table`). */
  message: string;
  /** How to fix it. */
  fix: string;
};

/**
 * The link's problems (like `check_multi` in Rust, which reports them as text
 * on the saved link), computed on the link being edited.
 */
export function linkIssues(mig: ModuleMigration, link: Link): LinkIssue[] {
  const out: LinkIssue[] = [];
  const seen = new Set<string>();
  const byTerm = new Map<string, TableLink[]>();
  for (const l of link.tables) {
    const db = l.legacy_db ?? "";
    const at = { db, table: l.legacy_table };
    const key = `${db}|${l.legacy_table}`;
    if (seen.has(key)) out.push({ ...at, message: "is linked twice", fix: "Remove one of them in Tables." });
    seen.add(key);
    const database = mig.databases.find((d) => d.name === db);
    const table = database?.tables.find((t) => t.id === l.legacy_table);
    if (!database)
      out.push({ ...at, message: `the database ${db} is gone`, fix: "Remove the table from the link in Tables." });
    else if (!table)
      out.push({ ...at, message: `is no longer in the schema of ${db}`, fix: "Remove the table from the link in Tables." });
    const term = mig.target.terms.find((t) => t.id === l.term);
    if (!term) {
      out.push({
        ...at,
        message: `its service table (${l.term}) no longer exists in ${mig.module}`,
        fix: "Pick another service table in Fields.",
      });
      continue;
    }
    byTerm.set(l.term, [...(byTerm.get(l.term) ?? []), l]);
    const cols = new Set<string>();
    const attrs = new Set<string>();
    for (const c of l.columns ?? []) {
      if (table && !table.columns.some((x) => x.name === c.legacy_column))
        out.push({
          ...at,
          column: c.legacy_column,
          attribute: c.attribute,
          message: `the column ${c.legacy_column} no longer exists`,
          fix: "Remove the pair (✕) in Fields.",
        });
      if (!term.attributes.some((a) => a.id === c.attribute))
        out.push({
          ...at,
          column: c.legacy_column,
          attribute: c.attribute,
          message: `${c.legacy_column} maps to ${c.attribute}, which is not a field of ${mig.module}.${l.term}`,
          fix: `Remove the pair (✕) and pair ${c.legacy_column} with a field of ${l.term}.`,
        });
      if (cols.has(c.legacy_column))
        out.push({
          ...at,
          column: c.legacy_column,
          message: `the column ${c.legacy_column} appears twice`,
          fix: "Remove one of the pairs (✕) in Fields.",
        });
      if (attrs.has(c.attribute))
        out.push({
          ...at,
          attribute: c.attribute,
          message: `the field ${l.term}.${c.attribute} comes from two columns`,
          fix: "Remove one of the pairs (✕) in Fields.",
        });
      cols.add(c.legacy_column);
      attrs.add(c.attribute);
    }
  }
  for (const [term, tables] of byTerm) {
    if (tables.length < 2) continue;
    const names = tables.map((t) => `${t.legacy_db ?? ""}.${t.legacy_table}`).join(", ");
    for (const t of tables)
      out.push({
        db: t.legacy_db ?? "",
        table: t.legacy_table,
        message: `${mig.module}.${term} comes from several tables (${names}); it can only come from one`,
        fix: "Keep only one of them linked to that service table in Tables.",

      });
  }
  return out;
}
