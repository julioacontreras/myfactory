//! Modelos JSON de la API y su conversión desde los mensajes gRPC.
//! Tienen la misma forma que consume el frontend (frontend/src/api/schema.d.ts).

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use myfactory_proto::memory::v1 as mem;
use myfactory_proto::tracking::v1 as trk;
use myfactory_rpc::json::struct_to_json;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use utoipa::ToSchema;

pub type JsonObject = BTreeMap<String, Json>;

fn ts(t: Option<prost_types::Timestamp>) -> Option<DateTime<Utc>> {
    t.and_then(|t| DateTime::from_timestamp(t.seconds, t.nanos.max(0) as u32))
}

fn object(s: Option<&prost_types::Struct>) -> JsonObject {
    match s.map(struct_to_json) {
        Some(Json::Object(m)) => m.into_iter().collect(),
        _ => JsonObject::new(),
    }
}

pub fn to_struct(o: &JsonObject) -> prost_types::Struct {
    let v = Json::Object(o.clone().into_iter().collect());
    myfactory_rpc::json::json_to_struct(&v).unwrap_or_default()
}

// --- Proyectos ---------------------------------------------------------------

#[derive(Deserialize, ToSchema)]
pub struct ProjectIn {
    #[schema(min_length = 1, max_length = 100)]
    pub name: String,
}

#[derive(Serialize, ToSchema)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub graph_database: String,
    pub head_commit: String,
    /// Plan anterior a los módulos, sin asignar todavía a uno (vacío si no hay).
    pub pending_plan_markdown: String,
    pub created_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

impl From<mem::Project> for Project {
    fn from(p: mem::Project) -> Self {
        Self {
            created_at: ts(p.created_at),
            updated_at: ts(p.updated_at),
            id: p.id,
            name: p.name,
            graph_database: p.graph_database,
            head_commit: p.head_commit,
            pending_plan_markdown: p.pending_plan_markdown,
        }
    }
}

// --- Módulos -----------------------------------------------------------------

pub fn kind_to_proto(kind: &str) -> Option<mem::ModuleKind> {
    match kind {
        "frontend" => Some(mem::ModuleKind::Frontend),
        "api" => Some(mem::ModuleKind::Api),
        "service" => Some(mem::ModuleKind::Service),
        _ => None,
    }
}

#[derive(Serialize, ToSchema)]
pub struct Module {
    pub id: String,
    pub project_id: String,
    /// Único en el proyecto; es también su carpeta.
    pub name: String,
    /// frontend, api o service.
    pub kind: String,
    /// Carpeta en el repositorio.
    pub path: String,
    /// Carpeta de legacy/ de la que salió (vacío si se creó a mano).
    pub source_path: String,
    /// Análisis que lo propuso.
    pub analysis_id: Option<String>,
    /// Parte del informe del análisis que le corresponde.
    #[schema(value_type = Option<HashMap<String, Value>>)]
    pub analysis: Option<JsonObject>,
    pub plan_markdown: String,
    pub created_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    /// Commit con el que se aprobaron sus reglas (`None` si no están aprobadas).
    pub rules_commit: Option<String>,
    pub rules_approved_by: Option<String>,
    pub rules_approved_at: Option<DateTime<Utc>>,
    /// Importado tal cual: su carpeta es una copia de `source_path` y conserva
    /// ese código. No tiene reglas ni se genera; solo se despliega.
    pub imported: bool,
    /// Puerto en el que escucha: frontend desde 9000, api desde 7000 y
    /// service (interno) desde 6000. Único en el proyecto.
    pub port: u32,
    /// En qué punto está: `new` (sus reglas aún no se han escrito),
    /// `processing` (se están escribiendo), `done` (escritas), `stopped` (las
    /// paró una persona), `failed` o `imported` (sin reglas: conserva su
    /// código). Solo en el listado.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub status: Option<&'static str>,
    /// El paso en curso mientras se procesa (`Reglas: operaciones`), o el
    /// motivo si falló.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_detail: Option<String>,
}

/// El estado de un módulo por su última extracción de reglas.
pub fn module_status(e: Option<&myfactory_proto::analyzer::v1::RulesExtraction>) -> &'static str {
    use myfactory_proto::analyzer::v1::RulesExtractionStatus as S;
    match e.map(|e| e.status()) {
        None | Some(S::Unspecified) => "new",
        Some(S::Queued | S::Running) => "processing",
        Some(S::Succeeded) => "done",
        Some(S::Stopped) => "stopped",
        Some(S::Failed | S::Blocked) => "failed",
    }
}

impl From<mem::Module> for Module {
    fn from(m: mem::Module) -> Self {
        let kind = match m.kind() {
            mem::ModuleKind::Frontend => "frontend",
            mem::ModuleKind::Api => "api",
            mem::ModuleKind::Service => "service",
            mem::ModuleKind::Unspecified => "unknown",
        };
        Self {
            kind: kind.to_owned(),
            analysis: m.analysis.as_ref().map(|a| object(Some(a))),
            analysis_id: (!m.analysis_id.is_empty()).then_some(m.analysis_id),
            created_at: ts(m.created_at),
            updated_at: ts(m.updated_at),
            id: m.id,
            project_id: m.project_id,
            name: m.name,
            path: m.path,
            source_path: m.source_path,
            plan_markdown: m.plan_markdown,
            rules_commit: (!m.rules_commit.is_empty()).then_some(m.rules_commit),
            rules_approved_by: (!m.rules_approved_by.is_empty()).then_some(m.rules_approved_by),
            rules_approved_at: ts(m.rules_approved_at),
            imported: m.imported,
            port: m.port,
            status: None,
            status_detail: None,
        }
    }
}

