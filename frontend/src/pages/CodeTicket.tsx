// Pestaña Ticket de Code: pedir cambios con un prompt sobre el código que ya
// tiene un módulo, el tablero de tasks que llegan de Jira, y configurar Jira, GitHub y Telegram. Cada cambio es un plan de
// myfactory-code: el planificador propone las tareas, se aprueban y, si el
// proyecto usa Jira, myfactory-ticket crea un ticket por tarea.
import { useCallback, useEffect, useMemo, useState, type FormEvent } from "react";
import { Link, NavLink, Outlet, useOutletContext } from "react-router";

import { api, type Board, type BoardTask, type CodePlan, type Module, type TicketList, type Value } from "../api/client";
import { CodePlanPanel } from "../components/CodePlanPanel";
import { GitHubCard } from "../components/GitHubCard";
import { JIRA_VALUES, JiraCard } from "../components/JiraCard";
import { TaskLogDialog } from "../components/TaskLogDialog";
import { TelegramCard } from "../components/TelegramCard";
import type { ProjectContext } from "../components/Layout";
import { Button, Card, ErrorText, inputClass } from "../components/ui";
import { useSteps } from "../hooks/useSteps";

const TABS = [
  { to: "", label: "Cambios", end: true },
  { to: "tasks", label: "Tasks", end: false },
  { to: "settings", label: "Settings", end: false },
];

/** Contenedor de las subpestañas de Ticket. */
export function CodeTicket() {
  const ctx = useOutletContext<ProjectContext>();
  const base = `/p/${ctx.project.id}/code/ticket`;
  return (
    <>
      <nav className="mb-6 flex gap-1" aria-label="Pestañas de Ticket">
        {TABS.map((t) => (
          <NavLink
            key={t.label}
            to={t.to ? `${base}/${t.to}` : base}
            end={t.end}
            className={({ isActive }) =>
              `rounded-lg px-3 py-1.5 text-sm transition-colors ${isActive ? "bg-elevated font-medium text-fg" : "text-muted hover:text-fg"}`
            }
          >
            {t.label}
          </NavLink>
        ))}
      </nav>
      <Outlet context={ctx} />
    </>
  );
}

const KIND_LABEL: Record<string, string> = {
  service: "servicio interno · Rust",
  api: "api · Rust",
  frontend: "frontend",
};
const KIND_ORDER: Record<string, number> = { service: 0, api: 1, frontend: 2 };

/** Todos los módulos, primero los servicios internos, luego las API y los frontends. */
function sortModules(modules: Module[]): Module[] {
  const order = (m: Module) => KIND_ORDER[m.kind] ?? 3;
  return [...modules].sort((a, b) => order(a) - order(b) || a.name.localeCompare(b.name));
}

/** Solo se piden cambios a los módulos con las reglas aprobadas. */
const changeable = (m: Module) => !!m.rules_commit;

const STATUS_LABEL: Record<string, string> = {
  planning: "planificando",
  proposed: "esperando aprobación",
  running: "en marcha",
  done: "terminado",
  failed: "falló",
};

