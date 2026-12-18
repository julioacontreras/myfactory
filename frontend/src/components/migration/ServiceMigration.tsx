// Per-service migration, in three stages that unlock in order:
// 1. Configure: connectors, approved split of each legacy DB that gives
//    tables to the service, and its data copy.
// 2. Link: which legacy tables fill the service's tables and which column
//    each field comes from (stored in myfactory), and the generated migration.
// 3. Migrate: the data into the service DB (develop or production).
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import { api, type Analysis, type Connector, type Database, type Module, type Step } from "../../api/client";
import { migrationFlow, type MigrationStageId } from "../../lib/migrationFlow";
import {
  linkIssues,
  moduleSuggestions,
  type Link,
  type LinkReport,
  type ModuleMigration,
} from "../../lib/dbschema";
import { ModuleFlow, type FlowAction } from "../ModuleFlow";
import { Button, Card, ErrorText, inputClass } from "../ui";
import { ConnectorsCard } from "./ConnectorsCard";
import { FieldsCard } from "./FieldsCard";
import type { LinkPair } from "./keys";
import { MigrateCard, useDevDb, type MigrateState } from "./MigrateCard";
import { TablesCard } from "./TablesCard";

const generatedFor = (d: Database | undefined, module: string) =>
  !!d?.migration_files.some((f) => f.endsWith(`/migration/${module}.sql`));

const ACTIVE = new Set(["queued", "running"]);
const LINK_PATH = /^databases\/[^/]+\/link$/;

