//! Comprobaciones básicas de accesibilidad en plantillas y componentes
//! (HTML, JSX/TSX, Vue, Svelte, PHP, ERB...).
//!
//! No sustituyen una auditoría con lector de pantalla: detectan los fallos
//! más comunes que se ven en el código.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

/// Problemas que se guardan en el informe.
pub const MAX_ISSUES: usize = 200;

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub rule: String,
    pub file: String,
    pub line: usize,
}

#[derive(Serialize, Debug, Clone, PartialEq, Default)]
pub struct Accessibility {
    pub files_checked: usize,
    pub total: usize,
    /// Número de problemas por regla.
    pub by_rule: BTreeMap<String, usize>,
    pub issues: Vec<Issue>,
}

pub const IMG_ALT: &str = "Image without alternative text (alt)";
pub const CLICK_NON_INTERACTIVE: &str = "Click on a non-interactive element without role or keyboard";
pub const INPUT_LABEL: &str = "Form field without a label";
pub const HTML_LANG: &str = "Page without a language (lang on <html>)";
pub const EMPTY_BUTTON: &str = "Button without text or aria-label";
pub const TABINDEX: &str = "positive tabindex (breaks the keyboard order)";

fn is_markup(path: &str) -> bool {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_lowercase());
    matches!(
        ext.as_deref(),
        Some(
            "html"
                | "htm"
                | "jsx"
                | "tsx"
                | "vue"
                | "svelte"
                | "php"
                | "erb"
                | "cshtml"
                | "twig"
                | "hbs"
                | "ejs"
        )
    ) || path.ends_with(".blade.php")
}

static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)<(img|div|span|li|input|textarea|select|html|button)\b([^<>]*?)/?>")
        .expect("regex válida")
});
static EMPTY_BTN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<button\b([^<>]*)>\s*</button>").expect("regex válida"));
static POSITIVE_TABINDEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)tab[iI]ndex\s*=\s*\{?\s*['"]?([1-9]\d*)"#).expect("regex válida")
});

fn has_attr(attrs: &str, names: &[&str]) -> bool {
    let lower = attrs.to_lowercase();
    names.iter().any(|n| {
        lower.contains(&format!("{n}="))
            || lower.contains(&format!("{n} ="))
            || lower.contains(&format!(":{n}="))
    })
}

fn line_of(text: &str, offset: usize) -> usize {
    text[..offset].bytes().filter(|b| *b == b'\n').count() + 1
}

/// Revisa un fichero; devuelve `None` si no es una plantilla.
pub fn check(path: &str, text: &str) -> Option<Vec<Issue>> {
    if !is_markup(path) {
        return None;
    }
    let mut out = Vec::new();
    let mut push = |rule: &str, offset: usize| {
        out.push(Issue {
            rule: rule.to_owned(),
            file: path.to_owned(),
            line: line_of(text, offset),
        });
    };
    for c in TAG.captures_iter(text) {
        let tag = c[1].to_lowercase();
        let attrs = &c[2];
        let at = c.get(0).map_or(0, |m| m.start());
        // Atributos con spread ({...props}) pueden traer lo que falta.
        if attrs.contains("{...") || attrs.contains("v-bind=") {
            continue;
        }
        match tag.as_str() {
            "img"
                if !has_attr(attrs, &["alt", "aria-label", "aria-labelledby"])
                    && !attrs.contains("role=\"presentation\"") =>
            {
                push(IMG_ALT, at)
            }
            "div" | "span" | "li" => {
                let clickable = ["onclick", "(click)", "@click", "v-on:click", "on:click"]
                    .iter()
                    .any(|k| attrs.to_lowercase().contains(k));
                if clickable && !has_attr(attrs, &["role"]) {
                    push(CLICK_NON_INTERACTIVE, at);
                }
            }
            "input" | "textarea" | "select" => {
                let lower = attrs.to_lowercase();
                let hidden = ["hidden", "submit", "button", "reset", "image"]
                    .iter()
                    .any(|t| {
                        lower.contains(&format!("type=\"{t}\""))
                            || lower.contains(&format!("type='{t}'"))
                    });
                if !hidden
                    && !has_attr(
                        attrs,
                        &[
                            "aria-label",
                            "aria-labelledby",
                            "id",
                            "title",
                            "placeholder",
                        ],
                    )
                {
                    push(INPUT_LABEL, at);
                }
            }
            "html" if !has_attr(attrs, &["lang"]) => push(HTML_LANG, at),
            _ => {}
        }
    }
    for c in EMPTY_BTN.captures_iter(text) {
        if !has_attr(&c[1], &["aria-label", "aria-labelledby", "title"]) {
            push(EMPTY_BUTTON, c.get(0).map_or(0, |m| m.start()));
        }
    }
    for m in POSITIVE_TABINDEX.find_iter(text) {
        push(TABINDEX, m.start());
    }
    Some(out)
}

/// Junta los problemas de todos los ficheros.
pub fn summarize(per_file: Vec<Vec<Issue>>) -> Accessibility {
    let files_checked = per_file.len();
    let mut all: Vec<Issue> = per_file.into_iter().flatten().collect();
    let mut by_rule = BTreeMap::new();
    for i in &all {
        *by_rule.entry(i.rule.clone()).or_default() += 1;
    }
    let total = all.len();
    all.truncate(MAX_ISSUES);
    Accessibility {
        files_checked,
        total,
        by_rule,
        issues: all,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(path: &str, text: &str) -> Vec<(String, usize)> {
        check(path, text)
            .unwrap()
            .into_iter()
            .map(|i| (i.rule, i.line))
            .collect()
    }

    #[test]
    fn finds_common_problems() {
        let src = r#"<html>
<img src="a.png">
<img src="b.png" alt="Logo">
<div onClick={go}>x</div>
<button onClick={go} role="button"></button>
<input type="text">
<input type="hidden" name="t">
<label for="n">Nombre</label><input id="n">
<div tabindex="3">y</div>
"#;
        assert_eq!(
            rules("index.html", src),
            [
                (HTML_LANG.to_owned(), 1),
                (IMG_ALT.to_owned(), 2),
                (CLICK_NON_INTERACTIVE.to_owned(), 4),
                (INPUT_LABEL.to_owned(), 6),
                (EMPTY_BUTTON.to_owned(), 5),
                (TABINDEX.to_owned(), 9),
            ]
        );
    }

    #[test]
    fn skips_non_markup_and_spreads() {
        assert!(check("a.ts", "<img>").is_none());
        assert!(rules("a.tsx", "<img {...props} />").is_empty());
    }
}
