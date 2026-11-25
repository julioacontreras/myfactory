import { describe, expect, it } from "vitest";

import { migrationFlow, type MigrationInput } from "./migrationFlow";

const ready: MigrationInput = {
  loading: false,
  configure: { relevant: ["maia"], notApproved: [], noDump: [] },
  link: { tables: 4, dirty: false, problems: 0, notGenerated: [], stale: false, aiRunning: false },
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

  it("sin reparto aprobado o sin copia con datos no se puede linkar", () => {
    expect(states(with_({ configure: { notApproved: ["maia"] } }))).toEqual(["todo", "pending", "pending"]);
    const f = migrationFlow(with_({ configure: { noDump: ["maia"] } }));
    expect(f.stages[0]!.detail).toContain("copia con datos de maia");
    expect(f.stages[1]!.state).toBe("pending");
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

  it("problemas en el enlace son un error", () => {
    expect(states(with_({ link: { problems: 2 } }))).toEqual(["done", "error", "pending"]);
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
});
