// Lógica del editor del schema (pestaña Edit de Database), sin React.
//
// - Las operaciones de edición sobre un `Schema` (dbschema/v1): cada una
//   mantiene coherentes las referencias (renombrar una columna cambia la PK,
//   los índices y las FKs que la usan; borrar una tabla quita las FKs que
//   apuntan a ella).
// - Los renombres (`Renames`): qué tenía otro nombre en el schema guardado,
//   para que la migración haga RENAME y no borre y cree. Lo que se creó en el
//   editor no cuenta como renombre.
// - Deshacer y rehacer.
// - `toFlow`: los nodos y aristas del lienzo (React Flow).

import type { Column, ForeignKey, Index, Schema, Table } from "./dbschema";
import { tableId } from "./dbschema";

export type EnumType = { schema: string; name: string; values: string[] };

export type Renames = {
  tables: { from: string; to: string }[];
  /** `table`: el id de la tabla ya con su nombre nuevo. */
  columns: { table: string; from: string; to: string }[];
  enums: { from: string; to: string }[];
};

/** Lo creado en el editor (no estaba en el schema guardado). */
type Created = {
  tables: string[];
  /** `<tabla>\u0000<columna>`. */
  columns: string[];
  enums: string[];
};

type Draft = { schema: Schema; renames: Renames; created: Created };

export type EditorState = Draft & {
  /** El schema guardado. */
  base: Schema;
  past: Draft[];
  future: Draft[];
};

export type Op =
  | { kind: "addTable"; schema?: string; name: string; columns?: Column[]; primary_key?: string[] }
  | { kind: "renameTable"; table: string; name: string; schema?: string }
  | { kind: "dropTable"; table: string }
  | { kind: "setTableComment"; table: string; comment: string }
  | { kind: "addColumn"; table: string; column: Column }
  | { kind: "updateColumn"; table: string; column: string; patch: Partial<Omit<Column, "name">> }
  | { kind: "renameColumn"; table: string; column: string; name: string }
  | { kind: "dropColumn"; table: string; column: string }
  | { kind: "moveColumn"; table: string; column: string; delta: number }
  | { kind: "setPrimaryKey"; table: string; columns: string[] }
  | { kind: "addFk"; table: string; fk: ForeignKey }
  | { kind: "updateFk"; table: string; index: number; fk: ForeignKey }
  | { kind: "dropFk"; table: string; index: number }
  | { kind: "addIndex"; table: string; index: Index }
  | { kind: "updateIndex"; table: string; at: number; index: Index }
  | { kind: "dropIndex"; table: string; at: number }
  | { kind: "addUnique"; table: string; columns: string[] }
  | { kind: "dropUnique"; table: string; at: number }
  | { kind: "addCheck"; table: string; expr: string }
  | { kind: "updateCheck"; table: string; at: number; expr: string }
  | { kind: "dropCheck"; table: string; at: number }
  | { kind: "addEnum"; schema?: string; name: string; values: string[] }
  | { kind: "updateEnum"; enum: string; values: string[] }
  | { kind: "renameEnum"; enum: string; name: string }
  | { kind: "dropEnum"; enum: string };

const HISTORY = 200;
export const DEFAULT_SCHEMA = "public";
export const ON_DELETE = ["NO ACTION", "RESTRICT", "CASCADE", "SET NULL", "SET DEFAULT"] as const;

const clone = <T>(v: T): T => structuredClone(v);
const colKey = (table: string, column: string) => `${table}\u0000${column}`;
export const enumId = (e: EnumType) => `${e.schema}.${e.name}`;
const enumsOf = (s: Schema): EnumType[] => s.enums ?? [];

/** `starts_at DESC` → `starts_at`. */
export const indexColumn = (c: string) => c.replace(/\s+(DESC|ASC)$/i, "").replace(/^"|"$/g, "");
export const isDesc = (c: string) => /\s+DESC$/i.test(c);

export function emptyRenames(): Renames {
  return { tables: [], columns: [], enums: [] };
}

