// Cliente de myfactory-api. Los tipos salen de schema.d.ts, generado a partir
// del OpenAPI de la API (`npm run gen:api`).
import type { components } from "./schema";

type S = components["schemas"];
export type Project = S["Project"];
export type ProjectPage = S["ProjectPage"];
export type Module = S["Module"];
export type ModuleIn = S["ModuleIn"];
export type ModuleList = S["ModuleList"];
export type ModuleKind = "frontend" | "api" | "service";
/** Entorno de Data: el sandbox (última validación) o el servidor. */
export type DataEnv = "develop" | "production";
export type LlmSettings = S["LlmSettings"];
export type LlmUsage = S["LlmUsageSummary"];
export type Value = S["ProjectValue"];
export type ValueIn = S["ValueIn"];
export type FileList = S["FileList"];
export type FileEntry = S["FileEntry"];
export type FileContent = S["FileContent"];
export type Import = S["Import"];
export type GitRepo = S["GitRepo"];
export type GitRepoIn = S["GitRepoIn"];
export type Rollback = S["Rollback"];
export type Step = S["Step"];
export type StepPage = S["StepPage"];
export type Analysis = S["Analysis"];
export type Graph = S["Graph"];
export type GraphNode = S["GraphNode"];
export type GraphEdge = S["GraphEdge"];
export type CodePlan = S["CodePlan"];
export type CodeTask = S["CodeTask"];
export type FactoryHealth = S["FactoryHealth"];
export type DistillOverview = S["DistillOverview"];
export type DistillExample = S["DistillExample"];
export type DistillExampleList = S["DistillExampleList"];
export type DistillFailure = S["DistillFailure"];
export type DistillDataset = S["DistillDataset"];
export type DistillVersion = S["DistillVersion"];
export type DistillJob = S["DistillJob"];
export type BackfillStarted = S["BackfillStarted"];
export type FreedMemory = S["FreedMemory"];
export type ShipRun = S["ShipRun"];
export type ModuleShip = S["ModuleShip"];
export type Preview = S["Preview"];
export type ModuleIr = S["ModuleIr"];
export type MigrationRun = S["MigrationRun"];
export type ShipModule = S["ShipModule"];
export type Deploy = S["Deploy"];
export type Ticket = S["Ticket"];
export type TicketList = S["TicketList"];
export type JiraCheck = S["JiraCheck"];
export type Board = S["Board"];
export type BoardTask = S["BoardTask"];
export type BoardSettings = S["BoardSettings"];
export type RepoInstruction = S["RepoInstruction"];
export type BoardTaskLog = S["BoardTaskLog"];
export type BoardLogLine = S["BoardLogLine"];
export type ModuleRules = S["ModuleRules"];
export type RulesExtraction = S["RulesExtraction"];
export type ModuleRulesSaved = S["ModuleRulesSaved"];
export type ModuleEndpoint = S["ModuleEndpoint"];
export type ModuleEndpoints = S["ModuleEndpoints"];
export type ModuleEndpointsSaved = S["ModuleEndpointsSaved"];
export type Validation = S["Validation"];
export type MigrationCheck = S["MigrationCheck"];
export type ValidationCase = S["ValidationCase"];
export type ValidationModule = S["ValidationModule"];
export type LogLine = S["LogLine"];
export type LogPage = S["LogPage"];
export type Database = S["Database"];
export type DatabaseImported = S["DatabaseImported"];
export type LegacyDatabase = S["LegacyDatabase"];
export type DatabaseComparison = S["DatabaseComparison"];
export type DatabaseSchema = S["DatabaseSchema"];
export type DatabaseSchemaPlan = S["DatabaseSchemaPlan"];
export type SplitVerification = S["SplitVerification"];
/** Una tabla que un módulo necesita, según su IR. */
export type TableLink = {
  table: string;
  role: "own" | "read" | "child";
  terms: string[];
  reason: string;
  current_owner?: string | null;
};
export type TableLinks = Omit<S["TableLinks"], "tables" | "cross_reads"> & {
  tables: TableLink[];
  cross_reads: { table: string; owner: string; terms: string[] }[];
};
export type Connector = S["Connector"];
export type ConnectorIn = S["ConnectorIn"];
export type ConnectorSaved = S["ConnectorSaved"];
export type ModuleMigrationOut = S["ModuleMigration"];
export type ServiceDataOut = S["ServiceData"];
export type Flow = S["Flow"];
export type FlowHop = S["FlowHop"];
export type LogCollection = S["LogCollection"];

