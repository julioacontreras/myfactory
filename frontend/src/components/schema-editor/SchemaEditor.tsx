// Visual editor for a database schema (Edit tab of Database): tables as
// nodes, FKs as wires between columns and a panel with the details of the
// selection. Edits are local (with undo); on save, the server compares with
// the saved schema, shows the migration and writes schema.sql and
// changes/<date>.sql in a commit. It does not touch any live database.
//
// It also edits the tables of an internal service: they come from its
// vocabulary (each table is a term, each column an attribute) and saving
// writes its vocabulary.json, which loses the rules' approval.
import "@xyflow/react/dist/style.css";

import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import {
  Background,
  BackgroundVariant,
  type Connection,
  Controls,
  type Edge,
  MiniMap,
  type NodeTypes,
  ReactFlow,
  ReactFlowProvider,
  useNodesState,
  useReactFlow,
} from "@xyflow/react";

import {
  api,
  type Database,
  type DatabaseImported,
  type DatabaseSchema,
  type DatabaseSchemaPlan,
  type ModuleRulesSaved,
} from "../../api/client";
import type { Column, Schema } from "../../lib/dbschema";
import {
  apply,
  type EditorState,
  fkFromConnection,
  initEditor,
  isDirty,
  movePosition,
  type Op,
  onDeleteColor,
  type Positions,
  redo,
  toFlow,
  undo,
} from "../../lib/schemaEdit";
import { Button, ErrorText, inputClass } from "../ui";
import { Inspector } from "./Inspector";
import { autoLayout } from "./layout";
import { PlanDialog } from "./PlanDialog";
import type { Selection } from "./selection";
import { EditorContext, type TableFlowNode, TableNode } from "./TableNode";

/** What is edited: a project database or an internal service. */
export type EditorTarget =
  | { kind: "database"; name: string; db: Database | null; onSaved: (r: DatabaseImported) => void }
  | { kind: "service"; moduleId: string; module: string; onSaved: (r: ModuleRulesSaved) => void };

type Props = {
  projectId: string;
  target: EditorTarget;
};

const nodeTypes: NodeTypes = { table: TableNode };
const layoutKey = (project: string, t: EditorTarget) =>
  t.kind === "database" ? `schema-layout:${project}:${t.name}` : `schema-layout:${project}:service:${t.module}`;

/** Column types that fit in an attribute (and their lists). */
const SERVICE_TYPES = ["text", "bigint", "numeric", "boolean", "date", "timestamptz"].flatMap((t) => [t, `${t}[]`]);
const SERVICE_KEY: Column = { name: "_key", type: "text", nullable: false };
/** The `id` of each term: every new table gets it. */
const SERVICE_ID: Column = { name: "id", type: "text", nullable: false };

/** The Postgres schema of a service (`order-service` → `order_service`). */
export const serviceSchema = (module: string) => module.replaceAll("-", "_");

type Backend = {
  get: () => Promise<DatabaseSchema>;
  plan: (schema: Schema, renames: unknown) => Promise<DatabaseSchemaPlan>;
  save: (body: { base_commit: string; schema: Schema; renames: unknown; message: string }) => Promise<void>;
};

function backend(projectId: string, t: EditorTarget): Backend {
  if (t.kind === "database")
    return {
      get: () => api.getDatabaseSchema(projectId, t.name),
      plan: (schema, renames) => api.planDatabaseSchema(projectId, t.name, schema, renames),
      save: async (body) => t.onSaved(await api.saveDatabaseSchema(projectId, t.name, body)),
    };
  return {
    get: () => api.getModuleSchema(t.moduleId),
    plan: (schema, renames) => api.planModuleSchema(t.moduleId, schema, renames),
    save: async (body) => t.onSaved(await api.saveModuleSchema(t.moduleId, body)),
  };
}

function loadPositions(key: string): Positions {
  try {
    return JSON.parse(localStorage.getItem(key) ?? "{}") as Positions;
  } catch {
    return {};
  }
}

export function SchemaEditor(props: Props) {
  return (
    <ReactFlowProvider>
      <Editor {...props} />
    </ReactFlowProvider>
  );
}

