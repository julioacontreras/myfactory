//! Lee un DDL y resume lo que entiende: `cargo run -p myfactory-dbschema --example inspect -- schema.sql`.

fn main() {
    let path = std::env::args().nth(1).expect("uso: inspect <schema.sql>");
    let sql = std::fs::read_to_string(&path).expect("no se pudo leer el fichero");
    let p = myfactory_dbschema::parse(&sql);
    let s = &p.schema;
    let fks: usize = s.tables.iter().map(|t| t.foreign_keys.len()).sum();
    let cols: usize = s.tables.iter().map(|t| t.columns.len()).sum();
    println!(
        "{} sentencias · {} tablas · {cols} columnas · {fks} FKs · {} enums · {} vistas",
        p.statements,
        s.tables.len(),
        s.enums.len(),
        s.views.len()
    );
    let no_pk: Vec<String> = s
        .tables
        .iter()
        .filter(|t| t.primary_key.is_empty())
        .map(|t| t.id())
        .collect();
    println!("sin PK: {no_pk:?}");
    for i in &p.ignored {
        println!(
            "ignorado: {} × {}{} · {}",
            i.kind,
            i.count,
            if i.unparsed { " (no se entendió)" } else { "" },
            i.sample
        );
    }
    for w in &p.warnings {
        println!("aviso: {w}");
    }
}
