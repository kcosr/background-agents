use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit, OsRng, rand_core::RngCore},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone)]
pub struct SecretCipher {
    cipher: Aes256Gcm,
}

impl SecretCipher {
    pub fn new(key: [u8; 32]) -> Self {
        Self {
            cipher: Aes256Gcm::new(&key.into()),
        }
    }

    pub fn encrypt(&self, plaintext: &str) -> anyhow::Result<EncryptedSecret> {
        let mut nonce = [0_u8; 12];
        OsRng.fill_bytes(&mut nonce);
        let ciphertext = self
            .cipher
            .encrypt(Nonce::from_slice(&nonce), plaintext.as_bytes())
            .map_err(|_| anyhow::anyhow!("failed to encrypt secret"))?;
        Ok(EncryptedSecret {
            nonce: STANDARD.encode(nonce),
            ciphertext: STANDARD.encode(ciphertext),
        })
    }

    pub fn decrypt(&self, encrypted: &EncryptedSecret) -> anyhow::Result<String> {
        let nonce = STANDARD
            .decode(&encrypted.nonce)
            .map_err(|_| anyhow::anyhow!("stored secret nonce is invalid"))?;
        let ciphertext = STANDARD
            .decode(&encrypted.ciphertext)
            .map_err(|_| anyhow::anyhow!("stored secret ciphertext is invalid"))?;
        let plaintext = self
            .cipher
            .decrypt(Nonce::from_slice(&nonce), ciphertext.as_ref())
            .map_err(|_| anyhow::anyhow!("failed to decrypt secret"))?;
        String::from_utf8(plaintext).map_err(Into::into)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EncryptedSecret {
    pub nonce: String,
    pub ciphertext: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SetSecretsRequest {
    pub secrets: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SecretListResponse {
    pub secrets: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RepoSecretListResponse {
    pub repo: String,
    pub secrets: Vec<String>,
    pub global_secrets: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SetSecretsResponse {
    pub status: String,
    pub keys: Vec<String>,
    pub created: usize,
    pub updated: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeleteSecretResponse {
    pub status: String,
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretWriteResult {
    pub keys: Vec<String>,
    pub created: usize,
    pub updated: usize,
}

pub fn normalize_secret_key(key: &str) -> String {
    key.trim().to_ascii_uppercase()
}

pub fn validate_secret_key(key: &str) -> anyhow::Result<()> {
    let normalized = normalize_secret_key(key);
    if normalized.is_empty() {
        anyhow::bail!("Secret key cannot be empty");
    }

    let mut chars = normalized.chars();
    let Some(first) = chars.next() else {
        anyhow::bail!("Secret key cannot be empty");
    };
    if !(first == '_' || first.is_ascii_uppercase()) {
        anyhow::bail!("Secret key must start with A-Z or _");
    }
    if !chars.all(|ch| ch == '_' || ch.is_ascii_uppercase() || ch.is_ascii_digit()) {
        anyhow::bail!("Secret key may contain only A-Z, 0-9, and _");
    }
    Ok(())
}

pub fn normalize_and_validate_secrets(
    secrets: BTreeMap<String, String>,
) -> anyhow::Result<BTreeMap<String, String>> {
    let mut normalized = BTreeMap::new();
    for (key, value) in secrets {
        let normalized_key = normalize_secret_key(&key);
        validate_secret_key(&normalized_key)?;
        normalized.insert(normalized_key, value);
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypts_and_decrypts_secret_values() {
        let cipher = SecretCipher::new([7; 32]);
        let encrypted = cipher.encrypt("secret-value").unwrap();
        assert_ne!(encrypted.ciphertext, "secret-value");
        assert_eq!(cipher.decrypt(&encrypted).unwrap(), "secret-value");
    }

    #[test]
    fn normalizes_and_validates_secret_keys() {
        let mut secrets = BTreeMap::new();
        secrets.insert("anthropic_api_key".to_string(), "value".to_string());
        let normalized = normalize_and_validate_secrets(secrets).unwrap();
        assert!(normalized.contains_key("ANTHROPIC_API_KEY"));
        assert!(validate_secret_key("1_BAD").is_err());
    }
}
