// Migración por servicio: se elige el servicio y se ven sus conectores, las
// tablas legacy (de una o varias BD) que llenan las suyas y, por tabla, de
// qué columna sale cada campo. Se guarda en la base de datos de myfactory y
// se reutiliza cada vez que se vuelve a generar la migración.
import { useCallback, useEffect, useMemo, useState } from "react";

import { api, type Analysis, type Connector, type Module, type Step } from "../../api/client";
import {
  moduleSuggestions,
  type Link,
  type LinkReport,
  type ModuleMigration,
} from "../../lib/dbschema";
import { Button, Card, ErrorText, inputClass } from "../ui";
import { ConnectorsCard } from "./ConnectorsCard";
import { FieldsCard } from "./FieldsCard";
import type { LinkPair } from "./keys";
import { TablesCard } from "./TablesCard";

const ACTIVE = new Set(["queued", "running"]);
const LINK_PATH = /^databases\/[^/]+\/link$/;

export function ServiceMigration({
  projectId,
  modules,
  initialModule,
  steps,
  onImported,
}: {
  projectId: string;
  modules: Module[];
  initialModule: string | null;
  steps: Step[];
  onImported: (name: string, a: Analysis) => void;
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
    loadMig().catch((e: Error) => setError(e.message));
  }, [loadMig]);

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
    });

  const ownConnector = connectors.find((c) => c.kind === "service" && c.module === module);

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
        <div className="ml-auto flex gap-2">
          <Button variant="secondary" disabled={!dirty || busy !== null} onClick={() => mig && setLink(mig.link)}>
            Descartar
          </Button>
          <Button disabled={!dirty || busy !== null} onClick={save}>
            {busy === "save" ? "Guardando…" : "Guardar enlace"}
          </Button>
        </div>
      </div>
      <ErrorText error={error} />
      <ConnectorsCard
        projectId={projectId}
        module={module}
        connectors={connectors}
        onChanged={() => {
          loadConnectors().catch((e: Error) => setError(e.message));
          loadMig().catch((e: Error) => setError(e.message));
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
      {mig && link && (
        <>
          {mig.problems.length > 0 && (
            <ul className="list-disc rounded-lg border border-warn/40 bg-warn/10 py-2 pl-8 pr-3 text-sm text-warn">
              {mig.problems.map((p) => (
                <li key={p}>{p}</li>
              ))}
            </ul>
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
          <FieldsCard mig={mig} link={link} setLink={setLink} selected={selected} onSelect={setSelected} />
          <Card
            title="Migración de datos"
            actions={
              <Button
                disabled={!!dirty || busy !== null || sources.length === unapproved.length}
                onClick={generate}
              >
                {busy === "migration" ? "Generando…" : "Generar migración"}
              </Button>
            }
          >
            <p className="text-sm text-muted">
              Con el enlace guardado, escribe un script por base de datos legacy (
              <span className="font-mono">databases/&lt;bd&gt;/migration/{module}.sql</span>) que lee la BD
              legacy como el esquema <span className="font-mono">legacy__&lt;bd&gt;</span>. Se puede
              regenerar las veces que haga falta: el enlace se queda guardado.
              {dirty ? " Guarda antes los cambios." : ""}
            </p>
            {sources.length === 0 && (
              <p className="mt-2 text-sm text-muted">Aún no hay tablas legacy enlazadas con {module}.</p>
            )}
            {unapproved.length > 0 && (
              <p className="mt-2 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-sm text-warn">
                Sin reparto aprobado: {unapproved.join(", ")}. Apruébalo más abajo (Reparto de cada base de
                datos) para generar su migración.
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
    </>
  );
}