/** Subpestaña Cambios: el prompt y los cambios pedidos del proyecto. */
export function TicketChanges() {
  const { project, modules } = useOutletContext<ProjectContext>();
  const all = useMemo(() => sortModules(modules), [modules]);
  const candidates = useMemo(() => all.filter(changeable), [all]);
  const [moduleId, setModuleId] = useState("");
  const [prompt, setPrompt] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [plans, setPlans] = useState<CodePlan[]>([]);
  const [open, setOpen] = useState<CodePlan | null>(null);
  const [jira, setJira] = useState<TicketList | null>(null);
  const { steps } = useSteps(project.id);
  const lastCodeStep = useMemo(() => steps.find((st) => st.service === "myfactory-code")?.id ?? 0, [steps]);

  useEffect(() => {
    if (!moduleId && candidates[0]) setModuleId(candidates[0].id);
  }, [candidates, moduleId]);

  const openId = open?.id;
  const load = useCallback(async () => {
    const { plans } = await api.listProjectCodePlans(project.id);
    setPlans(plans.filter((p) => p.request));
    if (openId) setOpen(await api.getCodePlan(openId));
  }, [project.id, openId]);
  useEffect(() => {
    load().catch((e: Error) => setError(e.message));
  }, [load, lastCodeStep]);
  useEffect(() => {
    api
      .listTickets(project.id)
      .then(setJira)
      .catch(() => setJira(null));
  }, [project.id]);

  const planning = plans.some((p) => p.status === "planning" && p.module_id === moduleId);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!moduleId || !prompt.trim()) return;
    setBusy(true);
    setError(null);
    try {
      const plan = await api.createCodePlan(moduleId, prompt.trim());
      setPrompt("");
      setOpen(plan);
      await load();
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const select = async (id: string) => {
    setError(null);
    try {
      setOpen(open?.id === id ? null : await api.getCodePlan(id));
    } catch (err) {
      setError((err as Error).message);
    }
  };

  return (
    <div className="space-y-6">
      <Card title="Pedir un cambio">
        {all.length === 0 ? (
          <p className="text-sm text-muted">
            El proyecto no tiene módulos. Genera primero un módulo en{" "}
            <Link to={`/p/${project.id}/code/modules`} className="text-link hover:underline">
              Modules
            </Link>{" "}
            y luego pide aquí los cambios.
          </p>
        ) : (
          <form onSubmit={submit} className="space-y-3">
            <label className="block text-sm">
              <span className="mb-1 block text-muted">Módulo</span>
              <select className={inputClass} value={moduleId} onChange={(e) => setModuleId(e.target.value)}>
                {all.map((m) => (
                  <option key={m.id} value={m.id} disabled={!changeable(m)}>
                    {m.name} ({KIND_LABEL[m.kind] ?? m.kind}){changeable(m) ? "" : " — reglas sin aprobar"}
                  </option>
                ))}
              </select>
              {candidates.length < all.length && (
                <span className="mt-1 block text-xs text-muted">
                  Los módulos sin las reglas aprobadas no admiten cambios: apruébalas y genéralos en{" "}
                  <Link to={`/p/${project.id}/code/modules`} className="text-link hover:underline">
                    Modules
                  </Link>
                  .
                </span>
              )}
            </label>
            <label className="block text-sm">
              <span className="mb-1 block text-muted">Qué hay que cambiar</span>
              <textarea
                className={`${inputClass} min-h-40 font-mono`}
                value={prompt}
                maxLength={8000}
                onChange={(e) => setPrompt(e.target.value)}
                placeholder="Ej.: Añade el campo «notas» (texto opcional) a la operación CreateOrder y devuélvelo en GetOrder. Con su test."
              />
            </label>
            <div className="flex items-center gap-3">
              <Button type="submit" disabled={busy || planning || !moduleId || !prompt.trim()}>
                {busy ? "Enviando…" : "Planificar cambio"}
              </Button>
              <span className="text-xs text-muted">
                {planning
                  ? "Este módulo ya tiene un plan planificándose: espera a que termine."
                  : "El planificador propone las tareas sobre el código actual del módulo; las apruebas antes de que se programen."}
              </span>
            </div>
          </form>
        )}
        {jira && !jira.configured && (
          <p className="mt-4 rounded-lg border border-line bg-elevated px-3 py-2 text-xs text-muted">
            Sin Jira: los cambios se siguen aquí y en Tracking.{" "}
            <Link to={`/p/${project.id}/code/ticket/settings`} className="text-link hover:underline">
              Configurar Jira
            </Link>
          </p>
        )}
        <ErrorText error={error} />
      </Card>

      <Card title="Cambios pedidos">
        {plans.length === 0 ? (
          <p className="text-sm text-muted">Todavía no se ha pedido ningún cambio.</p>
        ) : (
          <ul className="divide-y divide-line/60">
            {plans.map((p) => (
              <li key={p.id} className="py-3">
                <button type="button" onClick={() => select(p.id)} className="w-full text-left">
                  <div className="flex flex-wrap items-baseline gap-2">
                    <span className="font-mono text-xs text-muted">{p.module_name}</span>
                    <span className="text-xs text-muted">· {STATUS_LABEL[p.status] ?? p.status}</span>
                    {p.created_at && (
                      <span className="text-xs text-muted">· {new Date(p.created_at).toLocaleString()}</span>
                    )}
                  </div>
                  <p className="mt-1 line-clamp-2 text-sm">{p.request}</p>
                </button>
                {open?.id === p.id && (
                  <div className="mt-4">
                    <CodePlanPanel
                      key={`${open.id}-${open.status}-${open.tasks.filter((t) => t.status === "proposed").length}`}
                      plan={open}
                      projectId={project.id}
                      onChanged={() => load().catch((e: Error) => setError(e.message))}
                      steps={steps}
                    />
                  </div>
                )}
              </li>
            ))}
          </ul>
        )}
      </Card>
    </div>
  );
}

