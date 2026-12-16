// Generación de código: tareas del plan (propuestas, en marcha y terminadas),
// con la etapa en la que va cada una y dónde se fue el tiempo.
import { useEffect, useState } from "react";
import { Link } from "react-router";

import { api, type CodePlan, type CodeTask, type Step, type Ticket } from "../api/client";
import { planningProgress, planTimings, taskSeconds, taskStage, taskStages } from "../lib/codeProgress";
import { formatDate, formatTokenUse, shortCommit } from "../lib/format";
import { tasksProgress } from "../lib/progress";
import { formatSpan } from "../lib/timings";
import {
  approvable,
  canCancel,
  canStop,
  canRetry,
  canSetCycles,
  canSetProfile,
  canStart,
  canSplit,
  startBlockedBy,
  COMPLEXITY_LABEL,
  NOT_COUNTED,
  orderTasks,
  PLAN_STATUS,
  TASK_STATUS,
  toggleSelection,
  waitingOn,
} from "../lib/plan";
import { FactoryHealth } from "./FactoryHealth";
import { ModelSharePanel } from "./ModelSharePanel";
import { ProgressBar, useNow } from "./ProgressBar";
import { StudentReviewPanel } from "./StudentReviewPanel";
import { TimingsTable } from "./Timings";
import { Button, ErrorText, inputClass } from "./ui";

function Badge({ map, value }: { map: Record<string, { label: string; style: string }>; value: string }) {
  const s = map[value] ?? { label: value, style: "bg-elevated text-muted" };
  return <span className={`rounded px-1.5 py-0.5 text-xs font-medium ${s.style}`}>{s.label}</span>;
}

/** Enlace al ticket de Jira de la tarea, o el error de crearlo. */
function TicketLink({ ticket }: { ticket?: Ticket }) {
  if (!ticket) return null;
  if (ticket.state === "created") {
    return (
      <a
        href={ticket.url}
        target="_blank"
        rel="noreferrer"
        title={ticket.error ? `Último error con Jira: ${ticket.error}` : "Ticket en Jira"}
        className={`rounded px-1.5 py-0.5 font-mono text-xs hover:underline ${ticket.error ? "bg-warn/15 text-warn" : "bg-primary/15 text-link"}`}
      >
        {ticket.issue_key}
      </a>
    );
  }
  if (ticket.state === "deleted") {
    return (
      <span
        title="Se borró en Jira"
        className="rounded bg-elevated px-1.5 py-0.5 font-mono text-xs text-muted line-through"
      >
        {ticket.issue_key}
      </span>
    );
  }
  return (
    <span title={ticket.error} className="rounded bg-danger/15 px-1.5 py-0.5 text-xs text-danger">
      Sin ticket de Jira
    </span>
  );
}

/** Ciclos programador → verificador de una tarea (al aprobar o al reintentar). */
function CyclesSelect({
  value,
  defaultCycles,
  onChange,
  label,
}: {
  value: number;
  defaultCycles: number;
  onChange: (n: number) => void;
  label: string;
}) {
  // Hasta 10 en la lista; si ya tenía más (el servicio admite 20), también.
  const max = Math.max(10, value);
  return (
    <label
      className="flex items-center gap-1.5 text-xs text-muted"
      title="Ciclos programador → verificador que puede gastar antes de bloquearse"
    >
      Ciclos
      <select
        className="rounded border border-line bg-surface px-1.5 py-1 text-sm text-fg"
        value={value}
        onChange={(e) => onChange(Number(e.target.value))}
        aria-label={label}
      >
        {Array.from({ length: max }, (_, i) => i + 1).map((n) => (
          <option key={n} value={n}>
            {n}
            {n === defaultCycles ? " (proyecto)" : ""}
          </option>
        ))}
      </select>
    </label>
  );
}

