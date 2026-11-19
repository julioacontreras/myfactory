//! El parser con un DDL a mano (lo difícil) y con un `pg_dump --schema-only`
//! real (el de MyFactory).

use myfactory_dbschema::{Schema, parse};

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

#[test]
fn shop_ddl() {
    let p = parse(&fixture("shop.sql"));
    let s = &p.schema;
    let ids: Vec<String> = s.tables.iter().map(|t| t.id()).collect();
    assert_eq!(
        ids,
        [
            "public.audit_log",
            "public.customers",
            "public.order_lines",
            "public.orders",
            "public.products"
        ]
    );
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);

    let customers = s.table("public.customers").unwrap();
    assert_eq!(customers.primary_key, ["id"]);
    assert!(!customers.column("id").unwrap().nullable);
    assert!(customers.uniques.contains(&vec!["email".to_owned()]));
    assert_eq!(
        customers.column("email").unwrap().data_type,
        "CHARACTER VARYING(255)"
    );

    let products = s.table("public.products").unwrap();
    assert_eq!(products.primary_key, ["sku", "warehouse"]);
    assert_eq!(products.checks.len(), 1);

    let orders = s.table("public.orders").unwrap();
    assert_eq!(orders.primary_key, ["id"]);
    assert_eq!(orders.foreign_keys.len(), 1);
    assert_eq!(orders.foreign_keys[0].ref_table, "public.customers");
    assert_eq!(orders.foreign_keys[0].on_delete.as_deref(), Some("CASCADE"));
    assert_eq!(orders.comment.as_deref(), Some("Pedidos de los clientes"));
    assert_eq!(
        orders.column("total").unwrap().comment.as_deref(),
        Some("Con impuestos")
    );
    assert_eq!(orders.indexes[0].columns, ["customer_id"]);

    let lines = s.table("public.order_lines").unwrap();
    assert_eq!(lines.primary_key, ["order_id", "pos"]);
    let to_products = lines
        .foreign_keys
        .iter()
        .find(|f| f.ref_table == "public.products")
        .unwrap();
    assert_eq!(to_products.columns, ["sku", "warehouse"]);
    assert_eq!(to_products.ref_columns, ["sku", "warehouse"]);

    assert_eq!(s.enums[0].values, ["draft", "confirmed", "cancelled"]);
    assert_eq!(s.views[0].name, "customer_totals");
    assert_eq!(s.views[0].reads, ["public.customers", "public.orders"]);

    // Lo que no se modela se cuenta, con un ejemplo.
    let kinds: Vec<&str> = p.ignored.iter().map(|i| i.kind.as_str()).collect();
    for k in [
        "SET",
        "CREATE FUNCTION",
        "CREATE TRIGGER",
        "GRANT",
        "ALTER TABLE OWNER TO",
    ] {
        assert!(kinds.contains(&k), "{k} en {kinds:?}");
    }
    // Y vuelve igual por JSON.
    let json = serde_json::to_string(s).unwrap();
    let back: Schema = serde_json::from_str(&json).unwrap();
    assert_eq!(&back, s);
}

#[test]
fn real_pg_dump() {
    let p = parse(&fixture("myfactory.sql"));
    let s = &p.schema;
    assert_eq!(
        s.tables.len(),
        26,
        "{:?}",
        s.tables.iter().map(|t| t.id()).collect::<Vec<_>>()
    );
    let fks: usize = s.tables.iter().map(|t| t.foreign_keys.len()).sum();
    assert_eq!(fks, 8);
    // Todas con PK salvo una, que usa un índice único.
    let no_pk: Vec<String> = s
        .tables
        .iter()
        .filter(|t| t.primary_key.is_empty())
        .map(|t| t.id())
        .collect();
    assert_eq!(no_pk, ["memory.project_values"]);
    assert!(!s.table("memory.project_values").unwrap().uniques.is_empty());
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
    let facts = s.table("analyzer.facts").unwrap();
    assert_eq!(facts.primary_key, ["analysis_id", "part_path"]);
    assert_eq!(facts.foreign_keys[0].ref_table, "analyzer.analyses");
    // Nada importante sin entender.
    let unparsed: Vec<_> = p.ignored.iter().filter(|i| i.unparsed).collect();
    println!("{:#?}", p.ignored);
    assert!(
        unparsed
            .iter()
            .all(|i| !i.kind.starts_with("CREATE TABLE") && !i.kind.starts_with("ALTER TABLE")),
        "{unparsed:#?}"
    );
}

#[test]
fn identity_added_by_pg_dump() {
    let p = parse(&fixture("myfactory.sql"));
    let c = p
        .schema
        .table("logs.log_lines")
        .unwrap()
        .column("id")
        .unwrap()
        .clone();
    assert!(!c.nullable);
    assert_eq!(c.default.as_deref(), Some("GENERATED ALWAYS AS IDENTITY"));
}

