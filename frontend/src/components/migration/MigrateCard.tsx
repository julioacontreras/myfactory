// Migrar (tercer paso de la migración de un servicio): pasa los datos legacy
// a la base de datos del servicio, con la migración generada (un script por
// BD legacy, en main) y la copia con datos de cada BD legacy. develop: la BD
// de la última validación en el sandbox (si no la hay, se valida aquí);
// production: la del servidor (o la del conector del servicio). Se puede
// repetir: lo que ya está no se vuelve a copiar.
import { useCallback, useEffect, useRef, useState } from "react";

import { api, type DataEnv, type Validation } from "../../api/client";
import { Button, Card, ErrorText, inputClass } from "../ui";

type CheckResult = {
  term: string;
  legacy_table: string;
  legacy: number | null;
  service: number | null;
  ok: boolean;
  error?: string;
};
type DatabaseReport = {
  database: string;
  ok: boolean;
  tables: number;
  warnings?: string;
  error?: string;
  checks: CheckResult[];
  ms: number;
};
type Report = { ok: boolean; databases: DatabaseReport[] };
type Outcome =
  | { state: "waiting" }
  | { state: "running" }
  | { state: "done"; report: Report }
  | { state: "failed"; error: string };

/** Lo que el paso Migrar enseña en el flujo. */
export type MigrateState =
  | { state: "idle" }
  | { state: "running"; env: string }
  | { state: "done"; env: string; ok: boolean }
  | { state: "failed"; env: string };

const ACTIVE = new Set(["queued", "running"]);
const secs = (ms: number) => `${(ms / 1000).toFixed(1)} s`;

/** La BD de develop: la deja la fase stack de la última validación en la que
 * el servicio compiló. */
type DevDb =
  | { state: "loading" }
  | { state: "validating"; v: Validation }
  | { state: "ready" }
  | { state: "missing"; why: string };

function devDb(module: string, vs: Validation[]): DevDb {
  const active = vs.find((v) => ACTIVE.has(v.status));
  if (active) return { state: "validating", v: active };
  // La última en la que entró: si compiló, su fase stack dejó la BD.
  const last = vs.find((v) => v.modules.some((m) => m.module === module));
  if (!last) return { state: "missing", why: `${module} aún no se ha validado` };
  const m = last.modules.find((x) => x.module === module);
  if (m?.built && last.status !== "cancelled") return { state: "ready" };
  return {
    state: "missing",
    why:
      last.status === "cancelled"
        ? "la última validación se canceló"
        : m && !m.built
          ? `en la última validación ${module} no compiló`
          : "la última validación no llegó a la fase stack",
  };
}

