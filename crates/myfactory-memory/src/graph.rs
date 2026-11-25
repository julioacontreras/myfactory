//! Base de datos de grafos de cada proyecto (MyGraph).
//!
//! Modelo (fase 1, solo estructura de ficheros; los símbolos llegarán con
//! myfactory-analyzer):
//! - `(:Dir {path, name})`, con la raíz en `path = ""`.
//! - `(:File {path, name, ext, size, commit})`, donde `commit` es el commit
//!   en que se indexó por última vez.
//! - `(:Dir)-[:CONTAINS]->(:Dir|:File)`.
//! - `(:Meta {key: 'head', commit})`: commit al que corresponde el grafo.
//!
//! Lo que sale del análisis del código (símbolos, imports, paquetes y
//! endpoints) está en [`crate::codegraph`].
//!
//! El cliente de MyGraph es bloqueante, así que cada operación se ejecuta en
//! `spawn_blocking` con una conexión de un pool pequeño. Las escrituras van en
//! lotes cortos, porque MyGraph bloquea el grafo entero mientras escribe.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context;
use myfactory_proto::memory::v1::{CodeFile, GetGraphResponse, SymbolHit, WriteCodeGraphResponse};
use mygraph_client::{Client, ConnectOptions, PropertyMap, Value};

use crate::codegraph;

/// Operaciones de myfactory-memory sobre el grafo de un proyecto.
#[tonic::async_trait]
pub trait Graph: Send + Sync + 'static {
    /// Crea la base de datos del proyecto con sus restricciones (si no existe).
    async fn create_database(&self, database: &str) -> anyhow::Result<()>;
    /// Borra la base de datos del proyecto (si existe).
    async fn drop_database(&self, database: &str) -> anyhow::Result<()>;
    /// Lleva el grafo al estado del commit `commit`: reindexa los ficheros
    /// `changed` (los que ya no existen en ese commit se borran del grafo).
    /// `links`: el enlace guardado (en Postgres) de las bases de datos legacy
    /// que cambian.
    async fn sync(
        &self,
        database: &str,
        repo: &Path,
        commit: &str,
        changed: &[String],
        links: &BTreeMap<String, myfactory_dbschema::Link>,
    ) -> anyhow::Result<()>;
    /// Rehace lo enlazado de la base de datos legacy `name` (al guardar su
    /// enlace, que no pasa por git).
    async fn set_links(
        &self,
        database: &str,
        name: &str,
        link: &myfactory_dbschema::Link,
    ) -> anyhow::Result<()>;
    /// Sustituye la información de código bajo `prefix` (ver [`codegraph`]).
    async fn write_code(
        &self,
        database: &str,
        prefix: &str,
        commit: &str,
        files: Vec<CodeFile>,
    ) -> anyhow::Result<WriteCodeGraphResponse>;
    /// Vista del grafo bajo `prefix`.
    async fn read(
        &self,
        database: &str,
        prefix: &str,
        include_symbols: bool,
        max_nodes: usize,
    ) -> anyhow::Result<GetGraphResponse>;
    /// Busca símbolos y endpoints por nombre.
    async fn find(
        &self,
        database: &str,
        query: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<SymbolHit>>;
}

/// Grafo desactivado (pruebas, o sin MyGraph configurado).
pub struct NoGraph;

#[tonic::async_trait]
impl Graph for NoGraph {
    async fn create_database(&self, _database: &str) -> anyhow::Result<()> {
        Ok(())
    }

    async fn drop_database(&self, _database: &str) -> anyhow::Result<()> {
        Ok(())
    }

    async fn sync(
        &self,
        _: &str,
        _: &Path,
        _: &str,
        _: &[String],
        _: &BTreeMap<String, myfactory_dbschema::Link>,
    ) -> anyhow::Result<()> {
        Ok(())
    }

    async fn set_links(
        &self,
        _: &str,
        _: &str,
        _: &myfactory_dbschema::Link,
    ) -> anyhow::Result<()> {
        Ok(())
    }

