//! El cliente HTTP contra un Jira falso (axum) que comprueba cada petición
//! de la API REST v3.

use std::sync::{Arc, Mutex};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use myfactory_ticket::jira::{self, HttpJira, Jira, JiraError, NewIssue};
use serde_json::{Value, json};

#[derive(Default)]
struct Fake {
    /// (método y ruta, cuerpo)
    calls: Mutex<Vec<(String, Value)>>,
    /// Estado actual de cada ticket: categoría.
    status: Mutex<String>,
    /// Responde 401 a todo.
    deny: bool,
    /// Responde 503 al crear.
    down: bool,
}

type S = Arc<Fake>;

fn authorized(h: &HeaderMap, f: &Fake) -> Result<(), (StatusCode, Json<Value>)> {
    // dev@empresa.com:token-secreto en base64.
    let ok = h.get("authorization").and_then(|v| v.to_str().ok())
        == Some("Basic ZGV2QGVtcHJlc2EuY29tOnRva2VuLXNlY3JldG8=");
    if f.deny || !ok {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({"errorMessages": ["Unauthorized"]})),
        ));
    }
    Ok(())
}

async fn create(
    State(f): State<S>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    authorized(&h, &f)?;
    if f.down {
        return Err((StatusCode::SERVICE_UNAVAILABLE, Json(json!({}))));
    }
    if body["fields"]["issuetype"]["name"] == "NoExiste" {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"errors": {"issuetype": "Specify a valid issue type"}})),
        ));
    }
    f.calls.lock().unwrap().push(("POST issue".into(), body));
    Ok((
        StatusCode::CREATED,
        Json(json!({"id": "10001", "key": "TIENDA-7"})),
    ))
}

async fn issue(
    State(f): State<S>,
    h: HeaderMap,
    Path(key): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    authorized(&h, &f)?;
    f.calls
        .lock()
        .unwrap()
        .push((format!("GET issue {key}"), Value::Null));
    if key == "TIENDA-404" {
        return Err((
            StatusCode::NOT_FOUND,
            Json(
                json!({"errorMessages": ["Issue does not exist or you do not have permission to see it."]}),
            ),
        ));
    }
    let cat = f.status.lock().unwrap().clone();
    Ok(Json(
        json!({"key": key, "fields": {"status": {"name": "x", "statusCategory": {"key": cat}}}}),
    ))
}

async fn transitions(
    State(f): State<S>,
    h: HeaderMap,
    Path(key): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    authorized(&h, &f)?;
    f.calls
        .lock()
        .unwrap()
        .push((format!("GET transitions {key}"), Value::Null));
    // Nombres en otro idioma: se elige por la categoría, no por el nombre.
    Ok(Json(json!({"transitions": [
        {"id": "11", "name": "Pendiente", "to": {"statusCategory": {"key": "new"}}},
        {"id": "21", "name": "En marcha", "to": {"statusCategory": {"key": "indeterminate"}}},
        {"id": "31", "name": "Terminado", "to": {"statusCategory": {"key": "done"}}}
    ]})))
}

async fn do_transition(
    State(f): State<S>,
    h: HeaderMap,
    Path(key): Path<String>,
    Json(body): Json<Value>,
) -> Result<StatusCode, (StatusCode, Json<Value>)> {
    authorized(&h, &f)?;
    f.calls
        .lock()
        .unwrap()
        .push((format!("POST transitions {key}"), body));
    Ok(StatusCode::NO_CONTENT)
}

async fn comment(
    State(f): State<S>,
    h: HeaderMap,
    Path(key): Path<String>,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    authorized(&h, &f)?;
    f.calls
        .lock()
        .unwrap()
        .push((format!("POST comment {key}"), body));
    Ok((StatusCode::CREATED, Json(json!({"id": "1"}))))
}