/** Error de la API, con el mensaje de `detail`. */
export class ApiError extends Error {
  constructor(
    public status: number,
    message: string,
  ) {
    super(message);
  }
}

async function request<T>(
  method: string,
  path: string,
  body?: unknown,
): Promise<T> {
  const init: RequestInit = { method, headers: {} };
  if (body instanceof FormData) {
    init.body = body;
  } else if (body !== undefined) {
    init.body = JSON.stringify(body);
    init.headers = { "Content-Type": "application/json" };
  }
  const res = await fetch(path, init);
  if (!res.ok) {
    let detail = res.statusText;
    try {
      const data = await res.json();
      if (typeof data?.detail === "string") detail = data.detail;
      else if (Array.isArray(data?.detail))
        detail = data.detail.map((d: { msg: string }) => d.msg).join("; ");
    } catch {
      // respuesta sin JSON
    }
    throw new ApiError(res.status, detail);
  }
  return (res.status === 204 ? undefined : await res.json()) as T;
}

const enc = encodeURIComponent;
const p = (id: string) => `/api/projects/${enc(id)}`;
const m = (id: string) => `/api/modules/${enc(id)}`;
const qs = (params: Record<string, string | number | boolean | undefined>) => {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(params))
    if (v !== undefined && v !== "") q.set(k, String(v));
  const s = q.toString();
  return s ? `?${s}` : "";
};

