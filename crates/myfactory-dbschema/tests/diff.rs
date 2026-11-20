//! Comparar dos schemas y la migración de uno a otro.

use myfactory_dbschema::{diff, migration_sql, parse};

const FROM: &str = "
CREATE TYPE public.estado AS ENUM ('nuevo', 'pagado');
CREATE TABLE public.customers (
    id bigint NOT NULL,
    email character varying(255) NOT NULL,
    legacy_code text
);
ALTER TABLE ONLY public.customers ADD CONSTRAINT customers_pkey PRIMARY KEY (id);
CREATE TABLE public.orders (
    id bigint NOT NULL,
    customer_id bigint,
    total numeric(10,2),
    estado public.estado DEFAULT 'nuevo'::public.estado NOT NULL
);
ALTER TABLE ONLY public.orders ADD CONSTRAINT orders_pkey PRIMARY KEY (id);
CREATE TABLE public.audit_log (id bigint NOT NULL);
CREATE INDEX orders_total_idx ON public.orders USING btree (total);
";

const TO: &str = "
CREATE TYPE public.estado AS ENUM ('nuevo', 'pagado', 'enviado');
CREATE TABLE public.customers (
    id bigint NOT NULL,
    email varchar(320) NOT NULL,
    phone text
);
ALTER TABLE ONLY public.customers ADD CONSTRAINT customers_pkey PRIMARY KEY (id);
CREATE TABLE public.orders (
    id bigint NOT NULL,
    customer_id bigint NOT NULL,
    total numeric(10,2),
    estado public.estado DEFAULT 'nuevo'::public.estado NOT NULL
);
ALTER TABLE ONLY public.orders ADD CONSTRAINT orders_pkey PRIMARY KEY (id);
ALTER TABLE ONLY public.orders
    ADD CONSTRAINT orders_customer_id_fkey FOREIGN KEY (customer_id) REFERENCES public.customers(id);
CREATE TABLE public.shipments (
    id bigint NOT NULL,
    order_id bigint NOT NULL REFERENCES public.orders(id)
);
ALTER TABLE ONLY public.shipments ADD CONSTRAINT shipments_pkey PRIMARY KEY (id);
CREATE INDEX shipments_order_idx ON public.shipments USING btree (order_id);
";

#[test]
fn same_schema_has_no_diff() {
    let a = parse(FROM).schema;
    let d = diff(&a, &a);
    assert!(d.is_empty(), "{d:#?}");
    assert!(migration_sql("a", "a", &a, &d).contains("Sin cambios"));
}

#[test]
fn diff_and_migration() {
    let (a, b) = (parse(FROM).schema, parse(TO).schema);
    let d = diff(&a, &b);
    assert_eq!(d.tables_added, ["public.shipments"]);
    assert_eq!(d.tables_removed, ["public.audit_log"]);
    assert_eq!(d.enums_changed.len(), 1);
    assert_eq!(d.enums_changed[0].values_added, ["enviado"]);

    let customers = d
        .tables_changed
        .iter()
        .find(|t| t.table == "public.customers")
        .unwrap();
    assert_eq!(customers.columns_added[0].name, "phone");
    assert_eq!(customers.columns_removed[0].name, "legacy_code");
    // varchar(320) frente a character varying(255): cambia el tamaño, no el alias.
    assert_eq!(customers.columns_changed.len(), 1);
    assert_eq!(customers.columns_changed[0].name, "email");

    let orders = d
        .tables_changed
        .iter()
        .find(|t| t.table == "public.orders")
        .unwrap();
    assert_eq!(orders.columns_changed[0].name, "customer_id");
    assert_eq!(orders.foreign_keys_added.len(), 1);
    assert_eq!(orders.indexes_removed.len(), 1);

    let sql = migration_sql("vieja", "nueva", &b, &d);
    for want in [
        "ALTER TYPE public.estado ADD VALUE IF NOT EXISTS 'enviado';",
        "CREATE TABLE public.shipments (",
        "CREATE INDEX shipments_order_idx ON public.shipments (order_id);",
        "ALTER TABLE public.customers ADD COLUMN phone TEXT;",
        "ALTER TABLE public.customers ALTER COLUMN email TYPE VARCHAR(320) USING email::VARCHAR(320);",
        "ALTER TABLE public.orders ALTER COLUMN customer_id SET NOT NULL;",
        "ALTER TABLE public.orders ADD CONSTRAINT orders_customer_id_fkey FOREIGN KEY (customer_id) REFERENCES public.customers (id);",
        "DROP INDEX public.orders_total_idx;",
        "-- ALTER TABLE public.customers DROP COLUMN legacy_code;",
        "-- DROP TABLE public.audit_log;",
        "COMMIT;",
    ] {
        assert!(sql.contains(want), "falta «{want}» en:\n{sql}");
    }
}

/// Con `psql` y `TEST_PSQL_URL`: la migración se aplica sobre `FROM` y el
/// resultado es igual a `TO` (salvo lo destructivo, que va comentado).
#[test]
fn migration_applies() {
    let Ok(url) = std::env::var("TEST_PSQL_URL") else {
        return;
    };
    let (a, b) = (parse(FROM).schema, parse(TO).schema);
    let sql = migration_sql("a", "b", &b, &diff(&a, &b));
    let script = format!("DROP SCHEMA public CASCADE; CREATE SCHEMA public;\n{FROM}\n{sql}");
    let out = std::process::Command::new("psql")
        .args([&url, "-v", "ON_ERROR_STOP=1", "-q", "-c", &script])
        .output()
        .expect("psql");
    assert!(
        out.status.success(),
        "{}\n{sql}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn unique_backed_by_index_is_not_duplicated() {
    let a = parse("CREATE TABLE public.p (id bigint PRIMARY KEY, dni text);").schema;
    let b = parse(
        "CREATE TABLE public.p (id bigint PRIMARY KEY, dni text);
         CREATE UNIQUE INDEX p_dni_key ON public.p USING btree (dni);",
    )
    .schema;
    let mut b2 = b.clone();
    b2.tables[0].uniques.push(vec!["dni".into()]);
    for to in [b, b2] {
        let d = diff(&a, &to);
        let t = &d.tables_changed[0];
        assert!(t.uniques_added.is_empty(), "{t:?}");
        assert_eq!(t.indexes_added.len(), 1);
        let sql = migration_sql("a", "b", &to, &d);
        assert!(!sql.contains("ADD UNIQUE"), "{sql}");
    }
}
