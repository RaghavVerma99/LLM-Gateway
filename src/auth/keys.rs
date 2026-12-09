use rand::distributions::{Alphanumeric, DistString};
use sha2::{Digest, Sha256};

/// Prefix for gateway-issued client keys. Distinct from the upstream
/// provider key (`UPSTREAM_API_KEY`) on purpose.
pub const KEY_PREFIX: &str = "sk-gw-";

/// Generate a new client API key. The raw value is shown exactly once and
/// only its hash is stored.
pub fn generate_key() -> String {
    let body = Alphanumeric.sample_string(&mut rand::thread_rng(), 40);
    format!("{KEY_PREFIX}{body}")
}

/// SHA-256 hex hash used for storage/lookup. Client keys have high entropy,
/// so a fast hash is appropriate (unlike user passwords).
pub fn hash_key(raw: &str) -> String {
    hex::encode(Sha256::digest(raw.as_bytes()))
}

/// Display prefix stored alongside the hash, e.g. `sk-gw-Ab3dEf9`.
pub fn display_prefix(raw: &str) -> String {
    raw.chars().take(KEY_PREFIX.len() + 8).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_keys_have_prefix_and_entropy() {
        let a = generate_key();
        let b = generate_key();
        assert!(a.starts_with(KEY_PREFIX));
        assert_eq!(a.len(), KEY_PREFIX.len() + 40);
        assert_ne!(a, b);
    }

    #[test]
    fn hashing_is_stable_and_not_reversible() {
        let key = generate_key();
        assert_eq!(hash_key(&key), hash_key(&key));
        assert_eq!(hash_key(&key).len(), 64);
        assert!(!hash_key(&key).contains(&key));
    }
}
