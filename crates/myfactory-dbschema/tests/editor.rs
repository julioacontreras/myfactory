//! El editor visual del schema: el `schema.sql` regenerado, los renombres y
//! la validación.

use myfactory_dbschema::{
    Column, ColumnRename, ForeignKey, Index, Level, Rename, Renames, editor_ddl, parse, plan,
    validate,
};

const SHOP: &str = include_str!("fixtures/shop.sql");
const MYFACTORY: &str = include_str!("fixtures/myfactory.sql");

const BASE: &str = "
CREATE TYPE public.estado AS ENUM ('nuevo', 'pagado');
CREATE SEQUENCE public.folio_seq;
CREATE TABLE public.customers (
    id bigint NOT NULL,
    email text NOT NULL,
    legacy_code text
);
ALTER TABLE ONLY public.customers ADD CONSTRAINT customers_pkey PRIMARY KEY (id);
CREATE TABLE public.orders (
    id bigint NOT NULL,
    customer_id bigint NOT NULL,
    starts_at timestamp with time zone,
    estado public.estado DEFAULT 'nuevo'::public.estado NOT NULL
);
ALTER TABLE ONLY public.orders ADD CONSTRAINT orders_pkey PRIMARY KEY (id);
ALTER TABLE ONLY public.orders
    ADD CONSTRAINT orders_customer_id_fkey FOREIGN KEY (customer_id) REFERENCES public.customers(id) ON DELETE CASCADE;
CREATE INDEX orders_by_date ON public.orders USING btree (customer_id, starts_at DESC);
COMMENT ON TABLE public.orders IS 'Pedidos';
COMMENT ON COLUMN public.orders.estado IS 'En qué paso va';
CREATE VIEW public.recent_orders AS SELECT id, starts_at FROM public.orders;
";

/// El `schema.sql` regenerado vuelve a dar el mismo schema.
fn round_trip(sql: &str) {
    let s = parse(sql).schema;
    let ddl = editor_ddl(&s, sql);
    let back = parse(&ddl).schema;
    assert_eq!(s.tables.len(), back.tables.len(), "{ddl}");
    for (a, b) in s.tables.iter().zip(&back.tables) {
        assert_eq!(a, b, "{ddl}");
    }
    assert_eq!(s, back, "{ddl}");
}

#[test]
fn round_trip_base() {
    round_trip(BASE);
}

#[test]
fn round_trip_shop() {
    round_trip(SHOP);
}

#[test]
fn round_trip_myfactory() {
    round_trip(MYFACTORY);
}

#[test]
fn keeps_what_the_model_does_not_have() {
    let s = parse(BASE).schema;
    let ddl = editor_ddl(&s, BASE);
    let seq = ddl.find("CREATE SEQUENCE public.folio_seq").expect(&ddl);
    let table = ddl.find("CREATE TABLE public.orders").expect(&ddl);
    let view = ddl.find("CREATE VIEW public.recent_orders").expect(&ddl);
    assert!(seq < table && table < view, "{ddl}");
    assert!(
        ddl.contains("COMMENT ON TABLE public.orders IS 'Pedidos';"),
        "{ddl}"
    );
    assert!(ddl.contains("(customer_id, starts_at DESC)"), "{ddl}");
}

#[test]
fn no_changes() {
    let s = parse(BASE).schema;
    let p = plan("shop", &s, &s, &Renames::default());
    assert!(p.empty, "{}", p.migration_sql);
    assert!(!p.destructive);
    assert!(p.issues.is_empty(), "{:?}", p.issues);
}

#[test]
fn renaming_a_column_keeps_its_data() {
    let from = parse(BASE).schema;
    let mut to = from.clone();
    let orders = to.tables.iter_mut().find(|t| t.name == "orders").unwrap();
    orders
        .columns
        .iter_mut()
        .find(|c| c.name == "starts_at")
        .unwrap()
        .name = "placed_at".into();
    orders.indexes[0].columns = vec!["customer_id".into(), "placed_at DESC".into()];
    let renames = Renames {
        columns: vec![ColumnRename {
            table: "public.orders".into(),
            from: "starts_at".into(),
            to: "placed_at".into(),
        }],
        ..Default::default()
    };
    let p = plan("shop", &from, &to, &renames);
    let sql = &p.migration_sql;
    assert!(
        sql.contains("ALTER TABLE public.orders RENAME COLUMN starts_at TO placed_at;"),
        "{sql}"
    );
    assert!(!sql.contains("DROP COLUMN"), "{sql}");
    assert!(!sql.contains("ADD COLUMN"), "{sql}");
    assert!(!sql.contains("CREATE INDEX"), "{sql}");
    assert!(!p.destructive);

    // Sin el renombre, se ve como quitar y añadir.
    let p = plan("shop", &from, &to, &Renames::default());
    assert!(
        p.migration_sql
            .contains("-- ALTER TABLE public.orders DROP COLUMN starts_at;")
    );
    assert!(p.destructive);
}