/** Subpestaña Settings: los valores JIRA_* del proyecto, la prueba de conexión y «Resolve in». */
export function TicketSettings() {
  const { project } = useOutletContext<ProjectContext>();
  const [values, setValues] = useState<Value[]>([]);
  const [form, setForm] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState(false);
  const [saved, setSaved] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    const v = await api.listValues(project.id);
    setValues(v);
    // Los valores en claro se rellenan; los secretos no se pueden leer.
    setForm(
      Object.fromEntries(
        JIRA_VALUES.map((d) => {
          const cur = v.find((x) => x.name === d.name);
          return [d.name, cur && !cur.is_secret ? (cur.value ?? "") : ""];
        }),
      ),
    );
  }, [project.id]);
  useEffect(() => {
    load().catch((e: Error) => setError(e.message));
  }, [load]);

  const byName = new Map(values.map((v) => [v.name, v]));

  const save = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    setSaved(false);
    try {
      for (const d of JIRA_VALUES) {
        const value = (form[d.name] ?? "").trim();
        const cur = byName.get(d.name);
        // Un secreto vacío se queda como está; un valor en claro igual, también.
        if (!value || (cur && !cur.is_secret && cur.value === value)) continue;
        await api.setValue(project.id, d.name, {
          value,
          is_secret: d.secret,
          destination: "jira",
          environment: "",
        });
      }
      await load();
      setSaved(true);
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="space-y-6">
      <Card title="Conexión con Jira">
        <form onSubmit={save} className="space-y-3">
          {JIRA_VALUES.map((d) => {
            const cur = byName.get(d.name);
            return (
              <label key={d.name} className="block text-sm">
                <span className="mb-1 flex flex-wrap items-baseline gap-2">
                  <span className="font-mono">{d.name}</span>
                  {!d.required && <span className="text-xs text-muted">opcional</span>}
                  <span className="text-xs text-muted">{d.help}</span>
                </span>
                <input
                  className={inputClass}
                  type={d.secret ? "password" : "text"}
                  autoComplete="off"
                  value={form[d.name] ?? ""}
                  onChange={(e) => setForm({ ...form, [d.name]: e.target.value })}
                  placeholder={d.secret && cur ? "guardado (escribe para cambiarlo)" : ""}
                />
              </label>
            );
          })}
          <div className="flex items-center gap-3">
            <Button type="submit" disabled={busy}>
              {busy ? "Guardando…" : "Guardar"}
            </Button>
            {saved && <span className="text-xs text-ok">Guardado. Pulsa «Probar conexión» para comprobarlo.</span>}
          </div>
        </form>
        <ErrorText error={error} />
      </Card>
      <JiraCard projectId={project.id} values={values} />
      <ResolveInCard projectId={project.id} />
      <GitHubCard projectId={project.id} values={values} onSaved={load} />
      <TelegramCard projectId={project.id} values={values} onSaved={load} />
    </div>
  );
}