/// Devuelve los que existen; los demás van en `issueErrors`.
async fn bulkfetch(
    State(f): State<S>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    authorized(&h, &f)?;
    f.calls
        .lock()
        .unwrap()
        .push(("POST bulkfetch".into(), body.clone()));
    let cat = f.status.lock().unwrap().clone();
    let keys: Vec<&str> = body["issueIdsOrKeys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k.as_str().unwrap())
        .collect();
    let issues: Vec<Value> = keys
        .iter()
        .filter(|k| **k != "TIENDA-404")
        .map(|k| json!({"key": k, "fields": {"status": {"name": "x", "statusCategory": {"key": cat}}}}))
        .collect();
    Ok(Json(json!({
        "issues": issues,
        "issueErrors": [{"issueIdsOrKeys": ["TIENDA-404"], "status": 404}]
    })))
}

async fn myself(
    State(f): State<S>,
    h: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    authorized(&h, &f)?;
    Ok(Json(json!({"displayName": "Dev Empresa"})))
}

async fn project(
    State(f): State<S>,
    h: HeaderMap,
    Path(key): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    authorized(&h, &f)?;
    if key != "TIENDA" {
        return Err((
            StatusCode::NOT_FOUND,
            Json(
                json!({"errorMessages": [format!("No project could be found with key '{key}'.")]}),
            ),
        ));
    }
    Ok(Json(json!({"key": key, "name": "Tienda online"})))
}

async fn start(fake: Fake) -> (S, jira::Config) {
    let f = Arc::new(fake);
    let app = axum::Router::new()
        .route("/rest/api/3/issue", post(create))
        .route("/rest/api/3/issue/{key}", get(issue))
        .route(
            "/rest/api/3/issue/{key}/transitions",
            get(transitions).post(do_transition),
        )
        .route("/rest/api/3/issue/{key}/comment", post(comment))
        .route("/rest/api/3/issue/bulkfetch", post(bulkfetch))
        .route("/rest/api/3/myself", get(myself))
        .route("/rest/api/3/project/{key}", get(project))
        .with_state(f.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let values = [
        (jira::URL, url.as_str()),
        (jira::EMAIL, "dev@empresa.com"),
        (jira::TOKEN, "token-secreto"),
        (jira::PROJECT, "TIENDA"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    (f, jira::config(&values).unwrap().unwrap())
}

#[tokio::test]
async fn creates_moves_and_comments() {
    let (f, cfg) = start(Fake {
        status: Mutex::new("new".into()),
        ..Default::default()
    })
    .await;
    let client = HttpJira::new().unwrap();

    let key = client
        .create_issue(
            &cfg,
            &NewIssue {
                summary: "[web] Corregir suma".into(),
                description: "La suma resta.".into(),
                acceptance: vec!["suma(1,2) == 3".into()],
                labels: vec!["myfactory".into(), "web".into()],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(key, "TIENDA-7");
    assert_eq!(
        jira::issue_url(&cfg, &key),
        format!("{}/browse/TIENDA-7", cfg.base_url)
    );

    // A «en curso»: elige la transición por la categoría.
    assert!(client.move_to(&cfg, &key, "indeterminate").await.unwrap());
    // Si ya está en esa categoría, no hace nada.
    *f.status.lock().unwrap() = "indeterminate".into();
    assert!(!client.move_to(&cfg, &key, "indeterminate").await.unwrap());

    client
        .comment(&cfg, &key, "Integrada (commit 01234567).\n\nDetalle.")
        .await
        .unwrap();

    let calls = f.calls.lock().unwrap().clone();
    let names: Vec<&str> = calls.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "POST issue",
            "GET issue TIENDA-7",
            "GET transitions TIENDA-7",
            "POST transitions TIENDA-7",
            "GET issue TIENDA-7",
            "POST comment TIENDA-7"
        ]
    );
    let issue = &calls[0].1;
    assert_eq!(issue["fields"]["project"]["key"], "TIENDA");
    assert_eq!(issue["fields"]["summary"], "[web] Corregir suma");
    assert_eq!(issue["fields"]["labels"], json!(["myfactory", "web"]));
    assert_eq!(issue["fields"]["description"]["type"], "doc");
    assert_eq!(calls[3].1, json!({"transition": {"id": "21"}}));
    let body = &calls[5].1["body"];
    assert_eq!(body["content"].as_array().unwrap().len(), 2, "dos párrafos");

    let (user, project) = client.check(&cfg).await.unwrap();
    assert_eq!(
        (user.as_str(), project.as_str()),
        ("Dev Empresa", "Tienda online")
    );
}

#[tokio::test]
async fn reads_statuses_and_missing_issues() {
    let (f, cfg) = start(Fake {
        status: Mutex::new("done".into()),
        ..Default::default()
    })
    .await;
    let client = HttpJira::new().unwrap();
    let keys = vec![
        "TIENDA-1".to_owned(),
        "TIENDA-404".to_owned(),
        "mal/../x".to_owned(),
    ];
    let found = client.statuses(&cfg, &keys).await.unwrap();
    assert_eq!(
        found.into_iter().collect::<Vec<_>>(),
        [("TIENDA-1".to_owned(), "done".to_owned())]
    );
    // Solo las claves válidas llegan a Jira, y solo pide el estado.
    let calls = f.calls.lock().unwrap().clone();
    assert_eq!(
        calls[0].1,
        json!({"issueIdsOrKeys": ["TIENDA-1", "TIENDA-404"], "fields": ["status"]})
    );

    assert!(client.exists(&cfg, "TIENDA-1").await.unwrap());
    assert!(!client.exists(&cfg, "TIENDA-404").await.unwrap());
    assert!(client.statuses(&cfg, &[]).await.unwrap().is_empty());

    // Sin acceso no es «no existe».
    let (_f, cfg) = start(Fake {
        deny: true,
        ..Default::default()
    })
    .await;
    assert!(matches!(
        client.exists(&cfg, "TIENDA-1").await,
        Err(JiraError::Permanent(_))
    ));
}

#[tokio::test]
async fn errors_say_what_to_fix_and_whether_to_retry() {
    let (_f, cfg) = start(Fake {
        deny: true,
        ..Default::default()
    })
    .await;
    let client = HttpJira::new().unwrap();
    match client.check(&cfg).await {
        Err(JiraError::Permanent(e)) => assert!(e.contains("credenciales"), "{e}"),
        other => panic!("{other:?}"),
    }

    let (_f, cfg) = start(Fake {
        down: true,
        ..Default::default()
    })
    .await;
    assert!(matches!(
        client.create_issue(&cfg, &NewIssue::default()).await,
        Err(JiraError::Retry(_))
    ));

    let (_f, mut cfg) = start(Fake::default()).await;
    cfg.issue_type = "NoExiste".into();
    match client.create_issue(&cfg, &NewIssue::default()).await {
        Err(JiraError::Permanent(e)) => {
            assert!(e.contains("issuetype: Specify a valid issue type"), "{e}")
        }
        other => panic!("{other:?}"),
    }

    let (_f, mut cfg) = start(Fake::default()).await;
    cfg.project_key = "OTRO".into();
    match client.check(&cfg).await {
        Err(JiraError::Permanent(e)) => assert!(e.contains("No project could be found"), "{e}"),
        other => panic!("{other:?}"),
    }

    // Nada de red si la clave del ticket no es válida.
    assert!(matches!(
        client.comment(&cfg, "TIENDA-1/../../x", "x").await,
        Err(JiraError::Permanent(_))
    ));
}