export function MigrateCard({
  projectId,
  module,
  moduleId,
  hasServiceConnector,
  onState,
}: {
  projectId: string;
  module: string;
  moduleId: string;
  hasServiceConnector: boolean;
  onState: (s: MigrateState) => void;
}) {
  const [env, setEnv] = useState<DataEnv>("develop");
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const [db, setDb] = useState<DevDb>({ state: "loading" });
  const [error, setError] = useState<string | null>(null);
  const running = outcome?.state === "running";

  const loadDb = useCallback(async () => {
    if (!moduleId) return;
    const r = await api.listValidations(projectId, moduleId, 20);
    setDb(devDb(module, r.validations));
  }, [projectId, moduleId, module]);
  useEffect(() => {
    loadDb().catch((e: Error) => setError(e.message));
  }, [loadDb]);
  // Mientras valida, se mira cada pocos segundos.
  const timer = useRef<number | null>(null);
  useEffect(() => {
    if (db.state !== "validating") return;
    timer.current = window.setTimeout(() => loadDb().catch((e: Error) => setError(e.message)), 4000);
    return () => {
      if (timer.current) window.clearTimeout(timer.current);
    };
  }, [db, loadDb]);

  const validate = async () => {
    setError(null);
    try {
      const v = await api.startValidation(projectId, [moduleId]);
      setDb({ state: "validating", v });
    } catch (e) {
      setError((e as Error).message);
    }
  };

  const blocked: string | null =
    env === "develop"
      ? db.state === "loading"
        ? "Comprobando la base de datos de develop…"
        : db.state === "validating"
          ? "Hay una validación en marcha"
          : db.state === "missing"
            ? `${module} no tiene base de datos en develop: valídalo primero`
            : null
      : null;

  const migrate = async () => {
    const where =
      env === "production"
        ? `en PRODUCCIÓN (${hasServiceConnector ? "la base de datos de su conector" : "la base de datos del servidor"})`
        : "en develop (la base de datos de la última validación, en el sandbox)";
    if (
      !window.confirm(
        `Se van a copiar los datos legacy a ${module} ${where}. Lo que ya está no se vuelve a copiar. ¿Migrar?`,
      )
    )
      return;
    setOutcome({ state: "running" });
    onState({ state: "running", env });
    try {
      const r = await api.migrateService(projectId, module, env);
      const report = r.report as unknown as Report;
      setOutcome({ state: "done", report });
      onState({ state: "done", env, ok: report.ok });
    } catch (e) {
      setOutcome({ state: "failed", error: (e as Error).message });
      onState({ state: "failed", env });
    }
  };

  return (
    <Card
      title={`Migrar ${module}`}
      actions={
        <div className="flex items-center gap-2">
          <select
            aria-label="Environment"
            title="develop: la base de datos de la última validación (sandbox) · production: la del servidor"
            className={`${inputClass} w-40`}
            value={env}
            disabled={running}
            onChange={(e) => setEnv(e.target.value as DataEnv)}
          >
            <option value="develop">develop</option>
            <option value="production">production</option>
          </select>
          <Button
            variant={env === "production" ? "danger" : "primary"}
            disabled={running || !!blocked}
            title={blocked ?? undefined}
            onClick={migrate}
          >
            {running ? "Migrando…" : "Migrar"}
          </Button>
        </div>
      }
    >
      <p className="text-sm text-muted">
        Copia los datos legacy a la base de datos de {module} con la migración generada y la copia con datos (.dump)
        de cada base de datos legacy. Después compara las filas de cada tabla legacy con las del servicio y borra la
        copia: en el servicio solo quedan sus tablas.
        {env === "production" ? " Escribe en la base de datos de producción." : ""}
      </p>
      {env === "develop" && db.state === "missing" && (
        <div className="mt-3 flex flex-wrap items-center gap-3 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-sm text-warn">
          <span>
            {module} no tiene base de datos en develop: {db.why}. La crea la fase stack de una validación.
          </span>
          <Button variant="secondary" className="ml-auto" onClick={validate} disabled={!moduleId}>
            Validar {module}
          </Button>
        </div>
      )}
      {env === "develop" && db.state === "validating" && (
        <p className="mt-3 rounded-lg border border-line px-3 py-2 text-sm text-muted">
          Validando {db.v.module_ids.length ? module : "el proyecto"}
          {db.v.stage ? ` · ${db.v.stage}` : ""}… Migrar se habilita cuando acabe.
        </p>
      )}
      <ErrorText error={error} />
      {outcome && (
        <div className="mt-4">
          <ServiceOutcome name={module} outcome={outcome} />
        </div>
      )}
    </Card>
  );
}

function ServiceOutcome({ name, outcome }: { name: string; outcome: Outcome }) {
  const badge =
    outcome.state === "waiting"
      ? ["en cola", "bg-elevated text-muted"]
      : outcome.state === "running"
        ? ["migrando…", "bg-primary/15 text-link"]
        : outcome.state === "failed" || !outcome.report.ok
          ? ["con errores", "bg-danger/15 text-danger"]
          : ["migrado", "bg-ok/15 text-ok"];
  return (
    <div className="rounded-lg border border-line px-4 py-3">
      <div className="flex items-center gap-2">
        <span className="font-mono font-semibold">{name}</span>
        <span className={`rounded px-1.5 py-0.5 text-xs ${badge[1]}`}>{badge[0]}</span>
      </div>
      {outcome.state === "failed" && <p className="mt-2 text-sm text-danger">{outcome.error}</p>}
      {outcome.state === "done" &&
        outcome.report.databases.map((d) => (
          <div key={d.database} className="mt-2 text-sm">
            <p>
              <span className="font-mono">{d.database}</span>
              <span className="text-muted">
                {" "}
                · {d.tables} tablas en la copia · {secs(d.ms)}
              </span>
            </p>
            {d.error && <p className="text-danger">{d.error}</p>}
            {d.warnings && <p className="text-warn">Avisos de pg_restore: {d.warnings}</p>}
            {d.checks.length > 0 && (
              <table className="mt-1 w-full text-left text-xs">
                <thead className="text-muted">
                  <tr>
                    <th className="py-1 pr-3 font-medium">Término</th>
                    <th className="py-1 pr-3 font-medium">Tabla legacy</th>
                    <th className="py-1 pr-3 text-right font-medium">Legacy</th>
                    <th className="py-1 pr-3 text-right font-medium">Servicio</th>
                    <th className="py-1 font-medium" />
                  </tr>
                </thead>
                <tbody>
                  {d.checks.map((c) => (
                    <tr key={c.term} className="border-t border-line">
                      <td className="py-1 pr-3 font-mono">{c.term}</td>
                      <td className="py-1 pr-3 font-mono">{c.legacy_table}</td>
                      <td className="py-1 pr-3 text-right">{c.legacy ?? "—"}</td>
                      <td className="py-1 pr-3 text-right">{c.service ?? "—"}</td>
                      <td className={`py-1 ${c.ok ? "text-ok" : "text-danger"}`}>
                        {c.error ?? (c.ok ? "iguales" : "distintas")}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>
        ))}
    </div>
  );
}
