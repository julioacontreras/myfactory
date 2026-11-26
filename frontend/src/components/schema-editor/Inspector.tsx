// Panel lateral del editor: los detalles de lo seleccionado (tabla, columna,
// FK, índice o enum) y los cambios que no se hacen en el lienzo.
import { useEffect, useState, type ReactNode } from "react";

import type { Column, ForeignKey, Index, Schema, Table } from "../../lib/dbschema";
import { tableId } from "../../lib/dbschema";
import {
  COMMON_TYPES,
  enumId,
  indexColumn,
  isDesc,
  ON_DELETE,
  type Op,
  refColumns,
} from "../../lib/schemaEdit";
import { Button, inputClass } from "../ui";
import type { Selection } from "./selection";

type Props = {
  schema: Schema;
  selection: Selection;
  select: (s: Selection) => void;
  /** Aplica una operación; devuelve el error o null. */
  run: (op: Op) => string | null;
  /** Tipos que se proponen para las columnas (los de un servicio son menos, y con listas). */
  types?: readonly string[];
};

/** Un campo de texto que se aplica al salir o con Enter (Escape lo deshace). */
function Field({
  value,
  onCommit,
  placeholder,
  mono,
  list,
  multiline,
}: {
  value: string;
  onCommit: (v: string) => void;
  placeholder?: string;
  mono?: boolean;
  list?: string;
  multiline?: boolean;
}) {
  const [v, setV] = useState(value);
  useEffect(() => setV(value), [value]);
  const commit = () => {
    if (v !== value) onCommit(v);
  };
  const cls = `${inputClass} w-full ${mono ? "font-mono text-xs" : ""}`;
  if (multiline)
    return (
      <textarea
        className={`${cls} min-h-20`}
        value={v}
        placeholder={placeholder}
        onChange={(e) => setV(e.target.value)}
        onBlur={commit}
      />
    );
  return (
    <input
      className={cls}
      value={v}
      list={list}
      placeholder={placeholder}
      onChange={(e) => setV(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => {
        if (e.key === "Enter") (e.target as HTMLInputElement).blur();
        if (e.key === "Escape") setV(value);
      }}
    />
  );
}

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <label className="block space-y-1">
      <span className="text-xs text-muted">{label}</span>
      {children}
    </label>
  );
}

function Section({ title, children, actions }: { title: string; children: ReactNode; actions?: ReactNode }) {
  return (
    <section className="space-y-2 border-t border-line/60 pt-3">
      <header className="flex items-center justify-between">
        <h4 className="text-xs font-semibold uppercase tracking-wide text-muted">{title}</h4>
        {actions}
      </header>
      {children}
    </section>
  );
}

const small = "min-h-7 px-2 text-xs";

/** Elegir varias columnas de una tabla, en orden. */
function ColumnPicker({
  table,
  value,
  onChange,
  ordered,
}: {
  table: Table;
  value: string[];
  onChange: (cols: string[]) => void;
  /** Con orden ascendente/descendente (índices). */
  ordered?: boolean;
}) {
  const plain = value.map(indexColumn);
  const free = table.columns.map((c) => c.name).filter((c) => !plain.includes(c));
  const move = (i: number, d: number) => {
    const j = i + d;
    if (j < 0 || j >= value.length) return;
    const next = [...value];
    [next[i], next[j]] = [next[j] as string, next[i] as string];
    onChange(next);
  };
  return (
    <div className="space-y-1">
      {value.map((c, i) => (
        <div key={`${c}-${i}`} className="flex items-center gap-1 rounded bg-bg/60 px-2 py-1 text-xs">
          <span className="w-4 text-muted">{i + 1}</span>
          <span className="flex-1 font-mono">{indexColumn(c)}</span>
          {ordered && !c.includes("(") && (
            <button
              type="button"
              className="rounded px-1 text-muted hover:text-fg"
              title="Orden"
              onClick={() =>
                onChange(value.map((x, k) => (k === i ? (isDesc(x) ? indexColumn(x) : `${indexColumn(x)} DESC`) : x)))
              }
            >
              {isDesc(c) ? "DESC ↓" : "ASC ↑"}
            </button>
          )}
          <button type="button" className="px-1 text-muted hover:text-fg" onClick={() => move(i, -1)}>
            ▲
          </button>
          <button type="button" className="px-1 text-muted hover:text-fg" onClick={() => move(i, 1)}>
            ▼
          </button>
          <button
            type="button"
            className="px-1 text-muted hover:text-danger"
            onClick={() => onChange(value.filter((_, k) => k !== i))}
          >
            ✕
          </button>
        </div>
      ))}
      {free.length > 0 && (
        <select
          className={`${inputClass} w-full text-xs`}
          value=""
          onChange={(e) => e.target.value && onChange([...value, e.target.value])}
        >
          <option value="">+ añadir columna…</option>
          {free.map((c) => (
            <option key={c} value={c}>
              {c}
            </option>
          ))}
        </select>
      )}
    </div>
  );
}

