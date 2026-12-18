//! De punta a punta: myfactory-tracking y myfactory-memory reales, un
//! myfactory-code falso que solo sirve el plan y un Jira falso. Los pasos se
//! registran en Tracking como los registra myfactory-code. Necesita
//! `TEST_DATABASE_URL`; sin ella, se salta.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use myfactory_proto::code::v1::{
    ApprovePlanRequest, BackfillExamplesRequest, BackfillExamplesResponse, CancelTaskRequest,
    CreatePlanRequest, FreeMemoryRequest, FreeMemoryResponse, GetHealthRequest, GetPlanRequest,
    Health, ListPlansRequest, ListPlansResponse, Plan, PlanStatus, RetryTaskRequest,
    SetTaskCyclesRequest, SetTaskProfileRequest, Task, TaskStatus,
    code_service_server::{CodeService, CodeServiceServer},
};
use myfactory_proto::memory::v1::{
    CreateModulesRequest, CreateProjectRequest, ModuleKind, NewModule, SetValueRequest,
    module_service_client::ModuleServiceClient, project_service_client::ProjectServiceClient,
    value_service_client::ValueServiceClient,
};
use myfactory_proto::ticket::v1::{
    AppendBoardTaskLogRequest, BoardSettings, BoardTaskRequest, CheckJiraRequest,
    ClaimExternalTaskRequest, DeleteRepoInstructionRequest, FinishBoardTaskRequest, GetBoardRequest, ListBoardTaskLogRequest,
    ListRepoInstructionsRequest, ListTicketsRequest, RepoInstruction, SetBoardSettingsRequest,
    SetRepoInstructionRequest, SyncBoardNowRequest, TestTelegramRequest,
    ticket_service_client::TicketServiceClient,
};
use myfactory_proto::tracking::v1::{
    ListStepsRequest, RecordStepRequest, StepStatus, tracking_service_client::TrackingServiceClient,
};
use myfactory_ticket::jira::{Config, FoundIssue, Jira, JiraError, NewIssue};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tonic::{Request, Response, Status};
use uuid::Uuid;

/// Llamada recibida por el Jira falso.
#[derive(Clone, Debug, PartialEq)]
enum Call {
    Create(String, Vec<String>),
    Move(String, String),
    Comment(String, String),
    RemoveLabel(String, String),
}

/// Telegram falso: guarda los mensajes enviados.
#[derive(Default)]
struct FakeTelegram {
    sent: Mutex<Vec<String>>,
}

#[tonic::async_trait]
impl myfactory_ticket::telegram::Telegram for FakeTelegram {
    async fn send(
        &self,
        cfg: &myfactory_ticket::telegram::Config,
        text: &str,
    ) -> Result<(), String> {
        assert_eq!(cfg.chat_id, "-1001234567890");
        self.sent.lock().unwrap().push(text.to_owned());
        Ok(())
    }
}

#[derive(Default)]
struct FakeJira {
    calls: Mutex<Vec<Call>>,
    /// Las primeras N creaciones fallan como si Jira estuviera caído.
    fail_creates: Mutex<u32>,
    next: Mutex<u32>,
    /// Tickets que existen y su categoría de estado.
    issues: Mutex<BTreeMap<String, String>>,
    /// Issues con la etiqueta «to-do» (se quitan al quitarles la etiqueta).
    labeled: Mutex<Vec<FoundIssue>>,
    /// Las primeras N veces que se quita una etiqueta falla.
    fail_removes: Mutex<u32>,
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
        self.issues
            .lock()
            .unwrap()
            .insert(key.clone(), "new".into());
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
        self.issues
            .lock()
            .unwrap()
            .insert(key.into(), category.into());
        Ok(true)
    }
    async fn comment(&self, _cfg: &Config, key: &str, text: &str) -> Result<(), JiraError> {
        self.calls
            .lock()
            .unwrap()
            .push(Call::Comment(key.into(), text.into()));
        Ok(())
    }
    async fn statuses(
        &self,
        _cfg: &Config,
        keys: &[String],
    ) -> Result<BTreeMap<String, String>, JiraError> {
        let issues = self.issues.lock().unwrap();
        Ok(keys
            .iter()
            .filter_map(|k| issues.get(k).map(|c| (k.clone(), c.clone())))
            .collect())
    }
    async fn exists(&self, _cfg: &Config, key: &str) -> Result<bool, JiraError> {
        Ok(self.issues.lock().unwrap().contains_key(key))
    }
    async fn check(&self, cfg: &Config) -> Result<(String, String), JiraError> {
        Ok(("Dev".into(), cfg.project_key.clone()))
    }
    async fn search_labeled(
        &self,
        _cfg: &Config,
        label: &str,
    ) -> Result<Vec<FoundIssue>, JiraError> {
        Ok(self
            .labeled
            .lock()
            .unwrap()
            .iter()
            .filter(|i| i.labels.iter().any(|l| l == label))
            .cloned()
            .collect())
    }
    async fn remove_label(&self, _cfg: &Config, key: &str, label: &str) -> Result<(), JiraError> {
        {
            let mut f = self.fail_removes.lock().unwrap();
            if *f > 0 {
                *f -= 1;
                return Err(JiraError::Retry("Jira respondió 503".into()));
            }
        }
        for i in self.labeled.lock().unwrap().iter_mut() {
            if i.key == key {
                i.labels.retain(|l| l != label);
            }
        }
        self.calls
            .lock()
            .unwrap()
            .push(Call::RemoveLabel(key.into(), label.into()));
        Ok(())
    }
}

