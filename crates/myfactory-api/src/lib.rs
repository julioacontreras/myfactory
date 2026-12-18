//! myfactory-api: API REST entre el frontend y los servicios internos.
//!
//! Sin autenticación por ahora: solo debe ser accesible desde 127.0.0.1 o una
//! red privada.

pub mod config;
pub mod crypto;
pub mod error;
pub mod models;
pub mod routes;
pub mod state;

use axum::Json;
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderValue, Method};
use tower_http::cors::CorsLayer;
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

pub use config::Config;
pub use state::AppState;

use routes::{
    analysis, board, code, data, databases, distill, git_repos, ir, logs, migration, modules,
    projects, ship, tickets, tracking, validation, values, workspace,
};

#[derive(OpenApi)]
#[openapi(info(title = "MyFactory API", version = "0.1.0"))]
struct ApiDoc;

#[utoipa::path(get, path = "/api/health", tag = "health",
    responses((status = 200, body = models::Health)))]
async fn health() -> Json<models::Health> {
    Json(models::Health {
        status: "ok".into(),
    })
}

/// Rutas y su documentación OpenAPI.
fn api_router() -> OpenApiRouter<AppState> {
    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(health))
        .routes(routes!(projects::list_projects, projects::create_project))
        .routes(routes!(projects::get_project, projects::delete_project))
        .routes(routes!(modules::list_modules, modules::create_modules))
        .routes(routes!(modules::import_module))
        .routes(routes!(
            modules::get_module,
            modules::update_module,
            modules::delete_module
        ))
        .routes(routes!(modules::rename_module))
        .routes(routes!(
            modules::get_module_rules,
            modules::save_module_rules
        ))
        .routes(routes!(
            modules::get_module_endpoints,
            modules::save_module_endpoints
        ))
        .routes(routes!(
            modules::get_module_schema,
            modules::save_module_schema
        ))
        .routes(routes!(modules::plan_module_schema))
        .routes(routes!(modules::extract_module_rules))
        .routes(routes!(modules::stop_module_rules))
        .routes(routes!(ir::get_module_ir))
        .routes(routes!(modules::approve_module_rules))
        .routes(routes!(modules::export_module_zip))
        .routes(routes!(
            projects::get_llm_settings,
            projects::update_llm_settings
        ))
        .routes(routes!(projects::get_llm_usage))
        .routes(routes!(values::list_values))
        .routes(routes!(values::set_value, values::delete_value))
        .routes(routes!(values::list_module_values))
        .routes(routes!(
            values::set_module_value,
            values::delete_module_value
        ))
        .routes(routes!(workspace::import_zip))
        .routes(routes!(
            git_repos::list_git_repos,
            git_repos::create_git_repo
        ))
        .routes(routes!(
            git_repos::update_git_repo,
            git_repos::delete_git_repo
        ))
        .routes(routes!(git_repos::test_git_repo))
        .routes(routes!(git_repos::sync_git_repo))
        .routes(routes!(workspace::list_files))
        .routes(routes!(workspace::read_file))
        .routes(routes!(workspace::rollback))
        .routes(routes!(analysis::start_analysis, analysis::list_analyses))
        .routes(routes!(analysis::get_analysis))
        .routes(routes!(analysis::get_analysis_pdf))
        .routes(routes!(analysis::get_graph))
        // Sin el límite general: una copia con datos puede pesar varios GB y
        // la ruta pone el suyo mientras la reenvía a myfactory-memory.
        .merge(
            OpenApiRouter::new()
                .routes(routes!(
                    databases::import_database,
                    databases::list_databases
                ))
                .layer(DefaultBodyLimit::disable()),
        )
        .routes(routes!(databases::get_database))
        .routes(routes!(databases::compare_databases))
        .routes(routes!(
            databases::get_database_schema,
            databases::save_database_schema
        ))
        .routes(routes!(databases::plan_database_schema))
        .routes(routes!(databases::verify_database_split))
        .routes(routes!(databases::link_module_tables))
        .routes(routes!(databases::save_database_split))
        .routes(routes!(
            databases::link_database,
            databases::save_database_link
        ))
        .routes(routes!(databases::approve_database_split))
        .routes(routes!(databases::write_database_migration))
        .routes(routes!(databases::connect_database))
        .routes(routes!(
            migration::list_connectors,
            migration::create_connector
        ))
        .routes(routes!(
            migration::update_connector,
            migration::delete_connector
        ))
        .routes(routes!(migration::test_connector))
        .routes(routes!(migration::refresh_connector))
        .routes(routes!(migration::snapshot_connector))
        .routes(routes!(migration::get_module_migration))
        .routes(routes!(migration::save_module_links))
        .routes(routes!(data::get_service_data))
        .routes(routes!(data::get_service_rows))
        .routes(routes!(data::migrate_service))
        .routes(routes!(data::check_migration))
        .routes(routes!(
            databases::detect_legacy_databases,
            databases::import_legacy_database
        ))
        .routes(routes!(distill::get_overview))
        .routes(routes!(distill::list_examples))
        .routes(routes!(distill::get_example))
        .routes(routes!(distill::set_example_status))
        .routes(routes!(distill::list_failures))
        .routes(routes!(distill::freeze_dataset))
        .routes(routes!(distill::create_version))
        .routes(routes!(distill::activate_version))
        .routes(routes!(distill::retire_version))
        .routes(routes!(distill::backfill))
        .routes(routes!(distill::request_teacher))
        .routes(routes!(distill::claim_job))
        .routes(routes!(distill::finish_job))
        .routes(routes!(code::get_health))
        .routes(routes!(code::free_memory))
        .routes(routes!(code::list_plans))
        .routes(routes!(code::create_plan, code::list_module_plans))
        .routes(routes!(code::get_plan))
        .routes(routes!(code::approve_plan))
        .routes(routes!(code::stop_plan))
        .routes(routes!(code::pause_plan))
        .routes(routes!(code::resume_plan))
        .routes(routes!(code::start_task))
        .routes(routes!(code::retry_task))
        .routes(routes!(code::set_task_cycles))
        .routes(routes!(code::set_task_profile))
        .routes(routes!(code::review_student_task))
        .routes(routes!(code::cancel_task))
        .routes(routes!(code::split_task))
        .routes(routes!(ship::start_ship, ship::list_ships))
        .routes(routes!(ship::start_module_ship, ship::get_module_ship))
        .routes(routes!(ship::get_ship))
        .routes(routes!(ship::list_deploys, ship::start_deploy_all))
        .routes(routes!(ship::start_deploy, ship::list_module_deploys))
        .routes(routes!(ship::get_deploy))
        .routes(routes!(ship::rollback_deploy))
        .routes(routes!(tickets::list_tickets))
        .routes(routes!(tickets::check_jira))
        .routes(routes!(tickets::test_telegram))
        .routes(routes!(tickets::test_github))
        .routes(routes!(board::get_board, board::set_board_settings))
        .routes(routes!(board::sync_board))
        .routes(routes!(board::requeue_task))
        .routes(routes!(board::request_release))
        .routes(routes!(board::discard_task))
        .routes(routes!(board::claim_task))
        .routes(routes!(board::heartbeat_task))
        .routes(routes!(board::finish_task))
        .routes(routes!(board::task_log))
        .routes(routes!(board::append_task_log))
        .routes(routes!(
            board::list_repo_instructions,
            board::set_repo_instruction
        ))
        .routes(routes!(board::delete_repo_instruction))
        .routes(routes!(tracking::list_all_steps))
        .routes(routes!(tracking::list_project_steps))
        .routes(routes!(tracking::all_events))
        .routes(routes!(tracking::project_events))
        .routes(routes!(
            validation::start_validation,
            validation::list_validations
        ))
        .routes(routes!(validation::get_validation))
        .routes(routes!(validation::cancel_validation))
        .routes(routes!(validation::get_preview, validation::start_preview))
        .routes(routes!(logs::list_logs))
        .routes(routes!(logs::get_flow))
        .routes(routes!(logs::log_events))
        .routes(routes!(logs::get_log_collection, logs::set_log_collection))
}

