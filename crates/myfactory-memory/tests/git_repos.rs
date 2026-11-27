//! Pruebas de los repositorios git de un proyecto: guardar con el token
//! cifrado, probar y traer a legacy/<nombre>/. El remoto es un repositorio
//! local (`file://`), que solo se admite con `git_allow_file_urls`.

mod common;

use std::path::Path;
use std::process::Command;

use myfactory_proto::memory::v1::{
    CreateProjectRequest, GitRepoRequest, ListFilesRequest, ListGitReposRequest,
    SaveGitRepoRequest, project_service_client::ProjectServiceClient,
    workspace_service_client::WorkspaceServiceClient,
};
use tonic::{Code, transport::Channel};

type Ws = WorkspaceServiceClient<Channel>;

const TOKEN: &str = "ghp_supersecret_token_1234";

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Remoto con un fichero, node_modules/ (se descarta) y la rama `dev`.
fn remote(dir: &Path) -> String {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("node_modules/x")).unwrap();
    std::fs::write(dir.join("src/app.js"), "console.log(1)").unwrap();
    std::fs::write(dir.join("package.json"), "{}").unwrap();
    std::fs::write(dir.join("node_modules/x/i.js"), "x").unwrap();
    git(dir, &["init", "--quiet", "--initial-branch", "main"]);
    git(dir, &["add", "-A", "-f"]);
    git(dir, &["commit", "--quiet", "-m", "uno"]);
    git(dir, &["checkout", "--quiet", "-b", "dev"]);
    std::fs::write(dir.join("src/dev.js"), "dev").unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "--quiet", "-m", "dev"]);
    git(dir, &["checkout", "--quiet", "main"]);
    format!("file://{}", dir.display())
}

async fn files(ws: &mut Ws, project: &str, prefix: &str) -> Vec<String> {
    ws.list_files(ListFilesRequest {
        project_id: project.into(),
        commit: String::new(),
        prefix: prefix.into(),
        recursive: true,
    })
    .await
    .unwrap()
    .into_inner()
    .entries
    .into_iter()
    .filter(|e| !e.is_dir)
    .map(|e| e.path)
    .collect()
}

#[tokio::test]
async fn save_test_and_sync() {
    let key_dir = tempfile::tempdir().unwrap();
    let key = key_dir.path().join("connectors.key");
    {
        use age::secrecy::ExposeSecret;
        let id = age::x25519::Identity::generate();
        std::fs::write(&key, format!("{}\n", id.to_string().expose_secret())).unwrap();
    }
    let Some(h) = common::start_with(move |c| {
        c.connectors_key_file = Some(key);
        c.git_allow_file_urls = true;
    })
    .await
    else {
        return;
    };
    let remote_dir = tempfile::tempdir().unwrap();
    let url = remote(remote_dir.path());
    let project = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest { name: "Web".into() })
        .await
        .unwrap()
        .into_inner()
        .id;
    let mut ws = WorkspaceServiceClient::new(h.channel.clone());

    // Guardar: el token no vuelve, solo su pista.
    let saved = ws
        .save_git_repo(SaveGitRepoRequest {
            project_id: project.clone(),
            name: "web".into(),
            url: url.clone(),
            token: TOKEN.into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert!(saved.has_token);
    assert_eq!(saved.token_hint, "ghp_…1234");
    assert!(!format!("{saved:?}").contains(TOKEN));
    let stored: Vec<u8> = sqlx::query_scalar("SELECT token_enc FROM git_repos WHERE name = 'web'")
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&stored).contains(TOKEN));

    // Una URL con credenciales o que no es https no se guarda.
    let err = ws
        .save_git_repo(SaveGitRepoRequest {
            project_id: project.clone(),
            name: "otro".into(),
            url: "https://u:p@github.com/o/r".into(),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);

    // Probar.
    let tested = ws
        .test_git_repo(GitRepoRequest {
            project_id: project.clone(),
            name: "web".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(tested.last_error, "");
    assert!(tested.last_ok_at.is_some());

    // Traer: legacy/web/ sin node_modules ni .git.
    let done = ws
        .sync_git_repo(GitRepoRequest {
            project_id: project.clone(),
            name: "web".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(done.path, "legacy/web");
    assert_eq!(done.file_count, 2);
    assert_eq!(
        files(&mut ws, &project, "legacy/web").await,
        ["legacy/web/package.json", "legacy/web/src/app.js"]
    );
    assert!(h.actions().contains(&"workspace.import".to_owned()));

    // Cambiar la rama sin token conserva el token; traer otra vez sustituye la carpeta.
    let changed = ws
        .save_git_repo(SaveGitRepoRequest {
            project_id: project.clone(),
            name: "web".into(),
            url: url.clone(),
            branch: "dev".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert!(changed.has_token);
    let again = ws
        .sync_git_repo(GitRepoRequest {
            project_id: project.clone(),
            name: "web".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert_ne!(again.commit, done.commit);
    assert!(
        files(&mut ws, &project, "legacy/web")
            .await
            .contains(&"legacy/web/src/dev.js".to_owned())
    );
    let listed = ws
        .list_git_repos(ListGitReposRequest {
            project_id: project.clone(),
        })
        .await
        .unwrap()
        .into_inner()
        .repos;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].import_commit, again.commit);
    assert_eq!(listed[0].last_commit.len(), 40);

    // Una rama que no existe: error guardado, sin el token.
    ws.save_git_repo(SaveGitRepoRequest {
        project_id: project.clone(),
        name: "web".into(),
        url,
        branch: "no-existe".into(),
        ..Default::default()
    })
    .await
    .unwrap();
    let err = ws
        .sync_git_repo(GitRepoRequest {
            project_id: project.clone(),
            name: "web".into(),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::FailedPrecondition);
    assert!(!err.message().contains(TOKEN));
    let tested = ws
        .test_git_repo(GitRepoRequest {
            project_id: project.clone(),
            name: "web".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert!(
        tested.last_error.contains("no-existe"),
        "{}",
        tested.last_error
    );

    // Borrar.
    ws.delete_git_repo(GitRepoRequest {
        project_id: project.clone(),
        name: "web".into(),
        ..Default::default()
    })
    .await
    .unwrap();
    h.stop().await;
}
