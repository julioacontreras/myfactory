// Settings: the project's AI settings and values (including secrets).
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
  summarize_file: "Summarize a file for the graph",
  commit_message: "Commit message",
  ticket_comment: "Jira comment",
  classify: "Classify a ticket or finding",
  code_low: "Code (low complexity)",
  code_medium: "Code (medium complexity)",
  code_high: "Code (high complexity)",
  review: "Review a diff",
  plan: "Plan",
  split_monolith: "Decide whether to split a monolith",
  extract_rules: "Extract rules: rules, decisions, flows and screens",
  extract_rules_light: "Extract rules: vocabulary, operations and repair",
  split_tables: "Database: owner of ambiguous tables",
  link_tables: "Database: linking legacy tables and columns",
  ship: "Complete the Dockerfiles (Ship)",
};

const LIMIT_LABEL: Record<string, string> = {
  tool_turns_per_attempt: "Tool turns per attempt",
  cycles_per_task: "Coder → verifier cycles per task",
  task_cost_usd: "Max cost per task (USD)",
  project_budget_usd: "Project budget (USD)",
  budget_warning_ratio: "Budget warning (ratio)",
  task_timeout_minutes: "Max time per task (min)",
  parallel_tasks: "Parallel tasks",
  allow_escalation: "Allow profile escalation",
};

/** Profiles from fastest to most capable (local is the Student); those added by the project go last. */
const PROFILE_ORDER = ["local", "fast", "standard", "deep"];
function sortProfiles<T>(entries: [string, T][]): [string, T][] {
  const rank = (n: string) => (PROFILE_ORDER.includes(n) ? PROFILE_ORDER.indexOf(n) : PROFILE_ORDER.length);
  return [...entries].sort(([a], [b]) => rank(a) - rank(b) || a.localeCompare(b));
}

/** What the user has changed compared to what was loaded. */
function diff(base: Settings, edited: Settings): Record<string, Record<string, unknown>> {
  const out: Record<string, Record<string, unknown>> = {};
  for (const section of ["profiles", "purposes", "limits"] as const) {
    for (const [k, v] of Object.entries(edited[section])) {
      if (JSON.stringify(base[section][k]) !== JSON.stringify(v)) (out[section] ??= {})[k] = v;
    }
  }
  return out;
}

/** Project overrides: the existing ones, with the new ones on top. */
function mergeOverrides(current: Record<string, unknown>, changes: Record<string, Record<string, unknown>>) {
  const out: Record<string, Record<string, unknown>> = {};
  for (const [section, entries] of Object.entries(current)) out[section] = { ...(entries as Record<string, unknown>) };
  for (const [section, entries] of Object.entries(changes)) out[section] = { ...out[section], ...entries };
  return out;
}

/** Actual spend against the budget: a ratio between 0 and 1 (0 if there is no budget). */
export function budgetRatio(spentUsd: number, budgetUsd: number): number {
  if (!(budgetUsd > 0)) return 0;
  return Math.min(1, Math.max(0, spentUsd / budgetUsd));
}

