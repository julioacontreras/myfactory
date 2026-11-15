//! Plan en markdown a partir de los hallazgos del análisis.
//!
//! Es un borrador sin LLM: ordena el trabajo por prioridad (seguridad,
//! arquitectura, frontend, calidad) con lo que se ha medido. Hay un plan por
//! módulo propuesto, hecho con el informe de su carpeta. El planificador de
//! myfactory-code lo dividirá después en tareas. La persona lo revisa antes.

use std::fmt::Write;

use crate::analysis::Report;
use crate::security::Security;

/// Markdown no se interpreta dentro de `código`: se quitan las comillas
/// invertidas de los valores que vienen del código analizado.
fn code(s: &str) -> String {
    format!("`{}`", s.replace('`', "'"))
}

/// Texto plano de una sola línea (títulos de CVE, mensajes...).
fn text(s: &str) -> String {
    s.replace(['\n', '\r'], " ")
        .replace(['*', '_', '[', ']', '<', '>', '#', '|', '`'], "")
        .trim()
        .to_owned()
}

/// Versión numérica `1.2.3` (admite prefijo `v` y sufijos como `-rc1`, que
/// se ignoran). `None` si no es numérica.
fn version(s: &str) -> Option<Vec<u64>> {
    let core = s.trim().trim_start_matches('v');
    let core = core.split(['-', '+']).next()?;
    core.split('.').map(|p| p.parse().ok()).collect()
}

/// Versión a la que actualizar para corregir todos los CVE de un paquete.
/// Trivy da, por CVE, las versiones corregidas de cada rama
/// (`5.0.10, 3.0.7, 2.1.5`): de cada lista se toma la menor de la misma
/// versión mayor que la instalada (si esa rama ya está corregida en la versión
/// instalada, el CVE no aplica; si la rama no aparece, la menor por encima), y
/// de todas ellas la mayor. `None` si no hay nada que actualizar o las
/// versiones no son numéricas.
pub fn fix_target(installed: &str, fixed_lists: &[&str]) -> Option<String> {
    let current = version(installed)?;
    let mut target: Option<(Vec<u64>, String)> = None;
    for list in fixed_lists {
        let all: Vec<(Vec<u64>, &str)> = list
            .split(',')
            .map(str::trim)
            .filter_map(|v| Some((version(v)?, v)))
            .collect();
        let above = |same: bool| {
            all.iter()
                .filter(|(v, _)| *v > current && (!same || v.first() == current.first()))
                .min_by(|a, b| a.0.cmp(&b.0))
        };
        let same_branch = all.iter().any(|(v, _)| v.first() == current.first());
        let pick = if same_branch {
            // La rama instalada tiene corrección: si ya está instalada, este
            // CVE no aplica.
            match above(true) {
                Some(p) => p,
                None => continue,
            }
        } else {
            match above(false) {
                Some(p) => p,
                None => continue,
            }
        };
        if target.as_ref().is_none_or(|(t, _)| pick.0 > *t) {
            target = Some((pick.0.clone(), pick.1.to_owned()));
        }
    }
    target.map(|(_, s)| s)
}

/// `title` es el nombre de lo analizado, `source` su carpeta en el
/// repositorio y `notes` tareas extra de arquitectura (por ejemplo, separar
/// el frontend de un módulo fullstack).
/// Ruta en el repositorio de una carpeta relativa a `source`, terminada en `/`.
fn in_source(source: &str, rel: &str) -> String {
    let source = source.trim_end_matches('/');
    match (source.is_empty(), rel.trim_matches('/')) {
        (true, "") => "/".to_owned(),
        (true, r) => format!("{r}/"),
        (false, "") => format!("{source}/"),
        (false, r) => format!("{source}/{r}/"),
    }
}

