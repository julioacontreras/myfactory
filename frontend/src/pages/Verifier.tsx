// Verifier: prueba los módulos api (REST) y service (gRPC) en el sandbox,
// cada uno por separado y conectados entre sí, con casos que salen de sus
// reglas. Cada caso lleva un trackingId: con él se ve su recorrido por los
// logs de todos los módulos.
import { Fragment, useCallback, useEffect, useMemo, useState } from "react";
import { useOutletContext } from "react-router";

import {
  api,
  type Flow,
  type LogCollection,
  type LogLine,
  type Module,
  type Validation,
} from "../api/client";
import type { ProjectContext } from "../components/Layout";
import {
  Button,
  Card,
  ErrorText,
  PageHeader,
  inputClass,
} from "../components/ui";
import { useSteps } from "../hooks/useSteps";
import { formatDate, shortCommit } from "../lib/format";
import { MODULE_KIND_LABEL } from "../lib/report";
import {
  ACTIVE_VALIDATION,
  KIND_LABEL,
  LEVEL_STYLE,
  STAGE_LABEL,
  VALIDATION_STATUS,
  casesByPhase,
  latestFor,
  moduleState,
  verifiable,
} from "../lib/validation";

function Badge({ label, style }: { label: string; style: string }) {
  return (
    <span className={`rounded px-1.5 py-0.5 text-xs font-medium ${style}`}>
      {label}
    </span>
  );
}

function time(ts?: string | null): string {
  if (!ts) return "";
  const d = new Date(ts);
  return `${d.toLocaleTimeString()}.${String(d.getMilliseconds()).padStart(3, "0")}`;
}

/** El recorrido de un trackingId: qué módulo hizo qué, cuánto tardó y dónde falló. */
function FlowPanel({
  projectId,
  trackingId,
  onClose,
}: {
  projectId: string;
  trackingId: string;
  onClose: () => void;
}) {
  const [flow, setFlow] = useState<Flow | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    setFlow(null);
    api
      .getFlow(projectId, trackingId)
      .then(setFlow)
      .catch((e: Error) => setError(e.message));
  }, [projectId, trackingId]);
  const start = flow?.hops[0]?.started
    ? new Date(flow.hops[0].started).getTime()
    : 0;
  const end = flow
    ? Math.max(
        ...flow.hops.map((h) =>
          h.started ? new Date(h.started).getTime() + h.ms : 0,
        ),
        start + 1,
      )
    : 1;
  return (
    <Card
      title="Recorrido"
      actions={
        <div className="flex items-center gap-3">
          <span className="font-mono text-xs text-muted">{trackingId}</span>
          <Button variant="secondary" onClick={onClose}>
            Cerrar
          </Button>
        </div>
      }
    >
      <ErrorText error={error} />
      {!flow && !error && <p className="text-sm text-muted">Cargando…</p>}
      {flow && flow.lines.length === 0 && (
        <p className="text-sm text-muted">
          No hay logs con este trackingId (los módulos generados antes de los
          logs con trackingId no los escriben).
        </p>
      )}
      {flow && flow.hops.length > 0 && (
        <ol className="space-y-1.5">
          {flow.hops.map((h, i) => {
            const t0 = h.started ? new Date(h.started).getTime() : start;
            const left = ((t0 - start) / (end - start)) * 100;
            const width = Math.max((h.ms / (end - start)) * 100, 1);
            return (
              <li
                key={i}
                className="grid grid-cols-[12rem_1fr_9rem] items-center gap-3 text-sm"
              >
                <span className="truncate">
                  <span className="font-mono">{h.module}</span>{" "}
                  <span className="text-muted">{h.operation}</span>
                </span>
                <span className="relative h-3 rounded bg-elevated">
                  <span
                    className={`absolute top-0 h-3 rounded ${h.failed ? "bg-danger/70" : "bg-ok/70"}`}
                    style={{ left: `${left}%`, width: `${width}%` }}
                  />
                </span>
                <span
                  className={`text-xs ${h.failed ? "text-danger" : "text-ok"}`}
                >
                  {h.outcome} · {h.ms} ms
                </span>
              </li>
            );
          })}
        </ol>
      )}
      {flow && flow.lines.length > 0 && <LogTable lines={flow.lines} />}
    </Card>
  );
}

