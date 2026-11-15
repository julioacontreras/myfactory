// Generado por myfactory-codegen. Si lo editas, borra esta línea para que no se vuelva a generar.
//! Estado del servicio: un repositorio por término, en Postgres (con
//! `DATABASE_URL`) o en memoria (por defecto: tests y desarrollo).

use crate::generated::store::{self, Store, StoreError};
use crate::generated::types::*;

#[derive(Default)]
pub struct AppState {
    pub customer: Store<Customer>,
    pub order: Store<Order>,
    pub order_line: Store<OrderLine>,
    pub settings: Store<Settings>,
}

impl AppState {
    /// Con `DATABASE_URL`, en Postgres: conecta y crea o pone al día sus tablas.
    /// Sin ella, en memoria.
    pub async fn from_env() -> Result<Self, StoreError> {
        match std::env::var("DATABASE_URL") {
            Ok(url) if !url.is_empty() => Self::postgres(&url).await,
            _ => Ok(Self::default()),
        }
    }

    /// En Postgres, en la base de datos de `url`.
    pub async fn postgres(url: &str) -> Result<Self, StoreError> {
        let db = store::connect(url).await?;
        Ok(Self {
            customer: Store::postgres(db.clone()),
            order: Store::postgres(db.clone()),
            order_line: Store::postgres(db.clone()),
            settings: Store::postgres(db.clone()),
        })
    }

    /// Dónde guarda: "postgres" o "memoria".
    pub fn store_name(&self) -> &'static str {
        match self.customer {
            Store::Postgres(_) => "postgres",
            Store::Memory(_) => "memoria",
        }
    }
}
