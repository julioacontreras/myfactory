// A module's rules: what the legacy code does, without code, from which the
// new module is written. They are extracted automatically when the module is
// created from an analysis; a person reviews and approves them before generating.
import { useState } from "react";
import { Link } from "react-router";

import type { ModuleRules as Rules, Step } from "../api/client";
import { extractionTimings, formatSpan } from "../lib/timings";
import { TimingsTable } from "./Timings";
import { extractionProgress } from "../lib/progress";
import {
  decisions,
  dependencies,
  extracting,
  extractionSummary,
  operations,
  rulesOf,
  screens,
  terms,
  uncovered,
  type Trace,
} from "../lib/rules";
import { ProgressBar, useNow } from "./ProgressBar";
import { Button, Card, ErrorText, inputClass } from "./ui";

/** Display name of each rules file. */
const FILE_NAMES: Record<string, string> = {
  vocabulary: "Vocabulary",
  rules: "Rules",
  decisions: "Decisions",
  operations: "Operations",
  screens: "Screens",
};

/** JSON editor for a rules file. */
function RulesEditor({
  files,
  busy,
  onSave,
  onClose,
}: {
  files: Record<string, unknown>;
  busy: boolean;
  onSave: (file: string, value: unknown) => Promise<void>;
  onClose: () => void;
}) {
  const names = Object.keys(files);
  const [file, setFile] = useState(names[0] ?? "vocabulary");
  const [text, setText] = useState(JSON.stringify(files[file] ?? {}, null, 2));
  const [error, setError] = useState<string | null>(null);
  const pick = (name: string) => {
    setFile(name);
    setText(JSON.stringify(files[name] ?? {}, null, 2));
    setError(null);
  };
  const save = async () => {
    let value: unknown;
    try {
      value = JSON.parse(text);
    } catch (e) {
      setError(`Not valid JSON: ${(e as Error).message}`);
      return;
    }
    setError(null);
    try {
      await onSave(file, value);
    } catch (e) {
      setError((e as Error).message);
    }
  };
  return (
    <div className="mt-4 rounded-lg border border-line p-3">
      <div className="mb-2 flex flex-wrap items-center gap-2">
        {names.map((n) => (
          <button
            key={n}
            type="button"
            onClick={() => pick(n)}
            className={`rounded px-2 py-1 text-sm ${n === file ? "bg-elevated font-semibold" : "text-muted hover:text-fg"}`}
          >
            {FILE_NAMES[n] ?? n}
          </button>
        ))}
      </div>
      <p className="mb-2 text-xs text-muted">
        rules/v1 format. Saving validates everything (no code, references, FEEL in conditions); if it fails, nothing is
        saved. Mark what you correct with <code>&quot;status&quot;: &quot;edited&quot;</code>. Afterwards they must be
        approved again.
      </p>
      <textarea
        className={`${inputClass} h-[50vh] font-mono text-xs`}
        value={text}
        spellCheck={false}
        onChange={(e) => setText(e.target.value)}
      />
      <div className="whitespace-pre-wrap">
        <ErrorText error={error} />
      </div>
      <div className="mt-2 flex justify-end gap-2">
        <Button variant="secondary" onClick={onClose}>
          Close
        </Button>
        <Button onClick={save} disabled={busy}>
          Save {FILE_NAMES[file]?.toLowerCase() ?? file}
        </Button>
      </div>
    </div>
  );
}

function Review({ status }: { status: string }) {
  if (status !== "needs_review") return null;
  return <span className="ml-2 rounded bg-warn/15 px-1.5 py-0.5 text-xs font-medium text-warn">review</span>;
}

function Origin({ projectId, trace }: { projectId: string; trace: Trace[] }) {
  if (!trace.length) return null;
  return (
    <span className="ml-2 text-xs text-muted">
      {trace.slice(0, 3).map((t, i) => (
        <Link
          key={`${t.file}:${t.line}:${i}`}
          to={`/p/${projectId}/code/workspace?file=${encodeURIComponent(t.file)}`}
          className="mr-2 font-mono text-link hover:underline"
          title={t.fact ? `fact ${t.fact}` : undefined}
        >
          {t.file.split("/").pop()}:{t.line}
        </Link>
      ))}
    </span>
  );
}

