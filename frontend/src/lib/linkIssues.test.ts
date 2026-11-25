import { describe, expect, it } from "vitest";

import { linkIssues, type Link, type ModuleMigration, type TableLink } from "./dbschema";

const mig = {
  module: "auth",
  link: { version: "1", tables: [] },
  target: {
    module: "auth",
    terms: [
      { id: "user_audit_event", name: "UserAuditEvent", attributes: [{ id: "user", type: "ref" }, { id: "action", type: "string" }] },
      { id: "auth_user", name: "AuthUser", attributes: [{ id: "email", type: "string" }] },
    ],
  },
  databases: [
    {
      name: "maia",
      source: "connection",
      connector: null,
      approved: true,
      owned: [],
      tables: [
        { id: "public.auth_user_audit_events", columns: [{ name: "user_id" }, { name: "action" }] },
        { id: "public.auth_users", columns: [{ name: "email" }] },
        { id: "public.users", columns: [{ name: "email" }] },
      ],
    },
  ],
  problems: [],
} as unknown as ModuleMigration;

const table = (legacy_table: string, term: string, columns: [string, string][]): TableLink =>
  ({
    legacy_db: "maia",
    legacy_table,
    module: "auth",
    term,
    by: "user",
    confidence: "high",
    columns: columns.map(([legacy_column, attribute]) => ({ legacy_column, attribute, by: "user" })),
  }) as TableLink;
const link = (...tables: TableLink[]): Link => ({ version: "1", tables });

describe("linkIssues", () => {
  it("un enlace bien no tiene problemas", () => {
    const l = link(table("public.auth_user_audit_events", "user_audit_event", [["user_id", "user"], ["action", "action"]]));
    expect(linkIssues(mig, l)).toEqual([]);
  });

  it("un campo que ya no existe en el servicio señala la tabla, la columna y cómo arreglarlo", () => {
    const l = link(table("public.auth_user_audit_events", "user_audit_event", [["user_id", "user_id"]]));
    const [i, ...rest] = linkIssues(mig, l);
    expect(rest).toEqual([]);
    expect(i).toMatchObject({ db: "maia", table: "public.auth_user_audit_events", column: "user_id", attribute: "user_id" });
    expect(i!.message).toContain("no es un campo de auth.user_audit_event");
    expect(i!.fix).toContain("Suelta el par");
  });

  it("una columna legacy que ya no está y una tabla del servicio que ya no existe", () => {
    const l = link(
      table("public.auth_users", "auth_user", [["mail", "email"]]),
      table("public.users", "user", []),
    );
    const msgs = linkIssues(mig, l).map((i) => i.message);
    expect(msgs).toContain("la columna mail ya no existe");
    expect(msgs.some((m) => m.includes("(user) ya no existe en auth"))).toBe(true);
  });

  it("dos tablas legacy para la misma del servicio: las dos se señalan", () => {
    const l = link(table("public.auth_users", "auth_user", []), table("public.users", "auth_user", []));
    const tables = linkIssues(mig, l).map((i) => i.table);
    expect(tables).toEqual(["public.auth_users", "public.users"]);
  });
});
