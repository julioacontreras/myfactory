// Models: los modelos propios (docs/llm-plan.md). Un modelo local (el
// Student) aprende de Claude con los ejemplos que la fábrica ya validó.
// Aquí: los permisos del proyecto, el dataset, las versiones, la activa y
// volver atrás.
import { useCallback, useEffect, useState } from "react";
import { useOutletContext } from "react-router";

import {
  api,
  type DistillExample,
  type DistillFailure,
  type DistillOverview,
  type DistillVersion,
  type LlmSettings,
} from "../api/client";
import { EvolutionChart } from "../components/EvolutionChart";
import type { ProjectContext } from "../components/Layout";
import { Button, Card, ErrorText, inputClass, PageHeader } from "../components/ui";
import { formatDate, shortCommit } from "../lib/format";
import {
  EXAMPLE_STATUS_LABEL,
  ORIGIN_LABEL,
  VERSION_STATUS_LABEL,
  benchmarkText,
  canActivate,
  countOf,
  distillSettings,
  evolutionOf,
  lossText,
} from "../lib/distill";

const STATUS_STYLE: Record<string, string> = {
  active: "bg-ok/15 text-ok",
  evaluated: "bg-link/15 text-link",
  training: "bg-violet/20 text-[#c4a1ff]",
  evaluating: "bg-violet/20 text-[#c4a1ff]",
  failed: "bg-danger/15 text-danger",
  retired: "bg-elevated text-muted",
  approved: "bg-ok/15 text-ok",
  quarantined: "bg-warn/15 text-warn",
  rejected: "bg-danger/15 text-danger",
  candidate: "bg-elevated text-muted",
  queued: "bg-elevated text-muted",
  running: "bg-violet/20 text-[#c4a1ff]",
  done: "bg-ok/15 text-ok",
};

function Badge({ status, label }: { status: string; label?: string }) {
  return (
    <span className={`rounded px-1.5 py-0.5 text-xs font-medium ${STATUS_STYLE[status] ?? "bg-elevated text-muted"}`}>
      {label ?? status}
    </span>
  );
}

function Stat({ label, value }: { label: string; value: number | string }) {
  return (
    <div className="rounded-lg border border-line bg-bg/40 px-3 py-2">
      <div className="text-xs text-muted">{label}</div>
      <div className="text-lg font-semibold tabular-nums">{value}</div>
    </div>
  );
}

