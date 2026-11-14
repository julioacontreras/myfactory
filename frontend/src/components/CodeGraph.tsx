// Grafo de una carpeta (un módulo o legacy/): carpetas, ficheros, imports,
// paquetes, endpoints y símbolos, dibujado con cytoscape.
import cytoscape, { type Core, type ElementDefinition } from "cytoscape";
import { useEffect, useMemo, useRef, useState } from "react";

import { api, type Graph, type GraphNode } from "../api/client";
import { shortCommit } from "../lib/format";
import { Button, ErrorText, inputClass } from "./ui";

/** Tipos de nodo, con su color (tokens de la familia MyGraph). */
const KINDS = [
  { kind: "dir", label: "Carpetas", color: "#94a3b8" },
  { kind: "file", label: "Ficheros", color: "#006cfc" },
  { kind: "endpoint", label: "Endpoints", color: "#4ade80" },
  { kind: "package", label: "Paquetes", color: "#8b2cf5" },
  { kind: "symbol", label: "Símbolos", color: "#fbbf24" },
] as const;

const EDGE_COLOR: Record<string, string> = {
  CONTAINS: "#3b4a63",
  IMPORTS: "#4d9bff",
  USES: "#a970ff",
  EXPOSES: "#4ade80",
  DEFINES: "#fbbf24",
};

const EDGE_LABEL: Record<string, string> = {
  CONTAINS: "contiene",
  IMPORTS: "importa",
  USES: "usa",
  EXPOSES: "expone",
  DEFINES: "define",
};

type Kind = (typeof KINDS)[number]["kind"];

/** Elementos de cytoscape con los tipos de nodo visibles. */
export function toElements(graph: Graph, visible: Set<string>): ElementDefinition[] {
  const nodes = graph.nodes.filter((n) => visible.has(n.kind));
  const ids = new Set(nodes.map((n) => n.id));
  return [
    ...nodes.map((n) => ({ data: { id: n.id, label: n.label, kind: n.kind } })),
    ...graph.edges
      .filter((e) => ids.has(e.source) && ids.has(e.target))
      .map((e) => ({ data: { id: `${e.kind}:${e.source}->${e.target}`, source: e.source, target: e.target, kind: e.kind } })),
  ];
}

const STYLE: cytoscape.StylesheetJson = [
  {
    selector: "node",
    style: {
      label: "data(label)",
      color: "#cbd5e1",
      "font-size": 9,
      "text-valign": "bottom",
      "text-margin-y": 3,
      "text-max-width": "120px",
      "text-wrap": "ellipsis",
      width: 14,
      height: 14,
      "border-width": 0,
    },
  },
  ...KINDS.map((k) => ({ selector: `node[kind = "${k.kind}"]`, style: { "background-color": k.color } })),
  { selector: 'node[kind = "dir"]', style: { shape: "round-rectangle", width: 18, height: 12 } },
  { selector: 'node[kind = "endpoint"]', style: { shape: "diamond" } },
  { selector: 'node[kind = "package"]', style: { shape: "hexagon", width: 16, height: 16 } },
  { selector: 'node[kind = "symbol"]', style: { width: 8, height: 8, "font-size": 7 } },
  {
    selector: "edge",
    style: {
      width: 1,
      "curve-style": "bezier",
      "target-arrow-shape": "triangle",
      "arrow-scale": 0.6,
      opacity: 0.7,
    },
  },
  ...Object.entries(EDGE_COLOR).map(([kind, color]) => ({
    selector: `edge[kind = "${kind}"]`,
    style: { "line-color": color, "target-arrow-color": color },
  })),
  { selector: 'edge[kind = "CONTAINS"]', style: { "target-arrow-shape": "none" } },
  { selector: ".faded", style: { opacity: 0.12 } },
  { selector: "node:selected", style: { "border-width": 2, "border-color": "#f8fafc" } },
  { selector: ".match", style: { "border-width": 2, "border-color": "#f8fafc", "font-size": 12, color: "#f8fafc" } },
];

