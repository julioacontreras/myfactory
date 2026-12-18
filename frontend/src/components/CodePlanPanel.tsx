// Code generation: plan tasks (proposed, running and finished),
// with the stage each one is at and where the time went.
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

/** Link to the task's Jira ticket, or the error creating it. */
function TicketLink({ ticket }: { ticket?: Ticket }) {
  if (!ticket) return null;
  if (ticket.state === "created") {
    return (
      <a
        href={ticket.url}
        target="_blank"
        rel="noreferrer"
        title={ticket.error ? `Last Jira error: ${ticket.error}` : "Jira ticket"}
        className={`rounded px-1.5 py-0.5 font-mono text-xs hover:underline ${ticket.error ? "bg-warn/15 text-warn" : "bg-primary/15 text-link"}`}
      >
        {ticket.issue_key}
      </a>
    );
  }
  if (ticket.state === "deleted") {
    return (
      <span
        title="Deleted in Jira"
        className="rounded bg-elevated px-1.5 py-0.5 font-mono text-xs text-muted line-through"
      >
        {ticket.issue_key}
      </span>
    );
  }
  return (
    <span title={ticket.error} className="rounded bg-danger/15 px-1.5 py-0.5 text-xs text-danger">
      No Jira ticket
    </span>
  );
}

/** Coder → verifier cycles of a task (when approving or retrying). */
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
  // Up to 10 in the list; more if it already had more (the service allows 20).
  const max = Math.max(10, value);
  return (
    <label
      className="flex items-center gap-1.5 text-xs text-muted"
      title="Coder → verifier cycles it can spend before getting blocked"
    >
      Cycles
      <select
        className="rounded border border-line bg-surface px-1.5 py-1 text-sm text-fg"
        value={value}
        onChange={(e) => onChange(Number(e.target.value))}
        aria-label={label}
      >
        {Array.from({ length: max }, (_, i) => i + 1).map((n) => (
          <option key={n} value={n}>
            {n}
            {n === defaultCycles ? " (project)" : ""}
          </option>
        ))}
      </select>
    </label>
  );
}

