//! Data: la base de datos Postgres de un módulo desplegado (`<módulo>-db`),
//! leída en solo lectura por un túnel SSH al servidor del proyecto.
//!
//! La base de datos solo está en la red del módulo en el servidor, sin
//! puerto publicado: se busca la IP de su contenedor (`docker compose -p
//! <slug>-<módulo> ps`) y se abre `ssh -L` hasta ella. La clave es la
//! `POSTGRES_PASSWORD` del módulo (la que se le pone al desplegar) o la de
//! por defecto. Ni la clave SSH ni la de la base de datos salen de aquí: los
//! errores van sin la URL.
//!
//! Migrar escribe en ella: la copia con datos de cada BD legacy (que se baja
//! de memory a una carpeta temporal), su script y los recuentos
//! (`dbschema::migrate`).

use std::time::Duration;

use anyhow::Context;
use myfactory_dbschema::live;
use myfactory_proto::memory::v1::{GetProjectRequest, ListModulesRequest, Module, ModuleKind};

use crate::deploy::{config, env_for, values};
use crate::remote::{explain_ssh_error, sh_quote};
use crate::templates::{POSTGRES_DEFAULT_PASSWORD, db_name, db_service};
use crate::{Ctx, worker};

/// Error de una lectura: lo que no está (404) o lo que falla.
#[derive(Debug)]
pub enum DataError {
    NotFound(String),
    Failed(String),
}

impl From<anyhow::Error> for DataError {
    fn from(e: anyhow::Error) -> Self {
        Self::Failed(format!("{e:#}"))
    }
}

/// Orden remota: la IP del contenedor en marcha de `service` del proyecto
/// de Compose `project`. Sale con 3 si no está en marcha.
pub fn container_ip_script(project: &str, service: &str) -> String {
    format!(
        "id=$(docker compose -p {p} ps -q --status running {s} 2>/dev/null | head -n1); \
         [ -n \"$id\" ] || exit 3; \
         docker inspect -f '{{{{range .NetworkSettings.Networks}}}}{{{{.IPAddress}}}} {{{{end}}}}' \"$id\"",
        p = sh_quote(project),
        s = sh_quote(service),
    )
}

/// La primera IP de la salida de `docker inspect`.
pub fn first_ip(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|w| w.parse::<std::net::IpAddr>().is_ok())
        .map(str::to_owned)
}

