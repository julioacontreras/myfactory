// Verifier page logic (no React): which modules are validated, the state of
// each one according to the latest validation that included it, and the cases
// grouped by phase.
import type { Module, Validation, ValidationCase } from "../api/client";

export const ACTIVE_VALIDATION = new Set(["queued", "running"]);

export const VALIDATION_STATUS: Record<
  string,
  { label: string; style: string }
> = {
  queued: { label: "Queued", style: "bg-elevated text-muted" },
  running: { label: "Verifying", style: "bg-violet/20 text-[#c4a1ff]" },
  passed: { label: "Passes", style: "bg-ok/15 text-ok" },
  failed: { label: "Fails", style: "bg-danger/15 text-danger" },
  error: { label: "Error", style: "bg-warn/15 text-warn" },
  cancelled: { label: "Stopped", style: "bg-elevated text-muted" },
};

const UNKNOWN = { label: "Error", style: "bg-warn/15 text-warn" };

export const PHASES: { id: string; label: string; help: string }[] = [
  {
    id: "schema",
    label: "Schema",
    help: "Each service's tables (its IR and vocabulary) against the approved split of each database. Warnings do not fail.",
  },
  {
    id: "isolated",
    label: "Isolated",
    help: "Each module alone, without knowing the others.",
  },
  {
    id: "connected",
    label: "Connected",
    help: "The APIs with the address of their internal services.",
  },
  {
    id: "service_down",
    label: "Service down",
    help: "The APIs with their internal services stopped: they must answer with a clean error.",
  },
  {
    id: "stack",
    label: "With database",
    help: "As in the Ship compose: each module with its Postgres and myfactory-logs, and the scenarios in rules/scenarios.json.",
  },
  {
    id: "legacy",
    label: "With real data",
    help: "The legacy data copy in each service's database, its migration, that no row is lost, and the requests that read data over what was migrated.",
  },
];

export const STAGE_LABEL: Record<string, string> = {
  copy: "Copying the repository",
  schema: "Checking the schema against the approved split",
  build: "Building",
  isolated: "Testing each module in isolation",
  connected: "Testing the APIs with their services",
  service_down: "Testing the APIs with their services down",
  stack: "Testing with their databases (Ship compose)",
  dumps: "Copying the legacy data",
  legacy: "Testing with the real legacy data",
};

export const KIND_LABEL: Record<string, string> = {
  contract: "Contract",
  minimal: "Minimal request",
  invalid: "Invalid input",
  not_found: "Not found",
  rule: "Rule",
  service_down: "Service down",
  scenario: "Scenario",
  legacy_restore: "Copy load",
  legacy_migration: "Migration",
  legacy_rows: "Migrated rows",
  schema_check: "Schema",
  schema_warning: "Schema warning",
  deploy_files: "Ship files",
};

/** Modules that can be verified: the api and service ones. */
export function verifiable(modules: Module[]): Module[] {
  return modules.filter((m) => m.kind === "api" || m.kind === "service");
}

/** Includes the module: it asked for it by id or asked for all. */
export function includes(v: Validation, moduleId: string): boolean {
  return v.module_ids.length === 0 || v.module_ids.includes(moduleId);
}

/** The most recent validation that includes the module (lists come newest first). */
export function latestFor(
  validations: Validation[],
  moduleId: string,
): Validation | undefined {
  return validations.find((v) => includes(v, moduleId));
}

export type ModuleState = {
  label: string;
  style: string;
  detail: string;
};

/** State of a module according to a validation (with its modules loaded). */
export function moduleState(
  v: Validation | undefined,
  moduleName: string,
): ModuleState {
  if (!v)
    return {
      label: "Not verified",
      style: "bg-elevated text-muted",
      detail: "",
    };
  if (ACTIVE_VALIDATION.has(v.status)) {
    const s = VALIDATION_STATUS[v.status] ?? UNKNOWN;
    return { ...s, detail: STAGE_LABEL[v.stage] ?? "" };
  }
  const m = v.modules.find((x) => x.module === moduleName);
  if (!m) {
    const s = VALIDATION_STATUS[v.status] ?? UNKNOWN;
    return { ...s, detail: v.error };
  }
  if (!m.built)
    return {
      label: "Does not build",
      style: "bg-danger/15 text-danger",
      detail: firstLine(m.build_output),
    };
  if (!m.started)
    return {
      label: "Does not start",
      style: "bg-danger/15 text-danger",
      detail: firstLine(m.start_output),
    };
  if (m.failed > 0)
    return {
      label: `${m.failed} failing`,
      style: "bg-danger/15 text-danger",
      detail: `${m.passed} passing${m.skipped ? `, ${m.skipped} not run` : ""}`,
    };
  return {
    label: "Passes",
    style: "bg-ok/15 text-ok",
    detail: `${m.passed} cases${m.skipped ? `, ${m.skipped} not run` : ""}`,
  };
}

function firstLine(s: string): string {
  return (
    s
      .split("\n")
      .map((l) => l.trim())
      .find((l) => /error|failed|panicked|not listening|did not start|no escucha|no arrancó/i.test(l)) ??
    s.split("\n").find((l) => l.trim()) ??
    ""
  ).slice(0, 200);
}

/** A module's cases by phase, in phase order. Failures first. */
export function casesByPhase(
  cases: ValidationCase[],
  moduleName: string,
): { phase: (typeof PHASES)[number]; cases: ValidationCase[] }[] {
  const rank = (c: ValidationCase) => (c.passed ? 2 : c.skipped ? 1 : 0);
  return PHASES.map((phase) => ({
    phase,
    cases: cases
      .filter((c) => c.module === moduleName && c.phase === phase.id)
      .sort((a, b) => rank(a) - rank(b) || a.id.localeCompare(b.id)),
  })).filter((g) => g.cases.length > 0);
}

export const LEVEL_STYLE: Record<string, string> = {
  error: "text-danger",
  warn: "text-warn",
  info: "text-fg/90",
  debug: "text-muted",
  trace: "text-muted",
};