export function ServiceMigration({
  projectId,
  modules,
  initialModule,
  steps,
  databases,
  reparto,
  onImported,
  onDatabasesChanged,
}: {
  projectId: string;
  modules: Module[];
  initialModule: string | null;
  steps: Step[];
  /** The legacy DBs (approved split, data copy, written migration). */
  databases: Database[];
  /** The split of each legacy DB (from the page), for the module chosen above: shown in Configure. */
  reparto: (module: string) => ReactNode;
  onImported: (name: string, a: Analysis) => void;
  onDatabasesChanged: () => void;
}) {
  const [module, setModule] = useState<string>(
    () => (initialModule && modules.some((m) => m.name === initialModule) ? initialModule : modules[0]?.name) ?? "",
  );
  useEffect(() => {
    if (!module && modules[0]) setModule(modules[0].name);
  }, [module, modules]);
  const [connectors, setConnectors] = useState<Connector[]>([]);
  const [mig, setMig] = useState<ModuleMigration | null>(null);
  const [link, setLink] = useState<Link | null>(null);
  const [selected, setSelected] = useState<LinkPair | null>(null);
  const [reports, setReports] = useState<LinkReport[]>([]);
  const [jobs, setJobs] = useState<Analysis[]>([]);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [written, setWritten] = useState<string[]>([]);
  // Link saved after generating: the migration no longer matches it.
  const [stale, setStale] = useState(false);
  const [picked, setPicked] = useState<MigrationStageId | null>(null);
  const [migrated, setMigrated] = useState<MigrateState>({ state: "idle" });
  const moduleId = modules.find((m) => m.name === module)?.id ?? "";
  const devDb = useDevDb(projectId, module, moduleId);

  const loadConnectors = useCallback(
    () => api.listConnectors(projectId).then((r) => setConnectors(r.connectors)),
    [projectId],
  );
  const loadMig = useCallback(async () => {
    if (!module) return;
    const r = await api.getModuleMigration(projectId, module);
    const m = r.migration as unknown as ModuleMigration;
    setMig(m);
    setLink(m.link);
  }, [projectId, module]);
  // The latest link analysis of each legacy DB (what the AI proposes).
  const loadReports = useCallback(async () => {
    const all = (await api.listAnalyses(projectId, 100)).analyses.filter((a) => LINK_PATH.test(a.path));
    const latest = new Map<string, Analysis>();
    const done = new Map<string, Analysis>();
    for (const a of all) {
      if (!latest.has(a.path)) latest.set(a.path, a);
      if (a.status === "succeeded" && !done.has(a.path)) done.set(a.path, a);
    }
    setJobs([...latest.values()].filter((a) => ACTIVE.has(a.status)));
    setReports(
      await Promise.all(
        [...done.values()].map(async (a) => (await api.getAnalysis(a.id)).result as unknown as LinkReport),
      ),
    );
  }, [projectId]);

  useEffect(() => {
    loadConnectors().catch((e: Error) => setError(e.message));
    loadReports().catch((e: Error) => setError(e.message));
  }, [loadConnectors, loadReports]);
  useEffect(() => {
    setMig(null);
    setLink(null);
    setSelected(null);
    setWritten([]);
    setStale(false);
    setPicked(null);
    setMigrated({ state: "idle" });
    loadMig().catch((e: Error) => setError(e.message));
  }, [loadMig]);

  // An approved split or a saved copy (in Configure) changes what can be
  // linked: reload, without overwriting a link being edited.
  const dbSignature = databases.map((d) => `${d.name}:${d.approved_at ?? ""}:${d.dump_bytes}`).join("|");
  const editing = useRef(false);
  const seen = useRef(dbSignature);
  useEffect(() => {
    if (seen.current === dbSignature) return;
    seen.current = dbSignature;
    if (!editing.current) loadMig().catch((e: Error) => setError(e.message));
  }, [dbSignature, loadMig]);

  // When a link analysis (or a DB analysis) finishes, reload.
  const finished = useMemo(
    () => jobs.filter((j) => steps.some((s) => s.job_id === j.id && s.action === "analysis.finish")).length,
    [jobs, steps],
  );
  useEffect(() => {
    if (finished > 0) {
      loadReports().catch((e: Error) => setError(e.message));
      loadMig().catch((e: Error) => setError(e.message));
    }
  }, [finished, loadReports, loadMig]);
  const aiRunning = jobs.length > finished;

  const suggestions = useMemo(
    () => (mig && link ? moduleSuggestions(mig, link, reports) : []),
    [mig, link, reports],
  );
  const dirty = mig && link && JSON.stringify(link) !== JSON.stringify(mig.link);
  editing.current = !!dirty;
  // Problems of the link being edited (they update as they are fixed); the
  // server's ones (from saving) that are not recognized here are shown as text.
  const issues = useMemo(() => (mig && link ? linkIssues(mig, link) : []), [mig, link]);
  const serverOnly = !dirty && issues.length === 0 ? (mig?.problems ?? []) : [];
  const problemsRef = useRef<HTMLDivElement>(null);
  const fieldsRef = useRef<HTMLDivElement>(null);
  const fix = (db: string, table: string) => {
    setSelected({ db, table });
    fieldsRef.current?.scrollIntoView({ behavior: "smooth", block: "start" });
  };

  const run = async (what: string, f: () => Promise<void>) => {
    setBusy(what);
    setError(null);
    try {
      await f();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(null);
    }
  };
  const save = () =>
    run("save", async () => {
      if (!link) return;
      const r = await api.saveModuleLinks(projectId, module, link);
      const m = r.migration as unknown as ModuleMigration;
      setMig(m);
      setLink(m.link);
      setStale(true);
    });
  const relink = () =>
    run("relink", async () => {
      if (!mig) return;
      const started = await Promise.all(mig.databases.map((d) => api.linkDatabase(projectId, d.name)));
      setJobs(started);
    });
  // The migration is generated per legacy DB (one script per DB and service).
  const sources = useMemo(
    () => [...new Set((mig?.link.tables ?? []).map((t) => t.legacy_db ?? ""))].filter(Boolean),
    [mig],
  );
  const unapproved = sources.filter((n) => !mig?.databases.find((d) => d.name === n)?.approved);
  const generate = () =>
    run("migration", async () => {
      const files: string[] = [];
      for (const name of sources.filter((n) => !unapproved.includes(n))) {
        const d = await api.writeDatabaseMigration(projectId, name);
        files.push(...d.migration_files.filter((f) => f.endsWith(`/${module}.sql`) || f.endsWith("README.md")));
      }
      setWritten(files);
      setStale(false);
      onDatabasesChanged();
      // Generated: go to the next step (Migrate), which is now unlocked.
      setPicked(null);
    });

  const ownConnector = connectors.find((c) => c.kind === "service" && c.module === module);

  // What decides each step.
  const relevant = (mig?.databases ?? []).filter((d) => d.owned.length > 0);
  const info = (name: string) => databases.find((d) => d.name === name);
  const flow = migrationFlow({
    loading: !mig,
    configure: {
      relevant: relevant.map((d) => d.name),
      notApproved: relevant.filter((d) => !d.approved).map((d) => d.name),
      noDump: relevant.filter((d) => !info(d.name)?.dump_bytes).map((d) => d.name),
    },
    link: {
      tables: mig?.link.tables.length ?? 0,
      unready: sources.filter((n) => !mig?.databases.find((d) => d.name === n)?.approved || !info(n)?.dump_bytes),
      dirty: !!dirty,
      problems: issues.length || serverOnly.length,
      problemAt: issues[0]?.table.replace(/^public\./, ""),
      notGenerated: sources.filter((n) => !generatedFor(info(n), module)),
      stale,
      aiRunning: aiRunning || busy === "relink",
    },
    develop:
      devDb.db.state === "missing" ? { state: "missing", notBuilt: devDb.db.notBuilt } : { state: devDb.db.state },
    migrate: migrated,
  });
  const stageOf = (id: MigrationStageId) => flow.stages.find((s) => s.id === id)!;
  // Nothing picked (or the picked one is not reachable yet): the current step.
  const shown: MigrationStageId =
    picked && stageOf(picked).state !== "pending" ? picked : flow.current;

  // The action of the current step.
  const action: FlowAction | null = (() => {
    if (flow.current === "migrate" && devDb.db.state === "missing" && migrated.state === "idle")
      return devDb.db.notBuilt
        ? {
            label: "How to fix it",
            variant: "secondary",
            onClick: () => {
              setPicked("migrate");
              // After rendering the Migrate step, scroll to its fix steps.
              window.setTimeout(
                () => document.getElementById("migrate-fix")?.scrollIntoView({ behavior: "smooth", block: "start" }),
                50,
              );
            },
          }
        : {
            label: `Validate ${module}`,
            variant: "secondary",
            onClick: () => {
              setPicked("migrate");
              devDb.validate();
            },
          };
    if (flow.current !== "link" || !mig) return null;
    if (issues.length || serverOnly.length)
      return {
        label: issues.length ? "Fix" : "See the problem",
        variant: "secondary",
        onClick: () => {
          setPicked("link");
          if (issues[0]) fix(issues[0].db, issues[0].table);
          else problemsRef.current?.scrollIntoView({ behavior: "smooth", block: "center" });
        },
      };
    if (dirty)
      return {
        label: busy === "save" ? "Saving…" : "Save link",
        onClick: () => {
          setPicked("link");
          save();
        },
        disabled: busy !== null,
      };
    if (stageOf("link").state === "todo" && mig.link.tables.length > 0)
      return {
        label: busy === "migration" ? "Generating…" : "Generate migration",
        onClick: () => {
          setPicked("link");
          generate();
        },
        disabled: busy !== null || unapproved.length > 0,
        title: unapproved.length ? `No approved split: ${unapproved.join(", ")}` : undefined,
      };
    return null;
  })();

  if (modules.length === 0)
    return (
      <Card title="Per-service migration">
        <p className="text-sm text-muted">The project has no modules yet.</p>
      </Card>
    );
  return (
    <>
      <div className="flex flex-wrap items-center gap-3">
        <select
          aria-label="Service"
          className={`${inputClass} w-72 font-semibold`}
          value={module}
          disabled={migrated.state === "running"}
          onChange={(e) => {
            if (dirty && !window.confirm("This service has unsaved changes. Switch service?")) return;
            setModule(e.target.value);
          }}
        >
          {modules.map((m) => (
            <option key={m.id} value={m.name}>
              {m.name} ({m.kind})
            </option>
          ))}
        </select>
        <span className="text-sm text-muted">
          Service DB:{" "}
          {ownConnector ? (
            <span className="font-mono">{ownConnector.name}</span>
          ) : (
            "no connector"
          )}
        </span>
      </div>
      <ModuleFlow
        flow={flow}
        selected={shown}
        onSelect={(id) => {
          if (shown === "link" && id !== "link" && dirty && !window.confirm("The link has unsaved changes. Leave Link?"))
            return;
          setPicked(id);
        }}
        action={action}
        label={`Migration of ${module}`}
        lockPending
      />
      <ErrorText error={error} />
      {shown === "configure" && (
        <>
          <p className="text-sm text-muted">
            Connect the legacy databases, save their data copy and approve their split (which service owns
            each table). The service DB is only needed to migrate to production if it is not the server's
            one.
          </p>
          <ConnectorsCard
            projectId={projectId}
            module={module}
            connectors={connectors}
            onChanged={() => {
              loadConnectors().catch((e: Error) => setError(e.message));
              loadMig().catch((e: Error) => setError(e.message));
              onDatabasesChanged();
            }}
            onImported={(name, a) => {
              onImported(name, a);
              // Read: the AI links it to the services right away.
              api
                .linkDatabase(projectId, name)
                .then((j) => setJobs((cur) => [...cur, j]))
                .catch((e: Error) => setError(e.message));
            }}
          />
          {reparto(module)}
        </>
      )}
      {shown === "link" && mig && link && (
        <>
          <div className="flex flex-wrap items-center gap-2">
            <p className="text-sm text-muted">
              Which legacy tables fill those of {module} and which column each field comes from. Save it and
              generate the migration: it can be regenerated as many times as needed.
            </p>
            <div className="ml-auto flex gap-2">
              <Button variant="secondary" disabled={!dirty || busy !== null} onClick={() => setLink(mig.link)}>
                Discard
              </Button>
              <Button
                disabled={!dirty || busy !== null || issues.length > 0}
                title={issues.length ? "Fix the link problems first" : undefined}
                onClick={save}
              >
                {busy === "save" ? "Saving…" : "Save link"}
              </Button>
            </div>
          </div>
          {(issues.length > 0 || serverOnly.length > 0) && (
            <div ref={problemsRef} className="rounded-lg border border-danger/40 bg-danger/10 px-4 py-3 text-sm">
              <p className="font-semibold text-danger">
                {issues.length + serverOnly.length === 1
                  ? "There is a problem in the link"
                  : `There are ${issues.length + serverOnly.length} problems in the link`}
                : fix {issues.length + serverOnly.length === 1 ? "it" : "them"} and save to continue.
              </p>
              <ul className="mt-2 space-y-2">
                {issues.map((i) => (
                  <li key={`${i.db}|${i.table}|${i.column ?? ""}|${i.attribute ?? ""}|${i.message}`} className="flex gap-3">
                    <div className="min-w-0 flex-1">
                      <span className="font-mono">
                        {i.db}.{i.table}
                      </span>
                      <span className="text-danger">: {i.message}.</span>
                      <span className="block text-muted">{i.fix}</span>
                    </div>
                    <Button variant="secondary" className="shrink-0" onClick={() => fix(i.db, i.table)}>
                      Fix
                    </Button>
                  </li>
                ))}
                {serverOnly.map((p) => (
                  <li key={p} className="text-danger">
                    {p}
                  </li>
                ))}
              </ul>
            </div>
          )}
          <TablesCard
            mig={mig}
            link={link}
            setLink={setLink}
            suggestions={suggestions}
            selected={selected}
            onSelect={setSelected}
            aiRunning={aiRunning || busy === "relink"}
            onRelink={relink}
          />
          <div ref={fieldsRef} className="scroll-mt-4">
            <FieldsCard
              mig={mig}
              link={link}
              setLink={setLink}
              selected={selected}
              onSelect={setSelected}
              issues={issues}
            />
          </div>
          <Card
            title="Data migration"
            actions={
              <Button
                disabled={!!dirty || busy !== null || sources.length === 0 || unapproved.length > 0}
                title={dirty ? "Save the link first" : undefined}
                onClick={generate}
              >
                {busy === "migration" ? "Generating…" : "Generate migration"}
              </Button>
            }
          >
            <p className="text-sm text-muted">
              With the saved link, writes one script per legacy database (
              <span className="font-mono">databases/&lt;db&gt;/migration/{module}.sql</span>) that reads the legacy
              DB as the schema <span className="font-mono">legacy__&lt;db&gt;</span>.
              {dirty ? " Save the changes first." : ""}
              {stale ? " The link changed after it was generated: generate it again." : ""}
            </p>
            {sources.length === 0 && (
              <p className="mt-2 text-sm text-muted">No legacy tables linked to {module} yet.</p>
            )}
            {unapproved.length > 0 && (
              <p className="mt-2 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-sm text-warn">
                No approved split: {unapproved.join(", ")}. Approve it in Configure.
              </p>
            )}
            {written.length > 0 && (
              <ul className="mt-2 text-sm">
                {written.map((f) => (
                  <li key={f} className="font-mono text-ok">
                    {f}
                  </li>
                ))}
              </ul>
            )}
          </Card>
        </>
      )}
      {shown === "migrate" && (
        <MigrateCard
          key={module}
          projectId={projectId}
          module={module}
          moduleId={moduleId}
          hasServiceConnector={!!ownConnector}
          devDb={devDb}
          onState={setMigrated}
        />
      )}
    </>
  );
}
