//! La fase `legacy`: cada servicio con los datos reales de la base de datos
//! del legacy.
//!
//! Para un módulo con `databases/<bd>/migration/<módulo>.sql` (el plan de
//! migración que escribe memory) y la copia con datos de `<bd>` (que el
//! trabajador baja a `.validation/dumps/<bd>.dump`):
//!
//! 1. `legacy-restore` (la sonda, en la red interna): restaura la copia en
//!    la base de datos del módulo y renombra sus esquemas a como los lee la
//!    migración (`public` → `legacy__<bd>`, `<x>` → `legacy__<bd>__<x>`, ver
//!    `myfactory_codegen_rust::migration::legacy_schema`). Va antes de
//!    arrancar el módulo, que crea sus tablas en su propio esquema.
//! 2. `legacy-migrate`, con el módulo ya en marcha: la migración y los
//!    recuentos de `migration/<módulo>.checks.json` (legacy contra servicio).
//! 3. Los casos que leen datos, otra vez, ahora sobre los datos migrados.
//!
//! En los resultados solo van recuentos y errores, nunca el contenido de
//! las filas. La URL de la base de datos no sale nunca en los resultados.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::stack::Stack;
use crate::store::CaseOut;

pub const PHASE: &str = "legacy";
/// Donde el trabajador deja las copias, dentro de la copia del repositorio.
pub const DUMPS_DIR: &str = ".validation/dumps";

/// Lo que se hace con un módulo.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub module: String,
    /// Nombre de la base de datos del legacy (`databases/<bd>`).
    pub database: String,
    /// La `DATABASE_URL` del módulo en su compose.
    pub url: String,
    /// Rutas dentro del contenedor (`/work/...`).
    pub dump: String,
    pub migration: String,
    /// Vacío si no hay `checks.json`.
    pub checks: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub items: Vec<Item>,
}

/// Las bases de datos con plan de migración en la copia del repositorio:
/// para cada una hay que bajar su copia con datos.
pub fn databases_with_migration(scratch: &Path) -> Vec<String> {
    let mut out = BTreeSet::new();
    let Ok(entries) = std::fs::read_dir(scratch.join("databases")) else {
        return Vec::new();
    };
    for e in entries.flatten() {
        let dir = e.path().join("migration");
        let has_sql = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .any(|f| {
                let n = f.file_name();
                let n = n.to_string_lossy();
                n.ends_with(".sql")
            });
        if has_sql {
            out.insert(e.file_name().to_string_lossy().into_owned());
        }
    }
    out.into_iter().collect()
}

fn skipped(module: &str, kind: &str, description: &str, reason: String) -> CaseOut {
    CaseOut {
        id: format!("{PHASE}:{module}:{kind}"),
        module: module.to_owned(),
        phase: PHASE.into(),
        transport: "sql".into(),
        operation: kind.to_owned(),
        kind: format!("{PHASE}_{kind}"),
        description: description.to_owned(),
        actual: reason,
        skipped: true,
        ..Default::default()
    }
}

/// Qué módulos se prueban con datos reales y, de los que tienen migración
/// pero no se pueden probar, por qué (casos saltados).
pub fn plan_items(
    scratch: &Path,
    workdir: &str,
    modules: &[&str],
    st: &Stack,
) -> (Vec<Item>, Vec<CaseOut>) {
    let mut items = Vec::new();
    let mut skips = Vec::new();
    let dbs = databases_with_migration(scratch);
    for m in modules {
        let found: Vec<&String> = dbs
            .iter()
            .filter(|db| {
                scratch
                    .join("databases")
                    .join(db)
                    .join("migration")
                    .join(format!("{m}.sql"))
                    .is_file()
            })
            .collect();
        let description = "Migración con los datos reales del legacy";
        let db = match found.as_slice() {
            [] => continue,
            [db] => (*db).clone(),
            many => {
                let names: Vec<&str> = many.iter().map(|s| s.as_str()).collect();
                skips.push(skipped(
                    m,
                    "restore",
                    description,
                    format!(
                        "tiene migración desde varias bases de datos ({}): aún no se valida",
                        names.join(", ")
                    ),
                ));
                continue;
            }
        };
        let dump = scratch.join(DUMPS_DIR).join(format!("{db}.dump"));
        if !dump.is_file() {
            skips.push(skipped(
                m,
                "restore",
                description,
                format!(
                    "{db} no tiene copia con datos: súbela como .dump de pg_dump (-Fc o -Ft) con datos"
                ),
            ));
            continue;
        }
        let Some(url) = st
            .service(m)
            .and_then(|s| s.var("DATABASE_URL"))
            .filter(|u| !u.is_empty())
        else {
            skips.push(skipped(
                m,
                "restore",
                description,
                "no tiene base de datos en su compose (DATABASE_URL)".into(),
            ));
            continue;
        };
        let rel = |p: String| format!("{workdir}/{p}");
        let checks = format!("databases/{db}/migration/{m}.checks.json");
        items.push(Item {
            module: (*m).to_owned(),
            database: db.clone(),
            url: url.to_owned(),
            dump: rel(format!("{DUMPS_DIR}/{db}.dump")),
            migration: rel(format!("databases/{db}/migration/{m}.sql")),
            checks: if scratch.join(&checks).is_file() {
                rel(checks)
            } else {
                String::new()
            },
        });
    }
    (items, skips)
}

