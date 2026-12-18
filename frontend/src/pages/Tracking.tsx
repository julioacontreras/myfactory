// Tracking: the project's history, live, with rollback to an earlier commit.
import { useMemo, useState } from "react";
import { useOutletContext } from "react-router";

import { api, type Step } from "../api/client";
import type { ProjectContext } from "../components/Layout";
import { Button, Card, ErrorText, PageHeader } from "../components/ui";
import { useSteps } from "../hooks/useSteps";
import { formatSpan } from "../lib/timings";
import { formatDate, formatTokenUse, shortCommit, stepTokens, STATUS_LABEL, STATUS_STYLE, stepDurations } from "../lib/format";

/** Steps that leave main at a commit you can go back to. */
const HEAD_ACTIONS = new Set(["workspace.import", "workspace.integrate", "workspace.rollback"]);

export function Tracking() {
  const { project, reload, modules, module } = useOutletContext<ProjectContext>();
  const { steps: all, live, error, hasMore, loadMore } = useSteps(project.id);
  // The whole project, or only the steps of the selected module.
  const [onlyModule, setOnlyModule] = useState(false);
  const steps = onlyModule && module ? all.filter((s) => s.module_id === module.id) : all;
  // Over all loaded steps: the start of a job may not belong to the module.
  const durations = useMemo(() => stepDurations(all), [all]);
  const moduleName = (id?: string | null) => modules.find((m) => m.id === id)?.name;
  const [actionError, setActionError] = useState<string | null>(null);

  const rollback = async (step: Step) => {
    if (!step.commit) return;
    const reason = prompt(`Go back to commit ${shortCommit(step.commit)}. Reason:`);
    if (reason === null) return;
    setActionError(null);
    try {
      await api.rollback(project.id, step.commit, reason);
      await reload();
    } catch (e) {
      setActionError((e as Error).message);
    }
  };

  return (
    <>
      <PageHeader title="Tracking" description="Everything that has happened in the project." />
      <Card
        actions={
          <div className="flex items-center gap-4">
            {module && (
              <label className="flex items-center gap-2 text-xs text-muted">
                <input type="checkbox" checked={onlyModule} onChange={(e) => setOnlyModule(e.target.checked)} />
                Only module {module.name}
              </label>
            )}
            <span className={`flex items-center gap-2 text-xs ${live ? "text-ok" : "text-muted"}`}>
              <span className={`h-2 w-2 rounded-full ${live ? "bg-ok" : "bg-muted/50"}`} />
              {live ? "Live" : "Reconnecting…"}
            </span>
          </div>
        }
      >
        <ErrorText error={error ?? actionError} />
        {steps.length === 0 ? (
          <p className="text-sm text-muted">No steps yet.</p>
        ) : (
          <ol className="divide-y divide-line/60">
            {steps.map((s) => (
              <li key={s.id} className="flex items-start justify-between gap-4 py-3">
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className={`rounded px-1.5 py-0.5 text-xs font-medium ${STATUS_STYLE[s.status] ?? ""}`}>
                      {STATUS_LABEL[s.status] ?? s.status}
                    </span>
                    <span className="font-mono text-xs text-muted">{s.action}</span>
                    <span className="text-xs text-muted/70">{s.service}</span>
                    {moduleName(s.module_id) && (
                      <span className="rounded bg-elevated px-1.5 py-0.5 font-mono text-xs">{moduleName(s.module_id)}</span>
                    )}
                  </div>
                  <p className="mt-1 text-sm">{s.message}</p>
                  <p className="mt-0.5 text-xs text-muted">
                    {formatDate(s.occurred_at)}
                    {s.commit && (
                      <>
                        {" · "}
                        <span className="font-mono">{shortCommit(s.commit)}</span>
                      </>
                    )}
                    {durations.has(s.id) && ` · Duration: ${formatSpan(durations.get(s.id)! / 1000)}`}
                    {s.llm_usage && ` · ${s.llm_usage.model} · ${formatTokenUse(stepTokens(s.llm_usage)) || "0 tokens"}`}
                  </p>
                </div>
                {s.commit &&
                  s.status === "succeeded" &&
                  HEAD_ACTIONS.has(s.action) &&
                  s.commit !== project.head_commit && (
                    <Button variant="secondary" onClick={() => rollback(s)}>
                      Go back here
                    </Button>
                  )}
              </li>
            ))}
          </ol>
        )}
        {hasMore && (
          <div className="mt-4 text-center">
            <Button variant="secondary" onClick={() => void loadMore()}>
              Load more
            </Button>
          </div>
        )}
      </Card>
    </>
  );
}
