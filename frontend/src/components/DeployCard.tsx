// Deployment to the project's server (an EC2 with Docker Compose) over SSH.
// Each module is deployed separately: its compose (with its database),
// its releases and its rollback. Shows which server values are missing and,
// per module, the Publish button, the progress and the last deployment with its
// log.
import { useCallback, useEffect, useMemo, useState } from "react";
import { Link } from "react-router";

import {
  api,
  type Deploy,
  type Module,
  type Step,
  type Value,
} from "../api/client";
import { formatDate, shortCommit } from "../lib/format";
import { Button, Card, ErrorText } from "./ui";

const ACTIVE = new Set(["queued", "running"]);
const STATUS: Record<string, { label: string; style: string }> = {
  queued: { label: "Queued", style: "bg-elevated text-muted" },
  running: { label: "Deploying", style: "bg-violet/20 text-[#c4a1ff]" },
  succeeded: { label: "Deployed", style: "bg-ok/15 text-ok" },
  failed: { label: "Failed", style: "bg-danger/15 text-danger" },
};

/** Values used by the deployment: name, whether it is required, whether it must be secret and what it is. */
export const DEPLOY_VALUES: {
  name: string;
  required: boolean;
  secret: boolean;
  help: string;
}[] = [
  {
    name: "DEPLOY_HOST",
    required: true,
    secret: false,
    help: "public IP or name of the EC2",
  },
  {
    name: "DEPLOY_SSH_KEY",
    required: true,
    secret: true,
    help: "SSH private key (secret)",
  },
  {
    name: "DEPLOY_HOST_KEY",
    required: true,
    secret: false,
    help: "output of ssh-keyscan <server>: verifies that you connect to your EC2",
  },
  {
    name: "DEPLOY_USER",
    required: false,
    secret: false,
    help: "user (default ubuntu)",
  },
  {
    name: "DEPLOY_PORT",
    required: false,
    secret: false,
    help: "SSH port (default 22)",
  },
  {
    name: "DEPLOY_PATH",
    required: false,
    secret: false,
    help: "folder on the server (default myfactory/<project>)",
  },
  {
    name: "DEPLOY_DOMAIN",
    required: false,
    secret: false,
    help: "public domain (test.example.com): HTTPS with Let's Encrypt on 80/443",
  },
  {
    name: "DEPLOY_BASIC_AUTH",
    required: false,
    secret: true,
    help: "user:password the domain asks for (secret)",
  },
];

/** Public address of the application: the domain with HTTPS or port 8080. */
export function publicUrl(
  domain: string | undefined,
  host: string | undefined,
): string | undefined {
  if (domain?.trim()) return `https://${domain.trim().toLowerCase()}`;
  if (host?.trim()) return `http://${host.trim()}:8080`;
  return undefined;
}

/** Active release on the server: the one from the last deployment that succeeded
 *  (also if it was a rollback). `deploys` goes from newest to oldest. */
export function currentRelease(deploys: Deploy[]): string {
  return deploys.find((d) => d.status === "succeeded")?.release ?? "";
}

/** Problem with a deployment value ("" if it is fine). */
export function deployValueProblem(
  def: (typeof DEPLOY_VALUES)[number],
  v: Value | undefined,
): string {
  if (!v) return def.required ? "missing" : "";
  if (def.secret && !v.is_secret) return "must be secret";
  return "";
}

