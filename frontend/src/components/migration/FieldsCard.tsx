// Campos: de qué columna legacy sale cada atributo (columna del servicio) de
// una tabla enlazada. Dos listas, como en el mockup: se elige una columna a
// la izquierda y un atributo a la derecha para emparejarlos.
import { useState } from "react";

import { legacyKey, type LinkPair } from "./keys";
import {
  legacyTable,
  linkByLabel,
  setModuleColumn,
  setModuleTable,
  type Link,
  type ModuleMigration,
} from "../../lib/dbschema";
import { Card, inputClass } from "../ui";

export function FieldsCard({
  mig,
  link,
  setLink,
  selected,
  onSelect,
}: {
  mig: ModuleMigration;
  link: Link;
  setLink: (l: Link) => void;
  selected: LinkPair | null;
  onSelect: (p: LinkPair) => void;
}) {
  const [column, setColumn] = useState<string | null>(null);
  const pair =
    link.tables.find(
      (t) => (t.legacy_db ?? "") === selected?.db && t.legacy_table === selected?.table,
    ) ?? link.tables[0];
  if (!pair)
    return (
      <Card title="Campos">
        <p className="text-sm text-muted">Enlaza antes una tabla legacy con una del servicio.</p>
      </Card>
    );
  const db = pair.legacy_db ?? "";
  const legacy = legacyTable(mig.databases, db, pair.legacy_table);
  const term = mig.target.terms.find((t) => t.id === pair.term);
  const columns = pair.columns ?? [];
  const byColumn = new Map(columns.map((c) => [c.legacy_column, c]));
  const byAttribute = new Map(columns.map((c) => [c.attribute, c]));
  const link_ = (attribute: string) => {
    if (!column) return;
    setLink(setModuleColumn(link, db, pair.legacy_table, column, attribute));
    setColumn(null);
  };
  const item = "flex w-full items-center justify-between rounded px-2 py-1 text-left font-mono text-sm";
  return (
    <Card title="Campos">
      <div className="grid gap-3 sm:grid-cols-[1fr_3rem_1fr]">
        <select
          aria-label="Tabla legacy enlazada"
          className={`${inputClass} font-mono`}
          value={legacyKey(db, pair.legacy_table)}
          onChange={(e) => {
            const [d = "", t = ""] = e.target.value.split("|");
            setColumn(null);
            onSelect({ db: d, table: t });
          }}
        >
          {link.tables.map((t) => (
            <option key={legacyKey(t.legacy_db ?? "", t.legacy_table)} value={legacyKey(t.legacy_db ?? "", t.legacy_table)}>
              {t.legacy_db}.{t.legacy_table}
            </option>
          ))}
        </select>
        <span />
        <select
          aria-label="Tabla del servicio"
          className={`${inputClass} font-mono`}
          value={pair.term}
          onChange={(e) => setLink(setModuleTable(mig, link, db, pair.legacy_table, e.target.value))}
        >
          {mig.target.terms.map((t) => (
            <option key={t.id} value={t.id}>
              {mig.module}.{t.id} ({t.name})
            </option>
          ))}
        </select>

        <ul className="min-h-40 rounded-lg border border-line p-2">
          {!legacy && <li className="text-sm text-danger">La tabla ya no está en el schema de {db}.</li>}
          {legacy?.columns.map((c) => {
            const linked = byColumn.get(c.name);
            return (
              <li key={c.name}>
                <button
                  type="button"
                  className={`${item} ${
                    column === c.name ? "bg-primary/20" : linked ? "text-fg" : "text-muted hover:bg-elevated"
                  }`}
                  onClick={() => setColumn(column === c.name ? null : c.name)}
                  title={c.data_type}
                >
                  <span>{c.name}</span>
                  <span className="text-xs text-muted">{c.data_type}</span>
                </button>
              </li>
            );
          })}
        </ul>
        <span className="self-center text-center text-2xl text-muted">↔</span>
        <ul className="min-h-40 rounded-lg border border-line p-2">
          {term?.attributes.map((a) => {
            const from = byAttribute.get(a.id);
            return (
              <li key={a.id}>
                <button
                  type="button"
                  disabled={!column}
                  className={`${item} ${column ? "hover:bg-primary/10" : ""} ${from ? "text-fg" : "text-muted"}`}
                  onClick={() => link_(a.id)}
                >
                  <span>{a.id}</span>
                  <span className="text-xs text-muted">{a.type}</span>
                </button>
              </li>
            );
          })}
        </ul>
      </div>
      <p className="mt-2 text-xs text-muted">
        {column
          ? `Elige el campo de ${mig.module}.${pair.term} que sale de ${column}.`
          : "Elige una columna legacy y luego el campo del servicio."}
      </p>
      {columns.length > 0 && (
        <table className="mt-3 w-full text-sm">
          <tbody>
            {columns.map((c) => {
              const by = linkByLabel(c.by);
              return (
                <tr key={c.legacy_column} className="border-t border-line/60">
                  <td className="py-1 font-mono">{c.legacy_column}</td>
                  <td className="w-12 text-center text-lg">↔</td>
                  <td className="font-mono">{c.attribute}</td>
                  <td>
                    <span className={`rounded px-1.5 py-0.5 text-xs ${by.style}`} title={c.reason || undefined}>
                      {by.label}
                    </span>
                  </td>
                  <td className="text-right">
                    <button
                      type="button"
                      className="text-muted hover:text-danger"
                      aria-label={`Soltar ${c.legacy_column}`}
                      onClick={() => setLink(setModuleColumn(link, db, pair.legacy_table, c.legacy_column, null))}
                    >
                      ✕
                    </button>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      )}
      {term && (
        <p className="mt-2 text-xs text-muted">
          Sin columna: {term.attributes.filter((a) => !byAttribute.has(a.id)).map((a) => a.id).join(", ") || "ninguno"}.
          Toman el valor por defecto al migrar.
        </p>
      )}
    </Card>
  );
}
