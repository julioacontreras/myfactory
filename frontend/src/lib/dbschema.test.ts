import { describe, expect, it } from "vitest";

import {
  byOwner,
  crossFks,
  initialSplit,
  pending,
  setOwner,
  type DbReport,
  type Split,
} from "./dbschema";

const schema = {
  version: "dbschema/v1",
  tables: [
    { schema: "public", name: "customers", columns: [] },
    {
      schema: "public",
      name: "orders",
      columns: [],
      foreign_keys: [
        { columns: ["customer_id"], ref_table: "public.customers" },
      ],
    },
    { schema: "public", name: "audit_log", columns: [] },
  ],
};

const proposal: Split = {
  version: "dbschema/v1",
  tables: [
    {
      table: "public.audit_log",
      owner: null,
      status: "unowned",
      confidence: "low",
      reason: "nadie",
    },
    {
      table: "public.customers",
      owner: "clientes",
      status: "owned",
      confidence: "high",
      reason: "",
    },
    {
      table: "public.orders",
      owner: "pedidos",
      status: "owned",
      confidence: "high",
      reason: "",
    },
  ],
};

const report = { schema, proposal } as unknown as DbReport;

describe("reparto", () => {
  it("empieza por el guardado y añade las tablas nuevas", () => {
    const saved: Split = {
      version: "dbschema/v1",
      tables: [proposal.tables[1]!],
    };
    const s = initialSplit(report, saved);
    expect(s.tables.map((t) => t.table)).toEqual([
      "public.customers",
      "public.audit_log",
      "public.orders",
    ]);
    expect(initialSplit(report, null)).toEqual(proposal);
  });

  it("cambia dueños, recalcula las FKs que cruzan y lo pendiente", () => {
    expect(crossFks(schema, proposal)).toEqual([
      {
        table: "public.orders",
        columns: ["customer_id"],
        ref_table: "public.customers",
        from_module: "pedidos",
        to_module: "clientes",
      },
    ]);
    expect(pending(proposal)).toEqual({ unowned: 1, shared: 0 });
    let s = setOwner(proposal, "public.audit_log", "pedidos");
    expect(s.tables[0]).toMatchObject({ owner: "pedidos", status: "manual" });
    expect(pending(s).unowned).toBe(0);
    s = setOwner(s, "public.customers", "pedidos");
    expect(crossFks(schema, s)).toEqual([]);
    expect(byOwner(s)).toEqual({ pedidos: 3 });
    expect(setOwner(s, "public.orders", null).tables[2]?.status).toBe("unowned");
  });
});
