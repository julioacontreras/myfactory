// Docker de un módulo: su Dockerfile y su compose (con sus servicios de
// apoyo: bases de datos, caché), generados por Ship. Al terminar de generar
// su código se piden solos; aquí se ven y se pueden generar de nuevo. El
// compose del proyecto (Ship) los junta todos con la pasarela.
import { useCallback, useEffect, useState } from "react";
import { Link } from "react-router";

import { api, type ModuleShip, type Step } from "../api/client";
import { BACKING } from "../lib/docker";
import { formatDate } from "../lib/format";
import { Button, Card, ErrorText } from "./ui";

const ACTIVE = new Set(["queued", "running"]);

/** Insignias de los servicios de apoyo (PostgreSQL, Redis…). */
export function BackingBadges({ backing }: { backing: string[] }) {
  if (backing.length === 0) return null;
  return (
    <span className="inline-flex flex-wrap gap-1">
      {backing.map((b) => (
        <span
          key={b}
          className="rounded bg-primary/15 px-1.5 py-0.5 text-xs font-medium text-link"
          title={
            BACKING[b]
              ? `${BACKING[b].image}: su propia ${BACKING[b].label}, solo para este módulo`
              : b
          }
        >
          {BACKING[b]?.label ?? b}
        </span>
      ))}
    </span>
  );
}

export function ModuleDockerCard({
  moduleId,
  steps,
}: {
  moduleId: string;
  steps: Step[];
}) {
  const [data, setData] = useState<ModuleShip | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(
    async () => setData(await api.getModuleShip(moduleId)),
    [moduleId],
  );
  // Se recarga con cada paso de Ship (en vivo).
  const lastShipStep =
    steps.find((s) => s.service === "myfactory-ship")?.id ?? 0;
  useEffect(() => {
    load().catch((e: Error) => setError(e.message));
  }, [load, lastShipStep]);

  const run = data?.run ?? null;
  const m = data?.module ?? null;
  const running = !!run && ACTIVE.has(run.status);

  const generate = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.startModuleShip(moduleId);
      await load();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Card
      title="Docker"
      actions={
        <Button
          onClick={generate}
          disabled={busy || running}
          title="Genera su Dockerfile y su compose, y pone al día el compose del proyecto"
        >
          {running ? "Generando…" : m ? "Generar de nuevo" : "Generar Docker"}
        </Button>
      }
    >
      <p className="text-sm text-muted">
        Su <span className="font-mono">Dockerfile</span> y su{" "}
        <span className="font-mono">compose.yaml</span>, con sus servicios de
        apoyo (bases de datos, caché), solo suyos. Se generan solos al terminar
        su código. El compose del proyecto los junta con los demás módulos y la
        pasarela:{" "}
        <Link
          to="../../ship"
          relative="path"
          className="text-link hover:underline"
        >
          Ship
        </Link>
        .
      </p>
      <ErrorText error={error} />
      {!run && (
        <p className="mt-3 text-sm text-muted">Todavía no se ha generado.</p>
      )}
      {running && <p className="mt-3 text-sm">Generando…</p>}
      {run && !running && run.status === "failed" && (
        <p className="mt-3 rounded-lg border border-danger/40 bg-danger/10 px-3 py-2 text-sm text-danger">
          {run.error || "La generación falló."}
        </p>
      )}
      {m && !running && (
        <div className="mt-3 space-y-2 text-sm">
          {m.skipped ? (
            <p className="text-warn">
              No se reconoce su ecosistema: no hay plantilla de Docker para él.
            </p>
          ) : (
            <p className="flex flex-wrap items-center gap-2">
              <span className="text-muted">
                {m.ecosystem}
                {m.framework && ` · ${m.framework}`} · puerto {m.port} ·{" "}
                {m.route ? (
                  <>
                    público en <span className="font-mono">{m.route}</span>
                  </>
                ) : (
                  "solo red interna"
                )}
              </span>
              <BackingBadges backing={m.backing} />
            </p>
          )}
          {m.backing.length > 0 && (
            <p className="text-xs text-muted">
              Las encuentra con{" "}
              {m.backing
                .map((b) => BACKING[b]?.env)
                .filter(Boolean)
                .join(", ")}
              . Sus claves son sus variables de entorno{" "}
              {m.backing
                .map((b) => BACKING[b]?.password)
                .filter(Boolean)
                .join(" y ") || "(no necesitan)"}
              .
            </p>
          )}
          {m.files.length > 0 && (
            <ul className="space-y-0.5">
              {m.files.map((f) => (
                <li key={f} className="font-mono text-xs">
                  {f}
                </li>
              ))}
            </ul>
          )}
          {m.kept.map((f) => (
            <p key={f} className="font-mono text-xs text-warn">
              {f}{" "}
              <span className="font-sans text-muted">
                editado a mano: no se toca
              </span>
            </p>
          ))}
          {m.warnings.map((w) => (
            <p
              key={w}
              className="rounded border border-warn/30 bg-warn/10 px-2 py-1 text-xs text-warn"
            >
              {w}
            </p>
          ))}
          {run && (
            <p className="text-xs text-muted">
              Generado {formatDate(run.finished_at ?? run.created_at)}.
            </p>
          )}
        </div>
      )}
    </Card>
  );
}