/// myfactory-code falso: GetPlan y apunta los reintentos y cancelaciones.
struct FakeCode {
    plan: Plan,
    /// Plan creado con CreatePlan (el del tablero): propuesto con una tarea;
    /// al aprobarlo, termina.
    created: Mutex<Vec<Plan>>,
    /// (retry o cancel, tarea, quién)
    calls: Mutex<Vec<(String, String, String)>>,
}

impl FakeCode {
    fn record(&self, what: &str, task_id: &str, by: &str) -> Result<Response<Task>, Status> {
        self.calls
            .lock()
            .unwrap()
            .push((what.into(), task_id.into(), by.into()));
        Ok(Response::new(Task::default()))
    }
}

#[tonic::async_trait]
impl CodeService for FakeCode {
    async fn get_health(&self, _: Request<GetHealthRequest>) -> Result<Response<Health>, Status> {
        Err(Status::unimplemented(""))
    }
    async fn free_memory(
        &self,
        _: Request<FreeMemoryRequest>,
    ) -> Result<Response<FreeMemoryResponse>, Status> {
        Err(Status::unimplemented(""))
    }
    async fn set_task_cycles(
        &self,
        _: Request<SetTaskCyclesRequest>,
    ) -> Result<Response<Task>, Status> {
        Err(Status::unimplemented(""))
    }
    async fn backfill_examples(
        &self,
        _: Request<BackfillExamplesRequest>,
    ) -> Result<Response<BackfillExamplesResponse>, Status> {
        Err(Status::unimplemented(""))
    }
    async fn set_task_profile(
        &self,
        _: Request<SetTaskProfileRequest>,
    ) -> Result<Response<Task>, Status> {
        Err(Status::unimplemented(""))
    }
    async fn create_plan(&self, r: Request<CreatePlanRequest>) -> Result<Response<Plan>, Status> {
        let r = r.into_inner();
        let plan = Plan {
            id: Uuid::new_v4().to_string(),
            project_id: r.project_id,
            module_id: r.module_id,
            module_name: "web".into(),
            request: r.request,
            requested_by: r.requested_by,
            status: PlanStatus::Proposed as i32,
            tasks: vec![task(1, "Hacerlo", TaskStatus::Proposed)],
            ..Default::default()
        };
        self.created.lock().unwrap().push(plan.clone());
        Ok(Response::new(plan))
    }
    async fn review_student_task(
        &self,
        _: Request<myfactory_proto::code::v1::ReviewStudentTaskRequest>,
    ) -> Result<Response<Task>, Status> {
        Err(Status::unimplemented("review_student_task"))
    }
    async fn get_plan(&self, r: Request<GetPlanRequest>) -> Result<Response<Plan>, Status> {
        if let Some(p) = self
            .created
            .lock()
            .unwrap()
            .iter()
            .find(|p| p.id == r.get_ref().plan_id)
        {
            return Ok(Response::new(p.clone()));
        }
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
    async fn approve_plan(&self, r: Request<ApprovePlanRequest>) -> Result<Response<Plan>, Status> {
        let mut created = self.created.lock().unwrap();
        let p = created
            .iter_mut()
            .find(|p| p.id == r.get_ref().plan_id)
            .ok_or_else(|| Status::not_found("el plan no existe"))?;
        p.status = PlanStatus::Done as i32;
        for t in &mut p.tasks {
            t.status = TaskStatus::Integrated as i32;
        }
        Ok(Response::new(p.clone()))
    }
    async fn retry_task(&self, r: Request<RetryTaskRequest>) -> Result<Response<Task>, Status> {
        let r = r.into_inner();
        self.record("retry", &r.task_id, &r.requested_by)
    }
    async fn cancel_task(&self, r: Request<CancelTaskRequest>) -> Result<Response<Task>, Status> {
        let r = r.into_inner();
        self.record("cancel", &r.task_id, &r.requested_by)
    }
    async fn split_task(
        &self,
        _: Request<myfactory_proto::code::v1::SplitTaskRequest>,
    ) -> Result<Response<Task>, Status> {
        Err(Status::unimplemented("split_task"))
    }
    async fn start_task(
        &self,
        _: Request<myfactory_proto::code::v1::StartTaskRequest>,
    ) -> Result<Response<Task>, Status> {
        Err(Status::unimplemented("start_task"))
    }
    async fn stop_plan(
        &self,
        _: Request<myfactory_proto::code::v1::StopPlanRequest>,
    ) -> Result<Response<Plan>, Status> {
        Err(Status::unimplemented("stop_plan"))
    }
    async fn pause_plan(
        &self,
        _: Request<myfactory_proto::code::v1::PausePlanRequest>,
    ) -> Result<Response<Plan>, Status> {
        Err(Status::unimplemented("pause_plan"))
    }
    async fn resume_plan(
        &self,
        _: Request<myfactory_proto::code::v1::ResumePlanRequest>,
    ) -> Result<Response<Plan>, Status> {
        Err(Status::unimplemented("resume_plan"))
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

/// Servicios en marcha para una prueba.
struct Env {
    _dir: tempfile::TempDir,
    project_id: String,
    mem_channel: tonic::transport::Channel,
    tracking: TrackingServiceClient<tonic::transport::Channel>,
    tickets: TicketServiceClient<tonic::transport::Channel>,
    ticket_pool: sqlx::PgPool,
    mem_pool: sqlx::PgPool,
    jira: Arc<FakeJira>,
    telegram: Arc<FakeTelegram>,
    code: Arc<FakeCode>,
}

impl Env {
    /// Paso de myfactory-code.
    fn step(&self, action: &str, job: &str, commit: &str, message: &str) -> RecordStepRequest {
        RecordStepRequest {
            project_id: self.project_id.clone(),
            service: "myfactory-code".into(),
            job_id: job.into(),
            action: action.into(),
            status: StepStatus::Progress as i32,
            commit: commit.into(),
            message: message.into(),
            ..Default::default()
        }
    }
}

/// myfactory-tracking y myfactory-memory reales, un proyecto con Jira, el
/// myfactory-code falso con el plan que devuelve `plan` y myfactory-ticket.
async fn setup(url: &str, jira: FakeJira, plan: impl FnOnce(&str) -> Plan) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let never = std::future::pending::<()>;

    // myfactory-tracking.
    let trk_pool = pool(url, "tracking_test").await;
    myfactory_tracking::MIGRATOR.run(&trk_pool).await.unwrap();
    let trk_socket = dir.path().join("myfactory-tracking.sock");
    let s = trk_socket.clone();
    tokio::spawn(async move { myfactory_tracking::serve(trk_pool, &s, never()).await });
    wait_for(&trk_socket).await;
    let trk_channel = myfactory_rpc::uds::channel(&trk_socket).unwrap();
    let tracking = TrackingServiceClient::new(trk_channel.clone());

    // myfactory-memory.
    let mem_pool = pool(url, "memory_test").await;
    myfactory_memory::MIGRATOR.run(&mem_pool).await.unwrap();
    let mem_ctx = Arc::new(myfactory_memory::Ctx {
        pool: mem_pool.clone(),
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
        ("TELEGRAM_BOT_TOKEN", "123456:token", true),
        ("TELEGRAM_CHAT_ID", "-1001234567890", false),
    ] {
        values
            .set_value(SetValueRequest {
                module_id: String::new(),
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

    let code_socket = dir.path().join("myfactory-code.sock");
    let incoming = myfactory_rpc::uds::bind(&code_socket).unwrap();
    let code = Arc::new(FakeCode {
        plan: plan(&p.id),
        created: Mutex::new(Vec::new()),
        calls: Mutex::new(Vec::new()),
    });
    let server = CodeServiceServer::from_arc(code.clone());
    tokio::spawn(async move {
        tonic::transport::Server::builder()
            .add_service(server)
            .serve_with_incoming(incoming)
            .await
    });
    wait_for(&code_socket).await;

    let jira = Arc::new(jira);
    let telegram = Arc::new(FakeTelegram::default());
    let ticket_pool = pool(url, "ticket_test").await;
    myfactory_ticket::MIGRATOR.run(&ticket_pool).await.unwrap();
    let ctx = Arc::new(myfactory_ticket::Ctx {
        pool: ticket_pool.clone(),
        config: myfactory_ticket::Config {
            poll_interval: Duration::from_millis(100),
            reconnect_delay: Duration::from_millis(100),
            sync_interval: Duration::from_millis(200),
            board_interval: Duration::from_millis(300),
            board_tick: Duration::from_millis(100),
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
        telegram: telegram.clone(),
        identity: Some(identity),
        wake: tokio::sync::Notify::new(),
        board_wake: tokio::sync::Notify::new(),
    });
    let socket = dir.path().join("myfactory-ticket.sock");
    let s = socket.clone();
    tokio::spawn(async move { myfactory_ticket::serve(ctx, &s, never()).await });
    wait_for(&socket).await;
    let tickets = TicketServiceClient::new(myfactory_rpc::uds::channel(&socket).unwrap());
    // Que la suscripción esté abierta antes de registrar pasos.
    tokio::time::sleep(Duration::from_millis(300)).await;
    Env {
        _dir: dir,
        project_id: p.id,
        mem_channel,
        tracking,
        tickets,
        ticket_pool,
        mem_pool,
        jira,
        telegram,
        code,
    }
}

/// Espera hasta que `done` se cumpla (unos 10 s como mucho).
async fn until(mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..200 {
        if done() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test]
async fn tickets_follow_the_tasks() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL not set: test skipped");
        return;
    };
    // Plan con tres tareas: dos aprobadas y una omitida.
    let t1 = task(1, "Corregir suma", TaskStatus::Queued);
    let t2 = task(2, "Añadir resta", TaskStatus::Queued);
    let t3 = task(3, "Omitida", TaskStatus::Skipped);
    let module_id = Uuid::new_v4().to_string();
    let plan_id = Uuid::new_v4().to_string();
    let (m, pid, tasks) = (
        module_id.clone(),
        plan_id.clone(),
        vec![t1.clone(), t2.clone(), t3],
    );
    // La primera creación falla.
    let env = setup(
        &url,
        FakeJira {
            fail_creates: Mutex::new(1),
            ..Default::default()
        },
        move |project_id| Plan {
            id: pid,
            project_id: project_id.into(),
            module_id: m,
            module_name: "web".into(),
            tasks,
            ..Default::default()
        },
    )
    .await;
    let plan = env.code.plan.clone();
    let p_id = env.project_id.clone();
    let mut tracking = env.tracking.clone();
    let mut tickets = env.tickets.clone();
    let ticket_pool = env.ticket_pool.clone();
    let jira = env.jira.clone();
    let mem_channel = env.mem_channel.clone();

    let step = |action: &str, job: &str, commit: &str, message: &str| {
        env.step(action, job, commit, message)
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
            project_id: p_id.clone(),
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
            project_id: p_id.clone(),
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
            project_id: p_id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(check.ok, "{}", check.message);

    let tg = tickets
        .test_telegram(TestTelegramRequest {
            project_id: p_id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(tg.ok, "{}", tg.message);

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

#[tokio::test]
async fn jira_changes_reach_the_tasks() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL not set: test skipped");
        return;
    };
    // Estado de cada tarea cuando una persona toca su tarjeta en Jira.
    let blocked = task(1, "Bloqueada", TaskStatus::Blocked);
    let running = task(2, "En marcha", TaskStatus::Running);
    let queued = task(3, "En cola", TaskStatus::Queued);
    let failed = task(4, "Fallida", TaskStatus::Failed);
    let tasks = vec![
        blocked.clone(),
        running.clone(),
        queued.clone(),
        failed.clone(),
    ];
    let env = setup(&url, FakeJira::default(), move |project_id| Plan {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.into(),
        module_id: Uuid::new_v4().to_string(),
        module_name: "web".into(),
        tasks,
        ..Default::default()
    })
    .await;
    let plan = env.code.plan.clone();
    let mut tracking = env.tracking.clone();

    // Tickets TIENDA-1..4; MyFactory pone en curso los dos primeros.
    for s in [
        env.step("plan.approved", &plan.id, "", ""),
        env.step("task.start", &blocked.id, "", ""),
        env.step("task.start", &running.id, "", ""),
    ] {
        tracking.record_step(s).await.unwrap();
    }
    assert!(until(|| env.jira.calls.lock().unwrap().len() >= 6).await);
    // Pasan varias vueltas sin cambios en Jira: nada que hacer.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(env.code.calls.lock().unwrap().is_empty());

    // Una persona cambia las tarjetas en Jira.
    {
        let mut issues = env.jira.issues.lock().unwrap();
        issues.insert("TIENDA-1".into(), "new".into()); // bloqueada → reintentar
        issues.insert("TIENDA-2".into(), "done".into()); // en marcha → cancelar
        issues.remove("TIENDA-3"); // borrada → cancelar
        issues.insert("TIENDA-4".into(), "indeterminate".into()); // fallida → nada
    }
    assert!(until(|| env.code.calls.lock().unwrap().len() >= 3).await);
    // Y no se repite en las vueltas siguientes.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let mut calls = env.code.calls.lock().unwrap().clone();
    calls.sort();
    assert_eq!(calls, {
        let mut want = vec![
            (
                "cancel".to_owned(),
                queued.id.clone(),
                "Jira (TIENDA-3)".to_owned(),
            ),
            (
                "cancel".to_owned(),
                running.id.clone(),
                "Jira (TIENDA-2)".to_owned(),
            ),
            (
                "retry".to_owned(),
                blocked.id.clone(),
                "Jira (TIENDA-1)".to_owned(),
            ),
        ];
        want.sort();
        want
    });

    // El ticket borrado lo dice y ya no se sigue; los demás tienen la
    // categoría de Jira.
    let rows: Vec<(String, String, String, bool)> =
        sqlx::query_as("SELECT issue_key, state, category, watch FROM tickets ORDER BY issue_key")
            .fetch_all(&env.ticket_pool)
            .await
            .unwrap();
    assert_eq!(
        rows,
        [
            ("TIENDA-1".into(), "created".into(), "new".into(), true),
            ("TIENDA-2".into(), "created".into(), "done".into(), true),
            ("TIENDA-3".into(), "deleted".into(), "new".into(), false),
            (
                "TIENDA-4".into(),
                "created".into(),
                "indeterminate".into(),
                true
            ),
        ]
    );

    // Un paso por cambio en Tracking.
    let steps = tracking
        .list_steps(ListStepsRequest {
            project_id: env.project_id.clone(),
            service: "myfactory-ticket".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner()
        .steps;
    let changed: Vec<&str> = steps
        .iter()
        .filter(|s| s.action == "jira.changed")
        .map(|s| s.message.as_str())
        .collect();
    assert_eq!(changed.len(), 4, "{changed:#?}");
    assert!(
        changed
            .iter()
            .any(|m| m.contains("TIENDA-1 moved to “to do” in Jira: task 1 is retried"))
    );
    assert!(
        changed
            .iter()
            .any(|m| m.contains("TIENDA-3 was deleted in Jira: task 3 is cancelled"))
    );
    assert!(
        changed
            .iter()
            .any(|m| m.contains("TIENDA-4 moved to “in progress” in Jira: task 4 stays as it is"))
    );

    // Si Jira deja de devolver los tickets (sin acceso), no se cancela nada.
    env.jira.issues.lock().unwrap().clear();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(env.code.calls.lock().unwrap().len(), 3);
}

fn issue(key: &str, summary: &str, labels: &[&str]) -> FoundIssue {
    FoundIssue {
        key: key.into(),
        summary: summary.into(),
        description: format!("Detalle de {summary}"),
        labels: labels.iter().map(|l| l.to_string()).collect(),
    }
}

impl Env {
    async fn board(&self) -> myfactory_proto::ticket::v1::Board {
        self.tickets
            .clone()
            .get_board(GetBoardRequest {
                project_id: self.project_id.clone(),
            })
            .await
            .unwrap()
            .into_inner()
    }

    /// Columna de cada issue del tablero.
    async fn columns(&self) -> BTreeMap<String, String> {
        self.board()
            .await
            .tasks
            .into_iter()
            .map(|t| (t.issue_key, t.column))
            .collect()
    }

    /// Espera hasta que el tablero cumpla `done` (unos 10 s como mucho).
    async fn board_until(&self, done: impl Fn(&BTreeMap<String, String>) -> bool) -> bool {
        for _ in 0..200 {
            if done(&self.columns().await) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    async fn settings(&self, resolve_in: &str, path: &str) -> Result<(), Status> {
        self.tickets
            .clone()
            .set_board_settings(SetBoardSettingsRequest {
                project_id: self.project_id.clone(),
                settings: Some(BoardSettings {
                    resolve_in: resolve_in.into(),
                    external_path: path.into(),
                    enabled: true,
                }),
            })
            .await
            .map(|_| ())
    }
}

#[tokio::test]
async fn board_takes_jira_tasks_one_at_a_time() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL not set: test skipped");
        return;
    };
    let env = setup(
        &url,
        FakeJira {
            labeled: Mutex::new(vec![
                issue("TIENDA-50", "Arreglar suma", &["to-do", "web"]),
                issue("TIENDA-51", "Añadir resta", &["to-do"]),
                issue("TIENDA-60", "No es para MyFactory", &["otra"]),
            ]),
            // Quitar la primera etiqueta falla: se reintenta en la siguiente vuelta.
            fail_removes: Mutex::new(1),
            ..Default::default()
        },
        |project| Plan {
            id: Uuid::new_v4().to_string(),
            project_id: project.into(),
            ..Default::default()
        },
    )
    .await;

    // Internal sin módulos: se bloquean.
    env.settings("internal", "").await.unwrap();
    assert!(
        env.board_until(
            |c| c.get("TIENDA-50").map(String::as_str) == Some("blocked")
                && c.get("TIENDA-51").map(String::as_str) == Some("blocked")
        )
        .await,
        "sin módulo, bloqueadas: {:?}",
        env.columns().await
    );
    let board = env.board().await;
    assert!(
        !board.columns_contains("TIENDA-60"),
        "solo las de la etiqueta"
    );
    let t50 = board
        .tasks
        .iter()
        .find(|t| t.issue_key == "TIENDA-50")
        .unwrap()
        .clone();
    assert!(t50.error.contains("module"), "{}", t50.error);
    assert_eq!(t50.labels, ["web"], "sin la etiqueta to-do");
    // Las etiquetas se quitaron (la primera, al segundo intento) y no hay duplicados.
    assert!(
        until(|| {
            let calls = env.jira.calls.lock().unwrap();
            ["TIENDA-50", "TIENDA-51"].iter().all(|k| {
                calls
                    .iter()
                    .filter(|c| **c == Call::RemoveLabel((*k).into(), "to-do".into()))
                    .count()
                    == 1
            })
        })
        .await,
        "{:?}",
        env.jira.calls.lock().unwrap()
    );
    assert_eq!(env.board().await.tasks.len(), 2);

    // Con un módulo «web» con las reglas aprobadas, al volver a To do se
    // resuelven con un plan que se aprueba solo.
    let module = ModuleServiceClient::new(env.mem_channel.clone())
        .create_modules(CreateModulesRequest {
            project_id: env.project_id.clone(),
            modules: vec![NewModule {
                name: "web".into(),
                kind: ModuleKind::Frontend as i32,
                ..Default::default()
            }],
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .modules
        .remove(0);
    sqlx::query("UPDATE modules SET rules_commit = 'abc' WHERE id = $1::uuid")
        .bind(&module.id)
        .execute(&env.mem_pool)
        .await
        .unwrap();
    for t in env.board().await.tasks {
        env.tickets
            .clone()
            .requeue_board_task(BoardTaskRequest { task_id: t.id })
            .await
            .unwrap();
    }
    assert!(
        env.board_until(|c| c.values().all(|v| v == "done")).await,
        "{:?}",
        env.columns().await
    );
    // Cada task resuelta se avisa en el grupo de Telegram.
    let sent = env.telegram.sent.lock().unwrap().clone();
    assert!(
        sent.iter().any(|m| m.starts_with("🚧 TIENDA-50 started")),
        "al pasar a Doing también se avisa: {sent:?}"
    );
    assert!(
        sent.iter().any(|m| m.starts_with("✅ TIENDA-50 resolved")),
        "{sent:?}"
    );
    let created = env.code.created.lock().unwrap().clone();
    assert_eq!(created.len(), 2, "un plan por task");
    assert!(created[0].request.starts_with("TIENDA-50: Arreglar suma"));
    assert_eq!(created[0].module_id, module.id);

    // El plan.approved de un plan del tablero no crea tickets nuevos.
    env.tracking
        .clone()
        .record_step(env.step("plan.approved", &created[0].id, "", ""))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(
        !env.jira
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| matches!(c, Call::Create(..))),
        "sin tickets duplicados"
    );

    // External: una ruta relativa no vale.
    assert_eq!(
        env.settings("external", "repo").await.unwrap_err().code(),
        tonic::Code::InvalidArgument
    );
    env.settings("external", "/Users/dev/repo").await.unwrap();
    env.jira.labeled.lock().unwrap().extend([
        issue("TIENDA-52", "Tercera", &["to-do"]),
        issue("TIENDA-53", "Cuarta", &["to-do"]),
    ]);
    env.tickets
        .clone()
        .sync_board_now(SyncBoardNowRequest {
            project_id: env.project_id.clone(),
        })
        .await
        .unwrap();
    let claim = || async {
        env.tickets
            .clone()
            .claim_external_task(ClaimExternalTaskRequest {
                runner: "test".into(),
            })
            .await
            .unwrap()
            .into_inner()
    };
    let first = claim().await;
    assert!(first.found);
    let first = first.task.unwrap();
    assert_eq!(first.issue_key, "TIENDA-52");
    assert_eq!(first.external_path, "/Users/dev/repo");
    assert!(!claim().await.found, "una en curso por proyecto");
    env.tickets
        .clone()
        .heartbeat_board_task(BoardTaskRequest {
            task_id: first.id.clone(),
        })
        .await
        .unwrap();
    // El runner apunta lo que va haciendo; el log se lee entero o por tramos.
    let log = |after: i64| {
        let (tickets, task_id) = (env.tickets.clone(), first.id.clone());
        async move {
            tickets
                .clone()
                .list_board_task_log(ListBoardTaskLogRequest { task_id, after })
                .await
                .unwrap()
                .into_inner()
        }
    };
    env.tickets
        .clone()
        .append_board_task_log(AppendBoardTaskLogRequest {
            task_id: first.id.clone(),
            lines: vec!["$ cargo test".into(), "  ".into(), "Todo en verde".into()],
        })
        .await
        .unwrap();
    let all = log(0).await;
    assert_eq!(all.column, "doing");
    let texts: Vec<&str> = all.lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(texts[0].contains("TIENDA-52 in progress"), "{texts:?}");
    assert_eq!(&texts[1..], ["$ cargo test", "Todo en verde"]);
    let rest = log(all.lines[1].seq).await;
    assert_eq!(rest.lines.len(), 1);
    assert_eq!(rest.lines[0].text, "Todo en verde");

    let done = env
        .tickets
        .clone()
        .finish_board_task(FinishBoardTaskRequest {
            task_id: first.id.clone(),
            status: "done".into(),
            result: "Hecho".into(),
            branch: "jira/TIENDA-52".into(),
            commit: "0123456789abcdef".into(),
            ship_pending: false,
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(done.column, "done");
    let end = log(all.lines[2].seq).await;
    assert_eq!(end.column, "done");
    assert_eq!(end.lines.len(), 1);
    assert!(end.lines[0].text.contains("TIENDA-52 resolved"));

    // La siguiente; el runner deja de dar señales y se bloquea.
    let second = claim().await.task.unwrap();
    assert_eq!(second.issue_key, "TIENDA-53");
    sqlx::query(
        "UPDATE board_tasks SET heartbeat_at = now() - interval '1 hour' WHERE id = $1::uuid",
    )
    .bind(&second.id)
    .execute(&env.ticket_pool)
    .await
    .unwrap();
    assert!(
        env.board_until(|c| c.get("TIENDA-53").map(String::as_str) == Some("blocked"))
            .await
    );
    assert!(
        env.telegram
            .sent
            .lock()
            .unwrap()
            .iter()
            .any(|m| m.starts_with("⛔ TIENDA-53 blocked")),
        "las bloqueadas también se avisan"
    );
    // Reintentar: empieza de cero, sin rama.
    let requeue = || {
        let (tickets, task_id) = (env.tickets.clone(), second.id.clone());
        async move {
            tickets
                .clone()
                .requeue_board_task(BoardTaskRequest { task_id })
                .await
                .unwrap();
        }
    };
    requeue().await;
    let again = claim().await.task.unwrap();
    assert_eq!(again.issue_key, "TIENDA-53");
    assert!(again.branch.is_empty() && !again.ship_pending);
    // El runner la termina, pero no puede subirla: al reintentar conserva la
    // rama, para que solo se repita la subida.
    let finish = |status: &str, ship_pending: bool| {
        let (tickets, task_id, status) =
            (env.tickets.clone(), second.id.clone(), status.to_owned());
        async move {
            tickets
                .clone()
                .finish_board_task(FinishBoardTaskRequest {
                    task_id,
                    status,
                    result: "Hecho; el push falló".into(),
                    branch: "jira/TIENDA-53".into(),
                    commit: "abc".into(),
                    ship_pending,
                })
                .await
                .unwrap()
                .into_inner()
        }
    };
    assert!(finish("blocked", true).await.ship_pending);
    requeue().await;
    let resumed = claim().await.task.unwrap();
    assert_eq!(resumed.branch, "jira/TIENDA-53");
    assert!(resumed.ship_pending);
    // Esta vez sube: ya no queda nada pendiente.
    let shipped = finish("done", true).await;
    assert_eq!(shipped.column, "done");
    assert!(!shipped.ship_pending);
    env.tickets
        .clone()
        .discard_board_task(BoardTaskRequest {
            task_id: second.id.clone(),
        })
        .await
        .unwrap();
    assert!(!env.columns().await.contains_key("TIENDA-53"));

    // En Jira solo se quitaron etiquetas: ni comentarios ni cambios de estado.
    let calls = env.jira.calls.lock().unwrap();
    assert!(
        calls.iter().all(|c| matches!(c, Call::RemoveLabel(..))),
        "{calls:?}"
    );
    assert_eq!(calls.len(), 4, "una etiqueta por issue: {calls:?}");
}

trait BoardExt {
    fn columns_contains(&self, key: &str) -> bool;
}

impl BoardExt for myfactory_proto::ticket::v1::Board {
    fn columns_contains(&self, key: &str) -> bool {
        self.tasks.iter().any(|t| t.issue_key == key)
    }
}

#[tokio::test]
async fn repo_instructions_travel_with_the_claim() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL not set: test skipped");
        return;
    };
    let env = setup(
        &url,
        FakeJira {
            labeled: Mutex::new(vec![issue("TIENDA-70", "Una", &["to-do"])]),
            ..Default::default()
        },
        |project| Plan {
            id: Uuid::new_v4().to_string(),
            project_id: project.into(),
            ..Default::default()
        },
    )
    .await;
    let mut t = env.tickets.clone();
    let set = |repo: &str, instructions: &str| SetRepoInstructionRequest {
        project_id: env.project_id.clone(),
        repo: Some(RepoInstruction {
            repo: repo.into(),
            instructions: instructions.into(),
        }),
    };
    // Names and instructions are validated.
    for (repo, text) in [("", "x"), ("a/b", "x"), ("..", "x"), ("app", "  ")] {
        assert_eq!(
            t.set_repo_instruction(set(repo, text)).await.unwrap_err().code(),
            tonic::Code::InvalidArgument,
            "{repo:?} {text:?}"
        );
    }
    t.set_repo_instruction(set("app", " Open a PR ")).await.unwrap();
    t.set_repo_instruction(set("api", "Run make test")).await.unwrap();
    t.set_repo_instruction(set("api", "Run make check")).await.unwrap();
    let list = |t: &mut TicketServiceClient<tonic::transport::Channel>| {
        let mut t = t.clone();
        let project_id = env.project_id.clone();
        async move {
            t.list_repo_instructions(ListRepoInstructionsRequest { project_id })
                .await
                .unwrap()
                .into_inner()
                .repos
                .into_iter()
                .map(|r| (r.repo, r.instructions))
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(
        list(&mut t).await,
        [
            ("api".to_owned(), "Run make check".to_owned()),
            ("app".to_owned(), "Open a PR".to_owned())
        ]
    );

    env.settings("external", "/Users/dev/repo").await.unwrap();
    let claim = t
        .claim_external_task(ClaimExternalTaskRequest {
            runner: "test".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(claim.found);
    assert_eq!(claim.repo_instructions.len(), 2);
    assert_eq!(claim.repo_instructions[1].repo, "app");

    t.delete_repo_instruction(DeleteRepoInstructionRequest {
        project_id: env.project_id.clone(),
        repo: "app".into(),
    })
    .await
    .unwrap();
    assert_eq!(list(&mut t).await.len(), 1);
}