function Editor({ projectId, target }: Props) {
  const flow = useReactFlow();
  const key = layoutKey(projectId, target);
  // The parent changes `key` when the target changes: reading it on mount is enough.
  const [io] = useState(() => backend(projectId, target));
  const service = target.kind === "service" ? serviceSchema(target.module) : null;
  const [st, setSt] = useState<EditorState | null>(null);
  const [commit, setCommit] = useState("");
  const [positions, setPositions] = useState<Positions>({});
  const [selection, setSelection] = useState<Selection>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [plan, setPlan] = useState<DatabaseSchemaPlan | null>(null);
  const [planning, setPlanning] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [newTable, setNewTable] = useState<{ name: string; at?: { x: number; y: number } } | null>(null);
  const newTableInput = useRef<HTMLInputElement>(null);

  const savePositions = useCallback(
    (p: Positions) => {
      setPositions(p);
      localStorage.setItem(key, JSON.stringify(p));
    },
    [key],
  );

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const r = await io.get();
      const schema = r.schema as Schema;
      const editor = initEditor(schema);
      let pos = loadPositions(key);
      const ids = editor.schema.tables.map((t) => `${t.schema}.${t.name}`);
      const missing = ids.filter((id) => !pos[id]);
      if (missing.length === ids.length) pos = await autoLayout(editor.schema);
      else if (missing.length) pos = { ...pos, ...(await autoLayout(editor.schema, {}, missing, pos)) };
      setSt(editor);
      setCommit(r.commit);
      savePositions(pos);
      setSelection(null);
      requestAnimationFrame(() => flow.fitView({ padding: 0.15 }));
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setLoading(false);
    }
  }, [io, key, savePositions, flow]);

  useEffect(() => {
    load();
  }, [load]);

  // Warn before leaving with unsaved changes.
  const dirty = st ? isDirty(st) : false;
  useEffect(() => {
    if (!dirty) return;
    const warn = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [dirty]);

  const run = useCallback(
    (op: Op): string | null => {
      if (!st) return "the schema has not loaded yet";
      const r = apply(st, op);
      if (typeof r === "string") return r;
      setSt(r);
      if (op.kind === "renameTable") {
        const t = st.schema.tables.find((x) => `${x.schema}.${x.name}` === op.table);
        const to = `${op.schema?.trim() || t?.schema}.${op.name}`;
        savePositions(movePosition(positions, op.table, to));
      }
      return null;
    },
    [st, positions, savePositions],
  );

  // Nodes: from schema and positions; React Flow handles dragging and measuring.
  const [nodes, setNodes, onNodesChange] = useNodesState<TableFlowNode>([]);
  const graph = useMemo(() => (st ? toFlow(st.schema, positions) : { nodes: [], edges: [] }), [st, positions]);
  useEffect(() => {
    setNodes((prev) => {
      const old = new Map(prev.map((n) => [n.id, n]));
      return graph.nodes.map((n) => {
        const o = old.get(n.id);
        return { ...n, measured: o?.measured, selected: o?.selected };
      });
    });
  }, [graph, setNodes]);

  const selectedFk = selection?.kind === "fk" ? selection : null;
  const edges: Edge[] = useMemo(
    () =>
      graph.edges.map((e) => {
        const sel = selectedFk && selectedFk.table === e.data.table && selectedFk.fk === e.data.fk;
        const style: CSSProperties = {
          stroke: onDeleteColor(e.data.onDelete),
          strokeWidth: sel ? 3.5 : 2,
          opacity: selectedFk && !sel ? 0.45 : 1,
        };
        return { ...e, style, zIndex: sel ? 10 : 0, interactionWidth: 14 };
      }),
    [graph, selectedFk],
  );

  const onConnect = useCallback(
    (c: Connection) => {
      if (!st) return;
      const op = fkFromConnection(st.schema, c.source, c.sourceHandle, c.target, c.targetHandle);
      if (typeof op === "string") return setError(op);
      const err = run(op);
      if (err) return setError(err);
      setError(null);
      if (op.kind === "addFk") {
        const t = st.schema.tables.find((x) => `${x.schema}.${x.name}` === op.table);
        setSelection({ kind: "fk", table: op.table, fk: t?.foreign_keys?.length ?? 0 });
      }
    },
    [st, run],
  );

  const deleteSelection = useCallback(() => {
    if (!selection) return;
    let err: string | null = null;
    switch (selection.kind) {
      case "table":
        if (!window.confirm(`Delete table ${selection.table}?`)) return;
        err = run({ kind: "dropTable", table: selection.table });
        break;
      case "column":
        err = run({ kind: "dropColumn", table: selection.table, column: selection.column });
        break;
      case "fk":
        err = run({ kind: "dropFk", table: selection.table, index: selection.fk });
        break;
      case "index":
        err = run({ kind: "dropIndex", table: selection.table, at: selection.at });
        break;
      default:
        return;
    }
    if (err) setError(err);
    else setSelection(selection.kind === "table" ? null : { kind: "table", table: selection.table });
  }, [selection, run]);

  // Keyboard: Delete removes the selection; ⌘Z / ⇧⌘Z undo and redo.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const el = e.target as HTMLElement | null;
      if (el && (el.tagName === "INPUT" || el.tagName === "TEXTAREA" || el.tagName === "SELECT")) return;
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "z") {
        e.preventDefault();
        setSt((s) => (s ? (e.shiftKey ? redo(s) : undo(s)) : s));
      } else if (e.key === "Delete" || e.key === "Backspace") {
        e.preventDefault();
        deleteSelection();
      } else if (e.key === "Escape") setSelection(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [deleteSelection]);

  const addTable = () => {
    if (!newTable || !st) return;
    const name = newTable.name.trim();
    const err = run(
      service
        ? { kind: "addTable", schema: service, name, columns: [SERVICE_KEY, SERVICE_ID], primary_key: [SERVICE_KEY.name] }
        : { kind: "addTable", name },
    );
    if (err) return setError(err);
    const id = `${service ?? "public"}.${name}`;
    const center = flow.screenToFlowPosition({ x: window.innerWidth / 2, y: window.innerHeight / 2 });
    savePositions({ ...positions, [id]: newTable.at ?? center });
    setSelection({ kind: "table", table: id });
    setNewTable(null);
    setError(null);
  };

  const arrange = async () => {
    if (!st) return;
    const sizes: Record<string, { width: number; height: number }> = {};
    for (const n of nodes) if (n.measured?.width && n.measured.height) sizes[n.id] = { width: n.measured.width, height: n.measured.height };
    savePositions(await autoLayout(st.schema, sizes));
    requestAnimationFrame(() => flow.fitView({ padding: 0.15, duration: 300 }));
  };

  const review = async () => {
    if (!st) return;
    setPlanning(true);
    setSaveError(null);
    try {
      setPlan(await io.plan(st.schema, st.renames));
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setPlanning(false);
    }
  };

  const save = async (message: string) => {
    if (!st) return;
    setSaving(true);
    setSaveError(null);
    try {
      await io.save({ base_commit: commit, schema: st.schema, renames: st.renames, message });
      setPlan(null);
      await load();
    } catch (e) {
      setSaveError((e as Error).message);
    } finally {
      setSaving(false);
    }
  };

  const ctx = useMemo(() => ({ selection, select: setSelection }), [selection]);

  if (loading && !st) return <p className="text-sm text-muted">Loading the schema…</p>;
  if (!st)
    return (
      <div className="space-y-3">
        <ErrorText error={error} />
        <Button variant="secondary" onClick={load}>
          Retry
        </Button>
      </div>
    );

  const changes = st.past.length;
  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center gap-2">
        {newTable ? (
          <form
            className="flex gap-1"
            onSubmit={(e) => {
              e.preventDefault();
              addTable();
            }}
          >
            <input
              ref={newTableInput}
              autoFocus
              className={`${inputClass} w-48 text-sm`}
              placeholder="table_name"
              value={newTable.name}
              onChange={(e) => setNewTable({ ...newTable, name: e.target.value })}
              onKeyDown={(e) => e.key === "Escape" && setNewTable(null)}
            />
            <Button disabled={!newTable.name.trim()}>Create</Button>
            <Button type="button" variant="secondary" onClick={() => setNewTable(null)}>
              Cancel
            </Button>
          </form>
        ) : (
          <Button variant="secondary" onClick={() => setNewTable({ name: "" })}>
            + Table
          </Button>
        )}
        <Button variant="secondary" onClick={() => setSelection({ kind: "enums" })}>
          Enums
        </Button>
        <span className="mx-1 h-6 w-px bg-line" />
        <Button variant="secondary" disabled={!st.past.length} onClick={() => setSt(undo(st))} title="Undo (⌘Z)">
          ↶
        </Button>
        <Button variant="secondary" disabled={!st.future.length} onClick={() => setSt(redo(st))} title="Redo (⇧⌘Z)">
          ↷
        </Button>
        <Button variant="secondary" onClick={arrange}>
          Arrange
        </Button>
        <Button variant="secondary" onClick={() => flow.fitView({ padding: 0.15, duration: 300 })}>
          Fit
        </Button>
        <div className="ml-auto flex items-center gap-2">
          <span className="text-xs text-muted">
            {dirty ? `${changes} unsaved change${changes === 1 ? "" : "s"}` : "No changes"} · commit{" "}
            <span className="font-mono">{commit.slice(0, 8)}</span>
          </span>
          <Button
            variant="secondary"
            disabled={!dirty}
            onClick={() => window.confirm("Discard all unsaved changes?") && load()}
          >
            Discard
          </Button>
          <Button disabled={!dirty || planning} onClick={review}>
            {planning ? "Comparing…" : "Review and save"}
          </Button>
        </div>
      </div>
      {service && (
        <p className="text-xs text-muted">
          The tables come from the vocabulary of <span className="font-mono">{target.kind === "service" && target.module}</span>:
          each table is a term (with its <span className="font-mono">_key</span>), each column an attribute, an FK
          from <span className="font-mono">&lt;attribute&gt;_key</span> is a ref, and a table{" "}
          <span className="font-mono">&lt;term&gt;__&lt;attribute&gt;</span> is a list of refs. Indexes, UNIQUE and CHECK
          do not fit in the vocabulary. Saving writes <span className="font-mono">rules/vocabulary.json</span>.
        </p>
      )}
      <ErrorText error={error} />

      <EditorContext.Provider value={ctx}>
        <div className="flex h-[72vh] overflow-hidden rounded-xl border border-line bg-bg">
          <div
            className="relative flex-1"
            onDoubleClick={(e) => {
              if (!(e.target as HTMLElement).classList.contains("react-flow__pane")) return;
              setNewTable({ name: "", at: flow.screenToFlowPosition({ x: e.clientX, y: e.clientY }) });
              requestAnimationFrame(() => newTableInput.current?.focus());
            }}
          >
            <ReactFlow
              className="dark"
              style={
                {
                  "--xy-background-color": "#0b1020",
                  "--xy-edge-stroke": "#4d9bff",
                  "--xy-connectionline-stroke": "#4d9bff",
                  "--xy-connectionline-stroke-width": "2",
                } as CSSProperties
              }
              nodes={nodes}
              edges={edges}
              nodeTypes={nodeTypes}
              onNodesChange={onNodesChange}
              onNodeDragStop={(_, node) => {
                const moved = Object.fromEntries(
                  flow.getNodes().filter((n) => n.selected || n.id === node.id).map((n) => [n.id, n.position]),
                );
                savePositions({ ...positions, ...moved });
              }}
              onConnect={onConnect}
              onEdgeClick={(_, e) => {
                const d = e.data as { table: string; fk: number };
                setSelection({ kind: "fk", table: d.table, fk: d.fk });
              }}
              onPaneClick={() => setSelection(null)}
              deleteKeyCode={null}
              zoomOnDoubleClick={false}
              minZoom={0.1}
              maxZoom={2}
              proOptions={{ hideAttribution: true }}
            >
              <Background variant={BackgroundVariant.Lines} gap={28} color="#18223a" />
              <Controls showInteractive={false} />
              <MiniMap
                pannable
                zoomable
                nodeColor={(n) => (n.id === (selection && "table" in selection ? selection.table : "") ? "#006cfc" : "#29364d")}
                maskColor="rgba(11,16,32,0.7)"
                style={{ background: "#151d30" }}
              />
            </ReactFlow>
            <Legend />
          </div>
          <Inspector
            schema={st.schema}
            selection={selection}
            select={setSelection}
            run={run}
            types={service ? SERVICE_TYPES : undefined}
          />
        </div>
      </EditorContext.Provider>

      {plan && (
        <PlanDialog
          plan={plan}
          target={target}
          saving={saving}
          error={saveError}
          onSave={save}
          onClose={() => setPlan(null)}
        />
      )}
    </div>
  );
}

function Legend() {
  const items: [string, string][] = [
    ["NO ACTION", "#4d9bff"],
    ["RESTRICT", "#c084fc"],
    ["CASCADE", "#f87171"],
    ["SET NULL", "#fbbf24"],
  ];
  return (
    <div className="pointer-events-none absolute left-3 top-3 flex gap-3 rounded-lg border border-line bg-surface/90 px-3 py-1.5 text-[10px] text-muted">
      <span>ON DELETE:</span>
      {items.map(([l, c]) => (
        <span key={l} className="flex items-center gap-1">
          <span className="inline-block h-0.5 w-4" style={{ background: c }} />
          {l}
        </span>
      ))}
    </div>
  );
}
