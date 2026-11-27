// Migrar (tercer paso de la migración de un servicio): pasa los datos legacy
// a la base de datos del servicio, con la migración generada (un script por
// BD legacy, en main) y la copia con datos de cada BD legacy. develop: la BD
// de la última validación en el sandbox (si no la hay, se valida aquí);
// production: la del servidor (o la del conector del servicio). Se puede
// repetir: lo que ya está no se vuelve a copiar.
import { useCallback, useEffect, useRef, useState } from "react";
import { Link } from "react-router";

import {
  api,
  type CodePlan,
  type DataEnv,
  type MigrationCheck,
  type ModuleRules,
  type Validation,
} from "../../api/client";
import { moduleFlow } from "../../lib/moduleFlow";
import { Button, Card, ErrorText, inputClass } from "../ui";
import { DriftPanel } from "./DriftPanel";

type CheckResult = {
  term: string;
  legacy_table: string;
  legacy: number | null;
  service: number | null;
  /** Filas quitadas por no tener una referencia. */
  dropped?: number;
  ok: boolean;
  error?: string;
};
/** Una referencia con filas legacy que apuntan a algo que no está. */
type OrphanResult = {
  term: string;
  attribute: string;
  target: string;
  legacy_table: string;
  legacy_column: string;
  orphans: number;
  /** Quitadas del servicio en esta migración. */
  dropped?: number;
  error?: string;
};
type DatabaseReport = {
  database: string;
  ok: boolean;
  tables: number;
  warnings?: string;
  error?: string;
  /** El término en el que falló el script: se puede ignorar y seguir. */
  failed_term?: string;
  /** Términos que no se migraron porque se ignoraron. */
  skipped?: string[];
  checks: CheckResult[];
  orphans?: OrphanResult[];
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
export type DevDb =
  | { state: "loading" }
  | { state: "validating"; v: Validation }
  | { state: "ready" }
  | { state: "missing"; why: string; notBuilt: boolean; buildOutput: string };

function devDb(module: string, vs: Validation[]): DevDb {
  const active = vs.find((v) => ACTIVE.has(v.status));
  if (active) return { state: "validating", v: active };
  // La última en la que entró: si compiló, su fase stack dejó la BD.
  const last = vs.find((v) => v.modules.some((m) => m.module === module));
  if (!last) return { state: "missing", why: `${module} aún no se ha validado`, notBuilt: false, buildOutput: "" };
  const m = last.modules.find((x) => x.module === module);
  if (m?.built && last.status !== "cancelled") return { state: "ready" };
  return {
    state: "missing",
    notBuilt: !!m && !m.built && last.status !== "cancelled",
    buildOutput: m?.build_output ?? "",
    why:
      last.status === "cancelled"
        ? "la última validación se canceló"
        : m && !m.built
          ? `en la última validación ${module} no compiló`
          : "la última validación no llegó a la fase stack",
  };
}

/** La BD de develop de `module` y validarlo (si no la hay). */
export function useDevDb(projectId: string, module: string, moduleId: string) {
  const [db, setDb] = useState<DevDb>({ state: "loading" });
  const [error, setError] = useState<string | null>(null);

  const loadDb = useCallback(async () => {
    if (!moduleId) return;
    const r = await api.listValidations(projectId, moduleId, 20);
    setDb(devDb(module, r.validations));
  }, [projectId, moduleId, module]);
  useEffect(() => {
    setDb({ state: "loading" });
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

  const validate = useCallback(async () => {
    setError(null);
    try {
      const v = await api.startValidation(projectId, [moduleId]);
      setDb({ state: "validating", v });
    } catch (e) {
      setError((e as Error).message);
    }
  }, [projectId, moduleId]);
  return { db, validate, error, reload: loadDb };
}

export function MigrateCard({
  projectId,
  module,
  moduleId,
  hasServiceConnector,
  devDb: { db, validate, error: dbError, reload: reloadDb },
  onState,
}: {
  projectId: string;
  module: string;
  moduleId: string;
  hasServiceConnector: boolean;
  devDb: ReturnType<typeof useDevDb>;
  onState: (s: MigrateState) => void;
}) {
  const [env, setEnv] = useState<DataEnv>("develop");
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  // Tablas (términos) que no se migran: se ignoran con «Ignorar y continuar».
  const [skip, setSkip] = useState<string[]>([]);
  // Referencias cuyas filas sin ella se quitan: «Quitar esas filas».
  const [drop, setDrop] = useState<string[]>([]);
  useEffect(() => {
    setSkip([]);
    setDrop([]);
  }, [module]);
  const running = outcome?.state === "running";

  // En develop, antes de migrar: ¿tiene la BD las tablas y columnas del
  // vocabulario? Si no, se dice qué falta y por qué en vez de migrar.
  const [check, setCheck] = useState<MigrationCheck | null>(null);
  const runCheck = useCallback(async (): Promise<MigrationCheck | null> => {
    try {
      const c = await api.checkMigration(projectId, module);
      setCheck(c);
      return c;
    } catch {
      // Sin BD o sin vocabulario: lo dice lo de siempre (devDb, Migrar).
      setCheck(null);
      return null;
    }
  }, [projectId, module]);
  useEffect(() => {
    if (env === "develop" && db.state === "ready") void runCheck();
    else setCheck(null);
  }, [env, db.state, runCheck]);
  // Al volver a la pestaña (p. ej. después de aprobar las reglas en Code),
  // se comprueba otra vez: lo que se ve no se queda viejo.
  useEffect(() => {
    if (env !== "develop" || db.state !== "ready") return;
    const again = () => {
      if (document.visibilityState === "visible") void runCheck();
    };
    window.addEventListener("focus", again);
    document.addEventListener("visibilitychange", again);
    return () => {
      window.removeEventListener("focus", again);
      document.removeEventListener("visibilitychange", again);
    };
  }, [env, db.state, runCheck]);

  const blocked: string | null =
    env === "develop"
      ? db.state === "loading"
        ? "Comprobando la base de datos de develop…"
        : db.state === "validating"
          ? "Hay una validación en marcha"
          : db.state === "missing"
            ? `${module} no tiene base de datos en develop: valídalo primero`
            : check?.status === "behind"
              ? `La base de datos de develop de ${module} no está al día: pulsa «Poner al día»`
              : null
      : null;

  const migrate = async (skipped: string[] = skip, ask = true, dropped: string[] = drop) => {
    if (env === "develop") {
      const c = await runCheck();
      if (c?.status === "behind") return;
    }
    const where =
      env === "production"
        ? `en PRODUCCIÓN (${hasServiceConnector ? "la base de datos de su conector" : "la base de datos del servidor"})`
        : "en develop (la base de datos de la última validación, en el sandbox)";
    const without =
      (skipped.length ? ` Sin migrar: ${skipped.join(", ")}.` : "") +
      (dropped.length ? ` Se quitan las filas sin referencia de: ${dropped.join(", ")}.` : "");
    if (
      (ask || env === "production") &&
      !window.confirm(
        `Se van a copiar los datos legacy a ${module} ${where}.${without} Lo que ya está no se vuelve a copiar. ¿Migrar?`,
      )
    )
      return;
    setOutcome({ state: "running" });
    onState({ state: "running", env });
    try {
      const r = await api.migrateService(projectId, module, env, skipped, dropped);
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
            onClick={() => migrate()}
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
      {env === "develop" && db.state === "missing" &&
        (db.notBuilt ? (
          <CodeFix projectId={projectId} module={module} moduleId={moduleId} db={db} onValidate={validate} />
        ) : (
          <div className="mt-3 flex items-center gap-4 rounded-lg border border-warn/40 bg-warn/10 px-4 py-3 text-sm">
            <p className="min-w-0 flex-1 text-warn">
              {module} no tiene base de datos en develop: {db.why}. La crea la fase stack de una validación.
            </p>
            <Button variant="secondary" className="shrink-0" onClick={validate} disabled={!moduleId}>
              Validar {module}
            </Button>
          </div>
        ))}
      {env === "develop" && db.state === "validating" && (
        <p className="mt-3 rounded-lg border border-line px-3 py-2 text-sm text-muted">
          Validando {db.v.module_ids.length ? module : "el proyecto"}
          {db.v.stage ? ` · ${db.v.stage}` : ""}… Migrar se habilita cuando acabe.
        </p>
      )}
      {env === "develop" && check && check.status !== "ok" && (
        <DriftPanel
          projectId={projectId}
          check={check}
          busy={running}
          onRecheck={async () => {
            await reloadDb();
            return runCheck();
          }}
          onMigrate={() => migrate(skip, false)}
        />
      )}
      <ErrorText error={dbError} />
      {skip.length > 0 && (
        <div className="mt-3 flex flex-wrap items-center gap-2 text-sm">
          <span className="text-muted">Sin migrar:</span>
          {skip.map((t) => (
            <span key={t} className="inline-flex items-center gap-1 rounded bg-elevated px-2 py-0.5 font-mono text-xs">
              {t}
              <button
                type="button"
                className="text-muted hover:text-danger"
                title={`Volver a migrar ${t}`}
                aria-label={`Volver a migrar ${t}`}
                disabled={running}
                onClick={() => setSkip(skip.filter((x) => x !== t))}
              >
                ×
              </button>
            </span>
          ))}
        </div>
      )}
      {drop.length > 0 && (
        <div className="mt-3 flex flex-wrap items-center gap-2 text-sm">
          <span className="text-muted">Se quitan las filas sin referencia de:</span>
          {drop.map((r) => (
            <span key={r} className="inline-flex items-center gap-1 rounded bg-elevated px-2 py-0.5 font-mono text-xs">
              {r}
              <button
                type="button"
                className="text-muted hover:text-danger"
                title={`Dejar de quitarlas (las ya quitadas vuelven al migrar otra vez)`}
                aria-label={`Dejar de quitar las filas sin ${r}`}
                disabled={running}
                onClick={() => setDrop(drop.filter((x) => x !== r))}
              >
                ×
              </button>
            </span>
          ))}
        </div>
      )}
      {outcome && (
        <div className="mt-4">
          <ServiceOutcome
            name={module}
            outcome={outcome}
            busy={running}
            onIgnore={(term) => {
              const next = [...new Set([...skip, term])];
              setSkip(next);
              void migrate(next, false);
            }}
            onDrop={(ref) => {
              const next = [...new Set([...drop, ref])];
              setDrop(next);
              void migrate(skip, true, next);
            }}
          />
        </div>
      )}
    </Card>
  );
}

/** Lo que hay que hacer cuando el servicio no compila: llevar su código al
 * día (Rules → Plan → Code) o, si ya lo está, pedir el arreglo a la IA; y
 * luego validar de nuevo. */
function CodeFix({
  projectId,
  module,
  moduleId,
  db,
  onValidate,
}: {
  projectId: string;
  module: string;
  moduleId: string;
  db: Extract<DevDb, { state: "missing" }>;
  onValidate: () => void;
}) {
  const [rules, setRules] = useState<ModuleRules | null>(null);
  const [plan, setPlan] = useState<CodePlan | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [asked, setAsked] = useState<CodePlan | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (!moduleId) return;
    Promise.all([
      api.getModuleRules(moduleId),
      api.listCodePlans(moduleId).then(({ plans }) => (plans[0] ? api.getCodePlan(plans[0].id) : null)),
    ])
      .then(([r, p]) => {
        setRules(r);
        setPlan(p);
      })
      .catch((e: Error) => setError(e.message))
      .finally(() => setLoaded(true));
  }, [moduleId]);
  const flow = moduleFlow(rules, plan);
  const upToDate = flow.stages.every((s) => s.state === "done");
  const todo = flow.stages.find((s) => s.state !== "done");
  const codeLink = `/p/${projectId}/code/modules/${moduleId}`;

  const askAi = async () => {
    setBusy(true);
    setError(null);
    try {
      const errors = db.buildOutput.slice(-4000);
      setAsked(
        await api.createCodePlan(
          moduleId,
          `${module} no compila en la validación. Corrige el código para que compile con las reglas y el vocabulario actuales, sin cambiar su comportamiento. Errores del build:\n${errors}`,
        ),
      );
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div id="migrate-fix" className="mt-3 scroll-mt-4 rounded-lg border border-danger/40 bg-danger/10 px-4 py-3 text-sm">
      <p className="font-semibold text-danger">
        {module} no tiene base de datos en develop: {db.why}.
      </p>
      <p className="mt-1 text-muted">
        La base de datos la crea la fase stack de la validación, y para llegar a ella {module} tiene que compilar.
        {loaded &&
          (upToDate
            ? " Sus reglas, su plan y su código están al día, así que el fallo está en el código generado."
            : " Su código no está al día con sus reglas: por eso no compila.")}
      </p>
      {loaded && (
        <ol className="mt-3 space-y-2">
          {upToDate ? (
            <li className="flex items-center gap-3">
              <span className="flex size-5 shrink-0 items-center justify-center rounded-full bg-primary text-xs text-white">
                1
              </span>
              <span className="flex-1">
                {asked ? (
                  <>
                    Plan de arreglo pedido.{" "}
                    <Link to={codeLink} className="text-link hover:underline">
                      Revísalo y apruébalo en {module}
                    </Link>{" "}
                    y deja que genere el código.
                  </>
                ) : (
                  <>Pide a la IA un plan que lo arregle con los errores del build (lo revisas antes de aplicarlo).</>
                )}
              </span>
              {!asked && (
                <Button className="shrink-0" onClick={askAi} disabled={busy}>
                  {busy ? "Pidiendo…" : "Pedir el arreglo a la IA"}
                </Button>
              )}
            </li>
          ) : (
            flow.stages.map((s, i) => (
              <li key={s.id} className="flex items-center gap-3">
                <span
                  className={`flex size-5 shrink-0 items-center justify-center rounded-full text-xs ${
                    s.state === "done" ? "bg-ok/20 text-ok" : s === todo ? "bg-primary text-white" : "bg-elevated text-muted"
                  }`}
                >
                  {s.state === "done" ? "✓" : i + 1}
                </span>
                <span className={`flex-1 ${s.state === "done" ? "text-muted" : ""}`}>
                  {s.id === "rules" ? "Aprueba las reglas" : s.id === "plan" ? "Planifica y aprueba el plan" : "Genera el código"}
                  <span className="text-muted"> · {s.detail}</span>
                </span>
                {s === todo && (
                  <Link
                    to={codeLink}
                    className="inline-flex min-h-9 shrink-0 items-center rounded-lg bg-primary px-4 font-semibold text-white hover:bg-primary-hover"
                  >
                    Ir a {module} en Code
                  </Link>
                )}
              </li>
            ))
          )}
          <li className="flex items-center gap-3">
            <span className="flex size-5 shrink-0 items-center justify-center rounded-full bg-elevated text-xs text-muted">
              {upToDate ? 2 : 4}
            </span>
            <span className="flex-1">
              Vuelve aquí y valida de nuevo: Migrar se habilita cuando {module} compile.{" "}
              <Link to={`/p/${projectId}/verifier`} className="text-link hover:underline">
                Ver los errores
              </Link>
            </span>
            <Button
              variant="secondary"
              className="shrink-0"
              onClick={onValidate}
              disabled={!upToDate}
              title={upToDate ? undefined : `Antes, pon al día el código de ${module}: volvería a fallar`}
            >
              Validar de nuevo
            </Button>
          </li>
        </ol>
      )}
      <ErrorText error={error} />
    </div>
  );
}

function ServiceOutcome({
  name,
  outcome,
  busy,
  onIgnore,
  onDrop,
}: {
  name: string;
  outcome: Outcome;
  busy: boolean;
  onIgnore: (term: string) => void;
  onDrop: (ref: string) => void;
}) {
  const pendingOrphans =
    outcome.state === "done" &&
    outcome.report.databases.some((d) => (d.orphans ?? []).some((o) => o.orphans > 0 && !o.dropped));
  const badge =
    outcome.state === "waiting"
      ? ["en cola", "bg-elevated text-muted"]
      : outcome.state === "running"
        ? ["migrando…", "bg-primary/15 text-link"]
        : outcome.state === "failed" || !outcome.report.ok
          ? ["con errores", "bg-danger/15 text-danger"]
          : pendingOrphans
            ? ["migrado con avisos", "bg-warn/15 text-warn"]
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
            {d.failed_term && (
              <div className="mt-2 flex items-center gap-3 rounded-lg border border-danger/40 bg-danger/10 px-3 py-2">
                <p className="min-w-0 flex-1">
                  Falló al copiar <span className="font-mono">{d.failed_term}</span> y no se migró nada (el script es
                  una transacción). Puedes dejar esa tabla sin migrar y copiar el resto.
                </p>
                <Button variant="secondary" className="shrink-0" disabled={busy} onClick={() => onIgnore(d.failed_term!)}>
                  Ignorar y continuar
                </Button>
              </div>
            )}
            {d.skipped && d.skipped.length > 0 && (
              <p className="text-muted">
                Sin migrar (ignoradas): <span className="font-mono">{d.skipped.join(", ")}</span>
              </p>
            )}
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
                        {c.error ?? (c.ok ? (c.dropped ? `cuadran · ${c.dropped} quitadas por no tener referencia` : "iguales") : "distintas")}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
            {(d.orphans ?? []).map((o) => (
              <Orphans
                key={`${o.term}.${o.attribute}`}
                o={o}
                total={d.checks.find((c) => c.term === o.term)?.legacy ?? null}
                busy={busy}
                onDrop={onDrop}
              />
            ))}
          </div>
        ))}
    </div>
  );
}

