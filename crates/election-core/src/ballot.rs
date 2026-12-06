//! The plaintext of a ballot, the inclusion hash and the receipt stamp.
//!
//! The browser seals a fixed-size plaintext to the election public key
//! (`docs/software-plan.md` section 8, M6 decisions 1 to 3 and 9). This module
//! is the pure side of that format: it builds and reads the plaintext and
//! computes the two values the server stores. It does no I/O and no
//! cryptography beyond hashing.
//!
//! Layout of the 256-byte plaintext, all integers big endian:
//!
//! | Bytes | Meaning |
//! | --- | --- |
//! | 0 | format version, 1 |
//! | 1..9 | `position_session_id` |
//! | 9..13 | choice: a nominee id, or 0 to abstain |
//! | 13..256 | random padding, ignored when reading |
//!
//! Sealed with a libsodium sealed box the payload is always 304 bytes (32-byte
//! ephemeral key, plaintext, 16-byte tag), so an abstention and a vote look the
//! same in storage.

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

/// Size of the plaintext before sealing.
pub const PLAINTEXT_LEN: usize = 256;
/// Size of a sealed payload: the ephemeral public key, the plaintext and the tag.
pub const SEALED_LEN: usize = 32 + PLAINTEXT_LEN + 16;
/// The one format version this code reads and writes.
pub const FORMAT_VERSION: u8 = 1;
/// Bytes before the padding starts.
pub const HEADER_LEN: usize = 13;
/// Padding bytes in a plaintext.
pub const PADDING_LEN: usize = PLAINTEXT_LEN - HEADER_LEN;
/// Size of the random inclusion code the browser generates.
pub const INCLUSION_CODE_LEN: usize = 16;

const INCLUSION_DOMAIN: &[u8] = b"evote/inclusion/v1";
const STAMP_DOMAIN: &[u8] = b"evote/stamp/v1";

/// What a voter chose.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Choice {
    /// The voter abstained. Abstentions stay in `R` (plan 6.1).
    Abstain,
    /// A nominee, by its id. Never zero.
    Nominee(u32),
}

impl Choice {
    /// The value stored in the plaintext: 0 for abstain, else the nominee id.
    #[must_use]
    pub fn to_wire(self) -> u32 {
        match self {
            Self::Abstain => 0,
            Self::Nominee(id) => id,
        }
    }

    /// Reads the wire value; 0 is an abstention.
    #[must_use]
    pub fn from_wire(value: u32) -> Self {
        if value == 0 {
            Self::Abstain
        } else {
            Self::Nominee(value)
        }
    }
}

/// A decoded plaintext.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BallotPlaintext {
    /// The position session the voter believed they were voting in.
    pub position_session_id: u64,
    /// The choice.
    pub choice: Choice,
}

/// Why a plaintext could not be read. The tally counts any of these as an
/// invalid ballot (plan 8).
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum BallotError {
    /// The plaintext is not exactly [`PLAINTEXT_LEN`] bytes.
    #[error("ballot plaintext has the wrong length")]
    WrongLength,
    /// The first byte is not a version this code knows.
    #[error("unknown ballot format version {0}")]
    UnknownVersion(u8),
    /// The session id is zero, which no session has.
    #[error("ballot names no session")]
    NoSession,
}

/// Builds a plaintext. The caller supplies the padding (random in production)
/// so the result can be pinned in tests.
#[must_use]
pub fn encode(
    position_session_id: u64,
    choice: Choice,
    padding: &[u8; PADDING_LEN],
) -> [u8; PLAINTEXT_LEN] {
    let mut out = [0_u8; PLAINTEXT_LEN];
    out[0] = FORMAT_VERSION;
    out[1..9].copy_from_slice(&position_session_id.to_be_bytes());
    out[9..13].copy_from_slice(&choice.to_wire().to_be_bytes());
    out[HEADER_LEN..].copy_from_slice(padding);
    out
}

/// Reads a plaintext.
///
/// # Errors
///
/// Returns [`BallotError`] for a wrong length, an unknown version or a zero
/// session id. Whether the nominee belongs to the session is for the tally.
pub fn decode(plaintext: &[u8]) -> Result<BallotPlaintext, BallotError> {
    if plaintext.len() != PLAINTEXT_LEN {
        return Err(BallotError::WrongLength);
    }
    if plaintext[0] != FORMAT_VERSION {
        return Err(BallotError::UnknownVersion(plaintext[0]));
    }
    let mut session = [0_u8; 8];
    session.copy_from_slice(&plaintext[1..9]);
    let position_session_id = u64::from_be_bytes(session);
    if position_session_id == 0 {
        return Err(BallotError::NoSession);
    }
    let mut choice = [0_u8; 4];
    choice.copy_from_slice(&plaintext[9..13]);
    Ok(BallotPlaintext {
        position_session_id,
        choice: Choice::from_wire(u32::from_be_bytes(choice)),
    })
}

/// The hash stored with a ballot: SHA-256 over a domain tag and the code. The
/// server never stores the code itself (decision 3).
#[must_use]
pub fn inclusion_hash(code: &[u8; INCLUSION_CODE_LEN]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(INCLUSION_DOMAIN);
    hasher.update(code);
    hasher.finalize().into()
}

