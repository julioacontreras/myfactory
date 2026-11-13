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
