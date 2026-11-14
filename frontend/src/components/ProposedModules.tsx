// Módulos que propone un análisis: uno por cada parte detectada. La persona
// pone el nombre de cada uno (obligatorio), puede cambiar el tipo o descartar
// la propuesta, y los crea todos a la vez.
import { useMemo, useState } from "react";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";

import { api, type Module, type ModuleKind } from "../api/client";
import { MODULE_KIND_LABEL, moduleNameError, type ProposedModule } from "../lib/report";
import { Button, Card, ErrorText, inputClass } from "./ui";

type Draft = { name: string; kind: ModuleKind; skip: boolean };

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
  /** Módulos que ya existen en el proyecto. */
  modules: Module[];
  onCreated: (created: Module[]) => Promise<void> | void;
}) {
  const [drafts, setDrafts] = useState<Record<string, Draft>>({});
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [touched, setTouched] = useState(false);

  // Una propuesta ya está creada si hay un módulo que salió de su carpeta.
  const existing = useMemo(() => new Map(modules.map((m) => [m.source_path, m])), [modules]);
  const pending = proposed.filter((p) => !existing.has(p.source_path));
  const draft = (p: ProposedModule): Draft => drafts[p.source_path] ?? { name: "", kind: p.kind, skip: false };
  const set = (p: ProposedModule, patch: Partial<Draft>) =>
    setDrafts((d) => ({ ...d, [p.source_path]: { ...draft(p), ...patch } }));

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
        chosen.map((p) => ({ name: draft(p).name.trim(), kind: draft(p).kind, source_path: p.source_path })),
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
      title="Módulos propuestos"
      actions={
        pending.length > 0 && (
          <Button onClick={create} disabled={busy || chosen.length === 0}>
            {busy ? "Creando…" : chosen.length === 1 ? "Crear módulo" : `Crear ${chosen.length} módulos`}
          </Button>
        )
      }
    >
      <p className="mb-4 text-sm text-muted">
        El análisis propone un módulo por cada parte que detecta. Pon el nombre de cada uno: será también el nombre de
        su carpeta (se puede cambiar después en Modules). Cada módulo empieza con una copia de su código de legacy/ y
        con su propio plan.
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
                    {p.files} ficheros · {p.endpoints} endpoints
                    {p.frameworks.length > 0 && ` · ${p.frameworks.join(", ")}`}
                  </span>
                </p>
                {done ? (
                  <span className="rounded bg-ok/15 px-1.5 py-0.5 text-xs font-medium text-ok">
                    Creado: {done.name}
                  </span>
                ) : (
                  <label className="flex items-center gap-2 text-xs text-muted">
                    <input type="checkbox" checked={d.skip} onChange={(e) => set(p, { skip: e.target.checked })} />
                    Descartar
                  </label>
                )}
              </div>
              {!done && !d.skip && (
                <div className="mt-3 grid gap-3 sm:grid-cols-[1fr_12rem]">
                  <div>
                    <label className="mb-1 block text-xs text-muted" htmlFor={`name-${p.source_path}`}>
                      Nombre del módulo
                    </label>
                    <input
                      id={`name-${p.source_path}`}
                      className={`${inputClass} font-mono ${err ? "border-danger" : ""}`}
                      placeholder={p.suggested_name ? `por ejemplo, ${p.suggested_name}` : "minúsculas, números y guiones"}
                      value={d.name}
                      maxLength={40}
                      required
                      onChange={(e) => set(p, { name: e.target.value.toLowerCase() })}
                    />
                    {err && <p className="mt-1 text-xs text-danger">{err}</p>}
                  </div>
                  <div>
                    <label className="mb-1 block text-xs text-muted" htmlFor={`kind-${p.source_path}`}>
                      Tipo
                    </label>
                    <select
                      id={`kind-${p.source_path}`}
                      className={inputClass}
                      value={d.kind}
                      onChange={(e) => set(p, { kind: e.target.value as ModuleKind })}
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
                <details className="mt-3">
                  <summary className="cursor-pointer text-xs text-link">Ver su plan</summary>
                  <article className="prose-plan mt-2 max-h-80 overflow-auto rounded-lg border border-line bg-bg/40 p-4">
                    <Markdown remarkPlugins={[remarkGfm]}>{p.plan_markdown}</Markdown>
                  </article>
                </details>
              )}
            </li>
          );
        })}
      </ul>
      {pending.length === 0 && <p className="mt-4 text-sm text-ok">Todos los módulos propuestos están creados.</p>}
      <ErrorText error={error} />
    </Card>
  );
}
