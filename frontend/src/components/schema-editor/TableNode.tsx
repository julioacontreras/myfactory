// Una tabla en el lienzo del editor: cabecera, una fila por columna con un
// conector a cada lado (izquierda: le llegan FKs; derecha: salen) y, al pie,
// sus índices.
import { createContext, memo, useContext } from "react";
import { Handle, type Node, type NodeProps, Position } from "@xyflow/react";

import {
  FAMILY_COLOR,
  handleIn,
  handleOut,
  indexColumn,
  isDesc,
  NODE_WIDTH,
  type TableNodeData,
  typeFamily,
} from "../../lib/schemaEdit";
import type { Selection } from "./selection";

export type TableFlowNode = Node<TableNodeData, "table">;

/** Lo que el nodo necesita del editor. */
export const EditorContext = createContext<{
  selection: Selection;
  select: (s: Selection) => void;
}>({ selection: null, select: () => {} });

const handleStyle = {
  width: 9,
  height: 9,
  borderRadius: 2,
  border: "1px solid #0b1020",
};

function TableNodeView({ id, data, selected }: NodeProps<TableFlowNode>) {
  const { selection, select } = useContext(EditorContext);
  const t = data.table;
  const pk = new Set(t.primary_key ?? []);
  const fks = new Set(data.fkColumns);
  const uniques = new Set(data.uniqueColumns);
  const active = selected || (selection && "table" in selection && selection.table === id);

  return (
    <div
      style={{ width: NODE_WIDTH }}
      className={`overflow-hidden rounded-lg border bg-surface text-xs shadow-lg shadow-black/40 ${
        active ? "border-primary" : data.errors ? "border-danger/70" : "border-line"
      }`}
    >
      <header
        onClick={(e) => {
          e.stopPropagation();
          select({ kind: "table", table: id });
        }}
        className="flex items-center gap-2 bg-[#1d3a63] px-3 py-2"
        title={t.comment}
      >
        <span className="grid h-5 w-5 place-items-center rounded bg-black/30 text-[10px] text-link">▦</span>
        <span className="min-w-0 flex-1 truncate font-semibold text-fg">
          {t.schema !== "public" && <span className="font-normal text-muted">{t.schema}.</span>}
          {t.name}
        </span>
        {data.errors > 0 && (
          <span className="rounded bg-danger/20 px-1.5 text-[10px] text-danger">{data.errors}</span>
        )}
      </header>
      <ul>
        {t.columns.map((c) => {
          const color = FAMILY_COLOR[typeFamily(c.type, data.enums)];
          const isSel =
            selection?.kind === "column" && selection.table === id && selection.column === c.name;
          return (
            <li
              key={c.name}
              onClick={(e) => {
                e.stopPropagation();
                select({ kind: "column", table: id, column: c.name });
              }}
              className={`relative flex h-6 cursor-pointer items-center gap-1.5 px-3 ${
                isSel ? "bg-primary/20" : "hover:bg-elevated"
              }`}
              title={c.comment}
            >
              <Handle
                type="target"
                position={Position.Left}
                id={handleIn(c.name)}
                style={{ ...handleStyle, background: color, left: -5 }}
              />
              <span className="w-3 text-center text-[10px] text-warn">{pk.has(c.name) ? "🔑" : ""}</span>
              <span className={`min-w-0 truncate ${fks.has(c.name) ? "text-link" : "text-fg"}`}>{c.name}</span>
              <span className="ml-auto shrink-0 truncate font-mono text-[10px]" style={{ color, maxWidth: 120 }}>
                {c.type}
              </span>
              {c.nullable && <span className="text-[10px] text-muted">?</span>}
              {uniques.has(c.name) && <span className="text-[10px] font-semibold text-violet">U</span>}
              {c.default && (
                <span className="max-w-14 truncate font-mono text-[10px] text-muted/70" title={c.default}>
                  ({c.default})
                </span>
              )}
              <Handle
                type="source"
                position={Position.Right}
                id={handleOut(c.name)}
                style={{ ...handleStyle, background: color, right: -5 }}
              />
            </li>
          );
        })}
      </ul>
      {(t.indexes?.length ?? 0) > 0 && (
        <ul className="border-t border-line/70 bg-bg/40 py-1">
          {t.indexes!.map((ix, i) => {
            const isSel = selection?.kind === "index" && selection.table === id && selection.at === i;
            return (
              <li
                key={i}
                onClick={(e) => {
                  e.stopPropagation();
                  select({ kind: "index", table: id, at: i });
                }}
                className={`flex h-5 cursor-pointer items-center gap-1.5 px-3 text-[10px] ${
                  isSel ? "bg-primary/20" : "hover:bg-elevated"
                }`}
              >
                <span className="text-warn">⚡</span>
                <span className="truncate text-muted">{ix.name ?? "índice"}</span>
                <span className="ml-auto truncate font-mono text-fg/80">
                  ({ix.columns.map((c) => (isDesc(c) ? `${indexColumn(c)}↓` : c)).join(", ")})
                </span>
                {ix.unique && <span className="font-semibold text-violet">U</span>}
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}

export const TableNode = memo(TableNodeView);