export function Inspector({ schema, selection, select, run, types = COMMON_TYPES }: Props) {
  const [error, setError] = useState<string | null>(null);
  useEffect(() => setError(null), [selection]);
  const exec = (op: Op) => {
    const e = run(op);
    setError(e);
    return e === null;
  };
  const enums = schema.enums ?? [];
  // En un servicio un enum también puede ser una lista de valores.
  const lists = types !== COMMON_TYPES;
  const enumTypes = enums.flatMap((e) => (lists ? [enumId(e), `${enumId(e)}[]`] : [enumId(e)]));
  const typeList = (
    <datalist id="schema-editor-types">
      {[...types, ...enumTypes].map((t) => (
        <option key={t} value={t} />
      ))}
    </datalist>
  );

  const table =
    selection && "table" in selection ? schema.tables.find((t) => tableId(t) === selection.table) : undefined;

  let body: ReactNode;
  if (!selection) {
    body = (
      <div className="space-y-3 text-sm text-muted">
        <p>Selecciona una tabla, una columna, una FK (un cable) o un índice para editarlo.</p>
        <ul className="list-disc space-y-1 pl-5 text-xs">
          <li>Arrastra desde el conector de una columna hasta el de otra para crear una FK.</li>
          <li>Doble clic en el lienzo vacío: tabla nueva.</li>
          <li>Supr: borra lo seleccionado. ⌘Z / ⇧⌘Z: deshacer y rehacer.</li>
        </ul>
        <p className="text-xs">
          {schema.tables.length} tablas · {enums.length} enums
        </p>
        <Button variant="secondary" className={small} onClick={() => select({ kind: "enums" })}>
          Enums…
        </Button>
      </div>
    );
  } else if (selection.kind === "enums" || selection.kind === "enum") {
    body = <EnumsPanel schema={schema} selection={selection} select={select} exec={exec} />;
  } else if (!table) {
    body = <p className="text-sm text-muted">Ya no existe.</p>;
  } else if (selection.kind === "table") {
    body = <TablePanel schema={schema} table={table} select={select} exec={exec} />;
  } else if (selection.kind === "column") {
    const c = table.columns.find((x) => x.name === selection.column);
    body = c ? (
      <ColumnPanel table={table} column={c} select={select} exec={exec} />
    ) : (
      <p className="text-sm text-muted">Ya no existe.</p>
    );
  } else if (selection.kind === "fk") {
    const fk = table.foreign_keys?.[selection.fk];
    body = fk ? (
      <FkPanel schema={schema} table={table} fk={fk} at={selection.fk} select={select} exec={exec} />
    ) : (
      <p className="text-sm text-muted">Ya no existe.</p>
    );
  } else {
    const ix = table.indexes?.[selection.at];
    body = ix ? (
      <IndexPanel table={table} index={ix} at={selection.at} select={select} exec={exec} />
    ) : (
      <p className="text-sm text-muted">Ya no existe.</p>
    );
  }

  return (
    <aside className="flex h-full w-80 shrink-0 flex-col gap-3 overflow-y-auto border-l border-line bg-surface p-4">
      {typeList}
      {body}
      {error && <p className="rounded border border-danger/40 bg-danger/10 p-2 text-xs text-danger">{error}</p>}
    </aside>
  );
}

