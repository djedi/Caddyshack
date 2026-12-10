//! AES-256-GCM secret storage: base64(nonce(12) || ciphertext || tag(16)).

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use openssl::symm::{decrypt_aead, encrypt_aead, Cipher};
use rand::RngCore;

const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

/// Derive a 32-byte key from the `SECRET_KEY` env value (SHA-256).
pub fn key_from_secret(secret: &str) -> [u8; 32] {
    openssl::sha::sha256(secret.as_bytes())
}

pub fn encrypt(key: &[u8; 32], plain: &str) -> String {
    let mut nonce = [0u8; NONCE_LEN];
    rand::thread_rng().fill_bytes(&mut nonce);
    let mut tag = [0u8; TAG_LEN];
    let ct = encrypt_aead(Cipher::aes_256_gcm(), key, Some(&nonce), &[], plain.as_bytes(), &mut tag)
        .expect("AES-256-GCM encryption failed");
    let mut out = Vec::with_capacity(NONCE_LEN + ct.len() + TAG_LEN);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    out.extend_from_slice(&tag);
    B64.encode(out)
}

pub fn decrypt(key: &[u8; 32], b64: &str) -> anyhow::Result<String> {
    let raw = B64.decode(b64.trim())?;
    if raw.len() < NONCE_LEN + TAG_LEN {
        anyhow::bail!("ciphertext too short");
    }
    let (nonce, rest) = raw.split_at(NONCE_LEN);
    let (ct, tag) = rest.split_at(rest.len() - TAG_LEN);
    let plain = decrypt_aead(Cipher::aes_256_gcm(), key, Some(nonce), &[], ct, tag)
        .map_err(|_| anyhow::anyhow!("decryption failed (wrong SECRET_KEY?)"))?;
    Ok(String::from_utf8(plain)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let k = key_from_secret("s3cret");
        let e = encrypt(&k, "hello");
        assert_ne!(e, encrypt(&k, "hello"), "nonce must be random");
        assert_eq!(decrypt(&k, &e).unwrap(), "hello");
        assert!(decrypt(&key_from_secret("other"), &e).is_err());
        assert!(decrypt(&k, "AAAA").is_err());
    }
}