export function DeployCard({
  projectId,
  modules,
  steps,
  canDeploy,
}: {
  projectId: string;
  modules: Module[];
  steps: Step[];
  /** Deployment files have been generated. */
  canDeploy: boolean;
}) {
  const [values, setValues] = useState<Value[]>([]);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    api
      .listValues(projectId)
      .then(setValues)
      .catch((e: Error) => setError(e.message));
  }, [projectId]);

  const byName = new Map(values.map((v) => [v.name, v]));
  const problems = DEPLOY_VALUES.map((d) => ({
    ...d,
    problem: deployValueProblem(d, byName.get(d.name)),
  }));
  const ready = problems.every((p) => !p.problem);
  const host = byName.get("DEPLOY_HOST")?.value ?? undefined;
  const url = publicUrl(byName.get("DEPLOY_DOMAIN")?.value ?? undefined, host);
  // Each "Deploy all" makes the modules reload their deployment.
  const [round, setRound] = useState(0);
  const [skipped, setSkipped] = useState<string[]>([]);
  const [startingAll, setStartingAll] = useState(false);
  const deployAll = async () => {
    if (
      !confirm(
        `Deploy all modules (current main commit) to ${host ?? "the server"}? They go one after another: services, APIs and frontends.`,
      )
    )
      return;
    setError(null);
    setStartingAll(true);
    try {
      const r = await api.startDeployAll(projectId);
      setSkipped(r.skipped);
      setRound((n) => n + 1);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setStartingAll(false);
    }
  };
  const disabledReason = !canDeploy
    ? "Generate the deployment files first"
    : !ready
      ? "Deployment values are missing in Settings"
      : undefined;

  return (
    <Card title="Deploy to the server">
      <p className="text-sm text-muted">
        Each module is deployed separately to an EC2 with Docker and the compose
        plugin: it uploads that module's current main commit and starts it with{" "}
        <span className="font-mono">docker compose up -d --build</span>, with its
        own database if it has one. Each deployment is a new release of the
        module; if it fails, the previous one stays active. The gateway publishes the
        frontends and APIs on port 8080 of the server; with{" "}
        <span className="font-mono">DEPLOY_DOMAIN</span>, on that domain with
        HTTPS (and with user and password if you set{" "}
        <span className="font-mono">DEPLOY_BASIC_AUTH</span>).
      </p>

      <div className="mt-4 flex flex-wrap items-center gap-3">
        <Button
          onClick={deployAll}
          disabled={startingAll || modules.length === 0 || !!disabledReason}
          title={disabledReason}
        >
          {startingAll ? "Queuing…" : "Deploy all"}
        </Button>
        {url && (
          <span className="text-sm text-muted">
            The application:{" "}
            <a
              href={url}
              target="_blank"
              rel="noreferrer"
              className="font-mono text-link hover:underline"
            >
              {url}
            </a>
          </span>
        )}
      </div>
      {skipped.length > 0 && (
        <ul className="mt-2 space-y-0.5 text-xs text-warn">
          {skipped.map((s) => (
            <li key={s}>Not deployed: {s}</li>
          ))}
        </ul>
      )}

      <ul className="mt-4 space-y-1 text-sm">
        {problems.map((p) => (
          <li key={p.name} className="flex flex-wrap items-baseline gap-2">
            <span
              className={`inline-block h-2 w-2 rounded-full ${p.problem ? (p.required ? "bg-danger" : "bg-warn") : byName.has(p.name) ? "bg-ok" : "bg-muted/40"}`}
            />
            <span className="font-mono">{p.name}</span>
            <span className="text-xs text-muted">{p.help}</span>
            {p.problem && (
              <span className="text-xs text-danger">{p.problem}</span>
            )}
          </li>
        ))}
      </ul>
      <p className="mt-3 text-xs text-muted">
        Environment variables: each module gets the project's shared ones
        (target <span className="font-mono">deploy</span>) and its own, on its
        page (Environment variables), which take precedence. Its database password
        is its <span className="font-mono">POSTGRES_PASSWORD</span> variable.
      </p>
      {!ready && (
        <p className="mt-3 text-sm">
          Add them in{" "}
          <Link to="../settings" className="text-link hover:underline">
            Settings → Project values
          </Link>
          . The SSH user must be able to use Docker (docker group), and the
          security group must open port 22 to MyFactory and, to whoever will
          use the application, 8080 or, with a domain, 80 and 443 (and the
          domain's DNS must point to the EC2).
        </p>
      )}
      <ErrorText error={error} />

      {modules.length === 0 ? (
        <p className="mt-4 text-sm text-muted">No modules yet.</p>
      ) : (
        <ul className="mt-4 divide-y divide-line/60 border-t border-line/60">
          {modules.map((m) => (
            <ModuleDeploy
              key={m.id}
              module={m}
              steps={steps}
              host={host}
              disabledReason={disabledReason}
              round={round}
            />
          ))}
        </ul>
      )}
    </Card>
  );
}

