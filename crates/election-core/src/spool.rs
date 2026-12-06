//! The record format of the durable ballot spool (`docs/software-plan.md`
//! section 9.2, M6 decisions 6 to 8).
//!
//! A spool record holds exactly what the batch writer needs to move a ballot
//! into `ballots.db`: the position session, the inclusion hash and the sealed
//! payload. It holds **no voter id, device id, cookie, address, timestamp or
//! sequence number**; nothing in a record can pair a voter with a ballot.
//!
//! Layout of one record, integers big endian:
//!
//! | Bytes | Meaning |
//! | --- | --- |
//! | 0..4 | length of the body, always [`BODY_LEN`] in this version |
//! | 4..12 | first 8 bytes of SHA-256 over the domain tag and the body |
//! | 12..20 | `position_session_id` |
//! | 20..52 | `inclusion_hash` |
//! | 52..356 | sealed payload, [`SEALED_LEN`] bytes |
//!
//! The format is pure: no I/O lives here. A crash can leave a torn record at
//! the end of a segment; [`decode`] stops at the first record that is short or
//! fails its checksum and says how many leading bytes were good, so recovery
//! can truncate the tail and keep every complete record.

use sha2::{Digest, Sha256};

use crate::ballot::SEALED_LEN;

/// Domain tag mixed into the checksum.
const CHECKSUM_DOMAIN: &[u8] = b"evote/spool/v1";
/// Bytes of the length prefix.
const LENGTH_LEN: usize = 4;
/// Bytes of the checksum.
const CHECKSUM_LEN: usize = 8;
/// Bytes of the body: session id, inclusion hash and sealed payload.
pub const BODY_LEN: usize = 8 + 32 + SEALED_LEN;
/// Bytes of one whole record.
pub const RECORD_LEN: usize = LENGTH_LEN + CHECKSUM_LEN + BODY_LEN;

/// One decoded spool record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpoolRecord {
    pub position_session_id: i64,
    pub inclusion_hash: [u8; 32],
    pub sealed_payload: [u8; SEALED_LEN],
}

/// The result of reading a segment.
#[derive(Debug, Eq, PartialEq)]
pub struct Decoded {
    /// Every complete record, in file order.
    pub records: Vec<SpoolRecord>,
    /// How many leading bytes hold those records. Anything after this is a torn
    /// or damaged tail.
    pub good_len: usize,
}

impl Decoded {
    /// Whether the segment ends in bytes that are not a whole valid record.
    #[must_use]
    pub fn has_torn_tail(&self, total_len: usize) -> bool {
        self.good_len != total_len
    }
}

fn checksum(body: &[u8]) -> [u8; CHECKSUM_LEN] {
    let mut hasher = Sha256::new();
    hasher.update(CHECKSUM_DOMAIN);
    hasher.update(body);
    let digest = hasher.finalize();
    let mut out = [0_u8; CHECKSUM_LEN];
    out.copy_from_slice(&digest[..CHECKSUM_LEN]);
    out
}

/// Encodes one record.
#[must_use]
pub fn encode(
    position_session_id: i64,
    inclusion_hash: &[u8; 32],
    sealed_payload: &[u8; SEALED_LEN],
) -> Vec<u8> {
    let mut body = Vec::with_capacity(BODY_LEN);
    body.extend_from_slice(&position_session_id.to_be_bytes());
    body.extend_from_slice(inclusion_hash);
    body.extend_from_slice(sealed_payload);
    let mut out = Vec::with_capacity(RECORD_LEN);
    let body_len = u32::try_from(BODY_LEN).unwrap_or_else(|_| unreachable!("BODY_LEN is small"));
    out.extend_from_slice(&body_len.to_be_bytes());
    out.extend_from_slice(&checksum(&body));
    out.extend_from_slice(&body);
    out
}