export function CodeGraph({
  projectId,
  prefix,
  onOpenFile,
}: {
  projectId: string;
  /** Carpeta del grafo: la de un módulo o legacy. */
  prefix: string;
  onOpenFile: (path: string) => void;
}) {
  const container = useRef<HTMLDivElement>(null);
  const cy = useRef<Core | null>(null);
  const [graph, setGraph] = useState<Graph | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [visible, setVisible] = useState<Set<string>>(new Set(["dir", "file", "endpoint", "package"]));
  const [selected, setSelected] = useState<GraphNode | null>(null);
  const [search, setSearch] = useState("");
  const symbols = visible.has("symbol");

  useEffect(() => {
    setError(null);
    api
      .getGraph(projectId, { prefix, symbols, maxNodes: symbols ? 3000 : 1500 })
      .then(setGraph)
      .catch((e: Error) => setError(e.message));
  }, [projectId, prefix, symbols]);

  const byId = useMemo(() => new Map(graph?.nodes.map((n) => [n.id, n]) ?? []), [graph]);
  const counts = useMemo(() => {
    const c: Record<string, number> = {};
    for (const n of graph?.nodes ?? []) c[n.kind] = (c[n.kind] ?? 0) + 1;
    return c;
  }, [graph]);

  // Dibujo: se rehace al cambiar los datos o los tipos visibles.
  useEffect(() => {
    if (!container.current || !graph) return;
    const instance = cytoscape({
      container: container.current,
      elements: toElements(graph, visible),
      style: STYLE,
      layout: { name: "cose", animate: false, nodeRepulsion: () => 9000, idealEdgeLength: () => 60, numIter: 1500 },
      wheelSensitivity: 0.3,
      minZoom: 0.05,
      maxZoom: 4,
    });
    instance.on("tap", "node", (e) => {
      const node = byId.get(e.target.id());
      setSelected(node ?? null);
      // Resalta el nodo y sus vecinos.
      instance.elements().addClass("faded");
      e.target.closedNeighborhood().removeClass("faded");
    });
    instance.on("tap", (e) => {
      if (e.target === instance) {
        setSelected(null);
        instance.elements().removeClass("faded");
      }
    });
    cy.current = instance;
    return () => {
      instance.destroy();
      cy.current = null;
    };
  }, [graph, visible, byId]);

  // Búsqueda por nombre.
  useEffect(() => {
    const c = cy.current;
    if (!c) return;
    c.nodes().removeClass("match");
    const q = search.trim().toLowerCase();
    if (!q) return;
    const found = c.nodes().filter((n) => String(n.data("label")).toLowerCase().includes(q));
    found.addClass("match");
    if (found.length > 0 && found.length < 50) c.fit(found, 80);
  }, [search, graph, visible]);

  const toggle = (kind: Kind) =>
    setVisible((v) => {
      const next = new Set(v);
      if (next.has(kind)) next.delete(kind);
      else next.add(kind);
      return next;
    });

  if (error) return <ErrorText error={error} />;
  if (!graph) return <p className="text-sm text-muted">Cargando el grafo…</p>;
  if (graph.nodes.length === 0)
    return <p className="text-sm text-muted">El grafo de {prefix}/ está vacío: todavía no hay código analizado.</p>;

  const neighbours = selected
    ? graph.edges
        .filter((e) => e.source === selected.id || e.target === selected.id)
        .filter((e) => e.kind !== "CONTAINS")
        .slice(0, 30)
    : [];

  return (
    <div>
      <div className="mb-3 flex flex-wrap items-center gap-2">
        {KINDS.map((k) => (
          <button
            key={k.kind}
            onClick={() => toggle(k.kind)}
            className={`flex items-center gap-1.5 rounded-full border px-2.5 py-1 text-xs ${visible.has(k.kind) ? "border-line bg-elevated text-fg" : "border-line/50 text-muted/60"}`}
          >
            <span className="h-2 w-2 rounded-full" style={{ background: k.color }} />
            {k.label}
            {counts[k.kind] !== undefined && <span className="text-muted">{counts[k.kind]}</span>}
          </button>
        ))}
        <input
          className={`${inputClass} ml-auto max-w-56`}
          placeholder="Buscar nodo…"
          value={search}
          onChange={(e) => setSearch(e.target.value)}
        />
        <Button variant="secondary" onClick={() => cy.current?.fit(undefined, 30)}>
          Encajar
        </Button>
      </div>
      {!graph.analyzed_commit && (
        <p className="mb-2 text-xs text-warn">
          Aún no hay análisis: solo se ven carpetas y ficheros. Lanza un análisis desde Analyze.
        </p>
      )}
      {graph.analyzed_commit && graph.analyzed_commit !== graph.commit && (
        <p className="mb-2 text-xs text-warn">
          El análisis es del commit {shortCommit(graph.analyzed_commit)}; el workspace está en {shortCommit(graph.commit)}.
        </p>
      )}
      {graph.truncated && <p className="mb-2 text-xs text-warn">El grafo es grande: se muestra solo una parte.</p>}
      <div className="grid grid-cols-[1fr_16rem] gap-4">
        <div ref={container} className="h-[600px] rounded-lg border border-line bg-bg" />
        <aside className="max-h-[600px] overflow-auto text-sm">
          {selected ? (
            <div className="space-y-2">
              <p className="text-xs uppercase tracking-wide text-muted">{KINDS.find((k) => k.kind === selected.kind)?.label}</p>
              <p className="break-words font-medium">{selected.label}</p>
              {selected.path && <p className="break-all font-mono text-xs text-muted">{selected.path}</p>}
              {selected.detail && <p className="text-xs text-muted">{selected.detail}</p>}
              {selected.line > 0 && (
                <p className="text-xs text-muted">{selected.kind === "file" ? `${selected.line} líneas` : `línea ${selected.line}`}</p>
              )}
              {selected.path && selected.kind !== "dir" && (
                <Button variant="secondary" onClick={() => onOpenFile(selected.path)}>
                  Abrir fichero
                </Button>
              )}
              {neighbours.length > 0 && (
                <ul className="mt-3 space-y-1 border-t border-line pt-3 text-xs">
                  {neighbours.map((e) => {
                    const out = e.source === selected.id;
                    const other = byId.get(out ? e.target : e.source);
                    return (
                      <li key={`${e.kind}${e.source}${e.target}`}>
                        <span className="text-muted">{out ? EDGE_LABEL[e.kind] : `← ${EDGE_LABEL[e.kind]}`}</span>{" "}
                        {other?.label ?? (out ? e.target : e.source)}
                      </li>
                    );
                  })}
                </ul>
              )}
            </div>
          ) : (
            <p className="text-muted">
              Pulsa un nodo para ver sus relaciones. Rueda para acercar, arrastra para mover.
            </p>
          )}
        </aside>
      </div>
    </div>
  );
}