type PanelProps = { select: (s: Selection) => void; exec: (op: Op) => boolean };

function TablePanel({ schema, table, select, exec }: PanelProps & { schema: Schema; table: Table }) {
  const id = tableId(table);
  const [newCol, setNewCol] = useState("");
  const [unique, setUnique] = useState<string[]>([]);
  const [check, setCheck] = useState("");
  const incoming = schema.tables.flatMap((t) =>
    (t.foreign_keys ?? []).map((fk, i) => ({ t, fk, i })).filter((x) => x.fk.ref_table === id),
  );
  return (
    <div className="space-y-3">
      <h3 className="text-sm font-semibold">Tabla</h3>
      <div className="grid grid-cols-3 gap-2">
        <Row label="Esquema">
          <Field
            value={table.schema}
            onCommit={(v) => exec({ kind: "renameTable", table: id, name: table.name, schema: v }) && select({ kind: "table", table: `${v}.${table.name}` })}
          />
        </Row>
        <div className="col-span-2">
          <Row label="Nombre">
            <Field
              value={table.name}
              onCommit={(v) =>
                exec({ kind: "renameTable", table: id, name: v }) &&
                select({ kind: "table", table: `${table.schema}.${v}` })
              }
            />
          </Row>
        </div>
      </div>
      <Row label="Comentario">
        <Field value={table.comment ?? ""} multiline onCommit={(v) => exec({ kind: "setTableComment", table: id, comment: v })} />
      </Row>

      <Section title={`Columnas (${table.columns.length})`}>
        <ul className="space-y-0.5 text-xs">
          {table.columns.map((c) => (
            <li key={c.name}>
              <button
                type="button"
                className="flex w-full gap-2 rounded px-1 py-0.5 text-left hover:bg-elevated"
                onClick={() => select({ kind: "column", table: id, column: c.name })}
              >
                <span className="flex-1 font-mono">{c.name}</span>
                <span className="text-muted">{c.type}</span>
              </button>
            </li>
          ))}
        </ul>
        <form
          className="flex gap-1"
          onSubmit={(e) => {
            e.preventDefault();
            if (exec({ kind: "addColumn", table: id, column: { name: newCol.trim(), type: "text", nullable: true } })) {
              select({ kind: "column", table: id, column: newCol.trim() });
              setNewCol("");
            }
          }}
        >
          <input className={`${inputClass} flex-1 text-xs`} placeholder="columna nueva" value={newCol} onChange={(e) => setNewCol(e.target.value)} />
          <Button variant="secondary" className={small} disabled={!newCol.trim()}>
            + Columna
          </Button>
        </form>
      </Section>

      <Section title="Clave primaria">
        <ColumnPicker
          table={table}
          value={table.primary_key ?? []}
          onChange={(cols) => exec({ kind: "setPrimaryKey", table: id, columns: cols })}
        />
      </Section>

      <Section title="UNIQUE">
        {(table.uniques ?? []).map((u, i) => (
          <div key={i} className="flex items-center gap-2 text-xs">
            <span className="flex-1 font-mono">({u.join(", ")})</span>
            <button type="button" className="text-muted hover:text-danger" onClick={() => exec({ kind: "dropUnique", table: id, at: i })}>
              ✕
            </button>
          </div>
        ))}
        <ColumnPicker table={table} value={unique} onChange={setUnique} />
        {unique.length > 0 && (
          <Button
            variant="secondary"
            className={small}
            onClick={() => exec({ kind: "addUnique", table: id, columns: unique }) && setUnique([])}
          >
            Añadir UNIQUE ({unique.join(", ")})
          </Button>
        )}
      </Section>

      <Section title="CHECK">
        {(table.checks ?? []).map((c, i) => (
          <div key={`${i}-${c}`} className="flex items-center gap-1">
            <Field mono value={c} onCommit={(v) => exec({ kind: "updateCheck", table: id, at: i, expr: v })} />
            <button type="button" className="px-1 text-muted hover:text-danger" onClick={() => exec({ kind: "dropCheck", table: id, at: i })}>
              ✕
            </button>
          </div>
        ))}
        <form
          className="flex gap-1"
          onSubmit={(e) => {
            e.preventDefault();
            if (exec({ kind: "addCheck", table: id, expr: check })) setCheck("");
          }}
        >
          <input className={`${inputClass} flex-1 font-mono text-xs`} placeholder="total >= 0" value={check} onChange={(e) => setCheck(e.target.value)} />
          <Button variant="secondary" className={small} disabled={!check.trim()}>
            +
          </Button>
        </form>
      </Section>

      <Section
        title="Índices"
        actions={
          <Button
            variant="secondary"
            className={small}
            onClick={() => {
              const first = table.columns[0]?.name;
              if (first && exec({ kind: "addIndex", table: id, index: { name: `${table.name}_${first}_idx`, columns: [first], unique: false } }))
                select({ kind: "index", table: id, at: table.indexes?.length ?? 0 });
            }}
          >
            + Índice
          </Button>
        }
      >
        {(table.indexes ?? []).map((ix, i) => (
          <button key={i} type="button" className="block w-full rounded px-1 py-0.5 text-left text-xs hover:bg-elevated" onClick={() => select({ kind: "index", table: id, at: i })}>
            ⚡ {ix.name ?? "índice"} <span className="font-mono text-muted">({ix.columns.join(", ")})</span>
          </button>
        ))}
      </Section>

      <Section title="Foreign keys">
        {(table.foreign_keys ?? []).map((fk, i) => (
          <button key={i} type="button" className="block w-full rounded px-1 py-0.5 text-left text-xs hover:bg-elevated" onClick={() => select({ kind: "fk", table: id, fk: i })}>
            ({fk.columns.join(", ")}) → <span className="text-link">{fk.ref_table}</span>
          </button>
        ))}
        {incoming.length > 0 && (
          <p className="text-xs text-muted">
            Apuntan aquí: {incoming.map((x) => `${tableId(x.t)} (${x.fk.columns.join(", ")})`).join(", ")}
          </p>
        )}
        {!table.foreign_keys?.length && <p className="text-xs text-muted">Arrastra de una columna a otra para crear una.</p>}
      </Section>

      <div className="border-t border-line/60 pt-3">
        <Button
          variant="danger"
          className={small}
          onClick={() => {
            const extra = incoming.length ? ` y las ${incoming.length} FK que apuntan a ella` : "";
            if (window.confirm(`¿Borrar la tabla ${id}${extra}?`) && exec({ kind: "dropTable", table: id })) select(null);
          }}
        >
          Borrar tabla
        </Button>
      </div>
    </div>
  );
}

