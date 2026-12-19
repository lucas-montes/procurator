//! Random secrets and their digests. Why digests: the store never keeps a
//! token or session id that would log someone in (repohub does the same).

use sha2::{Digest, Sha256};

/// 32 random bytes as hex.
pub fn random() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes)?;
    Ok(hex::encode(bytes))
}

/// The SHA-256 of `secret`, as hex.
pub fn digest(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}
