//! La fase `stack` lee lo que genera myfactory-ship: si cambian sus
//! plantillas, este test lo dice.

use myfactory_ship::detect::detect;
use myfactory_ship::templates::{ModuleInfo, project_files};
use myfactory_validation::stack::{self, Role};

#[test]
fn reads_what_ship_generates() {
    let root = tempfile::tempdir().unwrap();
    let w = |p: &str, c: &str| {
        let path = root.path().join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, c).unwrap();
    };
    w("auth/proto/auth.proto", "syntax = \"proto3\";");
    w(
        "auth/Cargo.toml",
        "[package]\nname = \"auth\"\n[dependencies]\ntonic = \"0.14\"\n",
    );
    w("auth/src/main.rs", "fn main() {}");
    w(
        "auth/src/generated/schema.sql",
        "CREATE SCHEMA IF NOT EXISTS \"auth\";",
    );
    w(
        "auth/build.rs",
        "fn main() { compile(\"proto/auth.proto\"); }",
    );
    w(
        "api/Cargo.toml",
        "[package]\nname = \"api\"\n[dependencies]\naxum = \"0.8\"\n",
    );
    w("api/src/main.rs", "fn main() {}");
    w(
        "api/build.rs",
        "fn main() { compile(\"../auth/proto/auth.proto\"); }",
    );
    let info = |name: &str, kind: &str| ModuleInfo {
        name: name.into(),
        kind: kind.into(),
        spec: detect(&root.path().join(name), kind),
    };
    for f in project_files("maia4", &[info("auth", "service"), info("api", "api")]) {
        w(&f.path, &f.content);
    }

    let st = stack::load(root.path(), &["auth", "api"]).unwrap();
    assert!(stack::generated_by_ship(root.path(), "auth"));
    let auth = st.service("auth").unwrap();
    assert_eq!(auth.role, Role::Module);
    let db = auth.var("DATABASE_URL").unwrap();
    let (host, port) = stack::url_host(db).unwrap();
    assert_eq!(st.service(&host).unwrap().role, Role::Backing);
    assert_eq!(st.service(&host).unwrap().port, Some(port));
    // La api llega a auth por el puerto en el que escucha auth.
    let api = st.service("api").unwrap();
    assert_eq!(
        api.var("AUTH_GRPC_ADDR"),
        Some(format!("http://auth:{}", auth.port.unwrap()).as_str())
    );
    // Los logs, con su Postgres, y los módulos le envían.
    let logs = st.logs().unwrap();
    let (lh, _) = stack::url_host(logs.var("DATABASE_URL").unwrap()).unwrap();
    assert_eq!(st.service(&lh).unwrap().role, Role::Backing);
    assert_eq!(
        auth.var("LOGS_GRPC_ADDR"),
        Some(format!("http://{}:{}", logs.name, logs.port.unwrap()).as_str())
    );
}