/// Un caso de la fase para un módulo.
fn case(
    item: &Item,
    kind: &str,
    operation: &str,
    description: String,
    request: String,
    expected: &str,
) -> CaseOut {
    let id = if operation == kind {
        format!("{PHASE}:{}:{kind}", item.module)
    } else {
        format!("{PHASE}:{}:{kind}:{operation}", item.module)
    };
    CaseOut {
        id,
        module: item.module.clone(),
        phase: PHASE.into(),
        transport: "sql".into(),
        operation: operation.to_owned(),
        kind: format!("{PHASE}_{kind}"),
        description,
        request,
        expected: expected.to_owned(),
        ..Default::default()
    }
}

pub fn restore_case(item: &Item) -> CaseOut {
    case(
        item,
        "restore",
        "restore",
        format!(
            "Cargar la copia con datos de {} en la base de datos de {}",
            item.database, item.module
        ),
        format!(
            "pg_restore --no-owner --no-privileges databases/{}",
            item.database
        ),
        "las tablas del legacy en los esquemas legacy*",
    )
}

pub fn migration_case(item: &Item) -> CaseOut {
    case(
        item,
        "migration",
        "migration",
        format!("Migrar los datos de {} a {}", item.database, item.module),
        format!("databases/{}/migration/{}.sql", item.database, item.module),
        "sin errores",
    )
}

/// Los esquemas que crea la copia de la BD legacy `db`, a como los lee la
/// migración. `before`: los que ya había. `public` siempre (la copia deja
/// ahí sus tablas).
pub fn renames(db: &str, before: &[String], after: &[String]) -> Vec<String> {
    use myfactory_codegen_rust::migration::legacy_schema;
    let mut sql = vec![
        format!(
            "ALTER SCHEMA public RENAME TO {}",
            quote(&legacy_schema(db, "public"))
        ),
        "CREATE SCHEMA public".to_owned(),
    ];
    for s in after {
        if !before.contains(s) && s != "public" {
            sql.push(format!(
                "ALTER SCHEMA {} RENAME TO {}",
                quote(s),
                quote(&legacy_schema(db, s))
            ));
        }
    }
    sql
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// Recorta un texto largo (la salida de pg_restore, un error de SQL).
fn short(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}

// ---------------------------------------------------------------------------
// La sonda (corre dentro de la red interna de la validación)
// ---------------------------------------------------------------------------

async fn schemas(conn: &mut sqlx::PgConnection) -> Result<Vec<String>, String> {
    sqlx::query_scalar(
        "SELECT nspname::text FROM pg_namespace \
         WHERE nspname NOT LIKE 'pg\\_%' AND nspname <> 'information_schema' ORDER BY 1",
    )
    .fetch_all(conn)
    .await
    .map_err(|e| e.to_string())
}

async fn connect(url: &str) -> Result<sqlx::PgConnection, String> {
    use sqlx::Connection;
    sqlx::PgConnection::connect(url)
        .await
        .map_err(|e| format!("no se pudo conectar a la base de datos del módulo: {e}"))
}

async fn restore_one(item: &Item, timeout: Duration) -> CaseOut {
    let mut out = restore_case(item);
    let start = Instant::now();
    let result = async {
        let mut conn = connect(&item.url).await?;
        let before = schemas(&mut conn).await?;
        let mut cmd = tokio::process::Command::new("pg_restore");
        cmd.args(["--no-owner", "--no-privileges", "--dbname"])
            .arg(&item.url)
            .arg(&item.dump)
            .kill_on_drop(true);
        let output = match tokio::time::timeout(timeout, cmd.output()).await {
            Err(_) => return Err(format!("pg_restore tardó más de {} s", timeout.as_secs())),
            Ok(Err(e)) => return Err(format!("no se pudo ejecutar pg_restore: {e}")),
            Ok(Ok(o)) => o,
        };
        // Con avisos (una versión de PostgreSQL más nueva, extensiones...)
        // pg_restore acaba con error pero sigue; lo que cuenta es lo que
        // queda en la base de datos.
        let warnings = if output.status.success() {
            String::new()
        } else {
            short(&String::from_utf8_lossy(&output.stderr), 600)
        };
        let after = schemas(&mut conn).await?;
        for stmt in renames(&item.database, &before, &after) {
            sqlx::query(sqlx::AssertSqlSafe(stmt.clone()))
                .execute(&mut conn)
                .await
                .map_err(|e| format!("{stmt}: {e}"))?;
        }
        let tables: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_tables \
             WHERE schemaname = 'legacy' OR schemaname LIKE 'legacy\\_%'",
        )
        .fetch_one(&mut conn)
        .await
        .map_err(|e| e.to_string())?;
        Ok((tables, warnings))
    }
    .await;
    out.ms = start.elapsed().as_millis() as i64;
    match result {
        Ok((0, warnings)) => {
            out.actual = format!("la copia no dejó ninguna tabla. {warnings}")
                .trim()
                .to_owned();
        }
        Ok((n, warnings)) => {
            out.passed = true;
            out.actual = if warnings.is_empty() {
                format!("{n} tablas")
            } else {
                format!("{n} tablas; avisos de pg_restore: {warnings}")
            };
        }
        Err(e) => out.actual = e,
    }
    out
}

