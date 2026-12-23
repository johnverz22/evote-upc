//! Counting the ballots of one closed session (M7 decision 4).
//!
//! Pure: it takes the sorted sealed ballots and a secret key already held in
//! memory, and returns counts. It never reads a file, never logs, and returns
//! nothing per ballot: the output is one number per nominee, the abstentions
//! and the invalid ballots with a reason breakdown that carries no ballot id.
//! Loading and dropping the key is the caller's job (decision 3).
//!
//! [`compute_tally`] is that caller for the facts of one session: it loads the
//! two private keys from the key directory, counts, signs and drops both
//! keys, all inside one blocking call with no `await` in between, so a key
//! never sits in a future that can be parked or logged. [`run_tally`] wraps it
//! with the refusal rules and the store write.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crypto_box::SecretKey;
use election_core::ballot::{self, BallotError, Choice};
use election_core::reconcile::Reconciliation;
use evidence_format::TallyRecord;
use store::{EvidenceFacts, SealedBallot, Store, StoreError, StoredTally, TallyWrite};
use zeroize::Zeroizing;

use crate::evidence::{AssembleError, assemble, tally_write};
use crate::keys::{KeyLoadError, load_signing_key};
use crate::limits::SlidingWindowLimiter;

/// The sealed box does not open under the session's ballot key.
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

/// What the tally action needs from the environment (M7 decision 3). The key
/// directory is the USB mount named by `EVOTE_KEY_DIR`; it is only a path, and
/// no key is ever held here. The binary hash is the one the app printed at
/// start. A server started without a key directory refuses the tally with a
/// plain reason.
#[derive(Clone, Debug, Default)]
pub struct TallyConfig {
    /// Where `signing.key.age` is mounted, if set.
    pub key_dir: Option<PathBuf>,
    /// SHA-256 of the running binary, lowercase hex.
    pub binary_hash: String,
}

/// Failed passphrase attempts allowed per window (M7 decision 3).
pub const PASSPHRASE_MAX_FAILURES: usize = 5;
/// The window the failed attempts are counted in.
pub const PASSPHRASE_WINDOW: Duration = Duration::from_secs(15 * 60);
/// How long the form stays locked after the last allowed failure.
pub const PASSPHRASE_COOL_OFF: Duration = Duration::from_secs(15 * 60);
/// The one limiter key: there is one key stick and one operator.
const PASSPHRASE_LIMIT_KEY: &str = "key-passphrase";

/// The limiter for failed key passphrases: 5 in 15 minutes (the M4 limiter).
/// One instance lives for the whole run of the app.
#[must_use]
pub fn passphrase_limiter() -> SlidingWindowLimiter {
    SlidingWindowLimiter::new(
        PASSPHRASE_MAX_FAILURES,
        PASSPHRASE_WINDOW,
        PASSPHRASE_COOL_OFF,
    )
}

/// Why a tally did not happen. None of these carries a passphrase, a key or a
/// ballot, so each is safe to show to the operator.
#[derive(Debug, thiserror::Error)]
pub enum TallyError {
    /// The session is unknown, still open, voided or otherwise cannot be
    /// tallied yet. Carries the store's plain reason.
    #[error("{0}")]
    NotReady(String),
    /// R1 to R3 did not all pass, so no ballot is opened (decision 8).
    #[error("reconciliation R1 to R3 did not pass; no ballot was opened")]
    NotReconciled(Box<Reconciliation>),
    /// Too many wrong passphrases; try again after the cool-off.
    #[error("too many failed passphrase attempts; try again later")]
    Locked(Duration),
    /// A key file could not be loaded.
    #[error(transparent)]
    Key(#[from] KeyLoadError),
    /// The session's private ballot key is not stored, so nothing can be
    /// opened.
    #[error("the ballot key of this session is missing")]
    BallotKeyMissing,
    /// The stored private key is not the one the ballot page published. No
    /// ballot is opened and the key is kept.
    #[error("the ballot key of this session is damaged")]
    BallotKeyMismatch,
    /// The package could not be built or signed (includes a signing key that
    /// is not the imported one).
    #[error(transparent)]
    Assemble(#[from] AssembleError),
    /// The blocking task that held the keys did not finish.
    #[error("the tally task did not finish")]
    TaskFailed,
    /// A database error.
    #[error(transparent)]
    Store(StoreError),
}

impl TallyError {
    /// The fixed word of the counts-only `key_load_failed` audit entry, for
    /// the refusals that involve the key stick. `None` for the others.
    #[must_use]
    pub fn key_refusal_reason(&self) -> Option<&'static str> {
        match self {
            Self::Key(error) => Some(error.reason()),
            Self::Assemble(AssembleError::SigningKeyMismatch) => Some("signing_key_mismatch"),
            _ => None,
        }
    }
}

/// What a tally request returned.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TallyOutcome {
    /// The session had already been tallied: the stored result, and no
    /// passphrase was asked for or used.
    Existing(StoredTally),
    /// The tally was computed and stored just now (unpublished).
    Computed(StoredTally),
}

