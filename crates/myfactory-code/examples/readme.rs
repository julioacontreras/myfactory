//! Genera el README.md de un módulo a mano (sin LLM), igual que al terminar
//! un plan:
//!
//! ```sh
//! cargo run -p myfactory-code --example readme -- <repo> <módulo> <service|api|frontend>
//! ```
//!
//! Escribe `<repo>/<módulo>/README.md` si no existe o conserva la marca.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [root, module, kind] = args.as_slice() else {
        eprintln!("uso: readme <repo> <módulo> <service|api|frontend>");
        std::process::exit(2);
    };
    match myfactory_code::readme::write(std::path::Path::new(root), module, kind) {
        Ok(1) => println!("escrito {root}/{module}/README.md"),
        Ok(_) => println!("{module}/README.md no se toca: no existe la carpeta o se editó a mano"),
        Err(e) => {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
    }
}
