// Reading a module's rules (rules/v1 format) to show them.
// The files arrive as untyped JSON: here they become lists that are safe to
// use even if some field is missing.
import type { ModuleRules, RulesExtraction } from "../api/client";
import { formatTokenUse } from "./format";

export type Trace = { file: string; line: number; fact?: string };

export type Term = {
  id: string;
  name: string;
  status: string;
  attributes: {
    id: string;
    type: string;
    ref?: string;
    values?: string[];
    many?: boolean;
  }[];
  trace: Trace[];
};

export type Rule = {
  id: string;
  kind: string;
  statement: string;
  condition?: string;
  target?: string;
  value?: string;
  applies_to: string[];
  status: string;
  confidence: string;
  trace: Trace[];
};

export type Decision = {
  id: string;
  name: string;
  hit_policy: string;
  inputs: { id: string; expression: string }[];
  outputs: { id: string }[];
  rows: { inputs: string[]; outputs: string[]; description?: string }[];
  status: string;
  trace: Trace[];
};

export type Operation = {
  id: string;
  kind: string;
  description: string;
  rules: string[];
  decisions: string[];
  errors: { id: string; description: string }[];
  /** Steps of its flow (`step` of each one). Empty: no flow. */
  flow: string[];
  /** Names of its `call` steps (written by the coder). */
  calls: string[];
  status: string;
  trace: Trace[];
};

/** Something outside that the module uses: another module, a service that
 * does not exist yet (pending) or an external system. */
export type Dependency = {
  id: string;
  kind: "module" | "pending" | "external" | string;
  target: string;
  via: string;
  module?: string;
  operation?: string;
  used_by: string[];
  description: string;
  trace: Trace[];
};

export type Screen = {
  id: string;
  name: string;
  description?: string;
  fields: { id: string; label: string; term?: string; rules: string[] }[];
  actions: {
    id: string;
    label: string;
    operation?: string;
    navigates_to?: string;
  }[];
  status: string;
  trace: Trace[];
};

export type Uncovered = {
  id: string;
  file: string;
  line: number;
  kind: string;
  summary: string;
};

type Obj = Record<string, unknown>;
const obj = (v: unknown): Obj =>
  v && typeof v === "object" && !Array.isArray(v) ? (v as Obj) : {};
const arr = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);
const str = (v: unknown): string => (typeof v === "string" ? v : "");
const strs = (v: unknown): string[] =>
  arr(v).filter((x): x is string => typeof x === "string");
const traces = (v: unknown): Trace[] =>
  arr(v).map((t) => ({
    file: str(obj(t).file),
    line: Number(obj(t).line) || 0,
    fact: str(obj(t).fact) || undefined,
  }));

/** The `key` list of a rules file (`terms` of vocabulary...). */
function list(rules: ModuleRules, file: string, key: string): Obj[] {
  return arr(obj(obj(rules.files)[file])[key]).map(obj);
}

export function terms(rules: ModuleRules): Term[] {
  return list(rules, "vocabulary", "terms").map((t) => ({
    id: str(t.id),
    name: str(t.name),
    status: str(t.status),
    attributes: arr(t.attributes).map((a) => {
      const o = obj(a);
      return {
        id: str(o.id),
        type: str(o.type),
        ref: str(o.ref) || undefined,
        values: strs(o.values),
        many: o.many === true,
      };
    }),
    trace: traces(t.trace),
  }));
}

export function rulesOf(rules: ModuleRules): Rule[] {
  return list(rules, "rules", "rules").map((r) => ({
    id: str(r.id),
    kind: str(r.kind),
    statement: str(r.statement),
    condition: str(r.condition) || undefined,
    target: str(r.target) || undefined,
    value: str(r.value) || undefined,
    applies_to: strs(r.applies_to),
    status: str(r.status),
    confidence: str(r.confidence),
    trace: traces(r.trace),
  }));
}

export function decisions(rules: ModuleRules): Decision[] {
  return list(rules, "decisions", "decisions").map((d) => ({
    id: str(d.id),
    name: str(d.name),
    hit_policy: str(d.hit_policy),
    inputs: arr(d.inputs).map((i) => ({
      id: str(obj(i).id),
      expression: str(obj(i).expression),
    })),
    outputs: arr(d.outputs).map((o) => ({ id: str(obj(o).id) })),
    rows: arr(d.rows).map((r) => ({
      inputs: strs(obj(r).inputs),
      outputs: strs(obj(r).outputs),
      description: str(obj(r).description) || undefined,
    })),
    status: str(d.status),
    trace: traces(d.trace),
  }));
}