    async fn write_code(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: Vec<CodeFile>,
    ) -> anyhow::Result<WriteCodeGraphResponse> {
        Ok(WriteCodeGraphResponse::default())
    }

    async fn read(&self, _: &str, _: &str, _: bool, _: usize) -> anyhow::Result<GetGraphResponse> {
        Ok(GetGraphResponse::default())
    }

    async fn find(&self, _: &str, _: &str, _: usize) -> anyhow::Result<Vec<SymbolHit>> {
        Ok(Vec::new())
    }
}

/// Filas por sentencia en las escrituras por lotes.
const BATCH: usize = 500;
/// Conexiones que se guardan para reutilizar.
const POOL_SIZE: usize = 4;

/// Grafo en un servidor MyGraph (TCP, red interna de Docker).
pub struct MyGraph {
    addr: String,
    pool: Arc<Mutex<Vec<Client>>>,
}

impl MyGraph {
    pub fn new(addr: impl Into<String>) -> Self {
        Self {
            addr: addr.into(),
            pool: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Ejecuta `f` con una conexión, en un hilo de bloqueo. Devuelve la
    /// conexión al pool si sigue abierta.
    async fn with_client<T, F>(&self, f: F) -> anyhow::Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Client) -> anyhow::Result<T> + Send + 'static,
    {
        let addr = self.addr.clone();
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || {
            let pooled = pool.lock().expect("pool sin envenenar").pop();
            let mut client = match pooled {
                Some(c) => c,
                None => Client::connect_with(
                    addr.as_str(),
                    ConnectOptions::default()
                        .timeout(Some(Duration::from_secs(30)))
                        .client_name("myfactory-memory"),
                )
                .with_context(|| format!("no se pudo conectar a MyGraph en {addr}"))?,
            };
            let result = f(&mut client);
            if !client.is_closed() {
                let mut pool = pool.lock().expect("pool sin envenenar");
                if pool.len() < POOL_SIZE {
                    pool.push(client);
                }
            }
            result
        })
        .await
        .context("la tarea de MyGraph falló")?
    }
}

#[tonic::async_trait]
impl Graph for MyGraph {
    async fn create_database(&self, database: &str) -> anyhow::Result<()> {
        let database = database.to_owned();
        self.with_client(move |c| {
            c.create_database(&database)?;
            c.use_database(&database)?;
            codegraph::ensure_schema(c)?;
            c.run("MERGE (:Dir {path: '', name: ''})")?;
            Ok(())
        })
        .await
    }

    async fn drop_database(&self, database: &str) -> anyhow::Result<()> {
        let database = database.to_owned();
        self.with_client(move |c| {
            c.drop_database(&database)?;
            Ok(())
        })
        .await
    }

    async fn set_links(
        &self,
        database: &str,
        name: &str,
        link: &myfactory_dbschema::Link,
    ) -> anyhow::Result<()> {
        let (database, name, link) = (database.to_owned(), name.to_owned(), link.clone());
        self.with_client(move |c| {
            c.use_database(&database)?;
            crate::dbgraph::set_links(c, &name, &link)
        })
        .await
    }

