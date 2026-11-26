import { describe, expect, it } from "vitest";
import type { Schema } from "./dbschema";
import {
  apply,
  type EditorState,
  fkFromConnection,
  initEditor,
  isDirty,
  issues,
  type Op,
  redo,
  retype,
  toFlow,
  typeFamily,
  undo,
} from "./schemaEdit";

const BASE: Schema = {
  version: "dbschema/v1",
  tables: [
    {
      schema: "public",
      name: "orders",
      columns: [
        { name: "id", type: "bigint", nullable: false },
        { name: "customer_id", type: "bigint", nullable: false },
        { name: "starts_at", type: "timestamp with time zone", nullable: true },
        { name: "estado", type: "public.estado", nullable: false },
      ],
      primary_key: ["id"],
      foreign_keys: [{ columns: ["customer_id"], ref_table: "public.customers", ref_columns: ["id"] }],
      indexes: [{ name: "orders_by_date", columns: ["customer_id", "starts_at DESC"], unique: false }],
    },
    {
      schema: "public",
      name: "customers",
      columns: [
        { name: "id", type: "bigint", nullable: false },
        { name: "email", type: "text", nullable: false },
      ],
      primary_key: ["id"],
      uniques: [["email"]],
    },
  ],
  enums: [{ schema: "public", name: "estado", values: ["nuevo", "pagado"] }],
};

/** Aplica las operaciones en orden; falla si alguna no se puede. */
function run(ops: Op[], st: EditorState = initEditor(BASE)): EditorState {
  for (const op of ops) {
    const r = apply(st, op);
    if (typeof r === "string") throw new Error(r);
    st = r;
  }
  return st;
}

const table = (st: EditorState, id: string) => st.schema.tables.find((t) => `${t.schema}.${t.name}` === id)!;

