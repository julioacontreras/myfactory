//! Pruebas de ValueService.

mod common;

use std::sync::atomic::Ordering;

use myfactory_proto::memory::v1::{
    CreateModulesRequest, CreateProjectRequest, DeleteValueRequest, GetSecretRequest,
    ListValuesRequest, ModuleKind, NewModule, SetValueRequest,
    module_service_client::ModuleServiceClient, project_service_client::ProjectServiceClient,
    value_service_client::ValueServiceClient,
};
use myfactory_rpc::json::struct_to_json;
use tonic::Code;

const CIPHERTEXT: &[u8] = b"age-encryption.org/v1\n-> X25519 abc\nxyz\n--- def\n\x01\x02\x03";

fn set(project: &str, name: &str, secret: bool, value: &[u8]) -> SetValueRequest {
    SetValueRequest {
        module_id: String::new(),
        project_id: project.into(),
        name: name.into(),
        is_secret: secret,
        value: value.to_vec(),
        destination: "github".into(),
        environment: "production".into(),
        requested_by: "myfactory-api".into(),
    }
}

#[tokio::test]
async fn values_and_secrets() {
    let Some(h) = common::start().await else {
        return;
    };
    let project = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Valores".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .id;
    let mut c = ValueServiceClient::new(h.channel.clone());

    // Valor normal y secreto cifrado.
    let v = c
        .set_value(set(&project, "API_URL", false, b"https://api"))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(v.plain_value.as_deref(), Some("https://api"));
    let s = c
        .set_value(set(&project, "DB_PASSWORD", true, CIPHERTEXT))
        .await
        .unwrap()
        .into_inner();
    assert!(s.is_secret);
    assert!(s.plain_value.is_none(), "el secreto no sale en la metadata");

    // Un secreto en claro se rechaza; también nombres no válidos.
    let plain = c.set_value(set(&project, "TOKEN", true, b"hunter2")).await;
    assert_eq!(plain.unwrap_err().code(), Code::InvalidArgument);
    let bad_name = c.set_value(set(&project, "1-malo", false, b"x")).await;
    assert_eq!(bad_name.unwrap_err().code(), Code::InvalidArgument);
    let no_project = c
        .set_value(set(&uuid::Uuid::new_v4().to_string(), "A", false, b"x"))
        .await;
    assert_eq!(no_project.unwrap_err().code(), Code::NotFound);

    // ListValues: el valor normal completo; el secreto, solo metadatos.
    let list = c
        .list_values(ListValuesRequest {
            module_id: String::new(),
            project_id: project.clone(),
        })
        .await
        .unwrap()
        .into_inner()
        .values;
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].name, "API_URL");
    assert_eq!(list[0].plain_value.as_deref(), Some("https://api"));
    assert_eq!(list[1].name, "DB_PASSWORD");
    assert!(list[1].plain_value.is_none());

    // GetSecret devuelve el texto cifrado tal cual y registra la lectura.
    let got = c
        .get_secret(GetSecretRequest {
            module_id: String::new(),
            project_id: project.clone(),
            name: "DB_PASSWORD".into(),
            requested_by: "myfactory-ship".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(got.ciphertext, CIPHERTEXT);
    let read = h
        .tracker
        .steps
        .lock()
        .unwrap()
        .iter()
        .find(|s| s.action == "secret.read")
        .cloned()
        .expect("lectura registrada");
    let details = struct_to_json(read.details.as_ref().unwrap());
    assert_eq!(details["requested_by"], "myfactory-ship");
    assert!(
        !format!("{read:?}").contains("X25519"),
        "el registro no lleva el valor"
    );

    // GetSecret de un valor normal no tiene sentido.
    let not_secret = c
        .get_secret(GetSecretRequest {
            module_id: String::new(),
            project_id: project.clone(),
            name: "API_URL".into(),
            requested_by: "myfactory-ship".into(),
        })
        .await;
    assert_eq!(not_secret.unwrap_err().code(), Code::FailedPrecondition);

    // Sin tracking no se entrega el secreto ni se cambia nada.
    h.tracker.fail.store(true, Ordering::SeqCst);
    let blocked = c
        .get_secret(GetSecretRequest {
            module_id: String::new(),
            project_id: project.clone(),
            name: "DB_PASSWORD".into(),
            requested_by: "myfactory-ship".into(),
        })
        .await;
    assert_eq!(blocked.unwrap_err().code(), Code::Unavailable);
    let blocked = c.set_value(set(&project, "OTRO", true, CIPHERTEXT)).await;
    assert_eq!(blocked.unwrap_err().code(), Code::Unavailable);
    let blocked = c
        .delete_value(DeleteValueRequest {
            module_id: String::new(),
            project_id: project.clone(),
            name: "DB_PASSWORD".into(),
            requested_by: "myfactory-api".into(),
        })
        .await;
    assert_eq!(blocked.unwrap_err().code(), Code::Unavailable);
    h.tracker.fail.store(false, Ordering::SeqCst);
    let list = c
        .list_values(ListValuesRequest {
            module_id: String::new(),
            project_id: project.clone(),
        })
        .await
        .unwrap()
        .into_inner()
        .values;
    assert_eq!(list.len(), 2, "no se guardó OTRO ni se borró DB_PASSWORD");

    // Borrar.
    c.delete_value(DeleteValueRequest {
        module_id: String::new(),
        project_id: project.clone(),
        name: "DB_PASSWORD".into(),
        requested_by: "myfactory-api".into(),
    })
    .await
    .unwrap();
    let missing = c
        .delete_value(DeleteValueRequest {
            module_id: String::new(),
            project_id: project.clone(),
            name: "DB_PASSWORD".into(),
            requested_by: "myfactory-api".into(),
        })
        .await;
    assert_eq!(missing.unwrap_err().code(), Code::NotFound);

    let actions = h.actions();
    for a in ["value.set", "secret.set", "secret.read", "secret.delete"] {
        assert!(actions.iter().any(|x| x == a), "falta {a} en {actions:?}");
    }
    h.stop().await;
}

/// Cada valor es del proyecto o de un módulo: el mismo nombre puede estar en
/// los dos ámbitos, y cada lista ve solo el suyo.
#[tokio::test]
async fn module_scoped_values() {
    let Some(h) = common::start().await else {
        return;
    };
    let project = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Ambitos".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .id;
    let module = ModuleServiceClient::new(h.channel.clone())
        .create_modules(CreateModulesRequest {
            project_id: project.clone(),
            modules: vec![NewModule {
                name: "api".into(),
                kind: ModuleKind::Api as i32,
                plan_markdown: "# Plan".into(),
                ..Default::default()
            }],
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .modules
        .remove(0)
        .id;
    let mut c = ValueServiceClient::new(h.channel.clone());
    let scoped = |name: &str, value: &[u8], secret: bool, m: &str| SetValueRequest {
        module_id: m.into(),
        ..set(&project, name, secret, value)
    };
    c.set_value(scoped("LOG_LEVEL", b"info", false, ""))
        .await
        .unwrap();
    let own = c
        .set_value(scoped("LOG_LEVEL", b"debug", false, &module))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(own.module_id, module);
    c.set_value(scoped("JWT_SECRET", CIPHERTEXT, true, &module))
        .await
        .unwrap();

    let list = |m: &str| ListValuesRequest {
        project_id: project.clone(),
        module_id: m.into(),
    };
    let shared = c.list_values(list("")).await.unwrap().into_inner().values;
    assert_eq!(shared.len(), 1);
    assert_eq!(shared[0].plain_value.as_deref(), Some("info"));
    let mine = c
        .list_values(list(&module))
        .await
        .unwrap()
        .into_inner()
        .values;
    let names: Vec<_> = mine.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["JWT_SECRET", "LOG_LEVEL"]);
    assert_eq!(mine[1].plain_value.as_deref(), Some("debug"));

    // El secreto está en el módulo, no en el proyecto.
    let secret = |m: &str| GetSecretRequest {
        project_id: project.clone(),
        name: "JWT_SECRET".into(),
        requested_by: "myfactory-ship".into(),
        module_id: m.into(),
    };
    assert_eq!(
        c.get_secret(secret("")).await.unwrap_err().code(),
        Code::NotFound
    );
    assert_eq!(
        c.get_secret(secret(&module))
            .await
            .unwrap()
            .into_inner()
            .ciphertext,
        CIPHERTEXT
    );

    // Un módulo de otro proyecto (o que no existe) no vale.
    let other = uuid::Uuid::new_v4().to_string();
    assert_eq!(
        c.list_values(list(&other)).await.unwrap_err().code(),
        Code::NotFound
    );

    // Borrar en un ámbito no toca el otro.
    c.delete_value(DeleteValueRequest {
        project_id: project.clone(),
        name: "LOG_LEVEL".into(),
        requested_by: "myfactory-api".into(),
        module_id: module.clone(),
    })
    .await
    .unwrap();
    assert_eq!(
        c.list_values(list(""))
            .await
            .unwrap()
            .into_inner()
            .values
            .len(),
        1
    );
    h.stop().await;
}