/** Modelo (perfil) con el que se programa una tarea. */
function ProfileSelect({
  value,
  profiles,
  onChange,
  label,
}: {
  value: string;
  profiles: { name: string; model: string }[];
  onChange: (profile: string) => void;
  label: string;
}) {
  // Si el perfil elegido ya no está en los ajustes, se sigue mostrando.
  const all = value && !profiles.some((p) => p.name === value) ? [...profiles, { name: value, model: "" }] : profiles;
  return (
    <label
      className="flex items-center gap-1.5 text-xs text-muted"
      title="Modelo con el que se programa la tarea; si la tarea va en marcha, cuenta desde el ciclo siguiente"
    >
      Modelo
      <select
        className="rounded border border-line bg-surface px-1.5 py-1 text-sm text-fg"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        aria-label={label}
      >
        <option value="">Según ajustes</option>
        {all.map((p) => (
          <option key={p.name} value={p.name}>
            {p.name}
            {p.model ? ` · ${p.model}` : ""}
          </option>
        ))}
      </select>
    </label>
  );
}

function TaskRow({
  task,
  tasks,
  projectId,
  selectable,
  selected,
  onToggle,
  onChanged,
  ticket,
  steps,
  now,
  defaultCycles,
  cycles,
  onCycles,
  profiles,
}: {
  /** Ciclos si no se eligen (el límite del proyecto). */
  defaultCycles: number;
  /** Ciclos elegidos para esta tarea (al aprobar); undefined = los del proyecto. */
  cycles?: number;
  onCycles?: (n: number) => void;
  /** Perfiles del proyecto entre los que elegir el modelo. */
  profiles: { name: string; model: string }[];
  ticket?: Ticket;
  steps: Step[];
  now: number;
  task: CodeTask;
  tasks: CodeTask[];
  projectId: string;
  selectable: boolean;
  selected: boolean;
  onToggle: () => void;
  onChanged: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Formulario de quebrar: abierto y la indicación opcional.
  const [splitting, setSplitting] = useState(false);
  const [hint, setHint] = useState("");
  const inProgress = task.status === "running" || task.status === "verifying";
  const waiting = waitingOn(task, tasks);
  const stage = taskStage(task, steps);
  const spent = taskSeconds(task, now);
  const stages = taskStages(task);
  const act = async (f: () => Promise<unknown>) => {
    setError(null);
    try {
      await f();
      onChanged();
    } catch (e) {
      setError((e as Error).message);
    }
  };
  return (
    <li className={`py-3 ${task.split_from != null ? "pl-6" : ""} ${task.status === "split" ? "opacity-60" : ""}`}>
      <div className="flex flex-col gap-2">
        {/* 2 · título */}
        <div className="flex items-start gap-3">
          {selectable && (
            <input
              type="checkbox"
              className="mt-1 accent-primary"
              checked={selected}
              onChange={onToggle}
              aria-label={`Aprobar la tarea ${task.seq}`}
            />
          )}
          <span className="mt-0.5 w-6 shrink-0 text-right font-mono text-xs text-muted">{task.seq}</span>
          <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2">
            <button onClick={() => setOpen(!open)} className="text-left font-medium hover:underline">
              {task.title}
            </button>
            <Badge map={TASK_STATUS} value={task.status} />
            {task.split_requested && (
              <span className="inline-flex items-center gap-1.5 rounded bg-violet/20 px-2 py-0.5 text-xs text-[#c4a1ff]">
                <span className="inline-block h-1.5 w-1.5 animate-pulse rounded-full bg-violet" />
                {inProgress ? "Parando para quebrarla…" : "Quebrando…"}
              </span>
            )}
          </div>
        </div>
        {/* 3 · información de la tarea */}
        <div className={`min-w-0 space-y-0.5 ${selectable ? "pl-16" : "pl-9"}`}>
          <div className="flex flex-wrap items-center gap-2">
            <TicketLink ticket={ticket} />
            <span className="text-xs text-muted">
              Complejidad {COMPLEXITY_LABEL[task.complexity] ?? task.complexity}
            </span>
            {task.depends_on.length > 0 && (
              <span className="text-xs text-muted">· depende de {task.depends_on.join(", ")}</span>
            )}
            {task.split_from != null && (
              <span className="text-xs text-muted">· sale de la tarea {task.split_from}</span>
            )}
          </div>
          <p className="mt-0.5 text-xs text-muted">
            {task.model && `${task.model} · `}
            {task.status === "proposed" && task.started_at && "intento anterior: "}
            {task.cycles > 0 && `ciclo ${task.cycles} de ${task.max_cycles || defaultCycles} · `}
            {formatTokenUse(task) && `${formatTokenUse(task)} · `}
            {task.commit && (
              <>
                commit <span className="font-mono">{shortCommit(task.commit)}</span> ·{" "}
              </>
            )}
            {task.finished_at
              ? formatDate(task.finished_at)
              : task.started_at
                ? `desde ${formatDate(task.started_at)}`
                : ""}
            {spent !== null && ` · ${task.finished_at ? "tardó" : "lleva"} ${formatSpan(spent)}`}
          </p>
          {stage && (
            <p className="mt-1 flex items-center gap-2 text-sm text-violet">
              <span className="inline-block h-2 w-2 animate-pulse rounded-full bg-violet" />
              {stage.label}
              {stage.since && (
                <span className="text-xs text-muted">
                  · {formatSpan(Math.max(0, (now - Date.parse(stage.since)) / 1000))}
                </span>
              )}
            </p>
          )}
          {stages.length > 0 && (
            <p className="mt-0.5 text-xs text-muted">
              {task.cycles > 0 && "todos los intentos: "}
              {stages.map(([name, s]) => `${name} ${formatSpan(s)}`).join(" · ")}
            </p>
          )}
          {waiting.length > 0 && <p className="mt-1 text-xs text-muted">Espera a la tarea {waiting.join(", ")}.</p>}
          {task.status_reason && (
            <p
              className={`mt-1 text-sm ${task.status === "blocked" ? "text-warn" : task.status === "failed" ? "text-danger" : "text-muted"}`}
            >
              {task.status_reason}
            </p>
          )}
          <StudentReviewPanel task={task} onChanged={onChanged} />
          {open && (
            <div className="mt-2 space-y-2 rounded-lg border border-line bg-bg/40 p-3 text-sm">
              {task.description && <p className="whitespace-pre-wrap text-fg/90">{task.description}</p>}
              {task.acceptance_criteria.length > 0 && (
                <div>
                  <p className="text-xs font-semibold text-muted">Criterios de aceptación</p>
                  <ul className="ml-5 list-disc">
                    {task.acceptance_criteria.map((c, i) => (
                      <li key={i}>{c}</li>
                    ))}
                  </ul>
                </div>
              )}
              {(task.changed_paths.length > 0 ? task.changed_paths : task.files).length > 0 && (
                <div>
                  <p className="text-xs font-semibold text-muted">
                    {task.changed_paths.length > 0 ? "Ficheros cambiados" : "Ficheros previstos"}
                  </p>
                  <ul className="font-mono text-xs">
                    {(task.changed_paths.length > 0 ? task.changed_paths : task.files).map((f) => (
                      <li key={f}>{f}</li>
                    ))}
                  </ul>
                </div>
              )}
              <Link to={`/p/${projectId}/tracking`} className="text-xs text-link hover:underline">
                Ver los pasos en Tracking →
              </Link>
            </div>
          )}
          {splitting && (
            <div className="mt-2 space-y-2 rounded-lg border border-line bg-bg/40 p-3">
              <label className="block text-sm">
                <span className="mb-1 block text-xs text-muted">
                  ¿Cómo quebrarla? (opcional; si lo dejas vacío, decide la IA)
                </span>
                <textarea
                  className={`${inputClass} h-20 text-sm`}
                  value={hint}
                  onChange={(e) => setHint(e.target.value)}
                  placeholder="Por ejemplo: separa la configuración del hash de contraseñas"
                  aria-label={`Cómo quebrar la tarea ${task.seq}`}
                />
              </label>
              {inProgress && (
                <p className="text-xs text-warn">Se para la tarea y se descarta lo que lleva hecho en este intento.</p>
              )}
              <div className="flex gap-2">
                <Button
                  onClick={() =>
                    act(async () => {
                      await api.splitTask(task.id, hint.trim());
                      setSplitting(false);
                      setHint("");
                    })
                  }
                >
                  Quebrar
                </Button>
                <Button variant="secondary" onClick={() => setSplitting(false)}>
                  Cerrar
                </Button>
              </div>
            </div>
          )}
          <ErrorText error={error} />
        </div>
        {/* ajustes (abajo) */}
        <div className="flex flex-wrap items-center justify-end gap-2">
          {canSetProfile(task) && profiles.length > 0 && (
            <ProfileSelect
              value={task.profile_override}
              profiles={profiles}
              onChange={(p) => act(() => api.setTaskProfile(task.id, p))}
              label={`Modelo de la tarea ${task.seq}`}
            />
          )}
          {selectable && onCycles && (
            <CyclesSelect
              value={cycles ?? defaultCycles}
              defaultCycles={defaultCycles}
              onChange={onCycles}
              label={`Ciclos de la tarea ${task.seq}`}
            />
          )}
          {!selectable && canSetCycles(task) && (
            <CyclesSelect
              value={task.max_cycles || defaultCycles}
              defaultCycles={defaultCycles}
              onChange={(n) => act(() => api.setTaskCycles(task.id, n))}
              label={`Ciclos de la tarea ${task.seq}`}
            />
          )}
          {canStart(task) && !task.split_requested && (
            <Button
              onClick={() => act(() => api.startTask(task.id))}
              disabled={startBlockedBy(task, tasks).length > 0}
              title={
                startBlockedBy(task, tasks).length > 0
                  ? `Antes tiene que estar integrada o en marcha la tarea ${startBlockedBy(task, tasks).join(", ")}`
                  : "Pone la tarea en cola para generar su código"
              }
            >
              Start
            </Button>
          )}
          {canRetry(task) && !task.split_requested && (
            <Button variant="secondary" onClick={() => act(() => api.retryTask(task.id))}>
              Reintentar
            </Button>
          )}
          {canSplit(task) && !splitting && (
            <Button
              variant="secondary"
              onClick={() => setSplitting(true)}
              title="Divide la tarea en subtareas más pequeñas que la sustituyen"
            >
              Quebrar
            </Button>
          )}
          {canCancel(task) && !task.split_requested && (
            <Button variant="secondary" onClick={() => act(() => api.cancelTask(task.id))}>
              Cancelar
            </Button>
          )}
        </div>
      </div>
    </li>
  );
}

export function CodePlanPanel({
  plan,
  projectId,
  onChanged,
  steps = [],
  previousPlanning = [],
}: {
  plan: CodePlan;
  projectId: string;
  onChanged: () => void;
  /** Pasos en vivo del proyecto: la etapa de cada tarea y de la planificación. */
  steps?: Step[];
  /** Lo que tardó en planificarse cada plan anterior (segundos), para estimar. */
  previousPlanning?: number[];
}) {
  const tasks = plan.tasks;
  const proposed = plan.status === "proposed";
  const [selected, setSelected] = useState<Set<number>>(() => new Set(approvable(tasks).map((t) => t.seq)));
  // Ciclos elegidos por tarea (seq → ciclos); las demás, los del proyecto.
  const defaultCycles = plan.default_cycles || 3;
  const [cycles, setCycles] = useState<Map<number, number>>(
    () => new Map(tasks.filter((t) => t.max_cycles > 0).map((t) => [t.seq, t.max_cycles])),
  );
  // Las que se pueden aprobar, y si están todas elegidas.
  const pending = approvable(tasks);
  const allSelected = pending.length > 0 && pending.every((t) => selected.has(t.seq));
  // Tras parar el plan, las que estaban en marcha tardan en soltarse.
  const stopping = proposed ? tasks.filter((t) => t.status === "running" || t.status === "verifying").length : 0;
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const paused = plan.status === "paused";
  const generating = plan.status === "running" || paused;
  const now = useNow(generating || plan.status === "planning");
  const running = tasks.filter((t) => t.status === "running" || t.status === "verifying").length;
  const taskBar = generating ? tasksProgress(tasks, now) : null;
  const barLabel = (label: string) =>
    [label, running > 0 && `${running} en curso`, paused && "pausado"].filter(Boolean).join(" · ");
  const progress =
    planningProgress(plan, steps, previousPlanning, now) ?? (taskBar && { ...taskBar, label: barLabel(taskBar.label) });
  const timings = tasks.some((t) => t.finished_at) || plan.planning_seconds > 0 ? planTimings(plan) : null;
  const counts = tasks.reduce<Record<string, number>>(
    (acc, t) => ({ ...acc, [t.status]: (acc[t.status] ?? 0) + 1 }),
    {},
  );

  // Perfiles del proyecto (sin el local, que es el Student) para elegir modelo.
  const [profiles, setProfiles] = useState<{ name: string; model: string }[]>([]);
  useEffect(() => {
    api
      .getLlmSettings(projectId)
      .then((s) => {
        const eff = s.effective as {
          profiles?: Record<string, { model?: string }>;
        };
        setProfiles(
          Object.entries(eff.profiles ?? {})
            .filter(([name]) => name !== "local")
            .map(([name, p]) => ({ name, model: p.model ?? "" })),
        );
      })
      .catch(() => setProfiles([]));
  }, [projectId]);

  // Tickets de Jira (si el proyecto lo usa). Se recargan cuando cambia el plan.
  const [tickets, setTickets] = useState<Map<string, Ticket>>(new Map());
  const [jiraError, setJiraError] = useState("");
  const stamp = tasks.map((t) => t.status).join();
  useEffect(() => {
    if (proposed) return;
    api
      .listTickets(projectId, plan.id)
      .then((r) => {
        setTickets(new Map(r.tickets.map((t) => [t.task_id, t])));
        setJiraError(r.configured ? r.last_error : "");
      })
      .catch(() => setTickets(new Map()));
  }, [projectId, plan.id, proposed, stamp]);

  const stop = async () => {
    const running = tasks.filter((t) => t.status === "running" || t.status === "verifying").length;
    if (
      !confirm(
        "¿Parar la generación y volver a elegir las tareas? Las que no están integradas vuelven a estar pendientes" +
          (running ? ` (las ${running} en marcha, cuando se paren)` : "") +
          ". El código ya integrado no se toca.",
      )
    )
      return;
    setBusy(true);
    setError(null);
    try {
      await api.stopCodePlan(plan.id);
      onChanged();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  // Pausar o reanudar: la cola se queda como está, no se vuelve a elegir.
  const togglePause = async () => {
    setBusy(true);
    setError(null);
    try {
      await (paused ? api.resumeCodePlan(plan.id) : api.pauseCodePlan(plan.id));
      onChanged();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const approve = async () => {
    setBusy(true);
    setError(null);
    try {
      // Solo los ciclos que cambian respecto al proyecto, de las aprobadas.
      const chosen = Object.fromEntries([...cycles].filter(([seq, n]) => selected.has(seq) && n !== defaultCycles));
      await api.approveCodePlan(plan.id, [...selected], chosen);
      onChanged();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div>
      <FactoryHealth active={generating} />
      {plan.request && (
        <div className="mb-3 rounded-lg border border-line bg-elevated px-3 py-2 text-sm">
          <span className="mb-1 block text-xs text-muted">Cambio pedido</span>
          <p className="whitespace-pre-wrap">{plan.request}</p>
        </div>
      )}
      <div className="mb-3 flex flex-wrap items-center gap-3 text-sm">
        <Badge map={PLAN_STATUS} value={plan.status} />
        <span className="text-muted">
          {formatDate(plan.created_at)} · commit <span className="font-mono">{shortCommit(plan.base_commit)}</span>
          {formatTokenUse(plan) && ` · ${formatTokenUse(plan)}`}
        </span>
        {tasks.length > 0 && !proposed && (
          <span className="text-muted">
            {counts.integrated ?? 0}/{tasks.filter((t) => !NOT_COUNTED.has(t.status)).length} integradas
            {counts.blocked ? ` · ${counts.blocked} bloqueadas` : ""}
          </span>
        )}
        {generating && (
          <Button
            variant={paused ? "primary" : "secondary"}
            className="ml-auto"
            onClick={() => void togglePause()}
            disabled={busy}
            title={
              paused
                ? "Sigue generando las tareas en cola donde se quedó"
                : "No lanza más tareas hasta que reanudes; las que están en marcha terminan. La cola no cambia"
            }
          >
            {paused ? "Reanudar" : "Pausar"}
          </Button>
        )}
        {canStop(plan) && (
          <Button
            variant="secondary"
            className={generating ? "" : "ml-auto"}
            onClick={() => void stop()}
            disabled={busy}
            title="Para la generación y vuelve a las tareas propuestas, para elegir de nuevo cuáles aprobar"
          >
            {generating ? "Parar y volver a elegir" : "Volver a elegir tareas"}
          </Button>
        )}
      </div>
      {progress && (
        <div className="mb-3">
          <ProgressBar progress={progress} />
        </div>
      )}
      {paused && (
        <p className="mb-3 text-sm text-muted">
          {running > 0
            ? `Pausado: no se lanzan tareas nuevas; ${running === 1 ? "la que está en marcha termina" : `las ${running} en marcha terminan`}.`
            : "Pausado: no se lanzan tareas nuevas hasta que lo reanudes."}
        </p>
      )}
      {plan.status === "planning" && !progress && (
        <p className="text-sm text-muted">El planificador está dividiendo el plan en tareas…</p>
      )}
      {plan.status === "failed" && (
        <p className="rounded-lg border border-danger/40 bg-danger/10 px-3 py-2 text-sm text-danger">{plan.error}</p>
      )}
      {proposed && (
        <div className="mb-2 flex items-center gap-3">
          <Button onClick={approve} disabled={busy || selected.size === 0 || stopping > 0}>
            Aprobar {selected.size} {selected.size === 1 ? "tarea" : "tareas"}
          </Button>
          <p className="text-xs text-muted">
            {stopping > 0
              ? `Parando ${stopping} ${stopping === 1 ? "tarea" : "tareas"} en marcha: cuando se paren, podrás aprobar.`
              : (counts.integrated ?? 0) > 0
                ? `Las ${counts.integrated} integradas ya están hechas. Elige cuáles de las pendientes se programan.`
                : "Cada tarea aprobada se programa en su propia rama, se verifica (build, tests y revisión) y se integra en main."}
          </p>
        </div>
      )}
      <ErrorText error={error} />
      {jiraError && (
        <p className="mb-2 rounded border border-warn/30 bg-warn/10 px-2 py-1 text-xs text-warn">
          Jira: {jiraError}{" "}
          <Link to={`/p/${projectId}/settings`} className="text-link hover:underline">
            Revisa Settings
          </Link>
        </p>
      )}
      {proposed && pending.length > 0 && (
        <label className="flex items-center gap-3 border-b border-line/60 py-2 text-sm">
          <input
            type="checkbox"
            className="accent-primary"
            checked={allSelected}
            ref={(el) => {
              if (el) el.indeterminate = selected.size > 0 && !allSelected;
            }}
            onChange={() => setSelected(allSelected ? new Set() : new Set(pending.map((t) => t.seq)))}
            aria-label="Seleccionar o deseleccionar todas las tareas"
          />
          <span className="text-muted">
            {allSelected ? "Deseleccionar todas" : "Seleccionar todas"} ({selected.size} de {pending.length})
          </span>
        </label>
      )}
      {tasks.length > 0 && (
        <ol className="divide-y divide-line/60">
          {orderTasks(tasks).map((t) => (
            <TaskRow
              key={t.id}
              task={t}
              tasks={tasks}
              projectId={projectId}
              selectable={proposed && t.status === "proposed"}
              selected={selected.has(t.seq)}
              onToggle={() => setSelected((s) => toggleSelection(tasks, s, t.seq))}
              onChanged={onChanged}
              ticket={tickets.get(t.id)}
              steps={steps}
              now={now}
              defaultCycles={defaultCycles}
              cycles={cycles.get(t.seq)}
              onCycles={(n) => setCycles((m) => new Map(m).set(t.seq, n))}
              profiles={profiles}
            />
          ))}
        </ol>
      )}
      <ModelSharePanel tasks={tasks} projectId={projectId} />
      {timings && (
        <details className="mt-4" open={plan.status === "done"}>
          <summary className="cursor-pointer text-sm font-semibold">Dónde se va el tiempo</summary>
          <div className="mt-2">
            <TimingsTable timings={timings} />
            <p className="mt-2 text-xs text-muted">
              Cada etapa suma todas las tareas. Las tareas van en paralelo, así que el total puede pasar del tiempo
              real. «Programar» incluye el modelo y sus herramientas.
            </p>
          </div>
        </details>
      )}
    </div>
  );
}