/** Dónde se resuelven las tasks del tablero; guardarlo por primera vez lo activa. */
function ResolveInCard({ projectId }: { projectId: string }) {
  const [board, setBoard] = useState<Board | null>(null);
  const [resolveIn, setResolveIn] = useState("internal");
  const [path, setPath] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const apply = useCallback((b: Board) => {
    setBoard(b);
    setResolveIn(b.settings.resolve_in || "internal");
    setPath(b.settings.external_path ?? "");
  }, []);

  useEffect(() => {
    api
      .getBoard(projectId)
      .then(apply)
      .catch((e: Error) => setError(e.message));
  }, [projectId, apply]);

  const save = async (e: FormEvent) => {
    e.preventDefault();
    setSaved(false);
    setBusy("save");
    setError(null);
    try {
      apply(
        await api.setBoardSettings(projectId, {
          resolve_in: resolveIn,
          external_path: path.trim(),
        }),
      );
      setSaved(true);
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(null);
    }
  };

  const enabled = board?.settings.enabled ?? false;
  const changed =
    !board ||
    resolveIn !== board.settings.resolve_in ||
    (resolveIn === "external" && path.trim() !== (board.settings.external_path ?? ""));

  return (
    <Card title="Resolve in">
      <form onSubmit={save} className="space-y-3">
        <fieldset className="space-y-2 text-sm">
          <legend className="sr-only">Dónde se resuelven las tasks</legend>
          <label className="flex items-start gap-2">
            <input
              type="radio"
              name="resolve_in"
              value="internal"
              checked={resolveIn === "internal"}
              onChange={() => setResolveIn("internal")}
              className="mt-1"
            />
            <span>
              <span className="font-medium">Internal</span>
              <span className="block text-xs text-muted">
                Un plan de myfactory-code sobre el módulo cuyo nombre sea una
                etiqueta del issue (o el único módulo con reglas aprobadas).
                Se aprueba solo.
              </span>
            </span>
          </label>
          <label className="flex items-start gap-2">
            <input
              type="radio"
              name="resolve_in"
              value="external"
              checked={resolveIn === "external"}
              onChange={() => setResolveIn("external")}
              className="mt-1"
            />
            <span>
              <span className="font-medium">External</span>
              <span className="block text-xs text-muted">
                Claude Code en una carpeta de tu equipo, con{" "}
                <code>myfactory-runner</code>. Deja un commit en la rama{" "}
                <code>jira/CLAVE</code>; con <code>--deploy</code>, lo sube a{" "}
                <code>develop</code> y lo despliega en dev.
              </span>
            </span>
          </label>
        </fieldset>
        {resolveIn === "external" && (
          <label className="block text-sm">
            <span className="mb-1 block text-muted">
              Ruta absoluta del repositorio
            </span>
            <input
              className={`${inputClass} font-mono`}
              value={path}
              onChange={(e) => setPath(e.target.value)}
              placeholder="/Users/tu-usuario/proyectos/mi-repo"
              autoComplete="off"
              spellCheck={false}
            />
          </label>
        )}
        <div className="flex flex-wrap items-center gap-3">
          <Button
            type="submit"
            disabled={
              busy !== null ||
              (enabled && !changed) ||
              (resolveIn === "external" && !path.trim())
            }
          >
            {busy === "save"
              ? "Guardando…"
              : enabled
                ? "Guardar"
                : "Activar tablero"}
          </Button>
          {saved && <span className="text-xs text-ok">Guardado.</span>}
        </div>
        {resolveIn === "external" && (
          <p className="rounded-lg border border-line bg-elevated px-3 py-2 text-xs text-muted">
            Las tasks external las ejecuta el runner en tu equipo. Instálalo
            como servicio con{" "}
            <code>
              scripts/install-runner.sh --api {window.location.origin} --allow{" "}
              {path.trim() || "/ruta"} --deploy --github-https
            </code>{" "}
            (sin <code>--deploy</code>, los cambios no salen de tu equipo).
          </p>
        )}
      </form>
      <ErrorText error={error} />
    </Card>
  );
}