pub fn generate(
    title: &str,
    source: &str,
    commit: &str,
    report: &Report,
    security: &Security,
    notes: &[String],
) -> String {
    let mut md = String::new();
    let t = &report.totals;
    let a = &report.architecture;
    let short = &commit[..commit.len().min(8)];
    let _ = writeln!(md, "# Plan de {}\n", text(title));
    let _ = writeln!(
        md,
        "Borrador generado por el análisis estático de {} (commit `{short}`). \
         Revísalo antes de usarlo: no hay decisiones del LLM ni humanas todavía.\n",
        code(&format!("{}/", source.trim_end_matches('/')))
    );

    // Situación.
    let _ = writeln!(md, "## Situación actual\n");
    let langs: Vec<String> = report
        .languages
        .iter()
        .filter(|l| l.programming)
        .take(4)
        .map(|l| format!("{} ({}%)", l.name, l.percent))
        .collect();
    let _ = writeln!(
        md,
        "- {} ficheros y {} líneas; lenguajes: {}.",
        t.files,
        t.lines,
        if langs.is_empty() {
            "—".to_owned()
        } else {
            langs.join(", ")
        }
    );
    let _ = writeln!(md, "- Arquitectura: {}", text(&a.summary));
    for m in &report.modules {
        let _ = writeln!(
            md,
            "- Módulo {} ({}): {}; {} endpoints.",
            code(if m.path.is_empty() { "/" } else { &m.path }),
            m.kind,
            if m.frameworks.is_empty() {
                "sin framework detectado".to_owned()
            } else {
                m.frameworks.join(", ")
            },
            m.endpoints
        );
    }
    let _ = writeln!(
        md,
        "- {} endpoints, {} dependencias declaradas, {}% de código duplicado.\n",
        t.endpoints,
        report.dependencies.len(),
        report.duplication.percent
    );

    // 1. Seguridad.
    let _ = writeln!(md, "## 1. Seguridad\n");
    if !security.available {
        let _ = writeln!(
            md,
            "- [ ] Ejecutar el análisis de vulnerabilidades: no se pudo ({}).\n",
            text(&security.error)
        );
    } else if security.vulnerability_count + security.secret_count + security.misconfiguration_count
        == 0
    {
        let _ = writeln!(
            md,
            "Sin vulnerabilidades, secretos ni errores de configuración conocidos.\n"
        );
    } else {
        if security.secret_count > 0 {
            let _ = writeln!(
                md,
                "- [ ] **Secretos en el código ({})**: rotarlos (darlos por expuestos), sacarlos del código \
                 y guardarlos como secretos del proyecto (Settings → Valores).",
                security.secret_count
            );
            for s in security.secrets.iter().take(10) {
                let _ = writeln!(md, "  - {} en {}:{}", text(&s.title), code(&s.file), s.line);
            }
        }
        // Una tarea por paquete con CVE críticos o altos.
        // (paquete, versión instalada, CVE, versiones que los corrigen)
        let mut packages: Vec<(&str, &str, Vec<&str>, Vec<&str>)> = Vec::new();
        for v in security
            .vulnerabilities
            .iter()
            .filter(|v| v.severity == "CRITICAL" || v.severity == "HIGH")
        {
            let i = match packages
                .iter()
                .position(|p| p.0 == v.package && p.1 == v.installed_version)
            {
                Some(i) => i,
                None => {
                    packages.push((&v.package, &v.installed_version, Vec::new(), Vec::new()));
                    packages.len() - 1
                }
            };
            let p = &mut packages[i];
            p.2.push(&v.id);
            if !v.fixed_version.is_empty() && !p.3.contains(&v.fixed_version.as_str()) {
                p.3.push(&v.fixed_version);
            }
        }
        for (pkg, installed, ids, fixed) in packages.iter().take(25) {
            let to = match (fixed.as_slice(), fix_target(installed, fixed)) {
                ([], _) => "sin versión corregida: buscar alternativa o mitigar".to_owned(),
                (_, Some(v)) => format!("actualizar a {}", code(&v)),
                (many, None) => format!(
                    "actualizar a una versión corregida ({})",
                    many.iter().map(|f| code(f)).collect::<Vec<_>>().join("; ")
                ),
            };
            let _ = writeln!(
                md,
                "- [ ] {} {}: {} ({}).",
                code(pkg),
                code(installed),
                to,
                ids.iter()
                    .take(4)
                    .map(|i| text(i))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        let rest = security.vulnerability_count
            - security
                .vulnerabilities
                .iter()
                .filter(|v| v.severity == "CRITICAL" || v.severity == "HIGH")
                .count();
        if rest > 0 {
            let _ = writeln!(
                md,
                "- [ ] Revisar las {rest} vulnerabilidades de gravedad media o baja."
            );
        }
        for m in security
            .misconfigurations
            .iter()
            .filter(|m| m.severity == "CRITICAL" || m.severity == "HIGH")
            .take(10)
        {
            let _ = writeln!(
                md,
                "- [ ] {} en {}: {}",
                text(&m.title),
                code(&m.file),
                text(&m.resolution)
            );
        }
        let _ = writeln!(md);
    }

    // 2. Arquitectura.
    let _ = writeln!(md, "## 2. Arquitectura\n");
    for n in notes {
        let _ = writeln!(md, "- [ ] {}", text(n));
    }
    match a.style.as_str() {
        "monolith" | "monolith_with_frontend" if !report.domains.is_empty() => {
            for split in &report.domains {
                domains_section(&mut md, split);
            }
        }
        "monolith" | "monolith_with_frontend" if a.route_groups.len() > 1 => {
            let _ = writeln!(
                md,
                "- [ ] Decidir si el backend se divide (decisión del LLM con revisión humana). \
                 Dominios candidatos por grupos de rutas:"
            );
            for g in a.route_groups.iter().take(12) {
                let _ = writeln!(
                    md,
                    "  - {}: {} endpoints en {} ficheros",
                    code(&g.prefix),
                    g.endpoints,
                    g.files.len()
                );
            }
        }
        "monolith" | "monolith_with_frontend" => {
            let _ = writeln!(
                md,
                "- Monolito con un solo dominio claro: no hay candidatos a dividir."
            );
        }
        "services" => {
            let _ = writeln!(
                md,
                "- [ ] Documentar los contratos entre los {} servicios y revisar si hace falta una pasarela{}.",
                a.backend_modules,
                if a.gateways.is_empty() {
                    " (no se detectó ninguna)"
                } else {
                    ""
                }
            );
        }
        _ => {
            let _ = writeln!(md, "- Sin backend que reorganizar.");
        }
    }
    if let Some(h) = report.most_imported.first().filter(|h| h.imported_by >= 5) {
        let _ = writeln!(
            md,
            "- [ ] Revisar el acoplamiento de {}: lo importan {} ficheros.",
            code(&h.file),
            h.imported_by
        );
    }
    if a.dockerfiles.is_empty() {
        let _ = writeln!(
            md,
            "- [ ] Añadir Dockerfile para desplegar con myfactory-ship."
        );
    }
    let _ = writeln!(md);

    // 3. Frontend.
    if !a.frontends.is_empty() || report.accessibility.total > 0 {
        let _ = writeln!(md, "## 3. Frontend\n");
        for f in &a.frontends {
            for n in &f.notes {
                let _ = writeln!(
                    md,
                    "- [ ] {}: {}.",
                    code(&in_source(source, &f.module)),
                    text(n)
                );
            }
            if f.on_target_stack {
                let _ = writeln!(
                    md,
                    "- {} ya usa React y Tailwind CSS.",
                    code(&in_source(source, &f.module))
                );
            }
        }
        for (rule, n) in &report.accessibility.by_rule {
            let _ = writeln!(md, "- [ ] Accesibilidad: {} ({n}).", text(rule));
        }
        let _ = writeln!(md);
    }

    // 4. Calidad.
    let _ = writeln!(
        md,
        "## {}. Calidad\n",
        if a.frontends.is_empty() && report.accessibility.total == 0 {
            3
        } else {
            4
        }
    );
    if report.duplication.clone_count > 0 {
        let _ = writeln!(
            md,
            "- [ ] Reducir el código duplicado ({}%, {} bloques). Empezar por:",
            report.duplication.percent, report.duplication.clone_count
        );
        for f in report.duplication.top_files.iter().take(5) {
            let _ = writeln!(md, "  - {} ({} líneas)", code(&f.file), f.duplicated_lines);
        }
    }
    if t.files_with_syntax_errors > 0 {
        let _ = writeln!(
            md,
            "- [ ] Revisar {} ficheros con errores de sintaxis.",
            t.files_with_syntax_errors
        );
    }
    let has_tests = report.dependencies.iter().any(|d| {
        d.dev
            && [
                "jest",
                "vitest",
                "mocha",
                "pytest",
                "junit:junit",
                "phpunit/phpunit",
                "rspec",
            ]
            .iter()
            .any(|t| d.name.contains(t))
    });
    if !has_tests {
        let _ = writeln!(
            md,
            "- [ ] Añadir pruebas automáticas: no se detectó ningún framework de pruebas."
        );
    }
    let _ = writeln!(md, "\n## Siguientes pasos\n");
    let _ = writeln!(md, "1. Revisar y ajustar este plan.");
    let _ = writeln!(
        md,
        "2. Pulsar \"Generar\" en Plan para dividirlo en tareas."
    );
    md
}

/// Tareas del plan (`- [ ] ...`) como texto plano, sin marcado markdown, para
/// el informe PDF (la plantilla muestra texto, nunca interpreta marcado).
/// Dominios que propone el grafo para un backend.
fn domains_section(md: &mut String, split: &crate::analysis::domains::Split) {
    const MAX_DOMAINS: usize = 15;
    const MAX_SHARED: usize = 6;
    const MAX_STEPS: usize = 12;
    let reading = if split.modularity >= 0.6 {
        "bien separados"
    } else if split.modularity >= 0.3 {
        "separables con trabajo"
    } else {
        "muy entrelazados: dividir cuesta"
    };
    let place = if split.module.is_empty() {
        String::new()
    } else {
        format!(" de {}", code(&split.module))
    };
    let _ = writeln!(
        md,
        "- [ ] Decidir si el backend{place} se divide (decisión del LLM con revisión humana). \
         El grafo de imports, tablas y rutas propone {} dominios (modularidad {:.2}, {reading}):",
        split.domains.len(),
        split.modularity
    );
    let mut domains: Vec<_> = split.domains.iter().collect();
    domains.sort_by(|a, b| b.files.len().cmp(&a.files.len()).then(a.name.cmp(&b.name)));
    for d in domains.iter().take(MAX_DOMAINS) {
        let mut line = format!(
            "  - {}: {} ficheros, {} líneas, {} endpoints",
            code(&d.name),
            d.files.len(),
            d.lines,
            d.endpoints
        );
        if !d.entities.is_empty() {
            let es: Vec<String> = d.entities.iter().map(|e| code(e)).collect();
            line.push_str(&format!("; tablas {}", es.join(", ")));
        }
        if !d.routes.is_empty() {
            let rs: Vec<String> = d.routes.iter().map(|r| code(r)).collect();
            line.push_str(&format!("; rutas {}", rs.join(", ")));
        }
        let _ = writeln!(md, "{line}");
    }
    if domains.len() > MAX_DOMAINS {
        let _ = writeln!(md, "  - y {} más", domains.len() - MAX_DOMAINS);
    }
    let shared: Vec<String> = split
        .shared
        .iter()
        .filter(|s| s.used_by.len() >= 2)
        .take(MAX_SHARED)
        .map(|s| format!("{} ({} dominios)", code(&s.name), s.used_by.len()))
        .collect();
    if !shared.is_empty() {
        let _ = writeln!(
            md,
            "- [ ] Decidir qué se hace con el núcleo compartido: {}.",
            shared.join(", ")
        );
    }
    if split.order.len() > 1 {
        let steps: Vec<String> = split
            .order
            .iter()
            .take(MAX_STEPS)
            .enumerate()
            .map(|(i, step)| {
                let names: Vec<String> = step.iter().map(|n| code(n)).collect();
                if step.len() > 1 {
                    format!("{}. {} (ciclo)", i + 1, names.join(" + "))
                } else {
                    format!("{}. {}", i + 1, names.join(""))
                }
            })
            .collect();
        let more = if split.order.len() > MAX_STEPS {
            "; …"
        } else {
            ""
        };
        let _ = writeln!(
            md,
            "- Orden de extracción propuesto, primero de lo que dependen los demás: {}{more}",
            steps.join("; ")
        );
    }
    if split.order.iter().any(|s| s.len() > 1) {
        let _ = writeln!(
            md,
            "- [ ] Romper los ciclos entre dominios o decidir moverlos juntos."
        );
    }
}

pub fn tasks(markdown: &str) -> Vec<String> {
    markdown
        .lines()
        .filter_map(|l| l.trim_start().strip_prefix("- [ ] "))
        .map(|t| t.replace(['`', '*'], "").trim().to_owned())
        .filter(|t| !t.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::{Secret, Vulnerability};

    fn report() -> Report {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, c: &str| {
            let p = d.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        };
        w(
            "package.json",
            r#"{"name":"api","dependencies":{"express":"4"}}"#,
        );
        w(
            "src/app.js",
            "app.get('/users', h);\napp.get('/orders', h);\napp.post('/orders', h);\n",
        );
        crate::analysis::analyze(d.path(), |_| {}).unwrap().report
    }

    #[test]
    fn plan_from_findings() {
        let mut sec = Security {
            available: true,
            scanner: "trivy".into(),
            ..Default::default()
        };
        sec.vulnerabilities.push(Vulnerability {
            id: "CVE-1".into(),
            package: "jsonwebtoken".into(),
            installed_version: "8.5.1".into(),
            fixed_version: "9.0.0".into(),
            severity: "HIGH".into(),
            title: "x".into(),
            url: String::new(),
            target: "package-lock.json".into(),
        });
        sec.vulnerability_count = 1;
        sec.secrets.push(Secret {
            rule: "aws".into(),
            category: "AWS".into(),
            severity: "CRITICAL".into(),
            title: "AWS Access Key ID".into(),
            file: "src/config.js".into(),
            line: 3,
        });
        sec.secret_count = 1;
        let md = generate(
            "Mi `proyecto`",
            "legacy/shop",
            "0123456789abcdef",
            &report(),
            &sec,
            &["Separar el frontend".into()],
        );
        assert!(md.starts_with("# Plan de Mi proyecto\n"), "{md}");
        assert!(md.contains("de `legacy/shop/` (commit `01234567`)"), "{md}");
        assert!(md.contains("- [ ] Separar el frontend"));
        assert!(
            md.contains("`jsonwebtoken` `8.5.1`: actualizar a `9.0.0` (CVE-1)"),
            "{md}"
        );
        assert!(md.contains("Secretos en el código (1)"));
        assert!(md.contains("AWS Access Key ID en `src/config.js`:3"));
        assert!(md.contains("Dominios candidatos"), "{md}");
        assert!(md.contains("`/orders`: 2 endpoints"));
        assert!(md.contains("Añadir pruebas automáticas"));
    }

    #[test]
    fn paths_inside_the_source() {
        assert_eq!(in_source("legacy/shop/web", ""), "legacy/shop/web/");
        assert_eq!(in_source("legacy/shop/", "web"), "legacy/shop/web/");
        assert_eq!(in_source("", ""), "/");
        assert_eq!(in_source("", "web"), "web/");
    }

    #[test]
    fn plain_tasks() {
        let md = "# Plan\n\n- [ ] **Secretos (1)**: rotar `X`.\n  - detalle\n- Situación\n- [ ] Añadir tests.\n";
        assert_eq!(tasks(md), ["Secretos (1): rotar X.", "Añadir tests."]);
    }

    #[test]
    fn fix_targets() {
        let be = [
            "5.0.10, 3.0.7, 2.1.5, 1.1.19",
            "5.0.11, 3.0.8, 2.1.6, 1.1.20",
            "5.0.7, 1.1.16, 2.1.2",
        ];
        assert_eq!(fix_target("5.0.6", &be).as_deref(), Some("5.0.11"));
        assert_eq!(fix_target("2.1.4", &be).as_deref(), Some("2.1.6"));
        assert_eq!(
            fix_target("1.14.4", &["1.13.6, 1.14.5"]).as_deref(),
            Some("1.14.5")
        );
        // Sin rama de la misma versión mayor: la menor por encima.
        assert_eq!(
            fix_target("0.9.0", &["1.2.0, 2.0.0"]).as_deref(),
            Some("1.2.0")
        );
        assert_eq!(fix_target("v1.0.0", &["v1.0.3"]).as_deref(), Some("v1.0.3"));
        assert_eq!(fix_target("abc", &["1.0"]), None);
    }

    #[test]
    fn plan_without_scanner() {
        let md = generate(
            "p",
            "legacy",
            "abc",
            &report(),
            &Security::unavailable("trivy", "no instalado"),
            &[],
        );
        assert!(md.contains("Ejecutar el análisis de vulnerabilidades: no se pudo (no instalado)"));
    }
}
