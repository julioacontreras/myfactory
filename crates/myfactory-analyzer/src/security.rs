//! Vulnerabilidades con Trivy: dependencias con CVE conocidos (a partir de los
//! ficheros de bloqueo), secretos escritos en el código y errores de
//! configuración (Dockerfile, Compose, Kubernetes, Terraform...).
//!
//! Trivy corre dentro del contenedor y no envía el código ni la lista de
//! dependencias a ningún sitio: solo descarga su base de datos de
//! vulnerabilidades (que se guarda en una caché). Del secreto encontrado solo
//! se guardan la regla, el fichero y la línea, nunca el valor.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Hallazgos de cada tipo que se guardan en el informe.
pub const MAX_FINDINGS: usize = 300;

#[derive(Clone, Debug)]
pub struct TrivyConfig {
    /// Binario (`TRIVY_BIN`, por defecto `trivy`).
    pub bin: String,
    /// Caché de la base de datos (`TRIVY_CACHE_DIR`).
    pub cache_dir: Option<String>,
    pub timeout: Duration,
}

impl Default for TrivyConfig {
    fn default() -> Self {
        Self {
            bin: "trivy".into(),
            cache_dir: None,
            timeout: Duration::from_secs(600),
        }
    }
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Vulnerability {
    pub id: String,
    pub package: String,
    pub installed_version: String,
    /// Versión que lo corrige ('' si no hay).
    pub fixed_version: String,
    pub severity: String,
    pub title: String,
    pub url: String,
    /// Fichero de bloqueo o manifiesto donde está la dependencia.
    pub target: String,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Secret {
    pub rule: String,
    pub category: String,
    pub severity: String,
    pub title: String,
    pub file: String,
    pub line: u32,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Misconfiguration {
    pub id: String,
    pub severity: String,
    pub title: String,
    pub message: String,
    pub resolution: String,
    pub file: String,
    pub line: u32,
    pub url: String,
}

#[derive(Serialize, Debug, Clone, PartialEq, Default)]
pub struct Security {
    /// Se pudo ejecutar el escáner.
    pub available: bool,
    pub scanner: String,
    /// Motivo si no se pudo ejecutar.
    pub error: String,
    /// Número de hallazgos por gravedad (CRITICAL, HIGH, MEDIUM, LOW, UNKNOWN), de todos los tipos.
    pub by_severity: BTreeMap<String, usize>,
    pub vulnerability_count: usize,
    pub secret_count: usize,
    pub misconfiguration_count: usize,
    /// Ordenados de más a menos grave.
    pub vulnerabilities: Vec<Vulnerability>,
    pub secrets: Vec<Secret>,
    pub misconfigurations: Vec<Misconfiguration>,
}

impl Security {
    pub fn unavailable(scanner: &str, error: impl Into<String>) -> Self {
        Self {
            scanner: scanner.into(),
            error: error.into(),
            ..Default::default()
        }
    }

    /// Los hallazgos de una subcarpeta, con las rutas relativas a ella.
    /// `prefix` vacío = todo. Los totales se recalculan con lo que queda.
    pub fn scoped(&self, prefix: &str) -> Self {
        let prefix = prefix.trim_matches('/');
        if prefix.is_empty() || !self.available {
            return self.clone();
        }
        let dir = format!("{prefix}/");
        let strip = |p: &str| p.strip_prefix(&dir).map(str::to_owned);
        let mut out = Self {
            available: true,
            scanner: self.scanner.clone(),
            ..Default::default()
        };
        for v in &self.vulnerabilities {
            if let Some(target) = strip(&v.target) {
                *out.by_severity.entry(v.severity.clone()).or_default() += 1;
                out.vulnerabilities.push(Vulnerability {
                    target,
                    ..v.clone()
                });
            }
        }
        for s in &self.secrets {
            if let Some(file) = strip(&s.file) {
                *out.by_severity.entry(s.severity.clone()).or_default() += 1;
                out.secrets.push(Secret { file, ..s.clone() });
            }
        }
        for m in &self.misconfigurations {
            if let Some(file) = strip(&m.file) {
                *out.by_severity.entry(m.severity.clone()).or_default() += 1;
                out.misconfigurations
                    .push(Misconfiguration { file, ..m.clone() });
            }
        }
        out.vulnerability_count = out.vulnerabilities.len();
        out.secret_count = out.secrets.len();
        out.misconfiguration_count = out.misconfigurations.len();
        out
    }

    /// Hallazgos críticos o altos de cualquier tipo.
    pub fn critical_or_high(&self) -> usize {
        ["CRITICAL", "HIGH"]
            .iter()
            .map(|s| self.by_severity.get(*s).copied().unwrap_or(0))
            .sum()
    }
}

// --- Formato JSON de Trivy (solo los campos que se usan) ----------------------

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct TrivyReport {
    results: Vec<TrivyResult>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct TrivyResult {
    target: String,
    vulnerabilities: Vec<TrivyVuln>,
    secrets: Vec<TrivySecret>,
    misconfigurations: Vec<TrivyMisconf>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct TrivyVuln {
    #[serde(rename = "VulnerabilityID")]
    vulnerability_id: String,
    pkg_name: String,
    installed_version: String,
    fixed_version: String,
    severity: String,
    title: String,
    #[serde(rename = "PrimaryURL")]
    primary_url: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct TrivySecret {
    #[serde(rename = "RuleID")]
    rule_id: String,
    category: String,
    severity: String,
    title: String,
    start_line: u32,
    // `Match` (el texto con el secreto) no se lee a propósito.
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct TrivyMisconf {
    #[serde(rename = "ID")]
    id: String,
    severity: String,
    title: String,
    message: String,
    resolution: String,
    status: String,
    #[serde(rename = "PrimaryURL")]
    primary_url: String,
    cause_metadata: CauseMetadata,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct CauseMetadata {
    start_line: u32,
}

fn severity_rank(s: &str) -> u8 {
    match s {
        "CRITICAL" => 0,
        "HIGH" => 1,
        "MEDIUM" => 2,
        "LOW" => 3,
        _ => 4,
    }
}

fn severity(s: &str) -> String {
    let s = s.to_uppercase();
    if severity_rank(&s) < 4 {
        s
    } else {
        "UNKNOWN".into()
    }
}

/// Convierte la salida JSON de `trivy fs --format json`.
pub fn parse(json: &[u8]) -> Result<Security, serde_json::Error> {
    let report: TrivyReport = serde_json::from_slice(json)?;
    let mut out = Security {
        available: true,
        scanner: "trivy".into(),
        ..Default::default()
    };
    for r in report.results {
        for v in r.vulnerabilities {
            out.vulnerabilities.push(Vulnerability {
                id: v.vulnerability_id,
                package: v.pkg_name,
                installed_version: v.installed_version,
                fixed_version: v.fixed_version,
                severity: severity(&v.severity),
                title: v.title,
                url: v.primary_url,
                target: r.target.clone(),
            });
        }
        for s in r.secrets {
            out.secrets.push(Secret {
                rule: s.rule_id,
                category: s.category,
                severity: severity(&s.severity),
                title: s.title,
                file: r.target.clone(),
                line: s.start_line,
            });
        }
        for m in r
            .misconfigurations
            .into_iter()
            .filter(|m| m.status == "FAIL")
        {
            out.misconfigurations.push(Misconfiguration {
                id: m.id,
                severity: severity(&m.severity),
                title: m.title,
                message: m.message,
                resolution: m.resolution,
                file: r.target.clone(),
                line: m.cause_metadata.start_line,
                url: m.primary_url,
            });
        }
    }
    // La misma vulnerabilidad del mismo paquete puede salir en varios ficheros.
    out.vulnerabilities.sort_by(|a, b| {
        (severity_rank(&a.severity), &a.package, &a.id, &a.target).cmp(&(
            severity_rank(&b.severity),
            &b.package,
            &b.id,
            &b.target,
        ))
    });
    out.vulnerabilities.dedup_by(|a, b| {
        a.id == b.id && a.package == b.package && a.installed_version == b.installed_version
    });
    out.secrets.sort_by_key(|s| severity_rank(&s.severity));
    out.misconfigurations
        .sort_by_key(|m| severity_rank(&m.severity));

    let severities = out
        .vulnerabilities
        .iter()
        .map(|v| &v.severity)
        .chain(out.secrets.iter().map(|s| &s.severity))
        .chain(out.misconfigurations.iter().map(|m| &m.severity));
    for s in severities {
        *out.by_severity.entry(s.clone()).or_default() += 1;
    }
    out.vulnerability_count = out.vulnerabilities.len();
    out.secret_count = out.secrets.len();
    out.misconfiguration_count = out.misconfigurations.len();
    out.vulnerabilities.truncate(MAX_FINDINGS);
    out.secrets.truncate(MAX_FINDINGS);
    out.misconfigurations.truncate(MAX_FINDINGS);
    Ok(out)
}

/// Ejecuta Trivy sobre `root`. Si no está instalado o falla, el análisis
/// sigue y el informe lo indica.
pub async fn scan(root: &Path, config: &TrivyConfig) -> Security {
    let mut cmd = tokio::process::Command::new(&config.bin);
    cmd.args([
        "fs",
        "--quiet",
        "--format",
        "json",
        "--scanners",
        "vuln,secret,misconfig",
        "--skip-dirs",
        "**/node_modules,**/vendor,**/.git",
    ]);
    // Sin comprobación de versión ni telemetría. Por variables de entorno, que
    // Trivy ignora si no las conoce (un flag desconocido lo haría fallar).
    cmd.env("TRIVY_SKIP_VERSION_CHECK", "true")
        .env("TRIVY_DISABLE_TELEMETRY", "true");
    if let Some(dir) = &config.cache_dir {
        cmd.args(["--cache-dir", dir]);
    }
    cmd.arg(root).kill_on_drop(true);
    let output = match tokio::time::timeout(config.timeout, cmd.output()).await {
        Err(_) => {
            return Security::unavailable(
                "trivy",
                format!("Trivy tardó más de {} s", config.timeout.as_secs()),
            );
        }
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            return Security::unavailable("trivy", "Trivy no está instalado en este entorno");
        }
        Ok(Err(e)) => {
            return Security::unavailable("trivy", format!("no se pudo ejecutar Trivy: {e}"));
        }
        Ok(Ok(o)) => o,
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let last = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        tracing::warn!(stderr = %stderr, "Trivy falló");
        return Security::unavailable(
            "trivy",
            format!(
                "Trivy falló: {}",
                last.chars().take(300).collect::<String>()
            ),
        );
    }
    match parse(&output.stdout) {
        Ok(s) => s,
        Err(e) => Security::unavailable("trivy", format!("salida de Trivy no válida: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
  "SchemaVersion": 2,
  "ArtifactName": "/w/legacy",
  "ArtifactType": "filesystem",
  "Results": [
    {
      "Target": "package-lock.json",
      "Class": "lang-pkgs",
      "Type": "npm",
      "Vulnerabilities": [
        {"VulnerabilityID": "CVE-2022-23529", "PkgName": "jsonwebtoken", "InstalledVersion": "8.5.1",
         "FixedVersion": "9.0.0", "Severity": "HIGH", "Title": "jsonwebtoken: insecure input validation",
         "PrimaryURL": "https://avd.aquasec.com/nvd/cve-2022-23529"},
        {"VulnerabilityID": "CVE-2024-0001", "PkgName": "lodash", "InstalledVersion": "4.17.20",
         "FixedVersion": "", "Severity": "CRITICAL", "Title": "lodash: prototype pollution"}
      ]
    },
    {
      "Target": "api/package-lock.json",
      "Class": "lang-pkgs",
      "Vulnerabilities": [
        {"VulnerabilityID": "CVE-2022-23529", "PkgName": "jsonwebtoken", "InstalledVersion": "8.5.1",
         "FixedVersion": "9.0.0", "Severity": "HIGH", "Title": "jsonwebtoken: insecure input validation"}
      ]
    },
    {
      "Target": "src/config.ts",
      "Class": "secret",
      "Secrets": [
        {"RuleID": "aws-access-key-id", "Category": "AWS", "Severity": "CRITICAL",
         "Title": "AWS Access Key ID", "StartLine": 3, "EndLine": 3, "Match": "const k = \"AKIA****\""}
      ]
    },
    {
      "Target": "Dockerfile",
      "Class": "config",
      "Type": "dockerfile",
      "Misconfigurations": [
        {"Type": "Dockerfile Security Check", "ID": "DS002", "AVDID": "AVD-DS-0002",
         "Title": "Image user should not be 'root'", "Message": "Specify at least 1 USER command",
         "Resolution": "Add 'USER <non root user name>' line to the Dockerfile", "Severity": "HIGH",
         "PrimaryURL": "https://avd.aquasec.com/misconfig/ds002", "Status": "FAIL",
         "CauseMetadata": {"StartLine": 1, "EndLine": 1}},
        {"ID": "DS026", "Title": "No HEALTHCHECK", "Severity": "LOW", "Status": "PASS"}
      ]
    }
  ]
}"#;

    #[test]
    fn parses_trivy_output() {
        let s = parse(SAMPLE.as_bytes()).unwrap();
        assert!(s.available);
        assert_eq!(
            s.vulnerability_count, 2,
            "el mismo CVE en dos ficheros cuenta una vez"
        );
        assert_eq!(s.vulnerabilities[0].severity, "CRITICAL");
        assert_eq!(s.vulnerabilities[1].fixed_version, "9.0.0");
        assert_eq!(s.secret_count, 1);
        assert_eq!(
            (s.secrets[0].file.as_str(), s.secrets[0].line),
            ("src/config.ts", 3)
        );
        assert_eq!(s.misconfiguration_count, 1, "solo los FAIL");
        assert_eq!(s.misconfigurations[0].id, "DS002");
        assert_eq!(s.by_severity["CRITICAL"], 2);
        assert_eq!(s.by_severity["HIGH"], 2);
        assert_eq!(s.critical_or_high(), 4);
        // El valor del secreto no aparece en ningún sitio.
        assert!(!serde_json::to_string(&s).unwrap().contains("AKIA"));
    }

    #[test]
    fn empty_results() {
        let s = parse(br#"{"SchemaVersion":2,"ArtifactName":"x"}"#).unwrap();
        assert!(s.available);
        assert_eq!(s.vulnerability_count, 0);
    }

    #[tokio::test]
    async fn missing_binary_is_not_fatal() {
        let s = scan(
            Path::new("."),
            &TrivyConfig {
                bin: "trivy-que-no-existe".into(),
                ..Default::default()
            },
        )
        .await;
        assert!(!s.available);
        assert!(s.error.contains("no está instalado"), "{}", s.error);
    }
}
