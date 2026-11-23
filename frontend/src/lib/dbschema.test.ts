import { describe, expect, it } from "vitest";

import {
  acceptSuggestion,
  byOwner,
  hasPendingSuggestion,
  crossFks,
  initialSplit,
  pending,
  setOwner,
  type DbReport,
  type Split,
  diffIsEmpty,
  issuesByTable,
  tableChanges,
  initialLink,
  linkPath,
  linksByModule,
  setColumnAttribute,
  setTableTerm,
  takenTerms,
  type Link,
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
    expect(setOwner(s, "public.orders", null).tables[2]?.status).toBe(
      "unowned",
    );
  });
});

describe("propuestas de la IA", () => {
  const suggestion = {
    owner: "pedidos",
    reason: "la escribe al pagar",
    by: "ia",
  };
  const withAi: Split = {
    ...proposal,
    tables: proposal.tables.map((t) =>
      t.table === "public.audit_log" ? { ...t, suggestion } : t,
    ),
  };
  const aiReport = { schema, proposal: withAi } as unknown as DbReport;

  it("llegan también sobre un reparto ya guardado", () => {
    const saved: Split = {
      version: "dbschema/v1",
      tables: [proposal.tables[0]!],
    };
    const s = initialSplit(aiReport, saved);
    expect(s.tables[0]?.suggestion).toEqual(suggestion);
    expect(hasPendingSuggestion(s.tables[0]!)).toBe(true);
  });

  it("no se aplican solas; al aceptarlas queda decidida", () => {
    expect(withAi.tables[0]?.owner).toBeNull();
    const one = acceptSuggestion(withAi, "public.audit_log");
    expect(one.tables[0]).toMatchObject({ owner: "pedidos", status: "manual" });
    expect(one.tables[0]?.reason).toContain("la escribe al pagar");
    expect(hasPendingSuggestion(one.tables[0]!)).toBe(false);
    // Las tablas sin propuesta no cambian.
    expect(acceptSuggestion(withAi).tables.slice(1)).toEqual(
      withAi.tables.slice(1),
    );
  });
});

describe("comparación", () => {
  const empty = {
    tables_added: [],
    tables_removed: [],
    tables_changed: [],
    enums_added: [],
    enums_removed: [],
    enums_changed: [],
    views_added: [],
    views_removed: [],
  };
  const table = {
    table: "public.customers",
    columns_added: [{ name: "phone", type: "TEXT", nullable: true }],
    columns_removed: [],
    columns_changed: [
      {
        name: "email",
        from: { name: "email", type: "VARCHAR(255)", nullable: true },
        to: { name: "email", type: "VARCHAR(320)", nullable: false },
      },
    ],
    foreign_keys_added: [],
    foreign_keys_removed: [{ columns: ["org_id"], ref_table: "public.orgs" }],
    uniques_added: [],
    uniques_removed: [],
    indexes_added: [{ name: "c_email", columns: ["email"], unique: true }],
    indexes_removed: [],
    checks_added: [],
    checks_removed: [],
  };

  it("sabe si no hay cambios", () => {
    expect(diffIsEmpty(empty)).toBe(true);
    expect(diffIsEmpty({ ...empty, views_added: ["public.v"] })).toBe(false);
  });

  it("los cambios de una tabla, en líneas", () => {
    expect(tableChanges(table)).toEqual([
      { sign: "+", text: "phone TEXT" },
      { sign: "~", text: "email: VARCHAR(255) → VARCHAR(320) NOT NULL" },
      { sign: "-", text: "FK (org_id) → public.orgs" },
      { sign: "+", text: "UNIQUE INDEX c_email (email)" },
    ]);
  });
});

describe("verificación con la IR", () => {
  it("cuenta errores y avisos por tabla, sin los informativos", () => {
    const issue = (severity: "error" | "warning" | "info", table?: string) => ({
      severity,
      kind: "k",
      module: "m",
      table,
      message: "",
    });
    expect(
      issuesByTable({
        modules: [],
        errors: 1,
        warnings: 2,
        issues: [
          issue("error", "public.orders"),
          issue("warning", "public.orders"),
          issue("warning", "public.customers"),
          issue("info", "public.audit_log"),
          issue("warning"),
        ],
      }),
    ).toEqual({
      "public.orders": { errors: 1, warnings: 1 },
      "public.customers": { errors: 0, warnings: 1 },
    });
  });
});

describe("enlace con los servicios", () => {
  const link: Link = {
    version: "1",
    tables: [
      {
        legacy_table: "public.orders",
        module: "shop",
        term: "order",
        by: "ia",
        confidence: "medium",
        columns: [
          { legacy_column: "total", attribute: "amount", by: "ia" },
          { legacy_column: "user_id", attribute: "customer", by: "regla" },
        ],
      },
    ],
    unlinked: [{ legacy_table: "public.log", module: "shop", reason: "IA: log" }],
  };

  it("cambiar de término vacía las columnas y lo marca como tuyo", () => {
    const l = setTableTerm(link, "public.orders", "shop", "invoice");
    expect(l.tables[0]).toMatchObject({ term: "invoice", by: "usuario", columns: [] });
    // El mismo término no cambia nada.
    expect(setTableTerm(link, "public.orders", "shop", "order").tables[0]).toEqual(
      link.tables[0],
    );
  });

  it("quitar el término la pasa a sin enlazar y enlazar una sin enlazar la saca", () => {
    const off = setTableTerm(link, "public.orders", null, null);
    expect(off.tables).toHaveLength(0);
    expect(off.unlinked?.map((u) => u.legacy_table)).toEqual([
      "public.log",
      "public.orders",
    ]);
    const on = setTableTerm(link, "public.log", "shop", "audit");
    expect(on.unlinked).toHaveLength(0);
    expect(on.tables.map((t) => t.legacy_table)).toEqual(["public.log", "public.orders"]);
    expect(takenTerms(on, "shop", "public.log")).toEqual(new Set(["order"]));
  });

  it("una columna, un atributo; un atributo, una columna", () => {
    let l = setColumnAttribute(link, "public.orders", "net_total", "amount");
    expect(l.tables[0]?.columns).toEqual([
      { legacy_column: "user_id", attribute: "customer", by: "regla" },
      { legacy_column: "net_total", attribute: "amount", by: "usuario" },
    ]);
    l = setColumnAttribute(l, "public.orders", "user_id", null);
    expect(l.tables[0]?.columns?.map((c) => c.legacy_column)).toEqual(["net_total"]);
  });

  it("agrupa por módulo y empieza por lo guardado", () => {
    const two = setTableTerm(link, "public.users", "auth", "user");
    expect(linksByModule(two).map(([m, t]) => [m, t.length])).toEqual([
      ["auth", 1],
      ["shop", 1],
    ]);
    expect(initialLink(null, null).tables).toEqual([]);
    expect(initialLink(null, link)).toBe(link);
    expect(linkPath("databases/tienda")).toBe("databases/tienda/link");
  });
});