/** Deployment of a module: Publish, progress, last deployment and history. */
function ModuleDeploy({
  module,
  steps,
  host,
  disabledReason,
  round,
}: {
  module: Module;
  steps: Step[];
  host?: string;
  disabledReason?: string;
  /** Changes with each "Deploy all": reloads its deployment. */
  round: number;
}) {
  const [deploys, setDeploys] = useState<Deploy[]>([]);
  const [latest, setLatest] = useState<Deploy | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    const { deploys } = await api.listModuleDeploys(module.id);
    setDeploys(deploys);
    setLatest(deploys[0] ? await api.getDeploy(deploys[0].id) : null);
  }, [module.id, round]);
  useEffect(() => {
    load().catch((e: Error) => setError(e.message));
  }, [load]);

  const progress = useMemo(
    () =>
      latest
        ? steps
            .filter((s) => s.job_id === latest.id)
            .sort((a, b) => a.id - b.id)
        : [],
    [steps, latest],
  );
  const finished = progress.some((s) => s.action === "deploy.finish");
  useEffect(() => {
    if (finished && latest && ACTIVE.has(latest.status))
      load().catch((e: Error) => setError(e.message));
  }, [finished, latest, load]);

  const running = latest !== null && ACTIVE.has(latest.status) && !finished;
  const active = currentRelease(deploys);
  const status = latest ? STATUS[latest.status] : null;

  const publish = async () => {
    if (
      !confirm(
        `Deploy ${module.name} (current main commit) to ${host ?? "the server"}?`,
      )
    )
      return;
    setError(null);
    try {
      setLatest(await api.startDeploy(module.id));
    } catch (e) {
      setError((e as Error).message);
    }
  };
  const rollback = async (d: Deploy) => {
    if (
      !confirm(
        `Roll ${module.name} back to release ${d.release} (commit ${shortCommit(d.commit)})? It is rebuilt and started with the variables it had then.`,
      )
    )
      return;
    setError(null);
    try {
      setLatest(await api.rollbackDeploy(d.id));
    } catch (e) {
      setError((e as Error).message);
    }
  };

  return (
    <li className="py-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p className="text-sm">
          <span className="font-mono font-semibold">{module.name}/</span>
          {status && (
            <span
              className={`ml-2 rounded px-1.5 py-0.5 text-xs font-medium ${status.style}`}
            >
              {status.label}
            </span>
          )}
          {active && (
            <span className="ml-2 text-xs text-muted">
              active release <span className="font-mono">{active}</span>
            </span>
          )}
        </p>
        <Button
          onClick={publish}
          disabled={running || !!disabledReason}
          title={disabledReason}
        >
          {running ? "Deploying…" : "Publish"}
        </Button>
      </div>
      <ErrorText error={error} />

      {running && (
        <ol className="mt-3 space-y-1 text-sm">
          {progress.length === 0 && <li className="text-muted">Queued…</li>}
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

      {latest && !running && (
        <div className="mt-3 rounded-lg border border-line p-4 text-sm">
          <p>
            {latest.status === "succeeded"
              ? "Last deployment"
              : "Last attempt"}
            : {formatDate(latest.finished_at ?? latest.created_at)}
            {latest.host && (
              <>
                {" · "}
                <span className="font-mono">{latest.host}</span>
              </>
            )}
            {latest.commit && (
              <>
                {" · commit "}
                <span className="font-mono">{shortCommit(latest.commit)}</span>
              </>
            )}
          </p>
          {latest.status === "succeeded" && latest.host && (
            <p className="mt-1">
              <a
                href={`http://${latest.host}:8080/`}
                target="_blank"
                rel="noreferrer"
                className="text-link hover:underline"
              >
                http://{latest.host}:8080/
              </a>
            </p>
          )}
          {latest.rollback_of && (
            <p className="mt-1 text-xs text-muted">
              Rollback to an earlier release.
            </p>
          )}
          {latest.env.length > 0 && (
            <p className="mt-2 text-xs text-muted">
              Variables:{" "}
              <span className="font-mono">
                {latest.env.flatMap((e) => e.names).join(", ")}
              </span>
            </p>
          )}
          {latest.status === "failed" && (
            <p className="mt-2 rounded-lg border border-danger/40 bg-danger/10 px-3 py-2 text-danger">
              {latest.error || "The deployment failed."}
            </p>
          )}
          {latest.warnings.length > 0 && (
            <ul className="mt-2 space-y-1">
              {latest.warnings.map((w) => (
                <li
                  key={w}
                  className="rounded border border-warn/30 bg-warn/10 px-2 py-1 text-xs text-warn"
                >
                  {w}
                </li>
              ))}
            </ul>
          )}
          {latest.log && (
            <details className="mt-2">
              <summary className="cursor-pointer text-xs text-link">
                Show the log
              </summary>
              <pre className="mt-2 max-h-96 overflow-auto rounded-lg border border-line bg-bg p-3 font-mono text-xs leading-relaxed text-fg/90">
                {latest.log}
              </pre>
            </details>
          )}
        </div>
      )}

      {deploys.length > 1 && (
        <details className="mt-3">
          <summary className="cursor-pointer text-sm text-link">
            History of {module.name}
          </summary>
          <ul className="mt-2 divide-y divide-line/60 text-sm">
            {deploys.slice(0, 10).map((d) => {
              const st = STATUS[d.status];
              const isActive = d.status === "succeeded" && d.release === active;
              return (
                <li
                  key={d.id}
                  className="flex flex-wrap items-center justify-between gap-2 py-2"
                >
                  <span className="flex flex-wrap items-center gap-2">
                    {st && (
                      <span
                        className={`rounded px-1.5 py-0.5 text-xs font-medium ${st.style}`}
                      >
                        {st.label}
                      </span>
                    )}
                    <span className="text-xs text-muted">
                      {formatDate(d.finished_at ?? d.created_at)}
                    </span>
                    {d.release && (
                      <span className="font-mono text-xs">{d.release}</span>
                    )}
                    {d.rollback_of && (
                      <span className="text-xs text-muted">(rollback)</span>
                    )}
                    {isActive && (
                      <span className="rounded bg-ok/15 px-1.5 py-0.5 text-xs font-medium text-ok">
                        active
                      </span>
                    )}
                  </span>
                  {d.status === "succeeded" && !isActive && (
                    <Button
                      variant="secondary"
                      onClick={() => rollback(d)}
                      disabled={running}
                    >
                      Roll back to this
                    </Button>
                  )}
                </li>
              );
            })}
          </ul>
          <p className="mt-2 text-xs text-muted">
            You can only roll back to the module's last 5 releases: the rest
            are deleted from the server.
          </p>
        </details>
      )}
    </li>
  );
}