/** Permisos del proyecto: que sus tareas entrenen y que el Student programe. */
function ProjectCard({ projectId }: { projectId: string }) {
  const [settings, setSettings] = useState<LlmSettings | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);

  useEffect(() => {
    api
      .getLlmSettings(projectId)
      .then(setSettings)
      .catch((e: Error) => setError(e.message));
  }, [projectId]);

  if (!settings) return <Card title="Este proyecto">{error ?? "Cargando…"}</Card>;
  const current = distillSettings(settings.effective);

  const toggle = async (key: "collect" | "use_student" | "supervise", value: boolean) => {
    setError(null);
    setNote(null);
    const overrides = { ...(settings.overrides as Record<string, unknown>) };
    overrides.distill = { ...((overrides.distill as Record<string, unknown>) ?? {}), [key]: value };
    try {
      setSettings(await api.updateLlmSettings(projectId, overrides));
    } catch (e) {
      setError((e as Error).message);
    }
  };

  const backfill = async () => {
    setError(null);
    setNote(null);
    try {
      const r = await api.backfillExamples(projectId);
      setNote(
        `Mirando ${r.tasks} tareas integradas en segundo plano. El resultado sale en Tracking (distill.backfill).`,
      );
    } catch (e) {
      setError((e as Error).message);
    }
  };

  return (
    <Card title="Este proyecto">
      <div className="space-y-3 text-sm">
        <label className="flex items-start gap-3">
          <input
            type="checkbox"
            className="mt-1"
            checked={current.collect}
            onChange={(e) => toggle("collect", e.target.checked)}
          />
          <span>
            <span className="font-medium">Sus tareas entrenan</span>
            <span className="block text-muted">
              Cada tarea integrada que toca solo un fichero de <code>src/ops/</code> se guarda como ejemplo. La
              entrada lleva reglas y código generado; nunca <code>legacy/</code> ni datos.
            </span>
          </span>
        </label>
        <label className="flex items-start gap-3">
          <input
            type="checkbox"
            className="mt-1"
            checked={current.use_student}
            onChange={(e) => toggle("use_student", e.target.checked)}
          />
          <span>
            <span className="font-medium">El Student programa sus tareas bajas</span>
            <span className="block text-muted">
              Solo si hay una versión activa y el modelo local está arrancado (<code>LOCAL_LLM_URL</code>). Si el
              revisor lo rechaza dos veces, sube a Claude. La revisión del diff sigue en Claude.
            </span>
          </span>
        </label>
        <label className="flex items-start gap-3 pl-7">
          <input
            type="checkbox"
            className="mt-1"
            checked={current.supervise}
            disabled={!current.use_student}
            onChange={(e) => toggle("supervise", e.target.checked)}
          />
          <span>
            <span className="font-medium">Revisar al Student antes de integrar</span>
            <span className="block text-muted">
              Lo que el verificador le aprueba espera en el plan («Espera tu revisión») con su diff. Si lo apruebas, se
              integra; si lo rechazas, la programa Claude y verás las dos versiones.
            </span>
          </span>
        </label>
        <div className="flex items-center gap-3">
          <Button variant="secondary" disabled={!current.collect} onClick={backfill}>
            Guardar las tareas ya integradas
          </Button>
          {!current.collect && <span className="text-xs text-muted">Activa antes «Sus tareas entrenan».</span>}
        </div>
        {note && <p className="text-xs text-muted">{note}</p>}
        <ErrorText error={error} />
      </div>
    </Card>
  );
}

function VersionRow({ v, onChange }: { v: DistillVersion; onChange: () => void }) {
  const [error, setError] = useState<string | null>(null);
  const act = async (f: () => Promise<unknown>) => {
    setError(null);
    try {
      await f();
      onChange();
    } catch (e) {
      setError((e as Error).message);
    }
  };
  return (
    <tr className="border-t border-line align-top">
      <td className="py-2 pr-3 font-mono">{v.version}</td>
      <td className="py-2 pr-3">
        <Badge status={v.status} label={VERSION_STATUS_LABEL[v.status]} />
        {v.error && <div className="mt-1 max-w-xs text-xs text-danger">{v.error}</div>}
      </td>
      <td className="py-2 pr-3">
        <div className="break-all text-xs">{v.base_model}</div>
        <div className="text-xs text-muted">
          {v.trained ? `adaptador sobre ${v.dataset_version}` : "sin entrenar (Checker)"}
        </div>
      </td>
      <td className="py-2 pr-3 text-xs">
        <div>{benchmarkText(v.metrics) || "—"}</div>
        <div className="text-muted">{lossText(v.metrics)}</div>
      </td>
      <td className="py-2 pr-3 text-xs text-muted">{formatDate(v.created_at)}</td>
      <td className="py-2 text-right">
        <div className="flex justify-end gap-2">
          {canActivate(v.status) && (
            <Button variant="secondary" onClick={() => act(() => api.activateDistillVersion(v.id))}>
              Activar
            </Button>
          )}
          {v.status !== "retired" && v.status !== "training" && v.status !== "evaluating" && (
            <Button variant="secondary" onClick={() => act(() => api.retireDistillVersion(v.id))}>
              Retirar
            </Button>
          )}
        </div>
        <ErrorText error={error} />
      </td>
    </tr>
  );
}