function LogTable({
  lines,
  onTrack,
}: {
  lines: LogLine[];
  onTrack?: (id: string) => void;
}) {
  return (
    <div className="mt-3 max-h-[28rem] overflow-auto rounded-lg border border-line bg-bg/50">
      <table className="w-full text-left font-mono text-xs">
        <tbody className="divide-y divide-line/40">
          {lines.map((l) => (
            <tr key={l.id} className="align-top">
              <td className="whitespace-nowrap px-2 py-1 text-muted">
                {time(l.ts)}
              </td>
              <td className="whitespace-nowrap px-2 py-1">{l.module}</td>
              <td
                className={`px-2 py-1 uppercase ${LEVEL_STYLE[l.level] ?? ""}`}
              >
                {l.level}
              </td>
              <td className="px-2 py-1 text-muted">{l.operation}</td>
              <td className="px-2 py-1">
                <span className={LEVEL_STYLE[l.level] ?? ""}>{l.message}</span>{" "}
                <span className="text-muted">
                  {l.fields && typeof l.fields === "object"
                    ? Object.entries(l.fields as Record<string, unknown>)
                        .filter(
                          ([k]) =>
                            !["module", "operation", "method", "path"].includes(
                              k,
                            ),
                        )
                        .map(
                          ([k, v]) =>
                            `${k}=${typeof v === "string" ? v : JSON.stringify(v)}`,
                        )
                        .join(" ")
                    : ""}
                </span>
              </td>
              <td className="whitespace-nowrap px-2 py-1">
                {l.tracking_id &&
                  (onTrack ? (
                    <button
                      className="text-link hover:underline"
                      onClick={() => onTrack(l.tracking_id)}
                    >
                      {l.tracking_id.slice(-18)}
                    </button>
                  ) : (
                    <span className="text-muted">
                      {l.tracking_id.slice(-18)}
                    </span>
                  ))}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** Los casos de un módulo en su última validación. */
function ModuleCases({
  validationId,
  module,
  onTrack,
}: {
  validationId: string;
  module: string;
  onTrack: (id: string) => void;
}) {
  const [v, setV] = useState<Validation | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    api
      .getValidation(validationId)
      .then(setV)
      .catch((e: Error) => setError(e.message));
  }, [validationId]);
  if (error) return <ErrorText error={error} />;
  if (!v) return <p className="mt-2 text-sm text-muted">Cargando casos…</p>;
  const m = v.modules.find((x) => x.module === module);
  const groups = casesByPhase(v.cases, module);
  return (
    <div className="mt-3 space-y-4">
      {m && !m.built && m.build_output && (
        <pre className="max-h-64 overflow-auto rounded-lg border border-danger/40 bg-danger/10 p-3 text-xs text-danger">
          {m.build_output}
        </pre>
      )}
      {m && m.built && !m.started && m.start_output && (
        <pre className="max-h-64 overflow-auto rounded-lg border border-danger/40 bg-danger/10 p-3 text-xs text-danger">
          {m.start_output}
        </pre>
      )}
      {groups.length === 0 && m?.built && (
        <p className="text-sm text-muted">Sin casos.</p>
      )}
      {groups.map((g) => (
        <div key={g.phase.id}>
          <h4 className="text-sm font-semibold">
            {g.phase.label}{" "}
            <span className="font-normal text-muted">· {g.phase.help}</span>
          </h4>
          <table className="mt-1 w-full text-left text-xs">
            <thead className="text-muted">
              <tr>
                <th className="py-1">Caso</th>
                <th>Petición</th>
                <th>Se espera</th>
                <th>Responde</th>
                <th className="text-right">ms</th>
                <th />
              </tr>
            </thead>
            <tbody className="divide-y divide-line/50">
              {g.cases.map((c) => (
                <Fragment key={`${c.phase}-${c.id}`}>
                  <tr className="align-top">
                    <td className="py-1 pr-2">
                      <span
                        className={`mr-1.5 inline-block h-2 w-2 rounded-full ${c.passed ? "bg-ok" : c.skipped ? "bg-muted" : "bg-danger"}`}
                      />
                      <span className="font-medium">
                        {KIND_LABEL[c.kind] ?? c.kind}
                      </span>{" "}
                      <span className="text-muted">{c.operation}</span>
                      {c.description && (
                        <div className="text-muted">{c.description}</div>
                      )}
                    </td>
                    <td className="max-w-xs break-all pr-2 font-mono">
                      {c.request}
                    </td>
                    <td className="pr-2">{c.expected}</td>
                    <td
                      className={`max-w-xs break-all pr-2 ${c.passed ? "" : c.skipped ? "text-muted" : "text-danger"}`}
                    >
                      {c.actual}
                    </td>
                    <td className="pr-2 text-right text-muted">{c.ms}</td>
                    <td>
                      {c.tracking_id && !c.skipped && (
                        <button
                          className="text-link hover:underline"
                          onClick={() => onTrack(c.tracking_id)}
                        >
                          recorrido
                        </button>
                      )}
                    </td>
                  </tr>
                  {c.steps.length > 0 && (
                    <tr>
                      <td colSpan={6} className="pb-2 pl-4">
                        <ol className="space-y-1 border-l border-line pl-3">
                          {c.steps.map((s, i) => (
                            <li
                              key={i}
                              className="grid grid-cols-[auto_1fr_auto] gap-x-2"
                            >
                              <span
                                className={`mt-1 inline-block h-2 w-2 rounded-full ${s.passed ? "bg-ok" : s.skipped ? "bg-muted" : "bg-danger"}`}
                              />
                              <div className="min-w-0">
                                <span className="font-mono font-medium">
                                  {s.label}
                                </span>
                                <div className="break-all font-mono text-muted">
                                  {s.request}
                                </div>
                                <div
                                  className={
                                    s.passed
                                      ? ""
                                      : s.skipped
                                        ? "text-muted"
                                        : "text-danger"
                                  }
                                >
                                  {s.expected && (
                                    <span className="text-muted">
                                      se espera {s.expected} ·{" "}
                                    </span>
                                  )}
                                  {s.actual}
                                </div>
                              </div>
                              <span className="text-right text-muted">
                                {s.ms}
                              </span>
                            </li>
                          ))}
                        </ol>
                      </td>
                    </tr>
                  )}
                </Fragment>
              ))}
            </tbody>
          </table>
        </div>
      ))}
    </div>
  );
}

function ModuleRow({
  m,
  validation,
  busy,
  onVerify,
  onTrack,
}: {
  m: Module;
  validation: Validation | undefined;
  busy: boolean;
  onVerify: () => void;
  onTrack: (id: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [collection, setCollection] = useState<LogCollection | null>(null);
  const state = moduleState(validation, m.name);
  const finished = validation && !ACTIVE_VALIDATION.has(validation.status);
  useEffect(() => {
    api
      .getLogCollection(m.id)
      .then(setCollection)
      .catch(() => setCollection(null));
  }, [m.id]);
  const toggleCollection = async () => {
    if (!collection) return;
    setCollection(await api.setLogCollection(m.id, !collection.enabled));
  };
  return (
    <li className="py-3">
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-mono font-medium">{m.name}/</span>
        <span className="rounded bg-elevated px-1.5 py-0.5 text-xs">
          {MODULE_KIND_LABEL[m.kind] ?? m.kind} ·{" "}
          {m.kind === "api" ? "REST" : "gRPC"}
        </span>
        <Badge label={state.label} style={state.style} />
        {state.detail && (
          <span className="text-xs text-muted">{state.detail}</span>
        )}
        <div className="ml-auto flex items-center gap-3">
          {collection && (
            <label
              className="flex items-center gap-1.5 text-xs text-muted"
              title={collection.last_error || undefined}
            >
              <input
                type="checkbox"
                checked={collection.enabled}
                onChange={toggleCollection}
              />
              Logs del despliegue
              {collection.enabled && collection.last_error && (
                <span className="text-warn">(no se pudieron traer)</span>
              )}
            </label>
          )}
          {finished && (
            <button
              className="text-xs text-link hover:underline"
              onClick={() => setOpen((o) => !o)}
            >
              {open ? "Ocultar casos" : "Ver casos"}
            </button>
          )}
          <Button variant="secondary" onClick={onVerify} disabled={busy}>
            Verificar
          </Button>
        </div>
      </div>
      {open && validation && (
        <ModuleCases
          validationId={validation.id}
          module={m.name}
          onTrack={onTrack}
        />
      )}
    </li>
  );
}

/** Los logs del proyecto, con filtros y en vivo. */
function LogsCard({
  projectId,
  modules,
  onTrack,
}: {
  projectId: string;
  modules: Module[];
  onTrack: (id: string) => void;
}) {
  const [filters, setFilters] = useState({
    module_id: "",
    min_level: "",
    text: "",
    tracking_id: "",
    source: "",
  });
  const [lines, setLines] = useState<LogLine[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [live, setLive] = useState(false);
  const load = useCallback(async () => {
    setError(null);
    try {
      const page = await api.listLogs(projectId, filters);
      setLines(page.lines);
    } catch (e) {
      setError((e as Error).message);
    }
  }, [projectId, filters]);
  useEffect(() => {
    load();
  }, [load]);
  useEffect(() => {
    if (!live) return;
    const source = new EventSource(
      api.logEventsUrl(projectId, {
        module_id: filters.module_id,
        tracking_id: filters.tracking_id,
      }),
    );
    source.addEventListener("log", (e) => {
      const l = JSON.parse((e as MessageEvent).data) as LogLine;
      setLines((cur) =>
        cur.some((x) => x.id === l.id) ? cur : [l, ...cur].slice(0, 1000),
      );
    });
    return () => source.close();
  }, [live, projectId, filters.module_id, filters.tracking_id]);
  const set = (k: keyof typeof filters) => (e: { target: { value: string } }) =>
    setFilters((f) => ({ ...f, [k]: e.target.value }));
  return (
    <Card
      title="Logs"
      actions={
        <label className="flex items-center gap-1.5 text-xs text-muted">
          <input
            type="checkbox"
            checked={live}
            onChange={() => setLive((l) => !l)}
          />
          En vivo
        </label>
      }
    >
      <div className="grid grid-cols-2 gap-2 md:grid-cols-5">
        <select
          className={inputClass}
          value={filters.module_id}
          onChange={set("module_id")}
        >
          <option value="">Todos los módulos</option>
          {modules.map((m) => (
            <option key={m.id} value={m.id}>
              {m.name}
            </option>
          ))}
        </select>
        <select
          className={inputClass}
          value={filters.source}
          onChange={set("source")}
        >
          <option value="">Validación y despliegue</option>
          <option value="validation">Validación</option>
          <option value="deploy">Despliegue</option>
        </select>
        <select
          className={inputClass}
          value={filters.min_level}
          onChange={set("min_level")}
        >
          <option value="">Todos los niveles</option>
          <option value="error">Errores</option>
          <option value="warn">Avisos y errores</option>
          <option value="info">Info y más</option>
        </select>
        <input
          className={inputClass}
          placeholder="Texto"
          value={filters.text}
          onChange={set("text")}
        />
        <input
          className={`${inputClass} font-mono`}
          placeholder="trackingId"
          value={filters.tracking_id}
          onChange={set("tracking_id")}
        />
      </div>
      <ErrorText error={error} />
      {lines.length === 0 ? (
        <p className="mt-3 text-sm text-muted">Sin logs con estos filtros.</p>
      ) : (
        <LogTable lines={lines} onTrack={onTrack} />
      )}
    </Card>
  );
}

export function Verifier() {
  const { project, modules } = useOutletContext<ProjectContext>();
  const targets = useMemo(() => verifiable(modules), [modules]);
  const [validations, setValidations] = useState<Validation[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [tracking, setTracking] = useState<string | null>(null);
  const { steps } = useSteps(project.id);

  const load = useCallback(async () => {
    const { validations } = await api.listValidations(project.id);
    setValidations(validations);
  }, [project.id]);

  useEffect(() => {
    load().catch((e: Error) => setError(e.message));
  }, [load]);

  const active = validations.find((v) => ACTIVE_VALIDATION.has(v.status));
  // Mientras corre, se vuelve a leer cada 3 s.
  useEffect(() => {
    if (!active) return;
    const t = setInterval(() => load().catch(() => {}), 3000);
    return () => clearInterval(t);
  }, [active, load]);

  const progress = useMemo(
    () =>
      active
        ? steps
            .filter((s) => s.job_id === active.id)
            .sort((a, b) => a.id - b.id)
        : [],
    [steps, active],
  );

  const verify = async (moduleIds: string[]) => {
    setError(null);
    try {
      const v = await api.startValidation(project.id, moduleIds);
      setValidations((cur) => [v, ...cur.filter((x) => x.id !== v.id)]);
    } catch (e) {
      setError((e as Error).message);
    }
  };

  const stop = async () => {
    if (!active) return;
    try {
      await api.cancelValidation(active.id);
      await load();
    } catch (e) {
      setError((e as Error).message);
    }
  };

  const last = validations[0];
  const status = last ? VALIDATION_STATUS[last.status] : null;

  return (
    <>
      <PageHeader
        title="Verifier"
        description="Arranca las API (REST) y los servicios internos (gRPC) en el sandbox y les hace peticiones de verdad, con casos que salen de sus reglas: cada uno por separado y conectados entre sí."
      />
      <div className="space-y-6">
        <Card
          title="Módulos"
          actions={
            <div className="flex items-center gap-3">
              {status && <Badge label={status.label} style={status.style} />}
              {active ? (
                <Button variant="secondary" onClick={stop}>
                  Parar
                </Button>
              ) : null}
              <Button
                onClick={() => verify([])}
                disabled={!!active || targets.length === 0}
              >
                {active ? "Verificando…" : "Verificar todo"}
              </Button>
            </div>
          }
        >
          <p className="text-sm text-muted">
            Por cada operación: una petición mínima válida, una entrada no
            válida, una clave que no existe y los casos de sus reglas. Los
            módulos corren en una red interna sin salida a internet. Las API se
            prueban también con sus servicios internos y con ellos caídos.
          </p>
          {last && !active && (
            <p className="mt-2 text-xs text-muted">
              Última: {formatDate(last.finished_at ?? last.created_at)}
              {last.commit && (
                <>
                  {" "}
                  · commit{" "}
                  <span className="font-mono">{shortCommit(last.commit)}</span>
                </>
              )}{" "}
              · {last.passed} pasan, {last.failed} fallan
              {last.skipped > 0 && `, ${last.skipped} sin ejecutar`}
            </p>
          )}
          {last?.status === "error" && (
            <p className="mt-3 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-sm text-warn">
              {last.error}
            </p>
          )}
          <ErrorText error={error} />
          {active && (
            <ol className="mt-4 space-y-1 text-sm">
              {progress.length === 0 && (
                <li className="text-muted">
                  {STAGE_LABEL[active.stage] ?? "En cola…"}
                </li>
              )}
              {progress.map((s, i) => {
                const current = i === progress.length - 1;
                return (
                  <li key={s.id} className={current ? "text-fg" : "text-muted"}>
                    <span
                      className={`mr-2 inline-block h-2 w-2 rounded-full ${current ? "animate-pulse bg-violet" : "bg-ok"}`}
                    />
                    {s.message}
                  </li>
                );
              })}
            </ol>
          )}
          {targets.length === 0 ? (
            <p className="mt-4 text-sm">
              El proyecto no tiene módulos API ni servicios internos.
            </p>
          ) : (
            <ul className="mt-4 divide-y divide-line/60">
              {targets.map((m) => (
                <ModuleRow
                  key={m.id}
                  m={m}
                  validation={latestFor(validations, m.id)}
                  busy={!!active}
                  onVerify={() => verify([m.id])}
                  onTrack={setTracking}
                />
              ))}
            </ul>
          )}
        </Card>
        {tracking && (
          <FlowPanel
            projectId={project.id}
            trackingId={tracking}
            onClose={() => setTracking(null)}
          />
        )}
        <LogsCard
          projectId={project.id}
          modules={targets}
          onTrack={setTracking}
        />
      </div>
    </>
  );
}
