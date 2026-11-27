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
            reason: `propuesta de la ${t.suggestion.by === "ir" ? "IR" : "IA"}: ${t.suggestion.reason}`,
          }
        : t,
    ),
  };
}

/** Lo que devuelve «Linkar tablas» para un módulo (la parte que se usa aquí). */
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
 * Lleva al reparto las tablas que necesita un módulo según su IR. Las que no
 * tienen dueño pasan al módulo (sin guardar: la persona revisa y guarda). Las
 * que hoy son de otro servicio no cambian de dueño: quedan como propuesta
 * (`by: "ir"`) para aceptarla a mano. Las que ya son suyas no se tocan.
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
          reason: `propuesta de la IR: ${l.reason}`,
          // Sustituye a la propuesta de la IA: si siguiera pendiente,
          // «Aceptar todas» le quitaría la tabla al módulo.
          suggestion: { owner: links.module, reason: l.reason, by: "ir" },
        };
      }
      return {
        ...t,
        suggestion: {
          owner: links.module,
          reason: `${l.reason} (hoy es de ${t.owner})`,
          by: "ir",
        },
      };
    }),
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

// --- Enlace de la BD legacy con las de los servicios (en Postgres) ---------
// Para cada tabla legacy, el término (la tabla destino) de su módulo (la BD
// destino) y, por columna, el atributo (la columna destino). Lo propone un
// análisis aparte (`kind: database_link`: sin IA lo que se sabe, la IA el
// resto); la persona lo corrige y lo guarda.

export const LINK_VERSION = "2";

export type LinkBy = "regla" | "ia" | "usuario";
export type ColumnLink = {
  legacy_column: string;
  attribute: string;
  by: LinkBy | string;
  reason?: string;
};
export type TableLink = {
  /** La BD legacy; vacía en el enlace de una sola BD (la del contexto). */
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
  /** De dónde salió el dueño de cada tabla: el reparto guardado o el propuesto. */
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
  regla: { label: "regla", style: "bg-muted/40 text-muted" },
  ia: { label: "IA", style: "bg-primary/15 text-primary" },
  usuario: { label: "tú", style: "bg-ok/15 text-ok" },
};

/** Etiqueta de quién puso un enlace. */
export function linkByLabel(by: string): { label: string; style: string } {
  return LINK_BY_LABEL[by] ?? { label: by, style: "bg-muted/40 text-muted" };
}

/** Ruta del análisis de enlace de una base de datos (`databases/<n>/link`). */
export const linkPath = (dbPath: string) => `${dbPath}/link`;

/** El enlace con el que se empieza: el guardado o, si no hay, la propuesta. */
export function initialLink(report: LinkReport | null, saved: Link | null): Link {
  return saved ?? report?.proposal ?? { version: LINK_VERSION, tables: [], unlinked: [] };
}

/**
 * Pone (o quita, con `term` nulo) el término de una tabla legacy. Si cambia
 * de término, sus columnas se vacían: eran atributos del otro.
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
          reason: "sin término (lo quitaste tú)",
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
 * Pone (o quita, con `attribute` nulo) el atributo de una columna legacy.
 * Una columna da un solo atributo y un atributo sale de una sola columna.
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

/** Las tablas enlazadas por módulo (la BD destino), en orden. */
export function linksByModule(link: Link): [string, TableLink[]][] {
  const by = new Map<string, TableLink[]>();
  for (const t of link.tables) {
    const list = by.get(t.module) ?? [];
    list.push(t);
    by.set(t.module, list);
  }
  return [...by.entries()].sort(([a], [b]) => a.localeCompare(b));
}

/** Términos que ya salen de otra tabla del mismo módulo. */
export function takenTerms(link: Link, module: string, except: string): Set<string> {
  return new Set(
    link.tables
      .filter((t) => t.module === module && t.legacy_table !== except)
      .map((t) => t.term),
  );
}

// --- Migración por servicio -------------------------------------------------
// Un servicio recibe tablas de una o varias BD legacy: cada fila lleva su
// `legacy_db`. Es lo que devuelve GET /migration/{módulo}.

