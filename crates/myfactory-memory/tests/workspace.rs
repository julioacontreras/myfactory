//! Pruebas de WorkspaceService con git real.

mod common;

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use myfactory_proto::memory::v1::{
    AcquireWorktreeRequest, CreateProjectRequest, ImportZipChunk, ImportZipMetadata,
    IntegrateRequest, ListFilesRequest, ReadFilesRequest, ReleaseWorktreeRequest,
    RenewWorktreeRequest, RollbackRequest, Worktree, WorktreeMode, import_zip_chunk::Payload,
    integrate_response::Result as IntegrateResult, project_service_client::ProjectServiceClient,
    workspace_service_client::WorkspaceServiceClient,
};
use tonic::{Code, transport::Channel};

type Ws = WorkspaceServiceClient<Channel>;

fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut buf);
        for (name, data) in entries {
            w.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
    }
    buf.into_inner()
}

/// Envía el zip en trozos pequeños, como lo haría myfactory-api.
async fn import(ws: &mut Ws, project: &str, zip: Vec<u8>) -> Result<(String, i32), tonic::Status> {
    let mut msgs = vec![ImportZipChunk {
        payload: Some(Payload::Metadata(ImportZipMetadata {
            project_id: project.into(),
            file_name: "codigo.zip".into(),
            size_bytes: zip.len() as i64,
            import_name: String::new(),
            ..Default::default()
        })),
    }];
    for chunk in zip.chunks(100) {
        msgs.push(ImportZipChunk {
            payload: Some(Payload::Data(chunk.to_vec())),
        });
    }
    let r = ws.import_zip(tokio_stream::iter(msgs)).await?.into_inner();
    Ok((r.commit, r.file_count))
}

async fn acquire(ws: &mut Ws, project: &str, mode: WorktreeMode, ttl: i32) -> Worktree {
    ws.acquire_worktree(AcquireWorktreeRequest {
        project_id: project.into(),
        mode: mode as i32,
        base_commit: String::new(),
        holder: "myfactory-code".into(),
        job_id: "job-1".into(),
        ttl_seconds: ttl,
    })
    .await
    .unwrap()
    .into_inner()
}

async fn read(ws: &mut Ws, project: &str, path: &str) -> String {
    let r = ws
        .read_files(ReadFilesRequest {
            project_id: project.into(),
            commit: String::new(),
            paths: vec![path.into()],
        })
        .await
        .unwrap()
        .into_inner();
    String::from_utf8(r.files[0].content.clone()).unwrap()
}

fn parents(repo: &str, commit: &str) -> usize {
    let out = std::process::Command::new("git")
        .args(["-C", repo, "rev-list", "--parents", "-n", "1", commit])
        .output()
        .unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .split_whitespace()
        .count()
        - 1
}

async fn setup(h: &common::Harness) -> (String, String, Ws) {
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest { name: "Web".into() })
        .await
        .unwrap()
        .into_inner();
    (
        p.id,
        p.workspace_path,
        WorkspaceServiceClient::new(h.channel.clone()),
    )
}