/// Documento OpenAPI (lo usa el frontend para generar sus tipos).
pub fn openapi() -> utoipa::openapi::OpenApi {
    api_router().split_for_parts().1
}

/// Aplicación completa: rutas, `/api/openapi.json`, CORS y límite de subida.
pub fn app(state: AppState) -> axum::Router {
    let (router, spec) = api_router().split_for_parts();
    let origins: Vec<HeaderValue> = state
        .config
        .cors_origins
        .iter()
        .filter_map(|o| o.parse().ok())
        .collect();
    let cors = CorsLayer::new()
        .allow_origin(origins)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ])
        .allow_headers(tower_http::cors::Any);
    // Margen sobre el zip para las cabeceras del multipart.
    let body_limit = state.config.max_upload_bytes + 64 * 1024;
    router
        .route(
            "/api/openapi.json",
            axum::routing::get(move || async move { Json(spec) }),
        )
        .layer(DefaultBodyLimit::max(body_limit))
        .layer(cors)
        .with_state(state)
}

/// Arranca el servidor en `listener` hasta que `shutdown` termine.
pub async fn serve(
    listener: tokio::net::TcpListener,
    state: AppState,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    tracing::info!(addr = %listener.local_addr()?, "myfactory-api listening");
    axum::serve(listener, app(state))
        .with_graceful_shutdown(shutdown)
        .await?;
    tracing::info!("myfactory-api stopped");
    Ok(())
}