function ColumnPanel({ table, column, select, exec }: PanelProps & { table: Table; column: Column }) {
  const id = tableId(table);
  const inPk = (table.primary_key ?? []).includes(column.name);
  const patch = (p: Partial<Omit<Column, "name">>) => exec({ kind: "updateColumn", table: id, column: column.name, patch: p });
  return (
    <div className="space-y-3">
      <h3 className="text-sm font-semibold">
        Columna de{" "}
        <button type="button" className="text-link hover:underline" onClick={() => select({ kind: "table", table: id })}>
          {id}
        </button>
      </h3>
      <Row label="Nombre">
        <Field
          value={column.name}
          onCommit={(v) => exec({ kind: "renameColumn", table: id, column: column.name, name: v }) && select({ kind: "column", table: id, column: v })}
        />
      </Row>
      <Row label="Tipo">
        <Field mono list="schema-editor-types" value={column.type} onCommit={(v) => patch({ type: v })} />
      </Row>
      <Row label="Default">
        <Field mono placeholder="sin default" value={column.default ?? ""} onCommit={(v) => patch({ default: v })} />
      </Row>
      <div className="flex flex-wrap gap-4 text-sm">
        <label className="flex items-center gap-2">
          <input type="checkbox" checked={!column.nullable} disabled={inPk} onChange={(e) => patch({ nullable: !e.target.checked })} />
          NOT NULL
        </label>
        <label className="flex items-center gap-2">
          <input
            type="checkbox"
            checked={inPk}
            onChange={(e) =>
              exec({
                kind: "setPrimaryKey",
                table: id,
                columns: e.target.checked
                  ? [...(table.primary_key ?? []), column.name]
                  : (table.primary_key ?? []).filter((c) => c !== column.name),
              })
            }
          />
          Clave primaria
        </label>
      </div>
      <Row label="Comentario">
        <Field multiline value={column.comment ?? ""} onCommit={(v) => patch({ comment: v })} />
      </Row>
      <div className="flex flex-wrap gap-2 border-t border-line/60 pt-3">
        <Button variant="secondary" className={small} onClick={() => exec({ kind: "moveColumn", table: id, column: column.name, delta: -1 })}>
          ▲ Subir
        </Button>
        <Button variant="secondary" className={small} onClick={() => exec({ kind: "moveColumn", table: id, column: column.name, delta: 1 })}>
          ▼ Bajar
        </Button>
        <Button
          variant="danger"
          className={small}
          onClick={() => exec({ kind: "dropColumn", table: id, column: column.name }) && select({ kind: "table", table: id })}
        >
          Borrar columna
        </Button>
      </div>
    </div>
  );
}