export function initEditor(schema: Schema): EditorState {
  const s = clone(schema);
  s.tables.sort((a, b) => tableId(a).localeCompare(tableId(b)));
  return {
    base: clone(s),
    schema: s,
    renames: emptyRenames(),
    created: { tables: [], columns: [], enums: [] },
    past: [],
    future: [],
  };
}

/** Si hay cambios respecto al guardado. */
export function isDirty(st: EditorState): boolean {
  return JSON.stringify(st.schema) !== JSON.stringify(st.base);
}

export function undo(st: EditorState): EditorState {
  const prev = st.past[st.past.length - 1];
  if (!prev) return st;
  return {
    ...st,
    ...prev,
    past: st.past.slice(0, -1),
    future: [draftOf(st), ...st.future],
  };
}

export function redo(st: EditorState): EditorState {
  const next = st.future[0];
  if (!next) return st;
  return {
    ...st,
    ...next,
    past: [...st.past, draftOf(st)].slice(-HISTORY),
    future: st.future.slice(1),
  };
}

function draftOf(st: EditorState): Draft {
  return { schema: st.schema, renames: st.renames, created: st.created };
}

/** Aplica `op`: el estado nuevo o, si no se puede, por qué. */
export function apply(st: EditorState, op: Op): EditorState | string {
  const d = clone(draftOf(st));
  const err = edit(d, op);
  if (err) return err;
  return { ...st, ...d, past: [...st.past, draftOf(st)].slice(-HISTORY), future: [] };
}

const NAME = /^[A-Za-z_][A-Za-z0-9_$]*$/;

function checkName(name: string, what: string): string | null {
  if (!name.trim()) return `${what}: falta el nombre`;
  if (!NAME.test(name)) return `${what}: «${name}» no es un nombre válido (letras, números y _)`;
  if (name.length > 63) return `${what}: el nombre no puede pasar de 63 caracteres`;
  return null;
}

function findTable(s: Schema, id: string): Table | undefined {
  return s.tables.find((t) => tableId(t) === id);
}

/** Las columnas de una FK en la tabla destino (las de su PK si no lo dice). */
export function refColumns(s: Schema, fk: ForeignKey): string[] {
  if (fk.ref_columns && fk.ref_columns.length > 0) return fk.ref_columns;
  return findTable(s, fk.ref_table)?.primary_key ?? [];
}

function renameIn(list: string[] | undefined, from: string, to: string): string[] | undefined {
  return list?.map((c) => {
    if (c === from) return to;
    if (indexColumn(c) === from && isDesc(c)) return `${to} DESC`;
    return c;
  });
}