function Section({ title, count, children }: { title: string; count: number; children: React.ReactNode }) {
  if (!count) return null;
  return (
    <details className="mt-4 rounded-lg border border-line" open={count <= 20}>
      <summary className="cursor-pointer px-3 py-2 text-sm font-semibold">
        {title} <span className="font-normal text-muted">({count})</span>
      </summary>
      <div className="border-t border-line px-3 py-2">{children}</div>
    </details>
  );
}

const DEPENDENCY_LABEL: Record<string, string> = {
  module: "module",
  pending: "pending",
  external: "external",
};

const DEPENDENCY_HELP: Record<string, string> = {
  module: "Another module in the project: called over gRPC",
  pending: "An internal service that does not exist in the project yet: a stub is left to implement later",
  external: "An outside system (a public API, email, queues)",
};

export function ModuleRulesCard({
  projectId,
  rules,
  error,
  busy,
  onExtract,
  onApprove,
  onSave,
  source = "legacy",
  progressStep = null,
}: {
  projectId: string;
  /** Latest progress step of the running extraction (phase and estimate). */
  progressStep?: Step | null;
  /** Where the rules come from: legacy (migrated module) or the plan (new). */
  source?: "legacy" | "plan";
  rules: Rules | null;
  error: string | null;
  busy: boolean;
  onExtract: () => void;
  onApprove: () => void;
  /** Saves an edited file; throws the validator error if it fails. */
  onSave: (file: string, value: unknown) => Promise<void>;
}) {
  const [editing, setEditing] = useState(false);
  const ts = rules ? terms(rules) : [];
  const rs = rules ? rulesOf(rules) : [];
  const ds = rules ? decisions(rules) : [];
  const os = rules ? operations(rules) : [];
  const ss = rules ? screens(rules) : [];
  const deps = rules ? dependencies(rules) : [];
  const missing = uncovered(rules?.extraction);
  const timings = rules?.extraction?.status === "succeeded" ? extractionTimings(rules.extraction) : null;
  const hasRules = ts.length > 0;
  const running = extracting(rules);
  const now = useNow(running);
  const progress =
    rules?.extraction?.status === "running" ? extractionProgress(progressStep, rules.extraction.started_at, now) : null;
  const approvedAt = rules?.rules_approved_at ? new Date(rules.rules_approved_at).toLocaleString() : "";

  return (
    <Card
      title="Rules"
      actions={
        <div className="flex gap-2">
          <Button
            variant="secondary"
            onClick={() => setEditing(!editing)}
            disabled={busy || running || !hasRules}
            title="Correct the rules by hand"
          >
            Edit
          </Button>
          <Button
            variant="secondary"
            onClick={onExtract}
            disabled={busy || running}
            title={
              source === "plan"
                ? "Rewrites the rules from the plan: replaces the current ones and removes the approval"
                : "Re-extracts the rules from the analysis facts (with the plan's instructions): replaces the current ones and removes the approval"
            }
          >
            {source === "plan"
              ? hasRules
                ? "Rewrite"
                : "Write from plan"
              : hasRules
                ? "Re-extract"
                : "Extract"}
          </Button>
          <Button
            onClick={onApprove}
            disabled={busy || running || !hasRules || rules?.approved}
            title="The rules pass the validator and get approved: code can be generated"
          >
            Approve rules
          </Button>
        </div>
      }
    >
      <p className="text-sm text-muted">
        {source === "plan"
          ? "The rules come from the module plan; its code comes from them, with its stack. Review and approve them before generating."
          : "The module does not copy the legacy code: it is written from scratch with its stack from these rules. Review and approve them before generating."}
      </p>
      <p className="mt-3 text-sm">
        <span className="font-semibold">{source === "plan" ? "Writing: " : "Extraction: "}</span>
        <span className={rules?.extraction?.status === "failed" || rules?.extraction?.status === "blocked" ? "text-danger" : ""}>
          {extractionSummary(rules?.extraction)}
        </span>
      </p>
      {progress && <ProgressBar progress={progress} />}
      {timings && (
        <details className="mt-3 rounded-lg border border-line">
          <summary className="cursor-pointer px-3 py-2 text-sm font-semibold">
            Extraction timings{" "}
            <span className="font-normal text-muted">
              ({formatSpan(timings.total)}; slowest step: {timings.slowest})
            </span>
          </summary>
          <div className="border-t border-line px-3 py-2">
            <TimingsTable timings={timings} />
          </div>
        </details>
      )}
      {hasRules && (
        <p className="mt-1 text-sm">
          <span className="font-semibold">Status: </span>
          {rules?.approved ? (
            <span className="text-ok">
              Approved by {rules.rules_approved_by} on {approvedAt} ({rules.rules_commit?.slice(0, 8)})
            </span>
          ) : (
            <span className="text-warn">Not approved: approve them to be able to generate.</span>
          )}
        </p>
      )}
      <ErrorText error={error} />
      {editing && rules && (
        <RulesEditor
          key={rules.commit}
          files={rules.files as Record<string, unknown>}
          busy={busy}
          onSave={onSave}
          onClose={() => setEditing(false)}
        />
      )}

      <Section title="Vocabulary" count={ts.length}>
        <ul className="space-y-2 text-sm">
          {ts.map((t) => (
            <li key={t.id}>
              <span className="font-mono font-semibold">{t.id}</span>
              <span className="ml-2 text-muted">{t.name}</span>
              <Review status={t.status} />
              <Origin projectId={projectId} trace={t.trace} />
              <div className="mt-1 flex flex-wrap gap-1">
                {t.attributes.map((a) => (
                  <span key={a.id} className="rounded bg-elevated px-1.5 py-0.5 font-mono text-xs">
                    {a.id}: {a.type === "ref" ? `→ ${a.ref}${a.many ? "[]" : ""}` : a.type === "enum" ? a.values?.join("|") : a.type}
                  </span>
                ))}
              </div>
            </li>
          ))}
        </ul>
      </Section>

      <Section title="Operations" count={os.length}>
        <ul className="space-y-2 text-sm">
          {os.map((o) => (
            <li key={o.id}>
              <span className="font-mono font-semibold">{o.id}</span>
              <span className="ml-2 text-xs text-muted">{o.kind}</span>
              <Review status={o.status} />
              <Origin projectId={projectId} trace={o.trace} />
              <p className="text-muted">{o.description}</p>
              <p className="text-xs text-muted">
                {o.flow.length === 0
                  ? "No flow: the coder writes its code."
                  : `Flow: ${o.flow.join(" → ")}. ` +
                    (o.calls.length === 0
                      ? "Its code is fully generated."
                      : `Generated; the coder writes ${o.calls.join(", ")}.`)}
              </p>
              {(o.rules.length > 0 || o.decisions.length > 0 || o.errors.length > 0) && (
                <p className="text-xs text-muted">
                  {[...o.rules, ...o.decisions].join(", ")}
                  {o.errors.length > 0 && ` · errors: ${o.errors.map((e) => e.id).join(", ")}`}
                </p>
              )}
            </li>
          ))}
        </ul>
      </Section>

      {deps.length > 0 && (
        <Section title="Dependencies" count={deps.length}>
          <ul className="space-y-2 text-sm">
            {deps.map((d) => (
              <li key={d.id}>
                <span className="font-mono font-semibold">{d.id}</span>
                <span
                  className={`ml-2 rounded px-1.5 py-0.5 text-xs ${
                    d.kind === "pending" ? "bg-warn/15 text-warn" : d.kind === "module" ? "bg-ok/15 text-ok" : "bg-elevated text-muted"
                  }`}
                  title={DEPENDENCY_HELP[d.kind] ?? ""}
                >
                  {DEPENDENCY_LABEL[d.kind] ?? d.kind}
                </span>
                <span className="ml-2 text-xs text-muted">{d.via}</span>
                <Origin projectId={projectId} trace={d.trace} />
                <p className="text-muted">
                  {d.kind === "module" && d.module ? `${d.module}${d.operation ? ` / ${d.operation}` : ""}` : d.target}
                </p>
                {d.used_by.length > 0 && <p className="text-xs text-muted">used by {d.used_by.join(", ")}</p>}
              </li>
            ))}
          </ul>
        </Section>
      )}

      <Section title="Business rules" count={rs.length}>
        <ul className="space-y-3 text-sm">
          {rs.map((r) => (
            <li key={r.id}>
              <span className="font-mono font-semibold">{r.id}</span>
              <span className="ml-2 text-xs text-muted">{r.kind}</span>
              <Review status={r.status} />
              <Origin projectId={projectId} trace={r.trace} />
              <p>{r.statement}</p>
              {(r.condition || r.value) && (
                <code className="mt-1 block rounded bg-elevated px-2 py-1 text-xs">
                  {r.condition ?? `${r.target} = ${r.value}`}
                </code>
              )}
              {r.applies_to.length > 0 && <p className="text-xs text-muted">in {r.applies_to.join(", ")}</p>}
            </li>
          ))}
        </ul>
      </Section>

      <Section title="Decisions" count={ds.length}>
        {ds.map((d) => (
          <div key={d.id} className="mb-4">
            <p className="text-sm">
              <span className="font-mono font-semibold">{d.id}</span> {d.name}
              <span className="ml-2 text-xs text-muted">{d.hit_policy}</span>
              <Review status={d.status} />
              <Origin projectId={projectId} trace={d.trace} />
            </p>
            <div className="mt-1 overflow-x-auto">
              <table className="text-xs">
                <thead>
                  <tr className="text-left text-muted">
                    {d.inputs.map((i) => (
                      <th key={i.id} className="px-2 py-1 font-mono" title={i.expression}>
                        {i.id}
                      </th>
                    ))}
                    {d.outputs.map((o) => (
                      <th key={o.id} className="border-l border-line px-2 py-1 font-mono">
                        {o.id}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {d.rows.map((row, n) => (
                    <tr key={n} className="border-t border-line font-mono" title={row.description}>
                      {row.inputs.map((c, i) => (
                        <td key={`i${i}`} className="px-2 py-1">
                          {c}
                        </td>
                      ))}
                      {row.outputs.map((c, i) => (
                        <td key={`o${i}`} className="border-l border-line px-2 py-1">
                          {c}
                        </td>
                      ))}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>
        ))}
      </Section>

      <Section title="Screens" count={ss.length}>
        <ul className="space-y-3 text-sm">
          {ss.map((sc) => (
            <li key={sc.id}>
              <span className="font-mono font-semibold">{sc.id}</span>
              <span className="ml-2 text-muted">{sc.name}</span>
              <Review status={sc.status} />
              <Origin projectId={projectId} trace={sc.trace} />
              {sc.description && <p className="text-muted">{sc.description}</p>}
              {sc.fields.length > 0 && (
                <p className="text-xs text-muted">
                  fields:{" "}
                  {sc.fields.map((f) => `${f.label}${f.rules.length ? ` [${f.rules.join(", ")}]` : ""}`).join(", ")}
                </p>
              )}
              {sc.actions.length > 0 && (
                <p className="text-xs text-muted">
                  actions:{" "}
                  {sc.actions
                    .map((a) => [a.label, a.operation && `→ ${a.operation}`, a.navigates_to && `→ ${a.navigates_to}`].filter(Boolean).join(" "))
                    .join("; ")}
                </p>
              )}
            </li>
          ))}
        </ul>
      </Section>

      <Section title="Uncovered logic" count={missing.length}>
        <p className="mb-2 text-xs text-muted">
          Legacy conditions, validations and constants that did not end up in any rule. Decide whether a rule is missing
          (re-extract) or it does not matter.
        </p>
        <ul className="space-y-1 font-mono text-xs">
          {missing.map((u) => (
            <li key={u.id}>
              <Link
                to={`/p/${projectId}/code/workspace?file=${encodeURIComponent(u.file)}`}
                className="text-link hover:underline"
              >
                {u.file}:{u.line}
              </Link>{" "}
              <span className="text-muted">{u.summary.replace(/^\[[^\]]+\] \S+ /, "")}</span>
            </li>
          ))}
        </ul>
      </Section>
    </Card>
  );
}
