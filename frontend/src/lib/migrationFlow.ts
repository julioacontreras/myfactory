// Migración de un servicio en tres pasos: Configurar (las BD legacy que le
// dan tablas, con su reparto aprobado y su copia con datos), Linkar (enlace
// guardado y migración generada con él) y Migrar (los datos a su BD). Aquí se
// decide en qué punto está cada paso; ModuleFlow lo dibuja. Un paso no toca
// (pending) hasta que el anterior está hecho. Configurar pide al menos una BD
// legacy lista (reparto aprobado y copia con datos); Linkar, que lo estén las
// que usa el enlace: otra BD con tablas del servicio que el enlace no usa
// (p. ej. una subida antigua solo con la estructura) no bloquea.
import type { Stage } from "./moduleFlow";

export type MigrationStageId = "configure" | "link" | "migrate";

export type MigrationInput = {
  /** Aún se está cargando lo del servicio. */
  loading: boolean;
  configure: {
    /** BD legacy cuyo reparto da tablas al servicio. */
    relevant: string[];
    notApproved: string[];
    /** Sin copia con datos (.dump). */
    noDump: string[];
  };
  link: {
    /** Tablas legacy enlazadas (guardadas). */
    tables: number;
    /** BD que usa el enlace sin reparto aprobado o sin copia con datos. */
    unready: string[];
    dirty: boolean;
    /** Problemas del enlace (el que se edita) y la tabla del primero. */
    problems: number;
    problemAt?: string;
    /** BD del enlace sin `migration/<servicio>.sql`. */
    notGenerated: string[];
    /** Enlace guardado después de generar la migración. */
    stale: boolean;
    /** La IA está proponiendo el enlace. */
    aiRunning: boolean;
  };
  /** La BD de develop del servicio (la deja la fase stack de una validación). */
  develop?: { state: "loading" } | { state: "validating" } | { state: "ready" } | { state: "missing"; notBuilt: boolean };
  migrate:
    | { state: "idle" }
    | { state: "running"; env: string }
    | { state: "done"; env: string; ok: boolean }
    | { state: "failed"; env: string };
};

export type MigrationFlow = {
  stages: Stage<MigrationStageId>[];
  /** El primer paso sin terminar (el último si todo está hecho). */
  current: MigrationStageId;
};

const list = (xs: string[]) => (xs.length > 2 ? `${xs.slice(0, 2).join(", ")} y ${xs.length - 2} más` : xs.join(", "));

function configureStage(i: MigrationInput): Stage<MigrationStageId> {
  const base = { id: "configure" as const, label: "Configurar" };
  const c = i.configure;
  if (i.loading) return { ...base, state: "running", detail: "Cargando…" };
  if (c.relevant.length === 0) return { ...base, state: "todo", detail: "Sin BD legacy con tablas suyas" };
  const usable = c.relevant.filter((d) => !c.notApproved.includes(d) && !c.noDump.includes(d));
  if (usable.length > 0)
    return { ...base, state: "done", detail: `${list(usable)} · lista${usable.length > 1 ? "s" : ""}` };
  if (c.notApproved.length) return { ...base, state: "todo", detail: `Aprueba el reparto de ${list(c.notApproved)}` };
  return { ...base, state: "todo", detail: `Falta la copia con datos de ${list(c.noDump)}` };
}

function linkStage(i: MigrationInput, ready: boolean): Stage<MigrationStageId> {
  const base = { id: "link" as const, label: "Linkar" };
  const l = i.link;
  if (!ready) return { ...base, state: "pending", detail: "Tras configurar" };
  if (l.aiRunning) return { ...base, state: "running", detail: "La IA está enlazando…" };
  // Antes que guardar: con problemas no se puede.
  if (l.problems > 0)
    return {
      ...base,
      state: "error",
      detail: `${l.problems} ${l.problems === 1 ? "problema" : "problemas"}${l.problemAt ? ` en ${l.problemAt}` : " en el enlace"}`,
    };
  if (l.dirty) return { ...base, state: "todo", detail: "Cambios sin guardar" };
  if (l.tables === 0) return { ...base, state: "todo", detail: "Sin tablas enlazadas" };
  if (l.unready.length)
    return { ...base, state: "todo", detail: `El enlace usa ${list(l.unready)}, sin configurar` };
  if (l.stale) return { ...base, state: "todo", detail: "El enlace cambió: regenera la migración" };
  if (l.notGenerated.length) return { ...base, state: "todo", detail: "Falta generar la migración" };
  return {
    ...base,
    state: "done",
    detail: `Migración generada · ${l.tables} ${l.tables === 1 ? "tabla" : "tablas"}`,
  };
}

function migrateStage(i: MigrationInput, ready: boolean): Stage<MigrationStageId> {
  const base = { id: "migrate" as const, label: "Migrar" };
  if (!ready) return { ...base, state: "pending", detail: "Tras linkar" };
  const m = i.migrate;
  switch (m.state) {
    case "running":
      return { ...base, state: "running", detail: `Migrando a ${m.env}…` };
    case "failed":
      return { ...base, state: "error", detail: `Falló en ${m.env}` };
    case "done":
      return m.ok
        ? { ...base, state: "done", detail: `Migrado a ${m.env}` }
        : { ...base, state: "error", detail: `Con errores en ${m.env}` };
    default: {
      const d = i.develop?.state ?? "ready";
      if (d === "loading") return { ...base, state: "running", detail: "Mirando la BD de develop…" };
      if (d === "validating") return { ...base, state: "running", detail: "Validando para crear la BD de develop…" };
      if (i.develop?.state === "missing")
        return {
          ...base,
          state: i.develop.notBuilt ? "error" : "todo",
          detail: i.develop.notBuilt ? "Sin BD de develop: el servicio no compila" : "Sin BD de develop: valida el servicio",
        };
      return { ...base, state: "todo", detail: "Listo para migrar" };
    }
  }
}

export function migrationFlow(i: MigrationInput): MigrationFlow {
  const c = configureStage(i);
  const l = linkStage(i, c.state === "done");
  const m = migrateStage(i, l.state === "done");
  const stages = [c, l, m];
  const current = stages.find((s) => s.state !== "done")?.id ?? "migrate";
  return { stages, current };
}
