//! Cifrado de secretos con age (clave pública X25519).
//!
//! myfactory-api solo tiene la clave pública: cifra el valor antes de
//! enviarlo a myfactory-memory, que lo guarda tal cual. Solo los servicios que
//! usan el secreto tienen la clave privada.

use std::str::FromStr;

pub fn parse_recipient(key: &str) -> anyhow::Result<age::x25519::Recipient> {
    age::x25519::Recipient::from_str(key.trim())
        .map_err(|e| anyhow::anyhow!("clave pública age no válida: {e}"))
}

/// Cifra `plaintext` para la clave pública `key` (formato binario de age).
pub fn encrypt(plaintext: &[u8], key: &str) -> anyhow::Result<Vec<u8>> {
    let recipient = parse_recipient(key)?;
    age::encrypt(&recipient, plaintext).map_err(|e| anyhow::anyhow!("no se pudo cifrar: {e}"))
}

/// Crea un par de claves age en `dir`: `age.key` (privada, permisos 0600) y
/// `age.pub` (pública). No sobrescribe claves que ya existan.
pub fn keygen(dir: &std::path::Path) -> anyhow::Result<()> {
    use age::secrecy::ExposeSecret;
    use std::io::Write;
    let key = dir.join("age.key");
    let public = dir.join("age.pub");
    if key.exists() || public.exists() {
        anyhow::bail!("ya existen claves en {}; no se sobrescriben", dir.display());
    }
    std::fs::create_dir_all(dir)?;
    let identity = age::x25519::Identity::generate();
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options.open(&key)?;
    writeln!(f, "{}", identity.to_string().expose_secret())?;
    std::fs::write(&public, format!("{}\n", identity.to_public()))?;
    println!(
        "clave privada: {}\nclave pública: {}",
        key.display(),
        public.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_private_key_decrypts() {
        let identity = age::x25519::Identity::generate();
        let public = identity.to_public().to_string();
        let sealed = encrypt(b"s3cr3t", &public).unwrap();
        assert!(sealed.starts_with(b"age-encryption.org/v1\n"));
        assert_eq!(age::decrypt(&identity, &sealed).unwrap(), b"s3cr3t");

        let other = age::x25519::Identity::generate();
        assert!(age::decrypt(&other, &sealed).is_err());
        assert!(encrypt(b"x", "no-es-una-clave").is_err());
    }
}
