//! The audit log's hash chain.
//!
//! Each entry's hash is `SHA-256(prev_hash || canonical(at, actor, action, detail))`
//! (`docs/software-plan.md` section 8). The first entry links to [`GENESIS_HASH`].
//! Everything here is pure: reading and writing rows is the `store` crate's job.

use std::fmt;

use sha2::{Digest, Sha256};

/// Hex length of a SHA-256 digest.
pub const HASH_HEX_LEN: usize = 64;

/// The `prev_hash` of the first entry in a chain.
pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// One audit log row as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRecord {
    pub id: i64,
    /// UTC time of the entry (ISO 8601). Covered by the hash.
    pub at: String,
    pub actor: String,
    pub action: String,
    pub detail: String,
    pub prev_hash: String,
    pub hash: String,
}

/// Why a chain failed to verify. `id` is the offending record's id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChainError {
    /// The record does not link to the hash before it (or to genesis for the first).
    BrokenLink { id: i64 },
    /// The stored hash does not match the record's contents.
    BadHash { id: i64 },
}

impl fmt::Display for ChainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BrokenLink { id } => {
                write!(f, "audit entry {id} does not link to its predecessor")
            }
            Self::BadHash { id } => write!(f, "audit entry {id} does not match its stored hash"),
        }
    }
}

impl std::error::Error for ChainError {}

/// Lowercase hex SHA-256 of `data`.
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    hex_lower(&Sha256::digest(data))
}

/// Hash of one entry. Each field is length-prefixed so that, for example,
/// `("ab", "c")` and `("a", "bc")` cannot collide.
#[must_use]
pub fn entry_hash(prev_hash: &str, at: &str, actor: &str, action: &str, detail: &str) -> String {
    let mut hasher = Sha256::new();
    for field in [prev_hash, at, actor, action, detail] {
        hasher.update((field.len() as u64).to_be_bytes());
        hasher.update(field.as_bytes());
    }
    hex_lower(&hasher.finalize())
}

/// Checks that `records` (in id order) form an unbroken chain from genesis.
/// An empty chain is valid.
///
/// # Errors
///
/// Returns the first record that fails to link or whose hash does not match.
pub fn verify_chain<'a>(
    records: impl IntoIterator<Item = &'a AuditRecord>,
) -> Result<(), ChainError> {
    let mut expected_prev = GENESIS_HASH;
    for record in records {
        if record.prev_hash != expected_prev {
            return Err(ChainError::BrokenLink { id: record.id });
        }
        let recomputed = entry_hash(
            &record.prev_hash,
            &record.at,
            &record.actor,
            &record.action,
            &record.detail,
        );
        if record.hash != recomputed {
            return Err(ChainError::BadHash { id: record.id });
        }
        expected_prev = &record.hash;
    }
    Ok(())
}

pub(crate) fn hex_lower(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn build_chain(entries: &[(String, String, String)]) -> Vec<AuditRecord> {
        let mut records = Vec::new();
        let mut prev = GENESIS_HASH.to_owned();
        for (index, (actor, action, detail)) in entries.iter().enumerate() {
            let at = format!("2026-01-01T00:00:{:02}.000Z", index % 60);
            let hash = entry_hash(&prev, &at, actor, action, detail);
            records.push(AuditRecord {
                id: i64::try_from(index).unwrap() + 1,
                at,
                actor: actor.clone(),
                action: action.clone(),
                detail: detail.clone(),
                prev_hash: prev,
                hash: hash.clone(),
            });
            prev = hash;
        }
        records
    }

    fn entries_strategy() -> impl Strategy<Value = Vec<(String, String, String)>> {
        prop::collection::vec((".{0,12}", ".{0,12}", ".{0,24}"), 1..12)
    }

    const AT: &str = "2026-01-01T00:00:00.000Z";

    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn genesis_is_a_full_length_hash() {
        assert_eq!(GENESIS_HASH.len(), HASH_HEX_LEN);
    }

    #[test]
    fn empty_chain_is_valid() {
        assert_eq!(verify_chain(&[]), Ok(()));
    }

    #[test]
    fn field_boundaries_cannot_be_shifted() {
        assert_ne!(
            entry_hash(GENESIS_HASH, AT, "ab", "c", "d"),
            entry_hash(GENESIS_HASH, AT, "a", "bc", "d")
        );
    }

    #[test]
    fn first_entry_must_link_to_genesis() {
        let mut chain = build_chain(&[("op".into(), "start".into(), String::new())]);
        chain[0].prev_hash = "1".repeat(HASH_HEX_LEN);
        assert_eq!(verify_chain(&chain), Err(ChainError::BrokenLink { id: 1 }));
    }

    #[test]
    fn removing_the_first_entry_is_detected() {
        let chain = build_chain(&[
            ("op".into(), "a".into(), String::new()),
            ("op".into(), "b".into(), String::new()),
        ]);
        assert_eq!(
            verify_chain(&chain[1..]),
            Err(ChainError::BrokenLink { id: 2 })
        );
    }

    proptest! {
        #[test]
        fn untouched_chain_verifies(entries in entries_strategy()) {
            prop_assert_eq!(verify_chain(&build_chain(&entries)), Ok(()));
        }

        #[test]
        fn editing_any_field_is_detected(
            entries in entries_strategy(),
            pick in any::<prop::sample::Index>(),
            field in 0usize..4,
        ) {
            let mut chain = build_chain(&entries);
            let index = pick.index(chain.len());
            let record = &mut chain[index];
            match field {
                0 => record.actor.push('x'),
                1 => record.action.push('x'),
                2 => record.detail.push('x'),
                _ => record.at.push('x'),
            }
            prop_assert_eq!(
                verify_chain(&chain),
                Err(ChainError::BadHash { id: chain[index].id })
            );
        }

        #[test]
        fn deleting_a_middle_entry_is_detected(entries in prop::collection::vec((".{0,8}", ".{0,8}", ".{0,8}"), 3..12), pick in any::<prop::sample::Index>()) {
            let mut chain = build_chain(&entries);
            // Remove any entry except the last, so a successor exists to expose the gap.
            let index = pick.index(chain.len() - 1);
            chain.remove(index);
            prop_assert!(verify_chain(&chain).is_err());
        }

        #[test]
        fn swapping_two_entries_is_detected(entries in prop::collection::vec((".{0,8}", ".{1,8}", ".{0,8}"), 2..10)) {
            // Distinct actions make every swap observable.
            let entries: Vec<_> = entries
                .into_iter()
                .enumerate()
                .map(|(i, (a, b, c))| (a, format!("{i}{b}"), c))
                .collect();
            let mut chain = build_chain(&entries);
            chain.swap(0, 1);
            prop_assert!(verify_chain(&chain).is_err());
        }
    }
}
