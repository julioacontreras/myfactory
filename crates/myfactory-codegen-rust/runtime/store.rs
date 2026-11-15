// Generado por myfactory-codegen desde rules/. No se edita: se cambian las reglas y se vuelve a generar.
//! Repositorios: un trait común con dos almacenes detrás, en memoria (tests y
//! desarrollo) y Postgres (`DATABASE_URL`). Las tablas salen del vocabulario
//! (`schema.sql`): una por término, una columna por atributo, los `ref` como
//! clave foránea y las listas de `ref` en una tabla hija.
#![allow(dead_code, clippy::all)]

use std::collections::BTreeMap;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;

/// Error del almacén (la base de datos no responde, una fila no se lee...).
#[derive(Debug, Clone)]
pub struct StoreError(pub String);

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StoreError {}

impl From<sqlx::Error> for StoreError {
    fn from(e: sqlx::Error) -> Self {
        StoreError(e.to_string())
    }
}

/// Un fallo del almacén es un error interno, no de negocio.
impl From<StoreError> for tonic::Status {
    fn from(e: StoreError) -> Self {
        tonic::Status::internal(format!("almacén: {e}"))
    }
}

pub type StoreResult<T> = Result<T, StoreError>;
pub type Db = sqlx::PgPool;
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Tablas del servicio: se crean o se ponen al día al conectar.
pub const SCHEMA: &str = include_str!("schema.sql");

/// Hasta qué profundidad se cargan los `ref` de una entidad.
pub const DEPTH: u8 = 3;

/// La clave con la que está guardada una entidad (la pone el almacén al
/// leerla). Un `ref` a otra entidad se guarda como su clave.
pub trait Keyed {
    fn stored_key(&self) -> Option<&str>;
    fn set_stored_key(&mut self, key: String);
}

pub trait Repository<T>: Send + Sync {
    fn get(&self, id: &str) -> impl Future<Output = StoreResult<Option<T>>> + Send;
    fn list(&self) -> impl Future<Output = StoreResult<Vec<T>>> + Send;
    fn save(&self, id: &str, value: T) -> impl Future<Output = StoreResult<()>> + Send;
    /// `true` si existía.
    fn delete(&self, id: &str) -> impl Future<Output = StoreResult<bool>> + Send;
}

// --- Memoria ----------------------------------------------------------------

/// En memoria, por clave.
pub struct InMemory<T> {
    items: tokio::sync::RwLock<BTreeMap<String, T>>,
}

impl<T> Default for InMemory<T> {
    fn default() -> Self {
        Self {
            items: tokio::sync::RwLock::new(BTreeMap::new()),
        }
    }
}

fn keyed<T: Keyed>(key: &str, mut v: T) -> T {
    v.set_stored_key(key.to_owned());
    v
}

impl<T: Clone + Send + Sync + Keyed> Repository<T> for InMemory<T> {
    async fn get(&self, id: &str) -> StoreResult<Option<T>> {
        Ok(self.items.read().await.get(id).cloned().map(|v| keyed(id, v)))
    }

    async fn list(&self) -> StoreResult<Vec<T>> {
        Ok(self
            .items
            .read()
            .await
            .iter()
            .map(|(k, v)| keyed(k, v.clone()))
            .collect())
    }

    async fn save(&self, id: &str, value: T) -> StoreResult<()> {
        self.items.write().await.insert(id.to_owned(), value);
        Ok(())
    }

    async fn delete(&self, id: &str) -> StoreResult<bool> {
        Ok(self.items.write().await.remove(id).is_some())
    }
}

// --- Postgres ---------------------------------------------------------------

/// Una entidad que sabe leerse y guardarse en sus tablas (lo genera `pg.rs`).
pub trait PgEntity: Sized + Send + Sync + Keyed {
    fn pg_load<'a>(db: &'a Db, key: &'a str, depth: u8) -> BoxFuture<'a, StoreResult<Option<Self>>>;
    fn pg_save<'a>(&'a self, db: &'a Db, key: &'a str) -> BoxFuture<'a, StoreResult<()>>;
    fn pg_keys(db: &Db) -> BoxFuture<'_, StoreResult<Vec<String>>>;
    fn pg_delete<'a>(db: &'a Db, key: &'a str) -> BoxFuture<'a, StoreResult<bool>>;
}

/// En Postgres.
pub struct Pg<T> {
    db: Db,
    _t: PhantomData<fn() -> T>,
}

impl<T> Pg<T> {
    pub fn new(db: Db) -> Self {
        Self { db, _t: PhantomData }
    }
}

impl<T: PgEntity + Clone> Repository<T> for Pg<T> {
    async fn get(&self, id: &str) -> StoreResult<Option<T>> {
        T::pg_load(&self.db, id, DEPTH).await
    }

    async fn list(&self) -> StoreResult<Vec<T>> {
        let mut out = Vec::new();
        for key in T::pg_keys(&self.db).await? {
            if let Some(v) = T::pg_load(&self.db, &key, DEPTH).await? {
                out.push(v);
            }
        }
        Ok(out)
    }

    async fn save(&self, id: &str, value: T) -> StoreResult<()> {
        value.pg_save(&self.db, id).await
    }

    async fn delete(&self, id: &str) -> StoreResult<bool> {
        T::pg_delete(&self.db, id).await
    }
}

// --- El almacén de cada término -------------------------------------------------

/// Memoria o Postgres, según cómo arranque el servicio.
pub enum Store<T> {
    Memory(InMemory<T>),
    Postgres(Pg<T>),
}

impl<T> Default for Store<T> {
    fn default() -> Self {
        Store::Memory(InMemory::default())
    }
}

impl<T> Store<T> {
    pub fn postgres(db: Db) -> Self {
        Store::Postgres(Pg::new(db))
    }
}

impl<T: PgEntity + Clone> Repository<T> for Store<T> {
    async fn get(&self, id: &str) -> StoreResult<Option<T>> {
        match self {
            Store::Memory(m) => m.get(id).await,
            Store::Postgres(p) => p.get(id).await,
        }
    }

    async fn list(&self) -> StoreResult<Vec<T>> {
        match self {
            Store::Memory(m) => m.list().await,
            Store::Postgres(p) => p.list().await,
        }
    }

    async fn save(&self, id: &str, value: T) -> StoreResult<()> {
        match self {
            Store::Memory(m) => m.save(id, value).await,
            Store::Postgres(p) => p.save(id, value).await,
        }
    }

    async fn delete(&self, id: &str) -> StoreResult<bool> {
        match self {
            Store::Memory(m) => m.delete(id).await,
            Store::Postgres(p) => p.delete(id).await,
        }
    }
}

/// Conecta con Postgres y crea o pone al día las tablas del servicio.
pub async fn connect(url: &str) -> StoreResult<Db> {
    let db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(10)
        .connect(url)
        .await?;
    sqlx::raw_sql(SCHEMA).execute(&db).await?;
    Ok(db)
}
