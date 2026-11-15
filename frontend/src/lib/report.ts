// Forma del informe de myfactory-analyzer (campo `result` de un análisis).
// La API lo devuelve como JSON libre; estos tipos siguen
// crates/myfactory-analyzer/src/analysis/mod.rs (versión 1 del informe).

export interface LanguageStat {
  name: string;
  files: number;
  lines: number;
  percent: number;
  programming: boolean;
}

export interface Module {
  path: string;
  name: string;
  kind: "frontend" | "backend" | "fullstack" | "gateway" | "library";
  manifests: string[];
  languages: string[];
  frameworks: string[];
  files: number;
  lines: number;
  dependencies: number;
  endpoints: number;
}

export interface RouteGroup {
  prefix: string;
  endpoints: number;
  files: string[];
}

export interface Frontend {
  module: string;
  frameworks: string[];
  styling: string[];
  on_target_stack: boolean;
  notes: string[];
}

export interface Architecture {
  style: string;
  summary: string;
  backend_modules: number;
  frontend_modules: number;
  gateways: string[];
  compose_services: string[];
  dockerfiles: string[];
  route_groups: RouteGroup[];
  frontends: Frontend[];
}

export interface Endpoint {
  method: string;
  route: string;
  framework: string;
  file: string;
  line: number;
}

export interface Location {
  file: string;
  start_line: number;
  end_line: number;
}

export interface Duplication {
  total_lines: number;
  duplicated_lines: number;
  percent: number;
  clone_count: number;
  clones: { lines: number; first: Location; second: Location }[];
  top_files: { file: string; duplicated_lines: number }[];
}

export interface Accessibility {
  files_checked: number;
  total: number;
  by_rule: Record<string, number>;
  issues: { rule: string; file: string; line: number }[];
}

export interface Dependency {
  ecosystem: string;
  name: string;
  version: string;
  dev: boolean;
  manifest: string;
}

export interface Vulnerability {
  id: string;
  package: string;
  installed_version: string;
  fixed_version: string;
  severity: Severity;
  title: string;
  url: string;
  target: string;
}

export type Severity = "CRITICAL" | "HIGH" | "MEDIUM" | "LOW" | "UNKNOWN";

export interface Security {
  available: boolean;
  scanner: string;
  error: string;
  by_severity: Partial<Record<Severity, number>>;
  vulnerability_count: number;
  secret_count: number;
  misconfiguration_count: number;
  vulnerabilities: Vulnerability[];
  secrets: { rule: string; category: string; severity: Severity; title: string; file: string; line: number }[];
  misconfigurations: {
    id: string;
    severity: Severity;
    title: string;
    message: string;
    resolution: string;
    file: string;
    line: number;
    url: string;
  }[];
}

export const SEVERITIES: { key: Severity; label: string; style: string }[] = [
  { key: "CRITICAL", label: "Crítica", style: "bg-danger/20 text-danger" },
  { key: "HIGH", label: "Alta", style: "bg-[#ea580c]/20 text-[#fb923c]" },
  { key: "MEDIUM", label: "Media", style: "bg-warn/15 text-warn" },
  { key: "LOW", label: "Baja", style: "bg-link/15 text-link" },
  { key: "UNKNOWN", label: "Desconocida", style: "bg-elevated text-muted" },
];

const UNKNOWN = { key: "UNKNOWN" as Severity, label: "Desconocida", style: "bg-elevated text-muted" };
export const severityOf = (s: string) => SEVERITIES.find((x) => x.key === s) ?? UNKNOWN;

export interface Report {
  version: number;
  analysis_id: string;
  commit: string;
  root: string;
  generated_at: string;
  totals: {
    files: number;
    lines: number;
    bytes: number;
    parsed_files: number;
    files_with_syntax_errors: number;
    symbols: number;
    internal_imports: number;
    external_packages: number;
    endpoints: number;
  };
  languages: LanguageStat[];
  architecture: Architecture;
  modules: Module[];
  dependencies: Dependency[];
  endpoints: Endpoint[];
  duplication: Duplication;
  accessibility: Accessibility;
  most_imported: { file: string; imported_by: number }[];
  graph: { symbols: number; imports: number; packages: number; endpoints: number };
  /** Desde la versión con Trivy; los informes antiguos no lo tienen. */
  security?: Security;
  plan_markdown?: string;
  has_pdf?: boolean;
  /** Un módulo propuesto por cada parte detectada (solo al analizar una importación). */
  proposed_modules?: ProposedModule[];
}

/** Módulo que propone el análisis. No trae nombre: lo pone la persona. */
export interface ProposedModule {
  /** Carpeta de legacy/ de la que saldrá. */
  source_path: string;
  detected_name: string;
  /** Sugerencia para el nombre (puede ir vacía). */
  suggested_name: string;
  kind: "frontend" | "api" | "service";
  detected_kind: string;
  frameworks: string[];
  languages: string[];
  files: number;
  lines: number;
  endpoints: number;
  /** Decisiones pendientes para quien escriba su plan (código compartido...). */
  notes?: string[];
}

export const MODULE_KIND_LABEL: Record<string, string> = {
  frontend: "Frontend",
  api: "API",
  service: "Servicio interno",
};

/** Motivo por el que un nombre de módulo no vale ("" si vale). Igual que myfactory-memory. */
export function moduleNameError(name: string, taken: string[] = []): string {
  if (!name) return "Escribe un nombre";
  if (!/^[a-z][a-z0-9-]{0,39}$/.test(name)) return "Minúsculas, números y guiones; empieza por una letra";
  if (name === "legacy") return "legacy está reservado para el código importado";
  if (taken.includes(name)) return "Ya hay un módulo con ese nombre";
  return "";
}

export const STYLE_LABEL: Record<string, string> = {
  monolith: "Monolito",
  monolith_with_frontend: "Monolito con frontend separado",
  services: "Servicios",
  frontend_only: "Solo frontend",
  library: "Librería o scripts",
};

export const KIND_LABEL: Record<string, string> = {
  frontend: "Frontend",
  backend: "Backend",
  fullstack: "Full stack",
  gateway: "Pasarela",
  library: "Librería",
};

export const ANALYSIS_STATUS: Record<string, { label: string; style: string }> = {
  queued: { label: "En cola", style: "bg-link/15 text-link" },
  running: { label: "Analizando", style: "bg-violet/20 text-[#c4a1ff]" },
  succeeded: { label: "Terminado", style: "bg-ok/15 text-ok" },
  failed: { label: "Fallido", style: "bg-danger/15 text-danger" },
};

/** Dependencias por ecosistema, de más a menos. */
export function countByEcosystem(deps: Dependency[]): [string, number][] {
  const m = new Map<string, number>();
  for (const d of deps) m.set(d.ecosystem, (m.get(d.ecosystem) ?? 0) + 1);
  return [...m.entries()].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
}
