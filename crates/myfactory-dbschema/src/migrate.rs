//! Migrar: pasar los datos de la copia de una base de datos legacy a la de
//! un servicio, con el script que escribe memory
//! (`databases/<bd>/migration/<módulo>.sql`).
//!
//! El script lee la BD legacy `<bd>` como el esquema `legacy__<bd>` (y
//! `legacy__<bd>__<x>` el esquema `<x>`). Por cada BD legacy, en la base de
//! datos del servicio:
//!
//! 1. Se borran los esquemas `legacy__<bd>*` que quedaran de otra vez.
//! 2. `public` tiene que estar vacío: la copia se carga ahí (`pg_restore`) y
//!    luego se renombra ([`renames`]). Los servicios generados tienen sus
//!    tablas en su propio esquema, así que `public` no se usa; si tiene algo,
//!    no se migra, para no mezclarlo con el legacy.
//! 3. El script (una transacción; lo que ya está no se vuelve a copiar), las
//!    filas sin referencia que se pidió quitar ([`Source::drop`]), los
//!    recuentos de `checks.json` (legacy contra servicio) y las referencias
//!    que no llevan a ninguna fila ([`RefCheck`]).
//! 4. Se borran otra vez los esquemas `legacy__<bd>*`: en el servicio solo
//!    quedan sus tablas.
//!
//! Lo usan la validación (develop, en el sandbox), memory (con un conector
//! de servicio) y ship (el servidor del proyecto, por SSH). En el informe
//! van recuentos y errores, nunca filas (de las filas sin referencia, solo
//! sus claves); los errores, sin la URL ([`scrub`]).

use serde::{Deserialize, Serialize};

/// Esquema en el que se lee el esquema `schema` de la BD legacy `db`.
/// Sin `db` (una sola BD legacy, como antes): `legacy` / `legacy_<esquema>`.
pub fn legacy_schema(db: &str, schema: &str) -> String {
    match (db.is_empty(), schema == "public") {
        (true, true) => "legacy".to_owned(),
        (true, false) => format!("legacy_{schema}"),
        (false, true) => format!("legacy__{db}"),
        (false, false) => format!("legacy__{db}__{schema}"),
    }
}

/// ¿Es `schema` uno de los esquemas en los que se lee la BD legacy `db`?
pub fn is_legacy_schema(db: &str, schema: &str) -> bool {
    let base = legacy_schema(db, "public");
    schema == base || schema.starts_with(&format!("{base}__"))
}

pub fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// Los esquemas que crea la copia de la BD legacy `db`, a como los lee la
/// migración. `before`: los que ya había. `public` siempre (la copia deja
/// ahí sus tablas).
pub fn renames(db: &str, before: &[String], after: &[String]) -> Vec<String> {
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

/// Un recuento de `checks.json`: devuelve una fila con `legacy` y `service`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub term: String,
    pub legacy_table: String,
    pub query: String,
}

/// Claves de ejemplo de las filas sin referencia que van en el informe.
pub const ORPHAN_SAMPLE: usize = 1000;

/// Una referencia (`ref`) de un término. El script solo la rellena si lleva
/// a una fila del servicio: si no (la fila a la que apunta no está en el
/// legacy, o no se migró), la fila se migra sin ella.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RefCheck {
    pub term: String,
    pub attribute: String,
    /// El término al que apunta.
    pub target: String,
    pub legacy_table: String,
    pub legacy_column: String,
    /// Las filas legacy cuya referencia no lleva a ninguna fila del
    /// servicio: `orphans` (bigint), y de las primeras [`ORPHAN_SAMPLE`],
    /// `keys` (su `_key`) y `refs` (el valor legacy de la referencia), los
    /// dos `text[]`.
    pub query: String,
    /// Quita esas filas del servicio (las que siguen sin la referencia).
    pub delete: String,
}

impl RefCheck {
    /// `<término>.<atributo>`.
    pub fn id(&self) -> String {
        format!("{}.{}", self.term, self.attribute)
    }
}