/// Counts with the session's ballot key, loads the signing key, signs, and
/// drops both keys; returns what the store writes. Synchronous on purpose (see the module note).
///
/// Order: the signing key loads first, then the private ballot key must match
/// the published public key, and only then is any ballot opened. The
/// signing key is checked against the imported public key by
/// [`assemble`](crate::evidence::assemble), which signs nothing on a mismatch.
///
/// # Errors
///
/// A key that cannot be loaded, a key that does not match, or anything
/// [`assemble`](crate::evidence::assemble) refuses. Nothing is written here.
pub fn compute_tally(
    facts: &EvidenceFacts,
    ballot_key: &[u8],
    key_dir: &Path,
    passphrase: &str,
    binary_hash: &str,
) -> Result<TallyWrite, TallyError> {
    let signing = load_signing_key(key_dir, passphrase)?;
    let secret = SecretKey::from_slice(ballot_key).map_err(|_| TallyError::BallotKeyMismatch)?;
    if secret.public_key().as_bytes().as_slice() != facts.ballot_public_key.as_slice() {
        return Err(TallyError::BallotKeyMismatch);
    }
    let session_id = u64::try_from(facts.session_id).map_err(|_| AssembleError::OutOfRange)?;
    let nominees = facts
        .candidates
        .iter()
        .map(|(id, _)| u64::try_from(*id).map_err(|_| AssembleError::OutOfRange))
        .collect::<Result<Vec<_>, _>>()?;
    let record = count_ballots(&facts.ballots, &secret, session_id, &nominees);
    drop(secret);
    // A session that passed R2 has no uncommitted spool record.
    let package = assemble(facts, record, 0, binary_hash, &signing)?;
    drop(signing);
    Ok(tally_write(&package))
}

