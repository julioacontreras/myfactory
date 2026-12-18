// Shape of the myfactory-analyzer report (the `result` field of an analysis).
// The API returns it as free-form JSON; these types follow
// crates/myfactory-analyzer/src/analysis/mod.rs (report version 1).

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
  { key: "CRITICAL", label: "Critical", style: "bg-danger/20 text-danger" },
  { key: "HIGH", label: "High", style: "bg-[#ea580c]/20 text-[#fb923c]" },
  { key: "MEDIUM", label: "Medium", style: "bg-warn/15 text-warn" },
  { key: "LOW", label: "Low", style: "bg-link/15 text-link" },
  { key: "UNKNOWN", label: "Unknown", style: "bg-elevated text-muted" },
];

const UNKNOWN = { key: "UNKNOWN" as Severity, label: "Unknown", style: "bg-elevated text-muted" };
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
  /** Since the Trivy version; older reports do not have it. */
  security?: Security;
  plan_markdown?: string;
  has_pdf?: boolean;
  /** One proposed module per detected part (only when analyzing an import). */
  proposed_modules?: ProposedModule[];
}

/** Module proposed by the analysis. It has no name: the person sets it. */
export interface ProposedModule {
  /** Folder in legacy/ it will come from. */
  source_path: string;
  detected_name: string;
  /** Suggested name (may be empty). */
  suggested_name: string;
  kind: "frontend" | "api" | "service";
  detected_kind: string;
  frameworks: string[];
  languages: string[];
  files: number;
  lines: number;
  endpoints: number;
  /** Pending decisions for whoever writes its plan (shared code...). */
  notes?: string[];
}

export const MODULE_KIND_LABEL: Record<string, string> = {
  frontend: "Frontend",
  api: "API",
  service: "Internal service",
};

/** Why a module name is not valid ("" if it is). Same as myfactory-memory. */
export function moduleNameError(name: string, taken: string[] = []): string {
  if (!name) return "Enter a name";
  if (!/^[a-z][a-z0-9-]{0,39}$/.test(name)) return "Lowercase letters, digits and hyphens; must start with a letter";
  if (name === "legacy") return "legacy is reserved for the imported code";
  if (taken.includes(name)) return "A module with that name already exists";
  return "";
}

export const STYLE_LABEL: Record<string, string> = {
  monolith: "Monolith",
  monolith_with_frontend: "Monolith with separate frontend",
  services: "Services",
  frontend_only: "Frontend only",
  library: "Library or scripts",
};

export const KIND_LABEL: Record<string, string> = {
  frontend: "Frontend",
  backend: "Backend",
  fullstack: "Full stack",
  gateway: "Gateway",
  library: "Library",
};

export const ANALYSIS_STATUS: Record<string, { label: string; style: string }> = {
  queued: { label: "Queued", style: "bg-link/15 text-link" },
  running: { label: "Analyzing", style: "bg-violet/20 text-[#c4a1ff]" },
  succeeded: { label: "Finished", style: "bg-ok/15 text-ok" },
  failed: { label: "Failed", style: "bg-danger/15 text-danger" },
};

/** Dependencies by ecosystem, most to fewest. */
export function countByEcosystem(deps: Dependency[]): [string, number][] {
  const m = new Map<string, number>();
  for (const d of deps) m.set(d.ecosystem, (m.get(d.ecosystem) ?? 0) + 1);
  return [...m.entries()].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
}