/// `migration/<módulo>.checks.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Checks {
    #[serde(default)]
    pub checks: Vec<Check>,
    #[serde(default)]
    pub refs: Vec<RefCheck>,
}

/// Lo que se migra de una BD legacy a un servicio.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Source {
    /// Nombre de la BD legacy (`databases/<bd>`).
    pub database: String,
    /// `databases/<bd>/migration/<módulo>.sql`.
    pub sql: String,
    #[serde(default)]
    pub checks: Vec<Check>,
    /// Términos que no se migran (se pidió ignorarlos): sus `INSERT` y sus
    /// recuentos ya no están en `sql` ni en `checks`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
    /// Las referencias de los términos que copia el script.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<RefCheck>,
    /// Referencias ([`RefCheck::id`]) cuyas filas sin ella se quitan del
    /// servicio después del script.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drop: Vec<String>,
}

impl Source {
    /// Quita del script los `INSERT` de los términos de `terms` (cada uno va
    /// en su bloque `-- <término> ← <tabla>`) y sus recuentos. Apunta en
    /// `skipped` los que estaban.
    pub fn without(mut self, terms: &[String]) -> Self {
        if terms.is_empty() {
            return self;
        }
        let mut sql = String::with_capacity(self.sql.len());
        let mut skipping = false;
        for line in self.sql.split_inclusive('\n') {
            if !skipping
                && let Some(term) = block_term(line)
                && terms.iter().any(|t| t == term)
            {
                if !self.skipped.iter().any(|s| s == term) {
                    self.skipped.push(term.to_owned());
                }
                skipping = true;
            }
            if skipping {
                if line.trim_end().ends_with(';') {
                    skipping = false;
                }
                continue;
            }
            sql.push_str(line);
        }
        self.sql = sql;
        self.checks.retain(|c| !terms.contains(&c.term));
        self.refs.retain(|r| !terms.contains(&r.term));
        self
    }

    /// Quita del servicio las filas sin referencia de `refs` (ids
    /// `<término>.<atributo>`; los que no son de este script no cuentan).
    pub fn dropping(mut self, refs: &[String]) -> Self {
        for id in refs {
            if self.refs.iter().any(|r| r.id() == *id) && !self.drop.contains(id) {
                self.drop.push(id.clone());
            }
        }
        self
    }

    /// Los términos que copia el script, por orden.
    pub fn terms(&self) -> Vec<&str> {
        self.sql.lines().filter_map(block_term).collect()
    }
}

/// `-- <término> ← <tabla>`: el comentario con el que empieza el `INSERT`
/// de un término.
fn block_term(line: &str) -> Option<&str> {
    let (term, _) = line.trim().strip_prefix("-- ")?.split_once(" ← ")?;
    (!term.is_empty() && !term.contains(' ')).then_some(term)
}

/// La tabla del servicio (el término) en la que falló el script, si el
/// error la dice: una FK, un NOT NULL, un CHECK...
pub fn failed_table(message: &str) -> Option<String> {
    static TABLE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"(?:on table|of relation|for relation) "([^"]+)""#)
            .expect("regex válida")
    });
    TABLE.captures(message).map(|c| c[1].to_owned())
}

/// Un recuento después de migrar.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CheckResult {
    pub term: String,
    pub legacy_table: String,
    pub legacy: Option<i64>,
    pub service: Option<i64>,
    /// Filas que se quitaron del servicio por no tener una referencia: el
    /// recuento cuadra si `legacy` = `service` + `dropped`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub dropped: i64,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// Una referencia con filas que no llevan a ninguna fila del servicio: se
