//! Pruebas de ValueService.

mod common;

use std::sync::atomic::Ordering;

use myfactory_proto::memory::v1::{
    CreateProjectRequest, DeleteValueRequest, GetSecretRequest, ListValuesRequest, SetValueRequest,
    project_service_client::ProjectServiceClient, value_service_client::ValueServiceClient,
};
use myfactory_rpc::json::struct_to_json;
use tonic::Code;

const CIPHERTEXT: &[u8] = b"age-encryption.org/v1\n-> X25519 abc\nxyz\n--- def\n\x01\x02\x03";

fn set(project: &str, name: &str, secret: bool, value: &[u8]) -> SetValueRequest {
    SetValueRequest {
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
            project_id: project.clone(),
            name: "DB_PASSWORD".into(),
            requested_by: "myfactory-api".into(),
        })
        .await;
    assert_eq!(blocked.unwrap_err().code(), Code::Unavailable);
    h.tracker.fail.store(false, Ordering::SeqCst);
    let list = c
        .list_values(ListValuesRequest {
            project_id: project.clone(),
        })
        .await
        .unwrap()
        .into_inner()
        .values;
    assert_eq!(list.len(), 2, "no se guardó OTRO ni se borró DB_PASSWORD");

    // Borrar.
    c.delete_value(DeleteValueRequest {
        project_id: project.clone(),
        name: "DB_PASSWORD".into(),
        requested_by: "myfactory-api".into(),
    })
    .await
    .unwrap();
    let missing = c
        .delete_value(DeleteValueRequest {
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