#[derive(Deserialize)]
struct Checks {
    checks: Vec<Check>,
}

#[derive(Deserialize)]
struct Check {
    term: String,
    legacy_table: String,
    query: String,
}

async fn migrate_one(item: &Item) -> Vec<CaseOut> {
    let mut mig = migration_case(item);
    let start = Instant::now();
    let result = async {
        let sql = std::fs::read_to_string(&item.migration)
            .map_err(|e| format!("no se pudo leer la migración: {e}"))?;
        let mut conn = connect(&item.url).await?;
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&mut conn)
            .await
            .map_err(|e| short(&e.to_string(), 1000))?;
        Ok::<_, String>(conn)
    }
    .await;
    mig.ms = start.elapsed().as_millis() as i64;
    let checks: Vec<Check> = if item.checks.is_empty() {
        Vec::new()
    } else {
        match std::fs::read_to_string(&item.checks)
            .map_err(|e| e.to_string())
            .and_then(|t| serde_json::from_str::<Checks>(&t).map_err(|e| e.to_string()))
        {
            Ok(c) => c.checks,
            Err(e) => {
                mig.actual = format!("checks.json no se pudo leer: {e}");
                Vec::new()
            }
        }
    };
    let mut out = Vec::new();
    let mut conn = match result {
        Ok(conn) => {
            mig.passed = true;
            if mig.actual.is_empty() {
                mig.actual = "sin errores".into();
            }
            Some(conn)
        }
        Err(e) => {
            mig.actual = e;
            None
        }
    };
    out.push(mig);
    for c in checks {
        let mut co = case(
            item,
            "rows",
            &c.term,
            format!("Las filas de {} llegan todas a {}", c.legacy_table, c.term),
            c.query.clone(),
            "las mismas filas en el legacy y en el servicio",
        );
        let Some(conn) = conn.as_mut() else {
            co.skipped = true;
            co.actual = "la migración falló".into();
            out.push(co);
            continue;
        };
        let start = Instant::now();
        let r: Result<(i64, i64), String> = sqlx::query_as(sqlx::AssertSqlSafe(c.query))
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| short(&e.to_string(), 500));
        co.ms = start.elapsed().as_millis() as i64;
        match r {
            Ok((legacy, service)) => {
                co.passed = legacy == service;
                co.actual = format!("legacy {legacy} · servicio {service}");
            }
            Err(e) => co.actual = e,
        }
        out.push(co);
    }
    out
}