const COLUMNS: { id: string; label: string; tone: string }[] = [
  { id: "todo", label: "To do", tone: "text-muted" },
  { id: "doing", label: "Doing", tone: "text-link" },
  { id: "blocked", label: "Blocked", tone: "text-warn" },
  { id: "done", label: "Done", tone: "text-ok" },
];

/** Subpestaña Tasks: issues de Jira con la etiqueta «to-do», resueltos de uno en uno. */
export function TicketTasks() {
  const { project } = useOutletContext<ProjectContext>();
  const [board, setBoard] = useState<Board | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const load = () =>
      api
        .getBoard(project.id)
        .then(setBoard)
        .catch((e: Error) => setError(e.message));
    load();
    const timer = setInterval(load, 10_000);
    return () => clearInterval(timer);
  }, [project.id]);

  const run = async (what: string, fn: () => Promise<void>) => {
    setBusy(what);
    setError(null);
    try {
      await fn();
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(null);
    }
  };

  const sync = () => run("sync", async () => setBoard(await api.syncBoard(project.id)));
  const act = (t: BoardTask, kind: "requeue" | "discard") =>
    run(`${kind}-${t.id}`, async () => {
      if (kind === "requeue") await api.requeueBoardTask(project.id, t.id);
      else await api.discardBoardTask(project.id, t.id);
      setBoard(await api.getBoard(project.id));
    });

  const enabled = board?.settings.enabled ?? false;
  const byColumn = (c: string) =>
    (board?.tasks ?? []).filter((t) => t.column === c);

  return (
    <div className="space-y-6">
      <Card
        title="Tasks"
        actions={
          enabled && (
            <div className="flex items-center gap-3">
              <span className="text-xs text-muted">
                {board?.last_sync_at
                  ? `Jira leído ${new Date(board.last_sync_at).toLocaleTimeString()} · cada 10 min`
                  : "Jira aún sin leer"}
              </span>
              <Button
                variant="secondary"
                onClick={sync}
                disabled={busy !== null}
              >
                {busy === "sync" ? "Leyendo…" : "Leer Jira ahora"}
              </Button>
            </div>
          )
        }
      >
        {board && !board.jira_configured && (
          <p className="mb-4 rounded-lg border border-line bg-elevated px-3 py-2 text-xs text-muted">
            El proyecto no tiene Jira configurado.{" "}
            <Link
              to={`/p/${project.id}/code/ticket/settings`}
              className="text-link hover:underline"
            >
              Configurar Jira
            </Link>
          </p>
        )}
        {board?.last_sync_error && (
          <p className="mb-4 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-xs text-warn">
            Última lectura de Jira: {board.last_sync_error}
          </p>
        )}
        {!enabled ? (
          <p className="text-sm text-muted">
            Elige «Resolve in» y activa el tablero en{" "}
            <Link
              to={`/p/${project.id}/code/ticket/settings`}
              className="text-link hover:underline"
            >
              Settings
            </Link>
            . Cada 10 minutos se leen los
            issues de Jira con la etiqueta <code>to-do</code>: se apuntan aquí,
            se les quita la etiqueta y se resuelven de uno en uno.
          </p>
        ) : (
          <div className="grid gap-4 md:grid-cols-2 xl:grid-cols-4">
            {COLUMNS.map((c) => {
              const tasks = byColumn(c.id);
              return (
                <section
                  key={c.id}
                  className="flex min-h-40 flex-col rounded-lg border border-line bg-bg/40 p-3"
                >
                  <h3
                    className={`mb-3 flex items-center justify-between text-sm font-semibold ${c.tone}`}
                  >
                    {c.label}
                    <span className="rounded bg-elevated px-1.5 text-xs text-muted">
                      {tasks.length}
                    </span>
                  </h3>
                  <ul className="space-y-2">
                    {tasks.map((t) => (
                      <TaskCard
                        key={t.id}
                        task={t}
                        projectId={project.id}
                        busy={busy}
                        onRequeue={() => act(t, "requeue")}
                        onDiscard={() => act(t, "discard")}
                      />
                    ))}
                  </ul>
                </section>
              );
            })}
          </div>
        )}
        <ErrorText error={error} />
      </Card>
    </div>
  );
}

