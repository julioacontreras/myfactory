import { describe, expect, it } from "vitest";

import {
  acceptSuggestion,
  applyLink,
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
  moduleSuggestions,
  seedColumns,
  setModuleColumn,
  setModuleTable,
  type LinkReport,
  type ModuleMigration,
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
      reason: "nobody",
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

describe("split", () => {
  it("starts from the saved split and adds new tables", () => {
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

  it("changes owners, recomputes crossing FKs and what is pending", () => {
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

describe("AI proposals", () => {
  const suggestion = {
    owner: "pedidos",
    reason: "writes it on payment",
    by: "ia",
  };
  const withAi: Split = {
    ...proposal,
    tables: proposal.tables.map((t) =>
      t.table === "public.audit_log" ? { ...t, suggestion } : t,
    ),
  };
  const aiReport = { schema, proposal: withAi } as unknown as DbReport;

  it("also apply on top of a saved split", () => {
    const saved: Split = {
      version: "dbschema/v1",
      tables: [proposal.tables[0]!],
    };
    const s = initialSplit(aiReport, saved);
    expect(s.tables[0]?.suggestion).toEqual(suggestion);
    expect(hasPendingSuggestion(s.tables[0]!)).toBe(true);
  });

  it("are not applied automatically; accepting them marks it decided", () => {
    expect(withAi.tables[0]?.owner).toBeNull();
    const one = acceptSuggestion(withAi, "public.audit_log");
    expect(one.tables[0]).toMatchObject({ owner: "pedidos", status: "manual" });
    expect(one.tables[0]?.reason).toContain("writes it on payment");
    expect(hasPendingSuggestion(one.tables[0]!)).toBe(false);
    // Tables without a proposal do not change.
    expect(acceptSuggestion(withAi).tables.slice(1)).toEqual(
      withAi.tables.slice(1),
    );
  });
});

describe("linking tables from the IR", () => {
  const split: Split = {
    version: "dbschema/v1",
    tables: [
      { table: "public.bookings", owner: null, status: "unowned", confidence: "low", reason: "" },
      { table: "public.slots", owner: "agenda", status: "owned", confidence: "high", reason: "" },
      { table: "public.rooms", owner: "bookings", status: "manual", confidence: "high", reason: "" },
      { table: "public.users", owner: "auth", status: "owned", confidence: "high", reason: "" },
    ],
  };
  const links = {
    module: "bookings",
    tables: [
      { table: "public.bookings", role: "own" as const, reason: "writes booking" },
      { table: "public.slots", role: "own" as const, reason: "writes slot", current_owner: "agenda" },
      { table: "public.rooms", role: "read" as const, reason: "reads room", current_owner: "bookings" },
    ],
  };

  it("assigns tables with no owner and only proposes those of another service", () => {
    const s = applyLink(split, links);
    expect(s.tables.map((t) => t.owner)).toEqual(["bookings", "agenda", "bookings", "auth"]);
    expect(s.tables[0]).toMatchObject({ owner: "bookings", status: "manual" });
    expect(s.tables[0]?.reason).toBe("proposed by the IR: writes booking");
    // The one from another service keeps its owner and awaits acceptance.
    expect(s.tables[1]?.suggestion).toEqual({
      owner: "bookings",
      reason: "writes slot (currently owned by agenda)",
      by: "ir",
    });
    expect(hasPendingSuggestion(s.tables[1]!)).toBe(true);
    // Already its own, and the one it does not need is left alone.
    expect(s.tables[2]).toEqual(split.tables[2]);
    expect(s.tables[3]).toEqual(split.tables[3]);
  });

  it("the AI proposal does not take away the newly assigned table", () => {
    const withAi: Split = {
      ...split,
      tables: split.tables.map((t, i) =>
        i === 0
          ? { ...t, suggestion: { owner: "api", reason: "business domain", by: "ia" } }
          : t,
      ),
    };
    const s = acceptSuggestion(applyLink(withAi, links));
    expect(s.tables[0]?.owner).toBe("bookings");
  });

  it("on accept, the one from another service moves to the module", () => {
    const s = acceptSuggestion(applyLink(split, links));
    expect(s.tables[1]).toMatchObject({ owner: "bookings", status: "manual" });
    expect(s.tables[1]?.reason).toContain("proposed by the IR");
  });
});

describe("comparison", () => {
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

  it("knows when there are no changes", () => {
    expect(diffIsEmpty(empty)).toBe(true);
    expect(diffIsEmpty({ ...empty, views_added: ["public.v"] })).toBe(false);
  });

  it("a table's changes, as lines", () => {
    expect(tableChanges(table)).toEqual([
      { sign: "+", text: "phone TEXT" },
      { sign: "~", text: "email: VARCHAR(255) → VARCHAR(320) NOT NULL" },
      { sign: "-", text: "FK (org_id) → public.orgs" },
      { sign: "+", text: "UNIQUE INDEX c_email (email)" },
    ]);
  });
});

describe("check against the IR", () => {
  it("counts errors and warnings per table, excluding informational ones", () => {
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

describe("link to the services", () => {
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

  it("changing the term empties the columns and marks it as yours", () => {
    const l = setTableTerm(link, "public.orders", "shop", "invoice");
    expect(l.tables[0]).toMatchObject({ term: "invoice", by: "usuario", columns: [] });
    // The same term changes nothing.
    expect(setTableTerm(link, "public.orders", "shop", "order").tables[0]).toEqual(
      link.tables[0],
    );
  });

  it("removing the term moves it to unlinked, and linking an unlinked one takes it out", () => {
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

  it("one column, one attribute; one attribute, one column", () => {
    let l = setColumnAttribute(link, "public.orders", "net_total", "amount");
    expect(l.tables[0]?.columns).toEqual([
      { legacy_column: "user_id", attribute: "customer", by: "regla" },
      { legacy_column: "net_total", attribute: "amount", by: "usuario" },
    ]);
    l = setColumnAttribute(l, "public.orders", "user_id", null);
    expect(l.tables[0]?.columns?.map((c) => c.legacy_column)).toEqual(["net_total"]);
  });

  it("groups by module and starts from the saved link", () => {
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

describe("migration per service", () => {
  const mig: ModuleMigration = {
    module: "pedidos",
    link: { version: "2", tables: [] },
    target: {
      module: "pedidos",
      terms: [
        {
          id: "order",
          name: "Pedido",
          attributes: [
            { id: "total", type: "decimal" },
            { id: "customer", type: "ref" },
          ],
        },
        { id: "customer", name: "Cliente", attributes: [{ id: "email", type: "string" }] },
      ],
    },
    databases: [
      {
        name: "erp",
        source: "connection",
        connector: "u@h:5432/erp",
        approved: true,
        owned: ["public.orders"],
        tables: [
          {
            id: "public.orders",
            columns: [
              { name: "id", data_type: "bigint" },
              { name: "Total", data_type: "numeric" },
              { name: "customer_id", data_type: "bigint" },
            ],
          },
        ],
      },
      {
        name: "crm",
        source: "connection",
        connector: null,
        approved: false,
        owned: [],
        tables: [{ id: "public.clients", columns: [{ name: "mail", data_type: "text" }] }],
      },
    ],
    problems: [],
  };

  it("proposes columns by name when pairing", () => {
    const cols = seedColumns(mig.databases[0]!.tables[0]!, mig.target.terms[0]!);
    expect(cols.map((c) => [c.legacy_column, c.attribute])).toEqual([
      ["Total", "total"],
      ["customer_id", "customer"],
    ]);
  });

  it("pairs tables from two DBs and a term comes from only one", () => {
    let link = setModuleTable(mig, mig.link, "erp", "public.orders", "order");
    link = setModuleTable(mig, link, "crm", "public.clients", "customer");
    expect(link.tables.map((t) => `${t.legacy_db}.${t.legacy_table}→${t.term}`)).toEqual([
      "crm.public.clients→customer",
      "erp.public.orders→order",
    ]);
    // crm.clients moves to order: erp.orders is unpaired.
    const moved = setModuleTable(mig, link, "crm", "public.clients", "order");
    expect(moved.tables.map((t) => t.legacy_db)).toEqual(["crm"]);
    expect(setModuleTable(mig, link, "erp", "public.orders", null).tables).toHaveLength(1);
  });

  it("one column, one attribute", () => {
    let link = setModuleTable(mig, mig.link, "erp", "public.orders", "order");
    link = setModuleColumn(link, "erp", "public.orders", "id", "total");
    const cols = link.tables[0]!.columns!.map((c) => `${c.legacy_column}→${c.attribute}`);
    expect(cols).toEqual(["customer_id→customer", "id→total"]);
    link = setModuleColumn(link, "erp", "public.orders", "id", null);
    expect(link.tables[0]!.columns).toHaveLength(1);
  });

  it("AI suggestions from each DB, excluding what is already linked", () => {
    const report = (database: string, tables: Link["tables"]) =>
      ({ database, proposal: { version: "2", tables } }) as unknown as LinkReport;
    const link = setModuleTable(mig, mig.link, "erp", "public.orders", "order");
    const s = moduleSuggestions(mig, link, [
      report("erp", [
        { legacy_table: "public.orders", module: "pedidos", term: "order", by: "ia", confidence: "high" },
      ]),
      report("crm", [
        { legacy_table: "public.clients", module: "pedidos", term: "customer", by: "ia", confidence: "medium" },
        { legacy_table: "public.x", module: "otro", term: "x", by: "ia", confidence: "low" },
      ]),
    ]);
    expect(s.map((t) => `${t.legacy_db}.${t.legacy_table}`)).toEqual(["crm.public.clients"]);
  });
});
