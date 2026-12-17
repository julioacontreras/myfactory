//! GitHub: el token con el que myfactory-runner sube los cambios de las tasks
//! external y lanza los workflows de despliegue.
//!
//! Se configura con el valor del proyecto `GITHUB_TOKEN` (secreto). Sin él,
//! el runner usa lo que tenga configurado su equipo (`git` y `gh`).

use std::time::Duration;

pub const TOKEN: &str = "GITHUB_TOKEN";

/// Comprueba el token contra GitHub. Devuelve a quién pertenece y lo que le
/// falta, o por qué no vale.
pub async fn check(token: &str) -> Result<String, String> {
    let response = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("myfactory-ticket")
        .build()
        .map_err(|e| e.to_string())?
        .get("https://api.github.com/user")
        .bearer_auth(token)
        .header("accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("GitHub no responde: {e}"))?;
    let status = response.status();
    // Solo los tokens clásicos dicen sus permisos.
    let scopes = response
        .headers()
        .get("x-oauth-scopes")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if !status.is_success() {
        return Err(match status.as_u16() {
            401 => format!("GitHub rechazó {TOKEN}: no es válido o ha caducado"),
            403 => {
                format!("GitHub no deja usar {TOKEN} (403): ¿falta autorizarlo en la organización?")
            }
            _ => format!("GitHub respondió {status}"),
        });
    }
    let login = response
        .json::<serde_json::Value>()
        .await
        .ok()
        .and_then(|v| v["login"].as_str().map(str::to_owned))
        .unwrap_or_default();
    verdict(&login, scopes.as_deref())
}

/// Qué decir de un token válido según sus permisos (`None`: token
/// fine-grained, que no los dice).
fn verdict(login: &str, scopes: Option<&str>) -> Result<String, String> {
    let Some(scopes) = scopes else {
        return Ok(format!(
            "Conectado como {login}. Es un token fine-grained: comprueba que tiene los repositorios del proyecto con Contents y Actions en «Read and write»"
        ));
    };
    let has = |s: &str| scopes.split(',').any(|x| x.trim() == s);
    if !has("repo") {
        return Err(format!(
            "{TOKEN} es de {login}, pero le falta el permiso «repo»: sin él no se puede subir ni desplegar"
        ));
    }
    Ok(if has("workflow") {
        format!("Conectado como {login}, con permiso para subir cambios y lanzar las actions")
    } else {
        format!(
            "Conectado como {login}. Puede subir cambios y lanzar las actions; sin el permiso «workflow» no podrá subir cambios en los propios archivos de .github/workflows"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdicts() {
        assert!(
            verdict("ana", Some("repo, workflow"))
                .unwrap()
                .contains("ana")
        );
        assert!(verdict("ana", Some("repo")).unwrap().contains("«workflow»"));
        assert!(
            verdict("ana", Some("read:org, gist"))
                .unwrap_err()
                .contains("«repo»")
        );
        assert!(verdict("ana", Some("")).is_err());
        assert!(verdict("ana", None).unwrap().contains("fine-grained"));
    }
}
