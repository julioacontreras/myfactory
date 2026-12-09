//! Estado compartido: configuración y clientes gRPC de los servicios internos.

use std::sync::Arc;

use myfactory_proto::analyzer::v1::analyzer_service_client::AnalyzerServiceClient;
use myfactory_proto::code::v1::code_service_client::CodeServiceClient;
use myfactory_proto::distill::v1::distill_service_client::DistillServiceClient;
use myfactory_proto::logs::v1::logs_service_client::LogsServiceClient;
use myfactory_proto::memory::v1::{
    database_service_client::DatabaseServiceClient, graph_service_client::GraphServiceClient,
    module_service_client::ModuleServiceClient, project_service_client::ProjectServiceClient,
    value_service_client::ValueServiceClient, workspace_service_client::WorkspaceServiceClient,
};
use myfactory_proto::ship::v1::ship_service_client::ShipServiceClient;
use myfactory_proto::ticket::v1::ticket_service_client::TicketServiceClient;
use myfactory_proto::tracking::v1::tracking_service_client::TrackingServiceClient;
use myfactory_proto::validation::v1::validation_service_client::ValidationServiceClient;
use tonic::transport::Channel;

use crate::config::Config;

/// Los clientes de tonic se clonan barato: comparten el canal.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub projects: ProjectServiceClient<Channel>,
    pub modules: ModuleServiceClient<Channel>,
    pub values: ValueServiceClient<Channel>,
    pub workspace: WorkspaceServiceClient<Channel>,
    /// Bases de datos del legacy (un DDL grande pasa de los 4 MiB).
    pub databases: DatabaseServiceClient<Channel>,
    pub tracking: TrackingServiceClient<Channel>,
    pub graph: GraphServiceClient<Channel>,
    pub analyzer: AnalyzerServiceClient<Channel>,
    pub code: CodeServiceClient<Channel>,
    pub ship: ShipServiceClient<Channel>,
    pub tickets: TicketServiceClient<Channel>,
    pub validation: ValidationServiceClient<Channel>,
    pub logs: LogsServiceClient<Channel>,
    /// Modelos propios: ejemplos, datasets, versiones y la cola del entrenador.
    pub distill: DistillServiceClient<Channel>,
}

/// Mensajes gRPC de hasta 64 MiB (la lectura directa de ficheros).
const MAX_MESSAGE: usize = 64 * 1024 * 1024;

impl AppState {
    pub fn new(config: Config) -> anyhow::Result<Self> {
        let memory = myfactory_rpc::uds::channel(myfactory_rpc::uds::socket_path(
            &config.socket_dir,
            "myfactory-memory",
        ))?;
        let tracking = myfactory_rpc::uds::channel(myfactory_rpc::uds::socket_path(
            &config.socket_dir,
            "myfactory-tracking",
        ))?;
        let analyzer = myfactory_rpc::uds::channel(myfactory_rpc::uds::socket_path(
            &config.socket_dir,
            "myfactory-analyzer",
        ))?;
        let code = myfactory_rpc::uds::channel(myfactory_rpc::uds::socket_path(
            &config.socket_dir,
            "myfactory-code",
        ))?;
        let ship = myfactory_rpc::uds::channel(myfactory_rpc::uds::socket_path(
            &config.socket_dir,
            "myfactory-ship",
        ))?;
        let tickets = myfactory_rpc::uds::channel(myfactory_rpc::uds::socket_path(
            &config.socket_dir,
            "myfactory-ticket",
        ))?;
        let validation = myfactory_rpc::uds::channel(myfactory_rpc::uds::socket_path(
            &config.socket_dir,
            "myfactory-validation",
        ))?;
        let logs = myfactory_rpc::uds::channel(myfactory_rpc::uds::socket_path(
            &config.socket_dir,
            "myfactory-logs",
        ))?;
        let distill = myfactory_rpc::uds::channel(myfactory_rpc::uds::socket_path(
            &config.socket_dir,
            "myfactory-distill",
        ))?;
        Ok(Self {
            distill: DistillServiceClient::new(distill)
                .max_decoding_message_size(MAX_MESSAGE)
                .max_encoding_message_size(MAX_MESSAGE),
            validation: ValidationServiceClient::new(validation),
            logs: LogsServiceClient::new(logs).max_decoding_message_size(MAX_MESSAGE),
            tickets: TicketServiceClient::new(tickets),
            ship: ShipServiceClient::new(ship),
            config: Arc::new(config),
            code: CodeServiceClient::new(code),
            graph: GraphServiceClient::new(memory.clone()).max_decoding_message_size(MAX_MESSAGE),
            analyzer: AnalyzerServiceClient::new(analyzer).max_decoding_message_size(MAX_MESSAGE),
            projects: ProjectServiceClient::new(memory.clone())
                .max_decoding_message_size(MAX_MESSAGE),
            modules: ModuleServiceClient::new(memory.clone())
                .max_decoding_message_size(MAX_MESSAGE),
            values: ValueServiceClient::new(memory.clone()),
            databases: DatabaseServiceClient::new(memory.clone())
                .max_decoding_message_size(MAX_MESSAGE)
                .max_encoding_message_size(MAX_MESSAGE),
            workspace: WorkspaceServiceClient::new(memory).max_decoding_message_size(MAX_MESSAGE),
            tracking: TrackingServiceClient::new(tracking),
        })
    }
}
