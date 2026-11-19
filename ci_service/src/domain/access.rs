//! Who is asking. Why: every read of a run or a log is checked against the
//! repo, in the application layer, whatever the caller (HTTP or in-process).

use sha2::{Digest, Sha256};

/// The digest of the token the post-receive hook presents to queue a run.
/// Why: the config holds only the SHA-256, so a leaked config leaks no token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookToken {
    digest: [u8; 32],
}

impl HookToken {
    /// Parse a hex SHA-256 digest: exactly 64 hex digits.
    #[must_use]
    pub fn from_sha256_hex(hex_digest: &str) -> Option<Self> {
        let mut digest = [0_u8; 32];
        hex::decode_to_slice(hex_digest, &mut digest).ok()?;
        Some(Self { digest })
    }

    /// Whether `presented` is the token. Why: every byte is compared, so the
    /// time taken does not reveal how much of a guess matched.
    #[must_use]
    pub fn matches(&self, presented: &str) -> bool {
        let actual = Sha256::digest(presented.as_bytes());
        let difference = self
            .digest
            .iter()
            .zip(actual.iter())
            .fold(0_u8, |acc, (expected, got)| acc | (expected ^ got));
        difference == 0
    }
}

/// What a request presented to prove who sent it. Opaque here: only the
/// `Access` adapter knows what a token means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Credential<'a> {
    /// Nothing.
    None,
    /// A bearer token (`Authorization: Bearer …`).
    Bearer(&'a str),
}

/// Who may read a repo's runs and logs without a credential, and which
/// cache its outputs go to by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    /// Anyone, anonymous included, reads it; outputs go to the public cache.
    Public,
    /// Only its owner and members read it; outputs go to the owner's cache.
    Private,
}

/// Who a credential belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    /// Nobody in particular: no credential, or one the adapter ignores.
    Anonymous,
    /// A known user, by name.
    User(String),
}