function edit(d: Draft, op: Op): string | null {
  const s = d.schema;
  const table = "table" in op ? findTable(s, op.table) : undefined;
  if ("table" in op && !table) return `la tabla ${op.table} no existe`;
  const t = table as Table;

  switch (op.kind) {
    case "addTable": {
      const schema = op.schema?.trim() || DEFAULT_SCHEMA;
      const e = checkName(op.name, "Tabla") ?? checkName(schema, "Esquema");
      if (e) return e;
      const id = `${schema}.${op.name}`;
      if (findTable(s, id)) return `ya hay una tabla ${id}`;
      s.tables.push({
        schema,
        name: op.name,
        columns: op.columns?.map((c) => ({ ...c })) ?? [
          { name: "id", type: "bigint", nullable: false, default: "GENERATED BY DEFAULT AS IDENTITY" },
        ],
        primary_key: op.primary_key ? [...op.primary_key] : ["id"],
      });
      s.tables.sort((a, b) => tableId(a).localeCompare(tableId(b)));
      d.created.tables.push(id);
      return null;
    }

    case "renameTable": {
      const schema = op.schema?.trim() || t.schema;
      const e = checkName(op.name, "Tabla") ?? checkName(schema, "Esquema");
      if (e) return e;
      const from = op.table;
      const to = `${schema}.${op.name}`;
      if (from === to) return null;
      if (findTable(s, to)) return `ya hay una tabla ${to}`;
      t.schema = schema;
      t.name = op.name;
      for (const x of s.tables)
        for (const fk of x.foreign_keys ?? []) if (fk.ref_table === from) fk.ref_table = to;
      s.tables.sort((a, b) => tableId(a).localeCompare(tableId(b)));
      // Renombres.
      const created = d.created.tables.indexOf(from);
      if (created >= 0) d.created.tables[created] = to;
      else {
        const r = d.renames.tables.find((x) => x.to === from);
        if (r) r.to = to;
        else d.renames.tables.push({ from, to });
        d.renames.tables = d.renames.tables.filter((x) => x.from !== x.to);
      }
      for (const c of d.renames.columns) if (c.table === from) c.table = to;
      d.created.columns = d.created.columns.map((k) =>
        k.startsWith(`${from}\u0000`) ? colKey(to, k.slice(from.length + 1)) : k,
      );
      return null;
    }

    case "dropTable": {
      const id = op.table;
      s.tables = s.tables.filter((x) => tableId(x) !== id);
      for (const x of s.tables) x.foreign_keys = (x.foreign_keys ?? []).filter((fk) => fk.ref_table !== id);
      d.created.tables = d.created.tables.filter((x) => x !== id);
      d.created.columns = d.created.columns.filter((k) => !k.startsWith(`${id}\u0000`));
      d.renames.columns = d.renames.columns.filter((c) => c.table !== id);
      // Si se había renombrado, se borra con su nombre de antes.
      d.renames.tables = d.renames.tables.filter((x) => x.to !== id);
      return null;
    }

    case "setTableComment":
      t.comment = op.comment.trim() || undefined;
      return null;

    case "addColumn": {
      const e = checkName(op.column.name, "Columna");
      if (e) return e;
      if (t.columns.some((c) => c.name === op.column.name))
        return `ya hay una columna ${op.column.name} en ${op.table}`;
      if (!op.column.type.trim()) return "Columna: falta el tipo";
      t.columns.push(cleanColumn({ ...op.column }));
      d.created.columns.push(colKey(op.table, op.column.name));
      return null;
    }

    case "updateColumn": {
      const c = t.columns.find((x) => x.name === op.column);
      if (!c) return `la columna ${op.column} no existe`;
      Object.assign(c, op.patch);
      if (!c.type.trim()) return "Columna: falta el tipo";
      if (t.primary_key?.includes(c.name)) c.nullable = false;
      cleanColumn(c);
      return null;
    }

    case "renameColumn": {
      const e = checkName(op.name, "Columna");
      if (e) return e;
      const c = t.columns.find((x) => x.name === op.column);
      if (!c) return `la columna ${op.column} no existe`;
      if (op.column === op.name) return null;
      if (t.columns.some((x) => x.name === op.name)) return `ya hay una columna ${op.name} en ${op.table}`;
      const from = op.column;
      const to = op.name;
      c.name = to;
      t.primary_key = renameIn(t.primary_key, from, to);
      t.uniques = t.uniques?.map((u) => renameIn(u, from, to) ?? u);
      for (const i of t.indexes ?? []) i.columns = renameIn(i.columns, from, to) ?? i.columns;
      for (const fk of t.foreign_keys ?? []) fk.columns = renameIn(fk.columns, from, to) ?? fk.columns;
      for (const x of s.tables)
        for (const fk of x.foreign_keys ?? [])
          if (fk.ref_table === op.table && fk.ref_columns?.length)
            fk.ref_columns = renameIn(fk.ref_columns, from, to);
      // Renombres.
      const key = colKey(op.table, from);
      const created = d.created.columns.indexOf(key);
      if (created >= 0) d.created.columns[created] = colKey(op.table, to);
      else if (!d.created.tables.includes(op.table)) {
        const r = d.renames.columns.find((x) => x.table === op.table && x.to === from);
        if (r) r.to = to;
        else d.renames.columns.push({ table: op.table, from, to });
        d.renames.columns = d.renames.columns.filter((x) => x.from !== x.to);
      }
      return null;
    }

    case "dropColumn": {
      const name = op.column;
      if (!t.columns.some((x) => x.name === name)) return `la columna ${name} no existe`;
      if (t.columns.length === 1) return "una tabla necesita al menos una columna";
      const has = (cols: string[] | undefined) => (cols ?? []).some((c) => indexColumn(c) === name);
      const inPk = has(t.primary_key);
      t.columns = t.columns.filter((x) => x.name !== name);
      if (inPk) t.primary_key = [];
      t.uniques = t.uniques?.filter((u) => !has(u));
      t.indexes = t.indexes?.filter((i) => !has(i.columns));
      t.foreign_keys = t.foreign_keys?.filter((fk) => !has(fk.columns));
      for (const x of s.tables)
        x.foreign_keys = x.foreign_keys?.filter(
          (fk) =>
            fk.ref_table !== op.table ||
            !(fk.ref_columns?.length ? fk.ref_columns.includes(name) : inPk),
        );
      d.created.columns = d.created.columns.filter((k) => k !== colKey(op.table, name));
      d.renames.columns = d.renames.columns.filter((c) => !(c.table === op.table && c.to === name));
      return null;
    }

    case "moveColumn": {
      const i = t.columns.findIndex((x) => x.name === op.column);
      const j = i + op.delta;
      if (i < 0 || j < 0 || j >= t.columns.length) return null;
      const [c] = t.columns.splice(i, 1);
      t.columns.splice(j, 0, c as Column);
      return null;
    }

    case "setPrimaryKey": {
      for (const c of op.columns)
        if (!t.columns.some((x) => x.name === c)) return `la columna ${c} no existe`;
      t.primary_key = [...op.columns];
      for (const c of t.columns) if (op.columns.includes(c.name)) c.nullable = false;
      return null;
    }

    case "addFk":
    case "updateFk": {
      const e = checkFk(s, t, op.fk);
      if (e) return e;
      const fk = cleanFk(op.fk);
      t.foreign_keys ??= [];
      if (op.kind === "addFk") t.foreign_keys.push(fk);
      else {
        if (!t.foreign_keys[op.index]) return "esa FK no existe";
        t.foreign_keys[op.index] = fk;
      }
      return null;
    }

    case "dropFk":
      t.foreign_keys = (t.foreign_keys ?? []).filter((_, i) => i !== op.index);
      return null;

    case "addIndex":
    case "updateIndex": {
      const idx = op.index;
      if (!idx.columns.length) return "Índice: elige al menos una columna";
      for (const c of idx.columns)
        if (!c.includes("(") && !t.columns.some((x) => x.name === indexColumn(c)))
          return `Índice: la columna ${indexColumn(c)} no existe`;
      if (idx.name) {
        const e = checkName(idx.name, "Índice");
        if (e) return e;
        const dup = (t.indexes ?? []).some(
          (x, i) => x.name === idx.name && (op.kind === "addIndex" || i !== op.at),
        );
        if (dup) return `ya hay un índice ${idx.name}`;
      }
      const clean: Index = { columns: [...idx.columns], unique: !!idx.unique };
      if (idx.name) clean.name = idx.name;
      t.indexes ??= [];
      if (op.kind === "addIndex") t.indexes.push(clean);
      else {
        if (!t.indexes[op.at]) return "ese índice no existe";
        t.indexes[op.at] = clean;
      }
      return null;
    }

    case "dropIndex":
      t.indexes = (t.indexes ?? []).filter((_, i) => i !== op.at);
      return null;

    case "addUnique": {
      if (!op.columns.length) return "UNIQUE: elige al menos una columna";
      for (const c of op.columns)
        if (!t.columns.some((x) => x.name === c)) return `UNIQUE: la columna ${c} no existe`;
      if ((t.uniques ?? []).some((u) => u.join() === op.columns.join())) return "ese UNIQUE ya está";
      t.uniques = [...(t.uniques ?? []), [...op.columns]];
      return null;
    }

    case "dropUnique":
      t.uniques = (t.uniques ?? []).filter((_, i) => i !== op.at);
      return null;

    case "addCheck":
    case "updateCheck": {
      const expr = op.expr.trim();
      if (!expr) return "CHECK: falta la expresión";
      t.checks ??= [];
      if (op.kind === "addCheck") t.checks.push(expr);
      else t.checks[op.at] = expr;
      return null;
    }

    case "dropCheck":
      t.checks = (t.checks ?? []).filter((_, i) => i !== op.at);
      return null;

    case "addEnum": {
      const schema = op.schema?.trim() || DEFAULT_SCHEMA;
      const e = checkName(op.name, "Enum") ?? checkEnumValues(op.values);
      if (e) return e;
      const id = `${schema}.${op.name}`;
      if (enumsOf(s).some((x) => enumId(x) === id)) return `ya hay un enum ${id}`;
      s.enums = [...enumsOf(s), { schema, name: op.name, values: [...op.values] }];
      d.created.enums.push(id);
      return null;
    }

    case "updateEnum": {
      const en = enumsOf(s).find((x) => enumId(x) === op.enum);
      if (!en) return `el enum ${op.enum} no existe`;
      const e = checkEnumValues(op.values);
      if (e) return e;
      en.values = [...op.values];
      return null;
    }

    case "renameEnum": {
      const en = enumsOf(s).find((x) => enumId(x) === op.enum);
      if (!en) return `el enum ${op.enum} no existe`;
      const e = checkName(op.name, "Enum");
      if (e) return e;
      const from = op.enum;
      const to = `${en.schema}.${op.name}`;
      if (from === to) return null;
      if (enumsOf(s).some((x) => enumId(x) === to)) return `ya hay un enum ${to}`;
      en.name = op.name;
      for (const x of s.tables)
        for (const c of x.columns) {
          const n = retype(c.type, from, to);
          if (n) c.type = n;
        }
      const created = d.created.enums.indexOf(from);
      if (created >= 0) d.created.enums[created] = to;
      else {
        const r = d.renames.enums.find((x) => x.to === from);
        if (r) r.to = to;
        else d.renames.enums.push({ from, to });
        d.renames.enums = d.renames.enums.filter((x) => x.from !== x.to);
      }
      return null;
    }

    case "dropEnum": {
      const users = s.tables.flatMap((x) =>
        x.columns.filter((c) => retype(c.type, op.enum, op.enum)).map((c) => `${tableId(x)}.${c.name}`),
      );
      if (users.length) return `lo usan ${users.join(", ")}: cambia antes su tipo`;
      s.enums = enumsOf(s).filter((x) => enumId(x) !== op.enum);
      d.created.enums = d.created.enums.filter((x) => x !== op.enum);
      d.renames.enums = d.renames.enums.filter((x) => x.to !== op.enum);
      return null;
    }
  }
}

