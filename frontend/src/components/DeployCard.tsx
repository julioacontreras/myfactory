// Despliegue en el servidor del proyecto (una EC2 con Docker Compose) por SSH.
// Muestra qué valores faltan, el botón Publish, el progreso y el último
// despliegue con su registro.
import { useCallback, useEffect, useMemo, useState } from "react";
import { Link } from "react-router";

import { api, type Deploy, type Step, type Value } from "../api/client";
import { formatDate, shortCommit } from "../lib/format";
import { Button, Card, ErrorText } from "./ui";

const ACTIVE = new Set(["queued", "running"]);
const STATUS: Record<string, { label: string; style: string }> = {
  queued: { label: "En cola", style: "bg-elevated text-muted" },
  running: { label: "Desplegando", style: "bg-violet/20 text-[#c4a1ff]" },
  succeeded: { label: "Desplegado", style: "bg-ok/15 text-ok" },
  failed: { label: "Falló", style: "bg-danger/15 text-danger" },
};

/** Valores que usa el despliegue: nombre, si es obligatorio, si debe ser secreto y qué es. */
export const DEPLOY_VALUES: { name: string; required: boolean; secret: boolean; help: string }[] = [
  { name: "DEPLOY_HOST", required: true, secret: false, help: "IP o nombre público de la EC2" },
  { name: "DEPLOY_SSH_KEY", required: true, secret: true, help: "clave privada de SSH (secreto)" },
  {
    name: "DEPLOY_HOST_KEY",
    required: true,
    secret: false,
    help: "salida de ssh-keyscan <servidor>: verifica que te conectas a tu EC2",
  },
  { name: "DEPLOY_USER", required: false, secret: false, help: "usuario (por defecto ubuntu)" },
  { name: "DEPLOY_PORT", required: false, secret: false, help: "puerto de SSH (por defecto 22)" },
  { name: "DEPLOY_PATH", required: false, secret: false, help: "carpeta en el servidor (por defecto myfactory/<proyecto>)" },
];

/** Problema de un valor de despliegue ("" si está bien). */
export function deployValueProblem(def: (typeof DEPLOY_VALUES)[number], v: Value | undefined): string {
  if (!v) return def.required ? "falta" : "";
  if (def.secret && !v.is_secret) return "debe ser secreto";
  return "";
}

export function DeployCard({
  projectId,
  steps,
  canDeploy,
}: {
  projectId: string;
  steps: Step[];
  /** Hay ficheros de despliegue generados. */
  canDeploy: boolean;
}) {
  const [values, setValues] = useState<Value[]>([]);
  const [latest, setLatest] = useState<Deploy | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    const [vals, { deploys }] = await Promise.all([api.listValues(projectId), api.listDeploys(projectId)]);
    setValues(vals);
    setLatest(deploys[0] ? await api.getDeploy(deploys[0].id) : null);
  }, [projectId]);

  useEffect(() => {
    load().catch((e: Error) => setError(e.message));
  }, [load]);

  const progress = useMemo(
    () => (latest ? steps.filter((s) => s.job_id === latest.id).sort((a, b) => a.id - b.id) : []),
    [steps, latest],
  );
  const finished = progress.some((s) => s.action === "deploy.finish");
  useEffect(() => {
    if (finished && latest && ACTIVE.has(latest.status)) load().catch((e: Error) => setError(e.message));
  }, [finished, latest, load]);

  const byName = new Map(values.map((v) => [v.name, v]));
  const problems = DEPLOY_VALUES.map((d) => ({ ...d, problem: deployValueProblem(d, byName.get(d.name)) }));
  const ready = problems.every((p) => !p.problem);
  const running = latest !== null && ACTIVE.has(latest.status) && !finished;
  const host = byName.get("DEPLOY_HOST")?.value;

  const publish = async () => {
    if (!confirm(`¿Desplegar el commit actual de main en ${host ?? "el servidor"}?`)) return;
    setError(null);
    try {
      setLatest(await api.startDeploy(projectId));
    } catch (e) {
      setError((e as Error).message);
    }
  };

  const status = latest ? STATUS[latest.status] : null;
  const disabledReason = !canDeploy
    ? "Genera primero los ficheros de despliegue"
    : !ready
      ? "Faltan valores de despliegue en Settings"
      : undefined;

  return (
    <Card
      title="Desplegar en el servidor"
      actions={
        <div className="flex items-center gap-3">
          {status && <span className={`rounded px-1.5 py-0.5 text-xs font-medium ${status.style}`}>{status.label}</span>}
          <Button onClick={publish} disabled={running || !!disabledReason} title={disabledReason}>
            {running ? "Desplegando…" : "Publish"}
          </Button>
        </div>
      }
    >
      <p className="text-sm text-muted">
        Sube el commit actual de main a una EC2 con Docker y el plugin compose, y lo arranca con{" "}
        <span className="font-mono">docker compose up -d --build</span>. Cada despliegue es una release nueva; si
        falla, la anterior sigue activa. La aplicación queda en el puerto 8080 del servidor.
      </p>

      <ul className="mt-4 space-y-1 text-sm">
        {problems.map((p) => (
          <li key={p.name} className="flex flex-wrap items-baseline gap-2">
            <span
              className={`inline-block h-2 w-2 rounded-full ${p.problem ? (p.required ? "bg-danger" : "bg-warn") : byName.has(p.name) ? "bg-ok" : "bg-muted/40"}`}
            />
            <span className="font-mono">{p.name}</span>
            <span className="text-xs text-muted">{p.help}</span>
            {p.problem && <span className="text-xs text-danger">{p.problem}</span>}
          </li>
        ))}
      </ul>
      {!ready && (
        <p className="mt-3 text-sm">
          Añádelos en{" "}
          <Link to="../settings" className="text-link hover:underline">
            Settings → Valores del proyecto
          </Link>
          . El usuario de SSH debe poder usar Docker (grupo docker), y el security group debe abrir el puerto 22 a
          MyFactory y el 8080 a quien vaya a usar la aplicación.
        </p>
      )}
      <ErrorText error={error} />

      {running && (
        <ol className="mt-4 space-y-1 text-sm">
          {progress.length === 0 && <li className="text-muted">En cola…</li>}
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
        <div className="mt-4 rounded-lg border border-line p-4 text-sm">
          <p>
            {latest.status === "succeeded" ? "Último despliegue" : "Último intento"}:{" "}
            {formatDate(latest.finished_at ?? latest.created_at)}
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
          {latest.status === "failed" && (
            <p className="mt-2 rounded-lg border border-danger/40 bg-danger/10 px-3 py-2 text-danger">
              {latest.error || "El despliegue falló."}
            </p>
          )}
          {latest.warnings.length > 0 && (
            <ul className="mt-2 space-y-1">
              {latest.warnings.map((w) => (
                <li key={w} className="rounded border border-warn/30 bg-warn/10 px-2 py-1 text-xs text-warn">
                  {w}
                </li>
              ))}
            </ul>
          )}
          {latest.log && (
            <details className="mt-2">
              <summary className="cursor-pointer text-xs text-link">Ver el registro</summary>
              <pre className="mt-2 max-h-96 overflow-auto rounded-lg border border-line bg-bg p-3 font-mono text-xs leading-relaxed text-fg/90">
                {latest.log}
              </pre>
            </details>
          )}
        </div>
      )}
    </Card>
  );
}
