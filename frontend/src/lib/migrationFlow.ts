// Migrating a service in three steps: Configure (the legacy DBs that give it
// tables, with their split approved and their copy with data), Link (link
// saved and migration generated from it) and Migrate (the data into its DB).
// This decides where each step stands; ModuleFlow draws it. A step is not due
// (pending) until the previous one is done. Configure needs at least one ready
// legacy DB (approved split and copy with data); Link needs the ones the link
// uses to be ready: another DB with tables of the service that the link does
// not use (e.g. an old upload with only the structure) does not block.
import type { Stage } from "./moduleFlow";

export type MigrationStageId = "configure" | "link" | "migrate";

export type MigrationInput = {
  /** The service data is still loading. */
  loading: boolean;
  configure: {
    /** Legacy DBs whose split gives tables to the service. */
    relevant: string[];
    notApproved: string[];
    /** Without a copy with data (.dump). */
    noDump: string[];
  };
  link: {
    /** Linked legacy tables (saved). */
    tables: number;
    /** DBs used by the link without an approved split or a copy with data. */
    unready: string[];
    dirty: boolean;
    /** Problems in the link (the one being edited) and the table of the first. */
    problems: number;
    problemAt?: string;
    /** Link DBs without `migration/<service>.sql`. */
    notGenerated: string[];
    /** Link saved after the migration was generated. */
    stale: boolean;
    /** The AI is proposing the link. */
    aiRunning: boolean;
  };
  /** The service's develop DB (left by the stack phase of a validation). */
  develop?: { state: "loading" } | { state: "validating" } | { state: "ready" } | { state: "missing"; notBuilt: boolean };
  migrate:
    | { state: "idle" }
    | { state: "running"; env: string }
    | { state: "done"; env: string; ok: boolean }
    | { state: "failed"; env: string };
};

export type MigrationFlow = {
  stages: Stage<MigrationStageId>[];
  /** The first unfinished step (the last one if everything is done). */
  current: MigrationStageId;
};

const list = (xs: string[]) => (xs.length > 2 ? `${xs.slice(0, 2).join(", ")} and ${xs.length - 2} more` : xs.join(", "));

function configureStage(i: MigrationInput): Stage<MigrationStageId> {
  const base = { id: "configure" as const, label: "Configure" };
  const c = i.configure;
  if (i.loading) return { ...base, state: "running", detail: "Loading…" };
  if (c.relevant.length === 0) return { ...base, state: "todo", detail: "No legacy DB with tables for it" };
  const usable = c.relevant.filter((d) => !c.notApproved.includes(d) && !c.noDump.includes(d));
  if (usable.length > 0)
    return { ...base, state: "done", detail: `${list(usable)} · ready` };
  if (c.notApproved.length) return { ...base, state: "todo", detail: `Approve the split of ${list(c.notApproved)}` };
  return { ...base, state: "todo", detail: `Missing the copy with data of ${list(c.noDump)}` };
}

function linkStage(i: MigrationInput, ready: boolean): Stage<MigrationStageId> {
  const base = { id: "link" as const, label: "Link" };
  const l = i.link;
  if (!ready) return { ...base, state: "pending", detail: "After Configure" };
  if (l.aiRunning) return { ...base, state: "running", detail: "The AI is linking…" };
  // Before saving: it cannot be done with problems.
  if (l.problems > 0)
    return {
      ...base,
      state: "error",
      detail: `${l.problems} ${l.problems === 1 ? "problem" : "problems"}${l.problemAt ? ` in ${l.problemAt}` : " in the link"}`,
    };
  if (l.dirty) return { ...base, state: "todo", detail: "Unsaved changes" };
  if (l.tables === 0) return { ...base, state: "todo", detail: "No linked tables" };
  if (l.unready.length)
    return { ...base, state: "todo", detail: `The link uses ${list(l.unready)}, not configured` };
  if (l.stale) return { ...base, state: "todo", detail: "The link changed: regenerate the migration" };
  if (l.notGenerated.length) return { ...base, state: "todo", detail: "The migration is not generated yet" };
  return {
    ...base,
    state: "done",
    detail: `Migration generated · ${l.tables} ${l.tables === 1 ? "table" : "tables"}`,
  };
}

function migrateStage(i: MigrationInput, ready: boolean): Stage<MigrationStageId> {
  const base = { id: "migrate" as const, label: "Migrate" };
  if (!ready) return { ...base, state: "pending", detail: "After Link" };
  const m = i.migrate;
  switch (m.state) {
    case "running":
      return { ...base, state: "running", detail: `Migrating to ${m.env}…` };
    case "failed":
      return { ...base, state: "error", detail: `Failed in ${m.env}` };
    case "done":
      return m.ok
        ? { ...base, state: "done", detail: `Migrated to ${m.env}` }
        : { ...base, state: "error", detail: `With errors in ${m.env}` };
    default: {
      const d = i.develop?.state ?? "ready";
      if (d === "loading") return { ...base, state: "running", detail: "Checking the develop DB…" };
      if (d === "validating") return { ...base, state: "running", detail: "Validating to create the develop DB…" };
      if (i.develop?.state === "missing")
        return {
          ...base,
          state: i.develop.notBuilt ? "error" : "todo",
          detail: i.develop.notBuilt ? "No develop DB: the service does not build" : "No develop DB: validate the service",
        };
      return { ...base, state: "todo", detail: "Ready to migrate" };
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
