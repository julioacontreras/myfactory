//! El reparto y el DDL por servicio con la tienda (`fixtures/shop.sql`).

use myfactory_dbschema::{
    Access, Confidence, ModuleUsage, Status, check, cross_fks, ddl_for, dependency_order, parse,
    split,
};

fn shop() -> myfactory_dbschema::Schema {
    parse(
        &std::fs::read_to_string(format!(
            "{}/tests/fixtures/shop.sql",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap(),
    )
    .schema
}

fn acc(entity: &str, op: &str, n: u32) -> Access {
    Access {
        entity: entity.into(),
        operation: op.into(),
        count: n,
        example: String::new(),
    }
}

fn usage() -> Vec<ModuleUsage> {
    vec![
        ModuleUsage {
            module: "pedidos".into(),
            accesses: vec![
                acc("App\\Models\\Order", "write", 4),
                acc("orders", "read", 2),
                acc("customers", "read", 1),
                acc("audit_log", "write", 1),
                acc("Invoice", "write", 1),
            ],
        },
        ModuleUsage {
            module: "clientes".into(),
            accesses: vec![acc("Customer", "write", 3), acc("AuditLog", "write", 5)],
        },
    ]
}

#[test]
fn proposes_owners() {
    let s = shop();
    let sp = split(&s, &usage());
    let t = |id: &str| sp.tables.iter().find(|t| t.table == id).unwrap().clone();

    let orders = t("public.orders");
    assert_eq!(orders.owner.as_deref(), Some("pedidos"));
    assert_eq!(orders.status, Status::Owned);
    assert_eq!(orders.confidence, Confidence::High);
    assert_eq!(orders.usage["pedidos"].writes, 4);
    assert_eq!(orders.usage["pedidos"].reads, 2);

    // La escribe clientes y la lee pedidos.
    let customers = t("public.customers");
    assert_eq!(customers.owner.as_deref(), Some("clientes"));
    assert_eq!(customers.confidence, Confidence::Medium);
    assert!(customers.reason.contains("pedidos"), "{}", customers.reason);

    // La escriben los dos: conflicto, propone al que más escribe.
    let audit = t("public.audit_log");
    assert_eq!(audit.status, Status::Shared);
    assert_eq!(audit.owner.as_deref(), Some("clientes"));

    // Nadie las toca: order_lines va con orders por su FK, y products con
    // order_lines (en la vuelta siguiente).
    let lines = t("public.order_lines");
    assert_eq!(lines.status, Status::Inherited);
    assert_eq!(lines.owner.as_deref(), Some("pedidos"));
    let products = t("public.products");
    assert_eq!(products.status, Status::Inherited);
    assert_eq!(products.owner.as_deref(), Some("pedidos"));

    // orders → customers cruza de pedidos a clientes.
    assert_eq!(sp.cross_fks.len(), 1);
    let x = &sp.cross_fks[0];
    assert_eq!(
        (x.table.as_str(), x.ref_table.as_str()),
        ("public.orders", "public.customers")
    );
    assert_eq!(
        (x.from_module.as_str(), x.to_module.as_str()),
        ("pedidos", "clientes")
    );

    assert_eq!(sp.unmatched, ["pedidos: Invoice"]);
    assert_eq!(sp.modules(), ["clientes", "pedidos"]);
    assert!(check(&s, &sp, &["clientes".into(), "pedidos".into()]).is_empty());
}

#[test]
fn nothing_used_stays_unowned() {
    let s = shop();
    let sp = split(&s, &[]);
    assert!(
        sp.tables
            .iter()
            .all(|t| t.status == Status::Unowned && t.owner.is_none())
    );
    assert!(sp.cross_fks.is_empty());
}

#[test]
fn checks_a_saved_split() {
    let s = shop();
    let mut sp = split(&s, &usage());
    sp.tables.retain(|t| t.table != "public.products");
    sp.tables[0].owner = Some("facturas".into());
    let problems = check(&s, &sp, &["clientes".into(), "pedidos".into()]);
    assert!(
        problems
            .iter()
            .any(|p| p.contains("public.products: missing")),
        "{problems:?}"
    );
    assert!(
        problems.iter().any(|p| p.contains("facturas does not exist")),
        "{problems:?}"
    );
}

#[test]
fn order_and_ddl_per_service() {
    let s = shop();
    let mut sp = split(&s, &usage());
    // La persona decide: el log, de pedidos.
    for t in &mut sp.tables {
        if t.table == "public.audit_log" {
            t.owner = Some("pedidos".into());
            t.status = Status::Manual;
        }
    }
    sp.cross_fks = cross_fks(&s, &sp);

    let all = dependency_order(&s, s.tables.iter());
    let pos = |t: &str| all.iter().position(|x| x == t).unwrap();
    assert!(pos("public.customers") < pos("public.orders"));
    assert!(pos("public.orders") < pos("public.order_lines"));
    assert!(pos("public.products") < pos("public.order_lines"));

    let pedidos = ddl_for(&s, &sp, "pedidos");
    assert!(
        pedidos.contains(
            "CREATE TYPE public.order_status AS ENUM ('draft', 'confirmed', 'cancelled');"
        ),
        "{pedidos}"
    );
    assert!(
        pedidos.contains("CREATE TABLE public.orders ("),
        "{pedidos}"
    );
    assert!(
        pedidos.contains("CREATE TABLE public.audit_log ("),
        "{pedidos}"
    );
    assert!(
        !pedidos.contains("CREATE TABLE public.customers"),
        "{pedidos}"
    );
    // La FK a customers (de clientes) queda como comentario.
    assert!(
        pedidos.contains("antes FK a public.customers (servicio clientes)"),
        "{pedidos}"
    );
    assert!(
        !pedidos.contains("REFERENCES public.customers"),
        "{pedidos}"
    );
    // Las de dentro, como restricciones, con su ON DELETE.
    assert!(
        pedidos.contains("FOREIGN KEY (order_id) REFERENCES public.orders (id) ON DELETE CASCADE"),
        "{pedidos}"
    );
    assert!(
        pedidos
            .contains("FOREIGN KEY (sku, warehouse) REFERENCES public.products (sku, warehouse)"),
        "{pedidos}"
    );
    assert!(
        pedidos.find("CREATE TABLE public.orders").unwrap()
            < pedidos.find("CREATE TABLE public.order_lines").unwrap()
    );
    assert!(
        pedidos.contains("CREATE INDEX orders_customer_idx ON public.orders (customer_id);"),
        "{pedidos}"
    );

    let clientes = ddl_for(&s, &sp, "clientes");
    assert!(
        clientes.contains("CREATE TABLE public.customers ("),
        "{clientes}"
    );
    assert!(
        clientes.contains("GENERATED ALWAYS AS IDENTITY") || clientes.contains("id BIGINT"),
        "{clientes}"
    );
    assert!(
        clientes.contains(
            "CREATE UNIQUE INDEX customers_lower_email ON public.customers (lower(email));"
        ),
        "{clientes}"
    );
    assert!(!clientes.contains("order_status"), "{clientes}");
}

/// El DDL de cada servicio se puede ejecutar en un Postgres de verdad
/// (`TEST_DATABASE_URL`, una base de datos vacía de pruebas).
#[test]
fn ddl_runs_in_postgres() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("sin TEST_DATABASE_URL: no se ejecuta");
        return;
    };
    let s = shop();
    let sp = split(&s, &usage());
    for m in sp.modules() {
        let ddl = ddl_for(&s, &sp, &m);
        let schema = format!("mfdb_{m}");
        let script = format!(
            "DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema}; SET search_path = {schema}; {}",
            ddl.replace("public.", &format!("{schema}."))
        );
        let out = std::process::Command::new("psql")
            .args([url.as_str(), "-v", "ON_ERROR_STOP=1", "-q", "-c", &script])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{m}:\n{ddl}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// Modelos de Prisma con `@@map` y un prefijo: `MfaAuditEvent` es
/// `auth_mfa_audit_events`. Si el sufijo es ambiguo, no se adivina.
#[test]
fn matches_mapped_models_by_suffix() {
    let s = parse(
        "CREATE TABLE auth_users (id text PRIMARY KEY);
         CREATE TABLE auth_mfa_audit_events (id text PRIMARY KEY);
         CREATE TABLE billing_events (id text PRIMARY KEY);
         CREATE TABLE audit_events (id text PRIMARY KEY);",
    )
    .schema;
    let sp = split(
        &s,
        &[ModuleUsage {
            module: "auth".into(),
            accesses: vec![
                acc("mfaAuditEvent", "write", 1),
                acc("user", "write", 1),
                acc("event", "write", 1),
            ],
        }],
    );
    let owner = |t: &str| {
        sp.tables
            .iter()
            .find(|x| x.table == t)
            .unwrap()
            .owner
            .clone()
    };
    assert_eq!(
        owner("public.auth_mfa_audit_events").as_deref(),
        Some("auth")
    );
    assert_eq!(owner("public.auth_users").as_deref(), Some("auth"));
    // `event` acaba en tres tablas: queda sin cruzar.
    assert_eq!(owner("public.billing_events"), None);
    assert_eq!(sp.unmatched, ["auth: event"]);
}