/// The receipt stamp for a voter in a session (decision 9): HMAC-SHA256 under
/// the per-election `stamp_key`, hex encoded. It carries no time, and the same
/// inputs always give the same stamp, so a retry returns an identical receipt.
#[must_use]
pub fn receipt_stamp(stamp_key: &[u8; 32], voter_id: i64, position_session_id: i64) -> String {
    let mut message = Vec::with_capacity(STAMP_DOMAIN.len() + 16);
    message.extend_from_slice(STAMP_DOMAIN);
    message.extend_from_slice(&voter_id.to_be_bytes());
    message.extend_from_slice(&position_session_id.to_be_bytes());
    let mac = hmac_sha256(stamp_key, &message);
    mac.iter().fold(String::with_capacity(64), |mut acc, byte| {
        use std::fmt::Write as _;
        let _ = write!(acc, "{byte:02x}");
        acc
    })
}

/// HMAC-SHA256 from the established `hmac` crate (no hand-written crypto).
fn hmac_sha256(key: &[u8; 32], message: &[u8]) -> [u8; 32] {
    // HMAC accepts a key of any length, so this cannot fail.
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key)
        .unwrap_or_else(|_| unreachable!("HMAC takes any key length"));
    mac.update(message);
    mac.finalize().into_bytes().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn padding(fill: u8) -> [u8; PADDING_LEN] {
        [fill; PADDING_LEN]
    }

    #[test]
    fn sizes_match_the_sealed_box_overhead() {
        assert_eq!(PLAINTEXT_LEN, 256);
        assert_eq!(SEALED_LEN, 304);
        assert_eq!(HEADER_LEN + PADDING_LEN, PLAINTEXT_LEN);
    }

    #[test]
    fn an_abstention_and_a_vote_have_the_same_length() {
        let a = encode(7, Choice::Abstain, &padding(1));
        let b = encode(7, Choice::Nominee(3), &padding(1));
        assert_eq!(a.len(), b.len());
        assert_ne!(a, b);
    }

    #[test]
    fn the_layout_is_pinned() {
        let bytes = encode(
            0x0102_0304_0506_0708,
            Choice::Nominee(0x0A0B_0C0D),
            &padding(9),
        );
        assert_eq!(bytes[0], 1);
        assert_eq!(bytes[1..9], [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(bytes[9..13], [0x0A, 0x0B, 0x0C, 0x0D]);
        assert!(bytes[13..].iter().all(|b| *b == 9));
    }

    #[test]
    fn a_wrong_length_version_or_session_is_refused() {
        let good = encode(5, Choice::Abstain, &padding(0));
        assert_eq!(decode(&good[..255]), Err(BallotError::WrongLength));
        let mut longer = good.to_vec();
        longer.push(0);
        assert_eq!(decode(&longer), Err(BallotError::WrongLength));
        let mut bad_version = good;
        bad_version[0] = 2;
        assert_eq!(decode(&bad_version), Err(BallotError::UnknownVersion(2)));
        let zero_session = encode(0, Choice::Abstain, &padding(0));
        assert_eq!(decode(&zero_session), Err(BallotError::NoSession));
    }

    #[test]
    fn the_inclusion_hash_is_domain_separated_and_stable() {
        let code = [7_u8; INCLUSION_CODE_LEN];
        let plain: [u8; 32] = Sha256::digest(code).into();
        assert_ne!(inclusion_hash(&code), plain);
        assert_eq!(inclusion_hash(&code), inclusion_hash(&code));
        assert_ne!(
            inclusion_hash(&code),
            inclusion_hash(&[8_u8; INCLUSION_CODE_LEN])
        );
    }

    #[test]
    fn hmac_matches_the_rfc_4231_vector() {
        // RFC 4231 test case 2 uses a 4-byte key; pad it to our fixed 32-byte
        // key length with zeros, which HMAC treats as the same key.
        let mut key = [0_u8; 32];
        key[..4].copy_from_slice(b"Jefe");
        let mac = hmac_sha256(&key, b"what do ya want for nothing?");
        let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn the_stamp_is_deterministic_and_depends_on_every_input() {
        let key = [3_u8; 32];
        let stamp = receipt_stamp(&key, 10, 4);
        assert_eq!(stamp.len(), 64);
        assert_eq!(stamp, receipt_stamp(&key, 10, 4));
        assert_ne!(stamp, receipt_stamp(&key, 11, 4));
        assert_ne!(stamp, receipt_stamp(&key, 10, 5));
        assert_ne!(stamp, receipt_stamp(&[4_u8; 32], 10, 4));
    }

    proptest! {
        #[test]
        fn encode_then_decode_round_trips(
            session in 1_u64..=u64::MAX,
            choice in 0_u32..=u32::MAX,
            fill in any::<u8>(),
        ) {
            let bytes = encode(session, Choice::from_wire(choice), &padding(fill));
            prop_assert_eq!(bytes.len(), PLAINTEXT_LEN);
            let read = decode(&bytes).unwrap();
            prop_assert_eq!(read.position_session_id, session);
            prop_assert_eq!(read.choice.to_wire(), choice);
        }

        #[test]
        fn padding_never_changes_the_meaning(
            session in 1_u64..=u64::MAX,
            choice in 0_u32..=u32::MAX,
            a in any::<u8>(),
            b in any::<u8>(),
        ) {
            let one = decode(&encode(session, Choice::from_wire(choice), &padding(a))).unwrap();
            let two = decode(&encode(session, Choice::from_wire(choice), &padding(b))).unwrap();
            prop_assert_eq!(one, two);
        }

        #[test]
        fn no_other_length_decodes(len in 0_usize..600) {
            prop_assume!(len != PLAINTEXT_LEN);
            prop_assert_eq!(decode(&vec![1_u8; len]), Err(BallotError::WrongLength));
        }
    }
}
