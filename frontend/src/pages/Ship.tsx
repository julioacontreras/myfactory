// Ship: genera los ficheros de despliegue de cada módulo (Dockerfile por
// módulo, Docker Compose, la pasarela de NGINX y el workflow de GitHub
// Actions) y despliega en el servidor del proyecto.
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
  queued: { label: "En cola", style: "bg-elevated text-muted" },
  running: { label: "Generando", style: "bg-violet/20 text-[#c4a1ff]" },
  succeeded: { label: "Listo", style: "bg-ok/15 text-ok" },
  failed: { label: "Falló", style: "bg-danger/15 text-danger" },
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
              editado a mano: no se toca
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
            Sin plantilla
          </span>
        ) : (
          <>
            <span className="text-xs text-muted">
              {m.ecosystem}
              {m.framework && ` · ${m.framework}`} · puerto {m.port}
            </span>
            <span className="text-xs">
              {m.route ? (
                <>
                  Público en <span className="font-mono">{m.route}</span>
                </>
              ) : (
                <span className="text-muted">Solo red interna</span>
              )}
            </span>
          </>
        )}
        {m.used_llm && (
          <span className="rounded bg-violet/20 px-1.5 py-0.5 text-xs font-medium text-[#c4a1ff]">
            Completado con IA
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

  // Pasos de la ejecución en curso; al terminar se recarga.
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
        description="Ficheros de despliegue de cada módulo (Dockerfile, Docker Compose, NGINX y GitHub Actions) y despliegue en tu servidor."
      />
      <div className="space-y-6">
        <Card
          title="Ficheros de despliegue"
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
                  ? "Generando…"
                  : latest
                    ? "Generar de nuevo"
                    : "Generar"}
              </Button>
            </div>
          }
        >
          <p className="text-sm text-muted">
            Cada módulo recibe un Dockerfile según su tipo y su ecosistema: un
            frontend se compila y lo sirve NGINX; una API y un servicio interno
            arrancan su servidor. Un Docker Compose junta todos los módulos
            detrás de una pasarela que publica los frontends y las APIs; los
            servicios internos quedan en la red interna. Si editas un fichero
            generado y borras su primera línea, no se vuelve a tocar.
          </p>
          {modules.length === 0 && (
            <p className="mt-3 text-sm">
              El proyecto no tiene módulos.{" "}
              <Link to="../modules" className="text-link hover:underline">
                Crea uno
              </Link>{" "}
              primero.
            </p>
          )}
          <ErrorText error={error} />
          {latest?.status === "failed" && (
            <p className="mt-3 rounded-lg border border-danger/40 bg-danger/10 px-3 py-2 text-sm text-danger">
              {latest.error || "La generación falló."}
            </p>
          )}
          {running && (
            <ol className="mt-4 space-y-1 text-sm">
              {progress.length === 0 && (
                <li className="text-muted">En cola…</li>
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
              title="Módulos"
              actions={
                <span className="text-xs text-muted">
                  {formatDate(latest.finished_at)} · commit{" "}
                  <span className="font-mono">
                    {shortCommit(latest.commit)}
                  </span>
                  {formatTokenUse(latest) && ` · ${formatTokenUse(latest)}`} ·{" "}
                  <Link to="../code" className="text-link hover:underline">
                    ver en Code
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
            <Card title="Docker Compose del proyecto">
              {latest.files.length === 0 ? (
                <p className="text-sm text-muted">
                  Ningún módulo tiene plantilla: no hay Compose ni workflow.
                </p>
              ) : (
                <>
                  <p className="text-sm text-muted">
                    <span className="font-mono">deploy/compose.yaml</span> junta
                    el <span className="font-mono">compose.yaml</span> de cada
                    módulo (con sus servicios de apoyo, solo suyos) y la
                    pasarela, en la red común{" "}
                    <span className="font-mono">
                      {projectSlug(project.name)}-net
                    </span>
                    .
                  </p>
                  <table className="mt-3 w-full text-left text-sm">
                    <thead className="text-xs text-muted">
                      <tr>
                        <th className="py-1">Servicio</th>
                        <th>Imagen</th>
                        <th>De</th>
                        <th>Detalle</th>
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
                          <td className="text-xs">{c.module || "proyecto"}</td>
                          <td className="text-xs text-muted">{c.detail}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                  <div className="mt-3">
                    <FileList files={latest.files} />
                  </div>
                  <p className="mt-3 text-xs text-muted">
                    Para probarlo todo en local, desde la raíz del repositorio:
                    una vez{" "}
                    <span className="font-mono">
                      docker network create {projectSlug(project.name)}-net
                    </span>
                    , y luego{" "}
                    <span className="font-mono">
                      docker compose -f deploy/compose.yaml up --build
                    </span>
                    ; abre{" "}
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