function cleanColumn(c: Column): Column {
  c.type = c.type.trim();
  if (!c.default?.trim()) delete c.default;
  else c.default = c.default.trim();
  if (!c.comment?.trim()) delete c.comment;
  return c;
}

function cleanFk(fk: ForeignKey): ForeignKey {
  const out: ForeignKey = { columns: [...fk.columns], ref_table: fk.ref_table };
  if (fk.name?.trim()) out.name = fk.name.trim();
  if (fk.ref_columns?.length) out.ref_columns = [...fk.ref_columns];
  if (fk.on_delete && fk.on_delete !== "NO ACTION") out.on_delete = fk.on_delete;
  return out;
}

function checkFk(s: Schema, t: Table, fk: ForeignKey): string | null {
  if (!fk.columns.length) return "FK: elige al menos una columna";
  for (const c of fk.columns)
    if (!t.columns.some((x) => x.name === c)) return `FK: la columna ${c} no existe`;
  const target = findTable(s, fk.ref_table);
  if (!target) return `FK: la tabla ${fk.ref_table} no existe`;
  const refs = refColumns(s, fk);
  if (!refs.length) return `FK: ${fk.ref_table} no tiene clave primaria; elige a qué columnas apunta`;
  if (refs.length !== fk.columns.length)
    return `FK: tiene ${fk.columns.length} columna(s) y apunta a ${refs.length}`;
  for (const r of refs)
    if (!target.columns.some((x) => x.name === r)) return `FK: ${fk.ref_table}.${r} no existe`;
  if (fk.name) return checkName(fk.name, "FK");
  return null;
}

