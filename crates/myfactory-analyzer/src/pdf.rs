//! Informe de auditoría en PDF con Typst.
//!
//! La plantilla (`report/report.typ`) es fija y lee los datos de
//! `report.json`, así nada del código analizado se interpreta como marcado.
//! Typst incluye sus fuentes y no usa la red.

use std::time::Duration;

use anyhow::Context;

const TEMPLATE: &str = include_str!("../report/report.typ");

#[derive(Clone, Debug)]
pub struct TypstConfig {
    /// Binario (`TYPST_BIN`, por defecto `typst`).
    pub bin: String,
    pub timeout: Duration,
}

impl Default for TypstConfig {
    fn default() -> Self {
        Self {
            bin: "typst".into(),
            timeout: Duration::from_secs(120),
        }
    }
}

/// Error de generación: el binario no está (no es un fallo del análisis) u
/// otro problema.
#[derive(Debug, thiserror::Error)]
pub enum PdfError {
    #[error("Typst is not installed in this environment")]
    NotInstalled,
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// Genera el PDF. `report` es el informe completo (con `security`).
pub async fn render(
    project: &str,
    report: &serde_json::Value,
    config: &TypstConfig,
) -> Result<Vec<u8>, PdfError> {
    let dir = tempfile::tempdir().context("could not create the temporary folder")?;
    let data = serde_json::json!({ "project": project, "report": report });
    tokio::fs::write(
        dir.path().join("report.json"),
        serde_json::to_vec(&data).context("JSON")?,
    )
    .await
    .context("could not write report.json")?;
    tokio::fs::write(dir.path().join("report.typ"), TEMPLATE)
        .await
        .context("could not write the template")?;
    let out = dir.path().join("report.pdf");
    let mut cmd = tokio::process::Command::new(&config.bin);
    cmd.arg("compile")
        .arg("--root")
        .arg(dir.path())
        .arg(dir.path().join("report.typ"))
        .arg(&out)
        // Sin fuentes del sistema: siempre las mismas, dentro de Docker y fuera.
        .env("TYPST_IGNORE_SYSTEM_FONTS", "true")
        .kill_on_drop(true);
    let output = match tokio::time::timeout(config.timeout, cmd.output()).await {
        Err(_) => {
            return Err(
                anyhow::anyhow!("Typst took more than {} s", config.timeout.as_secs()).into(),
            );
        }
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(PdfError::NotInstalled);
        }
        Ok(r) => r.context("could not run Typst")?,
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(anyhow::anyhow!(
            "Typst failed: {}",
            stderr.chars().take(2000).collect::<String>()
        )
        .into());
    }
    Ok(tokio::fs::read(&out)
        .await
        .context("could not read the PDF")?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_binary() {
        let r = render(
            "p",
            &serde_json::json!({}),
            &TypstConfig {
                bin: "typst-que-no-existe".into(),
                ..Default::default()
            },
        )
        .await;
        assert!(matches!(r, Err(PdfError::NotInstalled)));
    }
}