function FkPanel({
  schema,
  table,
  fk,
  at,
  select,
  exec,
}: PanelProps & { schema: Schema; table: Table; fk: ForeignKey; at: number }) {
  const id = tableId(table);
  const target = schema.tables.find((t) => tableId(t) === fk.ref_table);
  const update = (next: Partial<ForeignKey>) => exec({ kind: "updateFk", table: id, index: at, fk: { ...fk, ...next } });
  return (
    <div className="space-y-3">
      <h3 className="text-sm font-semibold">
        Foreign key de{" "}
        <button type="button" className="text-link hover:underline" onClick={() => select({ kind: "table", table: id })}>
          {id}
        </button>
      </h3>
      <Row label="Nombre (opcional)">
        <Field value={fk.name ?? ""} placeholder={`${table.name}_${fk.columns.join("_")}_fkey`} onCommit={(v) => update({ name: v })} />
      </Row>
      <Section title="Columnas">
        <ColumnPicker table={table} value={fk.columns} onChange={(cols) => update({ columns: cols })} />
      </Section>
      <Row label="Apunta a">
        <select
          className={`${inputClass} w-full`}
          value={fk.ref_table}
          onChange={(e) => update({ ref_table: e.target.value, ref_columns: [] })}
        >
          {schema.tables.map((t) => (
            <option key={tableId(t)} value={tableId(t)}>
              {tableId(t)}
            </option>
          ))}
        </select>
      </Row>
      {target && (
        <Section title={fk.ref_columns?.length ? "Columnas destino" : "Columnas destino (su clave primaria)"}>
          <ColumnPicker table={target} value={refColumns(schema, fk)} onChange={(cols) => update({ ref_columns: cols })} />
        </Section>
      )}
      <Row label="ON DELETE">
        <select className={`${inputClass} w-full`} value={fk.on_delete ?? "NO ACTION"} onChange={(e) => update({ on_delete: e.target.value })}>
          {ON_DELETE.map((o) => (
            <option key={o} value={o}>
              {o}
            </option>
          ))}
        </select>
      </Row>
      <div className="border-t border-line/60 pt-3">
        <Button variant="danger" className={small} onClick={() => exec({ kind: "dropFk", table: id, index: at }) && select({ kind: "table", table: id })}>
          Borrar FK
        </Button>
      </div>
    </div>
  );
}