describe("schemaEdit", () => {
  it("ordena las tablas y empieza sin cambios", () => {
    const st = initEditor(BASE);
    expect(st.schema.tables.map((t) => t.name)).toEqual(["customers", "orders"]);
    expect(isDirty(st)).toBe(false);
  });

  it("renombrar una columna cambia la PK, los índices y las FKs, y se apunta", () => {
    const st = run([
      { kind: "renameColumn", table: "public.orders", column: "starts_at", name: "placed_at" },
      { kind: "renameColumn", table: "public.customers", column: "id", name: "customer_id" },
    ]);
    expect(table(st, "public.orders").indexes![0]!.columns).toEqual(["customer_id", "placed_at DESC"]);
    expect(table(st, "public.customers").primary_key).toEqual(["customer_id"]);
    expect(table(st, "public.orders").foreign_keys![0]!.ref_columns).toEqual(["customer_id"]);
    expect(st.renames.columns).toEqual([
      { table: "public.orders", from: "starts_at", to: "placed_at" },
      { table: "public.customers", from: "id", to: "customer_id" },
    ]);
  });

  it("encadena renombres y quita los que vuelven al nombre de antes", () => {
    let st = run([
      { kind: "renameColumn", table: "public.orders", column: "starts_at", name: "a" },
      { kind: "renameColumn", table: "public.orders", column: "a", name: "b" },
    ]);
    expect(st.renames.columns).toEqual([{ table: "public.orders", from: "starts_at", to: "b" }]);
    st = run([{ kind: "renameColumn", table: "public.orders", column: "b", name: "starts_at" }], st);
    expect(st.renames.columns).toEqual([]);
  });

  it("renombrar una tabla cambia las FKs que apuntan a ella y los renombres de sus columnas", () => {
    const st = run([
      { kind: "renameColumn", table: "public.customers", column: "email", name: "correo" },
      { kind: "renameTable", table: "public.customers", name: "clientes" },
    ]);
    expect(table(st, "public.orders").foreign_keys![0]!.ref_table).toBe("public.clientes");
    expect(st.renames.tables).toEqual([{ from: "public.customers", to: "public.clientes" }]);
    expect(st.renames.columns).toEqual([{ table: "public.clientes", from: "email", to: "correo" }]);
  });

  it("lo creado en el editor no cuenta como renombre", () => {
    const st = run([
      { kind: "addTable", name: "payments" },
      { kind: "addColumn", table: "public.payments", column: { name: "amount", type: "numeric", nullable: true } },
      { kind: "renameColumn", table: "public.payments", column: "amount", name: "total" },
      { kind: "renameTable", table: "public.payments", name: "pagos" },
      { kind: "addColumn", table: "public.orders", column: { name: "note", type: "text", nullable: true } },
      { kind: "renameColumn", table: "public.orders", column: "note", name: "notes" },
    ]);
    expect(st.renames).toEqual({ tables: [], columns: [], enums: [] });
    expect(table(st, "public.pagos").columns.map((c) => c.name)).toEqual(["id", "total"]);
    expect(table(st, "public.pagos").primary_key).toEqual(["id"]);
  });

  it("borrar una tabla quita las FKs que apuntan a ella", () => {
    const st = run([{ kind: "dropTable", table: "public.customers" }]);
    expect(st.schema.tables.map((t) => t.name)).toEqual(["orders"]);
    expect(table(st, "public.orders").foreign_keys).toEqual([]);
  });

  it("borrar una tabla renombrada la quita con su nombre de antes", () => {
    const st = run([
      { kind: "renameTable", table: "public.customers", name: "clientes" },
      { kind: "dropTable", table: "public.clientes" },
    ]);
    expect(st.renames.tables).toEqual([]);
  });

  it("borrar una columna quita la PK, los índices, los UNIQUE y las FKs que la usan", () => {
    const st = run([
      { kind: "dropColumn", table: "public.orders", column: "starts_at" },
      { kind: "dropColumn", table: "public.customers", column: "id" },
    ]).schema;
    const orders = st.tables.find((t) => t.name === "orders")!;
    const customers = st.tables.find((t) => t.name === "customers")!;
    expect(orders.indexes).toEqual([]);
    expect(orders.foreign_keys).toEqual([]);
    expect(customers.primary_key).toEqual([]);
    expect(customers.uniques).toEqual([["email"]]);
  });

  it("no deja una tabla sin columnas", () => {
    const st = run([{ kind: "dropColumn", table: "public.customers", column: "email" }]);
    expect(apply(st, { kind: "dropColumn", table: "public.customers", column: "id" })).toMatch(/al menos una/);
  });

  it("rechaza nombres repetidos o no válidos", () => {
    const st = initEditor(BASE);
    expect(apply(st, { kind: "addTable", name: "orders" })).toMatch(/ya hay/);
    expect(apply(st, { kind: "addTable", name: "mal nombre" })).toMatch(/no es un nombre válido/);
    expect(apply(st, { kind: "renameColumn", table: "public.orders", column: "id", name: "estado" })).toMatch(
      /ya hay/,
    );
  });

  it("una tabla nueva puede llevar su esquema y su clave (la de un servicio)", () => {
    const st = run([
      {
        kind: "addTable",
        schema: "order_service",
        name: "invoice",
        columns: [{ name: "_key", type: "text", nullable: false }],
        primary_key: ["_key"],
      },
    ]);
    const t = table(st, "order_service.invoice");
    expect(t.columns).toEqual([{ name: "_key", type: "text", nullable: false }]);
    expect(t.primary_key).toEqual(["_key"]);
  });

  it("la clave primaria pone NOT NULL", () => {
    const st = run([{ kind: "setPrimaryKey", table: "public.orders", columns: ["id", "starts_at"] }]);
    expect(table(st, "public.orders").columns.find((c) => c.name === "starts_at")!.nullable).toBe(false);
  });

  it("FKs: comprueba columnas y destino, y quita el NO ACTION", () => {
    const st = initEditor(BASE);
    expect(
      apply(st, { kind: "addFk", table: "public.orders", fk: { columns: ["id"], ref_table: "public.nope" } }),
    ).toMatch(/no existe/);
    expect(
      apply(st, {
        kind: "addFk",
        table: "public.orders",
        fk: { columns: ["id", "customer_id"], ref_table: "public.customers" },
      }),
    ).toMatch(/apunta a 1/);
    const ok = run(
      [{ kind: "updateFk", table: "public.orders", index: 0, fk: { columns: ["customer_id"], ref_table: "public.customers", on_delete: "NO ACTION" } }],
      st,
    );
    expect(table(ok, "public.orders").foreign_keys).toEqual([{ columns: ["customer_id"], ref_table: "public.customers" }]);
  });

  it("índices, UNIQUE y CHECK", () => {
    const st = run([
      { kind: "addIndex", table: "public.orders", index: { name: "orders_estado", columns: ["estado", "starts_at DESC"] } },
      { kind: "addUnique", table: "public.orders", columns: ["customer_id", "starts_at"] },
      { kind: "addCheck", table: "public.orders", expr: " id > 0 " },
      { kind: "dropIndex", table: "public.orders", at: 0 },
    ]);
    const t = table(st, "public.orders");
    expect(t.indexes).toEqual([{ name: "orders_estado", columns: ["estado", "starts_at DESC"], unique: false }]);
    expect(t.uniques).toEqual([["customer_id", "starts_at"]]);
    expect(t.checks).toEqual(["id > 0"]);
    expect(
      apply(st, { kind: "addIndex", table: "public.orders", index: { columns: ["ghost"] } }),
    ).toMatch(/ghost no existe/);
  });

  it("enums: renombrar cambia el tipo de sus columnas; no se borra si se usa", () => {
    const st = run([{ kind: "renameEnum", enum: "public.estado", name: "order_state" }]);
    expect(table(st, "public.orders").columns.find((c) => c.name === "estado")!.type).toBe("public.order_state");
    expect(st.renames.enums).toEqual([{ from: "public.estado", to: "public.order_state" }]);
    expect(apply(st, { kind: "dropEnum", enum: "public.order_state" })).toMatch(/lo usan public.orders.estado/);
    expect(apply(st, { kind: "updateEnum", enum: "public.order_state", values: ["a", "a"] })).toMatch(/repetidos/);
  });

  it("retype reconoce el enum con y sin esquema y como array", () => {
    expect(retype("estado", "public.estado", "public.e2")).toBe("public.e2");
    expect(retype('"public"."estado"[]', "public.estado", "public.e2")).toBe("public.e2[]");
    expect(retype("text", "public.estado", "public.e2")).toBeNull();
  });

  it("deshacer y rehacer", () => {
    const st = run([
      { kind: "addTable", name: "a" },
      { kind: "renameTable", table: "public.a", name: "b" },
    ]);
    const u1 = undo(st);
    expect(u1.schema.tables.some((t) => t.name === "a")).toBe(true);
    const u2 = undo(u1);
    expect(isDirty(u2)).toBe(false);
    expect(undo(u2)).toBe(u2);
    const r = redo(redo(u2));
    expect(r.schema.tables.some((t) => t.name === "b")).toBe(true);
    // Una operación nueva borra lo que se podía rehacer.
    const n = run([{ kind: "addTable", name: "c" }], u1);
    expect(n.future).toEqual([]);
  });

  it("toFlow: un nodo por tabla y una arista por columna de cada FK", () => {
    const st = initEditor(BASE);
    const { nodes, edges } = toFlow(st.schema, { "public.orders": { x: 5, y: 6 } });
    expect(nodes.map((n) => n.id)).toEqual(["public.customers", "public.orders"]);
    expect(nodes[1]!.position).toEqual({ x: 5, y: 6 });
    expect(nodes[0]!.data.uniqueColumns).toEqual(["email"]);
    expect(edges).toEqual([
      {
        id: "fk:public.orders:0:0",
        source: "public.orders",
        target: "public.customers",
        sourceHandle: "out:customer_id",
        targetHandle: "in:id",
        data: { table: "public.orders", fk: 0, onDelete: "NO ACTION" },
      },
    ]);
  });

  it("unir dos columnas crea una FK en cualquier sentido", () => {
    const s = initEditor(BASE).schema;
    const want = {
      kind: "addFk",
      table: "public.customers",
      fk: { columns: ["email"], ref_table: "public.orders", ref_columns: ["id"] },
    };
    expect(fkFromConnection(s, "public.customers", "out:email", "public.orders", "in:id")).toEqual(want);
    expect(fkFromConnection(s, "public.orders", "in:id", "public.customers", "out:email")).toEqual(want);
    expect(fkFromConnection(s, "public.orders", "out:customer_id", "public.customers", "in:id")).toMatch(/ya está/);
  });

  it("issues: FKs rotas y tablas sin PK", () => {
    const s = structuredClone(BASE);
    s.tables[0]!.foreign_keys![0]!.ref_table = "public.nope";
    delete s.tables[1]!.primary_key;
    const found = issues(s).map((i) => `${i.level} ${i.at}: ${i.message}`);
    expect(found).toContain("error public.orders: FK: la tabla public.nope no existe");
    expect(found).toContain("warning public.customers: no tiene clave primaria");
  });

  it("typeFamily", () => {
    const enums = BASE.enums!;
    expect(typeFamily("uuid")).toBe("id");
    expect(typeFamily("character varying(255)")).toBe("text");
    expect(typeFamily("numeric(10,2)")).toBe("number");
    expect(typeFamily("timestamp with time zone")).toBe("time");
    expect(typeFamily("jsonb")).toBe("json");
    expect(typeFamily("public.estado", enums)).toBe("enum");
    expect(typeFamily("bytea")).toBe("other");
  });
});
