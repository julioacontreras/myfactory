//! Variables de entorno que lee el código de un módulo, sin compilarlo.
//!
//! Lo comparten myfactory-code (el README de cada módulo) y
//! myfactory-validation (los secretos de prueba con los que arranca cada
//! módulo en el sandbox).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

/// Variable de entorno que lee el código.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvVar {
    pub name: String,
    /// Valor por defecto si el código lo tiene.
    pub default: Option<String>,
    /// El código falla si no está.
    pub required: bool,
    /// Dónde se lee (`src/main.rs:6`).
    pub location: String,
}

/// Ficheros de código del módulo (ruta relativa y texto), sin dependencias
/// ni salidas de build.
pub fn sources(dir: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if !matches!(
                    name.as_str(),
                    "target" | "node_modules" | ".git" | "dist" | "build" | "legacy"
                ) {
                    stack.push(p);
                }
                continue;
            }
            let code = ["rs", "ts", "tsx", "js", "jsx", "mjs"]
                .iter()
                .any(|x| name.ends_with(&format!(".{x}")));
            if !code || e.metadata().map(|m| m.len()).unwrap_or(0) > 512 * 1024 {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&p) {
                let rel = p
                    .strip_prefix(dir)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .into_owned();
                out.push((rel, text));
            }
        }
    }
    out.sort();
    out
}

/// Variables de entorno de un proyecto Rust: `env::var("X")` (fuera de los
/// tests), con el valor de `unwrap_or` si lo hay.
pub fn rust_env(sources: &[(String, String)]) -> Vec<EnvVar> {
    // Directa: `env::var("PORT")`.
    static VAR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"env::var(?:_os)?\(\s*"([A-Z][A-Z0-9_]*)"\s*\)"#).unwrap());
    // Indirectas, en ficheros que leen el entorno: una constante con el
    // nombre (`const KEY_ENV: &str = "TOKEN_SIGNING_KEY"`,
    // `const ENV_SECRET: &str = "AUTH_JWT_SECRET"`) o el nombre
    // pasado a una función de búsqueda (`read_bool(&lookup, "X", ..)`,
    // `lookup("X")`).
    static INDIRECT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?:const\s+(?:[A-Z0-9_]*_)?(?:ENV|VAR)(?:_[A-Z0-9_]*)?\s*:\s*&(?:'static\s+)?str\s*=\s*|&?lookup\s*(?:,|\()\s*)"([A-Z][A-Z0-9_]{2,})""#,
        )
        .unwrap()
    });
    static DEFAULT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"unwrap_or(?:_else)?\(\s*(?:\|[^|]*\|\s*)?(?:(?:String::from|[A-Za-z_:]*::from)\(\s*)?(?:"([^"]*)"|(-?[0-9][0-9_.]*|true|false))"#,
        )
        .unwrap()
    });
    let mut vars: BTreeMap<String, EnvVar> = BTreeMap::new();
    for (path, text) in sources {
        if !path.ends_with(".rs") || path.starts_with("tests/") || !text.contains("env::var") {
            continue;
        }
        // Lo que va detrás de `#[cfg(test)]` no cuenta.
        let text = text.split("#[cfg(test)]").next().unwrap_or(text);
        let line = |at: usize| format!("{path}:{}", text[..at].matches('\n').count() + 1);
        for c in VAR.captures_iter(text) {
            let name = c[1].to_owned();
            let m = c.get(0).unwrap();
            let rest = &text[m.end()..];
            let stmt = &rest[..rest.find(';').unwrap_or(rest.len()).min(400)];
            // Texto tal cual; los números sin los `_` de separación.
            let default = DEFAULT.captures(stmt).and_then(|d| {
                d.get(1)
                    .map(|m| m.as_str().to_owned())
                    .or_else(|| d.get(2).map(|m| m.as_str().replace('_', "")))
            });
            let required = default.is_none()
                && (stmt.contains("expect(")
                    || stmt.trim_start().starts_with('?')
                    || stmt.contains(")?"));
            let e = vars.entry(name.clone()).or_insert(EnvVar {
                name,
                default: None,
                required: false,
                location: line(m.start()),
            });
            if e.default.is_none() {
                e.default = default;
            }
            e.required = e.default.is_none() && (e.required || required);
        }
        for c in INDIRECT.captures_iter(text) {
            let at = c.get(1).unwrap().start();
            vars.entry(c[1].to_owned()).or_insert(EnvVar {
                name: c[1].to_owned(),
                default: None,
                required: false,
                location: line(at),
            });
        }
    }
    vars.into_values().collect()
}

/// Final del nombre de una variable que guarda un secreto.
const SECRET_SUFFIXES: &[&str] = &["SECRET", "KEY", "TOKEN", "PASSWORD", "PEPPER", "SALT"];

/// El nombre es el de un secreto (`AUTH_JWT_SECRET`, `MFA_ENCRYPTION_KEY`),
/// no el de una duración o una opción sobre él (`PASSWORD_RESET_TTL_MINUTES`).
pub fn is_secret_name(name: &str) -> bool {
    let last = name.rsplit('_').next().unwrap_or(name);
    SECRET_SUFFIXES.contains(&last)
}

