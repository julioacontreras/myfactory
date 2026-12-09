// Settings: ajustes de IA del proyecto y valores (incluidos los secretos).
import { useEffect, useMemo, useState, type FormEvent, type CSSProperties } from "react";
import { Link, useOutletContext } from "react-router";

import { api, type LlmSettings, type LlmUsage, type Value } from "../api/client";
import type { ProjectContext } from "../components/Layout";
import { Button, Card, ErrorText, inputClass, PageHeader } from "../components/ui";
import { formatDate, formatTokens, formatTokenUse } from "../lib/format";
import { JiraCard } from "../components/JiraCard";

type Profile = { provider: string; model: string };
type Settings = {
  providers: Record<string, { models: string[] }>;
  profiles: Record<string, Profile>;
  purposes: Record<string, string>;
  limits: Record<string, number | boolean>;
};

const PURPOSE_LABEL: Record<string, string> = {
  summarize_file: "Resumir un fichero para el grafo",
  commit_message: "Mensaje de commit",
  ticket_comment: "Comentario de Jira",
  classify: "Clasificar un ticket o hallazgo",
  code_low: "Programar (complejidad baja)",
  code_medium: "Programar (complejidad media)",
  code_high: "Programar (complejidad alta)",
  review: "Revisar un diff",
  plan: "Planificar",
  split_monolith: "Decidir si un monolito se divide",
  extract_rules: "Extraer reglas: reglas, decisiones, flujos y pantallas",
  extract_rules_light: "Extraer reglas: vocabulario, operaciones y reparación",
  split_tables: "Base de datos: dueño de las tablas dudosas",
  link_tables: "Base de datos: enlace de tablas y columnas legacy",
  ship: "Completar los Dockerfile (Ship)",
};

const LIMIT_LABEL: Record<string, string> = {
  tool_turns_per_attempt: "Turnos de herramientas por intento",
  cycles_per_task: "Ciclos programador → verificador por tarea",
  task_cost_usd: "Coste máximo por tarea (USD)",
  project_budget_usd: "Presupuesto del proyecto (USD)",
  budget_warning_ratio: "Aviso de presupuesto (proporción)",
  task_timeout_minutes: "Tiempo máximo por tarea (min)",
  parallel_tasks: "Tareas en paralelo",
  allow_escalation: "Permitir subir de perfil",
};

/** Perfiles de más rápido a más capaz (local es el Student); los añadidos por el proyecto, al final. */
const PROFILE_ORDER = ["local", "fast", "standard", "deep"];
function sortProfiles<T>(entries: [string, T][]): [string, T][] {
  const rank = (n: string) => (PROFILE_ORDER.includes(n) ? PROFILE_ORDER.indexOf(n) : PROFILE_ORDER.length);
  return [...entries].sort(([a], [b]) => rank(a) - rank(b) || a.localeCompare(b));
}

/** Lo que el usuario ha cambiado respecto a lo que se cargó. */
function diff(base: Settings, edited: Settings): Record<string, Record<string, unknown>> {
  const out: Record<string, Record<string, unknown>> = {};
  for (const section of ["profiles", "purposes", "limits"] as const) {
    for (const [k, v] of Object.entries(edited[section])) {
      if (JSON.stringify(base[section][k]) !== JSON.stringify(v)) (out[section] ??= {})[k] = v;
    }
  }
  return out;
}

/** Cambios del proyecto: los que ya tenía, más los nuevos encima. */
function mergeOverrides(current: Record<string, unknown>, changes: Record<string, Record<string, unknown>>) {
  const out: Record<string, Record<string, unknown>> = {};
  for (const [section, entries] of Object.entries(current)) out[section] = { ...(entries as Record<string, unknown>) };
  for (const [section, entries] of Object.entries(changes)) out[section] = { ...out[section], ...entries };
  return out;
}

/** Gasto real frente al presupuesto: proporción entre 0 y 1 (0 si no hay presupuesto). */
export function budgetRatio(spentUsd: number, budgetUsd: number): number {
  if (!(budgetUsd > 0)) return 0;
  return Math.min(1, Math.max(0, spentUsd / budgetUsd));
}