const fmt = (n: number) => n.toLocaleString("es-ES");

/** Una referencia con filas que apuntan a algo que no está: se migraron sin
 * ella. Se pueden dejar así o quitar del servicio. */
function Orphans({
  o,
  total,
  busy,
  onDrop,
}: {
  o: OrphanResult;
  total: number | null;
  busy: boolean;
  onDrop: (ref: string) => void;
}) {
  const [kept, setKept] = useState(false);
  const id = `${o.term}.${o.attribute}`;
  const rows = `${fmt(o.orphans)}${total != null ? ` de ${fmt(total)}` : ""} filas`;

  if (o.error) {
    return (
      <p className="mt-2 text-danger">
        <span className="font-mono">{id}</span>: {o.error}
      </p>
    );
  }
  if (o.dropped != null) {
    return (
      <p className="mt-2 text-muted">
        <span className="font-mono">{id}</span>: se quitaron {fmt(o.dropped)} filas del servicio porque apuntaban a{" "}
        <span className="font-mono">{o.target}</span> que no existe en el legacy.
      </p>
    );
  }
  if (kept) {
    return (
      <p className="mt-2 text-warn">
        <span className="font-mono">{id}</span>: {rows} migradas sin {o.target}.
      </p>
    );
  }
  return (
    <div className="mt-2 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2">
      <p className="text-warn">
        <span className="font-mono">{id}</span> — {rows} apuntan a {o.target === o.term ? "otra fila" : `un ${o.target}`}{" "}
        que no existe en el legacy (columna <span className="font-mono">{o.legacy_column}</span>). Se han migrado sin{" "}
        {o.target} (<span className="font-mono">{o.attribute}</span> vacío).
      </p>
      <div className="mt-2 flex flex-wrap gap-2">
        <Button variant="secondary" disabled={busy} onClick={() => setKept(true)}>
          Dejarlas así
        </Button>
        <Button variant="danger" disabled={busy} onClick={() => onDrop(id)}>
          Quitar esas {fmt(o.orphans)} filas
        </Button>
      </div>
    </div>
  );
}