#[test]
fn renaming_a_table_and_an_enum() {
    let from = parse(BASE).schema;
    let mut to = from.clone();
    to.tables
        .iter_mut()
        .find(|t| t.name == "customers")
        .unwrap()
        .name = "clientes".into();
    to.tables
        .iter_mut()
        .find(|t| t.name == "orders")
        .unwrap()
        .foreign_keys[0]
        .ref_table = "public.clientes".into();
    to.enums[0].name = "order_state".into();
    to.tables
        .iter_mut()
        .find(|t| t.name == "orders")
        .unwrap()
        .columns
        .iter_mut()
        .find(|c| c.name == "estado")
        .unwrap()
        .data_type = "public.order_state".into();
    to.tables.sort_by_key(|t| t.id());
    let renames = Renames {
        tables: vec![Rename {
            from: "public.customers".into(),
            to: "public.clientes".into(),
        }],
        enums: vec![Rename {
            from: "public.estado".into(),
            to: "public.order_state".into(),
        }],
        ..Default::default()
    };
    let p = plan("shop", &from, &to, &renames);
    let sql = &p.migration_sql;
    assert!(
        sql.contains("ALTER TABLE public.customers RENAME TO clientes;"),
        "{sql}"
    );
    assert!(
        sql.contains("ALTER TYPE public.estado RENAME TO order_state;"),
        "{sql}"
    );
    assert!(!sql.contains("DROP"), "{sql}");
    assert!(!sql.contains("CREATE TABLE"), "{sql}");
    assert!(!sql.contains("TYPE public.order_state USING"), "{sql}");
    assert!(p.diff.is_empty(), "{:?}", p.diff);
}

#[test]
fn new_table_fk_index_and_comments() {
    let from = parse(BASE).schema;
    let mut to = from.clone();
    let mut t = myfactory_dbschema::Table {
        schema: "public".into(),
        name: "payments".into(),
        columns: vec![
            Column {
                name: "id".into(),
                data_type: "uuid".into(),
                nullable: false,
                default: Some("gen_random_uuid()".into()),
                comment: None,
            },
            Column {
                name: "order_id".into(),
                data_type: "bigint".into(),
                nullable: false,
                default: None,
                comment: Some("El pedido".into()),
            },
        ],
        primary_key: vec!["id".into()],
        ..Default::default()
    };
    t.foreign_keys.push(ForeignKey {
        name: None,
        columns: vec!["order_id".into()],
        ref_table: "public.orders".into(),
        ref_columns: vec![],
        on_delete: Some("RESTRICT".into()),
    });
    t.indexes.push(Index {
        name: Some("payments_order".into()),
        columns: vec!["order_id".into()],
        unique: false,
    });
    to.tables.push(t);
    to.tables.sort_by_key(|t| t.id());
    to.tables
        .iter_mut()
        .find(|t| t.name == "orders")
        .unwrap()
        .comment = Some("Pedidos de la tienda".into());
    let p = plan("shop", &from, &to, &Renames::default());
    let sql = &p.migration_sql;
    assert!(p.issues.is_empty(), "{:?}", p.issues);
    assert!(sql.contains("CREATE TABLE public.payments"), "{sql}");
    assert!(
        sql.contains("REFERENCES public.orders ON DELETE RESTRICT"),
        "{sql}"
    );
    assert!(
        sql.contains("CREATE INDEX payments_order ON public.payments (order_id);"),
        "{sql}"
    );
    assert!(
        sql.contains("COMMENT ON COLUMN public.payments.order_id IS 'El pedido';"),
        "{sql}"
    );
    assert!(
        sql.contains("COMMENT ON TABLE public.orders IS 'Pedidos de la tienda';"),
        "{sql}"
    );
    assert!(!p.destructive);

    // Y lo guardado vuelve a dar lo editado.
    // (el parser escribe los tipos en mayúsculas: `uuid` → `UUID`).
    let back = parse(&editor_ddl(&to, BASE)).schema;
    assert!(myfactory_dbschema::diff(&back, &to).is_empty());
    assert!(plan("shop", &back, &to, &Renames::default()).empty);
}

