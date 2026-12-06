//! Building and signing the evidence package of one tallied session (M7.3,
//! decisions 5, 7 and 11).
//!
//! Pure: it takes the facts read from the store, the counts from
//! [`crate::tally::count_ballots`] and an Ed25519 signing key already held in
//! memory, and returns a signed [`Evidence`]. It reads no file, opens no
//! database and logs nothing. Loading and dropping the signing key is the
//! caller's job (decision 3).
//!
//! Before it signs anything it re-checks what the tally relies on, so a
//! package is never signed over a session that does not hold together: the
//! ballots must hash to the root the `ballots_sealed` entry recorded, the
//! audit chain must verify from genesis, and the signing key must be the one
//! the operator imported.

use ed25519_dalek::{Signer, SigningKey};
use election_core::{audit, merkle};
use evidence_format::{
    AuditEntry, AuditSlice, Candidate, Counts, Evidence, EvidenceBody, FORMAT_VERSION, ShapeError,
    TallyRecord,
};
use store::{EvidenceFacts, TallyWrite};

use crate::keys::parse_public_key_hex;

/// Why a package could not be built. None of these carries a key, a passphrase
/// or a ballot.
#[derive(Debug, thiserror::Error, Eq, PartialEq)]
pub enum AssembleError {
    /// The close sequence never recorded the session's Merkle root.
    #[error("the session's ballots were never sealed")]
    NotSealed,
    /// The ballots no longer hash to the recorded root (R3).
    #[error("the ballots do not match the recorded Merkle root")]
    RootMismatch,
    /// The audit chain does not verify from genesis (R3).
    #[error("the audit chain does not verify: {0}")]
    AuditChain(String),
    /// The election has no 32-byte public key.
    #[error("the election public key is not 32 bytes")]
    ElectionKey,
    /// No signing public key was imported for the election.
    #[error("no signing public key was imported for this election")]
    SigningKeyNotImported,
    /// The imported signing key is not a valid key.
    #[error("the imported signing public key is not valid")]
    SigningKeyInvalid,
    /// The signing key in memory is not the imported one.
    #[error("the signing key does not match the imported public key")]
    SigningKeyMismatch,
    /// A stored number does not fit the package.
    #[error("a stored number is out of range")]
    OutOfRange,
    /// The finished body fails its own structure check.
    #[error("the package fails its shape check: {0}")]
    Shape(ShapeError),
}