/// migraron sin ella (o se quitaron, si se pidió).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OrphanResult {
    pub term: String,
    pub attribute: String,
    pub target: String,
    pub legacy_table: String,
    pub legacy_column: String,
    /// Filas legacy con la referencia a algo que no está.
    pub orphans: i64,
    /// `_key` de las primeras [`ORPHAN_SAMPLE`].
    #[serde(default)]
    pub keys: Vec<String>,
    /// El valor legacy de su referencia, por el mismo orden.
    #[serde(default)]
    pub refs: Vec<String>,
    /// Filas quitadas del servicio en esta migración (se pidió quitarlas).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Cómo fue una BD legacy.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DatabaseReport {
    pub database: String,
    /// Sin error y con todos los recuentos iguales.
    pub ok: bool,
    /// Tablas que dejó la copia.
    pub tables: i64,
    /// Avisos de `pg_restore` (acaba con error con una versión más nueva,
    /// extensiones...; lo que cuenta es lo que queda).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub warnings: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// El término en el que falló el script, si se sabe: se puede ignorar y
    /// volver a migrar sin él.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_term: Option<String>,
    /// Términos que no se migraron porque se pidió ignorarlos.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
    pub checks: Vec<CheckResult>,
    /// Referencias con filas que no llevan a nada (no cuentan para `ok`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub orphans: Vec<OrphanResult>,
    pub ms: i64,
}

/// El informe de una migración a un servicio.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub ok: bool,
    pub databases: Vec<DatabaseReport>,
}

/// Lo que se dice de una BD legacy sin copia con datos.
pub fn no_dump(db: &str) -> String {
    format!(
        "{db} no tiene copia con datos: guárdala con «Guardar copia con datos» en su conector \
         legacy o súbela como .dump de pg_dump (-Fc o -Ft) en Import"
    )
}

/// Los avisos de `pg_restore`, resumidos: las extensiones que no tiene la
/// base de datos del servicio (y lo que falla por ellas) en una línea, y
/// cuántos errores más hubo con el primero de ellos.
pub fn restore_warnings(stderr: &str) -> String {
    use std::collections::BTreeSet;
    static EXT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"extension "([^"]+)" (is not available|does not exist)"#)
            .expect("regex válida")
    });
    let mut extensions = BTreeSet::new();
    let mut others = Vec::new();
    let mut by_extension = 0;
    // Cada error de pg_restore empieza por "pg_restore: error:"; sus líneas
    // siguientes (DETAIL, HINT, Command was) van con él.
    for block in stderr
        .split("pg_restore: ")
        .filter(|b| !b.trim().is_empty())
    {
        let block = block.trim();
        if !block.starts_with("error:") && !block.starts_with("warning:") {
            continue;
        }
        let names: Vec<String> = EXT.captures_iter(block).map(|c| c[1].to_owned()).collect();
        if !names.is_empty() {
            extensions.extend(names);
            by_extension += 1;
        } else if !extensions.is_empty() && block.contains("does not exist") {
            // Un tipo de la extensión que falta, o lo que cuelga de una tabla
            // que no se creó por ella (índices, claves, filas).
            by_extension += 1;
        } else if !block.starts_with("warning: errors ignored on restore") {
            others.push(block.lines().next().unwrap_or_default().to_owned());
        }
    }
    let mut out = Vec::new();
    if !extensions.is_empty() {
        let list: Vec<&str> = extensions.iter().map(String::as_str).collect();
        out.push(format!(
            "la base de datos del servicio no tiene la extensión {} ({by_extension} errores): \
             no se cargan las tablas ni columnas que la usan",
            list.join(", ")
        ));
    }
    match others.as_slice() {
        [] => {}
        [one] => out.push(short(one, 300)),
        [first, rest @ ..] => out.push(format!(
            "{} errores más; el primero: {}",
            rest.len() + 1,
            short(first, 300)
        )),
    }
    out.join(". ")
}

/// Un error del script, con lo que hay que hacer si es que falta una tabla:
/// en el servicio (su código es anterior a sus reglas) o en la copia legacy.
pub fn script_error(message: &str) -> String {
    static MISSING: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"relation "([^"]+)" does not exist"#).expect("regex válida")
    });
    let Some(c) = MISSING.captures(message) else {
        return message.to_owned();
    };
    let table = &c[1];
    let hint = if table.starts_with("legacy") {
        format!(
            "la copia legacy no tiene la tabla {table}: vuelve a guardar la copia con datos o \
             revisa el enlace"
        )
    } else {
        format!(
            "el servicio no tiene la tabla {table}: su código es anterior a sus reglas. \
             Regenera su código (Code) y valida el proyecto antes de migrar"
        )
    };
    format!("{hint} ({message})")
}