#[test]
fn validate_finds_each_problem() {
    let mut s = parse(BASE).schema;
    let orders = s.tables.iter_mut().find(|t| t.name == "orders").unwrap();
    orders.columns.push(Column {
        name: "id".into(),
        data_type: "int".into(),
        ..Default::default()
    });
    orders.primary_key = vec!["nope".into()];
    orders.indexes.push(Index {
        name: Some("orders_by_date".into()),
        columns: vec!["ghost DESC".into()],
        unique: false,
    });
    orders.foreign_keys.push(ForeignKey {
        columns: vec!["customer_id".into()],
        ref_table: "public.nowhere".into(),
        ..Default::default()
    });
    orders.foreign_keys.push(ForeignKey {
        columns: vec!["customer_id".into(), "id".into()],
        ref_table: "public.customers".into(),
        ..Default::default()
    });
    let issues = validate(&s);
    let has =
        |needle: &str| {
            assert!(
                issues.iter().any(|i| i.level == Level::Error
                    && format!("{}: {}", i.at, i.message).contains(needle)),
                "falta «{needle}» en {issues:#?}"
            )
        };
    has("public.orders.id: there are two columns");
    has("primary key: column nope does not exist");
    has("orders_by_date: column ghost does not exist");
    has("there are two indexes named orders_by_date");
    has("table public.nowhere does not exist");
    has("has 2 columns and points to 1");
}

#[test]
fn dropping_a_table_warns_about_views_and_enum_users_fail() {
    let from = parse(BASE).schema;
    let mut to = from.clone();
    to.enums.clear();
    let p = plan("shop", &from, &to, &Renames::default());
    assert!(
        p.issues
            .iter()
            .any(|i| i.level == Level::Error && i.message.contains("uses the enum public.estado")),
        "{:?}",
        p.issues
    );

    let mut to = from.clone();
    to.tables.retain(|t| t.name != "orders");
    let p = plan("shop", &from, &to, &Renames::default());
    assert!(p.destructive);
    assert!(
        p.migration_sql.contains("-- DROP TABLE public.orders;"),
        "{}",
        p.migration_sql
    );
    assert!(
        p.issues
            .iter()
            .any(|i| i.level == Level::Warning && i.at == "public.recent_orders"),
        "{:?}",
        p.issues
    );
}

/// Con `psql` y `TEST_PSQL_URL`: el `schema.sql` regenerado se carga, y la
/// migración con renombres se aplica sobre el de antes.
#[test]
fn editor_sql_applies() {
    let Ok(url) = std::env::var("TEST_PSQL_URL") else {
        return;
    };
    let from = parse(BASE).schema;
    let mut to = from.clone();
    to.tables
        .iter_mut()
        .find(|t| t.name == "orders")
        .unwrap()
        .columns
        .iter_mut()
        .find(|c| c.name == "starts_at")
        .unwrap()
        .name = "placed_at".into();
    to.tables
        .iter_mut()
        .find(|t| t.name == "orders")
        .unwrap()
        .indexes[0]
        .columns = vec!["customer_id".into(), "placed_at DESC".into()];
    let renames = Renames {
        columns: vec![ColumnRename {
            table: "public.orders".into(),
            from: "starts_at".into(),
            to: "placed_at".into(),
        }],
        ..Default::default()
    };
    let p = plan("shop", &from, &to, &renames);
    let reset = "DROP SCHEMA public CASCADE; CREATE SCHEMA public;";
    for script in [
        format!("{reset}\n{}", editor_ddl(&from, BASE)),
        format!("{reset}\n{BASE}\n{}", p.migration_sql),
    ] {
        let out = std::process::Command::new("psql")
            .args([&url, "-v", "ON_ERROR_STOP=1", "-q", "-c", &script])
            .output()
            .expect("psql");
        assert!(
            out.status.success(),
            "{}\n{script}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
