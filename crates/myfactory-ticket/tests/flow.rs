//! De punta a punta: myfactory-tracking y myfactory-memory reales, un
//! myfactory-code falso que solo sirve el plan y un Jira falso. Los pasos se
//! registran en Tracking como los registra myfactory-code. Necesita
//! `TEST_DATABASE_URL`; sin ella, se salta.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use myfactory_proto::code::v1::{
    ApprovePlanRequest, CancelTaskRequest, CreatePlanRequest, GetPlanRequest, ListPlansRequest,
    ListPlansResponse, Plan, RetryTaskRequest, Task, TaskStatus,
    code_service_server::{CodeService, CodeServiceServer},
};
use myfactory_proto::memory::v1::{
    CreateProjectRequest, SetValueRequest, project_service_client::ProjectServiceClient,
    value_service_client::ValueServiceClient,
};
use myfactory_proto::ticket::v1::{
    CheckJiraRequest, ListTicketsRequest, ticket_service_client::TicketServiceClient,
};
use myfactory_proto::tracking::v1::{
    ListStepsRequest, RecordStepRequest, StepStatus, tracking_service_client::TrackingServiceClient,
};
use myfactory_ticket::jira::{Config, Jira, JiraError, NewIssue};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tonic::{Request, Response, Status};
use uuid::Uuid;

/// Llamada recibida por el Jira falso.
#[derive(Clone, Debug, PartialEq)]
enum Call {
    Create(String, Vec<String>),
    Move(String, String),
    Comment(String, String),
}

#[derive(Default)]
struct FakeJira {
    calls: Mutex<Vec<Call>>,
    /// Las primeras N creaciones fallan como si Jira estuviera caído.
    fail_creates: Mutex<u32>,
    next: Mutex<u32>,
}

#[tonic::async_trait]
impl Jira for FakeJira {
    async fn create_issue(&self, _cfg: &Config, issue: &NewIssue) -> Result<String, JiraError> {
        {
            let mut f = self.fail_creates.lock().unwrap();
            if *f > 0 {
                *f -= 1;
                return Err(JiraError::Retry("Jira respondió 503".into()));
            }
        }
        let mut n = self.next.lock().unwrap();
        *n += 1;
        let key = format!("TIENDA-{n}");
        self.calls
            .lock()
            .unwrap()
            .push(Call::Create(issue.summary.clone(), issue.labels.clone()));
        Ok(key)
    }
    async fn move_to(&self, _cfg: &Config, key: &str, category: &str) -> Result<bool, JiraError> {
        self.calls
            .lock()
            .unwrap()
            .push(Call::Move(key.into(), category.into()));
        Ok(true)
    }
    async fn comment(&self, _cfg: &Config, key: &str, text: &str) -> Result<(), JiraError> {
        self.calls
            .lock()
            .unwrap()
            .push(Call::Comment(key.into(), text.into()));
        Ok(())
    }
    async fn check(&self, cfg: &Config) -> Result<(String, String), JiraError> {
        Ok(("Dev".into(), cfg.project_key.clone()))
    }
}

/// myfactory-code falso: solo GetPlan.
struct FakeCode {
    plan: Plan,
}

#[tonic::async_trait]
impl CodeService for FakeCode {
    async fn create_plan(&self, _: Request<CreatePlanRequest>) -> Result<Response<Plan>, Status> {
        Err(Status::unimplemented(""))
    }
    async fn get_plan(&self, r: Request<GetPlanRequest>) -> Result<Response<Plan>, Status> {
        if r.get_ref().plan_id == self.plan.id {
            Ok(Response::new(self.plan.clone()))
        } else {
            Err(Status::not_found("el plan no existe"))
        }
    }
    async fn list_plans(
        &self,
        _: Request<ListPlansRequest>,
    ) -> Result<Response<ListPlansResponse>, Status> {
        Err(Status::unimplemented(""))
    }
    async fn approve_plan(&self, _: Request<ApprovePlanRequest>) -> Result<Response<Plan>, Status> {
        Err(Status::unimplemented(""))
    }
    async fn retry_task(&self, _: Request<RetryTaskRequest>) -> Result<Response<Task>, Status> {
        Err(Status::unimplemented(""))
    }
    async fn cancel_task(&self, _: Request<CancelTaskRequest>) -> Result<Response<Task>, Status> {
        Err(Status::unimplemented(""))
    }
}

async fn pool(url: &str, prefix: &str) -> sqlx::PgPool {
    let schema = format!("{prefix}_{}", Uuid::new_v4().simple());
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(url)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let options: PgConnectOptions = url.parse().unwrap();
    PgPoolOptions::new()
        .max_connections(5)
        .connect_with(options.options([("search_path", schema.as_str())]))
        .await
        .unwrap()
}

async fn wait_for(path: &std::path::Path) {
    for _ in 0..200 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no apareció {}", path.display());
}

fn task(seq: i32, title: &str, status: TaskStatus) -> Task {
    Task {
        id: Uuid::new_v4().to_string(),
        seq,
        title: title.into(),
        description: format!("Descripción de {title}"),
        acceptance_criteria: vec!["funciona".into()],
        complexity: "medium".into(),
        status: status as i32,
        ..Default::default()
    }
}