/// Builds and signs the package of one session.
///
/// `spool_uncommitted` is the number of spooled records not yet in
/// `ballots.db` (zero for a session that passed R2). `binary_hash` is the
/// SHA-256 of the running binary, as the app prints it at start.
///
/// # Errors
///
/// Returns the first thing that stops the package from being trustworthy; see
/// [`AssembleError`]. Nothing is signed in that case.
pub fn assemble(
    facts: &EvidenceFacts,
    tally: TallyRecord,
    spool_uncommitted: u64,
    binary_hash: &str,
    signing: &SigningKey,
) -> Result<Evidence, AssembleError> {
    // The ballots must be the ones sealed at close.
    let recorded = facts.recorded_root.ok_or(AssembleError::NotSealed)?;
    let root = merkle::root_of_ballots(
        facts
            .ballots
            .iter()
            .map(|b| (&b.inclusion_hash, b.sealed_payload.as_slice())),
    );
    if root != recorded {
        return Err(AssembleError::RootMismatch);
    }
    audit::verify_chain(facts.audit.iter())
        .map_err(|error| AssembleError::AuditChain(format!("{error:?}")))?;

    // The signing key must be the imported one.
    let imported = facts
        .signing_public_key_hex
        .as_deref()
        .ok_or(AssembleError::SigningKeyNotImported)?;
    let imported = parse_public_key_hex(imported).map_err(|_| AssembleError::SigningKeyInvalid)?;
    let verifying = signing.verifying_key();
    if verifying.to_bytes() != imported {
        return Err(AssembleError::SigningKeyMismatch);
    }
    let election_key: [u8; 32] = facts
        .election_public_key
        .as_slice()
        .try_into()
        .map_err(|_| AssembleError::ElectionKey)?;

    let ballots: Vec<_> = facts
        .ballots
        .iter()
        .map(|b| evidence_format::SealedBallot {
            inclusion_hash: merkle::to_hex(&b.inclusion_hash),
            sealed_payload: hex::encode(&b.sealed_payload),
        })
        .collect();
    let ballot_count = u64::try_from(ballots.len()).map_err(|_| AssembleError::OutOfRange)?;
    let entries: Vec<AuditEntry> = facts
        .audit
        .iter()
        .map(|r| AuditEntry {
            id: r.id,
            at: r.at.clone(),
            actor: r.actor.clone(),
            action: r.action.clone(),
            detail: r.detail.clone(),
            prev_hash: r.prev_hash.clone(),
            hash: r.hash.clone(),
        })
        .collect();
    let (Some(first), Some(last)) = (entries.first(), entries.last()) else {
        // A sealed session has at least its `ballots_sealed` entry.
        return Err(AssembleError::Shape(ShapeError::BadAuditSlice));
    };
    let audit_slice = AuditSlice {
        first_prev_hash: first.prev_hash.clone(),
        head_hash: last.hash.clone(),
        entries,
    };
    let candidates = facts
        .candidates
        .iter()
        .map(|(id, name)| {
            Ok(Candidate {
                nominee_id: u64::try_from(*id).map_err(|_| AssembleError::OutOfRange)?,
                display_name: name.clone(),
            })
        })
        .collect::<Result<Vec<_>, AssembleError>>()?;
    let to_u64 = |value: i64| u64::try_from(value).map_err(|_| AssembleError::OutOfRange);

    let body = EvidenceBody {
        format_version: FORMAT_VERSION,
        election_id: to_u64(facts.election_id)?,
        election_name: facts.election_name.clone(),
        position_id: to_u64(facts.position_id)?,
        position_title: facts.position_title.clone(),
        position_session_id: to_u64(facts.session_id)?,
        stage: u8::try_from(facts.stage.number()).map_err(|_| AssembleError::OutOfRange)?,
        roll_hash: facts.roll_hash.clone(),
        registered_count: facts.registered_count,
        candidates,
        counts: Counts {
            participation: facts.participation,
            ballots: ballot_count,
            spool: spool_uncommitted,
            // A receipt exists only after its participation row (M6.4).
            receipts: facts.participation,
        },
        tally,
        merkle_root: merkle::to_hex(&root),
        ballots,
        audit: audit_slice,
        binary_hash: binary_hash.to_owned(),
        election_key_fingerprint: audit::sha256_hex(&election_key),
        signing_key_fingerprint: audit::sha256_hex(&verifying.to_bytes()),
    };
    body.check_shape().map_err(AssembleError::Shape)?;
    let signature = hex::encode(signing.sign(&body.signing_bytes()).to_bytes());
    let package = Evidence { body, signature };
    package.check_shape().map_err(AssembleError::Shape)?;
    Ok(package)
}

/// What the store writes for a built package: the counts row, the raw
/// signature and the exported JSON (decision 18). Counts only, no ballot.
///
/// # Panics
///
/// Never for a package returned by [`assemble`]: its signature is 128 hex
/// characters and its counts serialize.
#[must_use]
pub fn tally_write(evidence: &Evidence) -> TallyWrite {
    let tally = &evidence.body.tally;
    // Every key is a number or one of two fixed words, so no escaping is
    // needed and no JSON library is pulled in for it.
    let mut counts = String::from("{");
    for (nominee, votes) in &tally.votes {
        counts.push_str(&format!("\"{nominee}\":{votes},"));
    }
    counts.push_str(&format!(
        "\"abstain\":{},\"invalid\":{}}}",
        tally.abstain, tally.invalid
    ));
    TallyWrite {
        counts_json: counts,
        votes_total: tally.votes.values().sum(),
        abstain: tally.abstain,
        invalid: tally.invalid,
        merkle_root: evidence.body.merkle_root.clone(),
        signature: hex::decode(&evidence.signature).expect("an assembled signature is hex"),
        package: evidence.to_json(),
    }
}

#[cfg(test)]
mod tests {
    use crypto_box::{SecretKey, aead::OsRng};
    use ed25519_dalek::{Signature, Verifier};
    use election_core::{
        audit::{AuditRecord, GENESIS_HASH, entry_hash},
        ballot::{self, Choice, PADDING_LEN},
        session::Stage,
    };
    use store::SealedBallot;

    use super::*;
    use crate::tally::count_ballots;

    const SESSION: i64 = 9;
    const BINARY: &str = "b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1";

    fn election_secret() -> SecretKey {
        SecretKey::from_bytes([42_u8; 32])
    }

    fn signing_key() -> SigningKey {
        SigningKey::from_bytes(&[7_u8; 32])
    }

