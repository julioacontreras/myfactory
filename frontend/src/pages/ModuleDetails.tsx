// Detalles de un módulo: el análisis de su legacy (lenguajes, tamaño,
// endpoints, bases de datos, seguridad), sus variables de entorno (crear,
// editar y borrar; secreto o variable) y su Docker.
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

/** Una cifra con su etiqueta. */
function Stat({ label, value }: { label: string; value: string | number }) {
  return (
    <div className="rounded-lg border border-line px-3 py-2">
      <p className="text-xs text-muted">{label}</p>
      <p className="text-lg font-semibold">{value}</p>
    </div>
  );
}

/** El análisis del legacy del que sale el módulo. */
export function ModuleAnalysisCard({ module }: { module: Module }) {
  if (!module.source_path && !module.imported) {
    return (
      <Card title="Análisis">
        <p className="text-sm text-muted">
          Módulo nuevo, sin legacy: sus reglas salen de su plan. No hay
          análisis.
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
      title={module.source_path ? "Análisis del legacy" : "Análisis"}
      actions={
        module.analysis_id ? (
          <a
            href={api.analysisPdfUrl(module.analysis_id)}
            target="_blank"
            rel="noreferrer"
            className="text-sm text-link hover:underline"
          >
            Informe PDF
          </a>
        ) : undefined
      }
    >
      <p className="text-sm">
        {!module.source_path ? (
          <>
            Importado de un zip en <span className="font-mono">{module.path}/</span>, sin migrar
          </>
        ) : (
          <>
            {module.imported ? "Importado tal cual desde " : "Sale de "}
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
            ? "El análisis no guardó su resumen."
            : "El análisis de su carpeta aún no ha terminado (se ve en Analyze)."}
        </p>
      ) : (
        <>
          <div className="mt-3 grid grid-cols-2 gap-2 sm:grid-cols-4">
            <Stat label="Ficheros" value={num(totals.files)} />
            <Stat label="Líneas" value={num(totals.lines)} />
            <Stat label="Endpoints" value={num(totals.endpoints)} />
            <Stat
              label="Código duplicado"
              value={`${num(a.duplication_percent)} %`}
            />
          </div>
          {languages.length > 0 && (
            <p className="mt-3 text-sm">
              <span className="font-semibold">Lenguajes:</span>{" "}
              {languages
                .map(
                  (l) =>
                    `${str(l.name)}${l.percent ? ` (${num(l.percent)} %)` : ""}`,
                )
                .join(", ")}
            </p>
          )}
          <p className="mt-1 text-sm">
            <span className="font-semibold">Base de datos:</span>{" "}
            {databases.length === 0 ? (
              <span className="text-muted">
                no usa ninguna (por sus dependencias)
              </span>
            ) : (
              <>
                {databases.map((d) => DB_LABEL[d] ?? d).join(", ")}
                {serverSide && (
                  <span className="text-muted">
                    {" "}
                    → el módulo tiene la suya,{" "}
                    <span className="font-mono">{db}</span> (
                    {BACKING.postgres?.label}), en su compose
                  </span>
                )}
              </>
            )}
          </p>
          {security.available === true ? (
            <p className="mt-1 text-sm">
              <span className="font-semibold">Seguridad:</span>{" "}
              <span
                className={
                  num(sev.CRITICAL) + num(sev.HIGH) > 0 ? "text-danger" : ""
                }
              >
                críticas {num(sev.CRITICAL)} · altas {num(sev.HIGH)}
              </span>{" "}
              · medias {num(sev.MEDIUM)} · bajas {num(sev.LOW)} ·{" "}
              <span className={num(security.secrets) > 0 ? "text-danger" : ""}>
                secretos en el código {num(security.secrets)}
              </span>
            </p>
          ) : (
            <p className="mt-1 text-sm text-muted">
              Sin análisis de vulnerabilidades.
            </p>
          )}
          {num(a.accessibility_issues) > 0 && (
            <p className="mt-1 text-sm">
              <span className="font-semibold">Accesibilidad:</span>{" "}
              {num(a.accessibility_issues)} problemas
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
        {modulesLoaded ? "Este módulo no existe o se ha borrado." : "Cargando…"}{" "}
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
