//! Counting the ballots of one closed session (M7 decision 4).
//!
//! Pure: it takes the sorted sealed ballots and a secret key already held in
//! memory, and returns counts. It never reads a file, never logs, and returns
//! nothing per ballot: the output is one number per nominee, the abstentions
//! and the invalid ballots with a reason breakdown that carries no ballot id.
//! Loading and dropping the key is the caller's job (decision 3).

use std::collections::BTreeMap;

use crypto_box::SecretKey;
use election_core::ballot::{self, BallotError, Choice};
use evidence_format::TallyRecord;
use store::SealedBallot;

/// The sealed box does not open under the election key.
pub const REASON_DOES_NOT_OPEN: &str = "does_not_open";
/// The plaintext has the wrong length, an unknown version or no session.
pub const REASON_BAD_PLAINTEXT: &str = "bad_plaintext";
/// The session id inside the box is not the session being counted.
pub const REASON_WRONG_SESSION: &str = "wrong_session";
/// The choice is neither an abstention nor a nominee of this stage.
pub const REASON_UNKNOWN_NOMINEE: &str = "unknown_nominee";

/// Counts `ballots` for `session_id`.
///
/// `valid_nominees` are the nominee ids of this stage (stage 1: the
/// position's nominees; stage 2: the approved list). Every one of them
/// appears in the result, with 0 when nobody chose it. An abstention is a
/// valid ballot and is not counted as invalid.
#[must_use]
pub fn count_ballots(
    ballots: &[SealedBallot],
    secret: &SecretKey,
    session_id: u64,
    valid_nominees: &[u64],
) -> TallyRecord {
    let mut votes: BTreeMap<u64, u64> = valid_nominees.iter().map(|id| (*id, 0)).collect();
    let mut abstain = 0_u64;
    let mut invalid_reasons: BTreeMap<String, u64> = BTreeMap::new();
    let mut reject = |reason: &str| {
        *invalid_reasons.entry(reason.to_owned()).or_insert(0) += 1;
    };
    for ballot in ballots {
        let Ok(plaintext) = secret.unseal(&ballot.sealed_payload) else {
            reject(REASON_DOES_NOT_OPEN);
            continue;
        };
        let decoded = match ballot::decode(&plaintext) {
            Ok(decoded) => decoded,
            Err(
                BallotError::WrongLength | BallotError::UnknownVersion(_) | BallotError::NoSession,
            ) => {
                reject(REASON_BAD_PLAINTEXT);
                continue;
            }
        };
        if decoded.position_session_id != session_id {
            reject(REASON_WRONG_SESSION);
            continue;
        }
        match decoded.choice {
            Choice::Abstain => abstain += 1,
            Choice::Nominee(id) => match votes.get_mut(&u64::from(id)) {
                Some(count) => *count += 1,
                None => reject(REASON_UNKNOWN_NOMINEE),
            },
        }
    }
    let invalid = invalid_reasons.values().sum();
    TallyRecord {
        votes,
        abstain,
        invalid,
        invalid_reasons,
    }
}

#[cfg(test)]
mod tests {
    use crypto_box::aead::OsRng;
    use election_core::ballot::PADDING_LEN;

    use super::*;

    const SESSION: u64 = 9;

    fn secret() -> SecretKey {
        SecretKey::from_bytes([42_u8; 32])
    }

    fn sealed_for(key: &SecretKey, session: u64, choice: Choice) -> SealedBallot {
        let plaintext = ballot::encode(session, choice, &[3_u8; PADDING_LEN]);
        seal_bytes(key, &plaintext)
    }

    fn seal_bytes(key: &SecretKey, plaintext: &[u8]) -> SealedBallot {
        let sealed = key.public_key().seal(&mut OsRng, plaintext).unwrap();
        SealedBallot {
            inclusion_hash: [0_u8; 32],
            sealed_payload: sealed,
        }
    }

    #[test]
    fn known_votes_give_exact_counts_and_zero_for_unchosen_nominees() {
        let key = secret();
        let ballots: Vec<_> = [
            Choice::Nominee(7),
            Choice::Nominee(7),
            Choice::Nominee(8),
            Choice::Abstain,
            Choice::Abstain,
            Choice::Abstain,
        ]
        .into_iter()
        .map(|c| sealed_for(&key, SESSION, c))
        .collect();
        let tally = count_ballots(&ballots, &key, SESSION, &[7, 8, 9]);
        assert_eq!(tally.votes, BTreeMap::from([(7, 2), (8, 1), (9, 0)]));
        assert_eq!(tally.abstain, 3);
        assert_eq!(tally.invalid, 0);
        assert!(tally.invalid_reasons.is_empty());
    }

    #[test]
    fn each_kind_of_bad_ballot_is_counted_invalid_with_its_reason() {
        let key = secret();
        let other = SecretKey::from_bytes([43_u8; 32]);
        let ballots = vec![
            // Sealed to another key: does not open.
            sealed_for(&other, SESSION, Choice::Nominee(7)),
            // Garbage bytes: does not open.
            SealedBallot {
                inclusion_hash: [1_u8; 32],
                sealed_payload: vec![5_u8; 304],
            },
            // Opens, wrong length.
            seal_bytes(&key, &[1_u8; 10]),
            // Opens, unknown version.
            seal_bytes(&key, &[9_u8; ballot::PLAINTEXT_LEN]),
            // Wrong session id inside the box.
            sealed_for(&key, SESSION + 1, Choice::Nominee(7)),
            // Nominee that is not on this stage's list.
            sealed_for(&key, SESSION, Choice::Nominee(99)),
            // One good ballot, to prove it still counts.
            sealed_for(&key, SESSION, Choice::Nominee(7)),
        ];
        let tally = count_ballots(&ballots, &key, SESSION, &[7, 8]);
        assert_eq!(tally.votes, BTreeMap::from([(7, 1), (8, 0)]));
        assert_eq!(tally.abstain, 0);
        assert_eq!(tally.invalid, 6);
        assert_eq!(
            tally.invalid_reasons,
            BTreeMap::from([
                (REASON_DOES_NOT_OPEN.to_owned(), 2),
                (REASON_BAD_PLAINTEXT.to_owned(), 2),
                (REASON_WRONG_SESSION.to_owned(), 1),
                (REASON_UNKNOWN_NOMINEE.to_owned(), 1),
            ])
        );
    }

    #[test]
    fn every_ballot_is_counted_exactly_once() {
        let key = secret();
        let ballots: Vec<_> = (0..25_u32)
            .map(|n| match n % 4 {
                0 => sealed_for(&key, SESSION, Choice::Abstain),
                1 => sealed_for(&key, SESSION, Choice::Nominee(7)),
                2 => sealed_for(&key, SESSION, Choice::Nominee(500)),
                _ => seal_bytes(&key, &[0_u8; 3]),
            })
            .collect();
        let tally = count_ballots(&ballots, &key, SESSION, &[7]);
        let total = tally.votes.values().sum::<u64>() + tally.abstain + tally.invalid;
        assert_eq!(total, 25);
    }

    #[test]
    fn an_empty_session_counts_nothing() {
        let tally = count_ballots(&[], &secret(), SESSION, &[7, 8]);
        assert_eq!(tally.votes, BTreeMap::from([(7, 0), (8, 0)]));
        assert_eq!((tally.abstain, tally.invalid), (0, 0));
    }
}
