//! La fase `schema`: las tablas que crea cada servicio (su IR y su
//! vocabulario) contra el reparto aprobado de cada base de datos del legacy.
//!
//! No arranca nada: pide a myfactory-memory la misma verificación que el
//! botón «Verificar» del reparto (`VerifyDatabaseSplit`) y convierte cada
//! incidencia en un caso. Los errores fallan; los avisos se ven como casos
//! aprobados de tipo `schema_warning`, para que no hagan fallar la
//! validación. No corta las fases siguientes.

use serde::Deserialize;

use crate::store::CaseOut;

pub const PHASE: &str = "schema";

/// Lo que se usa del informe de `splitcheck` (myfactory-memory).
#[derive(Deserialize, Debug, Default)]
pub struct Report {
    #[serde(default)]
    pub modules: Vec<ModuleReport>,
    #[serde(default)]
    pub issues: Vec<Issue>,
}

#[derive(Deserialize, Debug)]
pub struct ModuleReport {
    pub module: String,
    /// Tablas que el reparto le da.
    #[serde(default)]
    pub owned: Vec<String>,
}

#[derive(Deserialize, Debug)]
pub struct Issue {
    pub severity: String,
    pub kind: String,
    pub module: String,
    #[serde(default)]
    pub table: Option<String>,
    #[serde(default)]
    pub term: Option<String>,
    #[serde(default)]
    pub column: Option<String>,
    pub message: String,
}

/// Los casos de una base de datos. Solo los de `modules` (los que se
/// validan); `info` no se enseña.
pub fn cases(database: &str, report_json: &str, modules: &[&str]) -> Result<Vec<CaseOut>, String> {
    let report: Report = serde_json::from_str(report_json)
        .map_err(|e| format!("the split report of {database} could not be read: {e}"))?;
    let mut out = Vec::new();
    for (n, i) in report.issues.iter().enumerate() {
        if !modules.contains(&i.module.as_str()) {
            continue;
        }
        let error = match i.severity.as_str() {
            "error" => true,
            "warning" => false,
            _ => continue,
        };
        let what = [
            i.table.as_deref().map(|t| format!("table {t}")),
            i.term.as_deref().map(|t| format!("term {t}")),
            i.column.as_deref().map(|c| format!("column {c}")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ");
        out.push(CaseOut {
            id: format!("{PHASE}-{database}-{}-{n}", i.module),
            module: i.module.clone(),
            phase: PHASE.into(),
            transport: "schema".into(),
            operation: i.kind.clone(),
            kind: if error {
                "schema_check"
            } else {
                "schema_warning"
            }
            .into(),
            description: format!("Schema of {} against the split of {database}", i.module),
            request: what,
            expected: "the IR and the vocabulary to match the approved split".into(),
            actual: i.message.clone(),
            passed: !error,
            ..Default::default()
        });
    }
    // Un caso aprobado por módulo con tablas y sin incidencias.
    for m in &report.modules {
        if !modules.contains(&m.module.as_str())
            || m.owned.is_empty()
            || out.iter().any(|c| c.module == m.module)
        {
            continue;
        }
        out.push(CaseOut {
            id: format!("{PHASE}-{database}-{}", m.module),
            module: m.module.clone(),
            phase: PHASE.into(),
            transport: "schema".into(),
            kind: "schema_check".into(),
            description: format!("Schema of {} against the split of {database}", m.module),
            request: format!("{} tablas", m.owned.len()),
            expected: "the IR and the vocabulary to match the approved split".into(),
            actual: "no issues".into(),
            passed: true,
            ..Default::default()
        });
    }
    Ok(out)
}

/// Casos omitidos (uno por módulo validado) cuando no se pudo pedir la
/// verificación de una base de datos.
pub fn skipped(database: &str, reason: &str, modules: &[&str]) -> Vec<CaseOut> {
    modules
        .iter()
        .map(|m| CaseOut {
            id: format!("{PHASE}-{database}-{m}"),
            module: (*m).to_owned(),
            phase: PHASE.into(),
            transport: "schema".into(),
            kind: "schema_check".into(),
            description: format!("Schema of {m} against the split of {database}"),
            expected: "the IR and the vocabulary to match the approved split".into(),
            actual: reason.to_owned(),
            skipped: true,
            ..Default::default()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPORT: &str = r#"{
        "modules": [
            {"module": "pedidos", "owned": ["public.pedidos"]},
            {"module": "envios", "owned": ["public.envios"]},
            {"module": "vacio", "owned": []}
        ],
        "errors": 1, "warnings": 1,
        "issues": [
            {"severity": "error", "kind": "foreign_write", "module": "pedidos",
             "table": "public.clientes", "message": "pedidos escribe en clientes"},
            {"severity": "warning", "kind": "foreign_read", "module": "pedidos",
             "table": "public.productos", "term": "producto", "message": "lee productos"},
            {"severity": "info", "kind": "unused_table", "module": "pedidos",
             "message": "no usa x"},
            {"severity": "error", "kind": "unknown_column", "module": "clientes",
             "column": "nif", "message": "nif no existe"}
        ]
    }"#;

    #[test]
    fn errors_fail_warnings_pass_info_hidden() {
        let cs = cases("tienda", REPORT, &["pedidos"]).unwrap();
        assert_eq!(cs.len(), 2);
        assert!(!cs[0].passed && !cs[0].skipped);
        assert_eq!(cs[0].kind, "schema_check");
        assert_eq!(cs[0].request, "table public.clientes");
        assert!(cs[1].passed);
        assert_eq!(cs[1].kind, "schema_warning");
        assert_eq!(cs[1].request, "table public.productos, term producto");
        assert!(cs.iter().all(|c| c.phase == PHASE));
    }

    #[test]
    fn only_validated_modules() {
        let cs = cases("tienda", REPORT, &["clientes"]).unwrap();
        assert_eq!(cs.len(), 1);
        assert_eq!(cs[0].module, "clientes");
    }

    #[test]
    fn clean_module_gets_a_passed_case() {
        let cs = cases("tienda", REPORT, &["envios", "vacio"]).unwrap();
        assert_eq!(cs.len(), 1);
        assert_eq!(cs[0].module, "envios");
        assert!(cs[0].passed);
        assert_eq!(cs[0].actual, "no issues");
    }

    #[test]
    fn bad_report_is_an_error() {
        assert!(cases("tienda", "no es json", &["pedidos"]).is_err());
    }
}