/// Runs the tally of one closed session for the operator.
///
/// 1. A session that already has a stored tally returns it and asks for
///    nothing (`Existing`).
/// 2. Otherwise the session must be closed and not voided, and R1 to R3 must
///    pass (each run writes its `reconciliation` audit entry). Only then is
///    the passphrase limiter consulted and the passphrase used.
/// 3. A wrong passphrase counts one failure against 5 per 15 minutes. Every
///    refusal that involves the key stick writes one `key_load_failed` audit
///    entry with a fixed reason and the session number, and changes nothing
///    else.
/// 4. The keys are loaded, used and dropped on one blocking thread
///    ([`compute_tally`]); the store write follows with no key in scope and
///    deletes the session's private ballot key with the tally.
///
/// R2 reads the real spool state and re-runs the batch writer once before it
/// can fail (`Store::spool_state` with `rerun`).
///
/// # Errors
///
/// See [`TallyError`]. On any error nothing but the audit entries named
/// above has been written.
pub async fn run_tally(
    store: &Store,
    limiter: &SlidingWindowLimiter,
    key_dir: PathBuf,
    passphrase: Zeroizing<String>,
    session_id: i64,
    binary_hash: String,
) -> Result<TallyOutcome, TallyError> {
    if let Some(stored) = store
        .stored_tally(session_id)
        .await
        .map_err(TallyError::Store)?
    {
        return Ok(TallyOutcome::Existing(stored));
    }

    // Read once only to refuse an unknown, open or voided session before the
    // reconciliation writes anything about it.
    let not_ready = |error: StoreError| match error {
        StoreError::InvalidReference(reason) => TallyError::NotReady(reason),
        other => TallyError::Store(other),
    };
    store.evidence_facts(session_id).await.map_err(not_ready)?;

    let spool = store
        .spool_state(session_id, true)
        .await
        .map_err(TallyError::Store)?;
    let reconciliation = store
        .reconcile_session(session_id, spool)
        .await
        .map_err(TallyError::Store)?;
    if !reconciliation.allows_tally() {
        return Err(TallyError::NotReconciled(Box::new(reconciliation)));
    }
    // Read again after the run, so the audit slice inside the package ends
    // with the `reconciliation` entry that cleared this tally.
    let facts = store.evidence_facts(session_id).await.map_err(not_ready)?;

    let ballot_key = store
        .ballot_private_key(session_id)
        .await
        .map_err(TallyError::Store)?
        .ok_or(TallyError::BallotKeyMissing)?;

    limiter
        .check_at(PASSPHRASE_LIMIT_KEY, Instant::now())
        .map_err(TallyError::Locked)?;

    let computed = tokio::task::spawn_blocking(move || {
        compute_tally(&facts, &ballot_key, &key_dir, &passphrase, &binary_hash)
    })
    .await
    .map_err(|_| TallyError::TaskFailed)?;

    let write = match computed {
        Ok(write) => write,
        Err(error) => {
            if matches!(error, TallyError::Key(KeyLoadError::Decrypt)) {
                limiter.record_failure_at(PASSPHRASE_LIMIT_KEY, Instant::now());
            }
            if let Some(reason) = error.key_refusal_reason() {
                store
                    .append_audit(
                        "operator",
                        "key_load_failed",
                        &format!("purpose=tally; session={session_id}; reason={reason}"),
                    )
                    .await
                    .map_err(TallyError::Store)?;
            }
            return Err(error);
        }
    };

    store
        .record_tally(session_id, write)
        .await
        .map_err(TallyError::Store)?;
    let stored = store
        .stored_tally(session_id)
        .await
        .map_err(TallyError::Store)?
        .ok_or_else(|| TallyError::NotReady("the tally was not stored".to_owned()))?;
    Ok(TallyOutcome::Computed(stored))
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

    use ed25519_dalek::SigningKey;
    use election_core::audit::{AuditRecord, GENESIS_HASH, entry_hash};
    use election_core::{merkle, session::Stage};

    use crate::keys::{decrypt_with_passphrase, encrypt_with_passphrase, parse_public_key_hex};

    const FIXTURE_PASSPHRASE: &str = "test-invented-passphrase";
    const SESSION_ID: i64 = 9;

    fn binary_hash() -> String {
        "b1".repeat(32)
    }

    fn fixture_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
    }

    fn fixture_pub(name: &str) -> [u8; 32] {
        parse_public_key_hex(&std::fs::read_to_string(fixture_dir().join(name)).unwrap()).unwrap()
    }

    fn ballot_key() -> [u8; 32] {
        secret().to_bytes()
    }

    fn sealed_for_session(choice: Choice, tag: u8) -> SealedBallot {
        let plaintext = ballot::encode(SESSION, choice, &[tag; PADDING_LEN]);
        SealedBallot {
            inclusion_hash: ballot::inclusion_hash(&[tag; ballot::INCLUSION_CODE_LEN]),
            sealed_payload: secret().public_key().seal(&mut OsRng, &plaintext).unwrap(),
        }
    }

    fn chain(count: usize) -> Vec<AuditRecord> {
        let mut records = Vec::new();
        let mut prev = GENESIS_HASH.to_owned();
        for i in 0..count {
            let at = format!("2026-12-06T08:00:{i:02}Z");
            let detail = format!("n={i}");
            let hash = entry_hash(&prev, &at, "system", "step", &detail);
            records.push(AuditRecord {
                id: i64::try_from(i).unwrap() + 1,
                at,
                actor: "system".to_owned(),
                action: "step".to_owned(),
                detail,
                prev_hash: prev,
                hash: hash.clone(),
            });
            prev = hash;
        }
        records
    }

    /// Facts for a sealed session whose ballots are sealed to its ballot
    /// key: nominee 1 twice, nominee 2 once, one abstention and one
    /// block of garbage.
    fn fixture_facts() -> EvidenceFacts {
        let mut ballots = vec![
            sealed_for_session(Choice::Nominee(1), 1),
            sealed_for_session(Choice::Nominee(1), 2),
            sealed_for_session(Choice::Nominee(2), 3),
            sealed_for_session(Choice::Abstain, 4),
            SealedBallot {
                inclusion_hash: ballot::inclusion_hash(&[5_u8; ballot::INCLUSION_CODE_LEN]),
                sealed_payload: vec![0_u8; ballot::SEALED_LEN],
            },
        ];
        ballots.sort_by_key(|b| b.inclusion_hash);
        let root = merkle::root_of_ballots(
            ballots
                .iter()
                .map(|b| (&b.inclusion_hash, b.sealed_payload.as_slice())),
        );
        EvidenceFacts {
            election_id: 1,
            election_name: "Invented Election".to_owned(),
            ballot_public_key: secret().public_key().as_bytes().to_vec(),
            signing_public_key_hex: Some(hex::encode(fixture_pub("signing.pub"))),
            position_id: 4,
            position_title: "Youth President".to_owned(),
            session_id: SESSION_ID,
            stage: Stage::One,
            roll_hash: "deadbeef".repeat(8),
            registered_count: 10,
            candidates: vec![
                (1, "Ana Invented".to_owned()),
                (2, "Ben Invented".to_owned()),
            ],
            participation: 5,
            ballots,
            recorded_root: Some(root),
            audit: chain(3),
        }
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }

    #[test]
    fn compute_tally_with_the_fixture_keys_gives_the_exact_counts() {
        let write = compute_tally(
            &fixture_facts(),
            &ballot_key(),
            &fixture_dir(),
            FIXTURE_PASSPHRASE,
            &binary_hash(),
        )
        .unwrap();
        assert_eq!(
            write.counts_json,
            r#"{"1":2,"2":1,"abstain":1,"invalid":1}"#
        );
        assert_eq!(write.votes_total, 3);
        assert_eq!(write.abstain, 1);
        assert_eq!(write.invalid, 1);
        assert_eq!(write.signature.len(), 64);
        assert_eq!(write.merkle_root.len(), 64);
        assert!(!write.package.is_empty());
    }

    #[test]
    fn a_wrong_passphrase_is_refused_and_named_for_the_audit() {
        let wrong = "wrong-invented-passphrase";
        let error = compute_tally(
            &fixture_facts(),
            &ballot_key(),
            &fixture_dir(),
            wrong,
            &binary_hash(),
        )
        .err()
        .unwrap();
        assert!(matches!(error, TallyError::Key(KeyLoadError::Decrypt)));
        assert_eq!(error.key_refusal_reason(), Some("bad_passphrase"));
        assert!(!error.to_string().contains(wrong));
        assert!(!format!("{error:?}").contains(wrong));
    }

    #[test]
    fn a_missing_key_stick_is_refused() {
        let empty = tempfile::tempdir().unwrap();
        let error = compute_tally(
            &fixture_facts(),
            &ballot_key(),
            empty.path(),
            FIXTURE_PASSPHRASE,
            &binary_hash(),
        )
        .err()
        .unwrap();
        assert!(matches!(
            error,
            TallyError::Key(KeyLoadError::FileUnreadable(_))
        ));
        assert_eq!(error.key_refusal_reason(), Some("key_file_unreadable"));
    }

    #[test]
    fn a_ballot_key_that_does_not_match_the_published_one_opens_nothing() {
        for wrong in [vec![5_u8; 32], vec![5_u8; 31]] {
            let error = compute_tally(
                &fixture_facts(),
                &wrong,
                &fixture_dir(),
                FIXTURE_PASSPHRASE,
                &binary_hash(),
            )
            .err()
            .unwrap();
            assert!(matches!(error, TallyError::BallotKeyMismatch));
            assert_eq!(error.key_refusal_reason(), None);
        }
    }

    #[test]
    fn a_signing_key_that_is_not_the_imported_one_signs_nothing() {
        let mut facts = fixture_facts();
        facts.signing_public_key_hex = Some("07".repeat(32));
        let error = compute_tally(
            &facts,
            &ballot_key(),
            &fixture_dir(),
            FIXTURE_PASSPHRASE,
            &binary_hash(),
        )
        .err()
        .unwrap();
        assert!(matches!(
            error,
            TallyError::Assemble(AssembleError::SigningKeyMismatch)
        ));
        assert_eq!(error.key_refusal_reason(), Some("signing_key_mismatch"));

        facts.signing_public_key_hex = None;
        let error = compute_tally(
            &facts,
            &ballot_key(),
            &fixture_dir(),
            FIXTURE_PASSPHRASE,
            &binary_hash(),
        )
        .err()
        .unwrap();
        assert!(matches!(
            error,
            TallyError::Assemble(AssembleError::SigningKeyNotImported)
        ));
        assert_eq!(error.key_refusal_reason(), None);
    }

    #[test]
    fn neither_key_nor_passphrase_appears_in_the_output() {
        let dir = fixture_dir();
        let facts = fixture_facts();
        let write = compute_tally(
            &facts,
            &ballot_key(),
            &dir,
            FIXTURE_PASSPHRASE,
            &binary_hash(),
        )
        .unwrap();
        let encrypted = std::fs::read(dir.join("signing.key.age")).unwrap();
        let signing_seed = decrypt_with_passphrase(&encrypted, FIXTURE_PASSPHRASE).unwrap();
        assert_eq!(signing_seed.len(), 32);
        let mut seeds = vec![signing_seed];
        seeds.push(ballot_key().to_vec());
        let outputs: Vec<&[u8]> = vec![
            write.counts_json.as_bytes(),
            write.package.as_slice(),
            write.merkle_root.as_bytes(),
        ];
        for seed in &seeds {
            let seed_hex = hex::encode(seed);
            for output in &outputs {
                assert!(!contains(output, seed));
                assert!(!contains(output, seed_hex.as_bytes()));
            }
        }
        for output in &outputs {
            assert!(!contains(output, FIXTURE_PASSPHRASE.as_bytes()));
        }
        // The signing seed really derives the fixture public key, so the scan
        // above looked for the right bytes.
        let signing_seed: [u8; 32] = seeds[0].clone().try_into().unwrap();
        let derived = SigningKey::from_bytes(&signing_seed).verifying_key();
        assert_eq!(derived.to_bytes(), fixture_pub("signing.pub"));
    }

    #[test]
    fn a_short_key_file_is_refused_before_any_ballot_is_opened() {
        let dir = tempfile::tempdir().unwrap();
        let short = encrypt_with_passphrase(&[1_u8; 31], FIXTURE_PASSPHRASE).unwrap();
        std::fs::write(dir.path().join("signing.key.age"), &short).unwrap();
        let error = compute_tally(
            &fixture_facts(),
            &ballot_key(),
            dir.path(),
            FIXTURE_PASSPHRASE,
            &binary_hash(),
        )
        .err()
        .unwrap();
        assert!(matches!(error, TallyError::Key(KeyLoadError::BadLength)));
    }

    #[test]
    fn the_passphrase_limiter_locks_at_five_failures() {
        let limiter = passphrase_limiter();
        let now = Instant::now();
        for _ in 0..4 {
            limiter.record_failure_at(PASSPHRASE_LIMIT_KEY, now);
        }
        assert!(limiter.check_at(PASSPHRASE_LIMIT_KEY, now).is_ok());
        limiter.record_failure_at(PASSPHRASE_LIMIT_KEY, now);
        assert!(limiter.check_at(PASSPHRASE_LIMIT_KEY, now).is_err());
        // The window and cool-off are 15 minutes (decision 3).
        let later = now + PASSPHRASE_COOL_OFF + Duration::from_secs(1);
        assert!(limiter.check_at(PASSPHRASE_LIMIT_KEY, later).is_ok());
    }

    #[tokio::test]
    async fn run_tally_refuses_an_unknown_session_before_asking_for_the_passphrase() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let limiter = passphrase_limiter();
        let error = run_tally(
            &store,
            &limiter,
            fixture_dir(),
            Zeroizing::new(FIXTURE_PASSPHRASE.to_owned()),
            404,
            binary_hash(),
        )
        .await
        .err()
        .unwrap();
        assert!(matches!(&error, TallyError::NotReady(reason) if reason == "unknown session"));
        // No key audit entry and no limiter failure for a session that was
        // never ready.
        assert!(
            store
                .audit_entries()
                .await
                .unwrap()
                .iter()
                .all(|entry| entry.action != "key_load_failed")
        );
        let now = Instant::now();
        assert!(limiter.check_at(PASSPHRASE_LIMIT_KEY, now).is_ok());
    }

    use election_core::session::Stage as SessionStage;

    use crate::test_fixtures::{VotedSession, closed_voted_session, keys_dir};

    /// Every byte of `main.db` and its write-ahead log.
    fn main_db_bytes(voted: &VotedSession) -> Vec<u8> {
        let database = voted._dir.path().join(store::MAIN_DB);
        let mut bytes = std::fs::read(&database).unwrap();
        let mut wal = database.into_os_string();
        wal.push("-wal");
        bytes.extend(std::fs::read(wal).unwrap_or_default());
        bytes
    }

    async fn count(voted: &VotedSession, passphrase: &str) -> Result<TallyOutcome, TallyError> {
        run_tally(
            &voted.store,
            &passphrase_limiter(),
            keys_dir(),
            Zeroizing::new(passphrase.to_owned()),
            voted.session_id,
            binary_hash(),
        )
        .await
    }

    #[tokio::test]
    async fn counting_destroys_the_private_ballot_key() {
        let voted = closed_voted_session(&[Choice::Abstain]).await;
        let private = voted
            .store
            .ballot_private_key(voted.session_id)
            .await
            .unwrap()
            .unwrap();
        // The scan looks for bytes that really are on disk before the count.
        assert!(contains(&main_db_bytes(&voted), &private));

        let outcome = count(&voted, FIXTURE_PASSPHRASE).await.unwrap();
        assert!(matches!(outcome, TallyOutcome::Computed(_)));

        assert!(
            voted
                .store
                .ballot_private_key(voted.session_id)
                .await
                .unwrap()
                .is_none()
        );
        assert!(!contains(&main_db_bytes(&voted), &private));
        // The public half stays for the record.
        assert!(
            voted
                .store
                .ballot_public_key(voted.session_id)
                .await
                .unwrap()
                .is_some()
        );
        // A second request returns the stored result without any key.
        let again = count(&voted, FIXTURE_PASSPHRASE).await.unwrap();
        assert!(matches!(again, TallyOutcome::Existing(_)));
    }

    #[tokio::test]
    async fn a_failed_count_keeps_the_private_ballot_key() {
        let voted = closed_voted_session(&[Choice::Abstain]).await;
        let before = voted
            .store
            .ballot_private_key(voted.session_id)
            .await
            .unwrap();
        assert!(before.is_some());

        let error = count(&voted, "wrong-invented-passphrase").await;
        assert!(matches!(error, Err(TallyError::Key(KeyLoadError::Decrypt))));

        let after = voted
            .store
            .ballot_private_key(voted.session_id)
            .await
            .unwrap();
        assert_eq!(before, after);
        assert!(count(&voted, FIXTURE_PASSPHRASE).await.is_ok());
    }

    #[tokio::test]
    async fn every_session_gets_its_own_ballot_key() {
        let voted = closed_voted_session(&[Choice::Abstain]).await;
        let first = voted
            .store
            .ballot_public_key(voted.session_id)
            .await
            .unwrap()
            .unwrap();
        voted
            .store
            .void_position(voted.position_id, "invented reason")
            .await
            .unwrap();
        let second_session = voted
            .store
            .start_session(voted.position_id, SessionStage::One, 60)
            .await
            .unwrap()
            .session_id;
        let page = voted
            .store
            .ballot_page_info(second_session)
            .await
            .unwrap()
            .unwrap();
        assert_ne!(page.ballot_public_key, first);
    }
}