function checkEnumValues(values: string[]): string | null {
  if (!values.length) return "Enum: añade al menos un valor";
  if (values.some((v) => !v.trim())) return "Enum: hay un valor vacío";
  if (new Set(values).size !== values.length) return "Enum: hay valores repetidos";
  return null;
}

/** Si `type` es el enum `id` (`estado`, `public.estado`, `estado[]`), el tipo con el nombre nuevo. */
export function retype(type: string, id: string, newId: string): string | null {
  const t = type.trim();
  const array = t.endsWith("[]") ? "[]" : "";
  const base = (array ? t.slice(0, -2) : t).replace(/"/g, "").trim();
  const [schema, name] = id.split(".") as [string, string];
  const same = base === id || (schema === DEFAULT_SCHEMA && base === name);
  return same ? `${newId}${array}` : null;
}

// ---------------------------------------------------------------- tipos

export type TypeFamily = "id" | "text" | "number" | "time" | "bool" | "json" | "enum" | "other";

export const FAMILY_COLOR: Record<TypeFamily, string> = {
  id: "#c084fc",
  text: "#4ade80",
  number: "#f87171",
  time: "#fbbf24",
  bool: "#38bdf8",
  json: "#f472b6",
  enum: "#fb923c",
  other: "#94a3b8",
};

export function typeFamily(type: string, enums: EnumType[] = []): TypeFamily {
  const t = type.toLowerCase().replace(/\[\]$/, "").trim();
  if (enums.some((e) => retype(type, enumId(e), enumId(e)))) return "enum";
  if (t === "uuid") return "id";
  if (/^(bool|boolean)$/.test(t)) return "bool";
  if (/^jsonb?$/.test(t)) return "json";
  if (/(char|text|citext|name)/.test(t)) return "text";
  if (/(int|serial|numeric|decimal|real|double|float|money)/.test(t)) return "number";
  if (/(date|time|interval)/.test(t)) return "time";
  return "other";
}

/** Tipos para el desplegable de columnas (además de los enums). */
export const COMMON_TYPES = [
  "bigint",
  "integer",
  "smallint",
  "numeric(12,2)",
  "real",
  "double precision",
  "text",
  "character varying(255)",
  "boolean",
  "uuid",
  "date",
  "timestamp with time zone",
  "timestamp without time zone",
  "interval",
  "jsonb",
  "bytea",
];

// ---------------------------------------------------------------- problemas

export type Issue = { level: "error" | "warning"; at: string; message: string };

/** Lo que el servidor rechazaría (versión ligera de `validate` de dbschema). */
export function issues(s: Schema): Issue[] {
  const out: Issue[] = [];
  const ids = new Set<string>();
  for (const t of s.tables) {
    const id = tableId(t);
    if (ids.has(id)) out.push({ level: "error", at: id, message: "hay dos tablas con este nombre" });
    ids.add(id);
    if (!t.columns.length) out.push({ level: "error", at: id, message: "la tabla no tiene columnas" });
    const names = new Set<string>();
    for (const c of t.columns) {
      if (names.has(c.name))
        out.push({ level: "error", at: `${id}.${c.name}`, message: "hay dos columnas con este nombre" });
      names.add(c.name);
    }
    for (const fk of t.foreign_keys ?? []) {
      const e = checkFk(s, t, fk);
      if (e) out.push({ level: "error", at: id, message: e });
    }
    if (!t.primary_key?.length)
      out.push({ level: "warning", at: id, message: "no tiene clave primaria" });
  }
  return out;
}

// ---------------------------------------------------------------- lienzo

export type Positions = Record<string, { x: number; y: number }>;

export type TableNodeData = {
  table: Table;
  enums: EnumType[];
  /** Columnas que son origen de una FK. */
  fkColumns: string[];
  /** Columnas únicas por sí solas (UNIQUE o índice único de una columna). */
  uniqueColumns: string[];
  errors: number;
  [key: string]: unknown;
};

export type FlowNode = {
  id: string;
  type: "table";
  position: { x: number; y: number };
  data: TableNodeData;
};

export type FlowEdge = {
  id: string;
  source: string;
  target: string;
  sourceHandle: string;
  targetHandle: string;
  data: { table: string; fk: number; onDelete: string };
};

export const handleOut = (column: string) => `out:${column}`;
export const handleIn = (column: string) => `in:${column}`;
export const columnOfHandle = (h: string | null | undefined) => (h ?? "").replace(/^(in|out):/, "");

export const NODE_WIDTH = 280;
const ROW = 24;

/** Alto aproximado de un nodo (para colocarlo antes de medirlo). */
export function nodeHeight(t: Table): number {
  return 44 + ROW * t.columns.length + (t.indexes?.length ? 12 + 20 * t.indexes.length : 0);
}

export function toFlow(s: Schema, positions: Positions): { nodes: FlowNode[]; edges: FlowEdge[] } {
  const errorsAt = new Map<string, number>();
  for (const i of issues(s))
    if (i.level === "error") {
      const t = s.tables.find((x) => i.at === tableId(x) || i.at.startsWith(`${tableId(x)}.`));
      if (t) errorsAt.set(tableId(t), (errorsAt.get(tableId(t)) ?? 0) + 1);
    }
  const nodes: FlowNode[] = s.tables.map((t, i) => {
    const id = tableId(t);
    const uniques = [
      ...(t.uniques ?? []).filter((u) => u.length === 1).map((u) => u[0] as string),
      ...(t.indexes ?? [])
        .filter((x) => x.unique && x.columns.length === 1)
        .map((x) => indexColumn(x.columns[0] as string)),
    ];
    return {
      id,
      type: "table",
      position: positions[id] ?? { x: (i % 4) * (NODE_WIDTH + 80), y: Math.floor(i / 4) * 320 },
      data: {
        table: t,
        enums: enumsOf(s),
        fkColumns: (t.foreign_keys ?? []).flatMap((fk) => fk.columns),
        uniqueColumns: [...new Set(uniques)],
        errors: errorsAt.get(id) ?? 0,
      },
    };
  });
  const ids = new Set(nodes.map((n) => n.id));
  const edges: FlowEdge[] = [];
  for (const t of s.tables) {
    const id = tableId(t);
    (t.foreign_keys ?? []).forEach((fk, k) => {
      if (!ids.has(fk.ref_table)) return;
      const refs = refColumns(s, fk);
      fk.columns.forEach((c, j) => {
        const r = refs[j];
        if (!r) return;
        edges.push({
          id: `fk:${id}:${k}:${j}`,
          source: id,
          target: fk.ref_table,
          sourceHandle: handleOut(c),
          targetHandle: handleIn(r),
          data: { table: id, fk: k, onDelete: fk.on_delete ?? "NO ACTION" },
        });
      });
    });
  }
  return { nodes, edges };
}

/** Color de una FK según su `ON DELETE`. */
export function onDeleteColor(onDelete: string): string {
  switch (onDelete.toUpperCase()) {
    case "CASCADE":
      return "#f87171";
    case "SET NULL":
    case "SET DEFAULT":
      return "#fbbf24";
    case "RESTRICT":
      return "#c084fc";
    default:
      return "#4d9bff";
  }
}

/** Una FK nueva al unir dos columnas en el lienzo. */
export function fkFromConnection(
  s: Schema,
  source: string,
  sourceHandle: string | null | undefined,
  target: string,
  targetHandle: string | null | undefined,
): Op | string {
  // Se puede arrastrar en los dos sentidos: el origen es la columna de "out".
  let [from, fromCol, to, toCol] = [source, columnOfHandle(sourceHandle), target, columnOfHandle(targetHandle)];
  if (sourceHandle?.startsWith("in:")) [from, fromCol, to, toCol] = [to, toCol, from, fromCol];
  if (!fromCol || !toCol) return "une una columna con otra";
  const t = findTable(s, from);
  if (!t) return `la tabla ${from} no existe`;
  if ((t.foreign_keys ?? []).some((fk) => fk.ref_table === to && fk.columns.join() === fromCol))
    return "esa FK ya está";
  return { kind: "addFk", table: from, fk: { columns: [fromCol], ref_table: to, ref_columns: [toCol] } };
}

/** Cambia las claves de las posiciones al renombrar una tabla. */
export function movePosition(p: Positions, from: string, to: string): Positions {
  if (!(from in p)) return p;
  const { [from]: pos, ...rest } = p;
  return { ...rest, [to]: pos as { x: number; y: number } };
}
