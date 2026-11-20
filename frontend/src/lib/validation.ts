// Lógica de la página Verifier (sin React): qué módulos se validan, el
// estado de cada uno según la última validación que lo incluyó y los casos
// agrupados por fase.
import type { Module, Validation, ValidationCase } from "../api/client";

export const ACTIVE_VALIDATION = new Set(["queued", "running"]);

export const VALIDATION_STATUS: Record<
  string,
  { label: string; style: string }
> = {
  queued: { label: "En cola", style: "bg-elevated text-muted" },
  running: { label: "Verificando", style: "bg-violet/20 text-[#c4a1ff]" },
  passed: { label: "Pasa", style: "bg-ok/15 text-ok" },
  failed: { label: "Falla", style: "bg-danger/15 text-danger" },
  error: { label: "Error", style: "bg-warn/15 text-warn" },
  cancelled: { label: "Parada", style: "bg-elevated text-muted" },
};

const UNKNOWN = { label: "Error", style: "bg-warn/15 text-warn" };

export const PHASES: { id: string; label: string; help: string }[] = [
  {
    id: "schema",
    label: "Schema",
    help: "Las tablas de cada servicio (su IR y su vocabulario) contra el reparto aprobado de cada base de datos. Los avisos no hacen fallar.",
  },
  {
    id: "isolated",
    label: "Por separado",
    help: "Cada módulo solo, sin conocer a los demás.",
  },
  {
    id: "connected",
    label: "Conectados",
    help: "Las API con la dirección de sus servicios internos.",
  },
  {
    id: "service_down",
    label: "Servicio caído",
    help: "Las API con sus servicios internos parados: deben responder con un error limpio.",
  },
  {
    id: "stack",
    label: "Con base de datos",
    help: "Como en el compose de Ship: cada módulo con su Postgres y myfactory-logs, y los escenarios de rules/scenarios.json.",
  },
  {
    id: "legacy",
    label: "Con datos reales",
    help: "La copia con datos del legacy en la base de datos de cada servicio, su migración, que no se pierda ninguna fila y las peticiones que leen datos sobre lo migrado.",
  },
];

export const STAGE_LABEL: Record<string, string> = {
  copy: "Copiando el repositorio",
  schema: "Comprobando el schema contra el reparto aprobado",
  build: "Compilando",
  isolated: "Probando cada módulo por separado",
  connected: "Probando las API con sus servicios",
  service_down: "Probando las API con sus servicios caídos",
  stack: "Probando con sus bases de datos (compose de Ship)",
  dumps: "Copiando los datos del legacy",
  legacy: "Probando con los datos reales del legacy",
};

export const KIND_LABEL: Record<string, string> = {
  contract: "Contrato",
  minimal: "Petición mínima",
  invalid: "Entrada no válida",
  not_found: "No encontrado",
  rule: "Regla",
  service_down: "Servicio caído",
  scenario: "Escenario",
  legacy_restore: "Carga de la copia",
  legacy_migration: "Migración",
  legacy_rows: "Filas migradas",
  schema_check: "Schema",
  schema_warning: "Aviso de schema",
  deploy_files: "Ficheros de Ship",
};

/** Módulos que se pueden verificar: los api y service. */
export function verifiable(modules: Module[]): Module[] {
  return modules.filter((m) => m.kind === "api" || m.kind === "service");
}

/** Incluye al módulo: lo pidió por su id o pidió todos. */
export function includes(v: Validation, moduleId: string): boolean {
  return v.module_ids.length === 0 || v.module_ids.includes(moduleId);
}

/** La validación más reciente que incluye al módulo (las listas vienen de la más reciente a la más antigua). */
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

/** Estado de un módulo según una validación (ya con sus módulos). */
export function moduleState(
  v: Validation | undefined,
  moduleName: string,
): ModuleState {
  if (!v)
    return {
      label: "Sin verificar",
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
      label: "No compila",
      style: "bg-danger/15 text-danger",
      detail: firstLine(m.build_output),
    };
  if (!m.started)
    return {
      label: "No arranca",
      style: "bg-danger/15 text-danger",
      detail: firstLine(m.start_output),
    };
  if (m.failed > 0)
    return {
      label: `${m.failed} fallan`,
      style: "bg-danger/15 text-danger",
      detail: `${m.passed} pasan${m.skipped ? `, ${m.skipped} sin ejecutar` : ""}`,
    };
  return {
    label: "Pasa",
    style: "bg-ok/15 text-ok",
    detail: `${m.passed} casos${m.skipped ? `, ${m.skipped} sin ejecutar` : ""}`,
  };
}

function firstLine(s: string): string {
  return (
    s
      .split("\n")
      .map((l) => l.trim())
      .find((l) => /error|failed|panicked|no escucha|no arrancó/i.test(l)) ??
    s.split("\n").find((l) => l.trim()) ??
    ""
  ).slice(0, 200);
}

/** Casos de un módulo por fase, en el orden de las fases. Los fallos primero. */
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