function ExampleDetail({ id, onChange }: { id: string; onChange: () => void }) {
  const [e, setE] = useState<DistillExample | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    api
      .getDistillExample(id)
      .then(setE)
      .catch((err: Error) => setError(err.message));
  }, [id]);
  if (!e) return <div className="p-3 text-sm text-muted">{error ?? "Cargando…"}</div>;
  const set = async (status: string) => {
    try {
      setE(await api.setDistillExampleStatus(id, status, "a mano"));
      onChange();
    } catch (err) {
      setError((err as Error).message);
    }
  };
  return (
    <div className="space-y-3 p-3">
      <div className="flex flex-wrap gap-2">
        <Button variant="secondary" onClick={() => set("approved")}>
          Aprobar
        </Button>
        <Button variant="secondary" onClick={() => set("rejected")}>
          Rechazar
        </Button>
        <Button variant="secondary" onClick={() => set("quarantined")}>
          Cuarentena
        </Button>
      </div>
      {e.status_reason && <p className="text-xs text-warn">{e.status_reason}</p>}
      <div className="grid gap-3 lg:grid-cols-2">
        <div>
          <h4 className="mb-1 text-xs font-semibold text-muted">Entrada</h4>
          <pre className="max-h-96 overflow-auto rounded-lg bg-bg p-3 font-mono text-xs whitespace-pre-wrap">
            {e.input}
          </pre>
        </div>
        <div>
          <h4 className="mb-1 text-xs font-semibold text-muted">Salida</h4>
          <pre className="max-h-96 overflow-auto rounded-lg bg-bg p-3 font-mono text-xs whitespace-pre-wrap">
            {e.output}
          </pre>
        </div>
      </div>
      <ErrorText error={error} />
    </div>
  );
}

function ExamplesCard({ projectId, onChange }: { projectId: string; onChange: () => void }) {
  const [onlyProject, setOnlyProject] = useState(true);
  const [status, setStatus] = useState("");
  const [rows, setRows] = useState<DistillExample[]>([]);
  const [total, setTotal] = useState(0);
  const [open, setOpen] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(() => {
    api
      .listDistillExamples({ project_id: onlyProject ? projectId : "", status, limit: 50 })
      .then((r) => {
        setRows(r.examples);
        setTotal(r.total);
      })
      .catch((e: Error) => setError(e.message));
  }, [onlyProject, projectId, status]);
  useEffect(load, [load]);

  return (
    <Card
      title={`Ejemplos (${total})`}
      actions={
        <div className="flex items-center gap-3 text-sm">
          <label className="flex items-center gap-2">
            <input type="checkbox" checked={onlyProject} onChange={(e) => setOnlyProject(e.target.checked)} />
            Solo este proyecto
          </label>
          <select className={inputClass} value={status} onChange={(e) => setStatus(e.target.value)}>
            <option value="">Todos</option>
            {Object.entries(EXAMPLE_STATUS_LABEL).map(([k, l]) => (
              <option key={k} value={k}>
                {l}
              </option>
            ))}
          </select>
        </div>
      }
    >
      <ErrorText error={error} />
      {rows.length === 0 ? (
        <p className="text-sm text-muted">
          Aún no hay ejemplos. Salen de las tareas integradas de los proyectos que dejan entrenar.
        </p>
      ) : (
        <ul className="divide-y divide-line text-sm">
          {rows.map((e) => (
            <li key={e.id}>
              <button
                className="flex w-full flex-wrap items-center gap-2 py-2 text-left hover:bg-elevated/40"
                onClick={() => setOpen(open === e.id ? null : e.id)}
              >
                <Badge status={e.status} label={EXAMPLE_STATUS_LABEL[e.status]} />
                <span className="font-mono">
                  {e.module}/{e.operation}
                </span>
                <span className="text-xs text-muted">
                  {ORIGIN_LABEL[e.origin] ?? e.origin} · {e.split} · {e.model} · {shortCommit(e.commit)} ·{" "}
                  {formatDate(e.created_at)}
                </span>
              </button>
              {open === e.id && (
                <ExampleDetail
                  id={e.id}
                  onChange={() => {
                    load();
                    onChange();
                  }}
                />
              )}
            </li>
          ))}
        </ul>
      )}
    </Card>
  );
}