#[tokio::test]
async fn tickets_follow_the_tasks() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let never = std::future::pending::<()>;

    // myfactory-tracking.
    let trk_pool = pool(&url, "tracking_test").await;
    myfactory_tracking::MIGRATOR.run(&trk_pool).await.unwrap();
    let trk_socket = dir.path().join("myfactory-tracking.sock");
    let s = trk_socket.clone();
    tokio::spawn(async move { myfactory_tracking::serve(trk_pool, &s, never()).await });
    wait_for(&trk_socket).await;
    let trk_channel = myfactory_rpc::uds::channel(&trk_socket).unwrap();
    let mut tracking = TrackingServiceClient::new(trk_channel.clone());

    // myfactory-memory.
    let mem_pool = pool(&url, "memory_test").await;
    myfactory_memory::MIGRATOR.run(&mem_pool).await.unwrap();
    let mem_ctx = Arc::new(myfactory_memory::Ctx {
        pool: mem_pool,
        config: myfactory_memory::Config::with_workspaces(dir.path().join("workspaces")),
        tracker: Arc::new(myfactory_memory::tracker::MemoryTracker::default()),
        graph: Arc::new(myfactory_memory::graph::NoGraph),
    });
    let mem_socket = dir.path().join("myfactory-memory.sock");
    let s = mem_socket.clone();
    tokio::spawn(async move { myfactory_memory::serve(mem_ctx, &s, never()).await });
    wait_for(&mem_socket).await;
    let mem_channel = myfactory_rpc::uds::channel(&mem_socket).unwrap();

    let p = ProjectServiceClient::new(mem_channel.clone())
        .create_project(CreateProjectRequest {
            name: "Tienda".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let identity = age::x25519::Identity::generate();
    let mut values = ValueServiceClient::new(mem_channel.clone());
    for (name, value, secret) in [
        ("JIRA_URL", "https://empresa.atlassian.net", false),
        ("JIRA_EMAIL", "dev@empresa.com", false),
        ("JIRA_API_TOKEN", "token", true),
        ("JIRA_PROJECT_KEY", "TIENDA", false),
    ] {
        values
            .set_value(SetValueRequest {
                project_id: p.id.clone(),
                name: name.into(),
                is_secret: secret,
                value: if secret {
                    age::encrypt(&identity.to_public(), value.as_bytes()).unwrap()
                } else {
                    value.as_bytes().to_vec()
                },
                destination: "jira".into(),
                environment: String::new(),
                requested_by: "test".into(),
            })
            .await
            .unwrap();
    }

    // Plan con tres tareas: dos aprobadas y una omitida.
    let t1 = task(1, "Corregir suma", TaskStatus::Queued);
    let t2 = task(2, "Añadir resta", TaskStatus::Queued);
    let t3 = task(3, "Omitida", TaskStatus::Skipped);
    let module_id = Uuid::new_v4().to_string();
    let plan = Plan {
        id: Uuid::new_v4().to_string(),
        project_id: p.id.clone(),
        module_id: module_id.clone(),
        module_name: "web".into(),
        tasks: vec![t1.clone(), t2.clone(), t3.clone()],
        ..Default::default()
    };
    let code_socket = dir.path().join("myfactory-code.sock");
    let incoming = myfactory_rpc::uds::bind(&code_socket).unwrap();
    let fake_code = FakeCode { plan: plan.clone() };
    tokio::spawn(async move {
        tonic::transport::Server::builder()
            .add_service(CodeServiceServer::new(fake_code))
            .serve_with_incoming(incoming)
            .await
    });
    wait_for(&code_socket).await;

    // myfactory-ticket, con la primera creación fallando.
    let jira = Arc::new(FakeJira {
        fail_creates: Mutex::new(1),
        ..Default::default()
    });
    let ticket_pool = pool(&url, "ticket_test").await;
    myfactory_ticket::MIGRATOR.run(&ticket_pool).await.unwrap();
    let ctx = Arc::new(myfactory_ticket::Ctx {
        pool: ticket_pool.clone(),
        config: myfactory_ticket::Config {
            poll_interval: Duration::from_millis(100),
            reconnect_delay: Duration::from_millis(100),
        },
        memory: myfactory_ticket::Memory::new(mem_channel.clone()),
        code: myfactory_proto::code::v1::code_service_client::CodeServiceClient::new(
            myfactory_rpc::uds::channel(&code_socket).unwrap(),
        ),
        tracking: TrackingServiceClient::new(trk_channel.clone()),
        tracker: Arc::new(myfactory_ticket::tracker::GrpcTracker::new(
            trk_channel.clone(),
        )),
        jira: jira.clone(),
        identity: Some(identity),
        wake: tokio::sync::Notify::new(),
    });
    let socket = dir.path().join("myfactory-ticket.sock");
    let s = socket.clone();
    tokio::spawn(async move { myfactory_ticket::serve(ctx, &s, never()).await });
    wait_for(&socket).await;
    let mut tickets = TicketServiceClient::new(myfactory_rpc::uds::channel(&socket).unwrap());
    // Que la suscripción esté abierta antes de registrar pasos.
    tokio::time::sleep(Duration::from_millis(300)).await;

    let step = |action: &str, job: &str, commit: &str, message: &str| RecordStepRequest {
        project_id: p.id.clone(),
        service: "myfactory-code".into(),
        job_id: job.into(),
        action: action.into(),
        status: StepStatus::Progress as i32,
        commit: commit.into(),
        message: message.into(),
        ..Default::default()
    };
    for s in [
        step("plan.approved", &plan.id, "", "2 tareas aprobadas"),
        step("task.start", &t1.id, "", "Tarea 1"),
        step("llm.call", &t1.id, "", "no interesa"),
        step("task.integrated", &t1.id, "0123456789abcdef", "Integrada"),
        step("task.start", &t2.id, "", "Tarea 2"),
        step("task.blocked", &t2.id, "", "agotó los ciclos"),
    ] {
        tracking.record_step(s).await.unwrap();
    }
    // Un paso de otro servicio no cuenta.
    tracking
        .record_step(RecordStepRequest {
            service: "myfactory-ship".into(),
            ..step("task.start", &t1.id, "", "")
        })
        .await
        .unwrap();

    // La primera creación falla (503) y se reintenta a los 10 s: se adelanta.
    let mut done = false;
    for i in 0..300 {
        if i == 10 {
            sqlx::query("UPDATE actions SET next_at = now() WHERE status = 'pending'")
                .execute(&ticket_pool)
                .await
                .unwrap();
        }
        if jira.calls.lock().unwrap().len() >= 6 {
            done = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let calls = jira.calls.lock().unwrap().clone();
    assert!(done, "{calls:#?}");
    let labels = vec!["myfactory".to_owned(), "web".to_owned()];
    assert_eq!(
        calls[..2],
        [
            Call::Create("[web] Corregir suma".into(), labels.clone()),
            Call::Create("[web] Añadir resta".into(), labels),
        ],
        "la omitida no tiene ticket"
    );
    // Nada se movió antes de crearse, y en el orden de los pasos.
    assert_eq!(
        calls[2],
        Call::Move("TIENDA-1".into(), "indeterminate".into())
    );
    assert!(
        matches!(&calls[3], Call::Comment(k, t) if k == "TIENDA-1" && t.contains("commit 01234567"))
    );
    assert_eq!(calls[4], Call::Move("TIENDA-1".into(), "done".into()));
    assert_eq!(
        calls[5],
        Call::Move("TIENDA-2".into(), "indeterminate".into())
    );
    for _ in 0..100 {
        if jira.calls.lock().unwrap().len() >= 7 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let calls = jira.calls.lock().unwrap().clone();
    assert!(
        matches!(&calls[6], Call::Comment(k, t) if k == "TIENDA-2" && t.contains("agotó los ciclos"))
    );
    assert_eq!(
        calls.len(),
        7,
        "el paso de otro servicio no cuenta: {calls:#?}"
    );

    // Tickets por la API.
    let list = tickets
        .list_tickets(ListTicketsRequest {
            project_id: p.id.clone(),
            plan_id: plan.id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(list.configured);
    assert_eq!(list.pending_actions, 0);
    let keys: Vec<(&str, &str)> = list
        .tickets
        .iter()
        .map(|t| (t.issue_key.as_str(), t.url.as_str()))
        .collect();
    assert_eq!(
        keys,
        [
            ("TIENDA-1", "https://empresa.atlassian.net/browse/TIENDA-1"),
            ("TIENDA-2", "https://empresa.atlassian.net/browse/TIENDA-2"),
        ]
    );
    assert_eq!(list.tickets[0].module_id, module_id);

    // Pasos propios en Tracking, con el módulo.
    let steps = tracking
        .list_steps(ListStepsRequest {
            project_id: p.id.clone(),
            service: "myfactory-ticket".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner()
        .steps;
    assert_eq!(
        steps
            .iter()
            .filter(|s| s.action == "ticket.created")
            .count(),
        2
    );
    assert!(steps.iter().all(|s| s.module_id == module_id));

    let check = tickets
        .check_jira(CheckJiraRequest {
            project_id: p.id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(check.ok, "{}", check.message);

    // Un proyecto sin Jira: sus acciones se descartan sin llamar a Jira.
    let other = ProjectServiceClient::new(mem_channel)
        .create_project(CreateProjectRequest {
            name: "Sin Jira".into(),
        })
        .await
        .unwrap()
        .into_inner();
    tracking
        .record_step(RecordStepRequest {
            project_id: other.id.clone(),
            ..step("task.start", &Uuid::new_v4().to_string(), "", "")
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(jira.calls.lock().unwrap().len(), 7);
    let none = tickets
        .list_tickets(ListTicketsRequest {
            project_id: other.id,
            plan_id: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(!none.configured);
    assert_eq!(none.pending_actions, 0);
}