    async fn sync(
        &self,
        database: &str,
        repo: &Path,
        commit: &str,
        changed: &[String],
        links: &BTreeMap<String, myfactory_dbschema::Link>,
    ) -> anyhow::Result<()> {
        // Estado del commit: todos sus ficheros con su tamaño.
        let listing: HashMap<String, i64> = crate::git::ls_tree(repo, commit, "", true)
            .await?
            .unwrap_or_default()
            .into_iter()
            .filter(|e| !e.is_dir)
            .map(|e| (e.path, e.size))
            .collect();
        let plan = SyncPlan::new(&listing, changed, commit);
        // Reglas de los módulos cuyo rules/ cambió (se leen antes, fuera del
        // hilo de bloqueo de MyGraph).
        let mut rules = Vec::new();
        for module in crate::rulesgraph::modules_in(changed) {
            let mut files = std::collections::BTreeMap::new();
            let dir = format!("{module}/rules");
            for e in crate::git::ls_tree(repo, commit, &dir, false)
                .await?
                .unwrap_or_default()
                .into_iter()
                .filter(|e| !e.is_dir && e.path.ends_with(".json"))
            {
                if let Some((bytes, false)) =
                    crate::git::read_blob(repo, commit, &e.path, 8 * 1024 * 1024).await?
                {
                    let name = e.path.rsplit('/').next().unwrap_or_default().to_owned();
                    files.insert(name, String::from_utf8_lossy(&bytes).into_owned());
                }
            }
            // Sin ficheros (se borró el módulo o sus reglas) el plan solo borra.
            rules.push(crate::rulesgraph::RulesPlan::new(&module, &files));
        }
        // Bases de datos cuyo schema.sql o split.json cambió.
        let mut dbs = Vec::new();
        for name in crate::dbgraph::databases_in(changed) {
            let dir = format!("{}/{name}", crate::databases::DATABASES_DIR);
            let text = async |file: &str| -> anyhow::Result<Option<String>> {
                Ok(crate::git::read_blob(
                    repo,
                    commit,
                    &format!("{dir}/{file}"),
                    crate::databases::MAX_SCHEMA_BYTES as u64,
                )
                .await?
                .and_then(|(bytes, truncated)| {
                    (!truncated).then(|| String::from_utf8_lossy(&bytes).into_owned())
                }))
            };
            let schema = text(crate::databases::SCHEMA_FILE).await?;
            let split = text(crate::databases::SPLIT_FILE).await?;
            dbs.push(crate::dbgraph::DbPlan::new(
                &name,
                schema.as_deref(),
                split.as_deref(),
                links.get(&name),
            ));
        }
        let database = database.to_owned();
        let commit = commit.to_owned();
        self.with_client(move |c| {
            plan.apply(c, &database, &commit)?;
            for r in &rules {
                r.apply(c)
                    .with_context(|| format!("reglas de {}", r.module))?;
            }
            for d in &dbs {
                d.apply(c)
                    .with_context(|| format!("base de datos {}", d.name))?;
            }
            // Las reglas rehechas pierden su STORED_IN; las tablas nuevas
            // aún no lo tienen.
            if !rules.is_empty() || !dbs.is_empty() {
                crate::dbgraph::ensure_schema(c)?;
                crate::dbgraph::link_terms(c)?;
            }
            Ok(())
        })
        .await
    }

    async fn write_code(
        &self,
        database: &str,
        prefix: &str,
        commit: &str,
        files: Vec<CodeFile>,
    ) -> anyhow::Result<WriteCodeGraphResponse> {
        let plan = codegraph::CodePlan::new(prefix, &files);
        let (database, prefix, commit) =
            (database.to_owned(), prefix.to_owned(), commit.to_owned());
        self.with_client(move |c| plan.apply(c, &database, &prefix, &commit))
            .await
    }

    async fn read(
        &self,
        database: &str,
        prefix: &str,
        include_symbols: bool,
        max_nodes: usize,
    ) -> anyhow::Result<GetGraphResponse> {
        let (database, prefix) = (database.to_owned(), prefix.to_owned());
        self.with_client(move |c| {
            codegraph::read(c, &database, &prefix, include_symbols, max_nodes)
        })
        .await
    }

    async fn find(
        &self,
        database: &str,
        query: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<SymbolHit>> {
        let (database, query) = (database.to_owned(), query.to_owned());
        self.with_client(move |c| codegraph::find(c, &database, &query, limit))
            .await
    }
}

/// Cambios a aplicar en el grafo, calculados antes de conectar.
struct SyncPlan {
    deleted: Vec<String>,
    files: Vec<Value>,
    dirs: Vec<Value>,
    all_dirs: Vec<Value>,
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map(|(p, _)| p).unwrap_or("")
}

fn name(path: &str) -> &str {
    path.rsplit_once('/').map(|(_, n)| n).unwrap_or(path)
}

fn map(entries: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    Value::Map(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect::<BTreeMap<_, _>>(),
    )
}

/// Carpetas de una ruta, de la más alta a la más baja (sin la raíz).
fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(move |(i, _)| &path[..i])
}

