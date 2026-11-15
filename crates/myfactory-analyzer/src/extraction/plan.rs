//! Plan de un módulo a partir de sus reglas, sin LLM.
//!
//! Sustituye al plan que salió del análisis (que hablaba de corregir el
//! código legacy): el módulo se escribe desde cero, así que el plan dice qué
//! construir y con qué stack. El planificador de myfactory-code lo divide
//! después en tareas, leyendo también `rules/`.

use std::fmt::Write;

use myfactory_rules::{RuleSet, Status};
use serde_json::Value;

use super::agent::Kind;

/// Texto en una línea, sin marcas de markdown.
fn text(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(['`', '*', '_', '[', ']', '<', '>', '|', '#'], "")
}

pub fn generate(module: &str, kind: Kind, source: &str, set: &RuleSet, report: &Value) -> String {
    let mut md = String::new();
    let _ = writeln!(md, "# Plan de {module}\n");
    let _ = writeln!(
        md,
        "Módulo `{}` escrito desde cero a partir de sus reglas (`{module}/rules/`), \
         extraídas del código de `{source}/`. El código legacy solo se lee para entender un caso: \
         no se copia.\n",
        kind.as_str()
    );

    let _ = writeln!(md, "## Stack\n");
    let stack = match kind {
        Kind::Service => {
            "- Rust con `tonic`. Expone sus operaciones por gRPC; el contrato está en `proto/`, generado desde `rules/operations.json`.\n- Escucha por TCP dentro de la red interna de Docker, sin publicar el puerto."
        }
        Kind::Api => {
            "- Rust con `axum` y `utoipa`: REST con OpenAPI hacia fuera.\n- Llama a los módulos `service` por gRPC, con sus `.proto`."
        }
        Kind::Frontend => {
            "- Vite, React y Tailwind CSS.\n- Llama a los módulos `api` con tipos generados de su OpenAPI."
        }
    };
    let _ = writeln!(md, "{stack}\n");

    let needs_review = report["needs_review"].as_u64().unwrap_or(0);
    let uncovered = report["coverage"]["total"].as_u64().unwrap_or(0)
        - report["coverage"]["covered"].as_u64().unwrap_or(0);
    let _ = writeln!(md, "## Antes de generar\n");
    let _ = writeln!(
        md,
        "- [ ] Revisar y aprobar las reglas: {needs_review} elementos marcados para revisar y {uncovered} hechos de lógica del legacy sin regla (\"lógica sin cubrir\").\n"
    );

    let _ = writeln!(md, "## Tareas\n");
    let mut n = 0;
    let mut task = |md: &mut String, title: &str, body: &str| {
        n += 1;
        let _ = writeln!(md, "### {n}. {title}\n\n{body}\n");
    };
    if kind == Kind::Service {
        task(
            &mut md,
            "Contrato gRPC",
            "Generar `proto/` desde `rules/operations.json` con `myfactory-rules` (no a mano) y el esqueleto del servicio con `tonic`.",
        );
    }
    if let Some(v) = &set.vocabulary {
        let terms: Vec<String> = v
            .terms
            .iter()
            .map(|t| format!("`{}` ({})", t.id, text(&t.name)))
            .collect();
        task(
            &mut md,
            "Entidades y persistencia",
            &format!(
                "Tipos del dominio y su almacenamiento para: {}. Atributos y relaciones según `rules/vocabulary.json`.",
                terms.join(", ")
            ),
        );
    }
    for op in set.operations.iter().flat_map(|o| &o.operations) {
        let mut body = text(&op.description);
        if !op.rules.is_empty() {
            let _ = write!(body, "\n- Reglas: {}.", op.rules.join(", "));
        }
        if !op.decisions.is_empty() {
            let _ = write!(body, "\n- Decisiones: {}.", op.decisions.join(", "));
        }
        if !op.errors.is_empty() {
            let errs: Vec<&str> = op.errors.iter().map(|e| e.id.as_str()).collect();
            let _ = write!(body, "\n- Errores: {}.", errs.join(", "));
        }
        if op.status == Status::NeedsReview {
            body.push_str("\n- Pendiente de revisar en las reglas.");
        }
        task(&mut md, &format!("Operación `{}`", op.id), &body);
    }
    for screen in set.screens.iter().flat_map(|x| &x.screens) {
        let mut body = screen
            .description
            .as_deref()
            .map(text)
            .unwrap_or_else(|| text(&screen.name));
        let fields: Vec<String> = screen
            .fields
            .iter()
            .map(|f| match &f.term {
                Some(t) => format!("{} ({t})", text(&f.label)),
                None => text(&f.label),
            })
            .collect();
        if !fields.is_empty() {
            let _ = write!(body, "\n- Campos: {}.", fields.join(", "));
        }
        let rules: Vec<&str> = screen
            .fields
            .iter()
            .flat_map(|f| f.rules.iter().map(String::as_str))
            .collect();
        if !rules.is_empty() {
            let _ = write!(body, "\n- Valida: {}.", rules.join(", "));
        }
        let actions: Vec<String> = screen
            .actions
            .iter()
            .map(|a| {
                let mut s = text(&a.label);
                if let Some(op) = &a.operation {
                    s.push_str(&format!(" → `{op}`"));
                }
                if let Some(to) = &a.navigates_to {
                    s.push_str(&format!(" → pantalla `{to}`"));
                }
                s
            })
            .collect();
        if !actions.is_empty() {
            let _ = write!(body, "\n- Acciones: {}.", actions.join("; "));
        }
        task(&mut md, &format!("Pantalla `{}`", screen.id), &body);
    }
    if kind == Kind::Frontend
        && let Some(r) = &set.rules
    {
        let ids: Vec<&str> = r.rules.iter().map(|x| x.id.as_str()).collect();
        task(
            &mut md,
            "Validaciones en la interfaz",
            &format!("Aplicar en los formularios las reglas {}.", ids.join(", ")),
        );
    }
    let rules = set.rules.as_ref().map_or(0, |r| r.rules.len());
    let rows: usize = set
        .decisions
        .iter()
        .flat_map(|d| &d.decisions)
        .map(|d| d.rows.len())
        .sum();
    task(
        &mut md,
        "Pruebas de las reglas",
        &format!(
            "Al menos un test por regla ({rules}) y por fila de decisión ({rows}), con el id en el nombre (`r_014_...`, `d_002_row_3_...`)."
        ),
    );
    md
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_from_rules() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../myfactory-rules/tests/fixtures/shop/rules");
        let (set, _) = RuleSet::load_dir(&dir).unwrap();
        let report =
            serde_json::json!({"needs_review": 2, "coverage": {"total": 10, "covered": 7}});
        let md = generate("orders", Kind::Service, "legacy/shop", &set, &report);
        assert!(md.starts_with("# Plan de orders\n"));
        assert!(
            md.contains("2 elementos marcados para revisar y 3 hechos"),
            "{md}"
        );
        assert!(md.contains("### 1. Contrato gRPC"), "{md}");
        assert!(md.contains("### 3. Operación `ConfirmOrder`"), "{md}");
        assert!(md.contains("- Reglas: R-001, R-002, R-003."), "{md}");
        assert!(
            md.contains("Al menos un test por regla (3) y por fila de decisión (4)"),
            "{md}"
        );
        // Un frontend: una tarea por pantalla.
        let mut web = set.clone();
        web.operations = None;
        web.screens = Some(myfactory_rules::Screens {
            version: "rules/v1".into(),
            screens: vec![myfactory_rules::Screen {
                id: "checkout".into(),
                name: "Confirmar pedido".into(),
                description: None,
                fields: vec![myfactory_rules::ScreenField {
                    id: "total".into(),
                    label: "Total".into(),
                    term: Some("order.total".into()),
                    rules: vec!["R-002".into()],
                }],
                actions: vec![myfactory_rules::ScreenAction {
                    id: "confirm".into(),
                    label: "Confirmar".into(),
                    operation: Some("shop-api/ConfirmOrder".into()),
                    navigates_to: None,
                }],
                trace: vec![],
                confidence: myfactory_rules::Confidence::High,
                status: myfactory_rules::Status::Edited,
            }],
        });
        let md = generate("web", Kind::Frontend, "legacy/shop/web", &web, &report);
        assert!(md.contains("Pantalla `checkout`"), "{md}");
        assert!(md.contains("- Campos: Total (order.total)."), "{md}");
        assert!(md.contains("- Valida: R-002."), "{md}");
        assert!(md.contains("Confirmar → `shop-api/ConfirmOrder`"), "{md}");
        let api = generate("shop-api", Kind::Api, "legacy/shop", &set, &report);
        assert!(!api.contains("Contrato gRPC"));
        assert!(api.contains("`axum`"));
    }
}