export type LegacyColumn = { name: string; data_type: string };
export type LegacyTable = { id: string; columns: LegacyColumn[] };
export type LegacyDb = {
  name: string;
  source: string;
  /** `usuario@host:puerto/bd` del conector legacy, si lo hay. */
  connector: string | null;
  /** Si su reparto está aprobado (hace falta para generar la migración). */
  approved: boolean;
  tables: LegacyTable[];
  /** Las tablas que el reparto de esta BD da al servicio. */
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

/** La tabla legacy `db.tabla` de las BD de un servicio. */
export function legacyTable(dbs: LegacyDb[], db: string, table: string): LegacyTable | undefined {
  return dbs.find((d) => d.name === db)?.tables.find((t) => t.id === table);
}

function norm(s: string): string {
  return s.replace(/[^\p{L}\p{N}]/gu, "").toLowerCase();
}

/**
 * Columnas que se enlazan solas al emparejar una tabla con un término (como
 * `seed_columns` en Rust): la que dice el vocabulario o la del mismo nombre
 * (`<atributo>_id` para un `ref`).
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
      reason: byVocabulary ? "lo dice el vocabulario" : "mismo nombre",
    });
  }
  return out;
}

/**
 * Empareja (o, con `term` nulo, suelta) la tabla `db.tabla` con un término
 * del servicio. Un término sale de una sola tabla: si ya salía de otra, esa
 * se suelta. Las columnas se proponen por nombre.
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
 * Empareja (o suelta, con `attribute` nulo) la columna legacy de `db.tabla`
 * con un atributo. Una columna da un atributo y un atributo sale de una columna.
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
 * Lo que la IA (el análisis de enlace de cada BD) propone para el servicio y
 * aún no está: tablas de cualquier BD con un término libre.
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
 * Un problema del enlace de un servicio, con dónde está para poder llevar a
 * arreglarlo: la tabla legacy y, si es de un campo, su columna o atributo.
 */
export type LinkIssue = {
  db: string;
  table: string;
  column?: string;
  attribute?: string;
  /** Qué pasa, sin la tabla (la dice `db`/`table`). */
  message: string;
  /** Cómo se arregla. */
  fix: string;
};

/**
 * Los problemas del enlace (como `check_multi` en Rust, que los da en texto
 * sobre el enlace guardado), sobre el enlace que se está editando.
 */
export function linkIssues(mig: ModuleMigration, link: Link): LinkIssue[] {
  const out: LinkIssue[] = [];
  const seen = new Set<string>();
  const byTerm = new Map<string, TableLink[]>();
  for (const l of link.tables) {
    const db = l.legacy_db ?? "";
    const at = { db, table: l.legacy_table };
    const key = `${db}|${l.legacy_table}`;
    if (seen.has(key)) out.push({ ...at, message: "está enlazada dos veces", fix: "Quita una de las dos en Tablas." });
    seen.add(key);
    const database = mig.databases.find((d) => d.name === db);
    const table = database?.tables.find((t) => t.id === l.legacy_table);
    if (!database)
      out.push({ ...at, message: `la base de datos ${db} ya no está`, fix: "Quita la tabla del enlace en Tablas." });
    else if (!table)
      out.push({ ...at, message: `ya no está en el schema de ${db}`, fix: "Quita la tabla del enlace en Tablas." });
    const term = mig.target.terms.find((t) => t.id === l.term);
    if (!term) {
      out.push({
        ...at,
        message: `su tabla del servicio (${l.term}) ya no existe en ${mig.module}`,
        fix: "Elige otra tabla del servicio en Campos.",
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
          message: `la columna ${c.legacy_column} ya no existe`,
          fix: "Suelta el par (✕) en Campos.",
        });
      if (!term.attributes.some((a) => a.id === c.attribute))
        out.push({
          ...at,
          column: c.legacy_column,
          attribute: c.attribute,
          message: `${c.legacy_column} va a ${c.attribute}, que no es un campo de ${mig.module}.${l.term}`,
          fix: `Suelta el par (✕) y empareja ${c.legacy_column} con un campo de ${l.term}.`,
        });
      if (cols.has(c.legacy_column))
        out.push({
          ...at,
          column: c.legacy_column,
          message: `la columna ${c.legacy_column} está dos veces`,
          fix: "Suelta uno de los pares (✕) en Campos.",
        });
      if (attrs.has(c.attribute))
        out.push({
          ...at,
          attribute: c.attribute,
          message: `el campo ${l.term}.${c.attribute} sale de dos columnas`,
          fix: "Suelta uno de los pares (✕) en Campos.",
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
        message: `${mig.module}.${term} sale de varias tablas (${names}); solo puede salir de una`,
        fix: "Deja solo una de ellas enlazada con esa tabla del servicio en Tablas.",
      });
  }
  return out;
}