/// Lo que se renderiza se vuelve a leer igual (para guardar como schema.sql
/// lo que sale de otra fuente).
#[test]
fn schema_ddl_round_trips() {
    for f in ["shop.sql", "myfactory.sql"] {
        let s = parse(&fixture(f)).schema;
        let text = myfactory_dbschema::schema_ddl(&s, f);
        let again = parse(&text);
        assert!(again.warnings.is_empty(), "{f}: {:?}", again.warnings);
        let ids = |x: &Schema| x.tables.iter().map(|t| t.id()).collect::<Vec<_>>();
        assert_eq!(ids(&again.schema), ids(&s), "{f}");
        for t in &s.tables {
            let b = again.schema.table(&t.id()).unwrap();
            assert_eq!(b.primary_key, t.primary_key, "{f} {}", t.id());
            assert_eq!(b.foreign_keys.len(), t.foreign_keys.len(), "{f} {}", t.id());
            let cols = |x: &myfactory_dbschema::Table| {
                x.columns
                    .iter()
                    .map(|c| (c.name.clone(), c.nullable))
                    .collect::<Vec<_>>()
            };
            assert_eq!(cols(b), cols(t), "{f} {}", t.id());
        }
        assert_eq!(again.schema.enums.len(), s.enums.len(), "{f}");
    }
}

/// Una serie de migraciones: se aplican en orden (crear, cambiar, renombrar,
/// borrar), como las escribe Prisma o Flyway.
#[test]
fn replays_migrations_in_order() {
    let sql = r#"
CREATE TYPE "Status" AS ENUM ('A', 'B');
CREATE TABLE "users" ("id" TEXT NOT NULL, "mail" TEXT, "old" INTEGER, CONSTRAINT "users_pkey" PRIMARY KEY ("id"));
CREATE TABLE "posts" ("id" SERIAL NOT NULL, "user_id" TEXT NOT NULL, "status" "Status" NOT NULL, CONSTRAINT "posts_pkey" PRIMARY KEY ("id"));
ALTER TABLE "posts" ADD CONSTRAINT "posts_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE ON UPDATE CASCADE;
CREATE UNIQUE INDEX "users_mail_key" ON "users"("mail");
CREATE TABLE "tmp" ("id" INTEGER PRIMARY KEY);
-- migración 2
ALTER TABLE "users" RENAME COLUMN "id" TO "user_id";
ALTER TABLE "users" DROP COLUMN "old";
ALTER TABLE "users" ALTER COLUMN "mail" SET NOT NULL;
ALTER TABLE "users" ALTER COLUMN "mail" SET DATA TYPE VARCHAR(320);
ALTER TABLE "users" RENAME TO "accounts";
ALTER TYPE "Status" ADD VALUE 'C';
ALTER TYPE "Status" RENAME VALUE 'A' TO 'ACTIVE';
DROP TABLE "tmp";
DROP INDEX "users_mail_key";
ALTER TABLE "posts" DROP CONSTRAINT "posts_user_id_fkey";
ALTER TABLE "posts" ADD CONSTRAINT "posts_user_fk" FOREIGN KEY ("user_id") REFERENCES "accounts"("user_id");
"#;
    let p = parse(sql);
    let s = &p.schema;
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
    let ids: Vec<String> = s.tables.iter().map(|t| t.id()).collect();
    assert_eq!(ids, ["public.accounts", "public.posts"]);
    let a = s.table("public.accounts").unwrap();
    assert_eq!(a.primary_key, ["user_id"]);
    assert!(a.column("old").is_none());
    let mail = a.column("mail").unwrap();
    assert!(!mail.nullable);
    assert_eq!(mail.data_type, "VARCHAR(320)");
    assert!(a.uniques.is_empty(), "{:?}", a.uniques);
    let posts = s.table("public.posts").unwrap();
    assert_eq!(posts.foreign_keys.len(), 1);
    assert_eq!(posts.foreign_keys[0].ref_table, "public.accounts");
    assert_eq!(posts.foreign_keys[0].ref_columns, ["user_id"]);
    assert_eq!(s.enums[0].values, ["ACTIVE", "B", "C"]);
}

/// DDL idempotente dentro de `DO $$ ... $$`, como en las migraciones a mano.
#[test]
fn ddl_inside_do_blocks() {
    let sql = r#"
CREATE TABLE "a" ("id" TEXT PRIMARY KEY, "tsv" tsvector GENERATED ALWAYS AS (to_tsvector('spanish', "id")) STORED);
CREATE TABLE "b" ("id" TEXT PRIMARY KEY, "a_id" TEXT NOT NULL);
DO $$ BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_type WHERE typname = 'Kind') THEN
    CREATE TYPE "Kind" AS ENUM ('X', 'Y');
  END IF;
END $$;
DO $do$
BEGIN
  ALTER TABLE "b" ADD CONSTRAINT "b_a_fkey" FOREIGN KEY ("a_id") REFERENCES "a"("id");
EXCEPTION WHEN duplicate_object THEN null;
END
$do$;
DO $$
BEGIN
  IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_name = 'a' AND column_name = 'grace') THEN
    ALTER TABLE "a" ADD COLUMN "grace" TIMESTAMP(3);
    UPDATE "a" SET "grace" = NOW();
  END IF;
END
$$;
"#;
    let p = parse(sql);
    let s = &p.schema;
    assert_eq!(s.enums[0].values, ["X", "Y"]);
    assert_eq!(
        s.table("public.b").unwrap().foreign_keys[0].ref_table,
        "public.a"
    );
    let a = s.table("public.a").unwrap();
    assert!(a.column("grace").is_some());
    assert!(a.column("tsv").unwrap().nullable);
    assert!(p.ignored.iter().all(|i| !i.unparsed), "{:?}", p.ignored);
}
