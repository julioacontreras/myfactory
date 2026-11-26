// Colocar las tablas del editor con ELK (capas de izquierda a derecha: cada
// tabla a la izquierda de las tablas a las que apunta). Se carga solo al
// ordenar, para no meter ELK en el bundle de la página.
import type { Schema } from "../../lib/dbschema";
import { tableId } from "../../lib/dbschema";
import { NODE_WIDTH, nodeHeight, type Positions } from "../../lib/schemaEdit";

export async function autoLayout(
  s: Schema,
  sizes: Record<string, { width: number; height: number }> = {},
  only?: string[],
  fixed: Positions = {},
): Promise<Positions> {
  const { default: ELK } = await import("elkjs/lib/elk.bundled.js");
  const elk = new ELK();
  const ids = new Set(s.tables.map(tableId));
  const graph = {
    id: "root",
    layoutOptions: {
      "elk.algorithm": "layered",
      "elk.direction": "LEFT",
      "elk.spacing.nodeNode": "48",
      "elk.layered.spacing.nodeNodeBetweenLayers": "120",
      "elk.layered.considerModelOrder.strategy": "NODES_AND_EDGES",
    },
    children: s.tables.map((t) => {
      const id = tableId(t);
      return {
        id,
        width: sizes[id]?.width ?? NODE_WIDTH,
        height: sizes[id]?.height ?? nodeHeight(t),
      };
    }),
    edges: s.tables.flatMap((t) =>
      (t.foreign_keys ?? [])
        .filter((fk) => ids.has(fk.ref_table) && fk.ref_table !== tableId(t))
        .map((fk, i) => ({ id: `${tableId(t)}:${i}`, sources: [tableId(t)], targets: [fk.ref_table] })),
    ),
  };
  const out = await elk.layout(graph);
  const pos: Positions = {};
  for (const n of out.children ?? []) pos[n.id] = { x: n.x ?? 0, y: n.y ?? 0 };
  if (!only) return pos;
  // Solo las que no tenían sitio: debajo de las que ya lo tienen.
  const bottom = Math.max(0, ...Object.values(fixed).map((p) => p.y)) + 360;
  const res: Positions = {};
  only.forEach((id, i) => {
    res[id] = { x: (i % 4) * (NODE_WIDTH + 80), y: bottom + Math.floor(i / 4) * 320 };
  });
  return res;
}