/// Codifica para la parte de usuario o clave de una URL.
fn url_part(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// La clave de la base de datos tal como se le pone al desplegar: la
/// `POSTGRES_PASSWORD` del módulo si sirve en su `.env`, si no la de por
/// defecto (ver `deploy::dotenv`).
pub fn db_password(env: &std::collections::BTreeMap<String, String>) -> String {
    env.get("POSTGRES_PASSWORD")
        .filter(|v| !v.is_empty() && !v.contains(['\'', '\n', '\r', '\0']))
        .cloned()
        .unwrap_or_else(|| POSTGRES_DEFAULT_PASSWORD.to_owned())
}

/// Abre el túnel y llama a `read` (o a lo que escribe) con la URL de la base de datos del módulo
/// y la descripción del conector (`{name, url_hint}`).
async fn with_db<T, F, Fut>(
    ctx: &Ctx,
    project_id: &str,
    module: &str,
    read: F,
) -> Result<T, DataError>
where
    F: FnOnce(String, serde_json::Value) -> Fut,
    Fut: std::future::Future<Output = Result<T, DataError>>,
{
    if ctx.identity.is_none() {
        return Err(DataError::Failed(
            "myfactory-ship no tiene la clave privada age (AGE_PRIVATE_KEY_FILE): no puede descifrar la clave SSH".into(),
        ));
    }
    let p = ctx
        .memory
        .projects
        .clone()
        .get_project(GetProjectRequest {
            project_id: project_id.to_owned(),
        })
        .await
        .map_err(|s| DataError::NotFound(s.message().to_owned()))?
        .into_inner();
    let modules: Vec<Module> = ctx
        .memory
        .modules
        .clone()
        .list_modules(ListModulesRequest {
            project_id: project_id.to_owned(),
        })
        .await
        .map_err(|s| DataError::Failed(format!("myfactory-memory: {}", s.message())))?
        .into_inner()
        .modules;
    let m = modules
        .into_iter()
        .find(|m| m.name == module)
        .ok_or_else(|| DataError::NotFound(format!("no hay ningún módulo {module}")))?;
    if m.kind == ModuleKind::Frontend as i32 {
        return Err(DataError::NotFound(format!(
            "{module} es un frontend: no tiene base de datos"
        )));
    }
    let slug = worker::slug(&p.name);
    let (deploy_values, shared) = values(ctx, project_id, "").await?;
    let cfg = config(&deploy_values, &slug).map_err(|e| {
        DataError::Failed(format!(
            "para leer la base de datos de {module} hay que llegar al servidor del proyecto: {e}"
        ))
    })?;
    drop(deploy_values);
    let own = values(ctx, project_id, &m.id).await?.1;
    let (env, _) = env_for(module, &shared, &own);
    drop(shared);
    drop(own);
    let password = db_password(&env);
    drop(env);

    let service = db_service(module);
    let compose_project = format!("{slug}-{module}");
    let out = ctx
        .remote
        .run(
            &cfg.target,
            &container_ip_script(&compose_project, &service),
            None,
            Duration::from_secs(30),
        )
        .await?;
    if out.ssh_error {
        return Err(DataError::Failed(explain_ssh_error(&out.text, &cfg.target)));
    }
    if !out.ok {
        return Err(DataError::NotFound(format!(
            "{module} no tiene su base de datos ({service}) en marcha en {}: ¿está desplegado y con Postgres?",
            cfg.target.host
        )));
    }
    let ip = first_ip(&out.text)
        .with_context(|| format!("no se supo la IP de {service} en el servidor"))?;
    let tunnel = ctx.remote.forward(&cfg.target, &ip, 5432).await?;
    let db = db_name(module);
    let url = format!(
        "postgres://postgres:{}@127.0.0.1:{}/{db}",
        url_part(&password),
        tunnel.port
    );
    drop(password);
    let connector = serde_json::json!({
        "name": format!("{service} (servidor)"),
        "url_hint": format!("postgres@{}:{service}/{db} por SSH", cfg.target.host),
    });
    let r = read(url, connector).await;
    drop(tunnel);
    r
}

/// `{connector, tables, warnings}` de la base de datos del módulo.
pub async fn tables(ctx: &Ctx, project_id: &str, module: &str) -> Result<String, DataError> {
    with_db(ctx, project_id, module, |url, connector| async move {
        live::tables(&url, connector)
            .await
            .map(|v| v.to_string())
            .map_err(DataError::Failed)
    })
    .await
}

/// Una página de filas de `table` (`esquema.tabla`).
pub async fn rows(
    ctx: &Ctx,
    project_id: &str,
    module: &str,
    table: &str,
    limit: i64,
    offset: i64,
) -> Result<String, DataError> {
    with_db(ctx, project_id, module, |url, _| async move {
        live::rows(&url, table, limit, offset)
            .await
            .map(|v| v.to_string())
            .map_err(|e| match e {
                live::RowsError::NoTable(m) => DataError::NotFound(m),
                live::RowsError::Failed(m) => DataError::Failed(m),
            })
    })
    .await
}

/// Baja la copia con datos de `database` de memory a `path`. Sin copia no
/// crea el fichero (la migración lo dice en esa BD).
async fn download_dump(
    ctx: &Ctx,
    project_id: &str,
    database: &str,
    path: &std::path::Path,
) -> Result<(), DataError> {
    use myfactory_proto::memory::v1::{GetDatabaseDumpRequest, database_dump_chunk::Payload};
    use tokio::io::AsyncWriteExt;
    let mut stream = match ctx
        .memory
        .databases
        .clone()
        .get_database_dump(GetDatabaseDumpRequest {
            project_id: project_id.to_owned(),
            name: database.to_owned(),
        })
        .await
    {
        Ok(r) => r.into_inner(),
        Err(s) if s.code() == tonic::Code::NotFound => return Ok(()),
        Err(s) => {
            return Err(DataError::Failed(format!(
                "myfactory-memory: {}",
                s.message()
            )));
        }
    };
    let mut file = tokio::fs::File::create(path)
        .await
        .map_err(|e| DataError::Failed(format!("no se pudo guardar la copia: {e}")))?;
    while let Some(chunk) = stream
        .message()
        .await
        .map_err(|s| DataError::Failed(format!("myfactory-memory: {}", s.message())))?
    {
        if let Some(Payload::Data(d)) = chunk.payload {
            file.write_all(&d)
                .await
                .map_err(|e| DataError::Failed(format!("no se pudo guardar la copia: {e}")))?;
        }
    }
    file.flush()
        .await
        .map_err(|e| DataError::Failed(format!("no se pudo guardar la copia: {e}")))?;
    Ok(())
}

/// Migra a la base de datos del módulo desplegado: `{ok, databases}`.
pub async fn migrate(
    ctx: &Ctx,
    project_id: &str,
    module: &str,
    sources: Vec<myfactory_dbschema::migrate::Source>,
) -> Result<String, DataError> {
    use myfactory_dbschema::migrate;
    if sources.is_empty() {
        return Err(DataError::NotFound(format!(
            "{module} no tiene migración generada"
        )));
    }
    // Las copias, antes de abrir el túnel; la carpeta se borra al acabar.
    let dir = tempfile::tempdir()
        .map_err(|e| DataError::Failed(format!("no se pudo crear la carpeta temporal: {e}")))?;
    let mut with_dumps = Vec::new();
    for s in sources {
        let path = dir.path().join(format!("{}.dump", s.database));
        download_dump(ctx, project_id, &s.database, &path).await?;
        with_dumps.push((s, path));
    }
    let report = with_db(ctx, project_id, module, |url, _| async move {
        Ok(migrate::migrate(&url, &with_dumps, &migrate::Restore::default()).await)
    })
    .await?;
    drop(dir);
    Ok(serde_json::to_string(&report).expect("JSON válido"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ip_script_quotes_and_reads() {
        let s = container_ip_script("tienda-auth", "auth-db");
        assert!(s.contains("docker compose -p 'tienda-auth' ps -q --status running 'auth-db'"));
        assert!(
            s.contains("'{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}'"),
            "{s}"
        );
        assert_eq!(first_ip("172.18.0.3 \n").as_deref(), Some("172.18.0.3"));
        assert_eq!(first_ip(" \n"), None);
    }

    #[test]
    fn password_like_deploy() {
        let mut env = std::collections::BTreeMap::new();
        assert_eq!(db_password(&env), POSTGRES_DEFAULT_PASSWORD);
        env.insert("POSTGRES_PASSWORD".into(), "a'b".into());
        assert_eq!(db_password(&env), POSTGRES_DEFAULT_PASSWORD);
        env.insert("POSTGRES_PASSWORD".into(), "s3c:r@t".into());
        assert_eq!(db_password(&env), "s3c:r@t");
        assert_eq!(url_part("s3c:r@t"), "s3c%3Ar%40t");
    }
}
