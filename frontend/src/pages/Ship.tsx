// Ship: generates the deployment files of each module (a Dockerfile per
// module, Docker Compose, the NGINX gateway and the GitHub Actions
// workflow) and deploys to the project's server.
import { useCallback, useEffect, useMemo, useState } from "react";
import { Link, useOutletContext } from "react-router";

import { api, type ShipModule, type ShipRun } from "../api/client";
import { DeployCard } from "../components/DeployCard";
import { BackingBadges } from "../components/ModuleDocker";
import { PreviewPanel } from "../components/PreviewPanel";
import type { ProjectContext } from "../components/Layout";
import { Button, Card, ErrorText, PageHeader } from "../components/ui";
import { useSteps } from "../hooks/useSteps";
import { formatDate, formatTokenUse, shortCommit } from "../lib/format";
import { composeServices, projectSlug } from "../lib/docker";
import { MODULE_KIND_LABEL } from "../lib/report";

const ACTIVE = new Set(["queued", "running"]);
const STATUS: Record<string, { label: string; style: string }> = {
  queued: { label: "Queued", style: "bg-elevated text-muted" },
  running: { label: "Generating", style: "bg-violet/20 text-[#c4a1ff]" },
  succeeded: { label: "Done", style: "bg-ok/15 text-ok" },
  failed: { label: "Failed", style: "bg-danger/15 text-danger" },
};

function FileList({
  files,
  kept = false,
}: {
  files: string[];
  kept?: boolean;
}) {
  return (
    <ul className="space-y-0.5">
      {files.map((f) => (
        <li
          key={f}
          className={`font-mono text-xs ${kept ? "text-warn" : "text-fg/90"}`}
        >
          {f}
          {kept && (
            <span className="ml-2 font-sans text-muted">
              edited by hand: left untouched
            </span>
          )}
        </li>
      ))}
    </ul>
  );
}

function ModuleRow({ m }: { m: ShipModule }) {
  return (
    <li className="py-4">
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-mono font-medium">{m.name}/</span>
        <span className="rounded bg-elevated px-1.5 py-0.5 text-xs">
          {MODULE_KIND_LABEL[m.kind] ?? m.kind}
        </span>
        {m.skipped ? (
          <span className="rounded bg-warn/15 px-1.5 py-0.5 text-xs font-medium text-warn">
            No template
          </span>
        ) : (
          <>
            <span className="text-xs text-muted">
              {m.ecosystem}
              {m.framework && ` · ${m.framework}`} · port {m.port}
            </span>
            <span className="text-xs">
              {m.route ? (
                <>
                  Public at <span className="font-mono">{m.route}</span>
                </>
              ) : (
                <span className="text-muted">Internal network only</span>
              )}
            </span>
          </>
        )}
        {m.used_llm && (
          <span className="rounded bg-violet/20 px-1.5 py-0.5 text-xs font-medium text-[#c4a1ff]">
            Completed with AI
          </span>
        )}
        <BackingBadges backing={m.backing} />
      </div>
      {(m.files.length > 0 || m.kept.length > 0) && (
        <div className="mt-2">
          <FileList files={m.files} />
          <FileList files={m.kept} kept />
        </div>
      )}
      {m.warnings.length > 0 && (
        <ul className="mt-2 space-y-1">
          {m.warnings.map((w) => (
            <li
              key={w}
              className="rounded border border-warn/30 bg-warn/10 px-2 py-1 text-xs text-warn"
            >
              {w}
            </li>
          ))}
        </ul>
      )}
      {m.kind === "frontend" && m.module_id && (
        <PreviewPanel moduleId={m.module_id} />
      )}
    </li>
  );
}

