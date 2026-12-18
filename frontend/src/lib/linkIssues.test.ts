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
  it("a correct link has no problems", () => {
    const l = link(table("public.auth_user_audit_events", "user_audit_event", [["user_id", "user"], ["action", "action"]]));
    expect(linkIssues(mig, l)).toEqual([]);
  });

  it("a field that no longer exists in the service points at the table, the column and how to fix it", () => {
    const l = link(table("public.auth_user_audit_events", "user_audit_event", [["user_id", "user_id"]]));
    const [i, ...rest] = linkIssues(mig, l);
    expect(rest).toEqual([]);
    expect(i).toMatchObject({ db: "maia", table: "public.auth_user_audit_events", column: "user_id", attribute: "user_id" });
    expect(i!.message).toContain("is not a field of auth.user_audit_event");
    expect(i!.fix).toContain("Remove the pair");
  });

  it("a legacy column that is gone and a service table that no longer exists", () => {
    const l = link(
      table("public.auth_users", "auth_user", [["mail", "email"]]),
      table("public.users", "user", []),
    );
    const msgs = linkIssues(mig, l).map((i) => i.message);
    expect(msgs).toContain("the column mail no longer exists");
    expect(msgs.some((m) => m.includes("(user) no longer exists in auth"))).toBe(true);
  });

  it("two legacy tables for the same service table: both are flagged", () => {
    const l = link(table("public.auth_users", "auth_user", []), table("public.users", "auth_user", []));
    const tables = linkIssues(mig, l).map((i) => i.table);
    expect(tables).toEqual(["public.auth_users", "public.users"]);
  });
});