#[tokio::test]
async fn import_list_and_read() {
    let Some(h) = common::start_with(|c| c.read_max_bytes = 8).await else {
        return;
    };
    let (project, _repo, mut ws) = setup(&h).await;

    let zip = zip_bytes(&[
        ("web-main/README.md", b"# Web"),
        ("web-main/src/app.js", b"console.log(1)"),
        ("web-main/src/util/x.js", b"export {}"),
    ]);
    let (first, count) = import(&mut ws, &project, zip).await.unwrap();
    assert_eq!(count, 3);

    // El zip va entero a legacy/<importación>/; el nombre sale del fichero.
    let root = ws
        .list_files(ListFilesRequest {
            project_id: project.clone(),
            commit: String::new(),
            prefix: String::new(),
            recursive: false,
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(root.commit, first);
    let names: Vec<_> = root
        .entries
        .iter()
        .map(|e| (e.path.as_str(), e.is_dir))
        .collect();
    assert_eq!(names, [("legacy", true)]);
    let legacy = ws
        .list_files(ListFilesRequest {
            project_id: project.clone(),
            commit: String::new(),
            prefix: "legacy/codigo".into(),
            recursive: false,
        })
        .await
        .unwrap()
        .into_inner();
    let names: Vec<_> = legacy
        .entries
        .iter()
        .map(|e| (e.path.as_str(), e.is_dir))
        .collect();
    assert_eq!(
        names,
        [
            ("legacy/codigo/README.md", false),
            ("legacy/codigo/src", true)
        ]
    );

    let deep = ws
        .list_files(ListFilesRequest {
            project_id: project.clone(),
            commit: String::new(),
            prefix: "legacy/codigo/src".into(),
            recursive: true,
        })
        .await
        .unwrap()
        .into_inner();
    let names: Vec<_> = deep.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(
        names,
        ["legacy/codigo/src/app.js", "legacy/codigo/src/util/x.js"]
    );

    // Lectura directa: README cabe en 8 bytes; app.js se corta.
    let r = ws
        .read_files(ReadFilesRequest {
            project_id: project.clone(),
            commit: String::new(),
            paths: vec![
                "legacy/codigo/README.md".into(),
                "legacy/codigo/src/app.js".into(),
            ],
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(r.files[0].content, b"# Web");
    assert!(!r.files[0].truncated);
    assert_eq!(r.files[1].content, b"console.");
    assert!(r.files[1].truncated);

    // Errores de ruta.
    for (prefix, code) in [
        ("../etc", Code::InvalidArgument),
        ("no-existe", Code::NotFound),
        ("legacy/codigo/README.md", Code::NotFound),
    ] {
        let e = ws
            .list_files(ListFilesRequest {
                project_id: project.clone(),
                commit: String::new(),
                prefix: prefix.into(),
                recursive: false,
            })
            .await
            .unwrap_err();
        assert_eq!(e.code(), code, "{prefix}");
    }
    let e = ws
        .read_files(ReadFilesRequest {
            project_id: project.clone(),
            commit: String::new(),
            paths: vec!["legacy/codigo/src".into()],
        })
        .await
        .unwrap_err();
    assert_eq!(e.code(), Code::NotFound);

    // Lo que está fuera de legacy/codigo/ no se toca al volver a importar.
    let w = acquire(&mut ws, &project, WorktreeMode::Write, 0).await;
    std::fs::write(Path::new(&w.path).join("fuera.txt"), "n").unwrap();
    ws.integrate(IntegrateRequest {
        worktree_id: w.id.clone(),
        commit_message: "Fuera de legacy".into(),
        job_id: String::new(),
    })
    .await
    .unwrap();

    // Una segunda importación sustituye legacy/codigo/: lo que no viene se borra.
    let (second, _) = import(&mut ws, &project, zip_bytes(&[("index.html", b"<h1>")]))
        .await
        .unwrap();
    let root = ws
        .list_files(ListFilesRequest {
            project_id: project.clone(),
            commit: String::new(),
            prefix: String::new(),
            recursive: true,
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(root.commit, second);
    let names: Vec<_> = root
        .entries
        .iter()
        .filter(|e| !e.is_dir)
        .map(|e| e.path.as_str())
        .collect();
    assert_eq!(names, ["fuera.txt", "legacy/codigo/index.html"]);
    // El commit anterior sigue legible.
    let old = ws
        .list_files(ListFilesRequest {
            project_id: project.clone(),
            commit: first.clone(),
            prefix: String::new(),
            recursive: true,
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(old.entries.len(), 3);

    // Un zip malicioso no cambia nada.
    let evil = import(&mut ws, &project, zip_bytes(&[("../../fuera.txt", b"x")])).await;
    assert_eq!(evil.unwrap_err().code(), Code::InvalidArgument);
    assert!(
        h.actions()
            .iter()
            .filter(|a| *a == "workspace.import")
            .count()
            == 2
    );
    h.stop().await;
}

#[tokio::test]
async fn write_worktrees_integrate_merge_and_conflict() {
    let Some(h) = common::start().await else {
        return;
    };
    let (project, repo, mut ws) = setup(&h).await;
    import(
        &mut ws,
        &project,
        zip_bytes(&[("a.txt", b"a\n"), ("b.txt", b"b\n"), ("c.txt", b"c\n")]),
    )
    .await
    .unwrap();

    // Dos servicios trabajan a la vez sobre ficheros distintos.
    let w1 = acquire(&mut ws, &project, WorktreeMode::Write, 0).await;
    let w2 = acquire(&mut ws, &project, WorktreeMode::Write, 0).await;
    assert!(w1.branch.starts_with("wt/myfactory-code/"));
    std::fs::write(Path::new(&w1.path).join("legacy/codigo/a.txt"), "a1\n").unwrap();
    std::fs::write(Path::new(&w1.path).join("legacy/codigo/nuevo.txt"), "n\n").unwrap();
    std::fs::write(Path::new(&w2.path).join("legacy/codigo/b.txt"), "b2\n").unwrap();
    std::fs::remove_file(Path::new(&w2.path).join("legacy/codigo/c.txt")).unwrap();

    // El primero avanza main directamente.
    let r1 = ws
        .integrate(IntegrateRequest {
            worktree_id: w1.id.clone(),
            commit_message: "Cambia a".into(),
            job_id: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    let Some(IntegrateResult::Success(s1)) = r1.result else {
        panic!("debía integrarse")
    };
    assert_eq!(
        s1.changed_paths,
        ["legacy/codigo/a.txt", "legacy/codigo/nuevo.txt"]
    );
    assert_eq!(parents(&repo, &s1.commit), 1);
    assert!(
        !Path::new(&w1.path).exists(),
        "el worktree se borra al integrar"
    );

    // El segundo necesita un commit de mezcla.
    let r2 = ws
        .integrate(IntegrateRequest {
            worktree_id: w2.id.clone(),
            commit_message: "Cambia b y borra c".into(),
            job_id: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    let Some(IntegrateResult::Success(s2)) = r2.result else {
        panic!("debía integrarse")
    };
    assert_eq!(
        s2.changed_paths,
        ["legacy/codigo/b.txt", "legacy/codigo/c.txt"]
    );
    assert_eq!(parents(&repo, &s2.commit), 2);
    assert_eq!(read(&mut ws, &project, "legacy/codigo/a.txt").await, "a1\n");
    // `<commit>^` es main justo antes de la integración (el primer padre).
    let before = ws
        .read_files(ReadFilesRequest {
            project_id: project.clone(),
            commit: format!("{}^", s2.commit),
            paths: vec!["legacy/codigo/a.txt".into()],
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(before.commit, s1.commit);
    assert_eq!(read(&mut ws, &project, "legacy/codigo/b.txt").await, "b2\n");

    // Integrar otra vez un worktree ya devuelto no se puede.
    let again = ws
        .integrate(IntegrateRequest {
            worktree_id: w1.id.clone(),
            commit_message: "x".into(),
            job_id: String::new(),
        })
        .await;
    assert_eq!(again.unwrap_err().code(), Code::FailedPrecondition);

    // Conflicto: dos cambios distintos sobre la misma línea.
    let w3 = acquire(&mut ws, &project, WorktreeMode::Write, 0).await;
    let w4 = acquire(&mut ws, &project, WorktreeMode::Write, 0).await;
    std::fs::write(Path::new(&w3.path).join("legacy/codigo/a.txt"), "tres\n").unwrap();
    std::fs::write(Path::new(&w4.path).join("legacy/codigo/a.txt"), "cuatro\n").unwrap();
    ws.integrate(IntegrateRequest {
        worktree_id: w3.id.clone(),
        commit_message: "Tres".into(),
        job_id: String::new(),
    })
    .await
    .unwrap();
    let r4 = ws
        .integrate(IntegrateRequest {
            worktree_id: w4.id.clone(),
            commit_message: "Cuatro".into(),
            job_id: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    let Some(IntegrateResult::Conflict(conflict)) = r4.result else {
        panic!("debía haber conflicto")
    };
    assert_eq!(conflict.conflicting_paths, ["legacy/codigo/a.txt"]);
    assert_eq!(
        read(&mut ws, &project, "legacy/codigo/a.txt").await,
        "tres\n",
        "main no cambia"
    );
    assert!(
        Path::new(&w4.path).exists(),
        "el worktree sigue para rehacer los cambios"
    );

    // Se devuelve; devolverlo dos veces no es un error.
    ws.release_worktree(ReleaseWorktreeRequest {
        worktree_id: w4.id.clone(),
    })
    .await
    .unwrap();
    ws.release_worktree(ReleaseWorktreeRequest {
        worktree_id: w4.id.clone(),
    })
    .await
    .unwrap();
    assert!(!Path::new(&w4.path).exists());
    let branches = std::process::Command::new("git")
        .args(["-C", &repo, "branch", "--list", "wt/*"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8(branches.stdout)
            .unwrap()
            .trim()
            .is_empty(),
        "no quedan ramas de worktrees"
    );

    let actions = h.actions();
    assert!(
        actions
            .iter()
            .filter(|a| *a == "workspace.integrate")
            .count()
            == 4
    );
    h.stop().await;
}

#[tokio::test]
async fn read_worktrees_rollback_and_expiry() {
    let Some(h) = common::start_with(|c| c.sweep_interval = Duration::from_millis(200)).await
    else {
        return;
    };
    let (project, _repo, mut ws) = setup(&h).await;
    let (v1, _) = import(&mut ws, &project, zip_bytes(&[("v.txt", b"1")]))
        .await
        .unwrap();

    // Un worktree de lectura no se integra.
    let r = acquire(&mut ws, &project, WorktreeMode::Read, 0).await;
    assert!(r.branch.is_empty());
    assert_eq!(
        std::fs::read_to_string(Path::new(&r.path).join("legacy/codigo/v.txt")).unwrap(),
        "1"
    );
    let e = ws
        .integrate(IntegrateRequest {
            worktree_id: r.id.clone(),
            commit_message: "x".into(),
            job_id: String::new(),
        })
        .await
        .unwrap_err();
    assert_eq!(e.code(), Code::FailedPrecondition);

    // v2 y un worktree de escritura que parte de v2.
    let w = acquire(&mut ws, &project, WorktreeMode::Write, 0).await;
    std::fs::write(Path::new(&w.path).join("legacy/codigo/v.txt"), "2").unwrap();
    ws.integrate(IntegrateRequest {
        worktree_id: w.id.clone(),
        commit_message: "v2".into(),
        job_id: String::new(),
    })
    .await
    .unwrap();
    let stale = acquire(&mut ws, &project, WorktreeMode::Write, 0).await;

    // Rollback a v1: main vuelve y el worktree basado en v2 se cancela.
    let rb = ws
        .rollback(RollbackRequest {
            project_id: project.clone(),
            target_commit: v1.clone(),
            reason: "v2 rompe".into(),
            requested_by: "usuario".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(rb.head_commit, v1);
    assert_eq!(read(&mut ws, &project, "legacy/codigo/v.txt").await, "1");
    assert!(!Path::new(&stale.path).exists(), "worktree cancelado");
    assert!(
        Path::new(&r.path).exists(),
        "el de lectura parte de v1 y sigue"
    );
    let e = ws
        .rollback(RollbackRequest {
            project_id: project.clone(),
            target_commit: rb.previous_commit.clone(),
            reason: String::new(),
            requested_by: "usuario".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(e.code(), Code::InvalidArgument, "solo hacia atrás");

    // Caducidad: un worktree de 1 s desaparece solo y ya no se puede renovar.
    let short = acquire(&mut ws, &project, WorktreeMode::Read, 1).await;
    assert!(Path::new(&short.path).exists());
    tokio::time::sleep(Duration::from_millis(1600)).await;
    assert!(!Path::new(&short.path).exists(), "el barrido lo borró");
    let e = ws
        .renew_worktree(RenewWorktreeRequest {
            worktree_id: short.id.clone(),
            ttl_seconds: 60,
        })
        .await
        .unwrap_err();
    assert_eq!(e.code(), Code::FailedPrecondition);

    // Renovar uno vivo alarga su caducidad.
    let before = r.expires_at.unwrap().seconds;
    let renewed = ws
        .renew_worktree(RenewWorktreeRequest {
            worktree_id: r.id.clone(),
            ttl_seconds: 7200,
        })
        .await
        .unwrap()
        .into_inner();
    assert!(renewed.expires_at.unwrap().seconds > before);

    let actions = h.actions();
    for a in ["workspace.rollback", "worktree.expire"] {
        assert!(actions.iter().any(|x| x == a), "falta {a}");
    }
    h.stop().await;
}