/// Extracción de las reglas de un módulo (myfactory-analyzer).
#[derive(Serialize, ToSchema)]
pub struct RulesExtraction {
    pub id: String,
    pub module_id: String,
    /// queued, running, succeeded, failed o blocked.
    pub status: String,
    pub error: String,
    pub requested_by: String,
    /// Commit que escribió `<módulo>/rules/`.
    pub commit: String,
    pub cost_micros_usd: i64,
    /// Tokens que leyó el modelo: entrada + caché (leída y escrita).
    pub tokens_read: i64,
    /// Tokens que escribió el modelo.
    pub tokens_written: i64,
    /// Recuentos, avisos, descartes y cobertura (lógica sin cubrir).
    #[schema(value_type = Option<HashMap<String, Value>>)]
    pub report: Option<JsonObject>,
    pub created_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

impl From<myfactory_proto::analyzer::v1::RulesExtraction> for RulesExtraction {
    fn from(e: myfactory_proto::analyzer::v1::RulesExtraction) -> Self {
        use myfactory_proto::analyzer::v1::RulesExtractionStatus as S;
        let status = match e.status() {
            S::Queued => "queued",
            S::Running => "running",
            S::Succeeded => "succeeded",
            S::Failed => "failed",
            S::Blocked => "blocked",
            S::Stopped => "stopped",
            S::Unspecified => "unknown",
        };
        Self {
            status: status.to_owned(),
            report: e.report.as_ref().map(|r| object(Some(r))),
            created_at: ts(e.created_at),
            started_at: ts(e.started_at),
            finished_at: ts(e.finished_at),
            id: e.id,
            module_id: e.module_id,
            error: e.error,
            requested_by: e.requested_by,
            commit: e.commit,
            cost_micros_usd: e.cost_micros_usd,
            tokens_read: e.tokens_read,
            tokens_written: e.tokens_written,
        }
    }
}

/// Ficheros de reglas que guarda una persona.
#[derive(Deserialize, ToSchema)]
pub struct ModuleRulesIn {
    /// `vocabulary`, `rules`, `decisions`, `operations` o `screens` → su
    /// contenido JSON. Solo los que cambian.
    #[schema(value_type = HashMap<String, Value>)]
    pub files: JsonObject,
}

#[derive(Serialize, ToSchema)]
pub struct ModuleRulesSaved {
    pub module: Module,
    pub commit: String,
    /// Avisos del validador (no impiden guardar).
    pub warnings: Vec<String>,
}

/// Un endpoint de una api (una operación pública de sus reglas) en el paso
/// Plan: si está elegido y si ya se implementó.
#[derive(Serialize, ToSchema)]
pub struct ModuleEndpoint {
    /// Id de la operación en `operations.json`.
    pub operation: String,
    pub method: String,
    pub path: String,
    pub description: String,
    /// command o query.
    pub kind: String,
    /// Estado de la operación en las reglas: extracted, needs_review o edited.
    pub status: String,
    /// Elegido en `rules/endpoints.json`.
    pub selected: bool,
    /// En un plan en marcha o terminado: su código ya está en el módulo.
    pub implemented: bool,
}

#[derive(Serialize, ToSchema)]
pub struct ModuleEndpoints {
    pub module_id: String,
    /// Commit de main del que salen.
    pub commit: String,
    pub endpoints: Vec<ModuleEndpoint>,
}

/// Los endpoints que se implementan (ids de operación). Sustituye la
/// selección entera.
#[derive(Deserialize, ToSchema)]
pub struct ModuleEndpointsIn {
    pub selected: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub struct ModuleEndpointsSaved {
    pub commit: String,
    /// Avisos del validador (no impiden guardar).
    pub warnings: Vec<String>,
}

/// Las reglas de un módulo: sus ficheros en main, si están aprobadas y la
/// última extracción.
#[derive(Serialize, ToSchema)]
pub struct ModuleRules {
    pub module_id: String,
    /// Commit de main leído.
    pub commit: String,
    /// `vocabulary`, `rules`, `decisions`, `operations` y `screens` (los que
    /// existan), con su contenido JSON.
    #[schema(value_type = HashMap<String, Value>)]
    pub files: JsonObject,
    /// Están aprobadas y no han cambiado desde entonces.
    pub approved: bool,
    pub rules_commit: Option<String>,
    pub rules_approved_by: Option<String>,
    pub rules_approved_at: Option<DateTime<Utc>>,
    /// Última extracción, si la hay.
    pub extraction: Option<RulesExtraction>,
}

#[derive(Serialize, ToSchema)]
pub struct ModuleList {
    pub modules: Vec<Module>,
    /// Commit que crea las carpetas (solo al crear).
    pub commit: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct ModuleIn {
    /// Minúsculas, números y guiones; empieza por una letra. No puede ser `legacy`.
    #[schema(min_length = 1, max_length = 40, pattern = "^[a-z][a-z0-9-]*$")]
    pub name: String,
    /// frontend, api o service.
    pub kind: String,
    /// Carpeta de origen de la propuesta que se confirma (con `analysis_id`).
    pub source_path: Option<String>,
    /// Plan del módulo, en markdown (con la plantilla de su tipo). En uno
    /// nuevo es la fuente de sus reglas; en uno migrado, instrucciones para
    /// extraerlas del legacy.
    pub plan_markdown: Option<String>,
    /// Usa el plan anterior a los módulos del proyecto.
    #[serde(default)]
    pub from_project_plan: bool,
    /// Importa el código de `source_path` tal cual (se copia a su carpeta), sin
    /// migrarlo: no se escriben reglas, solo se prepara su Docker.
    #[serde(default)]
    pub imported: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct ModulesIn {
    #[schema(min_items = 1)]
    pub modules: Vec<ModuleIn>,
    /// Análisis cuyas propuestas se confirman.
    pub analysis_id: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct ModuleRename {
    /// Minúsculas, números y guiones; empieza por una letra. No puede ser `legacy`.
    #[schema(min_length = 1, max_length = 40, pattern = "^[a-z][a-z0-9-]*$")]
    pub name: String,
}

#[derive(Deserialize, ToSchema)]
pub struct ModulePatch {
    /// frontend, api o service.
    pub kind: Option<String>,
    pub plan_markdown: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct ProjectPage {
    pub projects: Vec<Project>,
    pub next_page_token: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct LlmSettings {
    #[schema(value_type = HashMap<String, Value>)]
    pub effective: JsonObject,
    #[schema(value_type = HashMap<String, Value>)]
    pub overrides: JsonObject,
}

impl From<mem::LlmSettings> for LlmSettings {
    fn from(s: mem::LlmSettings) -> Self {
        Self {
            effective: object(s.effective.as_ref()),
            overrides: object(s.overrides.as_ref()),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct ServiceUsage {
    pub service: String,
    pub cost_usd: f64,
    pub calls: i64,
    /// Tokens que leyó el modelo: entrada + caché (leída y escrita).
    pub tokens_read: i64,
    /// Tokens que escribió el modelo.
    pub tokens_written: i64,
}

/// Uso real de IA de un proyecto: tokens y coste (0 con la suscripción).
#[derive(Serialize, ToSchema)]
pub struct LlmUsageSummary {
    pub cost_usd: f64,
    pub calls: i64,
    /// Tokens que leyó el modelo: entrada + caché (leída y escrita).
    pub tokens_read: i64,
    /// Tokens que escribió el modelo.
    pub tokens_written: i64,
    /// De más a menos tokens.
    pub by_service: Vec<ServiceUsage>,
}

impl From<myfactory_proto::tracking::v1::LlmUsageSummary> for LlmUsageSummary {
    fn from(u: myfactory_proto::tracking::v1::LlmUsageSummary) -> Self {
        Self {
            cost_usd: u.cost_micros_usd as f64 / 1e6,
            calls: u.calls,
            tokens_read: u.tokens_read,
            tokens_written: u.tokens_written,
            by_service: u
                .by_service
                .into_iter()
                .map(|s| ServiceUsage {
                    service: s.service,
                    cost_usd: s.cost_micros_usd as f64 / 1e6,
                    calls: s.calls,
                    tokens_read: s.tokens_read,
                    tokens_written: s.tokens_written,
                })
                .collect(),
        }
    }
}

#[derive(Deserialize, ToSchema)]
pub struct LlmSettingsIn {
    #[schema(value_type = HashMap<String, Value>)]
    pub overrides: JsonObject,
}

// --- Valores del proyecto ----------------------------------------------------

#[derive(Deserialize, ToSchema)]
pub struct ValueIn {
    #[schema(min_length = 1, max_length = 49152)]
    pub value: String,
    #[serde(default)]
    pub is_secret: bool,
    #[serde(default)]
    pub destination: String,
    #[serde(default)]
    pub environment: String,
}

#[derive(Serialize, ToSchema)]
pub struct ProjectValue {
    pub name: String,
    pub is_secret: bool,
    pub destination: String,
    pub environment: String,
    pub updated_at: Option<DateTime<Utc>>,
    /// Solo para valores que no son secretos.
    pub value: Option<String>,
    /// Módulo al que pertenece (`None`: del proyecto, compartido).
    pub module_id: Option<String>,
}

impl From<mem::ValueMetadata> for ProjectValue {
    fn from(v: mem::ValueMetadata) -> Self {
        Self {
            updated_at: ts(v.updated_at),
            value: v.plain_value,
            name: v.name,
            is_secret: v.is_secret,
            destination: v.destination,
            environment: v.environment,
            module_id: (!v.module_id.is_empty()).then_some(v.module_id),
        }
    }
}

// --- Workspace ---------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct Import {
    pub commit: String,
    pub file_count: i32,
    /// Nombre de la importación.
    pub name: String,
    /// Carpeta donde quedó: legacy/<importación>.
    pub path: String,
}

#[derive(Serialize, ToSchema)]
pub struct FileEntry {
    pub path: String,
    pub is_dir: bool,
    pub size_bytes: i64,
}

#[derive(Serialize, ToSchema)]
pub struct FileList {
    pub commit: String,
    pub entries: Vec<FileEntry>,
}

impl From<mem::ListFilesResponse> for FileList {
    fn from(r: mem::ListFilesResponse) -> Self {
        Self {
            commit: r.commit,
            entries: r
                .entries
                .into_iter()
                .map(|e| FileEntry {
                    path: e.path,
                    is_dir: e.is_dir,
                    size_bytes: e.size_bytes,
                })
                .collect(),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct FileContent {
    pub commit: String,
    pub path: String,
    /// `utf-8` o `base64` (ficheros binarios).
    #[schema(pattern = "^(utf-8|base64)$")]
    pub encoding: String,
    pub content: String,
    pub truncated: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct RollbackIn {
    #[schema(min_length = 4, max_length = 64)]
    pub target_commit: String,
    #[serde(default)]
    pub reason: String,
}

#[derive(Serialize, ToSchema)]
pub struct Rollback {
    pub previous_commit: String,
    pub head_commit: String,
}

// --- Tracking ----------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct LlmUsage {
    pub purpose: String,
    pub profile: String,
    pub provider: String,
    pub model: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub cost_usd: f64,
}

#[derive(Serialize, ToSchema)]
pub struct Step {
    pub id: i64,
    pub project_id: Option<String>,
    /// Módulo del proyecto, si el paso es de uno.
    pub module_id: Option<String>,
    pub service: String,
    pub job_id: Option<String>,
    pub parent_step_id: Option<i64>,
    pub action: String,
    /// started, progress, succeeded, failed o blocked.
    pub status: String,
    pub commit: Option<String>,
    pub message: String,
    #[schema(value_type = HashMap<String, Value>)]
    pub details: JsonObject,
    pub llm_usage: Option<LlmUsage>,
    pub occurred_at: Option<DateTime<Utc>>,
}

fn non_empty(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

impl From<trk::Step> for Step {
    fn from(s: trk::Step) -> Self {
        let status = match trk::StepStatus::try_from(s.status) {
            Ok(trk::StepStatus::Started) => "started",
            Ok(trk::StepStatus::Progress) => "progress",
            Ok(trk::StepStatus::Succeeded) => "succeeded",
            Ok(trk::StepStatus::Failed) => "failed",
            Ok(trk::StepStatus::Blocked) => "blocked",
            _ => "unknown",
        };
        Self {
            id: s.id,
            details: object(s.details.as_ref()),
            occurred_at: ts(s.occurred_at),
            llm_usage: s.llm_usage.map(|u| LlmUsage {
                cost_usd: u.cost_micros_usd as f64 / 1_000_000.0,
                purpose: u.purpose,
                profile: u.profile,
                provider: u.provider,
                model: u.model,
                input_tokens: u.input_tokens,
                output_tokens: u.output_tokens,
                cache_write_tokens: u.cache_write_tokens,
                cache_read_tokens: u.cache_read_tokens,
            }),
            project_id: non_empty(s.project_id),
            module_id: non_empty(s.module_id),
            service: s.service,
            job_id: non_empty(s.job_id),
            parent_step_id: (s.parent_step_id > 0).then_some(s.parent_step_id),
            action: s.action,
            status: status.to_owned(),
            commit: non_empty(s.commit),
            message: s.message,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct StepPage {
    pub steps: Vec<Step>,
    pub next_before_id: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub struct Health {
    pub status: String,
}

// --- Análisis ----------------------------------------------------------------

#[derive(Deserialize, ToSchema, Default)]
pub struct AnalysisIn {
    /// Quién lo pide (para el registro). Por defecto, "usuario".
    #[serde(default)]
    pub requested_by: String,
    /// Carpeta que se analiza: legacy/<importación> o la de un módulo.
    /// Por defecto, legacy.
    #[serde(default)]
    pub path: String,
}

#[derive(Serialize, ToSchema)]
pub struct Analysis {
    pub id: String,
    pub project_id: String,
    /// Carpeta analizada.
    pub path: String,
    /// Commit analizado (vacío hasta que empieza).
    pub commit: String,
    /// queued, running, succeeded o failed.
    pub status: String,
    pub error: String,
    pub requested_by: String,
    /// Informe completo (solo al pedir un análisis concreto y si terminó bien).
    #[schema(value_type = Option<HashMap<String, Value>>)]
    pub result: Option<JsonObject>,
    pub created_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// Hay informe en PDF (`/api/analyses/{id}/report.pdf`).
    pub has_pdf: bool,
}

impl From<myfactory_proto::analyzer::v1::Analysis> for Analysis {
    fn from(a: myfactory_proto::analyzer::v1::Analysis) -> Self {
        use myfactory_proto::analyzer::v1::AnalysisStatus as S;
        let status = match a.status() {
            S::Queued => "queued",
            S::Running => "running",
            S::Succeeded => "succeeded",
            S::Failed => "failed",
            S::Unspecified => "unknown",
        };
        Self {
            status: status.to_owned(),
            result: a.result.as_ref().map(|r| object(Some(r))),
            created_at: ts(a.created_at),
            started_at: ts(a.started_at),
            finished_at: ts(a.finished_at),
            id: a.id,
            project_id: a.project_id,
            path: a.path,
            commit: a.commit,
            error: a.error,
            requested_by: a.requested_by,
            has_pdf: a.has_pdf,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct AnalysisList {
    pub analyses: Vec<Analysis>,
}

// --- Grafo -------------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct GraphNode {
    /// dir:<ruta>, file:<ruta>, symbol:<ruta>#<nombre>:<línea>...
    pub id: String,
    /// dir, file, symbol, package o endpoint.
    pub kind: String,
    pub label: String,
    pub path: String,
    /// Lenguaje, tipo de símbolo o método HTTP.
    pub detail: String,
    /// Línea (símbolos y endpoints) o número de líneas (ficheros).
    pub line: i32,
}

#[derive(Serialize, ToSchema)]
pub struct GraphEdge {
    pub source: String,
    pub target: String,
    /// CONTAINS, IMPORTS, DEFINES, USES o EXPOSES.
    pub kind: String,
}

#[derive(Serialize, ToSchema)]
pub struct Graph {
    /// Commit de carpetas y ficheros.
    pub commit: String,
    /// Commit del último análisis de código (vacío si no hay).
    pub analyzed_commit: String,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    /// Se cortó al llegar al máximo de nodos.
    pub truncated: bool,
}

impl From<mem::GetGraphResponse> for Graph {
    fn from(g: mem::GetGraphResponse) -> Self {
        Self {
            commit: g.commit,
            analyzed_commit: g.analyzed_commit,
            truncated: g.truncated,
            nodes: g
                .nodes
                .into_iter()
                .map(|n| GraphNode {
                    id: n.id,
                    kind: n.kind,
                    label: n.label,
                    path: n.path,
                    detail: n.detail,
                    line: n.line,
                })
                .collect(),
            edges: g
                .edges
                .into_iter()
                .map(|e| GraphEdge {
                    source: e.source,
                    target: e.target,
                    kind: e.kind,
                })
                .collect(),
        }
    }
}

// --- Generación de código (myfactory-code) -------------------------------------

/// Salud de la fábrica: lo que hace esperar o bloquea tareas por la máquina.
#[derive(Serialize, ToSchema)]
pub struct FactoryHealth {
    /// Sin sandbox de Docker no hay medidas de disco ni memoria.
    pub measured: bool,
    pub disk_free_bytes: u64,
    pub disk_need_bytes: u64,
    pub mem_free_bytes: u64,
    pub mem_need_bytes: u64,
    pub builds_running: u32,
    pub builds_total: u32,
    /// Tareas en la cola esperando disco o memoria.
    pub waiting_tasks: u32,
    pub waiting_since: Option<DateTime<Utc>>,
    pub waiting_reason: String,
    /// Bloqueadas en las últimas 24 h por la máquina, no por su código.
    pub blocked_by_machine: Vec<MachineBlockedTask>,
    pub last_cleanup_at: Option<DateTime<Utc>>,
    pub last_cleanup: String,
    /// Picos de memoria de los últimos builds, por ecosistema.
    pub build_memory: Vec<BuildMemory>,
}

/// Pico de memoria de los builds de un ecosistema.
#[derive(Serialize, ToSchema)]
pub struct BuildMemory {
    pub ecosystem: String,
    /// Builds medidos.
    pub builds: u32,
    pub peak_max_bytes: u64,
    /// Los que Docker mató por pasarse de su memoria.
    pub oom_killed: u32,
}

/// Resultado de liberar memoria.
#[derive(Serialize, ToSchema)]
pub struct FreedMemory {
    /// Qué se borró y cuánta memoria hay libre ahora.
    pub summary: String,
}

#[derive(Serialize, ToSchema)]
pub struct MachineBlockedTask {
    pub task_id: String,
    pub plan_id: String,
    pub project_id: String,
    pub seq: i32,
    pub title: String,
    pub reason: String,
    pub blocked_at: Option<DateTime<Utc>>,
}

impl From<myfactory_proto::code::v1::Health> for FactoryHealth {
    fn from(h: myfactory_proto::code::v1::Health) -> Self {
        Self {
            measured: h.measured,
            disk_free_bytes: h.disk_free_bytes,
            disk_need_bytes: h.disk_need_bytes,
            mem_free_bytes: h.mem_free_bytes,
            mem_need_bytes: h.mem_need_bytes,
            builds_running: h.builds_running,
            builds_total: h.builds_total,
            waiting_tasks: h.waiting_tasks,
            waiting_since: ts(h.waiting_since),
            waiting_reason: h.waiting_reason,
            blocked_by_machine: h
                .blocked_by_machine
                .into_iter()
                .map(|t| MachineBlockedTask {
                    task_id: t.task_id,
                    plan_id: t.plan_id,
                    project_id: t.project_id,
                    seq: t.seq,
                    title: t.title,
                    reason: t.reason,
                    blocked_at: ts(t.blocked_at),
                })
                .collect(),
            last_cleanup_at: ts(h.last_cleanup_at),
            last_cleanup: h.last_cleanup,
            build_memory: h
                .build_memory
                .into_iter()
                .map(|b| BuildMemory {
                    ecosystem: b.ecosystem,
                    builds: b.builds,
                    peak_max_bytes: b.peak_max_bytes,
                    oom_killed: b.oom_killed,
                })
                .collect(),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct CodeTask {
    pub id: String,
    pub plan_id: String,
    /// Orden en el plan (1, 2, 3...).
    pub seq: i32,
    pub title: String,
    pub description: String,
    pub files: Vec<String>,
    pub acceptance_criteria: Vec<String>,
    /// low, medium o high.
    pub complexity: String,
    pub depends_on: Vec<i32>,
    /// proposed, queued, running, verifying, integrated, blocked, failed,
    /// cancelled, skipped, split (quebrada: la sustituyen sus subtareas) o
    /// awaiting_review (el Student pasó el verificador: espera a una persona).
    pub status: String,
    pub status_reason: String,
    pub cycles: i32,
    /// Ciclos que puede gastar (0 = el límite del proyecto).
    pub max_cycles: i32,
    /// Perfil elegido a mano para programarla (vacío = el de los ajustes).
    pub profile_override: String,
    /// Perfil con el que va (o terminó): `local` es el Student.
    pub profile: String,
    pub model: String,
    /// El Student programó algún ciclo; si `profile` no es `local`, la
    /// terminó Claude tras subir de perfil.
    pub student_tried: bool,
    /// El trabajo del Student en modo supervisado, si lo hubo.
    pub student_review: Option<StudentReview>,
    pub cost_usd: f64,
    /// Tokens que leyó el modelo: entrada + caché (leída y escrita).
    pub tokens_read: i64,
    /// Tokens que escribió el modelo.
    pub tokens_written: i64,
    /// Tiempo de cada etapa, sumando todos los ciclos: el programador
    /// (modelo y herramientas), build y tests, revisión e integración.
    pub program_seconds: f64,
    pub checks_seconds: f64,
    pub review_seconds: f64,
    pub integrate_seconds: f64,
    pub commit: String,
    pub changed_paths: Vec<String>,
    /// Se va a quebrar (o se está quebrando) en subtareas.
    pub split_requested: bool,
    /// seq de la tarea de la que sale, si es una subtarea.
    pub split_from: Option<i32>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

impl From<myfactory_proto::code::v1::Task> for CodeTask {
    fn from(t: myfactory_proto::code::v1::Task) -> Self {
        use myfactory_proto::code::v1::TaskStatus as S;
        let status = match t.status() {
            S::Proposed => "proposed",
            S::Queued => "queued",
            S::Running => "running",
            S::Verifying => "verifying",
            S::Integrated => "integrated",
            S::Blocked => "blocked",
            S::Failed => "failed",
            S::Cancelled => "cancelled",
            S::Skipped => "skipped",
            S::Split => "split",
            S::AwaitingReview => "awaiting_review",
            S::Unspecified => "unknown",
        };
        Self {
            status: status.to_owned(),
            cost_usd: t.cost_micros_usd as f64 / 1e6,
            tokens_read: t.tokens_read,
            tokens_written: t.tokens_written,
            program_seconds: t.program_ms as f64 / 1000.0,
            checks_seconds: t.checks_ms as f64 / 1000.0,
            review_seconds: t.review_ms as f64 / 1000.0,
            integrate_seconds: t.integrate_ms as f64 / 1000.0,
            started_at: ts(t.started_at),
            finished_at: ts(t.finished_at),
            id: t.id,
            plan_id: t.plan_id,
            seq: t.seq,
            title: t.title,
            description: t.description,
            files: t.files,
            acceptance_criteria: t.acceptance_criteria,
            complexity: t.complexity,
            depends_on: t.depends_on,
            status_reason: t.status_reason,
            cycles: t.cycles,
            max_cycles: t.max_cycles,
            profile_override: t.profile_override,
            profile: t.profile,
            model: t.model,
            student_tried: t.student_tried,
            student_review: t.student_review.map(|r| StudentReview {
                path: r.path,
                diff: r.diff,
                review: r.review,
                version: r.version,
                decision: r.decision,
                note: r.note,
                decided_by: r.decided_by,
            }),
            commit: t.commit,
            changed_paths: t.changed_paths,
            split_requested: t.split_requested,
            split_from: (t.split_from > 0).then_some(t.split_from),
        }
    }
}

/// El trabajo del Student que esperó (o espera) a una persona.
#[derive(Serialize, ToSchema)]
pub struct StudentReview {
    /// El fichero que escribió.
    pub path: String,
    /// Su diff sobre main.
    pub diff: String,
    /// El veredicto del revisor.
    pub review: String,
    /// Versión del Student (m0001…).
    pub version: String,
    /// Vacío mientras espera; approved o rejected.
    pub decision: String,
    pub note: String,
    pub decided_by: String,
}

#[derive(Serialize, ToSchema)]
pub struct CodePlan {
    pub id: String,
    pub project_id: String,
    /// Módulo del plan (vacío en los planes anteriores a los módulos).
    pub module_id: Option<String>,
    pub module_name: String,
    /// planning, proposed, running, paused, done o failed.
    pub status: String,
    pub error: String,
    pub base_commit: String,
    pub requested_by: String,
    /// Planificador y tareas.
    pub cost_usd: f64,
    /// Planificador y tareas: entrada + caché (leída y escrita).
    pub tokens_read: i64,
    pub tokens_written: i64,
    /// Del inicio a las tareas propuestas; 0 si no ha terminado.
    pub planning_seconds: f64,
    /// Ciclos por tarea si no se eligen al aprobar.
    pub default_cycles: i32,
    /// Cambio pedido con un prompt ('' = el plan completo del módulo).
    pub request: String,
    /// En una api, los endpoints elegidos cuando se planificó.
    pub endpoints: Vec<String>,
    /// Vacío en los listados.
    pub tasks: Vec<CodeTask>,
    pub created_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

impl From<myfactory_proto::code::v1::Plan> for CodePlan {
    fn from(p: myfactory_proto::code::v1::Plan) -> Self {
        use myfactory_proto::code::v1::PlanStatus as S;
        let status = match p.status() {
            S::Planning => "planning",
            S::Proposed => "proposed",
            S::Running => "running",
            S::Done => "done",
            S::Failed => "failed",
            S::Paused => "paused",
            S::Unspecified => "unknown",
        };
        Self {
            status: status.to_owned(),
            cost_usd: p.cost_micros_usd as f64 / 1e6,
            tokens_read: p.tokens_read,
            tokens_written: p.tokens_written,
            planning_seconds: p.planning_ms as f64 / 1000.0,
            default_cycles: p.default_cycles,
            request: p.request,
            endpoints: p.endpoints,
            created_at: ts(p.created_at),
            updated_at: ts(p.updated_at),
            tasks: p.tasks.into_iter().map(Into::into).collect(),
            id: p.id,
            project_id: p.project_id,
            module_id: (!p.module_id.is_empty()).then_some(p.module_id),
            module_name: p.module_name,
            error: p.error,
            base_commit: p.base_commit,
            requested_by: p.requested_by,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct CodePlanList {
    pub plans: Vec<CodePlan>,
}

#[derive(Deserialize, ToSchema, Default)]
pub struct CreatePlanIn {
    /// Cambio pedido con un prompt sobre el código que ya tiene el módulo.
    /// Vacío o sin cuerpo = el plan completo del módulo.
    #[serde(default)]
    pub request: String,
}

#[derive(Deserialize, ToSchema, Default)]
pub struct ApproveIn {
    /// Tareas aprobadas (seq). Vacío = todas.
    #[serde(default)]
    pub approved_seqs: Vec<i32>,
    /// Ciclos de cada tarea (seq → de 1 a 20). Las que no estén usan el
    /// límite del proyecto.
    #[serde(default)]
    pub max_cycles: std::collections::HashMap<i32, i32>,
}

#[derive(Deserialize, ToSchema)]
pub struct CyclesIn {
    /// Ciclos de la tarea (de 1 a 20).
    pub max_cycles: i32,
}

#[derive(Deserialize, ToSchema)]
pub struct ProfileIn {
    /// Perfil con el que programarla (fast, standard, deep…); vacío = el de los ajustes.
    pub profile: String,
}

#[derive(Deserialize, ToSchema, Default)]
pub struct RetryIn {
    /// Ciclos del reintento (de 1 a 20). Sin él, los que ya tenía.
    #[serde(default)]
    pub max_cycles: Option<i32>,
}

/// La decisión sobre el trabajo del Student.
#[derive(Deserialize, ToSchema)]
pub struct StudentReviewIn {
    pub approve: bool,
    /// Por qué; al rechazar se lo lee Claude.
    #[serde(default)]
    pub note: String,
}

#[derive(Deserialize, ToSchema, Default)]
pub struct SplitIn {
    /// Cómo quebrarla (opcional); vacío = decide la IA.
    #[serde(default)]
    pub hint: String,
}

// --- Despliegue ---------------------------------------------------------------

#[derive(Serialize, ToSchema, Clone)]
pub struct ShipModule {
    pub module_id: String,
    pub name: String,
    /// frontend, api o service.
    pub kind: String,
    /// node, python, go, rust o '' si no se reconoce.
    pub ecosystem: String,
    pub framework: String,
    pub port: i32,
    /// Ruta pública en la pasarela ('' = solo red interna).
    pub route: String,
    /// Ficheros escritos.
    pub files: Vec<String>,
    /// Ficheros editados por una persona: no se tocan.
    pub kept: Vec<String>,
    pub warnings: Vec<String>,
    /// El LLM completó algún dato de la plantilla.
    pub used_llm: bool,
    /// Sin plantilla para su ecosistema: no se genera.
    pub skipped: bool,
    /// Servicios de apoyo en su compose (postgres, mysql, redis, mongodb).
    pub backing: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub struct ShipRun {
    pub id: String,
    pub project_id: String,
    /// queued, running, succeeded o failed.
    pub status: String,
    pub error: String,
    pub requested_by: String,
    /// Commit integrado (vacío hasta que termina).
    pub commit: String,
    /// Vacío en los listados.
    pub modules: Vec<ShipModule>,
    /// Ficheros del proyecto: Compose, NGINX y workflow.
    pub files: Vec<String>,
    pub cost_usd: f64,
    /// Tokens que leyó el modelo: entrada + caché (leída y escrita).
    pub tokens_read: i64,
    /// Tokens que escribió el modelo.
    pub tokens_written: i64,
    pub created_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// Módulo cuyos ficheros se generaron (`None`: todos).
    pub module_id: Option<String>,
}

/// El Docker de un módulo: la última generación que lo tocó (o la que está
/// en marcha) y lo que se generó para él.
#[derive(Serialize, ToSchema)]
pub struct ModuleShip {
    pub run: Option<ShipRun>,
    pub module: Option<ShipModule>,
}

impl From<myfactory_proto::ship::v1::ShipRun> for ShipRun {
    fn from(r: myfactory_proto::ship::v1::ShipRun) -> Self {
        use myfactory_proto::ship::v1::ShipStatus as S;
        let status = match r.status() {
            S::Queued => "queued",
            S::Running => "running",
            S::Succeeded => "succeeded",
            S::Failed => "failed",
            S::Unspecified => "unknown",
        };
        Self {
            status: status.to_owned(),
            cost_usd: r.cost_micros_usd as f64 / 1e6,
            tokens_read: r.tokens_read,
            tokens_written: r.tokens_written,
            created_at: ts(r.created_at),
            started_at: ts(r.started_at),
            finished_at: ts(r.finished_at),
            modules: r
                .modules
                .into_iter()
                .map(|m| ShipModule {
                    module_id: m.module_id,
                    name: m.name,
                    kind: m.kind,
                    ecosystem: m.ecosystem,
                    framework: m.framework,
                    port: m.port,
                    route: m.route,
                    files: m.files,
                    kept: m.kept,
                    warnings: m.warnings,
                    used_llm: m.used_llm,
                    skipped: m.skipped,
                    backing: m.backing,
                })
                .collect(),
            module_id: (!r.module_id.is_empty()).then_some(r.module_id),
            id: r.id,
            project_id: r.project_id,
            error: r.error,
            requested_by: r.requested_by,
            commit: r.commit,
            files: r.files,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct ShipRunList {
    pub runs: Vec<ShipRun>,
}

#[derive(Serialize, ToSchema)]
pub struct Deploy {
    pub id: String,
    pub project_id: String,
    /// queued, running, succeeded o failed.
    pub status: String,
    pub error: String,
    pub requested_by: String,
    /// Commit desplegado.
    pub commit: String,
    /// Servidor.
    pub host: String,
    /// Carpeta de la release en el servidor.
    pub release: String,
    /// Salida de las órdenes remotas (vacío en los listados).
    pub log: String,
    pub warnings: Vec<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// Despliegue cuya release se repitió (vuelta atrás).
    pub rollback_of: Option<String>,
    /// Variables de entorno de cada módulo: solo los nombres.
    pub env: Vec<ModuleEnv>,
    /// Módulo desplegado (cada uno se despliega por separado).
    pub module_id: Option<String>,
    pub module: String,
}

#[derive(Serialize, ToSchema)]
pub struct ModuleEnv {
    pub module: String,
    pub names: Vec<String>,
}

impl From<myfactory_proto::ship::v1::Deploy> for Deploy {
    fn from(d: myfactory_proto::ship::v1::Deploy) -> Self {
        use myfactory_proto::ship::v1::ShipStatus as S;
        let status = match d.status() {
            S::Queued => "queued",
            S::Running => "running",
            S::Succeeded => "succeeded",
            S::Failed => "failed",
            S::Unspecified => "unknown",
        };
        Self {
            status: status.to_owned(),
            created_at: ts(d.created_at),
            started_at: ts(d.started_at),
            finished_at: ts(d.finished_at),
            id: d.id,
            project_id: d.project_id,
            error: d.error,
            requested_by: d.requested_by,
            commit: d.commit,
            host: d.host,
            release: d.release,
            log: d.log,
            warnings: d.warnings,
            rollback_of: (!d.rollback_of.is_empty()).then_some(d.rollback_of),
            module_id: (!d.module_id.is_empty()).then_some(d.module_id),
            module: d.module,
            env: d
                .env
                .into_iter()
                .map(|e| ModuleEnv {
                    module: e.module,
                    names: e.names,
                })
                .collect(),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct DeployList {
    pub deploys: Vec<Deploy>,
}

/// Despliegue de todo el proyecto: los despliegues encolados, en el orden en
/// que se hacen, y los módulos que no se despliegan con el motivo.
#[derive(Serialize, ToSchema)]
pub struct DeployAll {
    pub deploys: Vec<Deploy>,
    pub skipped: Vec<String>,
}

// --- Tickets de Jira ----------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct Ticket {
    pub task_id: String,
    pub plan_id: String,
    pub module_id: Option<String>,
    /// PROY-123 (vacío si no se pudo crear).
    pub issue_key: String,
    pub url: String,
    /// pending, created, failed o deleted (borrado en Jira).
    pub state: String,
    /// Último error con Jira.
    pub error: String,
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema)]
pub struct TicketList {
    pub tickets: Vec<Ticket>,
    /// El proyecto tiene los valores JIRA_*.
    pub configured: bool,
    /// Acciones con Jira por hacer (reintentos incluidos).
    pub pending_actions: i32,
    /// Último error de una acción con Jira.
    pub last_error: String,
}

impl From<myfactory_proto::ticket::v1::ListTicketsResponse> for TicketList {
    fn from(r: myfactory_proto::ticket::v1::ListTicketsResponse) -> Self {
        Self {
            tickets: r
                .tickets
                .into_iter()
                .map(|t| Ticket {
                    updated_at: ts(t.updated_at),
                    task_id: t.task_id,
                    plan_id: t.plan_id,
                    module_id: (!t.module_id.is_empty()).then_some(t.module_id),
                    issue_key: t.issue_key,
                    url: t.url,
                    state: t.state,
                    error: t.error,
                })
                .collect(),
            configured: r.configured,
            pending_actions: r.pending_actions,
            last_error: r.last_error,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct JiraCheck {
    pub ok: bool,
    pub message: String,
}

// --- Tablero de tasks (myfactory-ticket) ----------------------------------------

/// Task del tablero: un issue de Jira con la etiqueta «to-do».
#[derive(Serialize, ToSchema)]
pub struct BoardTask {
    pub id: String,
    pub project_id: String,
    pub issue_key: String,
    pub url: String,
    pub summary: String,
    pub description: String,
    pub labels: Vec<String>,
    /// todo, doing, blocked o done.
    pub column: String,
    /// internal o external ('' hasta que empieza).
    pub resolve_in: String,
    pub external_path: String,
    /// internal: el plan de myfactory-code.
    pub plan_id: Option<String>,
    /// external: rama con el commit.
    pub branch: String,
    pub commit: String,
    /// Resumen al terminar.
    pub result: String,
    /// Motivo del bloqueo o último error con Jira.
    pub error: String,
    pub created_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// External: el trabajo está hecho y en `branch`; «Reintentar» solo lo
    /// sube y lo despliega.
    pub ship_pending: bool,
    /// task (un issue de Jira) o release («Send to production»).
    pub kind: String,
    /// task: cuándo se envió a producción.
    pub released_at: Option<DateTime<Utc>>,
}

impl From<myfactory_proto::ticket::v1::BoardTask> for BoardTask {
    fn from(t: myfactory_proto::ticket::v1::BoardTask) -> Self {
        Self {
            created_at: ts(t.created_at),
            started_at: ts(t.started_at),
            finished_at: ts(t.finished_at),
            ship_pending: t.ship_pending,
            released_at: ts(t.released_at),
            kind: t.kind,
            id: t.id,
            project_id: t.project_id,
            issue_key: t.issue_key,
            url: t.url,
            summary: t.summary,
            description: t.description,
            labels: t.labels,
            column: t.column,
            resolve_in: t.resolve_in,
            external_path: t.external_path,
            plan_id: (!t.plan_id.is_empty()).then_some(t.plan_id),
            branch: t.branch,
            commit: t.commit,
            result: t.result,
            error: t.error,
        }
    }
}

/// «Resolve in» del tablero.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct BoardSettings {
    /// internal (un plan de myfactory-code) o external (Claude Code en una
    /// carpeta del host, con myfactory-runner).
    pub resolve_in: String,
    /// Ruta absoluta de la carpeta en el host (external).
    #[serde(default)]
    pub external_path: String,
    /// El proyecto tiene tablero (desde que guarda los ajustes).
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Serialize, ToSchema)]
pub struct Board {
    pub settings: BoardSettings,
    pub tasks: Vec<BoardTask>,
    pub jira_configured: bool,
    /// Última lectura de Jira.
    pub last_sync_at: Option<DateTime<Utc>>,
    pub last_sync_error: String,
}

impl From<myfactory_proto::ticket::v1::Board> for Board {
    fn from(b: myfactory_proto::ticket::v1::Board) -> Self {
        let s = b.settings.unwrap_or_default();
        Self {
            settings: BoardSettings {
                resolve_in: s.resolve_in,
                external_path: s.external_path,
                enabled: s.enabled,
            },
            tasks: b.tasks.into_iter().map(Into::into).collect(),
            jira_configured: b.jira_configured,
            last_sync_at: ts(b.last_sync_at),
            last_sync_error: b.last_sync_error,
        }
    }
}

/// Lo que toma myfactory-runner: la task, si hay alguna.
#[derive(Serialize, ToSchema)]
pub struct BoardClaim {
    pub task: Option<BoardTask>,
    /// Token de GitHub del proyecto (Ticket → Settings), para subir y
    /// desplegar. Sin él, el runner usa lo que tenga su equipo.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_token: Option<String>,
    /// Instrucciones por repositorio (pestaña Repo) para el prompt.
    pub repo_instructions: Vec<RepoInstruction>,
}

/// Instrucciones para un repositorio: se añaden al prompt de Claude Code
/// cuando una task trabaja en él.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct RepoInstruction {
    /// Nombre de la carpeta del repositorio.
    pub repo: String,
    pub instructions: String,
}

impl From<myfactory_proto::ticket::v1::RepoInstruction> for RepoInstruction {
    fn from(r: myfactory_proto::ticket::v1::RepoInstruction) -> Self {
        Self {
            repo: r.repo,
            instructions: r.instructions,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct RepoInstructionList {
    pub repos: Vec<RepoInstruction>,
}

/// Cómo terminó una task external.
#[derive(Deserialize, ToSchema)]
pub struct FinishBoardTask {
    /// done o blocked.
    pub status: String,
    #[serde(default)]
    pub result: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub commit: String,
    /// Con blocked: Claude Code terminó bien y el commit está en `branch`;
    /// solo falló el push o el despliegue.
    #[serde(default)]
    pub ship_pending: bool,
}

/// Una línea del log de una task.
#[derive(Serialize, ToSchema)]
pub struct BoardLogLine {
    /// Orden; el de la última línea sirve de `after`.
    pub seq: i64,
    pub at: Option<DateTime<Utc>>,
    pub text: String,
}

/// Log de una task del tablero.
#[derive(Serialize, ToSchema)]
pub struct BoardTaskLog {
    pub lines: Vec<BoardLogLine>,
    /// Columna de la task ahora: todo, doing, blocked o done.
    pub column: String,
}

impl From<myfactory_proto::ticket::v1::BoardTaskLog> for BoardTaskLog {
    fn from(l: myfactory_proto::ticket::v1::BoardTaskLog) -> Self {
        Self {
            lines: l
                .lines
                .into_iter()
                .map(|l| BoardLogLine {
                    seq: l.seq,
                    at: ts(l.at),
                    text: l.text,
                })
                .collect(),
            column: l.column,
        }
    }
}

/// Lo que va haciendo quien resuelve la task.
#[derive(Deserialize, ToSchema)]
pub struct AppendBoardLog {
    pub lines: Vec<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct ClaimBoardTask {
    /// Nombre del runner (para Tracking).
    #[serde(default)]
    pub runner: String,
}

// --- Validación (myfactory-validation) -----------------------------------------

/// Un caso de la validación: una petición a un módulo y lo que se esperaba.
#[derive(Serialize, ToSchema)]
pub struct ValidationCase {
    pub id: String,
    pub module: String,
    /// isolated, connected, service_down o stack.
    pub phase: String,
    /// http o grpc.
    pub transport: String,
    pub operation: String,
    /// contract, minimal, invalid, not_found, rule, service_down o scenario.
    pub kind: String,
    pub description: String,
    pub request: String,
    pub expected: String,
    pub actual: String,
    pub passed: bool,
    pub skipped: bool,
    pub ms: i64,
    /// Para ver su recorrido en los logs.
    pub tracking_id: String,
    /// Los pasos de un escenario (`scenario`, fase `stack`).
    pub steps: Vec<ScenarioStep>,
}

/// Un paso de un escenario de `rules/scenarios.json`.
#[derive(Serialize, ToSchema)]
pub struct ScenarioStep {
    /// `POST /auth/login` o `SQL auth`.
    pub label: String,
    /// La petición o la sentencia, con los valores ya puestos.
    pub request: String,
    pub expected: String,
    pub actual: String,
    pub passed: bool,
    /// No se ejecutó: falló un paso anterior.
    pub skipped: bool,
    pub ms: i64,
}

#[derive(Serialize, ToSchema)]
pub struct ValidationModule {
    pub module_id: String,
    pub module: String,
    /// api o service.
    pub kind: String,
    pub built: bool,
    pub build_output: String,
    pub started: bool,
    pub start_output: String,
    pub passed: i32,
    pub failed: i32,
    pub skipped: i32,
}

#[derive(Serialize, ToSchema)]
pub struct Validation {
    pub id: String,
    pub project_id: String,
    /// Vacío = todos los api y service del proyecto.
    pub module_ids: Vec<String>,
    /// queued, running, passed, failed, error o cancelled.
    pub status: String,
    pub requested_by: String,
    pub commit: String,
    pub error: String,
    /// En qué va: copy, build, isolated, connected, service_down.
    pub stage: String,
    pub created_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub modules: Vec<ValidationModule>,
    /// Vacío en los listados.
    pub cases: Vec<ValidationCase>,
    pub passed: i32,
    pub failed: i32,
    pub skipped: i32,
}

#[derive(Serialize, ToSchema)]
pub struct ValidationList {
    pub validations: Vec<Validation>,
}

#[derive(Deserialize, ToSchema)]
pub struct StartValidation {
    /// Módulos a validar; vacío = todos los api y service.
    #[serde(default)]
    pub module_ids: Vec<String>,
}

/// Vista previa de un módulo frontend: su build servido por el NGINX de la
/// fábrica, sin backend.
#[derive(Serialize, ToSchema)]
pub struct Preview {
    pub module_id: String,
    /// none (nunca se ha compilado), building, ready o failed.
    pub status: String,
    /// `<módulo>.<proyecto>`: se abre en `http://<host>.localhost:<puerto de la fábrica>/`.
    pub host: String,
    /// Commit de main compilado.
    pub commit: String,
    pub error: String,
    /// El final de la salida, si falló.
    pub output: String,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

impl From<myfactory_proto::validation::v1::Preview> for Preview {
    fn from(p: myfactory_proto::validation::v1::Preview) -> Self {
        use myfactory_proto::validation::v1::PreviewStatus as S;
        let status = match p.status() {
            S::Building => "building",
            S::Ready => "ready",
            S::Failed => "failed",
            S::None | S::Unspecified => "none",
        };
        Self {
            module_id: p.module_id,
            status: status.into(),
            host: p.host,
            commit: p.commit,
            error: p.error,
            output: p.output,
            started_at: ts(p.started_at),
            finished_at: ts(p.finished_at),
        }
    }
}

impl From<myfactory_proto::validation::v1::Validation> for Validation {
    fn from(v: myfactory_proto::validation::v1::Validation) -> Self {
        use myfactory_proto::validation::v1::ValidationStatus as S;
        let status = match v.status() {
            S::Queued => "queued",
            S::Running => "running",
            S::Passed => "passed",
            S::Failed => "failed",
            S::Error => "error",
            S::Cancelled => "cancelled",
            S::Unspecified => "unknown",
        };
        Self {
            id: v.id,
            project_id: v.project_id,
            module_ids: v.module_ids,
            status: status.into(),
            requested_by: v.requested_by,
            commit: v.commit,
            error: v.error,
            stage: v.stage,
            created_at: ts(v.created_at),
            started_at: ts(v.started_at),
            finished_at: ts(v.finished_at),
            modules: v
                .modules
                .into_iter()
                .map(|m| ValidationModule {
                    module_id: m.module_id,
                    module: m.module,
                    kind: m.kind,
                    built: m.built,
                    build_output: m.build_output,
                    started: m.started,
                    start_output: m.start_output,
                    passed: m.passed,
                    failed: m.failed,
                    skipped: m.skipped,
                })
                .collect(),
            cases: v
                .cases
                .into_iter()
                .map(|c| ValidationCase {
                    id: c.id,
                    module: c.module,
                    phase: c.phase,
                    transport: c.transport,
                    operation: c.operation,
                    kind: c.kind,
                    description: c.description,
                    request: c.request,
                    expected: c.expected,
                    actual: c.actual,
                    passed: c.passed,
                    skipped: c.skipped,
                    ms: c.ms,
                    tracking_id: c.tracking_id,
                    steps: c
                        .steps
                        .into_iter()
                        .map(|s| ScenarioStep {
                            label: s.label,
                            request: s.request,
                            expected: s.expected,
                            actual: s.actual,
                            passed: s.passed,
                            skipped: s.skipped,
                            ms: s.ms,
                        })
                        .collect(),
                })
                .collect(),
            passed: v.passed,
            failed: v.failed,
            skipped: v.skipped,
        }
    }
}

// --- Logs (myfactory-logs) -------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct LogLine {
    pub id: i64,
    pub module_id: String,
    pub module: String,
    /// validation o deploy.
    pub source: String,
    /// Id de la validación (vacío en lo desplegado).
    pub source_id: String,
    pub container: String,
    pub ts: Option<DateTime<Utc>>,
    /// error, warn, info, debug o trace.
    pub level: String,
    pub tracking_id: String,
    pub operation: String,
    pub message: String,
    /// El resto de campos de la línea.
    #[schema(value_type = Object)]
    pub fields: Json,
}

impl From<myfactory_proto::logs::v1::LogLine> for LogLine {
    fn from(l: myfactory_proto::logs::v1::LogLine) -> Self {
        use myfactory_proto::logs::v1::LogSource as S;
        Self {
            id: l.id,
            source: match l.source() {
                S::Deploy => "deploy",
                _ => "validation",
            }
            .into(),
            module_id: l.module_id,
            module: l.module,
            source_id: l.source_id,
            container: l.container,
            ts: ts(l.ts),
            level: l.level,
            tracking_id: l.tracking_id,
            operation: l.operation,
            message: l.message,
            fields: serde_json::from_str(&l.fields_json).unwrap_or(Json::Null),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct LogPage {
    pub lines: Vec<LogLine>,
    pub next_before_id: Option<i64>,
}

/// Lo que hizo un módulo con una petición.
#[derive(Serialize, ToSchema)]
pub struct FlowHop {
    pub module: String,
    pub operation: String,
    pub started: Option<DateTime<Utc>>,
    pub ms: i64,
    /// OK, NotFound ORDER_NOT_FOUND, 404...
    pub outcome: String,
    pub failed: bool,
}

/// El recorrido de un trackingId por los módulos.
#[derive(Serialize, ToSchema)]
pub struct Flow {
    pub tracking_id: String,
    pub hops: Vec<FlowHop>,
    pub lines: Vec<LogLine>,
}

impl From<myfactory_proto::logs::v1::Flow> for Flow {
    fn from(f: myfactory_proto::logs::v1::Flow) -> Self {
        Self {
            tracking_id: f.tracking_id,
            hops: f
                .hops
                .into_iter()
                .map(|h| FlowHop {
                    module: h.module,
                    operation: h.operation,
                    started: ts(h.started),
                    ms: h.ms,
                    outcome: h.outcome,
                    failed: h.failed,
                })
                .collect(),
            lines: f.lines.into_iter().map(Into::into).collect(),
        }
    }
}

/// Recogida de los logs de un módulo desplegado.
#[derive(Serialize, ToSchema)]
pub struct LogCollection {
    pub module_id: String,
    pub enabled: bool,
    pub last_ts: Option<DateTime<Utc>>,
    pub last_fetch: Option<DateTime<Utc>>,
    pub last_error: String,
}

impl From<myfactory_proto::logs::v1::Collection> for LogCollection {
    fn from(c: myfactory_proto::logs::v1::Collection) -> Self {
        Self {
            module_id: c.module_id,
            enabled: c.enabled,
            last_ts: ts(c.last_ts),
            last_fetch: ts(c.last_fetch),
            last_error: c.last_error,
        }
    }
}

#[derive(Deserialize, ToSchema)]
pub struct SetLogCollection {
    pub enabled: bool,
}