impl SyncPlan {
    fn new(listing: &HashMap<String, i64>, changed: &[String], commit: &str) -> Self {
        let mut deleted = Vec::new();
        let mut files = Vec::new();
        let mut dirs = BTreeSet::new();
        for path in changed {
            match listing.get(path) {
                Some(size) => {
                    dirs.extend(ancestors(path).map(str::to_owned));
                    let ext = name(path)
                        .rsplit_once('.')
                        .map(|(_, e)| e.to_lowercase())
                        .unwrap_or_default();
                    files.push(map([
                        ("path", Value::String(path.clone())),
                        ("name", Value::String(name(path).to_owned())),
                        ("ext", Value::String(ext)),
                        ("size", Value::Integer(*size)),
                        ("dir", Value::String(parent(path).to_owned())),
                        ("commit", Value::String(commit.to_owned())),
                    ]));
                }
                None => deleted.push(path.clone()),
            }
        }
        let all_dirs: BTreeSet<&str> = listing.keys().flat_map(|p| ancestors(p)).collect();
        Self {
            deleted,
            files,
            // Ordenadas: cada carpeta se crea después de su padre.
            dirs: dirs
                .iter()
                .map(|d| {
                    map([
                        ("path", Value::String(d.clone())),
                        ("name", Value::String(name(d).to_owned())),
                        ("parent", Value::String(parent(d).to_owned())),
                    ])
                })
                .collect(),
            all_dirs: all_dirs
                .into_iter()
                .chain(std::iter::once(""))
                .map(|d| Value::String(d.to_owned()))
                .collect(),
        }
    }

    fn apply(self, c: &mut Client, database: &str, commit: &str) -> anyhow::Result<()> {
        c.use_database(database)?;
        let run = |c: &mut Client, query: &str, rows: &[Value]| -> anyhow::Result<()> {
            for chunk in rows.chunks(BATCH) {
                let mut params = PropertyMap::new();
                params.insert("rows".into(), Value::List(chunk.to_vec()));
                c.run_with(query, params)
                    .with_context(|| format!("falló: {query}"))?;
            }
            Ok(())
        };
        let deleted: Vec<Value> = self.deleted.into_iter().map(Value::String).collect();
        codegraph::delete_for_files(c, &deleted)?;
        run(
            c,
            "UNWIND $rows AS p MATCH (f:File {path: p}) DETACH DELETE f",
            &deleted,
        )?;
        run(
            c,
            "UNWIND $rows AS r MERGE (d:Dir {path: r.path}) SET d.name = r.name \
             WITH d, r MATCH (p:Dir {path: r.parent}) MERGE (p)-[:CONTAINS]->(d)",
            &self.dirs,
        )?;
        run(
            c,
            "UNWIND $rows AS r MERGE (f:File {path: r.path}) \
             SET f.name = r.name, f.ext = r.ext, f.size = r.size, f.commit = r.commit \
             WITH f, r MATCH (d:Dir {path: r.dir}) MERGE (d)-[:CONTAINS]->(f)",
            &self.files,
        )?;
        // Carpetas que se han quedado vacías.
        let mut params = PropertyMap::new();
        params.insert("dirs".into(), Value::List(self.all_dirs));
        c.run_with(
            "MATCH (d:Dir) WHERE NOT d.path IN $dirs DETACH DELETE d",
            params,
        )?;
        let mut params = PropertyMap::new();
        params.insert("commit".into(), Value::String(commit.to_owned()));
        c.run_with(
            "MERGE (m:Meta {key: 'head'}) SET m.commit = $commit",
            params,
        )?;
        Ok(())
    }
}