export function Ship() {
  const { project, reload, modules } = useOutletContext<ProjectContext>();
  const [latest, setLatest] = useState<ShipRun | null>(null);
  const [error, setError] = useState<string | null>(null);
  const { steps } = useSteps(project.id);

  const load = useCallback(async () => {
    const { runs } = await api.listShips(project.id);
    setLatest(runs[0] ? await api.getShip(runs[0].id) : null);
  }, [project.id]);

  useEffect(() => {
    load().catch((e: Error) => setError(e.message));
  }, [load]);

  // Steps of the running job; reloads when it finishes.
  const progress = useMemo(
    () =>
      latest
        ? steps
            .filter((s) => s.job_id === latest.id)
            .sort((a, b) => a.id - b.id)
        : [],
    [steps, latest],
  );
  const finished = progress.some((s) => s.action === "ship.finish");
  useEffect(() => {
    if (finished && latest && ACTIVE.has(latest.status)) {
      load()
        .then(reload)
        .catch((e: Error) => setError(e.message));
    }
  }, [finished, latest, load, reload]);

  const running = latest !== null && ACTIVE.has(latest.status) && !finished;
  const status = latest ? STATUS[latest.status] : null;

  const generate = async () => {
    setError(null);
    try {
      setLatest(await api.startShip(project.id));
    } catch (e) {
      setError((e as Error).message);
    }
  };

  return (
    <>
      <PageHeader
        title="Ship"
        description="Deployment files for each module (Dockerfile, Docker Compose, NGINX and GitHub Actions) and deployment to your server."
      />
      <div className="space-y-6">
        <Card
          title="Deployment files"
          actions={
            <div className="flex items-center gap-3">
              {status && (
                <span
                  className={`rounded px-1.5 py-0.5 text-xs font-medium ${status.style}`}
                >
                  {status.label}
                </span>
              )}
              <Button
                onClick={generate}
                disabled={running || modules.length === 0}
              >
                {running
                  ? "Generating…"
                  : latest
                    ? "Generate again"
                    : "Generate"}
              </Button>
            </div>
          }
        >
          <p className="text-sm text-muted">
            Each module gets a Dockerfile based on its kind and ecosystem: a
            frontend is built and served by NGINX; an API and an internal
            service start their server. A Docker Compose puts all modules
            behind a gateway that publishes the frontends and the APIs;
            internal services stay on the internal network. If you edit a
            generated file and delete its first line, it is no longer touched.
          </p>
          {modules.length === 0 && (
            <p className="mt-3 text-sm">
              The project has no modules.{" "}
              <Link to="../modules" className="text-link hover:underline">
                Create one
              </Link>{" "}
              first.
            </p>
          )}
          <ErrorText error={error} />
          {latest?.status === "failed" && (
            <p className="mt-3 rounded-lg border border-danger/40 bg-danger/10 px-3 py-2 text-sm text-danger">
              {latest.error || "Generation failed."}
            </p>
          )}
          {running && (
            <ol className="mt-4 space-y-1 text-sm">
              {progress.length === 0 && (
                <li className="text-muted">Queued…</li>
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
        </Card>

        {latest?.status === "succeeded" && (
          <>
            <Card
              title="Modules"
              actions={
                <span className="text-xs text-muted">
                  {formatDate(latest.finished_at)} · commit{" "}
                  <span className="font-mono">
                    {shortCommit(latest.commit)}
                  </span>
                  {formatTokenUse(latest) && ` · ${formatTokenUse(latest)}`} ·{" "}
                  <Link to="../code" className="text-link hover:underline">
                    view in Code
                  </Link>
                </span>
              }
            >
              <ul className="divide-y divide-line/60">
                {latest.modules.map((m) => (
                  <ModuleRow key={m.module_id || m.name} m={m} />
                ))}
              </ul>
            </Card>
            <Card title="Project Docker Compose">
              {latest.files.length === 0 ? (
                <p className="text-sm text-muted">
                  No module has a template: there is no Compose or workflow.
                </p>
              ) : (
                <>
                  <p className="text-sm text-muted">
                    <span className="font-mono">deploy/compose.yaml</span> combines
                    the <span className="font-mono">compose.yaml</span> of each
                    module (with its own backing services) and the
                    gateway, on the shared network{" "}
                    <span className="font-mono">
                      {projectSlug(project.name)}-net
                    </span>
                    .
                  </p>
                  <table className="mt-3 w-full text-left text-sm">
                    <thead className="text-xs text-muted">
                      <tr>
                        <th className="py-1">Service</th>
                        <th>Image</th>
                        <th>From</th>
                        <th>Detail</th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-line/60">
                      {composeServices(
                        projectSlug(project.name),
                        latest.modules,
                      ).map((c) => (
                        <tr key={c.service}>
                          <td
                            className={`py-1 font-mono ${c.role === "apoyo" ? "pl-4 text-muted" : ""}`}
                          >
                            {c.service}
                          </td>
                          <td className="font-mono text-xs">{c.image}</td>
                          <td className="text-xs">{c.module || "project"}</td>
                          <td className="text-xs text-muted">{c.detail}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                  <div className="mt-3">
                    <FileList files={latest.files} />
                  </div>
                  <p className="mt-3 text-xs text-muted">
                    To try it all locally, from the repository root:
                    once{" "}
                    <span className="font-mono">
                      docker network create {projectSlug(project.name)}-net
                    </span>
                    , then{" "}
                    <span className="font-mono">
                      docker compose -f deploy/compose.yaml up --build
                    </span>
                    ; open{" "}
                    <span className="font-mono">http://localhost:8080</span>.
                  </p>
                </>
              )}
            </Card>
          </>
        )}

        <DeployCard
          projectId={project.id}
          modules={modules}
          steps={steps}
          canDeploy={latest?.status === "succeeded" && latest.files.length > 0}
        />
      </div>
    </>
  );
}
