// Despliegue en el servidor del proyecto (una EC2 con Docker Compose) por SSH.
// Cada módulo se despliega por separado: su compose (con su base de datos),
// sus releases y su vuelta atrás. Muestra qué valores del servidor faltan y,
// por módulo, el botón Publish, el progreso y el último despliegue con su
// registro.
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
  queued: { label: "En cola", style: "bg-elevated text-muted" },
  running: { label: "Desplegando", style: "bg-violet/20 text-[#c4a1ff]" },
  succeeded: { label: "Desplegado", style: "bg-ok/15 text-ok" },
  failed: { label: "Falló", style: "bg-danger/15 text-danger" },
};

/** Valores que usa el despliegue: nombre, si es obligatorio, si debe ser secreto y qué es. */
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
    help: "IP o nombre público de la EC2",
  },
  {
    name: "DEPLOY_SSH_KEY",
    required: true,
    secret: true,
    help: "clave privada de SSH (secreto)",
  },
  {
    name: "DEPLOY_HOST_KEY",
    required: true,
    secret: false,
    help: "salida de ssh-keyscan <servidor>: verifica que te conectas a tu EC2",
  },
  {
    name: "DEPLOY_USER",
    required: false,
    secret: false,
    help: "usuario (por defecto ubuntu)",
  },
  {
    name: "DEPLOY_PORT",
    required: false,
    secret: false,
    help: "puerto de SSH (por defecto 22)",
  },
  {
    name: "DEPLOY_PATH",
    required: false,
    secret: false,
    help: "carpeta en el servidor (por defecto myfactory/<proyecto>)",
  },
  {
    name: "DEPLOY_DOMAIN",
    required: false,
    secret: false,
    help: "dominio público (pruebas.ejemplo.com): HTTPS con Let's Encrypt en 80/443",
  },
  {
    name: "DEPLOY_BASIC_AUTH",
    required: false,
    secret: true,
    help: "usuario:contraseña que pide el dominio (secreto)",
  },
];

/** Dirección pública de la aplicación: el dominio con HTTPS o el puerto 8080. */
export function publicUrl(
  domain: string | undefined,
  host: string | undefined,
): string | undefined {
  if (domain?.trim()) return `https://${domain.trim().toLowerCase()}`;
  if (host?.trim()) return `http://${host.trim()}:8080`;
  return undefined;
}

/** Release activa en el servidor: la del último despliegue que terminó bien
 *  (también si fue una vuelta atrás). `deploys` va del más reciente al más antiguo. */
export function currentRelease(deploys: Deploy[]): string {
  return deploys.find((d) => d.status === "succeeded")?.release ?? "";
}

/** Problema de un valor de despliegue ("" si está bien). */
export function deployValueProblem(
  def: (typeof DEPLOY_VALUES)[number],
  v: Value | undefined,
): string {
  if (!v) return def.required ? "falta" : "";
  if (def.secret && !v.is_secret) return "debe ser secreto";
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
  /** Hay ficheros de despliegue generados. */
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
  // Cada "Desplegar todo" hace que los módulos vuelvan a leer su despliegue.
  const [round, setRound] = useState(0);
  const [skipped, setSkipped] = useState<string[]>([]);
  const [startingAll, setStartingAll] = useState(false);
  const deployAll = async () => {
    if (
      !confirm(
        `¿Desplegar todos los módulos (commit actual de main) en ${host ?? "el servidor"}? Van uno detrás de otro: servicios, APIs y frontends.`,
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
    ? "Genera primero los ficheros de despliegue"
    : !ready
      ? "Faltan valores de despliegue en Settings"
      : undefined;

  return (
    <Card title="Desplegar en el servidor">
      <p className="text-sm text-muted">
        Cada módulo se despliega por separado en una EC2 con Docker y el plugin
        compose: sube el commit actual de main de ese módulo y lo arranca con{" "}
        <span className="font-mono">docker compose up -d --build</span>, con su
        propia base de datos si la tiene. Cada despliegue es una release nueva
        del módulo; si falla, la anterior sigue activa. La pasarela publica los
        frontends y las APIs en el puerto 8080 del servidor; con{" "}
        <span className="font-mono">DEPLOY_DOMAIN</span>, en ese dominio con
        HTTPS (y con usuario y contraseña si pones{" "}
        <span className="font-mono">DEPLOY_BASIC_AUTH</span>).
      </p>

      <div className="mt-4 flex flex-wrap items-center gap-3">
        <Button
          onClick={deployAll}
          disabled={startingAll || modules.length === 0 || !!disabledReason}
          title={disabledReason}
        >
          {startingAll ? "Encolando…" : "Desplegar todo"}
        </Button>
        {url && (
          <span className="text-sm text-muted">
            La aplicación:{" "}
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
            <li key={s}>No se despliega {s}</li>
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
        Variables de entorno: cada módulo recibe las compartidas del proyecto
        (destino <span className="font-mono">deploy</span>) y las suyas, en su
        página (Variables de entorno), que mandan. La clave de su base de datos
        es su variable <span className="font-mono">POSTGRES_PASSWORD</span>.
      </p>
      {!ready && (
        <p className="mt-3 text-sm">
          Añádelos en{" "}
          <Link to="../settings" className="text-link hover:underline">
            Settings → Valores del proyecto
          </Link>
          . El usuario de SSH debe poder usar Docker (grupo docker), y el
          security group debe abrir el puerto 22 a MyFactory y, a quien vaya a
          usar la aplicación, el 8080 o, con dominio, el 80 y el 443 (y el DNS
          del dominio debe apuntar a la EC2).
        </p>
      )}
      <ErrorText error={error} />

      {modules.length === 0 ? (
        <p className="mt-4 text-sm text-muted">Todavía no hay módulos.</p>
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

/** Despliegue de un módulo: Publish, progreso, último despliegue e historial. */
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
  /** Cambia con cada "Desplegar todo": vuelve a leer su despliegue. */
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
        `¿Desplegar ${module.name} (commit actual de main) en ${host ?? "el servidor"}?`,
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
        `¿Volver ${module.name} a la release ${d.release} (commit ${shortCommit(d.commit)})? Se reconstruye y arranca con sus variables de entonces.`,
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
              release activa <span className="font-mono">{active}</span>
            </span>
          )}
        </p>
        <Button
          onClick={publish}
          disabled={running || !!disabledReason}
          title={disabledReason}
        >
          {running ? "Desplegando…" : "Publish"}
        </Button>
      </div>
      <ErrorText error={error} />

      {running && (
        <ol className="mt-3 space-y-1 text-sm">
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
        <div className="mt-3 rounded-lg border border-line p-4 text-sm">
          <p>
            {latest.status === "succeeded"
              ? "Último despliegue"
              : "Último intento"}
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
              Vuelta a una release anterior.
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
              {latest.error || "El despliegue falló."}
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
                Ver el registro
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
            Historial de {module.name}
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
                      <span className="text-xs text-muted">(vuelta atrás)</span>
                    )}
                    {isActive && (
                      <span className="rounded bg-ok/15 px-1.5 py-0.5 text-xs font-medium text-ok">
                        activa
                      </span>
                    )}
                  </span>
                  {d.status === "succeeded" && !isActive && (
                    <Button
                      variant="secondary"
                      onClick={() => rollback(d)}
                      disabled={running}
                    >
                      Volver a esta
                    </Button>
                  )}
                </li>
              );
            })}
          </ul>
          <p className="mt-2 text-xs text-muted">
            Solo se puede volver a las 5 últimas releases del módulo: las demás
            se borran del servidor.
          </p>
        </details>
      )}
    </li>
  );
}
