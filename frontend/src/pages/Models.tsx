// Models: our own models (docs/llm-plan.md). A local model (the
// Student) learns from Claude with the examples the factory already validated.
// Here: the project's permissions, the dataset, the versions, the active one and
// rolling back.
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

/** Project permissions: whether its tasks train and whether the Student codes. */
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

  if (!settings) return <Card title="This project">{error ?? "Loading…"}</Card>;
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
        `Checking ${r.tasks} integrated tasks in the background. The result shows in Tracking (distill.backfill).`,
      );
    } catch (e) {
      setError((e as Error).message);
    }
  };

  return (
    <Card title="This project">
      <div className="space-y-3 text-sm">
        <label className="flex items-start gap-3">
          <input
            type="checkbox"
            className="mt-1"
            checked={current.collect}
            onChange={(e) => toggle("collect", e.target.checked)}
          />
          <span>
            <span className="font-medium">Its tasks train</span>
            <span className="block text-muted">
              Each integrated task that touches only one file in <code>src/ops/</code> is saved as an example. The
              input carries rules and generated code; never <code>legacy/</code> or data.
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
            <span className="font-medium">The Student codes its low tasks</span>
            <span className="block text-muted">
              Only if there is an active version and the local model is running (<code>LOCAL_LLM_URL</code>). If the
              reviewer rejects it twice, it escalates to Claude. The diff review stays with Claude.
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
            <span className="font-medium">Review the Student before integrating</span>
            <span className="block text-muted">
              What the verifier approves waits in the plan ("Awaiting your review") with its diff. If you approve it, it
              is integrated; if you reject it, Claude codes the task and you will see both versions.
            </span>
          </span>
        </label>
        <div className="flex items-center gap-3">
          <Button variant="secondary" disabled={!current.collect} onClick={backfill}>
            Save the already integrated tasks
          </Button>
          {!current.collect && <span className="text-xs text-muted">Enable "Its tasks train" first.</span>}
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
          {v.trained ? `adapter on ${v.dataset_version}` : "untrained (Checker)"}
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
              Activate
            </Button>
          )}
          {v.status !== "retired" && v.status !== "training" && v.status !== "evaluating" && (
            <Button variant="secondary" onClick={() => act(() => api.retireDistillVersion(v.id))}>
              Retire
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
  if (!e) return <div className="p-3 text-sm text-muted">{error ?? "Loading…"}</div>;
  const set = async (status: string) => {
    try {
      setE(await api.setDistillExampleStatus(id, status, "manual"));
      onChange();
    } catch (err) {
      setError((err as Error).message);
    }
  };
  return (
    <div className="space-y-3 p-3">
      <div className="flex flex-wrap gap-2">
        <Button variant="secondary" onClick={() => set("approved")}>
          Approve
        </Button>
        <Button variant="secondary" onClick={() => set("rejected")}>
          Reject
        </Button>
        <Button variant="secondary" onClick={() => set("quarantined")}>
          Quarantine
        </Button>
      </div>
      {e.status_reason && <p className="text-xs text-warn">{e.status_reason}</p>}
      <div className="grid gap-3 lg:grid-cols-2">
        <div>
          <h4 className="mb-1 text-xs font-semibold text-muted">Input</h4>
          <pre className="max-h-96 overflow-auto rounded-lg bg-bg p-3 font-mono text-xs whitespace-pre-wrap">
            {e.input}
          </pre>
        </div>
        <div>
          <h4 className="mb-1 text-xs font-semibold text-muted">Output</h4>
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
      title={`Examples (${total})`}
      actions={
        <div className="flex items-center gap-3 text-sm">
          <label className="flex items-center gap-2">
            <input type="checkbox" checked={onlyProject} onChange={(e) => setOnlyProject(e.target.checked)} />
            Only this project
          </label>
          <select className={inputClass} value={status} onChange={(e) => setStatus(e.target.value)}>
            <option value="">All</option>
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
          No examples yet. They come from the integrated tasks of projects that allow training.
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
    <Card title="Student attempts that did not pass">
      <ul className="divide-y divide-line text-sm">
        {rows.map((f) => (
          <li key={f.id} className="py-2">
            <div className="flex flex-wrap items-center gap-2">
              <span className="font-mono">
                {f.module}/{f.operation}
              </span>
              <span className="text-xs text-muted">{formatDate(f.created_at)}</span>
              {f.corrected_by && <Badge status="done" label="corrected by Claude" />}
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
        description="The Student: a local model that learns from Claude with what the factory already validated. The verifier decides what is correct: only what passed build, tests, per-rule tests and review goes into the dataset."
      />
      <ProjectCard projectId={project.id} />
      <ErrorText error={error} />
      {data && (
        <>
          <Card title="Active version">
            {data.active ? (
              <div className="space-y-1 text-sm">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="font-mono text-base font-semibold">{data.active.version}</span>
                  <Badge status="active" label="Active" />
                  <span className="text-muted">since {formatDate(data.active.activated_at)}</span>
                </div>
                <div className="break-all text-muted">
                  {data.active.base_model}
                  {data.active.trained && ` + adapter ${data.active.adapter_path} (${data.active.dataset_version})`}
                </div>
                <div>{benchmarkText(data.active.metrics)}</div>
              </div>
            ) : (
              <p className="text-sm text-muted">
                No active version: the Student does not code. Train a version (or try a base model) and
                activate it when the evaluation says it is good enough.
              </p>
            )}
          </Card>

          <Card title="Evolution">
            <EvolutionChart points={evolutionOf(data.versions)} />
            <p className="mt-2 text-xs text-muted">
              Pass: build, tests and per-rule tests in the sandbox. Each version's numbers are in the versions
              table.
            </p>
          </Card>

          <Card
            title="Dataset"
            actions={
              <Button disabled={busy || approved === 0} onClick={() => run(api.freezeDataset)}>
                Freeze dataset
              </Button>
            }
          >
            <div className="grid gap-2 sm:grid-cols-3 lg:grid-cols-6">
              <Stat label="Approved" value={approved} />
              <Stat label="New since the last one" value={data.approved_since_last_dataset} />
              <Stat label="Quarantined" value={countOf(data.by_status, "quarantined")} />
              <Stat label="Rejected" value={countOf(data.by_status, "rejected")} />
              <Stat label="Benchmark" value={countOf(data.by_split, "benchmark")} />
              <Stat label="Failed attempts" value={data.failures} />
            </div>
            <p className="mt-3 text-xs text-muted">
              By origin: {countOf(data.by_origin, "teacher")} from Claude · {countOf(data.by_origin, "student")} from the
              Student · {countOf(data.by_origin, "teacher_correction")} from Claude correcting the Student. The
              benchmark is set aside per operation and does not change between versions.
            </p>
            {data.datasets.length > 0 && (
              <ul className="mt-3 space-y-1 text-sm">
                {data.datasets.map((d) => (
                  <li key={d.id} className="flex flex-wrap gap-2">
                    <span className="font-mono">{d.version}</span>
                    <span className="text-muted">
                      {d.train} training · {d.valid} validation · {d.benchmark} benchmark ·{" "}
                      {d.projects.length} projects · {formatDate(d.created_at)}
                    </span>
                  </li>
                ))}
              </ul>
            )}
          </Card>

          <Card
            title="Versions"
            actions={
              <div className="flex flex-wrap items-center gap-2">
                <input
                  className={`${inputClass} w-72`}
                  placeholder="Base model (empty: the default)"
                  value={baseModel}
                  onChange={(e) => setBaseModel(e.target.value)}
                />
                <Button
                  variant="secondary"
                  disabled={busy || !latest}
                  title="Generates the benchmark with the base model, without training"
                  onClick={() => run(() => api.createDistillVersion({ train: false, base_model: baseModel }))}
                >
                  Try without training
                </Button>
                <Button
                  disabled={busy || !latest || latest.train === 0}
                  onClick={() => run(() => api.createDistillVersion({ train: true, base_model: baseModel }))}
                >
                  Train with {latest?.version ?? "the latest dataset"}
                </Button>
              </div>
            }
          >
            {data.versions.length === 0 ? (
              <p className="text-sm text-muted">
                No versions yet. The trainer runs on the host (<code>python trainer/trainer.py --serve</code>):
                it trains with MLX, generates the benchmark and myfactory-code checks it in the sandbox.
              </p>
            ) : (
              <div className="overflow-x-auto">
                <table className="w-full text-sm">
                  <thead className="text-left text-xs text-muted">
                    <tr>
                      <th className="pb-2 font-medium">Version</th>
                      <th className="pb-2 font-medium">Status</th>
                      <th className="pb-2 font-medium">Model</th>
                      <th className="pb-2 font-medium">Benchmark</th>
                      <th className="pb-2 font-medium">Created</th>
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
              Only activate a version if it beats the active one on the benchmark; a lower training loss
              does not count. Rolling back means activating another one: adapters are not deleted.
            </p>
          </Card>

          {data.jobs.length > 0 && (
            <Card title="Jobs">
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
