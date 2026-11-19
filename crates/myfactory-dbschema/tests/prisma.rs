//! `schema.prisma` contra el DDL que genera el propio Prisma
//! (`prisma migrate diff --from-empty --to-schema schema.prisma --script`):
//! mismas tablas, columnas, nulos, claves primarias y FKs. Con
//! `TEST_PRISMA_SCHEMA` y `TEST_PRISMA_SQL` (rutas); sin ellas, se salta.

use std::collections::BTreeSet;

use myfactory_dbschema::{Table, from_prisma, parse};

/// Diferencias entre dos schemas: tablas, columnas y nulos, PK, FKs, únicos y enums.
fn differences(a: &myfactory_dbschema::Schema, b: &myfactory_dbschema::Schema) -> Vec<String> {
    let ids =
        |s: &myfactory_dbschema::Schema| s.tables.iter().map(Table::id).collect::<BTreeSet<_>>();
    let mut problems: Vec<String> = ids(a)
        .symmetric_difference(&ids(b))
        .map(|t| format!("tabla {t} solo en uno"))
        .collect();
    for t in &b.tables {
        let Some(o) = a.table(&t.id()) else { continue };
        let cols = |x: &Table| {
            x.columns
                .iter()
                .map(|c| (c.name.clone(), c.nullable))
                .collect::<BTreeSet<_>>()
        };
        if cols(o) != cols(t) {
            problems.push(format!(
                "{}: columnas {:?}",
                t.id(),
                cols(o).symmetric_difference(&cols(t)).collect::<Vec<_>>()
            ));
        }
        if o.primary_key != t.primary_key {
            problems.push(format!(
                "{}: PK {:?} ≠ {:?}",
                t.id(),
                o.primary_key,
                t.primary_key
            ));
        }
        let fks = |x: &Table| {
            x.foreign_keys
                .iter()
                .map(|f| (f.columns.clone(), f.ref_table.clone()))
                .collect::<BTreeSet<_>>()
        };
        if fks(o) != fks(t) {
            problems.push(format!("{}: FKs {:?} ≠ {:?}", t.id(), fks(o), fks(t)));
        }
        let uniq = |x: &Table| x.uniques.iter().cloned().collect::<BTreeSet<_>>();
        if uniq(o) != uniq(t) {
            problems.push(format!("{}: únicos {:?} ≠ {:?}", t.id(), uniq(o), uniq(t)));
        }
    }
    let enums = |s: &myfactory_dbschema::Schema| {
        s.enums
            .iter()
            .map(|e| (e.name.clone(), e.values.clone()))
            .collect::<BTreeSet<_>>()
    };
    if enums(a) != enums(b) {
        problems.push(format!(
            "enums {:?}",
            enums(a).symmetric_difference(&enums(b)).collect::<Vec<_>>()
        ));
    }
    problems
}

#[test]
fn prisma_schema_matches_prisma_ddl() {
    let (Ok(schema), Ok(sql)) = (
        std::env::var("TEST_PRISMA_SCHEMA"),
        std::env::var("TEST_PRISMA_SQL"),
    ) else {
        eprintln!("sin TEST_PRISMA_SCHEMA y TEST_PRISMA_SQL: no se ejecuta");
        return;
    };
    let ours = from_prisma(&std::fs::read_to_string(schema).unwrap());
    let theirs = parse(&std::fs::read_to_string(sql).unwrap());
    let problems = differences(&ours.schema, &theirs.schema);
    assert!(
        problems.is_empty(),
        "{} diferencias:\n{}",
        problems.len(),
        problems.join("\n")
    );
}

/// Las migraciones de un proyecto, en orden (`TEST_MIGRATIONS_DIR`, con una
/// carpeta por migración y su `migration.sql`, como Prisma), dan el mismo
/// schema que su DDL (`TEST_PRISMA_SQL`).
#[test]
fn migrations_replay_to_the_same_schema() {
    let (Ok(dir), Ok(sql)) = (
        std::env::var("TEST_MIGRATIONS_DIR"),
        std::env::var("TEST_PRISMA_SQL"),
    ) else {
        eprintln!("sin TEST_MIGRATIONS_DIR y TEST_PRISMA_SQL: no se ejecuta");
        return;
    };
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path().join("migration.sql"))
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    let all: String = files
        .iter()
        .map(|f| std::fs::read_to_string(f).unwrap() + "\n")
        .collect();
    let replayed = parse(&all);
    let theirs = parse(&std::fs::read_to_string(sql).unwrap());
    let problems = differences(&replayed.schema, &theirs.schema);
    let unparsed: Vec<_> = replayed.ignored.iter().filter(|i| i.unparsed).collect();
    assert!(
        problems.is_empty(),
        "{} migraciones; {} diferencias:\n{}\nno entendidas: {unparsed:#?}",
        files.len(),
        problems.len(),
        problems.join("\n")
    );
}
