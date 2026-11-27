// Migración por servicio, en tres etapas que se desbloquean en orden:
// 1. Configurar: conectores, reparto aprobado de cada BD legacy que da tablas
//    al servicio y su copia con datos.
// 2. Linkar: qué tablas legacy llenan las del servicio y de qué columna sale
//    cada campo (se guarda en myfactory) y la migración generada.
// 3. Migrar: los datos a la BD del servicio (develop o production).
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
  /** Las BD legacy (reparto aprobado, copia con datos, migración escrita). */
  databases: Database[];
  /** El reparto de cada BD legacy (de la página), para el módulo elegido arriba: va en Configurar. */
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
  // Enlace guardado después de generar: la migración ya no es la suya.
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
  // El último análisis de enlace de cada BD legacy (lo que propone la IA).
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

  // Un reparto aprobado o una copia guardada (en Configurar) cambian lo que
  // se puede enlazar: se recarga, sin pisar un enlace a medio editar.
  const dbSignature = databases.map((d) => `${d.name}:${d.approved_at ?? ""}:${d.dump_bytes}`).join("|");
  const editing = useRef(false);
  const seen = useRef(dbSignature);
  useEffect(() => {
    if (seen.current === dbSignature) return;
    seen.current = dbSignature;
    if (!editing.current) loadMig().catch((e: Error) => setError(e.message));
  }, [dbSignature, loadMig]);

  // Cuando acaba un análisis de enlace (o de una BD), se recarga.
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
  // Los problemas del enlace que se edita (se ven al arreglarlos); los del
  // servidor (del guardado) que no se reconocen aquí van en texto.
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
  // La migración se genera por BD legacy (un script por BD y servicio).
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
      // Generada: al paso siguiente (Migrar), que ya se desbloquea.
      setPicked(null);
    });

  const ownConnector = connectors.find((c) => c.kind === "service" && c.module === module);

  // Lo que decide cada paso.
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
  // Sin elegir (o si lo elegido aún no toca), el paso en curso.
  const shown: MigrationStageId =
    picked && stageOf(picked).state !== "pending" ? picked : flow.current;

  // La acción del paso en curso.
  const action: FlowAction | null = (() => {
    if (flow.current === "migrate" && devDb.db.state === "missing" && migrated.state === "idle")
      return devDb.db.notBuilt
        ? {
            label: "Cómo arreglarlo",
            variant: "secondary",
            onClick: () => {
              setPicked("migrate");
              // Tras pintar el paso Migrar, a sus pasos para arreglarlo.
              window.setTimeout(
                () => document.getElementById("migrate-fix")?.scrollIntoView({ behavior: "smooth", block: "start" }),
                50,
              );
            },
          }
        : {
            label: `Validar ${module}`,
            variant: "secondary",
            onClick: () => {
              setPicked("migrate");
              devDb.validate();
            },
          };
    if (flow.current !== "link" || !mig) return null;
    if (issues.length || serverOnly.length)
      return {
        label: issues.length ? "Arreglar" : "Ver el problema",
        variant: "secondary",
        onClick: () => {
          setPicked("link");
          if (issues[0]) fix(issues[0].db, issues[0].table);
          else problemsRef.current?.scrollIntoView({ behavior: "smooth", block: "center" });
        },
      };
    if (dirty)
      return {
        label: busy === "save" ? "Guardando…" : "Guardar enlace",
        onClick: () => {
          setPicked("link");
          save();
        },
        disabled: busy !== null,
      };
    if (stageOf("link").state === "todo" && mig.link.tables.length > 0)
      return {
        label: busy === "migration" ? "Generando…" : "Generar migración",
        onClick: () => {
          setPicked("link");
          generate();
        },
        disabled: busy !== null || unapproved.length > 0,
        title: unapproved.length ? `Sin reparto aprobado: ${unapproved.join(", ")}` : undefined,
      };
    return null;
  })();

  if (modules.length === 0)
    return (
      <Card title="Migración por servicio">
        <p className="text-sm text-muted">El proyecto aún no tiene módulos.</p>
      </Card>
    );
  return (
    <>
      <div className="flex flex-wrap items-center gap-3">
        <select
          aria-label="Servicio"
          className={`${inputClass} w-72 font-semibold`}
          value={module}
          disabled={migrated.state === "running"}
          onChange={(e) => {
            if (dirty && !window.confirm("Hay cambios sin guardar en este servicio. ¿Cambiar de servicio?")) return;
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
          BD del servicio:{" "}
          {ownConnector ? (
            <span className="font-mono">{ownConnector.name}</span>
          ) : (
            "sin conector"
          )}
        </span>
      </div>
      <ModuleFlow
        flow={flow}
        selected={shown}
        onSelect={(id) => {
          if (shown === "link" && id !== "link" && dirty && !window.confirm("Hay cambios sin guardar en el enlace. ¿Salir de Linkar?"))
            return;
          setPicked(id);
        }}
        action={action}
        label={`Migración de ${module}`}
        lockPending
      />
      <ErrorText error={error} />
      {shown === "configure" && (
        <>
          <p className="text-sm text-muted">
            Conecta las bases de datos legacy, guarda su copia con datos y aprueba su reparto (qué servicio es
            dueño de cada tabla). La BD del servicio solo hace falta para migrar a production si no es la del
            servidor.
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
              // Leída: la IA la enlaza enseguida con los servicios.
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
              Qué tablas legacy llenan las de {module} y de qué columna sale cada campo. Guárdalo y genera la
              migración: se puede regenerar las veces que haga falta.
            </p>
            <div className="ml-auto flex gap-2">
              <Button variant="secondary" disabled={!dirty || busy !== null} onClick={() => setLink(mig.link)}>
                Descartar
              </Button>
              <Button
                disabled={!dirty || busy !== null || issues.length > 0}
                title={issues.length ? "Arregla antes los problemas del enlace" : undefined}
                onClick={save}
              >
                {busy === "save" ? "Guardando…" : "Guardar enlace"}
              </Button>
            </div>
          </div>
          {(issues.length > 0 || serverOnly.length > 0) && (
            <div ref={problemsRef} className="rounded-lg border border-danger/40 bg-danger/10 px-4 py-3 text-sm">
              <p className="font-semibold text-danger">
                {issues.length + serverOnly.length === 1
                  ? "Hay un problema en el enlace"
                  : `Hay ${issues.length + serverOnly.length} problemas en el enlace`}
                : arréglalo{issues.length + serverOnly.length === 1 ? "" : "s"} y guarda para seguir.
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
                      Arreglar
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
            title="Migración de datos"
            actions={
              <Button
                disabled={!!dirty || busy !== null || sources.length === 0 || unapproved.length > 0}
                title={dirty ? "Guarda antes el enlace" : undefined}
                onClick={generate}
              >
                {busy === "migration" ? "Generando…" : "Generar migración"}
              </Button>
            }
          >
            <p className="text-sm text-muted">
              Con el enlace guardado, escribe un script por base de datos legacy (
              <span className="font-mono">databases/&lt;bd&gt;/migration/{module}.sql</span>) que lee la BD
              legacy como el esquema <span className="font-mono">legacy__&lt;bd&gt;</span>.
              {dirty ? " Guarda antes los cambios." : ""}
              {stale ? " El enlace cambió después de generarla: vuelve a generarla." : ""}
            </p>
            {sources.length === 0 && (
              <p className="mt-2 text-sm text-muted">Aún no hay tablas legacy enlazadas con {module}.</p>
            )}
            {unapproved.length > 0 && (
              <p className="mt-2 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-sm text-warn">
                Sin reparto aprobado: {unapproved.join(", ")}. Apruébalo en Configurar.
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