export function operations(rules: ModuleRules): Operation[] {
  return list(rules, "operations", "operations").map((o) => ({
    id: str(o.id),
    kind: str(o.kind),
    description: str(o.description),
    rules: strs(o.rules),
    decisions: strs(o.decisions),
    errors: arr(o.errors).map((e) => ({
      id: str(obj(e).id),
      description: str(obj(e).description),
    })),
    flow: arr(o.flow).map((st) => str(obj(st).step)),
    calls: arr(o.flow)
      .map(obj)
      .filter((st) => st.step === "call")
      .map((st) => str(st.name)),
    status: str(o.status),
    trace: traces(o.trace),
  }));
}

export function dependencies(rules: ModuleRules): Dependency[] {
  return list(rules, "operations", "dependencies").map((d) => ({
    id: str(d.id),
    kind: str(d.kind),
    target: str(d.target),
    via: str(d.via),
    module: str(d.module) || undefined,
    operation: str(d.operation) || undefined,
    used_by: strs(d.used_by),
    description: str(d.description),
    trace: traces(d.trace),
  }));
}

export function screens(rules: ModuleRules): Screen[] {
  return list(rules, "screens", "screens").map((s) => ({
    id: str(s.id),
    name: str(s.name),
    description: str(s.description) || undefined,
    fields: arr(s.fields).map((f) => {
      const o = obj(f);
      return {
        id: str(o.id),
        label: str(o.label),
        term: str(o.term) || undefined,
        rules: strs(o.rules),
      };
    }),
    actions: arr(s.actions).map((a) => {
      const o = obj(a);
      return {
        id: str(o.id),
        label: str(o.label),
        operation: str(o.operation) || undefined,
        navigates_to: str(o.navigates_to) || undefined,
      };
    }),
    status: str(s.status),
    trace: traces(s.trace),
  }));
}

/** Legacy logic facts that did not end up in any rule. */
export function uncovered(
  extraction: RulesExtraction | null | undefined,
): Uncovered[] {
  return arr(obj(obj(extraction?.report).coverage).uncovered).map((u) => {
    const o = obj(u);
    return {
      id: str(o.id),
      file: str(o.file),
      line: Number(o.line) || 0,
      kind: str(o.kind),
      summary: str(o.summary),
    };
  });
}

/** One-line summary of an extraction. */
export function extractionSummary(
  e: RulesExtraction | null | undefined,
): string {
  if (!e) return "Not extracted yet.";
  switch (e.status) {
    case "queued":
      return "Queued…";
    case "running":
      return "Extracting the rules from the legacy code…";
    case "failed":
      return `Failed: ${e.error}`;
    case "blocked":
      return `Blocked for review: ${e.error}`;
    case "stopped":
      return `${e.error || "Stopped"}. You can start it again.`;
    case "succeeded": {
      const r = obj(e.report);
      const c = obj(r.counts);
      const cov = obj(r.coverage);
      const n = (v: unknown) => Number(v) || 0;
      const parts = [
        `${n(c.terms)} terms`,
        `${n(c.operations)} operations`,
        `${n(c.rules)} rules`,
        `${n(c.decisions)} decisions`,
      ];
      if (n(c.screens) > 0) parts.push(`${n(c.screens)} screens`);
      const review = n(r.needs_review);
      const tokens = formatTokenUse(e);
      // With tables from the legacy database (approved split).
      const lt = obj(r.legacy_tables);
      const missing = arr(lt.missing).map(str);
      const tables =
        n(lt.total) > 0
          ? ` Legacy tables: ${n(lt.with_term)} of ${n(lt.total)} with a term${missing.length ? ` (missing ${missing.slice(0, 5).join(", ")}${missing.length > 5 ? "…" : ""})` : ""}.`
          : "";
      return `${parts.join(", ")}. ${review} to review. Logic coverage: ${n(cov.percent)} %.${tables}${tokens ? ` Usage: ${tokens}.` : ""}`;
    }
    default:
      return e.status;
  }
}

/** There are rules to approve (they exist and are not approved). */
export function needsApproval(rules: ModuleRules | null): boolean {
  return !!rules && Object.keys(obj(rules.files)).length > 0 && !rules.approved;
}

/** The extraction is still running. */
export function extracting(rules: ModuleRules | null): boolean {
  return ["queued", "running"].includes(rules?.extraction?.status ?? "");
}
