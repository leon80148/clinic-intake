use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};

const ENC_PREFIX: &str = "enc:v1:";
const KEY_DOMAIN: &[u8] = b"clinic-intake-settings-aes256gcm-v1:";
// Preserved only so existing installations encrypted with the legacy domain still decrypt cleanly.
const LEGACY_KEY_DOMAIN: &[u8] = b"anchia-intake-settings-aes256gcm-v1:";
const NONCE_LEN: usize = 12;

fn derive_key_with_domain(hash_secret: &str, domain: &[u8]) -> Result<[u8; 32], String> {
    if hash_secret.trim().is_empty() {
        return Err("INTAKE_HASH_SECRET is required to encrypt or decrypt settings".to_string());
    }
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(hash_secret.as_bytes());
    let digest = hasher.finalize();
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest);
    Ok(key)
}

pub fn encrypt_secret(hash_secret: &str, plaintext: &str) -> Result<String, String> {
    let key = derive_key_with_domain(hash_secret, KEY_DOMAIN)?;
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|err| format!("failed to initialize AES-256-GCM cipher: {err}"))?;

    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);

    let ciphertext = cipher
        .encrypt(nonce, plaintext.as_bytes())
        .map_err(|_| "failed to encrypt setting secret".to_string())?;

    let mut payload = Vec::with_capacity(NONCE_LEN + ciphertext.len());
    payload.extend_from_slice(&nonce_bytes);
    payload.extend_from_slice(&ciphertext);

    Ok(format!("{ENC_PREFIX}{}", BASE64.encode(payload)))
}

pub fn decrypt_secret(hash_secret: &str, encoded: &str) -> Result<String, String> {
    let raw_b64 = encoded
        .strip_prefix(ENC_PREFIX)
        .ok_or_else(|| "invalid encrypted secret format".to_string())?;
    let payload = BASE64
        .decode(raw_b64)
        .map_err(|_| "invalid base64 secret payload".to_string())?;
    if payload.len() < NONCE_LEN + 16 {
        return Err("encrypted secret payload is too short".to_string());
    }

    let (nonce_bytes, ciphertext) = payload.split_at(NONCE_LEN);
    let nonce = Nonce::from_slice(nonce_bytes);

    for domain in [KEY_DOMAIN, LEGACY_KEY_DOMAIN] {
        let key = derive_key_with_domain(hash_secret, domain)?;
        let cipher = Aes256Gcm::new_from_slice(&key)
            .map_err(|err| format!("failed to initialize AES-256-GCM cipher: {err}"))?;
        if let Ok(plaintext) = cipher.decrypt(nonce, ciphertext) {
            return String::from_utf8(plaintext)
                .map_err(|_| "decrypted secret is not valid UTF-8".to_string());
        }
    }

    Err("failed to decrypt setting secret".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_encrypts_with_random_nonce() {
        let secret = "test-hash-secret-32-bytes-minimum";
        let plaintext = "sk-live-secret-token-1234";

        let enc1 = encrypt_secret(secret, plaintext).expect("encrypt 1");
        let enc2 = encrypt_secret(secret, plaintext).expect("encrypt 2");
        assert!(enc1.starts_with(ENC_PREFIX));
        assert!(enc2.starts_with(ENC_PREFIX));
        assert_ne!(enc1, enc2);
        assert!(!enc1.contains(plaintext));

        assert_eq!(decrypt_secret(secret, &enc1).expect("decrypt 1"), plaintext);
        assert_eq!(decrypt_secret(secret, &enc2).expect("decrypt 2"), plaintext);
    }

    #[test]
    fn wrong_secret_and_tampered_payload_fail() {
        let enc = encrypt_secret("secret-a", "smtp-app-pass").expect("encrypt");
        assert!(decrypt_secret("secret-b", &enc).is_err());
        assert!(decrypt_secret("secret-a", "plaintext-not-encrypted").is_err());

        let mut bytes = BASE64
            .decode(enc.strip_prefix(ENC_PREFIX).unwrap())
            .unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xFF;
        let tampered = format!("{ENC_PREFIX}{}", BASE64.encode(bytes));
        assert!(decrypt_secret("secret-a", &tampered).is_err());
    }

    #[test]
    fn empty_hash_secret_is_rejected() {
        assert!(encrypt_secret("   ", "abc").is_err());
        assert!(decrypt_secret("", "enc:v1:AAAA").is_err());
    }

    #[test]
    fn legacy_domain_ciphertext_still_decrypts() {
        let secret = "legacy-secret-32-bytes-minimum!!";
        let plaintext = "sk-legacy-value-999";
        let key = derive_key_with_domain(secret, LEGACY_KEY_DOMAIN).unwrap();
        let cipher = Aes256Gcm::new_from_slice(&key).unwrap();
        let nonce_bytes = [7u8; NONCE_LEN];
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ciphertext = cipher.encrypt(nonce, plaintext.as_bytes()).unwrap();
        let mut payload = Vec::with_capacity(NONCE_LEN + ciphertext.len());
        payload.extend_from_slice(&nonce_bytes);
        payload.extend_from_slice(&ciphertext);
        let encoded = format!("{ENC_PREFIX}{}", BASE64.encode(payload));

        assert_eq!(decrypt_secret(secret, &encoded).unwrap(), plaintext);
        assert!(decrypt_secret("wrong-secret", &encoded).is_err());
    }
}