function IndexPanel({ table, index, at, select, exec }: PanelProps & { table: Table; index: Index; at: number }) {
  const id = tableId(table);
  const update = (next: Partial<Index>) => exec({ kind: "updateIndex", table: id, at, index: { ...index, ...next } });
  return (
    <div className="space-y-3">
      <h3 className="text-sm font-semibold">
        Índice de{" "}
        <button type="button" className="text-link hover:underline" onClick={() => select({ kind: "table", table: id })}>
          {id}
        </button>
      </h3>
      <Row label="Nombre">
        <Field value={index.name ?? ""} onCommit={(v) => update({ name: v.trim() || undefined })} />
      </Row>
      <label className="flex items-center gap-2 text-sm">
        <input type="checkbox" checked={!!index.unique} onChange={(e) => update({ unique: e.target.checked })} />
        Único
      </label>
      <Section title="Columnas, en orden">
        <ColumnPicker ordered table={table} value={index.columns} onChange={(cols) => update({ columns: cols })} />
      </Section>
      <div className="border-t border-line/60 pt-3">
        <Button variant="danger" className={small} onClick={() => exec({ kind: "dropIndex", table: id, at }) && select({ kind: "table", table: id })}>
          Borrar índice
        </Button>
      </div>
    </div>
  );
}

function EnumsPanel({ schema, selection, select, exec }: PanelProps & { schema: Schema; selection: Selection }) {
  const enums = schema.enums ?? [];
  const [name, setName] = useState("");
  const current = selection?.kind === "enum" ? enums.find((e) => enumId(e) === selection.id) : undefined;
  return (
    <div className="space-y-3">
      <h3 className="text-sm font-semibold">Enums</h3>
      <ul className="space-y-0.5 text-xs">
        {enums.map((e) => (
          <li key={enumId(e)}>
            <button
              type="button"
              className={`w-full rounded px-1 py-0.5 text-left hover:bg-elevated ${current === e ? "bg-primary/20" : ""}`}
              onClick={() => select({ kind: "enum", id: enumId(e) })}
            >
              <span className="font-mono">{enumId(e)}</span> <span className="text-muted">({e.values.length})</span>
            </button>
          </li>
        ))}
      </ul>
      <form
        className="flex gap-1"
        onSubmit={(e) => {
          e.preventDefault();
          if (exec({ kind: "addEnum", name: name.trim(), values: ["valor"] })) {
            select({ kind: "enum", id: `public.${name.trim()}` });
            setName("");
          }
        }}
      >
        <input className={`${inputClass} flex-1 text-xs`} placeholder="enum nuevo" value={name} onChange={(e) => setName(e.target.value)} />
        <Button variant="secondary" className={small} disabled={!name.trim()}>
          + Enum
        </Button>
      </form>
      {current && (
        <Section title={enumId(current)}>
          <Row label="Nombre">
            <Field
              value={current.name}
              onCommit={(v) =>
                exec({ kind: "renameEnum", enum: enumId(current), name: v }) && select({ kind: "enum", id: `${current.schema}.${v}` })
              }
            />
          </Row>
          <Row label="Valores (uno por línea)">
            <Field
              multiline
              mono
              value={current.values.join("\n")}
              onCommit={(v) =>
                exec({
                  kind: "updateEnum",
                  enum: enumId(current),
                  values: v.split("\n").map((x) => x.trim()).filter(Boolean),
                })
              }
            />
          </Row>
          <p className="text-xs text-muted">
            PostgreSQL no puede quitar valores de un enum: la migración lo avisa.
          </p>
          <Button variant="danger" className={small} onClick={() => exec({ kind: "dropEnum", enum: enumId(current) }) && select({ kind: "enums" })}>
            Borrar enum
          </Button>
        </Section>
      )}
    </div>
  );
}
