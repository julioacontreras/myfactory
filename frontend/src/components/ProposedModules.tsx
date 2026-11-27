// Módulos que propone un análisis: uno por cada parte detectada. La persona
// pone el nombre de cada uno (obligatorio), puede cambiar el tipo, elegir si
// se migra (sus reglas salen del legacy y el código se genera) o se importa
// tal cual (se copia su código y solo se prepara su Docker), escribir su plan
// (opcional, al migrar) o descartar la propuesta, y los crea todos a la vez.
import { useMemo, useState } from "react";
import { Link } from "react-router";

import { api, type Module, type ModuleKind } from "../api/client";
import { isUntouchedTemplate, planTemplate } from "../lib/planTemplates";
import { MODULE_KIND_LABEL, moduleNameError, type ProposedModule } from "../lib/report";
import { Button, Card, ErrorText, inputClass } from "./ui";

/** Tipo con el que empieza cada propuesta, sea cual sea el que detecte el análisis. */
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
  const draft = (p: ProposedModule): Draft =>
    drafts[p.source_path] ?? { name: "", kind: DEFAULT_KIND, skip: false, plan: planTemplate(DEFAULT_KIND, ""), imported: false };
  const set = (p: ProposedModule, patch: Partial<Draft>) =>
    setDrafts((d) => ({ ...d, [p.source_path]: { ...draft(p), ...patch } }));
  // La plantilla sigue al nombre y al tipo mientras no se haya tocado.
  const setName = (p: ProposedModule, name: string) => {
    const d = draft(p);
    set(p, { name, plan: isUntouchedTemplate(d.plan) ? planTemplate(d.kind, name) : d.plan });
  };
  const setKind = (p: ProposedModule, kind: ModuleKind) => {
    const d = draft(p);
    const replace =
      isUntouchedTemplate(d.plan) ||
      confirm(`¿Sustituir lo que has escrito en el plan por la plantilla de ${MODULE_KIND_LABEL[kind]}?`);
    set(p, { kind, plan: replace ? planTemplate(kind, d.name) : d.plan });
  };

  // Al terminar se sigue en Code → Modules, en el módulo si solo hay uno.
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
          // Importado: sin plan (no hay reglas que extraer).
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
        su carpeta (se puede cambiar después en Modules). Elige qué hacer con su código. Migrar: el código de legacy/
        no se copia; se extraen sus reglas, que revisas y apruebas antes de generar el código nuevo, y su plan
        (opcional) son instrucciones para esa extracción. Importar tal cual: se copia su código de legacy/ sin
        cambios y solo se prepara su Docker para desplegarlo.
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
                  <Link
                    to={moduleUrl(done)}
                    className="rounded bg-ok/15 px-1.5 py-0.5 text-xs font-medium text-ok hover:underline"
                  >
                    Creado: {done.name} →
                  </Link>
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
                      onChange={(e) => setName(p, e.target.value.toLowerCase())}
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
                  <legend className="sr-only">Qué hacer con su código</legend>
                  <label className="flex items-center gap-2">
                    <input
                      type="radio"
                      name={`mode-${p.source_path}`}
                      checked={!d.imported}
                      onChange={() => set(p, { imported: false })}
                    />
                    Migrar
                    <span className="text-xs text-muted">reglas y código nuevo</span>
                  </label>
                  <label className="flex items-center gap-2">
                    <input
                      type="radio"
                      name={`mode-${p.source_path}`}
                      checked={d.imported}
                      onChange={() => set(p, { imported: true })}
                    />
                    Importar tal cual
                    <span className="text-xs text-muted">mismo código, solo Docker y Ship</span>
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
                    Plan (opcional): instrucciones para migrarlo
                  </summary>
                  <textarea
                    aria-label={`Plan de ${d.name || p.source_path}`}
                    className={`${inputClass} mt-2 h-72 font-mono text-xs`}
                    value={d.plan}
                    spellCheck={false}
                    onChange={(e) => set(p, { plan: e.target.value })}
                  />
                  <p className="mt-1 text-xs text-muted">
                    Lo que escribas manda sobre el legacy: añade lo que falte, corrige lo que cambie y di qué no migrar.
                    Sin rellenar, las reglas salen solo del legacy.
                  </p>
                </details>
              )}
            </li>
          );
        })}
      </ul>
      {pending.length === 0 && (
        <p className="mt-4 text-sm text-ok">
          Todos los módulos propuestos están creados.{" "}
          <Link to={continueUrl} className="font-medium text-link hover:underline">
            {onlyCreated ? `Continuar con ${onlyCreated.name} en Code →` : "Continuar en Code → Modules →"}
          </Link>
        </p>
      )}
      <ErrorText error={error} />
    </Card>
  );
}
