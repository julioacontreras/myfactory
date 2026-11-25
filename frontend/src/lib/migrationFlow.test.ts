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
  it("sin BD legacy con tablas del servicio, toca configurar y lo demás espera", () => {
    const i = with_({ configure: { relevant: [] } });
    expect(states(i)).toEqual(["todo", "pending", "pending"]);
    expect(migrationFlow(i).current).toBe("configure");
  });

  it("sin ninguna BD con reparto aprobado y copia con datos no se puede linkar", () => {
    expect(states(with_({ configure: { notApproved: ["maia"] } }))).toEqual(["todo", "pending", "pending"]);
    const f = migrationFlow(with_({ configure: { noDump: ["maia"] } }));
    expect(f.stages[0]!.detail).toContain("copia con datos de maia");
    expect(f.stages[1]!.state).toBe("pending");
  });

  it("otra BD sin copia que el enlace no usa no bloquea; si el enlace la usa, sí", () => {
    const configure = { relevant: ["maia", "maia-dev-schema"], noDump: ["maia-dev-schema"] };
    expect(states(with_({ configure }))).toEqual(["done", "done", "todo"]);
    const f = migrationFlow(with_({ configure, link: { unready: ["maia-dev-schema"] } }));
    expect(f.stages.map((s) => s.state)).toEqual(["done", "todo", "pending"]);
    expect(f.stages[1]!.detail).toContain("maia-dev-schema");
  });

  it("configurado: toca linkar hasta generar la migración", () => {
    const i = with_({ link: { notGenerated: ["maia"] } });
    expect(states(i)).toEqual(["done", "todo", "pending"]);
    expect(migrationFlow(i).current).toBe("link");
  });

  it("cambios sin guardar o enlace guardado tras generar bloquean Migrar", () => {
    expect(states(with_({ link: { dirty: true } }))).toEqual(["done", "todo", "pending"]);
    expect(states(with_({ link: { stale: true } }))).toEqual(["done", "todo", "pending"]);
  });

  it("problemas en el enlace son un error, aunque haya cambios sin guardar, y dicen dónde", () => {
    expect(states(with_({ link: { problems: 2 } }))).toEqual(["done", "error", "pending"]);
    const f = migrationFlow(with_({ link: { problems: 1, problemAt: "auth_user_audit_events", dirty: true } }));
    expect(f.stages[1]!.state).toBe("error");
    expect(f.stages[1]!.detail).toBe("1 problema en auth_user_audit_events");
  });

  it("todo listo: toca migrar", () => {
    const f = migrationFlow(ready);
    expect(states(ready)).toEqual(["done", "done", "todo"]);
    expect(f.current).toBe("migrate");
  });

  it("el resultado de migrar se ve en su paso", () => {
    expect(states(with_({ migrate: { state: "running", env: "develop" } }))[2]).toBe("running");
    expect(states(with_({ migrate: { state: "done", env: "develop", ok: false } }))[2]).toBe("error");
    expect(states(with_({ migrate: { state: "failed", env: "develop" } }))[2]).toBe("error");
    expect(states(with_({ migrate: { state: "done", env: "develop", ok: true } }))).toEqual(["done", "done", "done"]);
  });

  it("sin BD de develop, Migrar no está listo y dice por qué", () => {
    const f = (develop: MigrationInput["develop"]) => migrationFlow({ ...ready, develop }).stages[2]!;
    expect(f({ state: "missing", notBuilt: true })).toMatchObject({ state: "error", detail: "Sin BD de develop: el servicio no compila" });
    expect(f({ state: "missing", notBuilt: false }).state).toBe("todo");
    expect(f({ state: "validating" }).state).toBe("running");
    expect(f({ state: "ready" }).detail).toBe("Listo para migrar");
  });
});