export const api = {
  listProjects: () =>
    request<ProjectPage>("GET", "/api/projects?page_size=200"),
  createProject: (name: string) =>
    request<Project>("POST", "/api/projects", { name }),
  getProject: (id: string) => request<Project>("GET", p(id)),
  deleteProject: (id: string) => request<void>("DELETE", p(id)),

  listModules: (id: string) => request<ModuleList>("GET", `${p(id)}/modules`),
  /** Crea módulos en un solo commit. Con `analysisId`, confirma los que propuso ese análisis. */
  createModules: (id: string, modules: ModuleIn[], analysisId?: string) =>
    request<ModuleList>("POST", `${p(id)}/modules`, {
      modules,
      analysis_id: analysisId,
    }),
  /** Módulo importado tal cual desde un zip: su código va directo a su carpeta, sin legacy ni migración. */
  importModule: (id: string, name: string, kind: ModuleKind, file: File) => {
    const form = new FormData();
    form.append("file", file);
    return request<ModuleList>("POST", `${p(id)}/modules/import${qs({ name, kind })}`, form);
  },
  updateModule: (
    moduleId: string,
    patch: { kind?: ModuleKind; plan_markdown?: string },
  ) => request<Module>("PATCH", `${m(moduleId)}`, patch),
  deleteModule: (moduleId: string) => request<void>("DELETE", m(moduleId)),
  renameModule: (moduleId: string, name: string) =>
    request<Module>("POST", `${m(moduleId)}/rename`, { name }),
  /** Reglas del módulo (rules/ en main), su aprobación y la última extracción. */
  getModuleRules: (moduleId: string) =>
    request<ModuleRules>("GET", `${m(moduleId)}/rules`),
  /** Extrae otra vez las reglas desde los hechos del análisis (quita la aprobación). */
  extractModuleRules: (moduleId: string) =>
    request<RulesExtraction>("POST", `${m(moduleId)}/rules/extract`),
  stopModuleRules: (moduleId: string) =>
    request<RulesExtraction>("POST", `${m(moduleId)}/rules/stop`),
  /** Guarda reglas editadas (solo los ficheros que cambian); quita la aprobación. */
  saveModuleRules: (moduleId: string, files: Record<string, unknown>) =>
    request<ModuleRulesSaved>("PUT", `${m(moduleId)}/rules`, { files }),
  /** Editor del schema de un servicio: sus tablas según el vocabulario, y el commit de main. */
  getModuleSchema: (moduleId: string) => request<DatabaseSchema>("GET", `${m(moduleId)}/schema`),
  /** Compara las tablas del servicio con las editadas: diff, SQL y problemas. No escribe nada. */
  planModuleSchema: (moduleId: string, schema: unknown, renames: unknown) =>
    request<DatabaseSchemaPlan>("POST", `${m(moduleId)}/schema/plan`, { schema, renames }),
  /** Guarda el schema editado como vocabulary.json; quita la aprobación. 409 si cambió. */
  saveModuleSchema: (
    moduleId: string,
    body: { base_commit: string; schema: unknown; renames: unknown; message: string },
  ) => request<ModuleRulesSaved>("PUT", `${m(moduleId)}/schema`, body),
  /** Endpoints de una api para el paso Plan: si están elegidos y si ya se implementaron. */
  getModuleEndpoints: (moduleId: string) =>
    request<ModuleEndpoints>("GET", `${m(moduleId)}/endpoints`),
  /** Guarda los endpoints que se implementan (rules/endpoints.json); no quita la aprobación. */
  saveModuleEndpoints: (moduleId: string, selected: string[]) =>
    request<ModuleEndpointsSaved>("PUT", `${m(moduleId)}/endpoints`, { selected }),
  /** Zip con la carpeta del módulo tal como está en main (para descargarlo). */
  moduleZipUrl: (moduleId: string) => `${m(moduleId)}/export.zip`,
  /** Aprueba las reglas tal como están en main; después se puede generar. */
  approveModuleRules: (moduleId: string) =>
    request<Module>("POST", `${m(moduleId)}/rules/approve`),

  getLlmSettings: (id: string) =>
    request<LlmSettings>("GET", `${p(id)}/settings/llm`),
  getLlmUsage: (id: string) =>
    request<LlmUsage>("GET", `${p(id)}/settings/llm/usage`),
  updateLlmSettings: (id: string, overrides: Record<string, unknown>) =>
    request<LlmSettings>("PUT", `${p(id)}/settings/llm`, { overrides }),

  listValues: (id: string) => request<Value[]>("GET", `${p(id)}/values`),
  setValue: (id: string, name: string, body: ValueIn) =>
    request<Value>("PUT", `${p(id)}/values/${enc(name)}`, body),
  deleteValue: (id: string, name: string) =>
    request<void>("DELETE", `${p(id)}/values/${enc(name)}`),
  /** Variables de entorno de un módulo (sin las compartidas del proyecto). */
  listModuleValues: (moduleId: string) =>
    request<Value[]>("GET", `${m(moduleId)}/values`),
  setModuleValue: (
    moduleId: string,
    name: string,
    body: { value: string; is_secret: boolean },
  ) => request<Value>("PUT", `${m(moduleId)}/values/${enc(name)}`, body),
  deleteModuleValue: (moduleId: string, name: string) =>
    request<void>("DELETE", `${m(moduleId)}/values/${enc(name)}`),

  /** Importa un zip en legacy/<name>/ (sin nombre, el del fichero). */
  importZip: (id: string, file: File, name = "") => {
    const form = new FormData();
    form.append("file", file);
    return request<Import>("POST", `${p(id)}/import${qs({ name })}`, form);
  },
  /** Repositorios git del proyecto. El token se guarda cifrado y no vuelve (solo `token_hint`). */
  listGitRepos: (id: string) => request<{ repos: GitRepo[] }>("GET", `${p(id)}/git-repos`),
  createGitRepo: (id: string, body: GitRepoIn) => request<GitRepo>("POST", `${p(id)}/git-repos`, body),
  updateGitRepo: (id: string, name: string, body: GitRepoIn) =>
    request<GitRepo>("PUT", `${p(id)}/git-repos/${enc(name)}`, body),
  deleteGitRepo: (id: string, name: string) => request<void>("DELETE", `${p(id)}/git-repos/${enc(name)}`),
  testGitRepo: (id: string, name: string) => request<GitRepo>("POST", `${p(id)}/git-repos/${enc(name)}/test`),
  /** Trae la rama del repositorio a legacy/<name>/ (sin historial) y hace el commit. */
  syncGitRepo: (id: string, name: string) => request<Import>("POST", `${p(id)}/git-repos/${enc(name)}/sync`),
  listFiles: (id: string, prefix = "", commit = "") =>
    request<FileList>("GET", `${p(id)}/files${qs({ prefix, commit })}`),
  readFile: (id: string, path: string, commit = "") =>
    request<FileContent>(
      "GET",
      `${p(id)}/files/content${qs({ path, commit })}`,
    ),
  rollback: (id: string, target_commit: string, reason: string) =>
    request<Rollback>("POST", `${p(id)}/rollback`, { target_commit, reason }),

  /** Sube el DDL de una base de datos a databases/<name>/ y encola su análisis. */
  importDatabase: (id: string, name: string, file: File) => {
    const form = new FormData();
    form.append("file", file);
    return request<DatabaseImported>("POST", `${p(id)}/databases${qs({ name })}`, form);
  },
  /** Compara el schema de `name` con el de `to` y el SQL de una a otra. No escribe nada. */
  compareDatabases: (id: string, name: string, to: string) =>
    request<DatabaseComparison>("GET", `${p(id)}/databases/${enc(name)}/compare${qs({ to })}`),
  /** Editor del schema: el schema.sql de main como Schema, y su commit. */
  getDatabaseSchema: (id: string, name: string) =>
    request<DatabaseSchema>("GET", `${p(id)}/databases/${enc(name)}/schema`),
  /** Compara el schema guardado con el editado: diff, SQL y problemas. No escribe nada. */
  planDatabaseSchema: (id: string, name: string, schema: unknown, renames: unknown) =>
    request<DatabaseSchemaPlan>("POST", `${p(id)}/databases/${enc(name)}/schema/plan`, { schema, renames }),
  /** Guarda el schema editado: schema.sql y changes/<fecha>.sql en un commit. 409 si cambió. */
  saveDatabaseSchema: (
    id: string,
    name: string,
    body: { base_commit: string; schema: unknown; renames: unknown; message: string },
  ) => request<DatabaseImported>("PUT", `${p(id)}/databases/${enc(name)}/schema`, body),
  /** Verifica un reparto (aunque no esté guardado) con la IR de cada servicio. */
  verifyDatabaseSplit: (id: string, name: string, split?: unknown) =>
    request<SplitVerification>("POST", `${p(id)}/databases/${enc(name)}/verify`, { split }),
  /** «Linkar tablas»: las tablas que necesita un módulo según su IR. No guarda nada. */
  linkModuleTables: (id: string, name: string, module: string, split?: unknown) =>
    request<TableLinks>("POST", `${p(id)}/databases/${enc(name)}/link-tables`, { module, split }),
  listDatabases: (id: string) => request<{ databases: Database[] }>("GET", `${p(id)}/databases`),
  getDatabase: (id: string, name: string) => request<Database>("GET", `${p(id)}/databases/${enc(name)}`),
  saveDatabaseSplit: (id: string, name: string, split: unknown) =>
    request<Database>("PUT", `${p(id)}/databases/${enc(name)}/split`, { split }),
  approveDatabaseSplit: (id: string, name: string) =>
    request<Database>("POST", `${p(id)}/databases/${enc(name)}/approve`),
  connectDatabase: (id: string, name: string, url: string) =>
    request<DatabaseImported>("POST", `${p(id)}/databases/connect`, { name, url }),
  detectLegacyDatabases: (id: string) =>
    request<{ databases: LegacyDatabase[] }>("GET", `${p(id)}/legacy-databases`),
  importLegacyDatabase: (id: string, body: { name: string; kind: string; path: string }) =>
    request<DatabaseImported>("POST", `${p(id)}/legacy-databases`, body),
  writeDatabaseMigration: (id: string, name: string) =>
    request<Database>("POST", `${p(id)}/databases/${enc(name)}/migration`),
  /** Encola la propuesta de enlace de la BD con las de los servicios (análisis `databases/<n>/link`). */
  linkDatabase: (id: string, name: string) =>
    request<Analysis>("POST", `${p(id)}/databases/${enc(name)}/link`),
  /** Guarda el enlace revisado de la BD (en Postgres). */
  saveDatabaseLink: (id: string, name: string, link: unknown) =>
    request<Database>("PUT", `${p(id)}/databases/${enc(name)}/link`, { link }),

  /** Conectores: BD legacy y de los servicios. La URL se guarda cifrada y no vuelve. */
  listConnectors: (id: string) => request<{ connectors: Connector[] }>("GET", `${p(id)}/connectors`),
  createConnector: (id: string, body: ConnectorIn) =>
    request<ConnectorSaved>("POST", `${p(id)}/connectors`, body),
  updateConnector: (id: string, name: string, body: ConnectorIn) =>
    request<ConnectorSaved>("PUT", `${p(id)}/connectors/${enc(name)}`, body),
  deleteConnector: (id: string, name: string) =>
    request<void>("DELETE", `${p(id)}/connectors/${enc(name)}`),
  testConnector: (id: string, name: string) =>
    request<Connector>("POST", `${p(id)}/connectors/${enc(name)}/test`),
  refreshConnector: (id: string, name: string) =>
    request<ConnectorSaved>("POST", `${p(id)}/connectors/${enc(name)}/refresh`),
  /** Guarda la copia con datos (pg_dump) de la BD de un conector legacy. */
  snapshotConnector: (id: string, name: string) =>
    request<Database>("POST", `${p(id)}/connectors/${enc(name)}/snapshot`),
  /** Lo que hace falta para enlazar un servicio con las BD legacy. */
  getModuleMigration: (id: string, module: string) =>
    request<ModuleMigrationOut>("GET", `${p(id)}/migration/${enc(module)}`),
  /** Sustituye las tablas legacy enlazadas con el servicio (de cualquier BD). */
  saveModuleLinks: (id: string, module: string, link: unknown) =>
    request<ModuleMigrationOut>("PUT", `${p(id)}/migration/${enc(module)}/links`, { link }),

  /** Si la BD de develop del servicio tiene las tablas y columnas de su
   *  vocabulario y, si no, por qué (reglas sin aprobar, código o BD viejos). */
  checkMigration: (id: string, module: string) =>
    request<MigrationCheck>("GET", `${p(id)}/migration/${enc(module)}/check`),

  /** Migrar: los datos legacy a la BD del servicio, con su migración de main
   *  y la copia con datos de cada BD legacy (develop o production). */
  /** `skip`: términos que no se migran (se ignoran). `drop`: referencias
   * (`<término>.<atributo>`) cuyas filas sin ella se quitan del servicio. */
  migrateService: (id: string, module: string, env: DataEnv, skip: string[] = [], drop: string[] = []) =>
    request<MigrationRun>(
      "POST",
      `${p(id)}/migration/${enc(module)}/migrate${qs({ env, skip: skip.join(","), drop: drop.join(",") })}`,
    ),

  /** Las tablas de la BD de un servicio, en vivo y en solo lectura:
   *  develop = la de la última validación; production = la del servidor
   *  (o la de su conector de servicio). */
  getServiceData: (id: string, module: string, env: DataEnv) =>
    request<ServiceDataOut>("GET", `${p(id)}/data/${enc(module)}${qs({ env })}`),
  /** Una página de filas de una tabla del servicio, con su estructura. */
  getServiceRows: (
    id: string,
    module: string,
    env: DataEnv,
    table: string,
    limit: number,
    offset: number,
  ) =>
    request<unknown>(
      "GET",
      `${p(id)}/data/${enc(module)}/rows${qs({ env, table, limit, offset })}`,
    ),

  /** Analiza una carpeta: legacy/<importación> o la de un módulo. */
  startAnalysis: (id: string, path = "") =>
    request<Analysis>("POST", `${p(id)}/analyses`, { path }),
  listAnalyses: (id: string, limit = 10) =>
    request<{ analyses: Analysis[] }>(
      "GET",
      `${p(id)}/analyses${qs({ limit })}`,
    ),
  getAnalysis: (analysisId: string) =>
    request<Analysis>("GET", `/api/analyses/${enc(analysisId)}`),
  analysisPdfUrl: (analysisId: string) =>
    `/api/analyses/${enc(analysisId)}/report.pdf`,
  getGraph: (
    id: string,
    opts: { prefix?: string; symbols?: boolean; maxNodes?: number } = {},
  ) =>
    request<Graph>(
      "GET",
      `${p(id)}/graph${qs({ prefix: opts.prefix, symbols: opts.symbols || undefined, max_nodes: opts.maxNodes })}`,
    ),

  /** Planifica el plan completo del módulo o, con `request`, un cambio sobre su código. */
  createCodePlan: (moduleId: string, change?: string) =>
    change
      ? request<CodePlan>("POST", `${m(moduleId)}/plans`, { request: change })
      : request<CodePlan>("POST", `${m(moduleId)}/plans`),
  /** Planes de todos los módulos del proyecto, sin tareas. */
  listProjectCodePlans: (id: string) => request<{ plans: CodePlan[] }>("GET", `${p(id)}/plans`),
  listCodePlans: (moduleId: string) =>
    request<{ plans: CodePlan[] }>("GET", `${m(moduleId)}/plans`),
  getCodePlan: (planId: string) =>
    request<CodePlan>("GET", `/api/plans/${enc(planId)}`),
  stopCodePlan: (planId: string) =>
    request<CodePlan>("POST", `/api/plans/${enc(planId)}/stop`),
  /** Pausa un plan en marcha: no lanza más tareas; las que están en marcha terminan. */
  pauseCodePlan: (planId: string) =>
    request<CodePlan>("POST", `/api/plans/${enc(planId)}/pause`),
  /** Reanuda un plan pausado: sigue con la cola donde la dejó. */
  resumeCodePlan: (planId: string) =>
    request<CodePlan>("POST", `/api/plans/${enc(planId)}/resume`),
  approveCodePlan: (planId: string, approved_seqs: number[], max_cycles: Record<number, number> = {}) =>
    request<CodePlan>("POST", `/api/plans/${enc(planId)}/approve`, {
      approved_seqs,
      max_cycles,
    }),
  startTask: (taskId: string) =>
    request<CodeTask>("POST", `/api/tasks/${enc(taskId)}/start`),
  /** Reintenta una tarea; `max_cycles` (1–20) cambia sus ciclos. */
  retryTask: (taskId: string, max_cycles?: number) =>
    request<CodeTask>("POST", `/api/tasks/${enc(taskId)}/retry`, max_cycles ? { max_cycles } : {}),
  /** Cambia los ciclos (1–20) de una tarea aprobada que no ha terminado. */
  setTaskCycles: (taskId: string, max_cycles: number) =>
    request<CodeTask>("POST", `/api/tasks/${enc(taskId)}/cycles`, { max_cycles }),
  /** Cambia el modelo (perfil) con el que se programa una tarea; "" = el de los ajustes. */
  setTaskProfile: (taskId: string, profile: string) =>
    request<CodeTask>("POST", `/api/tasks/${enc(taskId)}/profile`, { profile }),
  /** Salud de la fábrica: recursos del sandbox y tareas paradas por la máquina. */
  getFactoryHealth: () => request<FactoryHealth>("GET", "/api/code/health"),
  /** Para los contenedores de build del sandbox sin tarea en marcha. */
  freeMemory: () => request<FreedMemory>("POST", "/api/code/health/free-memory"),

  // Modelos propios (myfactory-distill).
  getDistill: () => request<DistillOverview>("GET", "/api/distill"),
  listDistillExamples: (q: { project_id?: string; status?: string; split?: string; limit?: number; offset?: number } = {}) => {
    const params = new URLSearchParams();
    for (const [k, v] of Object.entries(q)) if (v !== undefined && v !== "") params.set(k, String(v));
    return request<DistillExampleList>("GET", `/api/distill/examples?${params}`);
  },
  getDistillExample: (id: string) => request<DistillExample>("GET", `/api/distill/examples/${enc(id)}`),
  setDistillExampleStatus: (id: string, status: string, reason = "") =>
    request<DistillExample>("POST", `/api/distill/examples/${enc(id)}/status`, { status, reason }),
  listDistillFailures: (projectId = "", limit = 50) =>
    request<DistillFailure[]>("GET", `/api/distill/failures?project_id=${enc(projectId)}&limit=${limit}`),
  freezeDataset: () => request<DistillDataset>("POST", "/api/distill/datasets", { requested_by: "web" }),
  /** Entrena una versión nueva o, con `train: false`, prueba un modelo base (el Checker). */
  createDistillVersion: (body: { train: boolean; base_model?: string; dataset_id?: string }) =>
    request<DistillVersion>("POST", "/api/distill/versions", { requested_by: "web", ...body }),
  activateDistillVersion: (id: string) =>
    request<DistillVersion>("POST", `/api/distill/versions/${enc(id)}/activate`),
  retireDistillVersion: (id: string) =>
    request<DistillVersion>("POST", `/api/distill/versions/${enc(id)}/retire`),
  backfillExamples: (projectId: string) =>
    request<BackfillStarted>("POST", `${p(projectId)}/distill/backfill`),
  cancelTask: (taskId: string) =>
    request<CodeTask>("POST", `/api/tasks/${enc(taskId)}/cancel`),
  /** Decide sobre el trabajo del Student de una tarea que espera revisión. */
  reviewStudentTask: (taskId: string, approve: boolean, note = "") =>
    request<CodeTask>("POST", `/api/tasks/${enc(taskId)}/student-review`, { approve, note }),
  /** Quiebra una tarea en subtareas; `hint` dice cómo (opcional). */
  splitTask: (taskId: string, hint = "") =>
    request<CodeTask>("POST", `/api/tasks/${enc(taskId)}/split`, { hint }),

  startShip: (id: string) => request<ShipRun>("POST", `${p(id)}/ship`),
  /** Genera el Docker de un módulo (y pone al día los ficheros del proyecto). */
  startModuleShip: (moduleId: string) =>
    request<ShipRun>("POST", `${m(moduleId)}/ship`),
  getModuleShip: (moduleId: string) =>
    request<ModuleShip>("GET", `${m(moduleId)}/ship`),
  /** Vista previa de un frontend: su build servido por la fábrica. */
  getPreview: (moduleId: string) =>
    request<Preview>("GET", `${m(moduleId)}/preview`),
  startPreview: (moduleId: string) =>
    request<Preview>("POST", `${m(moduleId)}/preview`),
  /** El modelo genérico (IR) del módulo y el recorrido legacy → reglas → IR → código. */
  getModuleIr: (moduleId: string) =>
    request<ModuleIr>("GET", `${m(moduleId)}/ir`),
  listShips: (id: string) =>
    request<{ runs: ShipRun[] }>("GET", `${p(id)}/ship`),
  getShip: (shipId: string) =>
    request<ShipRun>("GET", `/api/ship/${enc(shipId)}`),
  /** Despliega un módulo (cada uno por separado). */
  startDeploy: (moduleId: string) =>
    request<Deploy>("POST", `${m(moduleId)}/deploys`),
  /** Despliega todos los módulos con ficheros generados, uno detrás de otro. */
  startDeployAll: (id: string) =>
    request<{ deploys: Deploy[]; skipped: string[] }>(
      "POST",
      `${p(id)}/deploys`,
    ),
  listModuleDeploys: (moduleId: string) =>
    request<{ deploys: Deploy[] }>("GET", `${m(moduleId)}/deploys`),
  listDeploys: (id: string) =>
    request<{ deploys: Deploy[] }>("GET", `${p(id)}/deploys`),
  getDeploy: (deployId: string) =>
    request<Deploy>("GET", `/api/deploys/${enc(deployId)}`),
  rollbackDeploy: (deployId: string) =>
    request<Deploy>("POST", `/api/deploys/${enc(deployId)}/rollback`),

  listTickets: (id: string, planId = "") =>
    request<TicketList>("GET", `${p(id)}/tickets${qs({ plan_id: planId })}`),
  checkJira: (id: string) =>
    request<JiraCheck>("POST", `${p(id)}/tickets/check`),
  testGithub: (id: string) =>
    request<JiraCheck>("POST", `${p(id)}/tickets/github/test`),
  testTelegram: (id: string) =>
    request<JiraCheck>("POST", `${p(id)}/tickets/telegram/test`),
  getBoard: (id: string) => request<Board>("GET", `${p(id)}/board`),
  setBoardSettings: (id: string, settings: { resolve_in: string; external_path: string }) =>
    request<Board>("PUT", `${p(id)}/board`, settings),
  syncBoard: (id: string) => request<Board>("POST", `${p(id)}/board/sync`),
  requestRelease: (id: string) =>
    request<BoardTask>("POST", `${p(id)}/board/release`),
  requeueBoardTask: (id: string, taskId: string) =>
    request<BoardTask>("POST", `${p(id)}/board/tasks/${taskId}/requeue`),
  getBoardTaskLog: (id: string, taskId: string, after = 0) =>
    request<BoardTaskLog>("GET", `${p(id)}/board/tasks/${taskId}/log?after=${after}`),
  discardBoardTask: (id: string, taskId: string) =>
    request<BoardTask>("POST", `${p(id)}/board/tasks/${taskId}/discard`),
  listRepoInstructions: (id: string) =>
    request<{ repos: RepoInstruction[] }>("GET", `${p(id)}/repo-instructions`),
  setRepoInstruction: (id: string, repo: string, instructions: string) =>
    request<RepoInstruction>("PUT", `${p(id)}/repo-instructions`, { repo, instructions }),
  deleteRepoInstruction: (id: string, repo: string) =>
    request<void>("DELETE", `${p(id)}/repo-instructions/${encodeURIComponent(repo)}`),

  listSteps: (id: string, before_id = 0) =>
    request<StepPage>(
      "GET",
      `${p(id)}/steps${qs({ before_id: before_id || undefined })}`,
    ),
  eventsUrl: (id: string) => `${p(id)}/events`,

  /** Valida los módulos api y service (vacío = todos) en el sandbox. */
  startValidation: (id: string, moduleIds: string[] = []) =>
    request<Validation>("POST", `${p(id)}/validations`, { module_ids: moduleIds }),
  listValidations: (id: string, moduleId = "", limit = 20) =>
    request<{ validations: Validation[] }>(
      "GET",
      `${p(id)}/validations${qs({ module_id: moduleId, limit })}`,
    ),
  getValidation: (validationId: string) =>
    request<Validation>("GET", `/api/validations/${enc(validationId)}`),
  cancelValidation: (validationId: string) =>
    request<Validation>("POST", `/api/validations/${enc(validationId)}/cancel`),

  listLogs: (
    id: string,
    f: {
      module_id?: string;
      source?: string;
      source_id?: string;
      tracking_id?: string;
      min_level?: string;
      text?: string;
      before_id?: number;
    } = {},
  ) => request<LogPage>("GET", `${p(id)}/logs${qs(f)}`),
  /** Recorrido de un trackingId por todos los módulos. */
  getFlow: (id: string, trackingId: string) =>
    request<Flow>("GET", `${p(id)}/flows/${enc(trackingId)}`),
  logEventsUrl: (id: string, f: { module_id?: string; tracking_id?: string } = {}) =>
    `${p(id)}/logs/events${qs(f)}`,
  getLogCollection: (moduleId: string) =>
    request<LogCollection>("GET", `${m(moduleId)}/logs/collection`),
  setLogCollection: (moduleId: string, enabled: boolean) =>
    request<LogCollection>("PUT", `${m(moduleId)}/logs/collection`, { enabled }),
};
