// Module details: the analysis of its legacy (languages, size,
// endpoints, databases, security), its environment variables (create,
// edit and delete; secret or variable) and its Docker.
import { useEffect } from "react";
import { Link, useOutletContext, useParams } from "react-router";

import { api, type Module } from "../api/client";
import type { ProjectContext } from "../components/Layout";
import { ModuleDockerCard } from "../components/ModuleDocker";
import { ModuleStatusBadge } from "../components/ModuleStatus";
import { ModuleValuesCard } from "../components/ModuleValues";
import { Card } from "../components/ui";
import { useSteps } from "../hooks/useSteps";
import { BACKING } from "../lib/docker";
import { MODULE_KIND_LABEL } from "../lib/report";

type Obj = Record<string, unknown>;
const obj = (v: unknown): Obj =>
  v && typeof v === "object" && !Array.isArray(v) ? (v as Obj) : {};
const arr = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);
const num = (v: unknown): number => (typeof v === "number" ? v : 0);
const str = (v: unknown): string => (typeof v === "string" ? v : "");

const DB_LABEL: Record<string, string> = {
  postgres: "PostgreSQL",
  mysql: "MySQL",
  mongodb: "MongoDB",
  redis: "Redis",
  sqlite: "SQLite",
  sqlserver: "SQL Server",
  oracle: "Oracle",
};

/** A figure with its label. */
function Stat({ label, value }: { label: string; value: string | number }) {
  return (
    <div className="rounded-lg border border-line px-3 py-2">
      <p className="text-xs text-muted">{label}</p>
      <p className="text-lg font-semibold">{value}</p>
    </div>
  );
}

/** The analysis of the legacy the module comes from. */
export function ModuleAnalysisCard({ module }: { module: Module }) {
  if (!module.source_path && !module.imported) {
    return (
      <Card title="Analysis">
        <p className="text-sm text-muted">
          New module, no legacy: its rules come from its plan. There is no
          analysis.
        </p>
      </Card>
    );
  }
  const a = obj(module.analysis);
  const totals = obj(a.totals);
  const security = obj(a.security);
  const sev = obj(security.by_severity);
  const languages = arr(a.languages).map((l) => obj(l));
  const databases = arr(a.databases).map(str).filter(Boolean);
  const db = module.name.replace(/-/g, "_");
  const serverSide = module.kind !== "frontend";
  return (
    <Card
      title={module.source_path ? "Legacy analysis" : "Analysis"}
      actions={
        module.analysis_id ? (
          <a
            href={api.analysisPdfUrl(module.analysis_id)}
            target="_blank"
            rel="noreferrer"
            className="text-sm text-link hover:underline"
          >
            PDF report
          </a>
        ) : undefined
      }
    >
      <p className="text-sm">
        {!module.source_path ? (
          <>
            Imported from a zip into <span className="font-mono">{module.path}/</span>, not migrated
          </>
        ) : (
          <>
            {module.imported ? "Imported as is from " : "Comes from "}
            <span className="font-mono">{module.source_path}/</span>
          </>
        )}
        {str(obj(a.architecture).summary) && (
          <span className="text-muted">
            {" "}
            · {str(obj(a.architecture).summary)}
          </span>
        )}
      </p>
      {Object.keys(a).length === 0 ? (
        <p className="mt-3 text-sm text-muted">
          {module.source_path
            ? "The analysis did not save its summary."
            : "The analysis of its folder has not finished yet (see Analyze)."}
        </p>
      ) : (
        <>
          <div className="mt-3 grid grid-cols-2 gap-2 sm:grid-cols-4">
            <Stat label="Files" value={num(totals.files)} />
            <Stat label="Lines" value={num(totals.lines)} />
            <Stat label="Endpoints" value={num(totals.endpoints)} />
            <Stat
              label="Duplicated code"
              value={`${num(a.duplication_percent)} %`}
            />
          </div>
          {languages.length > 0 && (
            <p className="mt-3 text-sm">
              <span className="font-semibold">Languages:</span>{" "}
              {languages
                .map(
                  (l) =>
                    `${str(l.name)}${l.percent ? ` (${num(l.percent)} %)` : ""}`,
                )
                .join(", ")}
            </p>
          )}
          <p className="mt-1 text-sm">
            <span className="font-semibold">Database:</span>{" "}
            {databases.length === 0 ? (
              <span className="text-muted">
                uses none (based on its dependencies)
              </span>
            ) : (
              <>
                {databases.map((d) => DB_LABEL[d] ?? d).join(", ")}
                {serverSide && (
                  <span className="text-muted">
                    {" "}
                    → the module has its own,{" "}
                    <span className="font-mono">{db}</span> (
                    {BACKING.postgres?.label}), in its compose
                  </span>
                )}
              </>
            )}
          </p>
          {security.available === true ? (
            <p className="mt-1 text-sm">
              <span className="font-semibold">Security:</span>{" "}
              <span
                className={
                  num(sev.CRITICAL) + num(sev.HIGH) > 0 ? "text-danger" : ""
                }
              >
                critical {num(sev.CRITICAL)} · high {num(sev.HIGH)}
              </span>{" "}
              · medium {num(sev.MEDIUM)} · low {num(sev.LOW)} ·{" "}
              <span className={num(security.secrets) > 0 ? "text-danger" : ""}>
                secrets in code {num(security.secrets)}
              </span>
            </p>
          ) : (
            <p className="mt-1 text-sm text-muted">
              No vulnerability analysis.
            </p>
          )}
          {num(a.accessibility_issues) > 0 && (
            <p className="mt-1 text-sm">
              <span className="font-semibold">Accessibility:</span>{" "}
              {num(a.accessibility_issues)} issues
            </p>
          )}
        </>
      )}
    </Card>
  );
}

export function ModuleDetails() {
  const { moduleId = "" } = useParams();
  const {
    project,
    modules,
    modulesLoaded,
    module: selected,
    selectModule,
  } = useOutletContext<ProjectContext>();
  const module = modules.find((m) => m.id === moduleId) ?? null;
  const { steps } = useSteps(project.id);
  useEffect(() => {
    if (module && selected?.id !== module.id) selectModule(module.id);
  }, [module, selected?.id, selectModule]);

  if (!module) {
    return (
      <p className="text-sm text-muted">
        {modulesLoaded ? "This module does not exist or has been deleted." : "Loading…"}{" "}
        <Link to=".." relative="path" className="text-link hover:underline">
          ← Modules
        </Link>
      </p>
    );
  }
  return (
    <>
      <p className="mb-2 text-sm">
        <Link to=".." relative="path" className="text-link hover:underline">
          ← {module.name}
        </Link>
      </p>
      <div className="mb-6 flex flex-wrap items-center gap-3">
        <h2 className="font-mono text-xl font-semibold">{module.name}/</h2>
        <span className="rounded bg-elevated px-1.5 py-0.5 text-xs">
          {MODULE_KIND_LABEL[module.kind] ?? module.kind}
        </span>
        <ModuleStatusBadge
          status={module.status}
          detail={module.status_detail}
        />
      </div>
      <div className="space-y-6">
        <ModuleAnalysisCard module={module} />
        <ModuleValuesCard projectId={project.id} moduleId={module.id} />
        <ModuleDockerCard moduleId={module.id} steps={steps} />
      </div>
    </>
  );
}