/// Recorta un texto largo (la salida de pg_restore, un error de SQL).
pub fn short(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}

#[cfg(feature = "connect")]
pub use run::*;

#[cfg(feature = "connect")]
mod run {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use sqlx::Connection;

    use super::*;
    use crate::live::scrub;

    /// Cómo se llama a `pg_restore`.
    #[derive(Clone, Debug)]
    pub struct Restore {
        pub bin: String,
        pub timeout: Duration,
    }

    impl Default for Restore {
        fn default() -> Self {
            Self {
                bin: "pg_restore".into(),
                timeout: Duration::from_secs(1800),
            }
        }
    }

    async fn connect(url: &str) -> Result<sqlx::PgConnection, String> {
        sqlx::PgConnection::connect(url).await.map_err(|e| {
            format!(
                "no se pudo conectar a la base de datos del servicio: {}",
                scrub(&e.to_string(), url)
            )
        })
    }

    pub async fn schemas(conn: &mut sqlx::PgConnection) -> Result<Vec<String>, String> {
        sqlx::query_scalar(
            "SELECT nspname::text FROM pg_namespace \
             WHERE nspname NOT LIKE 'pg\\_%' AND nspname <> 'information_schema' ORDER BY 1",
        )
        .fetch_all(conn)
        .await
        .map_err(|e| e.to_string())
    }

    async fn exec(conn: &mut sqlx::PgConnection, stmt: String) -> Result<(), String> {
        sqlx::query(sqlx::AssertSqlSafe(stmt.clone()))
            .execute(conn)
            .await
            .map(|_| ())
            .map_err(|e| format!("{stmt}: {e}"))
    }

    /// Borra los esquemas en los que se lee la BD legacy `db`.
    pub async fn drop_legacy(conn: &mut sqlx::PgConnection, db: &str) -> Result<(), String> {
        for s in schemas(conn).await? {
            if is_legacy_schema(db, &s) {
                exec(conn, format!("DROP SCHEMA {} CASCADE", quote(&s))).await?;
            }
        }
        Ok(())
    }

