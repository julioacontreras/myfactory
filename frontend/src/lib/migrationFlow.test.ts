import { describe, expect, it } from "vitest";

import { migrationFlow, type MigrationInput } from "./migrationFlow";

const ready: MigrationInput = {
  loading: false,
  configure: { relevant: ["maia"], notApproved: [], noDump: [] },
  link: { tables: 4, unready: [], dirty: false, problems: 0, notGenerated: [], stale: false, aiRunning: false },
  migrate: { state: "idle" },
};
const with_ = (o: {
  configure?: Partial<MigrationInput["configure"]>;
  link?: Partial<MigrationInput["link"]>;
  migrate?: MigrationInput["migrate"];
  loading?: boolean;
}): MigrationInput => ({
  loading: o.loading ?? false,
  configure: { ...ready.configure, ...o.configure },
  link: { ...ready.link, ...o.link },
  migrate: o.migrate ?? ready.migrate,
});
const states = (i: MigrationInput) => migrationFlow(i).stages.map((s) => s.state);

describe("migrationFlow", () => {
  it("with no legacy DB with service tables, Configure is due and the rest waits", () => {
    const i = with_({ configure: { relevant: [] } });
    expect(states(i)).toEqual(["todo", "pending", "pending"]);
    expect(migrationFlow(i).current).toBe("configure");
  });

  it("without any DB with an approved split and a copy with data, Link is not possible", () => {
    expect(states(with_({ configure: { notApproved: ["maia"] } }))).toEqual(["todo", "pending", "pending"]);
    const f = migrationFlow(with_({ configure: { noDump: ["maia"] } }));
    expect(f.stages[0]!.detail).toContain("copy with data of maia");
    expect(f.stages[1]!.state).toBe("pending");
  });

  it("another DB without a copy that the link does not use does not block; if the link uses it, it does", () => {
    const configure = { relevant: ["maia", "maia-dev-schema"], noDump: ["maia-dev-schema"] };
    expect(states(with_({ configure }))).toEqual(["done", "done", "todo"]);
    const f = migrationFlow(with_({ configure, link: { unready: ["maia-dev-schema"] } }));
    expect(f.stages.map((s) => s.state)).toEqual(["done", "todo", "pending"]);
    expect(f.stages[1]!.detail).toContain("maia-dev-schema");
  });

  it("configured: Link is due until the migration is generated", () => {
    const i = with_({ link: { notGenerated: ["maia"] } });
    expect(states(i)).toEqual(["done", "todo", "pending"]);
    expect(migrationFlow(i).current).toBe("link");
  });

  it("unsaved changes or a link saved after generating block Migrate", () => {
    expect(states(with_({ link: { dirty: true } }))).toEqual(["done", "todo", "pending"]);
    expect(states(with_({ link: { stale: true } }))).toEqual(["done", "todo", "pending"]);
  });

  it("problems in the link are an error, even with unsaved changes, and say where", () => {
    expect(states(with_({ link: { problems: 2 } }))).toEqual(["done", "error", "pending"]);
    const f = migrationFlow(with_({ link: { problems: 1, problemAt: "auth_user_audit_events", dirty: true } }));
    expect(f.stages[1]!.state).toBe("error");
    expect(f.stages[1]!.detail).toBe("1 problem in auth_user_audit_events");
  });

  it("all ready: Migrate is due", () => {
    const f = migrationFlow(ready);
    expect(states(ready)).toEqual(["done", "done", "todo"]);
    expect(f.current).toBe("migrate");
  });

  it("the migration result shows in its step", () => {
    expect(states(with_({ migrate: { state: "running", env: "develop" } }))[2]).toBe("running");
    expect(states(with_({ migrate: { state: "done", env: "develop", ok: false } }))[2]).toBe("error");
    expect(states(with_({ migrate: { state: "failed", env: "develop" } }))[2]).toBe("error");
    expect(states(with_({ migrate: { state: "done", env: "develop", ok: true } }))).toEqual(["done", "done", "done"]);
  });

  it("without a develop DB, Migrate is not ready and says why", () => {
    const f = (develop: MigrationInput["develop"]) => migrationFlow({ ...ready, develop }).stages[2]!;
    expect(f({ state: "missing", notBuilt: true })).toMatchObject({ state: "error", detail: "No develop DB: the service does not build" });
    expect(f({ state: "missing", notBuilt: false }).state).toBe("todo");
    expect(f({ state: "validating" }).state).toBe("running");
    expect(f({ state: "ready" }).detail).toBe("Ready to migrate");
  });
});