function TaskCard({
  task: t,
  projectId,
  busy,
  onRequeue,
  onDiscard,
}: {
  task: BoardTask;
  projectId: string;
  busy: string | null;
  onRequeue: () => void;
  onDiscard: () => void;
}) {
  const [logs, setLogs] = useState(false);
  const closeLogs = useCallback(() => setLogs(false), []);
  return (
    <li className="rounded-lg border border-line bg-surface p-3 text-sm">
      <div className="flex items-baseline justify-between gap-2">
        <a
          href={t.url}
          target="_blank"
          rel="noreferrer"
          className="font-mono text-xs text-link hover:underline"
        >
          {t.issue_key}
        </a>
        {t.resolve_in && (
          <span className="text-[11px] text-muted">{t.resolve_in}</span>
        )}
      </div>
      <p className="mt-1 line-clamp-3">{t.summary}</p>
      {t.labels.length > 0 && (
        <div className="mt-2 flex flex-wrap gap-1">
          {t.labels.map((l) => (
            <span
              key={l}
              className="rounded bg-elevated px-1.5 py-0.5 text-[11px] text-muted"
            >
              {l}
            </span>
          ))}
        </div>
      )}
      {t.column === "doing" && t.started_at && (
        <p className="mt-2 text-xs text-muted">
          Desde {new Date(t.started_at).toLocaleTimeString()}
        </p>
      )}
      {t.plan_id && (
        <p className="mt-2 text-xs">
          <Link
            to={`/p/${projectId}/code/ticket`}
            className="text-link hover:underline"
          >
            Plan de myfactory-code
          </Link>
        </p>
      )}
      {t.branch && (
        <p className="mt-2 break-all font-mono text-xs text-muted">
          {t.branch}
          {t.commit && ` · ${t.commit.slice(0, 10)}`}
        </p>
      )}
      {t.error && (
        <p className="mt-2 whitespace-pre-wrap text-xs text-warn">{t.error}</p>
      )}
      {t.result && t.column === "done" && (
        <p className="mt-2 line-clamp-4 whitespace-pre-wrap text-xs text-muted">
          {t.result}
        </p>
      )}
      <div className="mt-3 flex gap-2">
        <Button
          variant="secondary"
          className="min-h-7 px-2 text-xs"
          onClick={() => setLogs(true)}
        >
          Logs
        </Button>
        {t.column !== "doing" && (
          <>
            {t.column === "blocked" && (
            <Button
              variant="secondary"
              className="min-h-7 px-2 text-xs"
              onClick={onRequeue}
              disabled={busy !== null}
            >
              {t.ship_pending ? "Reintentar subida" : "Reintentar"}
            </Button>
          )}
          <Button
            variant="secondary"
            className="min-h-7 px-2 text-xs"
            onClick={onDiscard}
            disabled={busy !== null}
          >
            Descartar
          </Button>
          </>
        )}
      </div>
      {logs && (
        <TaskLogDialog task={t} projectId={projectId} onClose={closeLogs} />
      )}
    </li>
  );
}