/// Reads records from the start of `bytes` until the first one that is short,
/// has the wrong length or fails its checksum.
#[must_use]
pub fn decode(bytes: &[u8]) -> Decoded {
    let mut records = Vec::new();
    let mut offset = 0;
    while let Some(record) = bytes.get(offset..offset + RECORD_LEN) {
        let (length, rest) = record.split_at(LENGTH_LEN);
        let (stored_sum, body) = rest.split_at(CHECKSUM_LEN);
        if length != u32::try_from(BODY_LEN).unwrap_or(0).to_be_bytes()
            || stored_sum != checksum(body)
        {
            break;
        }
        let mut session = [0_u8; 8];
        session.copy_from_slice(&body[..8]);
        let mut inclusion_hash = [0_u8; 32];
        inclusion_hash.copy_from_slice(&body[8..40]);
        let mut sealed_payload = [0_u8; SEALED_LEN];
        sealed_payload.copy_from_slice(&body[40..]);
        records.push(SpoolRecord {
            position_session_id: i64::from_be_bytes(session),
            inclusion_hash,
            sealed_payload,
        });
        offset += RECORD_LEN;
    }
    Decoded {
        records,
        good_len: offset,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn sample(seed: u8) -> (i64, [u8; 32], [u8; SEALED_LEN]) {
        (i64::from(seed) + 1, [seed; 32], [seed ^ 0x5a; SEALED_LEN])
    }

    #[test]
    fn a_record_has_the_documented_size() {
        let (session, hash, sealed) = sample(1);
        assert_eq!(encode(session, &hash, &sealed).len(), RECORD_LEN);
        assert_eq!(RECORD_LEN, 356);
    }

    #[test]
    fn records_round_trip_in_order() {
        let mut bytes = Vec::new();
        let mut expected = Vec::new();
        for seed in 0..5 {
            let (session, hash, sealed) = sample(seed);
            bytes.extend(encode(session, &hash, &sealed));
            expected.push(SpoolRecord {
                position_session_id: session,
                inclusion_hash: hash,
                sealed_payload: sealed,
            });
        }
        let decoded = decode(&bytes);
        assert_eq!(decoded.records, expected);
        assert_eq!(decoded.good_len, bytes.len());
        assert!(!decoded.has_torn_tail(bytes.len()));
    }

    #[test]
    fn a_torn_tail_keeps_every_complete_record() {
        let mut bytes = Vec::new();
        for seed in 0..3 {
            let (session, hash, sealed) = sample(seed);
            bytes.extend(encode(session, &hash, &sealed));
        }
        let whole = bytes.len();
        let (session, hash, sealed) = sample(9);
        bytes.extend(&encode(session, &hash, &sealed)[..RECORD_LEN - 7]);
        let decoded = decode(&bytes);
        assert_eq!(decoded.records.len(), 3);
        assert_eq!(decoded.good_len, whole);
        assert!(decoded.has_torn_tail(bytes.len()));
    }

    #[test]
    fn a_damaged_record_stops_the_read() {
        let mut bytes = Vec::new();
        for seed in 0..3 {
            let (session, hash, sealed) = sample(seed);
            bytes.extend(encode(session, &hash, &sealed));
        }
        bytes[RECORD_LEN + 30] ^= 1;
        let decoded = decode(&bytes);
        assert_eq!(decoded.records.len(), 1);
        assert_eq!(decoded.good_len, RECORD_LEN);
    }

    proptest! {
        #[test]
        fn any_record_round_trips(
            session in any::<i64>(),
            hash in proptest::array::uniform32(any::<u8>()),
            fill in any::<u8>(),
        ) {
            let sealed = [fill; SEALED_LEN];
            let decoded = decode(&encode(session, &hash, &sealed));
            prop_assert_eq!(decoded.records.len(), 1);
            prop_assert_eq!(decoded.records[0].position_session_id, session);
            prop_assert_eq!(decoded.records[0].inclusion_hash, hash);
        }

        #[test]
        fn any_single_flipped_bit_is_detected(
            seed in any::<u8>(),
            bit in 0..(RECORD_LEN * 8),
        ) {
            let (session, hash, sealed) = sample(seed);
            let mut bytes = encode(session, &hash, &sealed);
            bytes[bit / 8] ^= 1 << (bit % 8);
            prop_assert!(decode(&bytes).records.is_empty());
        }
    }
}
