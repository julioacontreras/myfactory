// Migrate (third step of a service migration): moves the legacy data into
// the service database, using the generated migration (one script per legacy
// DB, in main) and the data copy of each legacy DB. develop: the DB of the
// latest validation in the sandbox (if there is none, validate here);
// production: the server's (or the service connector's). It can be repeated:
// what is already there is not copied again.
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
  /** Rows removed for lacking a reference. */
  dropped?: number;
  ok: boolean;
  error?: string;
};
/** A reference with legacy rows pointing to something that does not exist. */
type OrphanResult = {
  term: string;
  attribute: string;
  target: string;
  legacy_table: string;
  legacy_column: string;
  orphans: number;
  /** Removed from the service in this migration. */
  dropped?: number;
  error?: string;
};
type DatabaseReport = {
  database: string;
  ok: boolean;
  tables: number;
  warnings?: string;
  error?: string;
  /** The term where the script failed: it can be ignored to continue. */
  failed_term?: string;
  /** Terms that were not migrated because they were ignored. */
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

/** What the Migrate step shows in the flow. */
export type MigrateState =
  | { state: "idle" }
  | { state: "running"; env: string }
  | { state: "done"; env: string; ok: boolean }
  | { state: "failed"; env: string };

const ACTIVE = new Set(["queued", "running"]);
const secs = (ms: number) => `${(ms / 1000).toFixed(1)} s`;

/** The develop DB: left by the stack phase of the latest validation in which
 * the service built. */
export type DevDb =
  | { state: "loading" }
  | { state: "validating"; v: Validation }
  | { state: "ready" }
  | { state: "missing"; why: string; notBuilt: boolean; buildOutput: string };

function devDb(module: string, vs: Validation[]): DevDb {
  const active = vs.find((v) => ACTIVE.has(v.status));
  if (active) return { state: "validating", v: active };
  // The latest one that included it: if it built, its stack phase left the DB.
  const last = vs.find((v) => v.modules.some((m) => m.module === module));
  if (!last) return { state: "missing", why: `${module} has not been validated yet`, notBuilt: false, buildOutput: "" };
  const m = last.modules.find((x) => x.module === module);
  if (m?.built && last.status !== "cancelled") return { state: "ready" };
  return {
    state: "missing",
    notBuilt: !!m && !m.built && last.status !== "cancelled",
    buildOutput: m?.build_output ?? "",
    why:
      last.status === "cancelled"
        ? "the latest validation was cancelled"
        : m && !m.built
          ? `${module} did not build in the latest validation`
          : "the latest validation did not reach the stack phase",
  };
}

/** The develop DB of `module`, and validating it (if there is none). */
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
  // While validating, poll every few seconds.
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
  // Tables (terms) that are not migrated: ignored with "Ignore and continue".
  const [skip, setSkip] = useState<string[]>([]);
  // References whose rows without it are removed: "Remove those rows".
  const [drop, setDrop] = useState<string[]>([]);
  useEffect(() => {
    setSkip([]);
    setDrop([]);
  }, [module]);
  const running = outcome?.state === "running";

  // In develop, before migrating: does the DB have the vocabulary's tables and
  // columns? If not, say what is missing and why instead of migrating.
  const [check, setCheck] = useState<MigrationCheck | null>(null);
  const runCheck = useCallback(async (): Promise<MigrationCheck | null> => {
    try {
      const c = await api.checkMigration(projectId, module);
      setCheck(c);
      return c;
    } catch {
      // No DB or no vocabulary: the usual messages say so (devDb, Migrate).
      setCheck(null);
      return null;
    }
  }, [projectId, module]);
  useEffect(() => {
    if (env === "develop" && db.state === "ready") void runCheck();
    else setCheck(null);
  }, [env, db.state, runCheck]);
  // When coming back to the tab (e.g. after approving the rules in Code),
  // check again so what is shown does not go stale.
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
        ? "Checking the develop database…"
        : db.state === "validating"
          ? "A validation is running"
          : db.state === "missing"
            ? `${module} has no develop database: validate it first`
            : check?.status === "behind"
              ? `The develop database of ${module} is not up to date: press "Bring up to date"`
              : null
      : null;

  const migrate = async (skipped: string[] = skip, ask = true, dropped: string[] = drop) => {
    if (env === "develop") {
      const c = await runCheck();
      if (c?.status === "behind") return;
    }
    const where =
      env === "production"
        ? `in PRODUCTION (${hasServiceConnector ? "its connector's database" : "the server's database"})`
        : "in develop (the database of the latest validation, in the sandbox)";
    const without =
      (skipped.length ? ` Not migrated: ${skipped.join(", ")}.` : "") +
      (dropped.length ? ` Rows without a reference are removed from: ${dropped.join(", ")}.` : "");
    if (
      (ask || env === "production") &&
      !window.confirm(
        `The legacy data will be copied to ${module} ${where}.${without} What is already there is not copied again. Migrate?`,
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
      title={`Migrate ${module}`}
      actions={
        <div className="flex items-center gap-2">
          <select
            aria-label="Environment"
            title="develop: the database of the latest validation (sandbox) · production: the server's"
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
            {running ? "Migrating…" : "Migrate"}
          </Button>
        </div>
      }
    >
      <p className="text-sm text-muted">
        Copies the legacy data into the database of {module} using the generated migration and the data copy
        (.dump) of each legacy database. Then it compares the rows of each legacy table with the service's and
        deletes the copy: only its own tables remain in the service.
        {env === "production" ? " It writes to the production database." : ""}
      </p>
      {env === "develop" && db.state === "missing" &&
        (db.notBuilt ? (
          <CodeFix projectId={projectId} module={module} moduleId={moduleId} db={db} onValidate={validate} />
        ) : (
          <div className="mt-3 flex items-center gap-4 rounded-lg border border-warn/40 bg-warn/10 px-4 py-3 text-sm">
            <p className="min-w-0 flex-1 text-warn">
              {module} has no develop database: {db.why}. It is created by the stack phase of a validation.
            </p>
            <Button variant="secondary" className="shrink-0" onClick={validate} disabled={!moduleId}>
              Validate {module}
            </Button>
          </div>
        ))}
      {env === "develop" && db.state === "validating" && (
        <p className="mt-3 rounded-lg border border-line px-3 py-2 text-sm text-muted">
          Validating {db.v.module_ids.length ? module : "the project"}
          {db.v.stage ? ` · ${db.v.stage}` : ""}… Migrate is enabled when it finishes.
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
          <span className="text-muted">Not migrated:</span>
          {skip.map((t) => (
            <span key={t} className="inline-flex items-center gap-1 rounded bg-elevated px-2 py-0.5 font-mono text-xs">
              {t}
              <button
                type="button"
                className="text-muted hover:text-danger"
                title={`Migrate ${t} again`}
                aria-label={`Migrate ${t} again`}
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
          <span className="text-muted">Rows without a reference are removed from:</span>
          {drop.map((r) => (
            <span key={r} className="inline-flex items-center gap-1 rounded bg-elevated px-2 py-0.5 font-mono text-xs">
              {r}
              <button
                type="button"
                className="text-muted hover:text-danger"
                title={`Stop removing them (the ones already removed come back when migrating again)`}
                aria-label={`Stop removing the rows without ${r}`}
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

/** What to do when the service does not build: bring its code up to date
 * (Rules → Plan → Code) or, if it already is, ask the AI for a fix; then
 * validate again. */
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
          `${module} does not build in the validation. Fix the code so it builds with the current rules and vocabulary, without changing its behavior. Build errors:\n${errors}`,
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
        {module} has no develop database: {db.why}.
      </p>
      <p className="mt-1 text-muted">
        The database is created by the stack phase of the validation, and to get there {module} has to build.
        {loaded &&
          (upToDate
            ? " Its rules, plan and code are up to date, so the failure is in the generated code."
            : " Its code is not up to date with its rules: that is why it does not build.")}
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
                    Fix plan requested.{" "}
                    <Link to={codeLink} className="text-link hover:underline">
                      Review and approve it in {module}
                    </Link>{" "}
                    and let it generate the code.
                  </>
                ) : (
                  <>Ask the AI for a plan that fixes it using the build errors (you review it before it is applied).</>
                )}
              </span>
              {!asked && (
                <Button className="shrink-0" onClick={askAi} disabled={busy}>
                  {busy ? "Requesting…" : "Ask the AI for a fix"}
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
                  {s.id === "rules" ? "Approve the rules" : s.id === "plan" ? "Plan and approve the plan" : "Generate the code"}
                  <span className="text-muted"> · {s.detail}</span>
                </span>
                {s === todo && (
                  <Link
                    to={codeLink}
                    className="inline-flex min-h-9 shrink-0 items-center rounded-lg bg-primary px-4 font-semibold text-white hover:bg-primary-hover"
                  >
                    Go to {module} in Code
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
              Come back here and validate again: Migrate is enabled when {module} builds.{" "}
              <Link to={`/p/${projectId}/verifier`} className="text-link hover:underline">
                See the errors
              </Link>
            </span>
            <Button
              variant="secondary"
              className="shrink-0"
              onClick={onValidate}
              disabled={!upToDate}
              title={upToDate ? undefined : `First bring the code of ${module} up to date: it would fail again`}
            >
              Validate again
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
      ? ["queued", "bg-elevated text-muted"]
      : outcome.state === "running"
        ? ["migrating…", "bg-primary/15 text-link"]
        : outcome.state === "failed" || !outcome.report.ok
          ? ["with errors", "bg-danger/15 text-danger"]
          : pendingOrphans
            ? ["migrated with warnings", "bg-warn/15 text-warn"]
            : ["migrated", "bg-ok/15 text-ok"];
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
                · {d.tables} tables in the copy · {secs(d.ms)}
              </span>
            </p>
            {d.error && <p className="text-danger">{d.error}</p>}
            {d.failed_term && (
              <div className="mt-2 flex items-center gap-3 rounded-lg border border-danger/40 bg-danger/10 px-3 py-2">
                <p className="min-w-0 flex-1">
                  Copying <span className="font-mono">{d.failed_term}</span> failed and nothing was migrated (the
                  script is one transaction). You can leave that table out and copy the rest.
                </p>
                <Button variant="secondary" className="shrink-0" disabled={busy} onClick={() => onIgnore(d.failed_term!)}>
                  Ignore and continue
                </Button>
              </div>
            )}
            {d.skipped && d.skipped.length > 0 && (
              <p className="text-muted">
                Not migrated (ignored): <span className="font-mono">{d.skipped.join(", ")}</span>
              </p>
            )}
            {d.warnings && <p className="text-warn">pg_restore warnings: {d.warnings}</p>}
            {d.checks.length > 0 && (
              <table className="mt-1 w-full text-left text-xs">
                <thead className="text-muted">
                  <tr>
                    <th className="py-1 pr-3 font-medium">Term</th>
                    <th className="py-1 pr-3 font-medium">Legacy table</th>
                    <th className="py-1 pr-3 text-right font-medium">Legacy</th>
                    <th className="py-1 pr-3 text-right font-medium">Service</th>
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
                        {c.error ?? (c.ok ? (c.dropped ? `match · ${c.dropped} removed for lacking a reference` : "equal") : "different")}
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

const fmt = (n: number) => n.toLocaleString("en");

/** A reference with rows pointing to something that does not exist: they were
 * migrated without it. They can be kept as is or removed from the service. */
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
  const rows = `${fmt(o.orphans)}${total != null ? ` of ${fmt(total)}` : ""} rows`;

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
        <span className="font-mono">{id}</span>: {fmt(o.dropped)} rows were removed from the service because they
        pointed to a <span className="font-mono">{o.target}</span> that does not exist in the legacy DB.
      </p>
    );
  }
  if (kept) {
    return (
      <p className="mt-2 text-warn">
        <span className="font-mono">{id}</span>: {rows} migrated without {o.target}.
      </p>
    );
  }
  return (
    <div className="mt-2 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2">
      <p className="text-warn">
        <span className="font-mono">{id}</span> — {rows} point to {o.target === o.term ? "another row" : `a ${o.target}`}{" "}
        that does not exist in the legacy DB (column <span className="font-mono">{o.legacy_column}</span>). They were
        migrated without {o.target} (<span className="font-mono">{o.attribute}</span> empty).
      </p>
      <div className="mt-2 flex flex-wrap gap-2">
        <Button variant="secondary" disabled={busy} onClick={() => setKept(true)}>
          Keep them as is
        </Button>
        <Button variant="danger" disabled={busy} onClick={() => onDrop(id)}>
          Remove those {fmt(o.orphans)} rows
        </Button>
      </div>
    </div>
  );
}
