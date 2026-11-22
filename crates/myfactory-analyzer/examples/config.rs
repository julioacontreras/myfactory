//! La configuración que lee un legacy, como la escribe la extracción en
//! `rules/config.json` (sin LLM ni servicios).
//!
//! `cargo run -p myfactory-analyzer --example config -- <carpeta>`

use myfactory_analyzer::analysis;
use myfactory_analyzer::analysis::facts::FactSet;
use myfactory_analyzer::extraction::config::from_facts;

fn main() {
    let Some(dir) = std::env::args().nth(1) else {
        eprintln!("uso: config <carpeta del legacy>");
        std::process::exit(2);
    };
    let scan =
        analysis::scan(std::path::Path::new(&dir), |_| {}).expect("no se pudo leer la carpeta");
    let out = analysis::build(&scan, |_| {});
    let config = from_facts(&FactSet::new(out.facts));
    println!("{}", serde_json::to_string_pretty(&config).unwrap());
}