    /// Los objetos que hay en `public` (tablas, vistas, secuencias,
    /// funciones, tipos); lo crea si no está.
    async fn public_objects(conn: &mut sqlx::PgConnection) -> Result<i64, String> {
        if !schemas(conn).await?.iter().any(|s| s == "public") {
            exec(conn, "CREATE SCHEMA public".into()).await?;
            return Ok(0);
        }
        sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM pg_class WHERE relnamespace = 'public'::regnamespace) \
                  + (SELECT count(*) FROM pg_proc WHERE pronamespace = 'public'::regnamespace) \
                  + (SELECT count(*) FROM pg_type WHERE typnamespace = 'public'::regnamespace \
                       AND typtype IN ('e', 'd', 'r', 'm') )",
        )
        .fetch_one(conn)
        .await
        .map_err(|e| e.to_string())
    }

    /// Carga la copia `dump` de la BD legacy `db` en la base de datos de
    /// `url` y la deja en los esquemas `legacy__<db>*`: (tablas, avisos).
    /// `public` tiene que estar vacío.
    pub async fn restore(
        url: &str,
        db: &str,
        dump: &Path,
        cfg: &Restore,
    ) -> Result<(i64, String), String> {
        let mut conn = connect(url).await?;
        drop_legacy(&mut conn, db).await?;
        let n = public_objects(&mut conn).await?;
        if n > 0 {
            return Err(format!(
                "el esquema public de la base de datos del servicio no está vacío ({n} objetos): \
                 la copia de {db} se carga ahí antes de pasarla a {}, así que no se migra para no \
                 mezclarla con lo que hay",
                legacy_schema(db, "public")
            ));
        }
        let before = schemas(&mut conn).await?;
        let mut cmd = tokio::process::Command::new(&cfg.bin);
        cmd.args(["--no-owner", "--no-privileges", "--dbname"])
            .arg(url)
            .arg(dump)
            .kill_on_drop(true);
        let output = match tokio::time::timeout(cfg.timeout, cmd.output()).await {
            Err(_) => {
                return Err(format!(
                    "pg_restore tardó más de {} s",
                    cfg.timeout.as_secs()
                ));
            }
            Ok(Err(e)) => return Err(format!("no se pudo ejecutar pg_restore: {e}")),
            Ok(Ok(o)) => o,
        };
        let warnings = if output.status.success() {
            String::new()
        } else {
            short(
                &restore_warnings(&scrub(&String::from_utf8_lossy(&output.stderr), url)),
                600,
            )
        };
        let after = schemas(&mut conn).await?;
        for stmt in renames(db, &before, &after) {
            exec(&mut conn, stmt).await?;
        }
        let names: Vec<String> = after
            .iter()
            .filter(|s| !before.contains(s) || s.as_str() == "public")
            .map(|s| legacy_schema(db, s))
            .collect();
        let tables: i64 =
            sqlx::query_scalar("SELECT count(*) FROM pg_tables WHERE schemaname = ANY($1)")
                .bind(&names)
                .fetch_one(&mut conn)
                .await
                .map_err(|e| e.to_string())?;
        Ok((tables, warnings))
    }

    /// El script y, si fue bien, las filas sin referencia que se pidió
    /// quitar, los recuentos y las referencias que no llevan a nada.
    pub async fn apply(
        url: &str,
        source: &Source,
    ) -> Result<(Vec<CheckResult>, Vec<OrphanResult>), String> {
        let mut conn = connect(url).await?;
        sqlx::raw_sql(sqlx::AssertSqlSafe(source.sql.clone()))
            .execute(&mut conn)
            .await
            .map_err(|e| script_error(&short(&scrub(&e.to_string(), url), 1000)))?;

        let mut orphans = Vec::new();
        let mut dropped: std::collections::BTreeMap<&str, i64> = Default::default();
        for rc in &source.refs {
            let mut r = OrphanResult {
                term: rc.term.clone(),
                attribute: rc.attribute.clone(),
                target: rc.target.clone(),
                legacy_table: rc.legacy_table.clone(),
                legacy_column: rc.legacy_column.clone(),
                ..Default::default()
            };
            if source.drop.contains(&rc.id()) {
                match sqlx::query(sqlx::AssertSqlSafe(rc.delete.clone()))
                    .execute(&mut conn)
                    .await
                {
                    Ok(done) => {
                        let n = done.rows_affected() as i64;
                        *dropped.entry(rc.term.as_str()).or_default() += n;
                        r.dropped = Some(n);
                    }
                    Err(e) => {
                        r.error = Some(format!(
                            "no se pudieron quitar: {}",
                            short(&e.to_string(), 500)
                        ));
                    }
                }
            }
            match sqlx::query_as::<_, (i64, Option<Vec<String>>, Option<Vec<String>>)>(
                sqlx::AssertSqlSafe(rc.query.clone()),
            )
            .fetch_one(&mut conn)
            .await
            {
                Ok((n, keys, refs)) => {
                    r.orphans = n;
                    r.keys = keys.unwrap_or_default();
                    r.refs = refs.unwrap_or_default();
                }
                Err(e) => r.error = Some(short(&e.to_string(), 500)),
            }
            if r.orphans > 0 || r.error.is_some() || r.dropped.is_some_and(|n| n > 0) {
                orphans.push(r);
            }
        }

        let mut out = Vec::new();
        for c in &source.checks {
            let mut r = CheckResult {
                term: c.term.clone(),
                legacy_table: c.legacy_table.clone(),
                dropped: dropped.get(c.term.as_str()).copied().unwrap_or_default(),
                ..Default::default()
            };
            match sqlx::query_as::<_, (i64, i64)>(sqlx::AssertSqlSafe(c.query.clone()))
                .fetch_one(&mut conn)
                .await
            {
                Ok((legacy, service)) => {
                    r.ok = legacy == service + r.dropped;
                    r.legacy = Some(legacy);
                    r.service = Some(service);
                }
                Err(e) => r.error = Some(short(&e.to_string(), 500)),
            }
            out.push(r);
        }
        Ok((out, orphans))
    }

    /// Migra cada BD legacy de `sources` (con su copia en `dumps`, por el
    /// mismo orden) a la base de datos de `url`, una tras otra. Una que falla
    /// (o que no tiene copia: su fichero no está) no para las demás.
    pub async fn migrate(
        url: &str,
        sources: &[(Source, std::path::PathBuf)],
        cfg: &Restore,
    ) -> Report {
        let mut report = Report {
            ok: !sources.is_empty(),
            databases: Vec::new(),
        };
        for (source, dump) in sources {
            let start = Instant::now();
            let mut r = DatabaseReport {
                database: source.database.clone(),
                skipped: source.skipped.clone(),
                ..Default::default()
            };
            let result = async {
                if source.database.is_empty() {
                    return Err("falta el nombre de la base de datos legacy".to_owned());
                }
                if !dump.is_file() {
                    return Err(no_dump(&source.database));
                }
                let (tables, warnings) = restore(url, &source.database, dump, cfg).await?;
                r.tables = tables;
                r.warnings = warnings;
                if tables == 0 {
                    return Err("la copia no dejó ninguna tabla".to_owned());
                }
                apply(url, source).await
            }
            .await;
            match result {
                Ok((checks, orphans)) => {
                    r.ok = checks.iter().all(|c| c.ok);
                    r.checks = checks;
                    r.orphans = orphans;
                }
                Err(e) => {
                    r.failed_term =
                        failed_table(&e).filter(|t| source.terms().contains(&t.as_str()));
                    r.error = Some(e);
                }
            }
            // En el servicio solo quedan sus tablas.
            if let Ok(mut conn) = connect(url).await
                && let Err(e) = drop_legacy(&mut conn, &source.database).await
            {
                let msg = format!("no se pudieron borrar los esquemas legacy: {e}");
                r.ok = false;
                r.error = Some(match r.error.take() {
                    Some(prev) => format!("{prev}; {msg}"),
                    None => msg,
                });
            }
            r.ms = start.elapsed().as_millis() as i64;
            report.ok &= r.ok;
            report.databases.push(r);
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_schema_per_database() {
        assert_eq!(legacy_schema("", "public"), "legacy");
        assert_eq!(legacy_schema("", "billing"), "legacy_billing");
        assert_eq!(legacy_schema("tienda", "public"), "legacy__tienda");
        assert_eq!(
            legacy_schema("tienda", "billing"),
            "legacy__tienda__billing"
        );
    }

    #[test]
    fn only_the_schemas_of_that_database() {
        assert!(is_legacy_schema("tienda", "legacy__tienda"));
        assert!(is_legacy_schema("tienda", "legacy__tienda__billing"));
        assert!(!is_legacy_schema("tienda", "legacy__tienda2"));
        assert!(!is_legacy_schema("tienda", "legacy__otra"));
        assert!(!is_legacy_schema("tienda", "tienda"));
        assert!(!is_legacy_schema("tienda", "public"));
    }

    #[test]
    fn renames_new_schemas_only() {
        let before = vec!["public".to_owned(), "pedidos".to_owned()];
        let after = vec![
            "public".to_owned(),
            "pedidos".to_owned(),
            "billing".to_owned(),
        ];
        assert_eq!(
            renames("tienda", &before, &after),
            vec![
                "ALTER SCHEMA public RENAME TO \"legacy__tienda\"",
                "CREATE SCHEMA public",
                "ALTER SCHEMA \"billing\" RENAME TO \"legacy__tienda__billing\"",
            ]
        );
    }

    #[test]
    fn pg_restore_warnings_in_one_line() {
        let stderr = "pg_restore: error: could not execute query: ERROR:  extension \"vector\" is not available\n\
DETAIL:  Could not open extension control file\n\
Command was: CREATE EXTENSION IF NOT EXISTS vector WITH SCHEMA public;\n\
pg_restore: error: could not execute query: ERROR:  extension \"vector\" does not exist\n\
Command was: COMMENT ON EXTENSION vector IS 'x';\n\
pg_restore: error: could not execute query: ERROR:  type \"public.vector\" does not exist\n\
Command was: CREATE TABLE public.docs (e public.vector(3));\n\
pg_restore: error: could not execute query: ERROR:  relation \"public.docs\" does not exist\n\
Command was: CREATE INDEX docs_e ON public.docs (e);\n\
pg_restore: warning: errors ignored on restore: 4\n";
        assert_eq!(
            restore_warnings(stderr),
            "la base de datos del servicio no tiene la extensión vector (4 errores): \
             no se cargan las tablas ni columnas que la usan"
        );
        let other =
            "pg_restore: error: could not execute query: ERROR:  role \"x\" does not exist\n";
        assert_eq!(
            restore_warnings(other),
            "error: could not execute query: ERROR:  role \"x\" does not exist"
        );
    }

    #[test]
    fn missing_table_says_what_to_do() {
        let e = script_error("relation \"auth.auth_user\" does not exist at line 1428");
        assert!(
            e.starts_with("el servicio no tiene la tabla auth.auth_user"),
            "{e}"
        );
        assert!(e.contains("Regenera su código"), "{e}");
        let e = script_error("relation \"legacy__maia.users\" does not exist");
        assert!(e.starts_with("la copia legacy no tiene"), "{e}");
        assert_eq!(script_error("syntax error"), "syntax error");
    }

    #[test]
    fn without_drops_the_term_block_and_its_check() {
        let sql = "-- Generado por myfactory.\nBEGIN;\n\n\
-- user ← public.users\nINSERT INTO \"auth\".\"user\" (\"_key\")\nSELECT l.\"id\"::text\nFROM \"legacy__maia\".\"users\" AS l\nON CONFLICT (\"_key\") DO NOTHING;\n\n\
-- personal_info ← public.personal_info\nINSERT INTO \"auth\".\"personal_info\" (\"_key\")\nSELECT l.\"id\"::text\nFROM \"legacy__maia\".\"personal_info\" AS l\nON CONFLICT (\"_key\") DO NOTHING;\n\nCOMMIT;\n";
        let check = |t: &str| Check {
            term: t.into(),
            legacy_table: format!("public.{t}"),
            query: "SELECT 1, 1".into(),
        };
        let s = Source {
            database: "maia".into(),
            sql: sql.into(),
            checks: vec![check("user"), check("personal_info")],
            skipped: vec![],
            refs: vec![],
            drop: vec![],
        };
        assert_eq!(s.terms(), vec!["user", "personal_info"]);
        let s = s.without(&["personal_info".into(), "nada".into()]);
        assert_eq!(s.terms(), vec!["user"]);
        assert!(!s.sql.contains("personal_info"), "{}", s.sql);
        assert!(s.sql.contains("INSERT INTO \"auth\".\"user\""));
        assert!(s.sql.trim_end().ends_with("COMMIT;"));
        assert_eq!(s.skipped, vec!["personal_info"]);
        assert_eq!(s.checks.len(), 1);
    }

    #[test]
    fn failed_table_from_the_error() {
        assert_eq!(
            failed_table(
                "error returned from database: insert or update on table \"personal_info\" \
                 violates foreign key constraint \"personal_info_auth_user_key_fkey\""
            )
            .as_deref(),
            Some("personal_info")
        );
        assert_eq!(
            failed_table("null value in column \"x\" of relation \"user\" violates not-null")
                .as_deref(),
            Some("user")
        );
        assert_eq!(failed_table("syntax error"), None);
    }

    #[test]
    fn report_round_trip() {
        let r = Report {
            ok: false,
            databases: vec![DatabaseReport {
                database: "tienda".into(),
                error: Some("x".into()),
                ..Default::default()
            }],
        };
        let text = serde_json::to_string(&r).unwrap();
        assert!(!text.contains("warnings"), "{text}");
        assert_eq!(serde_json::from_str::<Report>(&text).unwrap(), r);
    }
}