/// Secretos que lee el código Rust del módulo en `dir`: sin ellos, lo que
/// firma o cifra falla (o usa una clave de desarrollo).
///
/// El código lee el entorno de muchas formas (`env::var("X")`, una
/// constante, `key("X", DEV)`, `get("X")`...), así que no se mira cómo: en
/// los ficheros que leen el entorno (fuera de los tests), cuenta cualquier
/// texto `"MAYÚSCULAS_CON_GUIONES"` con nombre de secreto. Uno de más solo
/// es una variable que nadie lee.
pub fn rust_secrets(dir: &Path) -> Vec<String> {
    static NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""([A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+|[A-Z]{3,})""#).unwrap());
    let mut out = std::collections::BTreeSet::new();
    for (path, text) in sources(dir) {
        if !path.ends_with(".rs") || path.starts_with("tests/") || !text.contains("env::var") {
            continue;
        }
        let text = text.split("#[cfg(test)]").next().unwrap_or(&text);
        for c in NAME.captures_iter(text) {
            if is_secret_name(&c[1]) {
                out.insert(c[1].to_owned());
            }
        }
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(path: &str, text: &str) -> (String, String) {
        (path.to_owned(), text.to_owned())
    }

    #[test]
    fn rust_env_vars_and_defaults() {
        let vars = rust_env(&[
            src(
                "src/main.rs",
                r#"let port: u16 = std::env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(50051);
                let key = std::env::var("JWT_SECRET").expect("falta JWT_SECRET");
                let db = env::var("DATABASE_URL").unwrap_or_else(|_| "postgres://localhost/app".into());
                let x = env::var("OPTIONAL_FLAG").ok();
                #[cfg(test)]
                mod tests { fn t() { std::env::var("ONLY_IN_TESTS").unwrap(); } }"#,
            ),
            src("tests/a.rs", r#"std::env::var("TEST_ONLY").unwrap();"#),
        ]);
        let get = |n: &str| vars.iter().find(|v| v.name == n).cloned();
        assert_eq!(get("PORT").unwrap().default.as_deref(), Some("50051"));
        assert!(get("JWT_SECRET").unwrap().required);
        assert_eq!(
            get("DATABASE_URL").unwrap().default.as_deref(),
            Some("postgres://localhost/app")
        );
        let opt = get("OPTIONAL_FLAG").unwrap();
        assert!(!opt.required && opt.default.is_none());
        assert!(get("ONLY_IN_TESTS").is_none() && get("TEST_ONLY").is_none());
    }

    #[test]
    fn constants_with_the_name_of_the_variable() {
        let vars = rust_env(&[src(
            "src/security/tokens.rs",
            r#"pub const ENV_SECRET: &str = "AUTH_JWT_SECRET";
            pub const ENV_RESET_TTL_MINUTES: &str = "PASSWORD_RESET_TTL_MINUTES";
            const KEY_ENV: &str = "TOKEN_SIGNING_KEY";
            const DEFAULT_TOTP_ISSUER: &str = "MAIA";
            fn f() { std::env::var(name).ok(); }"#,
        )]);
        let names: Vec<&str> = vars.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "AUTH_JWT_SECRET",
                "PASSWORD_RESET_TTL_MINUTES",
                "TOKEN_SIGNING_KEY"
            ]
        );
    }

    #[test]
    fn secrets_are_named_like_secrets() {
        for n in [
            "AUTH_JWT_SECRET",
            "MFA_ENCRYPTION_KEY",
            "API_TOKEN",
            "SECRET",
        ] {
            assert!(is_secret_name(n), "{n}");
        }
        for n in [
            "PASSWORD_RESET_TTL_MINUTES",
            "JWT_EXPIRATION",
            "DATABASE_URL",
            "KEYCLOAK_URL",
        ] {
            assert!(!is_secret_name(n), "{n}");
        }
    }

    #[test]
    fn rust_secrets_of_a_module() {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, c: &str| {
            let p = d.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        };
        w(
            "src/security/tokens.rs",
            "pub const ENV_SECRET: &str = \"AUTH_JWT_SECRET\";\nfn f() { std::env::var(name).ok(); }\n",
        );
        // Con una función propia y una clave de desarrollo.
        w(
            "src/security/config.rs",
            r#"fn from_env() { from_lookup(&|k| std::env::var(k).ok()) }
            fn from_lookup(get: Getter) { let jwt = key("JWT_SECRET", DEV_JWT)?;
                let mfa = key("MFA_ENCRYPTION_KEY", DEV_MFA)?; let algo = get("PASSWORD_HASH_ALGO"); }
            #[cfg(test)]
            mod tests { const X: &str = "TEST_ONLY_SECRET"; }"#,
        );
        w(
            "src/main.rs",
            r#"fn main() { let p = std::env::var("PORT"); }"#,
        );
        // Sin leer el entorno, no cuenta.
        w("src/errors.rs", r#"const C: &str = "INVALID_TOKEN";"#);
        w("target/x.rs", r#"std::env::var("BUILD_KEY").unwrap();"#);
        w("tests/a.rs", r#"std::env::var("TESTS_SECRET").unwrap();"#);
        assert_eq!(
            rust_secrets(d.path()),
            ["AUTH_JWT_SECRET", "JWT_SECRET", "MFA_ENCRYPTION_KEY"]
        );
    }
}