function UsageBar({ usage, budget, warnAt }: { usage: LlmUsage; budget: number; warnAt: number }) {
  const ratio = budgetRatio(usage.cost_usd, budget);
  const color = ratio >= 1 ? "bg-danger" : ratio >= warnAt ? "bg-warn" : "bg-primary";
  // With the subscription the cost is 0: what counts are the tokens. The
  // budget (in dollars) is only shown if there is API token spend.
  const paid = usage.cost_usd > 0;
  const services = usage.by_service
    .map((s) => `${s.service.replace("myfactory-", "")} ${formatTokens(s.tokens_read + s.tokens_written)}`)
    .join(" · ");
  return (
    <div className="rounded-lg border border-line bg-bg/40 p-4">
      <div className="flex flex-wrap items-baseline justify-between gap-2 text-sm">
        <span className="font-semibold">Project AI usage</span>
        <span className="tabular-nums">
          {formatTokenUse(usage) || "0 tokens"}
          {paid && (
            <span className="text-muted">
              {" "}
              · ${usage.cost_usd.toFixed(2)}
              {budget > 0 && ` of $${budget.toFixed(2)}`}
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
        {usage.calls} model calls{services && ` · tokens per service: ${services}`}. Read tokens include the
        cache.
        {paid && " Counts the spend of all services: once the budget is reached, none of them calls the model again."}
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

  if (!edited || !data) return <Card title="AI">{error ?? "Loading…"}</Card>;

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
    <Card title="AI" actions={<span className="text-xs text-muted">Only changes from the defaults are saved.</span>}>
      <form onSubmit={save} className="space-y-6">
        {usage && (
          <UsageBar
            usage={usage}
            budget={Number(edited.limits.project_budget_usd) || 0}
            warnAt={Number(edited.limits.budget_warning_ratio) || 0.8}
          />
        )}
        <div>
          <h3 className="mb-2 text-sm font-semibold">Profiles</h3>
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
          <h3 className="mb-2 text-sm font-semibold">Purposes</h3>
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
          <h3 className="mb-2 text-sm font-semibold">Limits</h3>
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
          <Button type="submit">Save</Button>
          {saved && <span className="text-sm text-ok">Saved</span>}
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
    if (!confirm(`Delete ${name}?`)) return;
    try {
      await api.deleteValue(projectId, name);
      await load();
    } catch (err) {
      setError((err as Error).message);
    }
  };

  return (
    <Card title="Project values">
      <table className="w-full text-left text-sm">
        <thead className="text-xs text-muted">
          <tr>
            <th className="py-2">Name</th>
            <th>Value</th>
            <th>Destination</th>
            <th>Environment</th>
            <th>Changed</th>
            <th />
          </tr>
        </thead>
        <tbody className="divide-y divide-line/60">
          {values.map((v) => (
            <tr key={v.name}>
              <td className="py-2 font-mono">{v.name}</td>
              <td className="max-w-xs truncate">
                {v.is_secret ? <span className="text-muted/60">•••••• (secret)</span> : v.value}
              </td>
              <td>{v.destination}</td>
              <td>{v.environment}</td>
              <td className="text-xs text-muted">{formatDate(v.updated_at)}</td>
              <td className="text-right">
                <Button variant="secondary" onClick={() => remove(v.name)}>
                  Delete
                </Button>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      <form onSubmit={save} className="mt-4 grid items-start gap-2 sm:grid-cols-[1fr_1.5fr_1fr_1fr_auto_auto]">
        <input className={inputClass} placeholder="NAME" value={form.name} onChange={(e) => setForm({ ...form, name: e.target.value })} />
        {/* Text area: an SSH key or the output of ssh-keyscan spans several lines.
            If it is a secret, the text is hidden while typing. */}
        <textarea
          className={`${inputClass} min-h-9 font-mono`}
          rows={form.value.includes("\n") ? 4 : 1}
          placeholder="Value"
          autoComplete="off"
          spellCheck={false}
          style={form.is_secret ? ({ WebkitTextSecurity: "disc" } as CSSProperties) : undefined}
          value={form.value}
          onChange={(e) => setForm({ ...form, value: e.target.value })}
        />
        <input className={inputClass} placeholder="Destination (github…)" value={form.destination} onChange={(e) => setForm({ ...form, destination: e.target.value })} />
        <input className={inputClass} placeholder="Environment" value={form.environment} onChange={(e) => setForm({ ...form, environment: e.target.value })} />
        <label className="flex items-center gap-1 text-sm">
          <input type="checkbox" checked={form.is_secret} onChange={(e) => setForm({ ...form, is_secret: e.target.checked })} />
          Secret
        </label>
        <Button type="submit" disabled={!form.name || !form.value}>
          Save
        </Button>
      </form>
      <p className="mt-2 text-xs text-muted">
        Secrets are encrypted on the server with the public key and their value is never shown again. These are
        project values: those with destination <code>deploy</code> are passed to all its modules on deployment. Variables
        for a single module go on its page (Environment variables) and take precedence over these.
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
      <PageHeader title="Settings" description="Project settings." />
      <div className="space-y-6">
        <LlmCard projectId={project.id} />
        <ValuesCard projectId={project.id} onValues={setValues} />
        <JiraCard projectId={project.id} values={values} />
        <p className="text-xs text-muted">
          Jira can also be configured in{" "}
          <Link to={`/p/${project.id}/code/ticket/settings`} className="text-link hover:underline">
            Code → Ticket → Settings
          </Link>
          , where you request changes with a prompt.
        </p>
      </div>
    </>
  );
}