    fn sealed(choice: Choice, tag: u8) -> SealedBallot {
        let plaintext = ballot::encode(SESSION as u64, choice, &[tag; PADDING_LEN]);
        let payload = election_secret()
            .public_key()
            .seal(&mut OsRng, &plaintext)
            .unwrap();
        SealedBallot {
            inclusion_hash: ballot::inclusion_hash(&[tag; ballot::INCLUSION_CODE_LEN]),
            sealed_payload: payload,
        }
    }

    fn chain(count: usize) -> Vec<AuditRecord> {
        let mut records = Vec::new();
        let mut prev = GENESIS_HASH.to_owned();
        for i in 0..count {
            let (at, actor, action, detail) = (
                format!("2026-12-06T08:00:{i:02}Z"),
                "system",
                "step",
                format!("n={i}"),
            );
            let hash = entry_hash(&prev, &at, actor, action, &detail);
            records.push(AuditRecord {
                id: i64::try_from(i).unwrap() + 1,
                at,
                actor: actor.to_owned(),
                action: action.to_owned(),
                detail,
                prev_hash: prev,
                hash: hash.clone(),
            });
            prev = hash;
        }
        records
    }

    /// Four ballots (two for nominee 1, one abstain, one garbage) and the
    /// facts as the store would return them for the sealed session.
    fn facts() -> EvidenceFacts {
        let mut ballots = vec![
            sealed(Choice::Nominee(1), 1),
            sealed(Choice::Nominee(1), 2),
            sealed(Choice::Abstain, 3),
            SealedBallot {
                inclusion_hash: ballot::inclusion_hash(&[4_u8; ballot::INCLUSION_CODE_LEN]),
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
            election_public_key: election_secret().public_key().as_bytes().to_vec(),
            signing_public_key_hex: Some(hex::encode(signing_key().verifying_key().to_bytes())),
            position_id: 4,
            position_title: "Youth President".to_owned(),
            session_id: SESSION,
            stage: Stage::One,
            roll_hash: "1".repeat(64),
            registered_count: 10,
            candidates: vec![
                (1, "Ana Invented".to_owned()),
                (2, "Ben Invented".to_owned()),
            ],
            participation: 4,
            ballots,
            recorded_root: Some(root),
            audit: chain(3),
        }
    }

    fn tally_of(facts: &EvidenceFacts) -> TallyRecord {
        count_ballots(&facts.ballots, &election_secret(), SESSION as u64, &[1, 2])
    }

    fn built() -> Evidence {
        let facts = facts();
        let tally = tally_of(&facts);
        assemble(&facts, tally, 0, BINARY, &signing_key()).unwrap()
    }

    #[test]
    fn a_package_verifies_against_the_signing_key_and_holds_the_exact_counts() {
        let package = built();
        package.check_shape().unwrap();
        let signature = Signature::from_slice(&hex::decode(&package.signature).unwrap()).unwrap();
        signing_key()
            .verifying_key()
            .verify(&package.body.signing_bytes(), &signature)
            .unwrap();
        let body = &package.body;
        assert_eq!(body.tally.votes.get(&1), Some(&2));
        assert_eq!(body.tally.votes.get(&2), Some(&0));
        assert_eq!((body.tally.abstain, body.tally.invalid), (1, 1));
        assert_eq!(body.counts.ballots, 4);
        assert_eq!(body.counts.participation, 4);
        assert_eq!(body.counts.receipts, 4);
        assert_eq!(body.counts.spool, 0);
        assert_eq!(body.stage, 1);
        assert_eq!(body.registered_count, 10);
        assert_eq!(body.binary_hash, BINARY);
        assert_eq!(body.audit.entries.len(), 3);
        assert_eq!(body.audit.first_prev_hash, GENESIS_HASH);
        assert_eq!(body.audit.head_hash, body.audit.entries[2].hash);
    }

    #[test]
    fn the_root_and_fingerprints_are_the_ones_other_code_computes() {
        let facts = facts();
        let package = assemble(&facts, tally_of(&facts), 0, BINARY, &signing_key()).unwrap();
        assert_eq!(
            package.body.merkle_root,
            merkle::to_hex(&facts.recorded_root.unwrap())
        );
        assert_eq!(
            package.body.election_key_fingerprint,
            audit::sha256_hex(&facts.election_public_key)
        );
        assert_eq!(
            package.body.signing_key_fingerprint,
            audit::sha256_hex(&signing_key().verifying_key().to_bytes())
        );
        let hashes: Vec<_> = package
            .body
            .ballots
            .iter()
            .map(|b| &b.inclusion_hash)
            .collect();
        assert!(hashes.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn the_same_inputs_give_byte_identical_packages() {
        let facts = facts();
        let one = assemble(&facts, tally_of(&facts), 0, BINARY, &signing_key()).unwrap();
        let two = assemble(&facts, tally_of(&facts), 0, BINARY, &signing_key()).unwrap();
        assert_eq!(one.to_json(), two.to_json());
        assert_eq!(Evidence::from_json(&one.to_json()).unwrap(), one);
    }

    #[test]
    fn an_unsealed_session_is_refused() {
        let mut facts = facts();
        facts.recorded_root = None;
        let tally = tally_of(&facts);
        assert_eq!(
            assemble(&facts, tally, 0, BINARY, &signing_key()),
            Err(AssembleError::NotSealed)
        );
    }

    #[test]
    fn an_edited_deleted_or_extra_ballot_is_refused() {
        let base = facts();
        let tally = tally_of(&base);

        let mut edited = base.clone();
        edited.ballots[0].sealed_payload[0] ^= 1;
        let mut deleted = base.clone();
        deleted.ballots.pop();
        let mut extra = base.clone();
        extra.ballots.push(sealed(Choice::Abstain, 250));
        extra.ballots.sort_by_key(|b| b.inclusion_hash);

        for case in [edited, deleted, extra] {
            assert_eq!(
                assemble(&case, tally.clone(), 0, BINARY, &signing_key()),
                Err(AssembleError::RootMismatch)
            );
        }
    }

    #[test]
    fn a_broken_audit_chain_is_refused() {
        let mut facts = facts();
        facts.audit[1].detail = "n=edited".to_owned();
        let tally = tally_of(&facts);
        assert!(matches!(
            assemble(&facts, tally, 0, BINARY, &signing_key()),
            Err(AssembleError::AuditChain(_))
        ));
    }

    #[test]
    fn the_wrong_or_missing_signing_key_is_refused() {
        let facts = facts();
        let tally = tally_of(&facts);
        let other = SigningKey::from_bytes(&[8_u8; 32]);
        assert_eq!(
            assemble(&facts, tally.clone(), 0, BINARY, &other),
            Err(AssembleError::SigningKeyMismatch)
        );
        let mut missing = facts.clone();
        missing.signing_public_key_hex = None;
        assert_eq!(
            assemble(&missing, tally.clone(), 0, BINARY, &signing_key()),
            Err(AssembleError::SigningKeyNotImported)
        );
        let mut garbage = facts;
        garbage.signing_public_key_hex = Some("zz".to_owned());
        assert_eq!(
            assemble(&garbage, tally, 0, BINARY, &signing_key()),
            Err(AssembleError::SigningKeyInvalid)
        );
    }

    #[test]
    fn a_bad_binary_hash_or_tally_that_does_not_add_up_fails_the_shape_check() {
        let facts = facts();
        let tally = tally_of(&facts);
        assert_eq!(
            assemble(&facts, tally.clone(), 0, "not-hex", &signing_key()),
            Err(AssembleError::Shape(ShapeError::BadHex("binary_hash")))
        );
        let mut short = tally;
        short.abstain += 1;
        assert_eq!(
            assemble(&facts, short, 0, BINARY, &signing_key()),
            Err(AssembleError::Shape(ShapeError::TallyDoesNotAddUp))
        );
    }

    #[test]
    fn the_store_write_carries_counts_the_raw_signature_and_the_package() {
        let package = built();
        let write = tally_write(&package);
        assert_eq!(
            write.counts_json,
            r#"{"1":2,"2":0,"abstain":1,"invalid":1}"#
        );
        assert_eq!((write.votes_total, write.abstain, write.invalid), (2, 1, 1));
        assert_eq!(write.merkle_root, package.body.merkle_root);
        assert_eq!(write.signature.len(), 64);
        assert_eq!(hex::encode(&write.signature), package.signature);
        assert_eq!(write.package, package.to_json());
    }

    #[test]
    fn the_package_text_holds_no_plaintext_choice_or_secret_key() {
        let json = String::from_utf8(built().to_json()).unwrap();
        // The election secret and the signing secret are never in the text.
        assert!(!json.contains(&hex::encode([42_u8; 32])));
        assert!(!json.contains(&hex::encode([7_u8; 32])));
        // A decoded ballot would show the session id and padding in clear; the
        // padding bytes of the test ballots (0x01..0x03) never appear as a run.
        assert!(!json.contains(&hex::encode([1_u8; 16])));
    }
}