/** Model (profile) used to code a task. */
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
  // If the chosen profile is no longer in the settings, it is still shown.
  const all = value && !profiles.some((p) => p.name === value) ? [...profiles, { name: value, model: "" }] : profiles;
  return (
    <label
      className="flex items-center gap-1.5 text-xs text-muted"
      title="Model used to code the task; if the task is running, it applies from the next cycle"
    >
      Model
      <select
        className="rounded border border-line bg-surface px-1.5 py-1 text-sm text-fg"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        aria-label={label}
      >
        <option value="">From settings</option>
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
  /** Cycles if none are chosen (the project limit). */
  defaultCycles: number;
  /** Cycles chosen for this task (when approving); undefined = the project's. */
  cycles?: number;
  onCycles?: (n: number) => void;
  /** Project profiles to choose the model from. */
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
  // Split form: open state and the optional hint.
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
        {/* 2 · title */}
        <div className="flex items-start gap-3">
          {selectable && (
            <input
              type="checkbox"
              className="mt-1 accent-primary"
              checked={selected}
              onChange={onToggle}
              aria-label={`Approve task ${task.seq}`}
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
                {inProgress ? "Stopping to split it…" : "Splitting…"}
              </span>
            )}
          </div>
        </div>
        {/* 3 · task information */}
        <div className={`min-w-0 space-y-0.5 ${selectable ? "pl-16" : "pl-9"}`}>
          <div className="flex flex-wrap items-center gap-2">
            <TicketLink ticket={ticket} />
            <span className="text-xs text-muted">
              Complexity {COMPLEXITY_LABEL[task.complexity] ?? task.complexity}
            </span>
            {task.depends_on.length > 0 && (
              <span className="text-xs text-muted">· depends on {task.depends_on.join(", ")}</span>
            )}
            {task.split_from != null && (
              <span className="text-xs text-muted">· split from task {task.split_from}</span>
            )}
          </div>
          <p className="mt-0.5 text-xs text-muted">
            {task.model && `${task.model} · `}
            {task.status === "proposed" && task.started_at && "previous attempt: "}
            {task.cycles > 0 && `cycle ${task.cycles} of ${task.max_cycles || defaultCycles} · `}
            {formatTokenUse(task) && `${formatTokenUse(task)} · `}
            {task.commit && (
              <>
                commit <span className="font-mono">{shortCommit(task.commit)}</span> ·{" "}
              </>
            )}
            {task.finished_at
              ? formatDate(task.finished_at)
              : task.started_at
                ? `since ${formatDate(task.started_at)}`
                : ""}
            {spent !== null && ` · ${task.finished_at ? "took" : "running for"} ${formatSpan(spent)}`}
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
              {task.cycles > 0 && "all attempts: "}
              {stages.map(([name, s]) => `${name} ${formatSpan(s)}`).join(" · ")}
            </p>
          )}
          {waiting.length > 0 && <p className="mt-1 text-xs text-muted">Waiting for task {waiting.join(", ")}.</p>}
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
                  <p className="text-xs font-semibold text-muted">Acceptance criteria</p>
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
                    {task.changed_paths.length > 0 ? "Changed files" : "Planned files"}
                  </p>
                  <ul className="font-mono text-xs">
                    {(task.changed_paths.length > 0 ? task.changed_paths : task.files).map((f) => (
                      <li key={f}>{f}</li>
                    ))}
                  </ul>
                </div>
              )}
              <Link to={`/p/${projectId}/tracking`} className="text-xs text-link hover:underline">
                See the steps in Tracking →
              </Link>
            </div>
          )}
          {splitting && (
            <div className="mt-2 space-y-2 rounded-lg border border-line bg-bg/40 p-3">
              <label className="block text-sm">
                <span className="mb-1 block text-xs text-muted">
                  How to split it? (optional; leave empty to let the AI decide)
                </span>
                <textarea
                  className={`${inputClass} h-20 text-sm`}
                  value={hint}
                  onChange={(e) => setHint(e.target.value)}
                  placeholder="For example: separate the configuration from password hashing"
                  aria-label={`How to split task ${task.seq}`}
                />
              </label>
              {inProgress && (
                <p className="text-xs text-warn">The task is stopped and the work done in this attempt is discarded.</p>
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
                  Split
                </Button>
                <Button variant="secondary" onClick={() => setSplitting(false)}>
                  Close
                </Button>
              </div>
            </div>
          )}
          <ErrorText error={error} />
        </div>
        {/* settings (bottom) */}
        <div className="flex flex-wrap items-center justify-end gap-2">
          {canSetProfile(task) && profiles.length > 0 && (
            <ProfileSelect
              value={task.profile_override}
              profiles={profiles}
              onChange={(p) => act(() => api.setTaskProfile(task.id, p))}
              label={`Model for task ${task.seq}`}
            />
          )}
          {selectable && onCycles && (
            <CyclesSelect
              value={cycles ?? defaultCycles}
              defaultCycles={defaultCycles}
              onChange={onCycles}
              label={`Cycles for task ${task.seq}`}
            />
          )}
          {!selectable && canSetCycles(task) && (
            <CyclesSelect
              value={task.max_cycles || defaultCycles}
              defaultCycles={defaultCycles}
              onChange={(n) => act(() => api.setTaskCycles(task.id, n))}
              label={`Cycles for task ${task.seq}`}
            />
          )}
          {canStart(task) && !task.split_requested && (
            <Button
              onClick={() => act(() => api.startTask(task.id))}
              disabled={startBlockedBy(task, tasks).length > 0}
              title={
                startBlockedBy(task, tasks).length > 0
                  ? `Task ${startBlockedBy(task, tasks).join(", ")} must be integrated or running first`
                  : "Queues the task to generate its code"
              }
            >
              Start
            </Button>
          )}
          {canRetry(task) && !task.split_requested && (
            <Button variant="secondary" onClick={() => act(() => api.retryTask(task.id))}>
              Retry
            </Button>
          )}
          {canSplit(task) && !splitting && (
            <Button
              variant="secondary"
              onClick={() => setSplitting(true)}
              title="Splits the task into smaller subtasks that replace it"
            >
              Split
            </Button>
          )}
          {canCancel(task) && !task.split_requested && (
            <Button variant="secondary" onClick={() => act(() => api.cancelTask(task.id))}>
              Cancel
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
  /** Live project steps: the stage of each task and of planning. */
  steps?: Step[];
  /** How long each previous plan took to plan (seconds), for estimates. */
  previousPlanning?: number[];
}) {
  const tasks = plan.tasks;
  const proposed = plan.status === "proposed";
  const [selected, setSelected] = useState<Set<number>>(() => new Set(approvable(tasks).map((t) => t.seq)));
  // Cycles chosen per task (seq → cycles); the rest use the project's.
  const defaultCycles = plan.default_cycles || 3;
  const [cycles, setCycles] = useState<Map<number, number>>(
    () => new Map(tasks.filter((t) => t.max_cycles > 0).map((t) => [t.seq, t.max_cycles])),
  );
  // The ones that can be approved, and whether all are selected.
  const pending = approvable(tasks);
  const allSelected = pending.length > 0 && pending.every((t) => selected.has(t.seq));
  // After stopping the plan, the running ones take a while to let go.
  const stopping = proposed ? tasks.filter((t) => t.status === "running" || t.status === "verifying").length : 0;
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const paused = plan.status === "paused";
  const generating = plan.status === "running" || paused;
  const now = useNow(generating || plan.status === "planning");
  const running = tasks.filter((t) => t.status === "running" || t.status === "verifying").length;
  const taskBar = generating ? tasksProgress(tasks, now) : null;
  const barLabel = (label: string) =>
    [label, running > 0 && `${running} running`, paused && "paused"].filter(Boolean).join(" · ");
  const progress =
    planningProgress(plan, steps, previousPlanning, now) ?? (taskBar && { ...taskBar, label: barLabel(taskBar.label) });
  const timings = tasks.some((t) => t.finished_at) || plan.planning_seconds > 0 ? planTimings(plan) : null;
  const counts = tasks.reduce<Record<string, number>>(
    (acc, t) => ({ ...acc, [t.status]: (acc[t.status] ?? 0) + 1 }),
    {},
  );

  // Project profiles (without local, which is the Student) to choose the model.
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

  // Jira tickets (if the project uses it). Reloaded when the plan changes.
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
        "Stop generation and choose the tasks again? Tasks that are not integrated go back to pending" +
          (running ? ` (the ${running} running, once they stop)` : "") +
          ". Code already integrated is not touched.",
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

  // Pause or resume: the queue stays as it is, no re-selection.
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
      // Only the cycles that differ from the project's, for the approved ones.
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
          <span className="mb-1 block text-xs text-muted">Requested change</span>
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
            {counts.integrated ?? 0}/{tasks.filter((t) => !NOT_COUNTED.has(t.status)).length} integrated
            {counts.blocked ? ` · ${counts.blocked} blocked` : ""}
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
                ? "Continues generating the queued tasks where it left off"
                : "Starts no more tasks until you resume; running ones finish. The queue does not change"
            }
          >
            {paused ? "Resume" : "Pause"}
          </Button>
        )}
        {canStop(plan) && (
          <Button
            variant="secondary"
            className={generating ? "" : "ml-auto"}
            onClick={() => void stop()}
            disabled={busy}
            title="Stops generation and goes back to the proposed tasks, to choose again which to approve"
          >
            {generating ? "Stop and choose again" : "Choose tasks again"}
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
            ? `Paused: no new tasks are started; ${running === 1 ? "the running one finishes" : `the ${running} running ones finish`}.`
            : "Paused: no new tasks are started until you resume."}
        </p>
      )}
      {plan.status === "planning" && !progress && (
        <p className="text-sm text-muted">The planner is splitting the plan into tasks…</p>
      )}
      {plan.status === "failed" && (
        <p className="rounded-lg border border-danger/40 bg-danger/10 px-3 py-2 text-sm text-danger">{plan.error}</p>
      )}
      {proposed && (
        <div className="mb-2 flex items-center gap-3">
          <Button onClick={approve} disabled={busy || selected.size === 0 || stopping > 0}>
            Approve {selected.size} {selected.size === 1 ? "task" : "tasks"}
          </Button>
          <p className="text-xs text-muted">
            {stopping > 0
              ? `Stopping ${stopping} running ${stopping === 1 ? "task" : "tasks"}: once they stop, you can approve.`
              : (counts.integrated ?? 0) > 0
                ? `The ${counts.integrated} integrated ones are already done. Choose which pending ones to code.`
                : "Each approved task is coded on its own branch, verified (build, tests and review) and integrated into main."}
          </p>
        </div>
      )}
      <ErrorText error={error} />
      {jiraError && (
        <p className="mb-2 rounded border border-warn/30 bg-warn/10 px-2 py-1 text-xs text-warn">
          Jira: {jiraError}{" "}
          <Link to={`/p/${projectId}/settings`} className="text-link hover:underline">
            Check Settings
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
            aria-label="Select or deselect all tasks"
          />
          <span className="text-muted">
            {allSelected ? "Deselect all" : "Select all"} ({selected.size} of {pending.length})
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
          <summary className="cursor-pointer text-sm font-semibold">Where the time goes</summary>
          <div className="mt-2">
            <TimingsTable timings={timings} />
            <p className="mt-2 text-xs text-muted">
              Each stage adds up all tasks. Tasks run in parallel, so the total can exceed the real
              time. “Coding” includes the model and its tools.
            </p>
          </div>
        </details>
      )}
    </div>
  );
}
