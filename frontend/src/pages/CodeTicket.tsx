// Code's Ticket tab: the board of tasks coming from Jira, and setup of
// Jira, GitHub and Telegram. If the project uses Jira, myfactory-ticket creates a
// ticket for each approved myfactory-code task.
import { useCallback, useEffect, useState, type FormEvent } from "react";
import { Link, NavLink, Outlet, useOutletContext } from "react-router";

import { api, type Board, type BoardTask, type RepoInstruction, type Value } from "../api/client";
import { GitHubCard } from "../components/GitHubCard";
import { JIRA_VALUES, JiraCard } from "../components/JiraCard";
import { TaskLogDialog } from "../components/TaskLogDialog";
import { TelegramCard } from "../components/TelegramCard";
import type { ProjectContext } from "../components/Layout";
import { Button, Card, ErrorText, inputClass } from "../components/ui";

const TABS = [
  { to: "tasks", label: "Tasks", end: false },
  { to: "repos", label: "Repo", end: false },
  { to: "settings", label: "Settings", end: false },
];

/** Container of the Ticket sub-tabs. */
export function CodeTicket() {
  const ctx = useOutletContext<ProjectContext>();
  const base = `/p/${ctx.project.id}/code/ticket`;
  return (
    <>
      <nav className="mb-6 flex gap-1" aria-label="Ticket tabs">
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

/** Repo sub-tab: instructions per repository, added to the prompt of Claude Code. */
export function TicketRepos() {
  const { project } = useOutletContext<ProjectContext>();
  const [rows, setRows] = useState<RepoInstruction[] | null>(null);
  // `editing`: the repo being edited ("" = a new one); null = the form is closed.
  const [editing, setEditing] = useState<string | null>(null);
  const [repo, setRepo] = useState("");
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setRows((await api.listRepoInstructions(project.id)).repos);
  }, [project.id]);

  useEffect(() => {
    load().catch((e: Error) => setError(e.message));
  }, [load]);

  const open = (r?: RepoInstruction) => {
    setEditing(r?.repo ?? "");
    setRepo(r?.repo ?? "");
    setText(r?.instructions ?? "");
    setError(null);
  };

  const save = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await api.setRepoInstruction(project.id, repo.trim(), text.trim());
      // Renaming a repo: the old name goes away.
      if (editing && editing !== repo.trim()) {
        await api.deleteRepoInstruction(project.id, editing);
      }
      setEditing(null);
      await load();
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const remove = async (name: string) => {
    if (!window.confirm(`Remove the instructions of ${name}?`)) return;
    setError(null);
    try {
      await api.deleteRepoInstruction(project.id, name);
      await load();
    } catch (err) {
      setError((err as Error).message);
    }
  };

  return (
    <div className="space-y-4">
      <Card
        title="Repository instructions"
        actions={
          editing === null && (
            <Button type="button" onClick={() => open()}>
              Add repo
            </Button>
          )
        }
      >
        <p className="mb-4 text-sm text-muted">
          Instructions for a repository are added to the prompt of Claude Code
          whenever an external task works in it. For example, a repository
          that does not accept pushes and needs a pull request. The repo is
          the name of its folder.
        </p>
        {editing !== null && (
          <form onSubmit={save} className="mb-4 space-y-3 rounded-lg border border-line bg-elevated p-3">
            <label className="block text-sm">
              <span className="mb-1 block text-muted">Repo</span>
              <input
                className={`${inputClass} font-mono`}
                value={repo}
                onChange={(e) => setRepo(e.target.value)}
                placeholder="maia-connect-app"
                autoComplete="off"
                spellCheck={false}
                autoFocus={editing === ""}
              />
            </label>
            <label className="block text-sm">
              <span className="mb-1 block text-muted">Instructions</span>
              <textarea
                className={`${inputClass} min-h-28`}
                value={text}
                onChange={(e) => setText(e.target.value)}
                placeholder="This repo does not accept pushes to develop: work on the branch and open a pull request."
                autoFocus={editing !== ""}
              />
            </label>
            <div className="flex gap-2">
              <Button type="submit" disabled={busy || !repo.trim() || !text.trim()}>
                {busy ? "Saving…" : "Save"}
              </Button>
              <Button type="button" variant="secondary" onClick={() => setEditing(null)}>
                Cancel
              </Button>
            </div>
          </form>
        )}
        {rows === null ? (
          <p className="text-sm text-muted">Loading…</p>
        ) : rows.length === 0 ? (
          <p className="text-sm text-muted">No repository has instructions yet.</p>
        ) : (
          <table className="w-full text-left text-sm">
            <thead className="text-xs text-muted">
              <tr>
                <th className="w-56 pb-2 font-medium">Repo</th>
                <th className="pb-2 font-medium">Instructions</th>
                <th className="w-32 pb-2" />
              </tr>
            </thead>
            <tbody>
              {rows.map((r) => (
                <tr key={r.repo} className="border-t border-line align-top">
                  <td className="py-2 pr-3 font-mono">{r.repo}</td>
                  <td className="whitespace-pre-wrap py-2 pr-3">{r.instructions}</td>
                  <td className="py-2 text-right">
                    <button type="button" className="mr-3 text-link hover:underline" onClick={() => open(r)}>
                      Edit
                    </button>
                    <button type="button" className="text-danger hover:underline" onClick={() => remove(r.repo)}>
                      Remove
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
        <ErrorText error={error} />
      </Card>
    </div>
  );
}

/** Settings sub-tab: the project's JIRA_* values, the connection test and "Resolve in". */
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
    // Plain values are prefilled; secrets cannot be read.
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
        // An empty secret is left as is; so is an unchanged plain value.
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
      <Card title="Jira connection">
        <form onSubmit={save} className="space-y-3">
          {JIRA_VALUES.map((d) => {
            const cur = byName.get(d.name);
            return (
              <label key={d.name} className="block text-sm">
                <span className="mb-1 flex flex-wrap items-baseline gap-2">
                  <span className="font-mono">{d.name}</span>
                  {!d.required && <span className="text-xs text-muted">optional</span>}
                  <span className="text-xs text-muted">{d.help}</span>
                </span>
                <input
                  className={inputClass}
                  type={d.secret ? "password" : "text"}
                  autoComplete="off"
                  value={form[d.name] ?? ""}
                  onChange={(e) => setForm({ ...form, [d.name]: e.target.value })}
                  placeholder={d.secret && cur ? "saved (type to change it)" : ""}
                />
              </label>
            );
          })}
          <div className="flex items-center gap-3">
            <Button type="submit" disabled={busy}>
              {busy ? "Saving…" : "Save"}
            </Button>
            {saved && <span className="text-xs text-ok">Saved. Click "Test connection" to check it.</span>}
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

/** Where the board's tasks are resolved; saving it for the first time enables it. */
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
          <legend className="sr-only">Where tasks are resolved</legend>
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
                A myfactory-code plan on the module whose name matches a
                label of the issue (or the only module with approved rules).
                It is approved automatically.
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
                Claude Code in a folder on your machine, with{" "}
                <code>myfactory-runner</code>. Leaves a commit on the branch{" "}
                <code>jira/KEY</code>; with <code>--deploy</code>, it pushes it to{" "}
                <code>develop</code> and deploys it to dev.
              </span>
            </span>
          </label>
        </fieldset>
        {resolveIn === "external" && (
          <label className="block text-sm">
            <span className="mb-1 block text-muted">
              Absolute repository path
            </span>
            <input
              className={`${inputClass} font-mono`}
              value={path}
              onChange={(e) => setPath(e.target.value)}
              placeholder="/Users/your-user/projects/my-repo"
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
              ? "Saving…"
              : enabled
                ? "Save"
                : "Enable board"}
          </Button>
          {saved && <span className="text-xs text-ok">Saved.</span>}
        </div>
        {resolveIn === "external" && (
          <p className="rounded-lg border border-line bg-elevated px-3 py-2 text-xs text-muted">
            External tasks are run by the runner on your machine. Install it
            as a service with{" "}
            <code>
              scripts/install-runner.sh --api {window.location.origin} --allow{" "}
              {path.trim() || "/path"} --deploy --github-https
            </code>{" "}
            (without <code>--deploy</code>, changes do not leave your machine).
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

/** Tasks sub-tab: Jira issues with the "to-do" label, resolved one at a time. */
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

  const sendToProduction = () =>
    run("release", async () => {
      await api.requestRelease(project.id);
      setBoard(await api.getBoard(project.id));
    });

  const enabled = board?.settings.enabled ?? false;
  const toRelease = (board?.tasks ?? []).filter(
    (t) => t.kind !== "release" && t.column === "done" && !t.released_at,
  );
  const releasing = (board?.tasks ?? []).some(
    (t) => t.kind === "release" && (t.column === "todo" || t.column === "doing"),
  );
  const external = board?.settings.resolve_in === "external";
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
                  ? `Jira read at ${new Date(board.last_sync_at).toLocaleTimeString()} · every 10 min`
                  : "Jira not read yet"}
              </span>
              <Button
                variant="secondary"
                onClick={sync}
                disabled={busy !== null}
              >
                {busy === "sync" ? "Reading…" : "Read Jira now"}
              </Button>
            </div>
          )
        }
      >
        {board && !board.jira_configured && (
          <p className="mb-4 rounded-lg border border-line bg-elevated px-3 py-2 text-xs text-muted">
            The project has no Jira configured.{" "}
            <Link
              to={`/p/${project.id}/code/ticket/settings`}
              className="text-link hover:underline"
            >
              Configure Jira
            </Link>
          </p>
        )}
        {board?.last_sync_error && (
          <p className="mb-4 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-xs text-warn">
            Last Jira read: {board.last_sync_error}
          </p>
        )}
        {!enabled ? (
          <p className="text-sm text-muted">
            Choose "Resolve in" and enable the board in{" "}
            <Link
              to={`/p/${project.id}/code/ticket/settings`}
              className="text-link hover:underline"
            >
              Settings
            </Link>
            . Every 10 minutes the Jira issues with the label{" "}
            <code>to-do</code> are read: they are recorded here, the label is
            removed and they are resolved one at a time.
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
                    <span className="flex items-center gap-2">
                      {c.label}
                      <span className="rounded bg-elevated px-1.5 text-xs text-muted">
                        {tasks.length}
                      </span>
                    </span>
                    {c.id === "done" && external && (
                      <Button
                        className="ml-auto !min-h-7 !px-2 !text-xs"
                        onClick={() => {
                          if (
                            window.confirm(
                              `Send to production?\n\nIt moves what is in develop to main and deploys it to production (${toRelease.length} task${toRelease.length === 1 ? "" : "s"} in Done).`,
                            )
                          )
                            void sendToProduction();
                        }}
                        disabled={
                          busy !== null || releasing || toRelease.length === 0
                        }
                        title={
                          releasing
                            ? "A release is already waiting or in progress"
                            : toRelease.length === 0
                              ? "There is nothing in Done that has not been sent yet"
                              : "Merge develop into main and deploy to production"
                        }
                      >
                        {busy === "release" || releasing
                          ? "Sending…"
                          : `Prod${toRelease.length ? ` (${toRelease.length})` : ""}`}
                      </Button>
                    )}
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
        {t.url ? (
          <a
            href={t.url}
            target="_blank"
            rel="noreferrer"
            className="font-mono text-xs text-link hover:underline"
          >
            {t.issue_key}
          </a>
        ) : (
          <span className="font-mono text-xs">{t.issue_key}</span>
        )}
        {t.kind === "release" && (
          <span className="rounded bg-elevated px-1.5 text-[11px] text-ok">
            production
          </span>
        )}
        {t.released_at && (
          <span
            className="rounded bg-elevated px-1.5 text-[11px] text-ok"
            title={`Sent to production at ${new Date(t.released_at).toLocaleString()}`}
          >
            in production
          </span>
        )}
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
          Since {new Date(t.started_at).toLocaleTimeString()}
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
              {t.ship_pending ? "Retry push" : "Retry"}
            </Button>
          )}
          <Button
            variant="secondary"
            className="min-h-7 px-2 text-xs"
            onClick={onDiscard}
            disabled={busy !== null}
          >
            Discard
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
