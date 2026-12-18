// Modules proposed by an analysis: one per detected part. The user names each
// one (required), can change the type, choose whether to migrate it (its rules
// come from legacy and the code is generated) or import it as is (its code is
// copied and only its Docker is prepared), write its plan (optional, when
// migrating) or discard the proposal, and creates them all at once.
import { useMemo, useState } from "react";
import { Link } from "react-router";

import { api, type Module, type ModuleKind } from "../api/client";
import { isUntouchedTemplate, planTemplate } from "../lib/planTemplates";
import { MODULE_KIND_LABEL, moduleNameError, type ProposedModule } from "../lib/report";
import { Button, Card, ErrorText, inputClass } from "./ui";

/** Type each proposal starts with, whatever the analysis detected. */
const DEFAULT_KIND: ModuleKind = "service";

type Draft = { name: string; kind: ModuleKind; skip: boolean; plan: string; imported: boolean };

export function ProposedModules({
  projectId,
  analysisId,
  proposed,
  modules,
  onCreated,
}: {
  projectId: string;
  analysisId: string;
  proposed: ProposedModule[];
  /** Modules that already exist in the project. */
  modules: Module[];
  onCreated: (created: Module[]) => Promise<void> | void;
}) {
  const [drafts, setDrafts] = useState<Record<string, Draft>>({});
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [touched, setTouched] = useState(false);

  // A proposal is already created if a module came from its folder.
  const existing = useMemo(() => new Map(modules.map((m) => [m.source_path, m])), [modules]);
  const pending = proposed.filter((p) => !existing.has(p.source_path));
  const draft = (p: ProposedModule): Draft =>
    drafts[p.source_path] ?? { name: "", kind: DEFAULT_KIND, skip: false, plan: planTemplate(DEFAULT_KIND, ""), imported: false };
  const set = (p: ProposedModule, patch: Partial<Draft>) =>
    setDrafts((d) => ({ ...d, [p.source_path]: { ...draft(p), ...patch } }));
  // The template follows the name and type as long as it is untouched.
  const setName = (p: ProposedModule, name: string) => {
    const d = draft(p);
    set(p, { name, plan: isUntouchedTemplate(d.plan) ? planTemplate(d.kind, name) : d.plan });
  };
  const setKind = (p: ProposedModule, kind: ModuleKind) => {
    const d = draft(p);
    const replace =
      isUntouchedTemplate(d.plan) ||
      confirm(`Replace what you wrote in the plan with the ${MODULE_KIND_LABEL[kind]} template?`);
    set(p, { kind, plan: replace ? planTemplate(kind, d.name) : d.plan });
  };

  // When done, continue in Code → Modules, in the module if there is only one.
  const moduleUrl = (m: Module) => `/p/${projectId}/code/modules/${m.id}`;
  const createdModules = proposed.flatMap((p) => existing.get(p.source_path) ?? []);
  const onlyCreated = createdModules.length === 1 ? createdModules[0] : undefined;
  const continueUrl = onlyCreated ? moduleUrl(onlyCreated) : `/p/${projectId}/code/modules`;

  const chosen = pending.filter((p) => !draft(p).skip);
  const names = chosen.map((p) => draft(p).name.trim());
  const errorOf = (p: ProposedModule) => {
    const name = draft(p).name.trim();
    const others = [...modules.map((m) => m.name), ...names.filter((_, i) => chosen[i] !== p)];
    return moduleNameError(name, others);
  };
  const valid = chosen.length > 0 && chosen.every((p) => !errorOf(p));

  const create = async () => {
    setTouched(true);
    if (!valid) return;
    setBusy(true);
    setError(null);
    try {
      const r = await api.createModules(
        projectId,
        chosen.map((p) => ({
          name: draft(p).name.trim(),
          kind: draft(p).kind,
          source_path: p.source_path,
          // Imported: no plan (no rules to extract).
          plan_markdown: draft(p).imported ? "" : draft(p).plan,
          imported: draft(p).imported,
        })),
        analysisId,
      );
      setDrafts({});
      setTouched(false);
      await onCreated(r.modules);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Card
      title="Proposed modules"
      actions={
        pending.length > 0 && (
          <Button onClick={create} disabled={busy || chosen.length === 0}>
            {busy ? "Creating…" : chosen.length === 1 ? "Create module" : `Create ${chosen.length} modules`}
          </Button>
        )
      }
    >
      <p className="mb-4 text-sm text-muted">
        The analysis proposes one module per part it detects. Name each one: it will also be its folder name (you can
        change it later in Modules). Choose what to do with its code. Migrate: the legacy/ code is not copied; its
        rules are extracted, which you review and approve before the new code is generated, and its plan (optional)
        holds instructions for that extraction. Import as is: its legacy/ code is copied unchanged and only its
        Docker is prepared for deployment.
      </p>
      <ul className="space-y-4">
        {proposed.map((p) => {
          const done = existing.get(p.source_path);
          const d = draft(p);
          const err = touched && !d.skip ? errorOf(p) : "";
          return (
            <li key={p.source_path} className={`rounded-lg border border-line p-4 ${d.skip ? "opacity-50" : ""}`}>
              <div className="flex flex-wrap items-center justify-between gap-2">
                <p className="text-sm">
                  <span className="font-mono">{p.source_path}/</span>
                  <span className="ml-2 text-xs text-muted">
                    {p.files} files · {p.endpoints} endpoints
                    {p.frameworks.length > 0 && ` · ${p.frameworks.join(", ")}`}
                  </span>
                </p>
                {done ? (
                  <Link
                    to={moduleUrl(done)}
                    className="rounded bg-ok/15 px-1.5 py-0.5 text-xs font-medium text-ok hover:underline"
                  >
                    Created: {done.name} →
                  </Link>
                ) : (
                  <label className="flex items-center gap-2 text-xs text-muted">
                    <input type="checkbox" checked={d.skip} onChange={(e) => set(p, { skip: e.target.checked })} />
                    Discard
                  </label>
                )}
              </div>
              {!done && !d.skip && (
                <div className="mt-3 grid gap-3 sm:grid-cols-[1fr_12rem]">
                  <div>
                    <label className="mb-1 block text-xs text-muted" htmlFor={`name-${p.source_path}`}>
                      Module name
                    </label>
                    <input
                      id={`name-${p.source_path}`}
                      className={`${inputClass} font-mono ${err ? "border-danger" : ""}`}
                      placeholder={p.suggested_name ? `for example, ${p.suggested_name}` : "lowercase letters, digits and hyphens"}
                      value={d.name}
                      maxLength={40}
                      required
                      onChange={(e) => setName(p, e.target.value.toLowerCase())}
                    />
                    {err && <p className="mt-1 text-xs text-danger">{err}</p>}
                  </div>
                  <div>
                    <label className="mb-1 block text-xs text-muted" htmlFor={`kind-${p.source_path}`}>
                      Type
                    </label>
                    <select
                      id={`kind-${p.source_path}`}
                      className={inputClass}
                      value={d.kind}
                      onChange={(e) => setKind(p, e.target.value as ModuleKind)}
                    >
                      {Object.entries(MODULE_KIND_LABEL).map(([k, label]) => (
                        <option key={k} value={k}>
                          {label}
                        </option>
                      ))}
                    </select>
                  </div>
                </div>
              )}
              {!done && !d.skip && (
                <fieldset className="mt-3 flex flex-wrap gap-x-5 gap-y-1 text-sm">
                  <legend className="sr-only">What to do with its code</legend>
                  <label className="flex items-center gap-2">
                    <input
                      type="radio"
                      name={`mode-${p.source_path}`}
                      checked={!d.imported}
                      onChange={() => set(p, { imported: false })}
                    />
                    Migrate
                    <span className="text-xs text-muted">rules and new code</span>
                  </label>
                  <label className="flex items-center gap-2">
                    <input
                      type="radio"
                      name={`mode-${p.source_path}`}
                      checked={d.imported}
                      onChange={() => set(p, { imported: true })}
                    />
                    Import as is
                    <span className="text-xs text-muted">same code, Docker and Ship only</span>
                  </label>
                </fieldset>
              )}
              {!done && !d.skip && (p.notes ?? []).length > 0 && (
                <ul className="mt-3 list-disc pl-5 text-xs text-warn">
                  {(p.notes ?? []).map((n) => (
                    <li key={n}>{n}</li>
                  ))}
                </ul>
              )}
              {!done && !d.skip && !d.imported && (
                <details className="mt-3">
                  <summary className="cursor-pointer text-xs text-link">
                    Plan (optional): instructions to migrate it
                  </summary>
                  <textarea
                    aria-label={`Plan for ${d.name || p.source_path}`}
                    className={`${inputClass} mt-2 h-72 font-mono text-xs`}
                    value={d.plan}
                    spellCheck={false}
                    onChange={(e) => set(p, { plan: e.target.value })}
                  />
                  <p className="mt-1 text-xs text-muted">
                    What you write overrides legacy: add what is missing, correct what changes and say what not to migrate.
                    If left empty, the rules come from legacy only.
                  </p>
                </details>
              )}
            </li>
          );
        })}
      </ul>
      {pending.length === 0 && (
        <p className="mt-4 text-sm text-ok">
          All proposed modules are created.{" "}
          <Link to={continueUrl} className="font-medium text-link hover:underline">
            {onlyCreated ? `Continue with ${onlyCreated.name} in Code →` : "Continue in Code → Modules →"}
          </Link>
        </p>
      )}
      <ErrorText error={error} />
    </Card>
  );
}