fn read_plan(path: &str) -> anyhow::Result<Plan> {
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

fn write_out(path: &str, cases: &[CaseOut]) -> anyhow::Result<()> {
    std::fs::write(path, serde_json::to_vec(cases)?)?;
    Ok(())
}

/// `myfactory-validation legacy-restore <plan> <resultados> <segundos>`.
pub async fn restore_main(plan: &str, out: &str, timeout_secs: u64) -> anyhow::Result<()> {
    let plan = read_plan(plan)?;
    let mut cases = Vec::new();
    for item in &plan.items {
        cases.push(restore_one(item, Duration::from_secs(timeout_secs)).await);
    }
    write_out(out, &cases)
}

/// `myfactory-validation legacy-migrate <plan> <resultados>`.
pub async fn migrate_main(plan: &str, out: &str) -> anyhow::Result<()> {
    let plan = read_plan(plan)?;
    let mut cases = Vec::new();
    for item in &plan.items {
        cases.extend(migrate_one(item).await);
    }
    write_out(out, &cases)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack(dir: &Path) -> Stack {
        std::fs::create_dir_all(dir.join("pedidos")).unwrap();
        std::fs::write(
            dir.join("pedidos/compose.yaml"),
            "# Generado por myfactory-ship.\nservices:\n  pedidos:\n    build: .\n    environment:\n      DATABASE_URL: \"postgres://postgres:${POSTGRES_PASSWORD:-x}@pedidos-db:5432/pedidos\"\n  pedidos-db:\n    image: \"postgres:17-alpine\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("clientes")).unwrap();
        std::fs::write(
            dir.join("clientes/compose.yaml"),
            "# Generado por myfactory-ship.\nservices:\n  clientes:\n    build: .\n",
        )
        .unwrap();
        crate::stack::load(dir, &["pedidos", "clientes"]).unwrap()
    }

    fn write(dir: &Path, rel: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "x").unwrap();
    }

    #[test]
    fn which_modules_are_tested_with_real_data() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let st = stack(d);
        write(d, "databases/tienda/migration/pedidos.sql");
        write(d, "databases/tienda/migration/pedidos.checks.json");
        write(d, "databases/tienda/migration/clientes.sql");
        write(d, "databases/otra/migration/README.md");
        assert_eq!(databases_with_migration(d), ["tienda"]);

        // Sin copia: los dos se saltan con el motivo.
        let (items, skips) = plan_items(d, "/work", &["pedidos", "clientes", "web"], &st);
        assert!(items.is_empty());
        assert_eq!(skips.len(), 2);
        assert!(
            skips[0].actual.contains("no tiene copia con datos"),
            "{:?}",
            skips[0]
        );

        // Con copia: pedidos sí; clientes no tiene base de datos en su compose.
        write(d, ".validation/dumps/tienda.dump");
        let (items, skips) = plan_items(d, "/work", &["pedidos", "clientes"], &st);
        assert_eq!(
            items,
            [Item {
                module: "pedidos".into(),
                database: "tienda".into(),
                url: "postgres://postgres:x@pedidos-db:5432/pedidos".into(),
                dump: "/work/.validation/dumps/tienda.dump".into(),
                migration: "/work/databases/tienda/migration/pedidos.sql".into(),
                checks: "/work/databases/tienda/migration/pedidos.checks.json".into(),
            }]
        );
        assert_eq!(skips.len(), 1);
        assert_eq!(skips[0].module, "clientes");
        assert!(skips[0].actual.contains("DATABASE_URL"));
        assert!(skips[0].skipped);

        // Migración desde dos bases de datos: aún no.
        write(d, "databases/otra/migration/pedidos.sql");
        let (items, skips) = plan_items(d, "/work", &["pedidos"], &st);
        assert!(items.is_empty());
        assert!(
            skips[0]
                .actual
                .contains("varias bases de datos (otra, tienda)")
        );
    }

    #[test]
    fn schema_renames() {
        let before = vec!["public".to_owned(), "pedidos".to_owned()];
        let after = vec![
            "billing".to_owned(),
            "pedidos".to_owned(),
            "public".to_owned(),
        ];
        assert_eq!(
            renames("tienda", &before, &after),
            [
                "ALTER SCHEMA public RENAME TO \"legacy__tienda\"",
                "CREATE SCHEMA public",
                "ALTER SCHEMA \"billing\" RENAME TO \"legacy__tienda__billing\"",
            ]
        );
    }

    #[test]
    fn ids_and_no_url_in_results() {
        let item = Item {
            module: "pedidos".into(),
            database: "tienda".into(),
            url: "postgres://u:secreto@db/x".into(),
            dump: String::new(),
            migration: String::new(),
            checks: String::new(),
        };
        let r = restore_case(&item);
        let m = migration_case(&item);
        assert_eq!(r.id, "legacy:pedidos:restore");
        assert_eq!(m.id, "legacy:pedidos:migration");
        assert_eq!(
            case(&item, "rows", "order", String::new(), String::new(), "").id,
            "legacy:pedidos:rows:order"
        );
        for c in [r, m] {
            assert!(!format!("{c:?}").contains("secreto"));
        }
    }
}