function UsageBar({ usage, budget, warnAt }: { usage: LlmUsage; budget: number; warnAt: number }) {
  const ratio = budgetRatio(usage.cost_usd, budget);
  const color = ratio >= 1 ? "bg-danger" : ratio >= warnAt ? "bg-warn" : "bg-primary";
  // Con la suscripción el coste es 0: lo que cuenta son los tokens. El
  // presupuesto (en dólares) solo se muestra si hay gasto por tokens de API.
  const paid = usage.cost_usd > 0;
  const services = usage.by_service
    .map((s) => `${s.service.replace("myfactory-", "")} ${formatTokens(s.tokens_read + s.tokens_written)}`)
    .join(" · ");
  return (
    <div className="rounded-lg border border-line bg-bg/40 p-4">
      <div className="flex flex-wrap items-baseline justify-between gap-2 text-sm">
        <span className="font-semibold">Uso de IA del proyecto</span>
        <span className="tabular-nums">
          {formatTokenUse(usage) || "0 tokens"}
          {paid && (
            <span className="text-muted">
              {" "}
              · ${usage.cost_usd.toFixed(2)}
              {budget > 0 && ` de $${budget.toFixed(2)}`}
            </span>
          )}
        </span>
      </div>
      {paid && budget > 0 && (
        <div className="mt-2 h-1.5 rounded bg-elevated">
          <div className={`h-1.5 rounded ${color}`} style={{ width: `${Math.max(ratio * 100, 1)}%` }} />
        </div>
      )}
      <p className="mt-2 text-xs text-muted">
        {usage.calls} llamadas a modelos{services && ` · tokens por servicio: ${services}`}. Los leídos incluyen la
        caché.
        {paid && " Cuenta el gasto de todos los servicios: al llegar al presupuesto, ninguno llama más al modelo."}
      </p>
    </div>
  );
}

function LlmCard({ projectId }: { projectId: string }) {
  const [data, setData] = useState<LlmSettings | null>(null);
  const [usage, setUsage] = useState<LlmUsage | null>(null);
  const [edited, setEdited] = useState<Settings | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);

  const apply = (s: LlmSettings) => {
    setData(s);
    setEdited(structuredClone(s.effective) as Settings);
  };

  useEffect(() => {
    api
      .getLlmSettings(projectId)
      .then(apply)
      .catch((e: Error) => setError(e.message));
    api
      .getLlmUsage(projectId)
      .then(setUsage)
      .catch(() => setUsage(null));
  }, [projectId]);

  const models = useMemo(
    () =>
      edited
        ? Object.entries(edited.providers).flatMap(([provider, p]) => p.models.map((model) => ({ provider, model })))
        : [],
    [edited],
  );

  if (!edited || !data) return <Card title="IA">{error ?? "Cargando…"}</Card>;

  const save = async (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    setSaved(false);
    const changes = diff(data.effective as Settings, edited);
    try {
      apply(await api.updateLlmSettings(projectId, mergeOverrides(data.overrides, changes)));
      setSaved(true);
    } catch (err) {
      setError((err as Error).message);
    }
  };

  const set = <K extends keyof Settings>(section: K, key: string, value: Settings[K][string]) =>
    setEdited({ ...edited, [section]: { ...edited[section], [key]: value } });

  return (
    <Card title="IA" actions={<span className="text-xs text-muted">Solo se guarda lo que cambia respecto a los valores por defecto.</span>}>
      <form onSubmit={save} className="space-y-6">
        {usage && (
          <UsageBar
            usage={usage}
            budget={Number(edited.limits.project_budget_usd) || 0}
            warnAt={Number(edited.limits.budget_warning_ratio) || 0.8}
          />
        )}
        <div>
          <h3 className="mb-2 text-sm font-semibold">Perfiles</h3>
          <div className="grid gap-2 sm:grid-cols-3">
            {sortProfiles(Object.entries(edited.profiles)).map(([name, p]) => (
              <label key={name} className="text-sm">
                <span className="mb-1 block font-medium">{name}</span>
                <select
                  className={inputClass}
                  value={`${p.provider}/${p.model}`}
                  onChange={(e) => {
                    const [provider = "", model = ""] = e.target.value.split("/");
                    set("profiles", name, { provider, model });
                  }}
                >
                  {models.map((m) => (
                    <option key={`${m.provider}/${m.model}`} value={`${m.provider}/${m.model}`}>
                      {m.model}
                    </option>
                  ))}
                </select>
              </label>
            ))}
          </div>
        </div>
        <div>
          <h3 className="mb-2 text-sm font-semibold">Propósitos</h3>
          <div className="grid gap-x-6 gap-y-2 sm:grid-cols-2">
            {Object.entries(edited.purposes).map(([purpose, profile]) => (
              <label key={purpose} className="grid grid-cols-[minmax(0,1fr)_10rem] items-center gap-3 text-sm">
                <span>{PURPOSE_LABEL[purpose] ?? purpose}</span>
                <select
                  className={inputClass}
                  value={profile}
                  onChange={(e) => set("purposes", purpose, e.target.value)}
                >
                  {sortProfiles(Object.entries(edited.profiles)).map(([p]) => (
                    <option key={p}>{p}</option>
                  ))}
                </select>
              </label>
            ))}
          </div>
        </div>
        <div>
          <h3 className="mb-2 text-sm font-semibold">Límites</h3>
          <div className="grid gap-x-6 gap-y-2 sm:grid-cols-2">
            {Object.entries(edited.limits).map(([key, value]) => (
              <label key={key} className="grid grid-cols-[minmax(0,1fr)_10rem] items-center gap-3 text-sm">
                <span>{LIMIT_LABEL[key] ?? key}</span>
                {typeof value === "boolean" ? (
                  <input
                    type="checkbox"
                    className="size-4 accent-primary"
                    checked={value}
                    onChange={(e) => set("limits", key, e.target.checked)}
                  />
                ) : (
                  <input
                    type="number"
                    min={0}
                    step="any"
                    className={inputClass}
                    value={value}
                    onChange={(e) => set("limits", key, Number(e.target.value))}
                  />
                )}
              </label>
            ))}
          </div>
        </div>
        <div className="flex items-center gap-3">
          <Button type="submit">Guardar</Button>
          {saved && <span className="text-sm text-ok">Guardado</span>}
        </div>
        <ErrorText error={error} />
      </form>
    </Card>
  );
}