function FailuresCard({ projectId }: { projectId: string }) {
  const [rows, setRows] = useState<DistillFailure[]>([]);
  useEffect(() => {
    api
      .listDistillFailures(projectId, 20)
      .then(setRows)
      .catch(() => setRows([]));
  }, [projectId]);
  if (rows.length === 0) return null;
  return (
    <Card title="Intentos del Student que no pasaron">
      <ul className="divide-y divide-line text-sm">
        {rows.map((f) => (
          <li key={f.id} className="py-2">
            <div className="flex flex-wrap items-center gap-2">
              <span className="font-mono">
                {f.module}/{f.operation}
              </span>
              <span className="text-xs text-muted">{formatDate(f.created_at)}</span>
              {f.corrected_by && <Badge status="done" label="corregido por Claude" />}
            </div>
            <p className="mt-1 line-clamp-2 text-xs text-muted">{f.errors}</p>
          </li>
        ))}
      </ul>
    </Card>
  );
}

export function Models() {
  const { project } = useOutletContext<ProjectContext>();
  const [data, setData] = useState<DistillOverview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [baseModel, setBaseModel] = useState("");
  const [busy, setBusy] = useState(false);

  const load = useCallback(() => {
    api
      .getDistill()
      .then((d) => {
        setData(d);
        setError(null);
      })
      .catch((e: Error) => setError(e.message));
  }, []);
  useEffect(() => {
    load();
    const t = setInterval(load, 10_000);
    return () => clearInterval(t);
  }, [load]);

  const run = async (f: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await f();
      load();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const approved = data ? countOf(data.by_status, "approved") : 0;
  const latest = data?.datasets[0];

  return (
    <div className="space-y-6">
      <PageHeader
        title="Models"
        description="El Student: un modelo local que aprende de Claude con lo que la fábrica ya validó. El verificador decide qué es correcto: solo entra en el dataset lo que pasó build, tests, test por regla y revisión."
      />
      <ProjectCard projectId={project.id} />
      <ErrorText error={error} />
      {data && (
        <>
          <Card title="Versión activa">
            {data.active ? (
              <div className="space-y-1 text-sm">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="font-mono text-base font-semibold">{data.active.version}</span>
                  <Badge status="active" label="Activa" />
                  <span className="text-muted">desde {formatDate(data.active.activated_at)}</span>
                </div>
                <div className="break-all text-muted">
                  {data.active.base_model}
                  {data.active.trained && ` + adaptador ${data.active.adapter_path} (${data.active.dataset_version})`}
                </div>
                <div>{benchmarkText(data.active.metrics)}</div>
              </div>
            ) : (
              <p className="text-sm text-muted">
                No hay versión activa: el Student no programa. Entrena una versión (o prueba un modelo base) y
                actívala cuando la evaluación diga que sirve.
              </p>
            )}
          </Card>

          <Card title="Evolución">
            <EvolutionChart points={evolutionOf(data.versions)} />
            <p className="mt-2 text-xs text-muted">
              Pasan: build, tests y test por regla en el sandbox. Los números de cada versión están en la tabla de
              versiones.
            </p>
          </Card>

          <Card
            title="Dataset"
            actions={
              <Button disabled={busy || approved === 0} onClick={() => run(api.freezeDataset)}>
                Congelar dataset
              </Button>
            }
          >
            <div className="grid gap-2 sm:grid-cols-3 lg:grid-cols-6">
              <Stat label="Aprobados" value={approved} />
              <Stat label="Nuevos desde el último" value={data.approved_since_last_dataset} />
              <Stat label="Cuarentena" value={countOf(data.by_status, "quarantined")} />
              <Stat label="Rechazados" value={countOf(data.by_status, "rejected")} />
              <Stat label="Benchmark" value={countOf(data.by_split, "benchmark")} />
              <Stat label="Intentos fallidos" value={data.failures} />
            </div>
            <p className="mt-3 text-xs text-muted">
              Por origen: {countOf(data.by_origin, "teacher")} de Claude · {countOf(data.by_origin, "student")} del
              Student · {countOf(data.by_origin, "teacher_correction")} de Claude corrigiendo al Student. El
              benchmark se aparta por operación y no cambia entre versiones.
            </p>
            {data.datasets.length > 0 && (
              <ul className="mt-3 space-y-1 text-sm">
                {data.datasets.map((d) => (
                  <li key={d.id} className="flex flex-wrap gap-2">
                    <span className="font-mono">{d.version}</span>
                    <span className="text-muted">
                      {d.train} de entrenamiento · {d.valid} de validación · {d.benchmark} de benchmark ·{" "}
                      {d.projects.length} proyectos · {formatDate(d.created_at)}
                    </span>
                  </li>
                ))}
              </ul>
            )}
          </Card>

          <Card
            title="Versiones"
            actions={
              <div className="flex flex-wrap items-center gap-2">
                <input
                  className={`${inputClass} w-72`}
                  placeholder="Modelo base (vacío: el de por defecto)"
                  value={baseModel}
                  onChange={(e) => setBaseModel(e.target.value)}
                />
                <Button
                  variant="secondary"
                  disabled={busy || !latest}
                  title="Genera el benchmark con el modelo base, sin entrenar"
                  onClick={() => run(() => api.createDistillVersion({ train: false, base_model: baseModel }))}
                >
                  Probar sin entrenar
                </Button>
                <Button
                  disabled={busy || !latest || latest.train === 0}
                  onClick={() => run(() => api.createDistillVersion({ train: true, base_model: baseModel }))}
                >
                  Entrenar con {latest?.version ?? "el último dataset"}
                </Button>
              </div>
            }
          >
            {data.versions.length === 0 ? (
              <p className="text-sm text-muted">
                Aún no hay versiones. El entrenador corre en el host (<code>python trainer/trainer.py --serve</code>):
                entrena con MLX, genera el benchmark y myfactory-code lo comprueba en el sandbox.
              </p>
            ) : (
              <div className="overflow-x-auto">
                <table className="w-full text-sm">
                  <thead className="text-left text-xs text-muted">
                    <tr>
                      <th className="pb-2 font-medium">Versión</th>
                      <th className="pb-2 font-medium">Estado</th>
                      <th className="pb-2 font-medium">Modelo</th>
                      <th className="pb-2 font-medium">Benchmark</th>
                      <th className="pb-2 font-medium">Creada</th>
                      <th />
                    </tr>
                  </thead>
                  <tbody>
                    {data.versions.map((v) => (
                      <VersionRow key={v.id} v={v} onChange={load} />
                    ))}
                  </tbody>
                </table>
              </div>
            )}
            <p className="mt-3 text-xs text-muted">
              Una versión solo debe activarse si mejora a la activa en el benchmark; que baje la pérdida de
              entrenamiento no cuenta. Volver atrás es activar otra: los adaptadores no se borran.
            </p>
          </Card>

          {data.jobs.length > 0 && (
            <Card title="Trabajos">
              <ul className="space-y-1 text-sm">
                {data.jobs.map((j) => (
                  <li key={j.id} className="flex flex-wrap items-center gap-2">
                    <Badge status={j.status} />
                    <span className="font-mono">{j.kind}</span>
                    <span className="text-xs text-muted">
                      {j.worker} · {formatDate(j.created_at)}
                    </span>
                    {j.error && <span className="text-xs text-danger">{j.error}</span>}
                  </li>
                ))}
              </ul>
            </Card>
          )}
        </>
      )}
      <ExamplesCard projectId={project.id} onChange={load} />
      <FailuresCard projectId={project.id} />
    </div>
  );
}
