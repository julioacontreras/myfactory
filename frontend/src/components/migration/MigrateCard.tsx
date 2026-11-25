// Migrar: pasa los datos legacy a la base de datos de uno o varios servicios,
// con la migración generada (un script por BD legacy, en main) y la copia
// con datos de cada BD legacy. develop: la BD de la última validación en el
// sandbox; production: la del servidor (o la del conector del servicio).
// Se puede repetir: lo que ya está no se vuelve a copiar.
import { useEffect, useState } from "react";

import { api, type DataEnv, type Module } from "../../api/client";
import { Button, Card, inputClass } from "../ui";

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

const secs = (ms: number) => `${(ms / 1000).toFixed(1)} s`;

export function MigrateCard({
  projectId,
  modules,
  initialModule,
}: {
  projectId: string;
  modules: Module[];
  initialModule: string | null;
}) {
  const [env, setEnv] = useState<DataEnv>("develop");
  const [chosen, setChosen] = useState<Set<string>>(
    () => new Set(initialModule && modules.some((m) => m.name === initialModule) ? [initialModule] : []),
  );
  const [outcomes, setOutcomes] = useState<Record<string, Outcome>>({});
  const [running, setRunning] = useState(false);
  // Un servicio que ya no está (se borró) deja de estar elegido.
  useEffect(() => {
    setChosen((cur) => new Set([...cur].filter((n) => modules.some((m) => m.name === n))));
  }, [modules]);

  const toggle = (name: string) =>
    setChosen((cur) => {
      const n = new Set(cur);
      if (n.has(name)) n.delete(name);
      else n.add(name);
      return n;
    });
  const names = modules.map((m) => m.name).filter((n) => chosen.has(n));

  const migrate = async () => {
    const where =
      env === "production"
        ? "en PRODUCCIÓN (la base de datos del servidor o la del conector de cada servicio)"
        : "en develop (la base de datos de la última validación, en el sandbox)";
    if (
      !window.confirm(
        `Se van a copiar los datos legacy a ${names.join(", ")} ${where}. Lo que ya está no se vuelve a copiar. ¿Migrar?`,
      )
    )
      return;
    setRunning(true);
    setOutcomes(Object.fromEntries(names.map((n) => [n, { state: "waiting" } as Outcome])));
    // De uno en uno: cada servicio carga las copias en su base de datos.
    for (const name of names) {
      setOutcomes((cur) => ({ ...cur, [name]: { state: "running" } }));
      try {
        const r = await api.migrateService(projectId, name, env);
        setOutcomes((cur) => ({ ...cur, [name]: { state: "done", report: r.report as unknown as Report } }));
      } catch (e) {
        setOutcomes((cur) => ({ ...cur, [name]: { state: "failed", error: (e as Error).message } }));
      }
    }
    setRunning(false);
  };

  return (
    <Card
      title="Migrar"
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
            disabled={running || names.length === 0}
            onClick={migrate}
          >
            {running ? "Migrando…" : "Migrar"}
          </Button>
        </div>
      }
    >
      <p className="text-sm text-muted">
        Copia los datos legacy a la base de datos de los servicios marcados, con la migración generada (un script
        por base de datos legacy) y la copia con datos (.dump) de cada una. Después compara las filas de cada tabla
        legacy con las del servicio y borra la copia: en el servicio solo quedan sus tablas.
        {env === "production" ? " Escribe en la base de datos de producción." : ""}
      </p>
      <div className="mt-3 flex flex-wrap gap-x-5 gap-y-2">
        {modules.map((m) => (
          <label key={m.id} className="flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              checked={chosen.has(m.name)}
              disabled={running}
              onChange={() => toggle(m.name)}
            />
            <span className="font-mono">{m.name}</span>
          </label>
        ))}
      </div>
      {Object.keys(outcomes).length > 0 && (
        <div className="mt-4 space-y-3">
          {Object.entries(outcomes).map(([name, o]) => (
            <ServiceOutcome key={name} name={name} outcome={o} />
          ))}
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