function ValuesCard({ projectId, onValues }: { projectId: string; onValues: (v: Value[]) => void }) {
  const [values, setValues] = useState<Value[]>([]);
  const [form, setForm] = useState({ name: "", value: "", is_secret: false, destination: "", environment: "" });
  const [error, setError] = useState<string | null>(null);

  const load = () =>
    api
      .listValues(projectId)
      .then((v) => {
        setValues(v);
        onValues(v);
      })
      .catch((e: Error) => setError(e.message));
  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [projectId]);

  const save = async (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    try {
      const { name, ...body } = form;
      await api.setValue(projectId, name, body);
      setForm({ name: "", value: "", is_secret: false, destination: "", environment: "" });
      await load();
    } catch (err) {
      setError((err as Error).message);
    }
  };

  const remove = async (name: string) => {
    if (!confirm(`¿Borrar ${name}?`)) return;
    try {
      await api.deleteValue(projectId, name);
      await load();
    } catch (err) {
      setError((err as Error).message);
    }
  };

  return (
    <Card title="Valores del proyecto">
      <table className="w-full text-left text-sm">
        <thead className="text-xs text-muted">
          <tr>
            <th className="py-2">Nombre</th>
            <th>Valor</th>
            <th>Destino</th>
            <th>Environment</th>
            <th>Cambiado</th>
            <th />
          </tr>
        </thead>
        <tbody className="divide-y divide-line/60">
          {values.map((v) => (
            <tr key={v.name}>
              <td className="py-2 font-mono">{v.name}</td>
              <td className="max-w-xs truncate">
                {v.is_secret ? <span className="text-muted/60">•••••• (secreto)</span> : v.value}
              </td>
              <td>{v.destination}</td>
              <td>{v.environment}</td>
              <td className="text-xs text-muted">{formatDate(v.updated_at)}</td>
              <td className="text-right">
                <Button variant="secondary" onClick={() => remove(v.name)}>
                  Borrar
                </Button>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      <form onSubmit={save} className="mt-4 grid items-start gap-2 sm:grid-cols-[1fr_1.5fr_1fr_1fr_auto_auto]">
        <input className={inputClass} placeholder="NOMBRE" value={form.name} onChange={(e) => setForm({ ...form, name: e.target.value })} />
        {/* Área de texto: una clave SSH o la salida de ssh-keyscan tienen varias líneas.
            Si es secreto, el texto se oculta mientras se escribe. */}
        <textarea
          className={`${inputClass} min-h-9 font-mono`}
          rows={form.value.includes("\n") ? 4 : 1}
          placeholder="Valor"
          autoComplete="off"
          spellCheck={false}
          style={form.is_secret ? ({ WebkitTextSecurity: "disc" } as CSSProperties) : undefined}
          value={form.value}
          onChange={(e) => setForm({ ...form, value: e.target.value })}
        />
        <input className={inputClass} placeholder="Destino (github…)" value={form.destination} onChange={(e) => setForm({ ...form, destination: e.target.value })} />
        <input className={inputClass} placeholder="Environment" value={form.environment} onChange={(e) => setForm({ ...form, environment: e.target.value })} />
        <label className="flex items-center gap-1 text-sm">
          <input type="checkbox" checked={form.is_secret} onChange={(e) => setForm({ ...form, is_secret: e.target.checked })} />
          Secreto
        </label>
        <Button type="submit" disabled={!form.name || !form.value}>
          Guardar
        </Button>
      </form>
      <p className="mt-2 text-xs text-muted">
        Los secretos se cifran en el servidor con la clave pública y su valor no se vuelve a mostrar. Estos valores son
        del proyecto: los de destino <code>deploy</code> los reciben todos sus módulos al desplegarse. Las variables de
        un solo módulo van en su página (Variables de entorno) y mandan sobre estas.
      </p>
      <ErrorText error={error} />
    </Card>
  );
}

export function Settings() {
  const { project } = useOutletContext<ProjectContext>();
  const [values, setValues] = useState<Value[]>([]);
  return (
    <>
      <PageHeader title="Settings" description="Ajustes del proyecto." />
      <div className="space-y-6">
        <LlmCard projectId={project.id} />
        <ValuesCard projectId={project.id} onValues={setValues} />
        <JiraCard projectId={project.id} values={values} />
        <p className="text-xs text-muted">
          Jira también se configura en{" "}
          <Link to={`/p/${project.id}/code/ticket/settings`} className="text-link hover:underline">
            Code → Ticket → Settings
          </Link>
          , donde se piden los cambios con un prompt.
        </p>
      </div>
    </>
  );
}
